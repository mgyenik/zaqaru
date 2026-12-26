// A session as a store: everything `session.js` can say or do, as reads and
// writes of paths. The container inside is already a store — its processes,
// its board, its memory — and this puts it under the instant it is read at,
// beside the few things that are the session's own: running and pausing the
// live run, typing at a port, finding when something happened.
//
// It is what every tool speaks, wherever the session is: the headless
// server's thread and the browser's Worker both serve these paths, and a
// page looking at a session that is not its own reads its messages here
// too, under `clients`.
//
// A read answers `{ at, value }`, `at` the instant it is true of: the
// container's instructions, and the board's own time in picoseconds, null
// with no board. A refusal is a throw of a string.

import { fieldOf } from "./field.js";
import { advance, attach, boardAt, console_, detach, failed, handle, pause, from as from_, read as readOf, restoreBefore, run, stand, standing, wake, yieldNow } from "./session.js";

/// What the store serves: the session's own manifest, in the shape of the
/// container's (`now/meta` and `interface` for that).
export const PATHS = {
  "": { read: "this list" },
  status: { read: "whether the run is live, running or finished, where it began and has got to, the ports listened on, and the board's state in brief" },
  interface: { read: "every path the container serves and what it means: read them under an instant, below" },
  "now/{path}": { read: "a path of the container's, where the run has got to" },
  "at/{instructions}/{path}": { read: "a path of the container's, as it was when it had retired so many instructions" },
  "board-at/{ps}/{path}": { read: "a path of the container's, as it was at an instant of its board's time, in picoseconds" },
  "followed/{ps}/{path}": { read: "the same, with where the board's values go followed on the way: what `board/why/{address}` and `board/tagged` answer from" },
  "followed/{ps}/{from}/{path}": { read: "the same, with every value followed from an earlier instant: what `board/derive/{address}` and `board/influences/{address}` answer from" },
  "console/{stream}": { read: "what the container has written to `stdout` or `stderr`" },
  "log/{name}/{since}": { read: "the lines from one on of the syscall `timeline` or `debug` trace, or the kernel's `error` log" },
  "terminal/{port}": { write: "text typed at a port of the container's, on a connection held open; answers where in its transcript the answer will begin" },
  "terminal/{port}/{since}": { read: "what the connection has been sent from a character on" },
  "http/{port}": { write: "a whole HTTP request, as text; answers the whole response" },
  control: { write: '`"run"`, `"pause"`, or `{"instructions": N}` or `{"ps": N}` to run a paused run on by that much and pause it again' },
  find: { write: '`{"path", "field", "op", "value", "from", "to", "by"}`: the first instant after `from`, in the unit `by` names (`ps` or `instructions`), at which a field of a path `changes`, or is `==`, `!=`, `<`, `>`, or `contains` a value' },
  "clients/{name}/requests": { write: "a list of a page's messages to the session" },
  "clients/{name}/events/{since}": { read: "the session's messages to a page, from one on; waits for there to be one" },
};

const RUN_SLICE = 4000000;
const LINES = 2000; // the most a read of a log answers with

function whole(string, what) {
  const number = Number(string);
  if (string === "" || !Number.isSafeInteger(number) || number < 0) throw `${what} is a whole number, not \`${string}\``;
  return number;
}

function boardTime(container) {
  try {
    return container.value("board").time_ps ?? null;
  } catch {
    return null;
  }
}

function instant(container) {
  return { instructions: container.value("statistics").retired, board_ps: boardTime(container) };
}

function answer(container, path) {
  const { value, error } = readOf(container, path, path);
  if (error !== undefined) throw error;
  return { at: instant(container), value };
}

// The container last stood in the past, kept because questions come in
// runs: ten reads of one instant restore it once.
let stood = { key: null, container: null };
async function past(key, make) {
  if (stood.key === key) return stood.container;
  stood = { key: null, container: null };
  const container = await make();
  stood = { key, container };
  return container;
}

function loaded() {
  const now = standing();
  if (!now.live && !now.frontier) throw "nothing is loaded";
  return now;
}

