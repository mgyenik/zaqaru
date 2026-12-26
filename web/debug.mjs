#!/usr/bin/env node
// Debugging a container from a shell, for people and for agents: a client
// of the debug server's store (`headless.mjs`), which it starts when there
// is none. The same commands work on a session opened here and on one a
// browser holds (a page opened with `&bridge=PORT`). `help` says the rest.

import { spawn } from "node:child_process";
import { existsSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { deflateSync, crc32 } from "node:zlib";
import { demos } from "./demos.mjs";
import { HttpStore } from "./remote.js";
import { changed, duration, shorten } from "./brief.js";
import { fieldOf } from "./field.js";
import { zoneLine } from "./screen.js";

const HELP = `usage: just debug COMMAND …

  open DEMO|MODULE.wasm [--snapshot F] [--tape F] [--publish 80,…]   open a session, running; says its name
  sessions                                   the sessions there are, a browser's among them
  status S                                   where a session's run stands
  paths S [WORD]                             what can be read, and what it means
  read S PATH [--at T] [--field a.b]         a path of the container's, now or at an instant
  diff S PATH --from T [--to T] [--field F]  what changed in it between two instants
  find S PATH [--field F] [--op OP --value V] [--from T] [--to T]
                                             the first instant it changed, or came to compare so:
                                             changes (the default), ==, !=, <, >, contains
  why S ADDRESS|rN --at T [--since T]        where the board's value there came from; with --since, how it was made
  do S LINE… [--settle T] [--port N]         type a line at the container's prompt; says what it answered,
                                             then lets the board run on by --settle
  run S | pause S | advance S T              the live run: on, stopped, or on by so much
  screen S [--at T] -o FILE.png              the board's screen
  log S timeline|debug|error [--since N]     the container's syscalls, its trace, the kernel's complaints
  store S PATH                               a path of the session's own store, as it is served
  page S                                     the debugger page's address for this session: the same page, on this run
  close S

An instant T is board time with a unit — 12.4s, 300ms, 5us, 7ps — or a count
of instructions, 12000000. Values are JSON, cut to about --max characters
(8000; 0 for all), with what was cut said in place. The server is on port
${process.env.ZAQARU_DEBUG_PORT ?? 7700}; ZAQARU_DEBUG_PORT names another.`;

const args = process.argv.slice(2);
const options = {};
const words = [];
const NAMES = ["snapshot", "tape", "publish", "at", "field", "from", "to", "op", "value", "since", "settle", "port", "max", "o", "name"];
for (let i = 0; i < args.length; i++) {
  const name = /^--?([a-z]+)$/.exec(args[i])?.[1];
  if (args[i] === "--") words.push(...args.splice(i + 1));
  else if (name && NAMES.includes(name)) {
    if (args[i + 1] === undefined) quit(`${args[i]} wants a value`);
    options[name] = args[++i];
  } else if (name === "help" || name === "h") words.unshift("help");
  else if (args[i].startsWith("--")) quit(`there is no option ${args[i]}: \`help\` lists them`);
  else words.push(args[i]);
}
const [command = "help", ...rest] = words;

function quit(why) {
  console.error(why);
  process.exit(1);
}

const port = process.env.ZAQARU_DEBUG_PORT ?? "7700";
const root = new HttpStore(`http://127.0.0.1:${port}/store`);

async function up() {
  try {
    return (await root.read([])).name === "zaqaru-debug" || quit(`port ${port} is something else's: ZAQARU_DEBUG_PORT names another`);
  } catch (why) {
    return why instanceof TypeError ? false : quit(`port ${port} is something else's: ZAQARU_DEBUG_PORT names another`);
  }
}

async function server(start) {
  if (await up()) return;
  if (!start) quit("there are no sessions: `open` makes one");
  spawn(process.execPath, [fileURLToPath(new URL("./headless.mjs", import.meta.url)), "--port", port, "--linger", "600"], { detached: true, stdio: "ignore" }).unref();
  for (let tries = 0; tries < 100; tries++) {
    await new Promise((resolve) => setTimeout(resolve, 50));
    if (await up()) return;
  }
  quit("the debug server did not start: `node web/headless.mjs` says why");
}

const parts = (path) => path.replace(/^\/+|\/+$/g, "").split("/");
const session = () => (rest[0] ? root.under("sessions", rest[0]) : quit("which session? `sessions` lists them"));
/// The prefix a container's path is read under, for an instant as typed.
const under = (at) => {
  if (at === undefined) return ["now"];
  const { unit, count } = duration(at);
  return [unit === "ps" ? "board-at" : "at", String(count)];
};
const ps = (typed) => {
  const { unit, count } = duration(typed);
  if (unit !== "ps") throw `${typed} wants a unit: s, ms, us, ns or ps`;
  return count;
};
const when = ({ instructions, board_ps }) => `instruction ${instructions}${board_ps === null ? "" : `, board ${(board_ps / 1e12).toFixed(6)}s`}`;
const max = Number(options.max ?? 8000);
const show = (value) => console.log(typeof value === "string" ? value : shorten(value, max));
const required = (name) => options[name] ?? quit(`\`${command}\` wants --${name}`);

/// PNG of an RGB picture.
function png(width, height, rgb) {
  const chunk = (name, data) => {
    const body = Buffer.concat([Buffer.from(name), data]);
    const whole = Buffer.alloc(body.length + 8);
    whole.writeUInt32BE(data.length);
    body.copy(whole, 4);
    whole.writeUInt32BE(crc32(body), body.length + 4);
    return whole;
  };
  const header = Buffer.alloc(13);
  header.writeUInt32BE(width);
  header.writeUInt32BE(height, 4);
  header.set([8, 2, 0, 0, 0], 8);
  const lines = Buffer.concat(Array.from({ length: height }, (_, y) => Buffer.concat([Buffer.from([0]), rgb.subarray(y * width * 3, (y + 1) * width * 3)])));
  return Buffer.concat([Buffer.from("\x89PNG\r\n\x1a\n", "latin1"), chunk("IHDR", header), chunk("IDAT", deflateSync(lines)), chunk("IEND", Buffer.alloc(0))]);
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/// Types a line at the container's prompt and waits for the next: on a run
/// that was paused, runs it for as long as that takes.
async function converse(line) {
  const store = session();
  const { running, listening, ...status } = await store.read(["status"]);
  const at = options.port ?? String(status.published[0] ?? quit("the session publishes no port to type at"));
  if (!running) await store.write(["control"], "run");
  try {
    const prompted = async (since) => {
      const until = Date.now() + 120000;
      for (;;) {
        const { text, closed } = await store.read(["terminal", at, String(since)]);
        if (/(^|\n)\$ $/.test(text)) return text.replace(/(^|\n)\$ $/, "");
        if (closed) return `${text}\n[the container closed the connection]`;
        if (Date.now() > until) quit(`no prompt came back in two minutes; so far:\n${text}`);
        await sleep(20);
      }
    };
    await store.write(["terminal", at], "");
    await prompted(0);
    const { since } = await store.write(["terminal", at], `${line}\n`);
    const said = await prompted(since);
    if (said.trim()) console.log(said.trimEnd());
    if (options.settle) {
      const from = (await store.read(["status"])).board.time_ps;
      while ((await store.read(["status"])).board.time_ps < from + ps(options.settle)) await sleep(20);
    }
    const now = await store.read(["status"]);
    console.error(`— ${when({ instructions: now.frontier, board_ps: now.board?.time_ps ?? null })}`);
  } finally {
    if (!running) await store.write(["control"], "pause");
  }
}

const commands = {
  async open() {
    const what = rest[0] ?? quit("open what? a demo's name, or a module");
    const demo = Object.hasOwn(demos, what) ? what : null;
    if (!demo && !existsSync(what)) quit(`${what} is neither a file nor a demo (${Object.keys(demos).join(", ")})`);
    const file = (name) => (options[name] ? resolve(options[name]) : undefined);
    const { id } = await root.write(["sessions"], {
      demo, name: options.name, ...(demo ? {} : { module: resolve(what) }), snapshot: file("snapshot"), tape: file("tape"),
      publish: (options.publish ?? "").split(",").map(Number).filter(Boolean),
    });
    if (!options.tape) await root.write(["sessions", id, "control"], "run");
    // A watch is told the time zone here, as the page would tell it.
    if (demos[demo]?.watch) await root.write(["sessions", id, "terminal", String(demos[demo].port)], `${zoneLine()}\n`);
    console.log(id);
    console.error(`— watch it: ${address(id, demo)}`);
  },
  sessions: async () => {
    for (const { id, name, where } of await root.read(["sessions"])) console.log(`${id}\t${name}\t${where}`);
  },
  status: async () => show(await session().read(["status"])),
  async paths() {
    const [own, container] = await Promise.all([session().read([]), session().read(["interface"])]);
    const named = ([path, how]) => !rest[1] || `${path} ${JSON.stringify(how)}`.toLowerCase().includes(rest[1].toLowerCase());
    const line = ([path, how]) => `  ${path || "(the root)"}: ${Object.entries(how).map(([op, what]) => (op === "read" ? what : `[${op}] ${what}`)).join("; ")}`;
    console.log(["the container's, for `read`:", ...Object.entries(container).filter(named).map(line), "the session's own, for `store`:", ...Object.entries(own).filter(named).map(line)].join("\n"));
  },
  async read() {
    const { at, value } = await session().read([...under(options.at), ...parts(rest[1] ?? quit("read which path? `paths` lists them"))]);
    show(fieldOf(value, options.field) ?? null);
    console.error(`— ${when(at)}`);
  },
  async diff() {
    const path = parts(rest[1] ?? quit("diff which path?"));
    const [before, after] = [await session().read([...under(required("from")), ...path]), await session().read([...under(options.to), ...path])];
    const lines = changed(fieldOf(before.value, options.field), fieldOf(after.value, options.field));
    const text = lines.join("\n");
    console.log(!lines.length ? "nothing changed" : max && text.length > max ? `${text.slice(0, max)}\n… of ${lines.length} changes: --field narrows them, --max 0 shows all` : text);
    console.error(`— from ${when(before.at)} to ${when(after.at)}`);
  },
  async find() {
    const ask = { path: rest[1] ?? quit("find what? a path"), field: options.field, op: options.op };
    if (options.value !== undefined) {
      try {
        ask.value = JSON.parse(options.value);
      } catch {
        ask.value = options.value;
      }
      if (ask.op === "contains") ask.value = options.value;
      ask.op ??= "==";
    }
    for (const end of ["from", "to"]) {
      if (options[end] === undefined) continue;
      const { unit, count } = duration(options[end]);
      if (ask.by && ask.by !== unit) quit("--from and --to are in different units");
      ask.by = unit;
      ask[end] = count;
    }
    const found = await session().write(["find"], ask);
    if (found.found) found.time = when(found.at);
    show(found);
    if (!found.found) process.exitCode = 2;
  },
  async why() {
    const what = rest[1] ?? quit("why what? an address, or a register");
    const at = ps(required("at"));
    const path = options.since ? ["followed", String(at), String(ps(options.since)), "board", "derive", what] : ["followed", String(at), "board", "why", what];
    const answer = await session().read(path);
    show(answer.value);
    console.error(`— ${when(answer.at)}`);
  },
  do: () => converse(rest.slice(1).join(" ")),
  run: async () => show(await session().write(["control"], "run")),
  pause: async () => show(await session().write(["control"], "pause")),
  async advance() {
    const { unit, count } = duration(rest[1] ?? quit("advance by how much?"));
    show(await session().write(["control"], { [unit]: count }));
  },
  async screen() {
    const file = required("o");
    const { at, value } = await session().read([...under(options.at), "board", "display", "0"]);
    if (value.pixels === undefined) quit(`the screen shows nothing${value.off ? ": it is off" : ""}`);
    const pixels = Buffer.from(value.pixels, "base64");
    const palette = value.format === "indexed" ? Buffer.from(value.palette, "base64") : null;
    const rgb = palette ? Buffer.concat([...pixels].map((i) => palette.subarray(3 * i, 3 * i + 3))) : pixels;
    writeFileSync(file, png(value.width, value.height, rgb));
    console.log(`${resolve(file)} (${value.width}×${value.height}, frame ${value.frame})`);
    console.error(`— ${when(at)}`);
  },
  async log() {
    const { lines, next, total } = await session().read(["log", rest[1] ?? "timeline", options.since ?? "0"]);
    let used = 0;
    const kept = lines.filter((line) => !max || (used += line.length + 1) <= max);
    const end = kept.length === lines.length ? next : next - lines.length + kept.length;
    if (kept.length) console.log(kept.join("\n"));
    if (end < total) console.error(`— ${end} of ${total} lines: --since ${end} goes on`);
  },
  store: async () => show(await session().read(rest[1] ? parts(rest[1]) : [])),
  async page() {
    const found = (await root.read(["sessions"])).find(({ id }) => id === rest[0]) ?? quit(`there is no session ${rest[0]}`);
    console.log(address(found.id, found.demo));
  },
  close: async () => void (await session().write([], null)),
};

function address(id, demo) {
  return `http://127.0.0.1:${port}/web/?session=${id}${demo ? `&demo=${demo}` : ""}`;
}

if (command === "help") console.log(HELP);
else if (!Object.hasOwn(commands, command)) quit(`there is no command \`${command}\`\n\n${HELP}`);
else {
  try {
    await server(command === "open");
    await commands[command]();
  } catch (why) {
    quit(String(why?.message ?? why));
  }
}
