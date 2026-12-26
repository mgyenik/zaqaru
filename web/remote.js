// The other end of a session that is somewhere else: a store over HTTP
// (`HttpStore`), a stand-in for the page's Worker over that (`RemoteWorker`),
// and the way a browser's own session is offered to a debug server
// (`bridge`). The paths are `store.js`'s; the server is `headless.mjs`.

import { VirtualRuntime } from "./virtual-runtime.mjs";
import { virtualPort } from "./virtual-ports.mjs";
import { fromBase64, toBase64 } from "./zaqaru.js";

// JSON, with bytes in it as `{ "$bytes": base64 }`.
export function pack(value) {
  return JSON.stringify(value, (_, held) => {
    if (held instanceof ArrayBuffer) return { $bytes: toBase64(new Uint8Array(held)) };
    if (ArrayBuffer.isView(held)) return { $bytes: toBase64(new Uint8Array(held.buffer, held.byteOffset, held.byteLength)) };
    return held;
  });
}
export function unpack(text) {
  return JSON.parse(text, (_, held) => (typeof held?.$bytes === "string" ? fromBase64(held.$bytes) : held));
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/// A store served over HTTP at `base`: GET reads a path, POST writes one.
/// A path is its segments; each may hold anything, a slash included.
/// Throws the store's refusal as a string, and an Error when the server
/// could not be reached at all.
export class HttpStore {
  constructor(base) {
    this.base = base.replace(/\/+$/, "");
  }
  url(parts) {
    return `${this.base}/${parts.map(encodeURIComponent).join("/")}`;
  }
  async read(parts) {
    return this.answer(await fetch(this.url(parts), { cache: "no-store" }));
  }
  async write(parts, value) {
    return this.answer(await fetch(this.url(parts), { method: "POST", headers: { "content-type": "application/json" }, body: pack(value ?? null) }));
  }
  async answer(response) {
    const answered = unpack(await response.text());
    if (answered.result !== "ok") throw answered.error;
    return answered.value;
  }
  /// The store below a path of this one.
  under(...parts) {
    return new HttpStore(this.url(parts));
  }
}

/// What the page has in place of its Worker when the session is a server's:
/// the same messages in and out, carried by the session's store. The page
/// does not know the difference, which is the point of it.
///
/// One kind of message cannot cross: the ports an application demo's frame
/// speaks HTTP and WebSocket through. Those are served here, by the same
/// code the session would use, over connections opened through the store.
export class RemoteWorker {
  constructor(store, demo = null) {
    this.name = crypto.randomUUID();
    this.store = store.under("clients", this.name);
    this.onmessage = null;
    this.outgoing = [];
    this.sending = false;
    this.connections = new Map();
    this.nextConnection = 0;
    this.application = demo && Object.assign(new VirtualRuntime(), { edge: { open: (port, callbacks) => this.connect(port, callbacks) }, demo, stopped: false });
    this.listen();
  }
  postMessage(message) {
    if (message.type === "http-port" || message.type === "socket") return virtualPort(this.application, message);
    this.outgoing.push(message);
    this.flush();
  }
  /// In order: one write at a time, with whatever has gathered since.
  async flush() {
    if (this.sending) return;
    this.sending = true;
    try {
      while (this.outgoing.length) await this.store.write(["requests"], this.outgoing.splice(0));
    } catch (why) {
      this.lost(why);
    } finally {
      this.sending = false;
    }
  }
  async listen() {
    let next = 0;
    for (let tries = 0; ; ) {
      let events;
      try {
        events = await this.store.read(["events", String(next)]);
        tries = 0;
      } catch (why) {
        // A refusal is final; a server not answering may be starting again.
        if (!(why instanceof Error) || ++tries > 20) return this.lost(why);
        await sleep(500);
        continue;
      }
      next = events.next;
      for (const message of events.messages) this.deliver(message);
    }
  }
  deliver(message) {
    if (message.type === "stream" && this.connections.has(message.id)) {
      const { onData, onClose } = this.connections.get(message.id);
      if (message.data) onData(message.data);
      if (message.ended) {
        this.connections.delete(message.id);
        onClose();
      }
      return;
    }
    this.onmessage?.({ data: message });
  }
  lost(why) {
    this.onmessage?.({ data: { type: "error", message: `the session is out of reach: ${why?.message ?? why}` } });
  }
  connect(port, { onData = () => {}, onClose = () => {} }) {
    const id = `frame-${this.nextConnection++}`;
    this.connections.set(id, { onData, onClose });
    this.postMessage({ type: "open", id, port, binary: true });
    return {
      send: (data) => this.postMessage({ type: "write", id, data: data.slice() }),
      close: () => {
        this.connections.delete(id);
        this.postMessage({ type: "close", id });
      },
    };
  }
}

/// Offers `store` — this browser's own session — to the debug server at
/// `url`, which lists it beside its own: the server queues what its clients
/// ask, and this fetches each batch and writes back the answers, the
/// isotope Server Protocol once more. Goes on until the page is closed;
/// `report` is told the name the session was given, or why there is none.
export async function bridge({ url, name, demo }, store, report = () => {}) {
  const { hostname } = new URL(url);
  // Whoever is at the other end can do anything to the container the page
  // can, so it is this computer or nobody.
  if (hostname !== "127.0.0.1" && hostname !== "localhost") return report({ error: `a session is only offered to this computer, not ${hostname}` });
  const sessions = new HttpStore(`${url.replace(/\/+$/, "")}/store`).under("sessions");
  for (;;) {
    try {
      const { id } = await sessions.write([], { bridge: true, name, demo });
      const mine = sessions.under(id);
      mine.read(["present"]).catch(() => {});
      report({ id });
      for (;;) {
        for (const asked of await mine.read(["pending"])) {
          const done = asked.op === "read" ? store.read(asked.path) : store.write(asked.path, asked.value);
          done.then(
            (value) => ({ id: asked.id, result: "ok", value }),
            (why) => ({ id: asked.id, result: "error", error: String(why?.stack ?? why) }),
          ).then((answered) => mine.write(["answers"], answered)).catch(() => {});
        }
      }
    } catch (why) {
      report({ error: String(why?.message ?? why) });
      await sleep(2000);
    }
  }
}