async function boardContainer(ps, follow) {
  const now = loaded();
  if (now.live) {
    if (now.board?.time_ps === undefined) throw "the container has no board, so it has no board time: name the instant by instructions";
    if (ps > now.board.time_ps) throw `the board has only got to ${now.board.time_ps} ps: \`control\` runs it on`;
  }
  return past(`${ps} ${JSON.stringify(follow)}`, () => boardAt({ time: ps, follow }));
}

/// Reads a path; `parts` are its segments.
export async function read(parts) {
  const [head, ...rest] = parts;
  if (!head) return PATHS;
  if (head === "status") return status();
  if (head === "interface") {
    const now = loaded();
    return JSON.parse((now.container ?? (await stand(now.frontier))).manifest()).paths;
  }
  if (head === "now") {
    const now = loaded();
    return answer(now.container ?? (await past(`at ${now.frontier}`, () => stand(now.frontier))), rest.join("/"));
  }
  if (head === "at") {
    const now = loaded();
    const at = whole(rest[0], "an instant");
    if (at < now.origin) throw `the run's history begins at instruction ${now.origin}`;
    if (at > now.frontier) throw `the run has only got to instruction ${now.frontier}${now.live ? ": `control` runs it on" : ", its end"}`;
    const path = rest.slice(1).join("/");
    return answer(at === now.frontier && now.container ? now.container : await past(`at ${at}`, () => stand(at)), path);
  }
  if (head === "board-at") return answer(await boardContainer(whole(rest[0], "a board time"), false), rest.slice(1).join("/"));
  if (head === "followed") {
    const ps = whole(rest[0], "a board time");
    if (/^\d+$/.test(rest[1])) return answer(await boardContainer(ps, { from: whole(rest[1], "a board time") }), rest.slice(2).join("/"));
    return answer(await boardContainer(ps, true), rest.slice(1).join("/"));
  }
  if (head === "console") {
    const now = loaded();
    if (rest[0] !== "stdout" && rest[0] !== "stderr") throw "the console's streams are stdout and stderr";
    return console_(now.container ?? (await stand(now.frontier)), rest[0]);
  }
  if (head === "log") return log(rest[0], whole(rest[1] ?? "0", "a line"));
  if (head === "terminal") {
    const port = whole(rest[0], "a port");
    const terminal = terminals.get(port);
    if (!terminal) throw `nothing has been typed at port ${port} yet`;
    return { text: terminal.text.slice(whole(rest[1] ?? "0", "a character")), next: terminal.text.length, closed: terminal.closed };
  }
  if (head === "clients" && rest[1] === "events") return events(rest[0], whole(rest[2], "an event"));
  throw `the session serves no ${parts.join("/")}: read \`\` for what it does, and the container's own paths under \`now/\``;
}

/// Writes a value to a path; answers what came of it.
export async function write(parts, value) {
  const [head, ...rest] = parts;
  if (head === "control") return control(value);
  if (head === "find") return find(value);
  if (head === "terminal") return type(whole(rest[0], "a port"), String(value));
  if (head === "http") {
    const { edge, live } = loaded();
    if (!live) throw "a replayed run takes no requests";
    const response = edge.request(whole(rest[0], "a port"), new TextEncoder().encode(String(value)));
    wake();
    return new TextDecoder().decode(await response);
  }
  if (head === "clients" && rest[1] === "requests") {
    const { client } = peerOf(rest[0]);
    for (const message of value) handle(client, message);
    return null;
  }
  throw `the session takes no writes at ${parts.join("/")}`;
}

function status() {
  const { container, board, edge, ...now } = standing();
  return {
    ...now,
    listening: edge ? [...edge.listening] : [],
    board: board && { name: board.name, state: board.state, time_ps: board.time_ps },
  };
}

