// What an app's JavaScript half (PebbleKit JS) finds on the phone: `Pebble`,
// `localStorage` and `navigator.geolocation`. It runs in a frame of its own
// that the browser keeps apart from the page (companion.js makes it), and all
// that crosses is messages: the app is somebody's code, not this page's.
//
// A plain script, not a module: the frame has it as text.
(() => {
  /// A Pebble dictionary: how many tuples, then each one's key, type (bytes,
  /// text, unsigned, signed), length and value, the low byte first.
  const encode = (dictionary, keys) => {
    const out = [];
    const put = (value, bytes) => {
      for (let i = 0; i < bytes; i++) out.push((value >>> (8 * i)) & 0xff);
    };
    const entries = Object.entries(dictionary).filter(([, value]) => value !== undefined && value !== null);
    put(entries.length, 1);
    for (const [name, value] of entries) {
      const key = Object.hasOwn(keys, name) ? keys[name] : /^\d+$/.test(name) ? Number(name) : null;
      if (key === null) throw new Error(`\`${name}\` is not one of the app's message keys`);
      put(key, 4);
      if (typeof value === "string") {
        const text = new TextEncoder().encode(value);
        put(1, 1);
        put(text.length + 1, 2);
        out.push(...text, 0);
      } else if (typeof value === "number" || typeof value === "boolean") {
        put(3, 1);
        put(4, 2);
        put(Number(value) | 0, 4);
      } else if (Array.isArray(value) || ArrayBuffer.isView(value) || value instanceof ArrayBuffer) {
        const bytes = [];
        for (const item of value instanceof ArrayBuffer ? new Uint8Array(value) : value) {
          if (typeof item === "string") bytes.push(...new TextEncoder().encode(item));
          else bytes.push(item & 0xff);
        }
        put(0, 1);
        put(bytes.length, 2);
        for (const byte of bytes) out.push(byte);
      } else throw new Error(`\`${name}\` is neither a number, text nor bytes`);
    }
    return Uint8Array.from(out);
  };

  /// One, as an app's script is handed it: by its keys' names, and by their
  /// numbers too, which do not show among its properties if it has a name.
  const decode = (bytes, keys) => {
    const names = new Map(Object.entries(keys).map(([name, key]) => [key, name]));
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const payload = {};
    for (let n = 0, at = 1; n < bytes[0]; n++) {
      const key = view.getUint32(at, true);
      const type = bytes[at + 4];
      const length = view.getUint16(at + 5, true);
      at += 7;
      const data = bytes.subarray(at, at + length);
      let value = Array.from(data);
      if (type === 1) {
        const end = data.indexOf(0);
        value = new TextDecoder().decode(end < 0 ? data : data.subarray(0, end));
      } else if (type === 2) value = length === 4 ? view.getUint32(at, true) : length === 2 ? view.getUint16(at, true) : view.getUint8(at);
      else if (type === 3) value = length === 4 ? view.getInt32(at, true) : length === 2 ? view.getInt16(at, true) : view.getInt8(at);
      at += length;
      const name = names.get(key);
      if (name === undefined) payload[key] = value;
      else {
        payload[name] = value;
        Object.defineProperty(payload, key, { value });
      }
    }
    return payload;
  };

  if (typeof window === "undefined") {
    globalThis.dictionaries = { encode, decode };
    return;
  }

  const host = window.parent;
  const tell = (type, more = {}) => host.postMessage({ type, ...more }, "*");
  const listeners = new Map();
  const asked = new Map(); // what waits for the host's answer: number → [done, failed]
  let next = 0;
  let keys = {};
  let watch = {};
  let uuid = "";

  const shown = (value) => {
    if (typeof value === "string") return value;
    if (value instanceof Error) return value.stack ?? String(value);
    try {
      return JSON.stringify(value) ?? String(value);
    } catch {
      return String(value);
    }
  };
  for (const level of ["log", "info", "warn", "error", "debug"]) {
    const own = console[level].bind(console);
    console[level] = (...said) => {
      own(...said);
      tell("log", { level, text: said.map(shown).join(" ") });
    };
  }
  window.addEventListener("error", (event) => tell("log", { level: "error", text: `${event.message}${event.lineno ? ` (${event.filename.split("/").at(-1)}:${event.lineno})` : ""}` }));
  window.addEventListener("unhandledrejection", (event) => tell("log", { level: "error", text: shown(event.reason) }));

  const fire = (type, more = {}) => {
    for (const listener of [...(listeners.get(type) ?? [])]) {
      try {
        listener({ type, ...more });
      } catch (error) {
        console.error(error);
      }
    }
  };
  const ask = (type, more, done, failed) => {
    const id = ++next;
    asked.set(id, [done, failed]);
    tell(type, { id, ...more });
    return id;
  };
  const listen = (type, listener) => listeners.set(type, [...(listeners.get(type) ?? []), listener]);
  const unlisten = (type, listener) => listeners.set(type, (listeners.get(type) ?? []).filter((one) => one !== listener));
  // What needs Pebble's own servers.
  const nowhere = (done, failed) => setTimeout(() => failed?.("this phone has no Pebble account"));

  window.Pebble = {
    addEventListener: listen,
    removeEventListener: unlisten,
    on: listen,
    off: unlisten,
    sendAppMessage(dictionary, done, failed) {
      const data = encode(dictionary, keys);
      const answer = (then) => (result) => then?.({ type: "", data: { transactionId: id }, ...result });
      const id = ask("message", { data }, answer(done), answer(failed));
      return id;
    },
    showSimpleNotificationOnPebble: (title, body) => tell("notify", { title: String(title), body: String(body ?? "") }),
    openURL: (url) => tell("open", { url: String(url) }),
    getActiveWatchInfo: () => ({ ...watch, firmware: { ...watch.firmware } }),
    getAccountToken: () => "",
    getWatchToken: () => uuid.replace(/-/g, ""),
    getTimelineToken: nowhere,
    timelineSubscribe: (topic, done, failed) => nowhere(done, failed),
    timelineUnsubscribe: (topic, done, failed) => nowhere(done, failed),
    timelineSubscriptions: nowhere,
    appGlanceReload: (slices, done, failed) => setTimeout(() => failed?.(slices, "this phone has no app glances")),
  };

  /// The app's own storage, kept by the page, as the frame may have none.
  const storage = (kept) => {
    const items = new Map(Object.entries(kept));
    const changed = () => tell("store", { items: Object.fromEntries(items) });
    const methods = {
      getItem: (name) => items.get(String(name)) ?? null,
      setItem(name, value) {
        items.set(String(name), String(value));
        changed();
      },
      removeItem(name) {
        items.delete(String(name));
        changed();
      },
      clear() {
        items.clear();
        changed();
      },
      key: (n) => [...items.keys()][n] ?? null,
    };
    return new Proxy({}, {
      get: (_, name) => (Object.hasOwn(methods, name) ? methods[name] : name === "length" ? items.size : items.get(name)),
      set: (_, name, value) => (methods.setItem(name, value), true),
      deleteProperty: (_, name) => (methods.removeItem(name), true),
      has: (_, name) => Object.hasOwn(methods, name) || items.has(name),
      ownKeys: () => [...items.keys()],
      getOwnPropertyDescriptor: (_, name) => (items.has(name) ? { value: items.get(name), writable: true, enumerable: true, configurable: true } : undefined),
    });
  };

  const watching = new Map();
  const locate = (done, failed, options) => ask("locate", { options: { enableHighAccuracy: options?.enableHighAccuracy, timeout: options?.timeout, maximumAge: options?.maximumAge } }, done, failed);
  Object.defineProperty(navigator, "geolocation", {
    configurable: true,
    value: {
      getCurrentPosition: (done, failed, options) => void locate(done, failed, options),
      watchPosition(done, failed, options) {
        const id = ++next;
        const look = () => locate(done, failed, options);
        watching.set(id, setInterval(look, 60000));
        look();
        return id;
      },
      clearWatch(id) {
        clearInterval(watching.get(id));
        watching.delete(id);
      },
    },
  });

  window.addEventListener("message", ({ source, data }) => {
    if (source !== host) return;
    if (data.type === "start") {
      ({ keys, watch, uuid } = data);
      const kept = storage(data.items);
      Object.defineProperty(window, "localStorage", { configurable: true, get: () => kept });
      try {
        (0, eval)(`${data.script}\n//# sourceURL=pebble-js-app.js`);
      } catch (error) {
        console.error(error);
      }
      fire("ready", { ready: true });
    } else if (data.type === "answer") {
      const [done, failed] = asked.get(data.id) ?? [];
      asked.delete(data.id);
      try {
        (data.ok ? done : failed)?.(data.result);
      } catch (error) {
        console.error(error);
      }
    } else if (data.type === "appmessage") fire("appmessage", { payload: decode(data.data, keys) });
    else if (data.type === "showConfiguration") {
      fire("showConfiguration");
      fire("settings_webui_allowed");
    } else if (data.type === "webviewclosed") fire("webviewclosed", { response: data.response });
  });
  tell("loaded");
})();
