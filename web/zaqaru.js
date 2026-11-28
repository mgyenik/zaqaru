// The host side of a zaqaru container, in JavaScript: the two imports the
// module needs, the mount table behind them, a tape to replay from, and
// snapshot and restore. An ES module with no dependencies, so the same code
// runs a container in a browser Worker and under Node for the smoke test.
//
// Every store can also `save()` its state as plain JSON and be rebuilt from
// it, which is how a booted container is written to a file and started from
// later (see `snapshot.js` and `preboot.mjs`).
//
// The wire shapes are the canonical ABI's, as `crates/guest/src/wire.rs`
// states them and `crates/host/src/lib.rs` writes them: a `list<u8>` is a
// `(pointer, length)` pair of u32s; `ll_read`'s return area is sixteen bytes
// — a result discriminant, then either an option discriminant and the bytes'
// pair, or the error message's pair; `ll_write`'s is twelve — a discriminant
// and one pair. Bytes handed to the guest are placed by calling its own
// `cabi_realloc`.

const encoder = new TextEncoder();
const decoder = new TextDecoder();

export const KIND = { RUNNING: 0, IDLE: 1, FINISHED: 2, STOPPED: 3 };

export function text(bytes) {
  return decoder.decode(bytes);
}

export function bytes(string) {
  return encoder.encode(string);
}

function key(path) {
  return path.map((segment) => text(segment)).join("/");
}

function segmentsOf(path) {
  return path.map((segment) => (typeof segment === "string" ? bytes(segment) : segment));
}

function sameBytes(a, b) {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}

function samePath(a, b) {
  return a.length === b.length && a.every((segment, i) => sameBytes(segment, b[i]));
}

/// Bytes as base64 and back, for state saved as JSON.
export function toBase64(data) {
  let binary = "";
  for (let i = 0; i < data.length; i += 0x8000) binary += String.fromCharCode.apply(null, data.subarray(i, i + 0x8000));
  return btoa(binary);
}

export function fromBase64(string) {
  const binary = atob(string);
  const data = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) data[i] = binary.charCodeAt(i);
  return data;
}

// ---- stores -----------------------------------------------------------------
//
// A store answers `read(path) -> Uint8Array | null` (null: nothing at that
// path) or throws a string (the store failed), and `write(path, data) ->
// path`. `snapshot()` copies its state, or returns null for state that
// cannot be copied.

/// Keeps every write and hands it back on read: the console, the log.
export class Sink {
  constructor(entries = new Map(), echo = null) {
    this.entries = entries;
    this.echo = echo;
  }
  read(path) {
    const held = this.entries.get(key(path));
    return held ? held.slice() : null;
  }
  write(path, data) {
    const k = key(path);
    const held = this.entries.get(k) ?? new Uint8Array(0);
    const joined = new Uint8Array(held.length + data.length);
    joined.set(held);
    joined.set(data, held.length);
    this.entries.set(k, joined);
    if (this.echo) this.echo(path, data);
    return path;
  }
  place(path, data) {
    this.entries.set(key(segmentsOf(path)), data);
  }
  snapshot() {
    return new Sink(new Map([...this.entries].map(([k, v]) => [k, v.slice()])), this.echo);
  }
  save() {
    return { kind: "sink", entries: [...this.entries].map(([k, v]) => [k, toBase64(v)]) };
  }
  static load(saved, echo = null) {
    return new Sink(new Map(saved.entries.map(([k, v]) => [k, fromBase64(v)])), echo);
  }
}

/// The host's clocks, as nanoseconds in decimal text.
export class Clock {
  constructor(started = performance.now()) {
    this.started = started;
  }
  read(path) {
    const last = text(path[path.length - 1]);
    if (last === "realtime_ns") return bytes(String(BigInt(Date.now()) * 1000000n));
    if (last === "monotonic_ns") return bytes(String(BigInt(Math.round((performance.now() - this.started) * 1e6))));
    return null;
  }
  write(path) {
    throw `${key(path)} is not writable`;
  }
  snapshot() {
    return new Clock(this.started);
  }
  /// The monotonic reading, so a container started from a file sees its
  /// clock continue from where it was rather than run backwards.
  save() {
    return { kind: "clock", monotonicMs: performance.now() - this.started };
  }
  static load(saved) {
    return new Clock(performance.now() - saved.monotonicMs);
  }
}

