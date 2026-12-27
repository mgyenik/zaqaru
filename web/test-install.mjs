// Puts apps on a watch as a person does, in headless Chrome: chosen with the
// button beside it, dropped on it, and dropped again; a file that is no
// app, which it says so of; and a call, from the phone's buttons.
//
//   node web/test-install.mjs [demo] [app.pbw …]    default round2, and its own app
//
// CHROME names the browser. SHOTS names a prefix to write a picture of the
// page to after each.
import assert from "node:assert/strict";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, join, resolve } from "node:path";
import { browse, root, serve } from "./test-chrome.mjs";

const [demo = "round2", ...given] = process.argv.slice(2);
const apps = given.length ? given.map((path) => resolve(path)) : [join(root, "demo/round2/bench.pbw")];
const started = Date.now();
const log = (line) => console.log(`[${((Date.now() - started) / 1000).toFixed(0)} s] ${line}`);
const scratch = await mkdtemp(join(tmpdir(), "zaqaru-install-"));
const server = await serve();
let page;
try {
  page = await browse(`${server.url}/web/?demo=${demo}`);
  const { send, evaluate, until } = page;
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
  // The phone's buttons: the watch shows what each is of.
  const press = (name) => evaluate(`[...document.querySelectorAll(".watch-phone button")].find((b) => b.textContent === ${JSON.stringify(name)}).click()`);
  await comes("Call", () => press("Call"), "ok");
  await comes("End call", () => press("End call"), "ok");
  await comes("End call, with none", () => press("End call"), "failed");
  const { faults, serial } = await evaluate(`window.zaqaruDebug.read("board").then(({ faults, serial }) => ({ faults, serial }))`);
  assert.equal(faults, 0);
  if (given.length) console.log(serial);
  console.log("passed");
} finally {
  await page?.close();
  await rm(scratch, { recursive: true, force: true });
  server.close();
}
