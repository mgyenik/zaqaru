// The debug server: sessions with no browser, and browsers' sessions beside
// them, all as one store over HTTP.
//
//   node web/headless.mjs [--port 7700] [--linger SECONDS]
//
//   GET  /store/sessions            the sessions
//   POST /store/sessions            { module, tape, snapshot, publish, demo, name }: open one here;
//                                   { bridge: true, name, demo }: a browser offering its own
//   GET  /store/sessions/ID/PATH    read a path of a session's store (`store.js`)
//   POST /store/sessions/ID/PATH    write one
//   POST /store/sessions/ID         null: close it
//   GET  /web/?session=ID&demo=NAME the debugger page, on that session
//
// A session opened here runs in a thread (`headless-thread.mjs`). One a
// browser offers stays in the browser: what is asked of it is queued for the
// page to fetch (`pending`) and answered when the page writes back
// (`answers`), for as long as the page holds a read of `present` open. Whoever asks cannot tell which kind they are talking to.
//
// With `--linger`, exits once there have been no sessions for that long.
//
// Listens on 127.0.0.1 only, and answers only pages this computer serves: a
// session runs whatever it is asked to and opens files by name, so a page
// from elsewhere must not reach it — neither by its own origin nor by a
// name of its own that resolves here.

import { createServer } from "node:http";
import { readFile, stat } from "node:fs/promises";
import { extname, isAbsolute, join, normalize } from "node:path";
import { fileURLToPath } from "node:url";
import { Worker } from "node:worker_threads";
import { demos } from "./demos.mjs";
import { pack, unpack } from "./remote.js";

const web = fileURLToPath(new URL(".", import.meta.url));
const option = (name, fallback) => {
  const at = process.argv.indexOf(`--${name}`);
  return at >= 0 ? process.argv[at + 1] : fallback;
};
const port = Number(option("port", process.env.ZAQARU_DEBUG_PORT ?? 7700));
const linger = Number(option("linger", 0));

const PENDING_MS = 20000; // how long a browser's fetch for work waits for some
const ARRIVE_MS = 10000; // how long a browser that has offered a session has to be present
const BODY_MAX = 256 * 1024 * 1024;

const sessions = new Map(); // id -> ThreadSession | BridgedSession
let nextId = 1;
let emptySince = Date.now();

/// Asks and answers matched by number, however they are carried.
class Asking {
  constructor() {
    this.next = 0;
    this.waiting = new Map();
  }
  ask(op, path, value) {
    const id = this.next++;
    return new Promise((resolve, reject) => {
      this.waiting.set(id, { resolve, reject });
      this.carry({ id, op, path, value });
    });
  }
  answered({ id, result, value, error }) {
    const waiting = this.waiting.get(id);
    this.waiting.delete(id);
    if (result === "ok") waiting?.resolve(value);
    else waiting?.reject(error);
  }
  end(why) {
    for (const { reject } of this.waiting.values()) reject(why);
    this.waiting.clear();
  }
}

class ThreadSession extends Asking {
  constructor(options) {
    super();
    this.where = "headless";
    this.thread = new Worker(new URL("./headless-thread.mjs", import.meta.url), { workerData: options });
    this.ready = new Promise((resolve, reject) => {
      this.thread.on("message", (message) => {
        if (message.ready === undefined) this.answered(message);
        else if (message.ready) resolve();
        else reject(message.error);
      });
      this.thread.on("error", (why) => {
        reject(String(why));
        this.gone(`the session died: ${why}`);
      });
      this.thread.on("exit", () => {
        reject("the session ended before it had loaded");
        this.gone("the session was closed");
      });
    });
  }
  carry(message) {
    this.thread.postMessage(message);
  }
  gone(why) {
    this.end(why);
    remove(this);
  }
  close() {
    return this.thread.terminate();
  }
}

class BridgedSession extends Asking {
  constructor() {
    super();
    this.where = "browser";
    this.queue = [];
    this.fetching = null;
    this.arriving = setTimeout(() => this.close(), ARRIVE_MS);
  }
  carry(message) {
    this.queue.push(message);
    this.fetching?.();
  }
  /// Held open for as long as the page is there: its closing is how the
  /// page's going is known. Not a silence, which means nothing — a worker
  /// re-executing a stretch of history fetches no work until it is done.
  present(response) {
    clearTimeout(this.arriving);
    return new Promise((resolve) => {
      this.leave = resolve;
      response.once("close", () => this.close());
    });
  }
  async pending() {
    if (!this.queue.length) {
      await new Promise((resolve) => {
        const timer = setTimeout(resolve, PENDING_MS);
        this.fetching = () => (clearTimeout(timer), resolve());
      });
      this.fetching = null;
    }
    return this.queue.splice(0);
  }
  close() {
    clearTimeout(this.arriving);
    this.leave?.(null);
    this.end("the browser holding this session has gone");
    remove(this);
  }
}

function remove(session) {
  if (sessions.get(session.id) !== session) return;
  sessions.delete(session.id);
  if (!sessions.size) emptySince = Date.now();
}

function add(session, { name, demo }) {
  session.id = `${session.where === "browser" ? "b" : "s"}${nextId++}`;
  session.demo = typeof demo === "string" && Object.hasOwn(demos, demo) ? demo : null;
  session.name = String(name ?? session.demo ?? "").slice(0, 100);
  sessions.set(session.id, session);
  return { id: session.id };
}