/// `/iso/shutdown`: whether the host asked the container to stop.
export class Shutdown {
  constructor(requested = false) {
    this.requested = requested;
    this.complete = null;
  }
  read(path) {
    if (text(path[path.length - 1]) === "requested") return this.requested ? bytes("1") : null;
    return null;
  }
  write(path, data) {
    if (text(path[path.length - 1]) === "complete") this.complete = text(data);
    return path;
  }
  snapshot() {
    const copy = new Shutdown(this.requested);
    copy.complete = this.complete;
    return copy;
  }
  save() {
    return { kind: "shutdown", requested: this.requested, complete: this.complete };
  }
  static load(saved) {
    const shutdown = new Shutdown(saved.requested);
    shutdown.complete = saved.complete;
    return shutdown;
  }
}

/// The runtime half of the isotope Server Protocol: the queue the host's
/// reads of the container's store wait in, and the Responses the kernel
/// writes back. Shared between a container and its snapshots, which is fine:
/// between turns the queue is empty.
export class Server {
  constructor() {
    this.next = 0;
    this.pending = [];
    this.responses = new Map();
  }
  /// Queues a read of `path`, or — with `data`, a string — a write.
  ask(path, data) {
    const id = this.next++;
    this.pending.push({ id, path, data });
    return id;
  }
  answer(id) {
    const held = this.responses.get(id);
    this.responses.delete(id);
    return held;
  }
  read(path) {
    const [, , what, which] = path.map((s) => text(s));
    if (what === "requests" && which === "pending") {
      const batch = this.pending.map(
        ({ id, path, data }) =>
          `{"op":${data === undefined ? '"read"' : '"write"'},"path":${JSON.stringify(path)},"data":${data === undefined ? "null" : JSON.stringify(data)},"respond_to":"/iso/server/responses/${id}"}`,
      );
      this.pending = [];
      return bytes(`[${batch.join(",")}]`);
    }
    if (what === "responses") {
      const held = this.responses.get(Number(which));
      return held ? held.slice() : null;
    }
    return null;
  }
  write(path, data) {
    const [, , what, which] = path.map((s) => text(s));
    if (what !== "responses") throw `${key(path)} is not writable`;
    this.responses.set(Number(which), data.slice());
    return path;
  }
  snapshot() {
    return this;
  }
  save() {
    return { kind: "server" };
  }
}