async function log(name, since) {
  if (!["timeline", "debug", "error"].includes(name)) throw "the logs are timeline, debug and error";
  const now = loaded();
  const container = now.container ?? (await past(`at ${now.frontier}`, () => stand(now.frontier)));
  const held = container.readback(["iso", "log", name]);
  const lines = held ? new TextDecoder().decode(held).split("\n").filter(Boolean) : [];
  return { lines: lines.slice(since, since + LINES), next: Math.min(lines.length, since + LINES), total: lines.length };
}

// ---- driving the live run -----------------------------------------------------

async function control(what) {
  const now = loaded();
  if (!now.live) throw "a replayed run is fixed: only instants of it can be read";
  if (what === "pause") await pause();
  else if (now.finished !== null) throw `the container exited ${now.finished}`;
  else if (what === "run") run().catch(failed);
  else if (what?.instructions !== undefined || what?.ps !== undefined) {
    if (now.running) throw "the run is going on by itself: pause it first";
    if (what.instructions !== undefined) await advance(whole(what.instructions, "`instructions`"));
    else {
      if (typeof now.board?.time_ps !== "number") throw "the container has no board to run by the time of";
      const until = now.board.time_ps + whole(what.ps, "`ps`");
      run().catch(failed);
      for (;;) {
        await yieldNow();
        const then = standing();
        if (!then.running || then.board.time_ps >= until) break;
      }
      await pause();
    }
  } else throw 'control takes "run", "pause", {"instructions": N} or {"ps": N}';
  return status();
}

const terminals = new Map(); // port -> { handle, text, closed }

function type(port, typed) {
  const { live, edge } = loaded();
  if (!live) throw "a replayed run takes no typing";
  let terminal = terminals.get(port);
  if (!terminal || terminal.closed) {
    const decoder = new TextDecoder();
    const opened = { text: terminal?.text ?? "", closed: false };
    opened.handle = edge.open(port, {
      onData: (data) => (opened.text += decoder.decode(data, { stream: true })),
      onClose: () => (opened.closed = true),
    });
    terminals.set(port, (terminal = opened));
  }
  const since = terminal.text.length;
  if (typed) terminal.handle.send(new TextEncoder().encode(typed));
  wake();
  return { since };
}

// ---- finding when ---------------------------------------------------------------

const OPS = {
  changes: (now, value, before) => JSON.stringify(now) !== JSON.stringify(before),
  "==": (now, value) => JSON.stringify(now) === JSON.stringify(value),
  "!=": (now, value) => JSON.stringify(now) !== JSON.stringify(value),
  ">": (now, value) => typeof now === "number" && now > value,
  "<": (now, value) => typeof now === "number" && now < value,
  contains: (now, value) => now !== undefined && (typeof now === "string" ? now : JSON.stringify(now)).includes(value),
};
const FINE = { ps: 1e8, instructions: 1000 }; // how closely an instant is told