async function open({ module, tape = null, snapshot = null, publish = [], demo = null, name, every, budget, bridge }) {
  if (bridge) return add(new BridgedSession(), { name, demo });
  if (demo !== null) {
    if (!Object.hasOwn(demos, demo)) throw `the demos are ${Object.keys(demos).join(", ")}`;
    module ??= join(web, demos[demo].module);
    snapshot ??= demos[demo].snapshot ? join(web, demos[demo].snapshot) : null;
    if (!publish.length) publish = [demos[demo].port];
    if (demos[demo].snapshot) every ??= 10000000000;
  }
  if (!module) throw "opening a session wants a module, or a demo's name";
  for (const path of [module, tape, snapshot].filter(Boolean)) {
    if (!isAbsolute(path)) throw `${path} is not an absolute path`;
    if (!(await stat(path).catch(() => null))?.isFile()) throw `there is no file ${path}${demo ? `: \`just demos ${demo}\` builds it` : ""}`;
  }
  const session = new ThreadSession({ module, tape, snapshot, publish, every, budget });
  try {
    await session.ready;
  } catch (why) {
    await session.close();
    throw why;
  }
  return add(session, { name: name ?? demo ?? module.split("/").pop(), demo });
}

async function serve(op, parts, value, response) {
  if (!parts.length) return { name: "zaqaru-debug", paths: { sessions: "read: the sessions; write: open one", "sessions/{id}/{path}": "a session's own store: read `sessions/{id}/` for its paths" } };
  if (parts[0] !== "sessions") throw `nothing is served at ${parts.join("/")}`;
  if (parts.length === 1) {
    if (op === "write") return open(value ?? {});
    return [...sessions.values()].map(({ id, name, demo, where }) => ({ id, name, demo, where }));
  }
  const session = sessions.get(parts[1]);
  if (!session) throw `there is no session ${parts[1]}${sessions.size ? `: there is ${[...sessions.keys()].join(", ")}` : ""}`;
  const path = parts.slice(2);
  if (op === "write" && !path.length) {
    await session.close();
    return null;
  }
  if (session instanceof BridgedSession) {
    if (op === "read" && path[0] === "pending") return session.pending();
    if (op === "read" && path[0] === "present") return session.present(response);
    if (op === "write" && path[0] === "answers") return session.answered(value), null;
  }
  // An idle session's address with a slash after it is its root.
  return session.ask(op, path.filter((part, i) => part !== "" || i < path.length - 1), value);
}

/// Whether a request is this computer's own: asked for by its address or
/// `localhost`, and by no page or by one this computer serves.
const here = new Set(["127.0.0.1", "localhost"]);
function ours({ headers }) {
  const { host = "", origin } = headers;
  if (!here.has(host.replace(/:\d+$/, ""))) return false;
  if (headers["sec-fetch-site"] === "cross-site") return false;
  return origin === undefined || (URL.canParse(origin) && here.has(new URL(origin).hostname));
}

async function bodyOf(request) {
  const chunks = [];
  let length = 0;
  for await (const chunk of request) {
    length += chunk.length;
    if (length > BODY_MAX) throw "more than a write may hold";
    chunks.push(chunk);
  }
  return Buffer.concat(chunks).toString("utf8");
}

const types = { ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".mjs": "text/javascript", ".wasm": "application/wasm", ".css": "text/css" };

async function page(path, response) {
  const file = normalize(join(web, path.slice("/web/".length) || "index.html"));
  const held = file.startsWith(web) ? await readFile(file.endsWith("/") ? join(file, "index.html") : file).catch(() => null) : null;
  response.writeHead(held ? 200 : 404, { "content-type": types[extname(file)] ?? "application/octet-stream", "cache-control": "no-cache" });
  response.end(held ?? "not found");
}

const server = createServer(async (request, response) => {
  if (!ours(request)) {
    response.writeHead(403).end("this server answers only this computer's own pages and tools");
    return;
  }
  const { origin } = request.headers;
  if (origin) for (const [name, held] of [["origin", origin], ["methods", "GET, POST"], ["headers", "content-type"]]) response.setHeader(`access-control-allow-${name}`, held);
  if (request.method === "OPTIONS") return response.writeHead(204).end();
  try {
    const { pathname } = new URL(request.url, "http://127.0.0.1");
    if (pathname !== "/store" && !pathname.startsWith("/store/")) {
      if (pathname === "/") return response.writeHead(302, { location: "/web/" }).end();
      return pathname.startsWith("/web/") && request.method === "GET" ? await page(decodeURIComponent(pathname), response) : response.writeHead(404).end();
    }
    const parts = pathname.split("/").slice(2).map(decodeURIComponent);
    if (parts.at(-1) === "") parts.pop();
    let answer;
    try {
      const write = request.method === "POST";
      answer = { result: "ok", value: (await serve(write ? "write" : "read", parts, write ? unpack(await bodyOf(request)) : undefined, response)) ?? null };
    } catch (why) {
      answer = { result: "error", error: String(why?.message ?? why) };
    }
    response.writeHead(200, { "content-type": "application/json", "cache-control": "no-store" }).end(pack(answer));
  } catch (why) {
    if (!response.headersSent) response.writeHead(400);
    response.end(String(why));
  }
});
server.on("error", (why) => {
  console.error(why.code === "EADDRINUSE" ? `port ${port} is taken: --port, or ZAQARU_DEBUG_PORT, names another` : String(why));
  process.exit(1);
});
server.listen(port, "127.0.0.1", () => console.log(`zaqaru's debug server: http://127.0.0.1:${server.address().port}/store/`));
if (linger) setInterval(() => !sessions.size && Date.now() - emptySince > linger * 1000 && process.exit(0), 1000);