/// `/iso/net`, with the page as the only peer: the protocol the wasmtime
/// host speaks to real TCP, spoken instead to requests made by JavaScript.
///
/// The guest registers a listener by writing its port to `listen`, and is
/// told by the result path whether the port is published; it reads `events`
/// (or `wait/{ms}`, which here cannot wait and answers what there is) for
/// lines `open {conn} {port} {peer}`, `data {conn}`, `eof {conn}`; it pulls
/// bytes with `conn/{j}/rx/{room}`, pushes them with `conn/{j}/tx`, and
/// ends with `conn/{j}/ctl` holding `shutdown` or `close`. A request from
/// the page is one connection whose whole request is already in; its
/// promise resolves with everything the guest sent when the guest ends the
/// connection. The client's side stays open until then, as a browser's or
/// curl's would: nginx treats a client that half-closes while its request
/// is being proxied as one that went away, and answers nothing. (A test
/// may ask for the half-close with `halfClose`.) A request to a published
/// port the guest has not listened on yet waits, as a client retrying a
/// connection would, and connects the moment the guest registers the
/// listener.
///
/// Shared, not copied, by a snapshot: the edge is the world, and a
/// container restored from a checkpoint replays the world's answers from
/// the recording rather than asking the edge again.
export class Edge {
  constructor(published = []) {
    this.published = new Set(published);
    this.listening = new Set();
    this.events = [];
    this.connections = [];
    this.waiting = []; // requests to ports not yet listened on
    this.first = 0; // the id of connections[0]: ids continue across a save
  }
  publish(port) {
    this.published.add(port);
  }
  /// Whether the guest has registered a listener on a published port.
  reachable(port) {
    return this.listening.has(port);
  }
  /// Sends `request` to a guest listener on `port`, as one connection that
  /// then half-closes. Resolves with the guest's response when it ends the
  /// connection, or rejects if the port is not reachable.
  request(port, request, { halfClose = false } = {}) {
    return new Promise((resolve, reject) => {
      if (!this.published.has(port)) return reject(`port ${port} is not published`);
      if (this.listening.has(port)) this.connect(port, request, resolve, halfClose);
      else this.waiting.push({ port, request, resolve, halfClose });
    });
  }
  /// Opens a connection to `port` that stays open: a terminal's, or a
  /// browser-side peer's. What the guest writes reaches `onData` as it is
  /// written, and `onClose` is told once, when the guest closes; both run
  /// outside the Wasm import, so a consumer cannot re-enter the guest while
  /// it writes bytes. Answers a handle whose `send(bytes)` delivers more to
  /// the guest and whose `close()` is the page's end of file. A published
  /// port not yet listened on keeps the connection waiting, and what is
  /// sent waits with it.
  open(port, { onData = () => {}, onClose = () => {} } = {}) {
    if (!this.published.has(port)) throw new Error(`port ${port} is not reachable`);
    const connection = { id: null, incoming: new Uint8Array(0), outgoing: [], closed: false, ended: false, onData, onClose };
    const start = () => {
      connection.id = this.first + this.connections.length;
      this.connections.push(connection);
      this.events.push(`open ${connection.id} ${port} 127.0.0.1:${40000 + connection.id}`);
      if (connection.incoming.length) this.events.push(`data ${connection.id}`);
      if (connection.ended) this.events.push(`eof ${connection.id}`);
    };
    if (this.listening.has(port)) start();
    else this.waiting.push({ port, start });
    return {
      send: (data) => {
        if (connection.closed || connection.ended) throw new Error("connection is closed");
        if (connection.incoming.length + data.length > 64 * 1024 * 1024) throw new Error("connection input exceeds 64 MiB");
        const joined = new Uint8Array(connection.incoming.length + data.length);
        joined.set(connection.incoming);
        joined.set(data, connection.incoming.length);
        connection.incoming = joined;
        if (connection.id !== null) this.events.push(`data ${connection.id}`);
      },
      close: () => {
        if (connection.closed || connection.ended) return;
        connection.ended = true;
        if (connection.id !== null) this.events.push(`eof ${connection.id}`);
      },
    };
  }
  connect(port, request, resolve, halfClose) {
    const id = this.first + this.connections.length;
    this.connections.push({ incoming: request.slice(), outgoing: [], resolve, closed: false });
    this.events.push(`open ${id} ${port} 127.0.0.1:${40000 + id}`, `data ${id}`);
    if (halfClose) this.events.push(`eof ${id}`);
  }
  drain() {
    if (!this.events.length) return null;
    const batch = this.events.join("\n") + "\n";
    this.events = [];
    return bytes(batch);
  }
  read(path) {
    const [, , what, which, leaf, room] = path.map((s) => text(s));
    if (what === "events" || what === "wait") return this.drain();
    if (what === "conn" && leaf === "rx") {
      const connection = this.connections[Number(which) - this.first];
      if (!connection) return null;
      const taken = Math.min(Number(room) || 0, connection.incoming.length);
      const given = connection.incoming.slice(0, taken);
      connection.incoming = connection.incoming.slice(taken);
      return given;
    }
    return null;
  }
  write(path, data) {
    const [, , what, which, leaf] = path.map((s) => text(s));
    if (what === "listen") {
      const port = Number(text(data).trim());
      const published = this.published.has(port);
      if (published) {
        this.listening.add(port);
        const arrived = this.waiting.filter((w) => w.port === port);
        this.waiting = this.waiting.filter((w) => w.port !== port);
        for (const waiting of arrived) {
          if (waiting.start) waiting.start();
          else this.connect(port, waiting.request, waiting.resolve, waiting.halfClose);
        }
      }
      return segmentsOf(["iso", "net", published ? "listener" : "loopback", String(port)]);
    }
    if (what === "conn") {
      const connection = this.connections[Number(which) - this.first];
      if (!connection) throw "a connection that is not open";
      if (leaf === "tx") {
        const copy = data.slice();
        if (connection.onData) {
          const receive = connection.onData;
          queueMicrotask(() => receive(copy));
        }
        else connection.outgoing.push(copy);
      }
      else if (leaf === "ctl") {
        if (!connection.closed) {
          connection.closed = true;
          if (connection.onClose) {
            connection.incoming = new Uint8Array();
            const close = connection.onClose;
            delete connection.onData;
            delete connection.onClose;
            queueMicrotask(close);
            return path;
          }
          const total = connection.outgoing.reduce((n, part) => n + part.length, 0);
          const response = new Uint8Array(total);
          let at = 0;
          for (const part of connection.outgoing) {
            response.set(part, at);
            at += part.length;
          }
          connection.resolve(response);
        }
      } else throw "a connection operation with no name";
      return path;
    }
    throw `${key(path)} is not writable`;
  }
  snapshot() {
    // Replay reads come from the tape. Its writes must never reach live
    // browser peers (especially a notebook's still-open WebSocket).
    const replay = new Edge([...this.published]);
    replay.load(this.save());
    replay.write = (path, data) => text(path[2]) === "conn"
      ? path : Edge.prototype.write.call(replay, path, data);
    return replay;
  }
  /// What the guest knows of the edge: which ports it listens on, and how
  /// many connections it has been handed. Open connections are not saved —
  /// a container is written to a file when it is quiet.
  save() {
    return { kind: "edge", published: [...this.published], listening: [...this.listening], next: this.first + this.connections.length };
  }
  /// Applies a saved edge's guest-visible state to this one.
  load(saved) {
    for (const port of saved.published) this.published.add(port);
    for (const port of saved.listening) this.listening.add(port);
    this.first = saved.next;
    return this;
  }
}