/// The first instant at which a question is answered yes. The recording is
/// run through once, a turn at a time, asking at the end of each; the turn
/// it became true in is then halved until the instant is known to `FINE`.
/// What becomes true and false again within one turn is not seen, which
/// `looked_every` in the answer lets the asker judge.
async function find({ path, field = "", op = "changes", value, from, to, by }) {
  const now = loaded();
  const test = OPS[op];
  if (!test) throw `the comparisons are ${Object.keys(OPS).join(", ")}`;
  if (!path) throw "find wants a path of the container's to read";
  by ??= typeof now.board?.time_ps === "number" ? "ps" : "instructions";
  if (!FINE[by]) throw "`by` is ps or instructions";
  const board = by === "ps";
  const end = Math.min(to ?? Infinity, board ? (now.board?.time_ps ?? Infinity) : now.frontier);
  const start = from ?? (board ? 0 : now.origin);
  if (start > end) throw `there is nothing after ${start} yet: the run has got to ${end}`;
  const look = (container) => {
    const { value: whole, error } = readOf(container, path, path);
    return error === undefined ? fieldOf(whole, field) : undefined;
  };
  const position = (container) => (board ? (boardTime(container) ?? 0) : container.value("statistics").retired);

  // A container run on, a turn at a time, to the first turn's end at or
  // past an instant: the same turns each time.
  const reach = async (where) => {
    const container = await restoreBefore(board ? { time: where } : { at: where });
    while (position(container) < where && turn(container, now.frontier, board ? Infinity : where)) await yieldNow();
    return container;
  };

  // Where the question begins; `before` is what `changes` is from.
  const container = await reach(start);
  let low = position(container);
  const before = look(container);
  const found = (container, was, every) => ({ found: true, at: instant(container), value: look(container), was, looked_every: every });
  if (op !== "changes" && test(before, value)) return found(container, before, 0);
  let widest = 0;
  for (;;) {
    const further = turn(container, now.frontier, board ? Infinity : end);
    const high = position(container);
    widest = Math.max(widest, high - low);
    if (test(look(container), value, before)) {
      const near = from_(await reach(low));
      const at = (where) => near(board ? { time: where } : { at: where });
      let [no, yes] = [low, high];
      while (yes - no > FINE[by]) {
        const middle = Math.floor((no + yes) / 2);
        const halfway = await at(middle);
        if (test(look(halfway), value, before)) yes = middle;
        else no = middle;
        await yieldNow();
      }
      const there = await at(yes);
      return yes > end ? { found: false, searched: { from: start, to: end, by }, value: before, looked_every: widest } : found(there, look(await at(no)), widest);
    }
    low = high;
    if (!further || high >= end) return { found: false, searched: { from: start, to: Math.min(high, end), by }, value: look(container), looked_every: widest };
    await yieldNow();
  }
}

/// Runs a restored container on by a turn of the recording; false once there
/// is no more of it. Asks for at least one instruction more than have been
/// retired, even at the frontier: an idle container retires none while its
/// board runs on, and asked for none it would not run at all.
function turn(container, frontier, end) {
  const tape = container.mounts.tape;
  const retired = container.value("statistics").retired;
  const from = tape.at;
  container.step(Math.max(retired + 1, Math.min(retired + RUN_SLICE, frontier, end)));
  const now = container.value("statistics").retired;
  return tape.at < tape.entries.length && now <= frontier && (now > retired || tape.at > from);
}

// ---- pages at a distance ----------------------------------------------------------
//
// A page whose session is elsewhere converses as it would with its own
// Worker, by what it writes to `requests` and reads from `events`. An event
// is kept until a later read has asked for the one after it, so that a read
// lost on the way can be made again.

const WAIT_MS = 20000; // how long a read of events waits for one
const GONE_MS = 60000; // how long a page may be silent before it is let go
const peers = new Map(); // name -> { client, events, next, waiting, heard }

function peerOf(name) {
  let peer = peers.get(name);
  if (!peer) {
    peer = { events: [], next: 0, waiting: null, heard: Date.now() };
    peers.set(name, peer);
    peer.client = attach((message) => {
      // Of frames not yet fetched, only the latest is worth sending.
      if (message.type === "display") peer.events = peer.events.filter((event) => event.message.type !== "display" || event.n < (peer.sent ?? 0));
      peer.events.push({ n: peer.next++, message });
      peer.waiting?.();
    });
  }
  peer.heard = Date.now();
  return peer;
}

async function events(name, since) {
  if (since > 0 && !peers.has(name)) throw "the session has let this page go: reload it";
  const peer = peerOf(name);
  peer.events = peer.events.filter((event) => event.n >= since);
  if (!peer.events.length) {
    await new Promise((resolve) => {
      const timer = setTimeout(resolve, WAIT_MS);
      peer.waiting = () => (clearTimeout(timer), resolve());
    });
    peer.waiting = null;
    peer.heard = Date.now();
  }
  peer.sent = peer.next;
  return { next: peer.next, messages: peer.events.map((event) => event.message) };
}

const sweep = setInterval(() => {
  for (const [name, peer] of peers) {
    if (peer.waiting || Date.now() - peer.heard < GONE_MS) continue;
    peers.delete(name);
    detach(peer.client);
  }
}, 10000);
sweep.unref?.();
