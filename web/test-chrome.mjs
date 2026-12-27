// Test harness only: headless Chrome, driven over its own protocol, and a
// server of this checkout for it. CHROME names the browser.
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { extname, join, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

export const root = fileURLToPath(new URL("..", import.meta.url)).replace(/\/$/, "");
const TYPES = { ".html": "text/html", ".mjs": "text/javascript", ".js": "text/javascript", ".wasm": "application/wasm" };

/// Serves this checkout: `{ url, close }`.
export async function serve() {
  const server = createServer(async (request, response) => {
    const pathname = new URL(request.url, "http://localhost").pathname;
    const path = resolve(root, `.${pathname}${pathname.endsWith("/") ? "index.html" : ""}`);
    const data = path.startsWith(root + sep) ? await readFile(path).catch(() => null) : null;
    if (!data) return response.writeHead(404).end();
    response.setHeader("Access-Control-Allow-Origin", "*");
    response.setHeader("Content-Type", TYPES[extname(path)] ?? "application/octet-stream");
    response.end(request.method === "HEAD" ? undefined : data);
  }).listen(0, "127.0.0.1");
  await once(server, "listening");
  return {
    url: `http://127.0.0.1:${server.address().port}`,
    close() {
      server.close();
      server.closeAllConnections();
    },
  };
}

/// A page of a new Chrome, at `url`: `send` asks the browser something,
/// `evaluate` has the page work an expression out, and `until` waits for one
/// to hold.
export async function browse(url, flags = []) {
  const profile = await mkdtemp(join(tmpdir(), "zaqaru-chrome-"));
  const chrome = spawn(process.env.CHROME ?? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    ["--headless=new", "--no-first-run", "--no-default-browser-check", "--disable-background-timer-throttling", "--disable-renderer-backgrounding", "--remote-debugging-port=0", `--user-data-dir=${profile}`, ...flags, "about:blank"],
    { stdio: ["ignore", "ignore", "pipe"] });
  // A test that is stopped takes its browser with it: left, it runs a watch
  // for ever.
  const stopped = () => {
    chrome.kill();
    process.exit(1);
  };
  for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) process.once(signal, stopped);
  let socket;
  const close = async () => {
    for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) process.off(signal, stopped);
    socket?.close();
    chrome.kill();
    if (chrome.pid && chrome.exitCode === null && chrome.signalCode === null) await once(chrome, "exit").catch(() => {});
    // A helper of Chrome's can outlive it, holding this open, and with it node.
    chrome.stderr.destroy();
    await rm(profile, { recursive: true, force: true, maxRetries: 5 });
  };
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
    await send("Page.navigate", { url });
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
    return { send, evaluate, until, close };
  } catch (error) {
    await close();
    throw error;
  }
}