// ---- the tape ---------------------------------------------------------------

/// Parses a tape `zaqaru run --record` wrote: `ZQT1`, a mode byte, a count,
/// then each entry as its path segments and its answer, length-prefixed.
export function parseTape(raw) {
  const view = new DataView(raw.buffer, raw.byteOffset, raw.byteLength);
  if (raw.length < 5 || text(raw.subarray(0, 4)) !== "ZQT1") throw "not a tape: the file does not begin with ZQT1";
  const bytecode = raw[4] !== 0;
  let at = 5;
  const word = () => {
    const held = view.getUint32(at, true);
    at += 4;
    return held;
  };
  const piece = () => {
    const length = word();
    const held = raw.subarray(at, at + length);
    at += length;
    return held;
  };
  const count = word();
  const entries = [];
  for (let i = 0; i < count; i++) {
    const segments = word();
    const path = [];
    for (let j = 0; j < segments; j++) path.push(piece());
    const kind = raw[at++];
    let answer;
    if (kind === 1) answer = { ok: piece() };
    else if (kind === 0) answer = { ok: null };
    else if (kind === 2) answer = { error: text(piece()) };
    else throw `a tape with an answer of kind ${kind}`;
    entries.push({ path, answer });
  }
  return { bytecode, entries };
}

// ---- the mount table --------------------------------------------------------

/// How much of an exchange's bytes the observation log keeps, as text
/// when they are text.
const PREVIEW = 96;

function preview(data) {
  if (!data || !data.length) return "";
  const head = data.subarray(0, PREVIEW);
  for (const byte of head) if ((byte < 0x20 && byte !== 0x0a && byte !== 0x0d && byte !== 0x09) || byte > 0x7e) return null;
  return text(head);
}

