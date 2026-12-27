// Checks that a session is the same thing wherever it is: the debug server
// holds one, headless Chrome holds another and offers it to the server
// (`&bridge=`), and the same tools are put to both. Then a page joins the
// server's, and is compared with the page that has its own.
//
//   node web/test-headless.mjs [demo]      default pebble, which must be built
//
// CHROME names the browser. Takes about a minute.
import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { once } from "node:events";
import { existsSync } from "node:fs";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { request } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const demo = process.argv[2] ?? "pebble";
const here = (name) => fileURLToPath(new URL(name, import.meta.url));
const scratch = await mkdtemp(join(tmpdir(), "zaqaru-headless-"));
const started = Date.now();
const log = (line) => console.log(`[${((Date.now() - started) / 1000).toFixed(0)} s] ${line}`);
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
async function until(what, done, seconds = 90) {
  for (const from = Date.now(); Date.now() - from < seconds * 1000; await sleep(200)) {
    const held = await done();
    if (held) return held;
  }
  throw Error(`gave up waiting for ${what}`);
}

const server = spawn(process.execPath, [here("headless.mjs"), "--port", "0"], { stdio: ["ignore", "pipe", "inherit"] });
const base = /http:\S+?:(\d+)/.exec(String((await once(server.stdout, "data"))[0]));
const [url, port] = base;
let chrome;
let socket;

/// The command line, as somebody would use it: `{ code, out, err }`.
const debug = (...args) =>
  new Promise((resolve) => execFile(process.execPath, [here("debug.mjs"), ...args], { env: { ...process.env, ZAQARU_DEBUG_PORT: port }, maxBuffer: 1 << 26 }, (why, out, err) => resolve({ code: why?.code ?? 0, out, err })));
const said = async (...args) => {
  const asked = Date.now();
  const { code, out, err } = await debug(...args);
  if (Date.now() - asked > 5000) log(`slow, ${((Date.now() - asked) / 1000).toFixed(0)} s: ${args.join(" ")}`);
  assert.equal(code, 0, `${args.join(" ")}: ${err}`);
  return out;
};
const json = async (...args) => JSON.parse(await said(...args, "--max", "0"));

/// How the watch shows it is up: on its console, or, as a Round 2's shipped
/// firmware has none, by finding its phone.
const up = demo === "round2" ? { field: "watch.phone.connected", op: "==", value: "true" } : { field: "serial", op: "contains", value: "Starting Launcher" };

/// Everything a tool does, on session `id`.
async function tools(id) {
  const seen = async (...at) => (await said("read", id, "board", "--field", up.field, ...at, "--max", "0")).includes(up.value);
  // A page offers its session before it has loaded anything into it.
  await until(`${id} to be loaded`, async () => !/nothing is loaded/.test((await debug("read", id, "board", "--field", up.field, "--max", "0")).err));
  await until(`${id}'s watch to be up`, () => seen());
  const found = await json("find", id, "board", "--field", up.field, "--op", up.op, "--value", up.value);
  assert.ok(found.found && !String(found.was).includes(up.value));
  // The instant found is the first: it is so there, and not a little before.
  const at = found.at.board_ps;
  assert.ok(await seen("--at", `${at}ps`));
  assert.ok(!(await seen("--at", `${at - 2e8}ps`)));
  assert.equal((await debug("find", id, "board", "--field", "faults", "--op", ">", "--value", "1000", "--to", "5s")).code, 2);

  await said("do", id, "speed", "1");
  await said("do", id, "press", "back", "--settle", "1500ms");
  await said("pause", id);
  const { board, running } = await json("status", id);
  assert.equal(running, false);
  const now = `${board.time_ps}ps`;
  assert.equal((await json("status", id)).board.time_ps, board.time_ps, "a paused board stands still");
  const image = join(scratch, `${id}.png`);
  await said("screen", id, "-o", image);
  assert.equal((await readFile(image)).subarray(1, 4).toString(), "PNG");

  // The past is what it was, however often it is asked for.
  const [once_, other, twice] = [await said("read", id, "board/digest/memory", "--at", "3s"), await said("read", id, "board/digest/memory", "--at", "4s"), await said("read", id, "board/digest/memory", "--at", "3s")];
  assert.equal(once_, twice);
  assert.notEqual(once_, other);
  assert.match(await said("diff", id, "board", "--field", "simulated_ms", "--from", "3s", "--to", now), /^value: 3000/);

  await said("advance", id, "200ms");
  const later = await json("status", id);
  assert.ok(later.board.time_ps >= board.time_ps + 2e11 && !later.running);
  assert.match((await debug("read", id, "board", "--at", "9000s")).err, /has only got to/);
  assert.match((await debug("read", id, "nonsense")).err, /not_found/);
  assert.match(await said("log", id, "timeline"), /^\d+ 1 1 \w+/);
  assert.match(await said("paths", id, "registers"), /threads\/\{tid\}\/registers/);
  log(`${id}: read, found, driven, sought and paused by the same commands`);
}

