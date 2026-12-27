// An app and its JavaScript half, in headless Chrome: they greet each other
// through the watch and its phone, a press of the watch's reaches the script,
// the script's settings page opens and its answer reaches the watch, what the
// script stores is there the next time, the web answers it, and the script is kept from the page.
//
//   node web/test-companion.mjs [demo]    default round2
//
// The app is in web/test-companion/, and built with the Pebble SDK's `pebble
// build`. SHOTS names a prefix to write a picture of the page to.
import assert from "node:assert/strict";
import { writeFile } from "node:fs/promises";
import { join } from "node:path";
import { browse, root, serve } from "./test-chrome.mjs";

const demo = process.argv[2] ?? "round2";
const started = Date.now();
const log = (line) => console.log(`[${((Date.now() - started) / 1000).toFixed(0)} s] ${line}`);
const server = await serve();
let page;
try {
  page = await browse(`${server.url}/web/?demo=${demo}`);
  const { send, evaluate, until } = page;
  const install = async () => {
    await evaluate(`document.querySelector(".watch-said").dataset.state = ""`);
    const { root: top } = await send("DOM.getDocument");
    const { nodeId } = await send("DOM.querySelector", { nodeId: top.nodeId, selector: ".watch-apps input" });
    await send("DOM.setFileInputFiles", { files: [join(root, "web/test-companion/companion.pbw")], nodeId });
    await until("the app to be installed", `document.querySelector(".watch-said").dataset.state === "ok"`, 60);
  };
  const logged = `document.querySelector(".companion-log").textContent`;
  const says = async (what) => {
    await until(`the script to say \`${what}\``, `${logged}.includes(${JSON.stringify(what)})`, 30)
      .catch(async (error) => { throw Error(`${error.message}; it says:\n${await evaluate(logged)}`); });
    log(what);
  };
  // What the app logs comes as the page reads the board, a little behind.
  const heard = async (what) => {
    await until(`the app to log \`${what}\``, `window.zaqaruDebug.read("board").then(({ serial }) => serial.includes(${JSON.stringify(what)}))`, 30);
    log(`the watch ${what}`);
  };
  await until("the watch, and its button", `!!document.querySelector(".watch-said")`);
  const shelf = `"zaqaru-pebble-app-7a61716b617275008e5c636f6d70616e"`;
  await evaluate(`localStorage.setItem(${shelf}, JSON.stringify({ url: "${server.url}/web/test-companion/package.json" }))`);
  await install();
  await says("run 1 on gabbro");
  await says("taken: hello 1");
  await says("the web answered 200: companion");
  await says("taken: again 1");
  await heard("got hello 1, -7, 1000 bytes ending 231");
  await heard("got again 1, 0, 0 bytes ending 0");

  await evaluate(`(() => { const c = document.querySelector(".screen-canvas"); c.focus(); c.dispatchEvent(new KeyboardEvent("keydown", { code: "ArrowRight" })); setTimeout(() => c.dispatchEvent(new KeyboardEvent("keyup", { code: "ArrowRight" })), 150); })()`);
  await says("pressed 1 at again 1");

  await evaluate(`document.querySelector(".companion-bar button").click()`);
  await says("taken: été");
  await heard("got été, 0, 0 bytes ending 0");
  assert.ok(await evaluate(`document.querySelector(".companion-settings").hidden`), "the settings page is still open");

  const kept = await evaluate(`(() => { try { return !!document.querySelector(".companion > iframe").contentDocument; } catch { return false; } })()`);
  assert.equal(kept, false, "the script's frame is not apart from the page");
  if (process.env.SHOTS) {
    const { data } = await send("Page.captureScreenshot", { format: "png" });
    await writeFile(`${process.env.SHOTS}.png`, Buffer.from(data, "base64"));
  }
  await install();
  await says("run 2 on gabbro");
  await says("taken: again 2");
  console.log("passed");
} finally {
  await page?.close();
  server.close();
}