export class MountTable {
  constructor() {
    this.mounts = [];
    this.tape = null; // { entries, at } when replaying
    this.recording = null; // [] when recording
    this.server = null;
    /// How many syscalls the kernel has stamped on its timeline: the
    /// clock an observed exchange is placed by. See `observe`.
    this.syscalls = 0;
    this.observed = null; // [] when observing
  }
  mount(prefix, store) {
    this.mounts.push({ prefix: segmentsOf(prefix), store });
    this.mounts.sort((a, b) => b.prefix.length - a.prefix.length);
  }
  serve() {
    this.server = new Server();
    this.mount(["iso", "server"], this.server);
    return this.server;
  }
  replay(tape) {
    this.tape = { entries: tape.entries, at: 0 };
  }
  /// Starts keeping every answer given, in one shared array. A snapshot of
  /// a recording table is a *replay* over that same array from the cursor
  /// at the snapshot — so a container restored from a checkpoint of a live
  /// run re-executes against the answers the live run was actually given,
  /// which the array goes on accumulating as the live run continues.
  record() {
    this.recording = [];
    return this.recording;
  }
  /// Starts keeping a log of every exchange across the boundary, for a
  /// debugger's time axis: `{ op, path, syscall, bytes, text, error }`.
  ///
  /// `syscall` is the number of syscalls the kernel had stamped on its
  /// timeline when the exchange happened. The kernel stamps a syscall as
  /// it returns, so an exchange made *during* syscall N carries N and is
  /// placed at that syscall's instant — exact for the clock, entropy,
  /// console and network reads a syscall makes, and one syscall early
  /// for the few the kernel makes between turns (its poll of the
  /// network's events, of the shutdown switch), which land on the next
  /// stamp. The timeline itself, the trace and the server protocol are
  /// left out: the first two are the axis, not traffic on it.
  observe() {
    this.observed = [];
    return this.observed;
  }
  isLogPath(path) {
    return path.length >= 2 && text(path[0]) === "iso" && text(path[1]) === "log";
  }
  note(op, path, data, error) {
    if (!this.observed || this.isServerPath(path) || this.isLogPath(path)) return;
    this.observed.push({ op, path: key(path), syscall: this.syscalls, bytes: data ? data.length : 0, text: data ? preview(data) : null, error: error ?? null });
  }
  resolve(path) {
    return this.mounts.find(({ prefix }) => prefix.length <= path.length && samePath(prefix, path.slice(0, prefix.length)));
  }
  resolves(path) {
    return this.resolve(segmentsOf(path)) !== undefined;
  }
  isServerPath(path) {
    return path.length >= 2 && text(path[0]) === "iso" && text(path[1]) === "server";
  }
  /// `{ ok: Uint8Array | null }` or `{ error: string }`, as the tape holds it.
  read(path) {
    if (!this.isServerPath(path)) {
      if (this.tape) {
        const entry = this.tape.entries[this.tape.at++];
        let answer;
        if (!entry) answer = { error: `the tape ran out at ${key(path)}` };
        else if (!samePath(entry.path, path)) answer = { error: `the tape says ${key(entry.path)} and the run asked ${key(path)}` };
        else answer = entry.answer;
        this.note("read", path, answer.ok ?? null, answer.error);
        return answer;
      }
    }
    const found = this.resolve(path);
    let answer;
    if (!found) answer = { error: `nothing is mounted at ${key(path)}` };
    else {
      try {
        answer = { ok: found.store.read(path) };
      } catch (why) {
        answer = { error: String(why) };
      }
    }
    if (this.recording && !this.isServerPath(path)) this.recording.push({ path, answer });
    this.note("read", path, answer.ok ?? null, answer.error);
    return answer;
  }
  write(path, data) {
    if (path.length === 3 && this.isLogPath(path) && text(path[2]) === "timeline") this.syscalls++;
    // Where a run toward an instant has got to: for whoever waits on it,
    // not the container's own.
    if (path.length === 2 && text(path[0]) === "zaqaru" && text(path[1]) === "progress") {
      const [board, instructions, retired] = text(data).split(" ").map(Number);
      this.progress?.({ board, instructions, retired });
      return { ok: [] };
    }
    const found = this.resolve(path);
    if (!found) return { error: `nothing is mounted at ${key(path)}` };
    let answer;
    try {
      answer = { ok: found.store.write(path, data) };
    } catch (why) {
      answer = { error: String(why) };
    }
    this.note("write", path, data, answer.error);
    return answer;
  }
  /// What a sink holds, for the host reading back what the container wrote.
  readback(path) {
    const found = this.resolve(segmentsOf(path));
    if (!found) return null;
    return found.store.read(segmentsOf(path));
  }
  snapshot() {
    const copy = new MountTable();
    for (const { prefix, store } of this.mounts) {
      const held = store.snapshot();
      if (!held) throw `the store at ${key(prefix)} holds state a snapshot cannot copy`;
      copy.mounts.push({ prefix, store: held });
    }
    if (this.recording) copy.tape = { entries: this.recording, at: this.recording.length };
    else copy.tape = this.tape ? { entries: this.tape.entries, at: this.tape.at } : null;
    copy.server = this.server;
    // The syscall clock continues; the observation does not — a restored
    // container re-executes exchanges the live one already logged.
    copy.syscalls = this.syscalls;
    return copy;
  }
  /// Every store's state as JSON: what a container written to a file keeps
  /// of the host's side. Sinks named in `drop` are saved empty — the logs of
  /// a boot nobody can seek into.
  save({ drop = [] } = {}) {
    return {
      mounts: this.mounts.map(({ prefix, store }) => {
        const name = key(prefix);
        const saved = store.save();
        if (saved.kind === "sink" && drop.includes(name)) saved.entries = [];
        return { prefix: name, state: saved };
      }),
    };
  }
  /// A table rebuilt from `save()`'s output. The edge is the caller's — the
  /// world is not in the file — and takes the saved guest-visible state.
  static load(saved, { echo = null, edge = null } = {}) {
    const table = new MountTable();
    for (const { prefix, state } of saved.mounts) {
      const path = prefix.split("/");
      let store;
      if (state.kind === "sink") store = Sink.load(state, prefix === "iso/console" ? echo : null);
      else if (state.kind === "clock") store = Clock.load(state);
      else if (state.kind === "shutdown") store = Shutdown.load(state);
      else if (state.kind === "edge") {
        if (!edge) continue;
        store = edge.load(state);
      } else if (state.kind === "server") continue;
      // USB devices are the world's, like the edge: a file does not hold them.
      else if (state.kind === "usb") continue;
      else throw `a saved store of kind ${state.kind}`;
      table.mount(path, store);
    }
    table.serve();
    return table;
  }
}