async function browser() {
  chrome = spawn(process.env.CHROME ?? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    ["--headless=new", "--no-first-run", "--no-default-browser-check", "--disable-background-timer-throttling", "--disable-renderer-backgrounding", "--disable-backgrounding-occluded-windows", "--remote-debugging-port=0", `--user-data-dir=${join(scratch, "chrome")}`, "about:blank"],
    { stdio: ["ignore", "ignore", "pipe"] });
  const endpoint = await new Promise((resolve, reject) => {
    let heard = "";
    chrome.stderr.on("data", (data) => {
      heard += data;
      const match = heard.match(/DevTools listening on (ws:\/\/\S+)/);
      if (match) resolve(match[1]);
    });
    chrome.once("error", reject);
  });
  socket = new WebSocket(endpoint);
  await once(socket, "open");
  let next = 0;
  const waiting = new Map();
  socket.onmessage = ({ data }) => {
    const message = JSON.parse(data);
    if (message.method === "Runtime.exceptionThrown") console.error("in the page:", message.params.exceptionDetails.exception?.description);
    waiting.get(message.id)?.(message);
    waiting.delete(message.id);
  };
  const send = (method, params = {}, sessionId) => new Promise((resolve, reject) => {
    waiting.set(++next, ({ result, error }) => (error ? reject(Error(error.message)) : resolve(result)));
    socket.send(JSON.stringify({ id: next, method, params, sessionId }));
  });
  return async (address) => {
    const { targetId } = await send("Target.createTarget", { url: address, newWindow: true });
    const { sessionId } = await send("Target.attachToTarget", { targetId, flatten: true });
    await send("Runtime.enable", {}, sessionId);
    const evaluate = async (expression) => {
      const { result, exceptionDetails } = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true }, sessionId);
      if (exceptionDetails) throw Error(exceptionDetails.exception?.description ?? exceptionDetails.text);
      return result.value;
    };
    return { evaluate, close: () => send("Target.closeTarget", { targetId }) };
  };
}

/// An application demo in a page that joined its session: its frame's
/// requests cross to the container and back.
async function application(open) {
  const id = (await said("open", "django")).trim();
  const page = await open((await said("page", id)).trim());
  await until("Django's page in the joined page's frame", () => page.evaluate('/Hello, world!/.test(document.querySelector("#application iframe")?.contentDocument?.body?.innerText ?? "")'));
  await page.close();
  await said("close", id);
  log(`${id}: Django answered a page that only joined its container`);
}

/// A read as a page from elsewhere, or by another name, would make it.
const status = (headers) => new Promise((resolve, reject) => request(`${url}/store/sessions`, { headers }, (response) => (response.resume(), resolve(response.statusCode))).on("error", reject).end());

try {
  assert.equal(await status({}), 200);
  assert.equal(await status({ origin: "http://localhost:8000" }), 200);
  assert.equal(await status({ origin: "https://example.com" }), 403);
  assert.equal(await status({ origin: "null" }), 403);
  assert.equal(await status({ host: `example.com:${port}` }), 403);
  assert.equal(await status({ "sec-fetch-site": "cross-site" }), 403);
  log("answers this computer's pages and tools, and nobody else's");

  const [open, id] = await Promise.all([browser(), said("open", demo).then((out) => out.trim())]);
  const own = await open(`${url}/web/?demo=${demo}&bridge=${port}`);
  const shared = await until("the browser to offer its session", () => own.evaluate("document.body.dataset.bridge"));
  log(`${id} headless, ${shared} in Chrome`);
  assert.deepEqual((await said("sessions")).trim().split("\n").map((line) => line.split("\t")[2]).sort(), ["browser", "headless"]);
  const django = existsSync(here("demo/hello-django.snapshot"));
  await Promise.all([tools(id), tools(shared), django ? application(open) : log("Django is not built: its page is not checked")]);

  // The page that has its own session shows what the tool did to it.
  await until("the browser's own page to show the pause", () => own.evaluate('document.getElementById("play").textContent === "play"'));

  // A page on the headless session, which the tools left paused.
  const joined = await open((await said("page", id)).trim());
  const drawn = (page) => until("the page to draw", () => page.evaluate('document.querySelector(".board canvas, .board svg") && !zaqaruDebug.busy && Object.keys(zaqaruDebug.values).length > 5'));
  await Promise.all([drawn(own), drawn(joined)]);
  assert.equal((await json("status", id)).running, false, "joining a paused run leaves it paused");
  assert.ok(await joined.evaluate("zaqaruDebug.syscalls") > 50, "what happened before it joined is on its timeline");

  await joined.evaluate('document.getElementById("play").click()');
  await until("the run to go on from the page", async () => (await json("status", id)).running);
  const terminal = '(() => document.getElementById("term-out").textContent)()';
  await until("the page's own prompt", () => joined.evaluate(`/\\$ $/.test(${terminal})`));
  // Now that its terminal has been greeted, and so named.
  const shape = '[...document.querySelectorAll(".panel h2 .path")].map((e) => e.textContent.replace(/0x[0-9a-f]+|\\d+/g, "N")).sort().join("\\n")';
  assert.equal(await joined.evaluate(shape), await own.evaluate(shape), "both pages have the same panels");
  await joined.evaluate('(document.getElementById("term-in").value = "help", document.getElementById("term-form").requestSubmit())');
  await until("the page's terminal to be answered", () => joined.evaluate(`/swipe/.test(${terminal})`));
  await said("pause", id);
  await until("the page to show the tool's pause", () => joined.evaluate('document.getElementById("play").textContent === "play"'));
  await joined.evaluate("zaqaruDebug.seek(5000)");
  await until("the page to stand in the past", () => joined.evaluate("zaqaruDebug.current === 5000 && !zaqaruDebug.busy"));
  log("a page joined the headless session: its panels, history, terminal, play, pause and seek");

  await own.close();
  await until("the closed page's session to go", async () => !(await said("sessions")).includes(shared), 30);
  await said("close", id);
  assert.equal((await said("sessions")).trim(), "");
  log("sessions close with what held them\npassed");
} finally {
  socket?.close();
  if (chrome) {
    chrome.kill();
    await Promise.race([once(chrome, "exit"), sleep(5000)]);
  }
  server.kill();
  await rm(scratch, { recursive: true, force: true, maxRetries: 5 });
}
// Chrome's helpers outlive it a little, and hold its pipes open.
process.exit(0);
