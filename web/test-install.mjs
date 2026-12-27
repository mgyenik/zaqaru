// Puts apps on a watch as a person does, in headless Chrome: chosen with the
// button beside it, dropped on it, and dropped again; and a file that is no
// app, which it says so of.
//
//   node web/test-install.mjs [demo] [app.pbw …]    default round2, and its own app
//
// CHROME names the browser. SHOTS names a prefix to write a picture of the
// page to after each.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { basename, extname, join, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url)).replace(/\/$/, "");
const [demo = "round2", ...given] = process.argv.slice(2);
const apps = given.length ? given.map((path) => resolve(path)) : [join(root, "demo/round2/bench.pbw")];
const started = Date.now();
const log = (line) => console.log(`[${((Date.now() - started) / 1000).toFixed(0)} s] ${line}`);
const TYPES = { ".html": "text/html", ".mjs": "text/javascript", ".js": "text/javascript", ".wasm": "application/wasm" };
const server = createServer(async (request, response) => {
  const pathname = new URL(request.url, "http://localhost").pathname;
  const path = resolve(root, `.${pathname}${pathname.endsWith("/") ? "index.html" : ""}`);
  const data = path.startsWith(root + sep) ? await readFile(path).catch(() => null) : null;
  if (!data) return response.writeHead(404).end();
  response.setHeader("Content-Type", TYPES[extname(path)] ?? "application/octet-stream");
  response.end(request.method === "HEAD" ? undefined : data);
}).listen(0, "127.0.0.1");
await once(server, "listening");
const scratch = await mkdtemp(join(tmpdir(), "zaqaru-install-"));
const chrome = spawn(process.env.CHROME ?? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  ["--headless=new", "--no-first-run", "--no-default-browser-check", "--disable-background-timer-throttling", "--disable-renderer-backgrounding", "--remote-debugging-port=0", `--user-data-dir=${join(scratch, "chrome")}`, "about:blank"],
  { stdio: ["ignore", "ignore", "pipe"] });
let socket;
try {
  const endpoint = await new Promise((resolve, reject) => {
    let heard = "";
    chrome.stderr.on("data", (data) => {
      const match = (heard += data).match(/DevTools listening on (ws:\/\/\S+)/);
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
  let sessionId;
  const send = (method, params = {}) => new Promise((resolve, reject) => {
    waiting.set(++next, ({ result, error }) => (error ? reject(Error(`${method}: ${error.message}`)) : resolve(result)));
    socket.send(JSON.stringify({ id: next, method, params, sessionId }));
  });
  const { targetId } = await send("Target.createTarget", { url: "about:blank" });
  ({ sessionId } = await send("Target.attachToTarget", { targetId, flatten: true }));
  await send("Runtime.enable");
  await send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 1000, deviceScaleFactor: 1, mobile: false });
  await send("Page.navigate", { url: `http://127.0.0.1:${server.address().port}/web/?demo=${demo}` });
  const evaluate = async (expression) => {
    const { result, exceptionDetails } = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true });
    if (exceptionDetails) throw Error(exceptionDetails.exception?.description ?? exceptionDetails.text);
    return result.value;
  };
  const until = async (what, expression, seconds = 120) => {
    for (const from = Date.now(); Date.now() - from < seconds * 1000; await new Promise((resolve) => setTimeout(resolve, 200))) {
      const held = await evaluate(expression);
      if (held) return held;
    }
    throw Error(`gave up waiting for ${what}`);
  };
  const said = `document.querySelector(".watch-said")`;
  const screen = `document.querySelector(".screen-canvas").toDataURL()`;
  await until("the watch, and its button", `!!${said}`);
  let shot = 0;
  const picture = async () => {
    if (!process.env.SHOTS) return;
    const { data } = await send("Page.captureScreenshot", { format: "png" });
    await writeFile(`${process.env.SHOTS}-${++shot}.png`, Buffer.from(data, "base64"));
  };
  /// Does `act`, waits for what the page says came of it, and has `state`.
  const comes = async (what, act, state) => {
    const before = await evaluate(screen);
    await evaluate(`${said}.dataset.state = ""`);
    await act();
    const text = await until(what, `["ok", "failed"].includes(${said}.dataset.state) && ${said}.textContent`);
    log(`${what}: ${text}`);
    assert.equal(await evaluate(`${said}.dataset.state`), state, text);
    await new Promise((resolve) => setTimeout(resolve, 2500));
    if (state === "ok") {
      // The app is up, and stays: the page does not go back to a picture
      // from before it, however still the app's own is.
      const now = await evaluate(screen);
      assert.ok(now !== before, `${what}: the screen is as it was`);
      const colours = await evaluate(`(() => { const c = document.querySelector(".screen-canvas"); return new Set(new Uint32Array(c.getContext("2d").getImageData(0, 0, c.width, c.height).data.buffer)).size; })()`);
      assert.ok(colours > 1, `${what}: the screen is blank`);
    }
    await picture();
  };
  const choose = async (path) => {
    const { root } = await send("DOM.getDocument");
    const { nodeId } = await send("DOM.querySelector", { nodeId: root.nodeId, selector: ".watch-apps input" });
    await send("DOM.setFileInputFiles", { files: [path], nodeId });
  };
  const drop = async (path) => {
    const [x, y] = await evaluate(`(() => { const box = document.querySelector(".screen-canvas").getBoundingClientRect(); return [box.left + box.width / 2, box.top + box.height / 2]; })()`);
    for (const type of ["dragEnter", "dragOver", "drop"]) await send("Input.dispatchDragEvent", { type, x, y, data: { items: [], files: [path], dragOperationsMask: 1 } });
  };
  for (const app of apps) await comes(`${basename(app)}, chosen`, () => choose(app), "ok");
  await comes(`${basename(apps[0])}, dropped`, () => drop(apps[0]), "ok");
  const wrong = join(scratch, "wrong.pbw");
  await writeFile(wrong, "this is no app");
  await comes("a file that is no app", () => drop(wrong), "failed");
  const { faults, serial } = await evaluate(`window.zaqaruDebug.read("board").then(({ faults, serial }) => ({ faults, serial }))`);
  assert.equal(faults, 0);
  if (given.length) console.log(serial);
  console.log("passed");
} finally {
  socket?.close();
  chrome.kill();
  if (chrome.exitCode === null && chrome.signalCode === null) await once(chrome, "exit").catch(() => {});
  // A helper of Chrome's can outlive it, holding this open, and with it node.
  chrome.stderr.destroy();
  await rm(scratch, { recursive: true, force: true });
  server.close();
  server.closeAllConnections();
}