/// The mounts a plain run needs: a console, a log, entropy, a clock, the
/// shutdown switch, the self store and the server. `seed` fixes the entropy.
export function standardMounts({ seed = 0x5a, echo = null, config = {}, edge = null } = {}) {
  const mounts = new MountTable();
  mounts.mount(["iso", "console"], new Sink(new Map(), echo));
  mounts.mount(["iso", "log"], new Sink());
  mounts.mount(["iso", "self"], new Sink());
  const random = new Sink();
  const entropy = new Uint8Array(32);
  if (seed === null) crypto.getRandomValues(entropy);
  else entropy.fill(seed);
  random.place(["iso", "random", "bytes", "32"], entropy);
  if (edge) mounts.mount(["iso", "net"], edge);
  mounts.mount(["iso", "random"], random);
  mounts.mount(["iso", "time"], new Clock());
  mounts.mount(["iso", "shutdown"], new Shutdown());
  const settings = new Sink();
  for (const [name, value] of Object.entries(config)) settings.place(["iso", "config", name], bytes(String(value)));
  mounts.mount(["iso", "config"], settings);
  mounts.serve();
  return mounts;
}

// ---- the container ----------------------------------------------------------

/// Per module, the pages a fresh instance's memory has that are not zero:
/// the image and the guest's data. A sparse snapshot holds only pages that
/// are not zero, so restoring one has to put back to zero any of these the
/// snapshot does not have.
const basePages = new WeakMap();

function nonZeroPages(memory) {
  const words = new Uint32Array(memory.buffer, memory.byteOffset, memory.byteLength >>> 2);
  const pages = new Set();
  for (let page = 0; page * 1024 < words.length; page++) {
    const end = Math.min((page + 1) * 1024, words.length);
    for (let i = page * 1024; i < end; i++) {
      if (words[i] !== 0) {
        pages.add(page);
        break;
      }
    }
  }
  return pages;
}

export class Container {
  constructor(module, instance, mounts) {
    this.module = module;
    this.instance = instance;
    this.mounts = mounts;
  }

  /// Compiles (if given bytes) and instantiates a container module against
  /// a mount table.
  static async instantiate(moduleOrBytes, mounts) {
    const module = moduleOrBytes instanceof WebAssembly.Module ? moduleOrBytes : await WebAssembly.compile(moduleOrBytes);
    if (!mounts.resolves(["iso", "log", "error"])) throw "nothing is mounted at /iso/log, so the kernel could not report an unimplemented syscall";
    const container = new Container(module, null, mounts);
    container.instance = await WebAssembly.instantiate(module, { env: container.imports() });
    return container;
  }

  get memory() {
    return this.instance.exports.memory;
  }

  /// A view of memory, fetched per use: the buffer detaches when the guest
  /// grows its memory.
  view() {
    return new DataView(this.memory.buffer);
  }

  readBytes(pointer, length) {
    return new Uint8Array(this.memory.buffer, pointer, length).slice();
  }

  readPath(pointer, count) {
    const view = this.view();
    const path = [];
    for (let i = 0; i < count; i++) {
      const segmentPointer = view.getUint32(pointer + i * 8, true);
      const segmentLength = view.getUint32(pointer + i * 8 + 4, true);
      path.push(this.readBytes(segmentPointer, segmentLength));
    }
    return path;
  }

  /// Places bytes in guest memory through the guest's own allocator.
  place(data, align = 1) {
    const pointer = this.instance.exports.cabi_realloc(0, 0, align, data.length);
    if (data.length) new Uint8Array(this.memory.buffer, pointer, data.length).set(data);
    return pointer;
  }

  imports() {
    return {
      ll_read: (path, pathLength, result) => {
        const answer = this.mounts.read(this.readPath(path, pathLength));
        const view = this.view();
        if (answer.error !== undefined) {
          const message = bytes(answer.error);
          const placed = this.place(message);
          const v = this.view();
          v.setUint32(result, 1, true);
          v.setUint32(result + 4, placed, true);
          v.setUint32(result + 8, message.length, true);
          v.setUint32(result + 12, 0, true);
        } else if (answer.ok === null) {
          view.setUint32(result, 0, true);
          view.setUint32(result + 4, 0, true);
          view.setUint32(result + 8, 0, true);
          view.setUint32(result + 12, 0, true);
        } else {
          const placed = this.place(answer.ok);
          const v = this.view();
          v.setUint32(result, 0, true);
          v.setUint32(result + 4, 1, true); // option: some
          v.setUint32(result + 8, placed, true);
          v.setUint32(result + 12, answer.ok.length, true);
        }
      },
      ll_write: (path, pathLength, data, dataLength, result) => {
        const answer = this.mounts.write(this.readPath(path, pathLength), this.readBytes(data, dataLength));
        if (answer.error !== undefined) {
          const message = bytes(answer.error);
          const placed = this.place(message);
          const v = this.view();
          v.setUint32(result, 1, true);
          v.setUint32(result + 4, placed, true);
          v.setUint32(result + 8, message.length, true);
        } else {
          // The result path as a list of pairs, which the guest does not
          // read; placed anyway so the area is a well-formed value.
          const segments = answer.ok;
          const records = new Uint8Array(segments.length * 8);
          const recordsView = new DataView(records.buffer);
          segments.forEach((segment, i) => {
            const placed = this.place(segment);
            recordsView.setUint32(i * 8, placed, true);
            recordsView.setUint32(i * 8 + 4, segment.length, true);
          });
          const placed = this.place(records, 4);
          const v = this.view();
          v.setUint32(result, 0, true);
          v.setUint32(result + 4, placed, true);
          v.setUint32(result + 8, segments.length, true);
        }
      },
    };
  }

  /// A turn's answer. An idle one says how long the container can be left
  /// before anything in it waits on time — `wait`, in milliseconds, or
  /// `Infinity` when nothing does — so a host can sleep for that rather than
  /// guess.
  decode(word) {
    const kind = word & 0xff;
    const wait = kind === KIND.IDLE ? (word >>> 8) & 0xffffff : null;
    return {
      kind,
      status: kind === KIND.FINISHED ? (word >> 8) & 0xff : null,
      wait: wait === null ? null : wait === 0xffffff ? Infinity : wait / 1000,
    };
  }

  /// Runs until the container has retired `until` instructions in total,
  /// finished, or idled once; negative runs to completion. The first call
  /// boots.
  step(until) {
    return this.decode(this.instance.exports.zaqaru_run(BigInt(until)));
  }

  /// Runs to exactly `target` retired instructions and holds the machine
  /// there, for reading; not for continuing.
  stopAt(target) {
    return this.decode(this.instance.exports.zaqaru_stop_at(BigInt(target)));
  }

  /// Runs until the board stands at an instant of its own and holds it
  /// there, for reading: `{ instructions }`, just after the board's
  /// instruction of that count, or `{ time }`, the first instruction
  /// boundary at or after that many picoseconds of its simulated time. The
  /// container's count of instructions doesn't name such an instant — an
  /// idle container retires none while its board runs on — so this runs
  /// turns, idle ones too, to the one the board arrives in. Not past
  /// `bound` of the container's instructions, if given: whoever asks reads
  /// where the board got to. Not for continuing.
  ///
  /// `progress({ board, instructions, retired })`, if given, is told where
  /// it has got to as it goes: the board's time and instructions, the
  /// container's.
  stopAtBoard({ instructions, time }, bound = -1, progress = null) {
    const [kind, target] = instructions !== undefined ? [0, instructions] : [1, time];
    this.mounts.progress = progress;
    try {
      return this.decode(this.instance.exports.zaqaru_stop_at_board(kind, BigInt(target), BigInt(bound)));
    } finally {
      this.mounts.progress = null;
    }
  }

  /// Runs to completion; answers the exit status.
  boot() {
    for (;;) {
      const turn = this.step(-1);
      if (turn.kind === KIND.FINISHED) return turn.status;
    }
  }

  /// Reads a path of the container's own store — or writes `data` to it,
  /// for the few paths that take a write; answers the Response text.
  ask(path, data) {
    if (!this.mounts.server) throw "nothing is mounted at /iso/server";
    const id = this.mounts.server.ask(path, data);
    this.step(0);
    const answer = this.mounts.server.answer(id);
    if (!answer) throw `the container did not answer the ${data === undefined ? "read" : "write"} of ${path}`;
    return text(answer);
  }

  /// Writes `data` to a path of the container's store; answers the value
  /// on `ok`, or throws.
  put(path, data) {
    const response = JSON.parse(this.ask(path, data));
    if (response.result !== "ok") throw `${path}: ${response.error?.type}: ${response.error?.message}`;
    return response.value;
  }

  /// The container's answer to a read, parsed: the value on `ok`, or a
  /// thrown error.
  value(path) {
    const response = JSON.parse(this.ask(path));
    if (response.result !== "ok") throw `${path}: ${response.error?.type}: ${response.error?.message}`;
    return response.value;
  }

  readback(path) {
    return this.mounts.readback(path);
  }

  /// The Block's manifest, as the module declares it.
  manifest() {
    const pointer = this.instance.exports.manifest();
    const all = new Uint8Array(this.memory.buffer, pointer);
    let end = 0;
    while (all[end] !== 0) end++;
    return text(all.subarray(0, end));
  }

  /// The pages of the guest block written since the last call, as a bitmap
  /// (bit `page % 32` of word `page / 32`), copied out; null from a module
  /// that keeps no such log.
  written() {
    const exported = this.instance.exports.zaqaru_written;
    if (!exported) return null;
    const pointer = exported();
    const count = new DataView(this.memory.buffer).getUint32(pointer, true);
    return new Uint32Array(this.memory.buffer, pointer + 4, count).slice();
  }

  /// The memory only the guest writes and the memory the kernel never
  /// writes again, as runs of whole pages, `[start, end)`: `{ guest, frozen }`.
  pageLayout() {
    const layout = this.value("layout");
    const page = (address) => Number(BigInt(address)) / 4096;
    const runs = (ranges) =>
      ranges.map(({ start, end }) => [Math.ceil(page(start)), Math.floor(page(end))]).filter(([start, end]) => start < end);
    const guest = [layout.guest_block, ...(layout.program_region ? [layout.program_region] : [])];
    return { guest: runs(guest), frozen: runs(layout.frozen ?? []) };
  }

  get stackPointer() {
    return this.instance.exports.__stack_pointer.value;
  }

  /// The whole container, between turns: memory, the one global, the host's
  /// side of the boundary.
  snapshot() {
    return {
      memory: new Uint8Array(this.memory.buffer).slice(),
      stackPointer: this.stackPointer,
      mounts: this.mounts.snapshot(),
    };
  }

  /// A container standing where the snapshot was taken: a fresh instance of
  /// the same module, grown to the snapshot's size, memory copied back.
  ///
  /// The snapshot is either dense — `memory`, as [`snapshot`] makes — or
  /// sparse — `pages`, a map from 4 KiB page index to bytes, and `length` —
  /// as a checkpoint store keeps. A fresh memory is zero, so sparse pages
  /// are written straight in.
  async restore(snapshot) {
    return Container.fromSnapshot(this.module, snapshot);
  }

  /// A container standing where a snapshot was taken, from a module. The
  /// snapshot's mount table is copied, so the snapshot stays good for the
  /// next restore: a restored container moves its own table's tape cursor.
  static fromSnapshot(module, snapshot) {
    return Container.build(module, snapshot, snapshot.mounts.snapshot());
  }

  /// A container continuing from a file (`snapshot.js`), against a mount
  /// table built for it — `MountTable.load` of the file's saved state, with
  /// this run's edge, recording if this run records. Not copied: a copy of
  /// a recording table is a replay over its recording, which is right for
  /// a checkpoint and wrong for a run that is only beginning.
  static continueFrom(module, file, mounts) {
    return Container.build(module, file, mounts);
  }

  /// Sparse pages mean one of two things. A checkpoint's map holds every
  /// page that is not zero, so a page absent from it is zero — including
  /// one the fresh module has data in. A file's map (`relative`) holds the
  /// pages that differ from a fresh instance, so a page absent from it is
  /// the fresh instance's.
  static async build(module, snapshot, mounts) {
    const container = new Container(module, null, mounts);
    container.instance = await WebAssembly.instantiate(module, { env: container.imports() });
    const fresh = new Uint8Array(container.memory.buffer);
    if (!basePages.has(module)) basePages.set(module, nonZeroPages(fresh));
    const have = container.memory.buffer.byteLength;
    const want = snapshot.memory ? snapshot.memory.length : snapshot.length;
    if (want < have) throw "the snapshot's memory is smaller than a fresh instance's";
    if (want > have) container.memory.grow(Math.ceil((want - have) / 65536));
    const target = new Uint8Array(container.memory.buffer);
    if (snapshot.memory) target.set(snapshot.memory);
    else {
      if (!snapshot.relative) for (const page of basePages.get(module)) if (!snapshot.pages.has(page)) target.fill(0, page * 4096, (page + 1) * 4096);
      for (const [page, bytes] of snapshot.pages) target.set(bytes.subarray(0, Math.min(bytes.length, want - page * 4096)), page * 4096);
    }
    if (container.stackPointer !== snapshot.stackPointer) throw "the guest left state on its stack";
    return container;
  }
}
