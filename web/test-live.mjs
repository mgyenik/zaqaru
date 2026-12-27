// Develops an app against a watch, in headless Chrome: `just dev round2 PATH`,
// but with the demo as it is built and a stand-in for the Pebble SDK, so that
// it needs neither. The app is put on the watch, breaks and says how, and is
// put on again once mended, all in the one page, never reloaded.
//
//   node web/test-live.mjs [demo]    default round2
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { chmod, copyFile, mkdir, mkdtemp, readdir, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { browse, root } from "./test-chrome.mjs";

const demo = process.argv[2] ?? "round2";
const started = Date.now();
const log = (line) => console.log(`[${((Date.now() - started) / 1000).toFixed(0)} s] ${line}`);
const scratch = await mkdtemp(join(tmpdir(), "zaqaru-live-"));
const [site, bin, project] = ["site", "bin", "project"].map((name) => join(scratch, name));
let server, page;
try {
  // This checkout, but for the build of its demos.
  await mkdir(join(site, "web"), { recursive: true });
  for (const name of await readdir(join(root, "web"))) {
    if (name === "demo.sh") continue;
    // The server serves the directory it is in, links followed.
    if (name.endsWith(".py")) await copyFile(join(root, "web", name), join(site, "web", name));
    else await symlink(join(root, "web", name), join(site, "web", name));
  }
  await writeFile(join(site, "web/demo.sh"), "echo as it was built\n");
  await mkdir(bin);
  await writeFile(join(bin, "pebble"), `#!/bin/sh
echo "'build' started"
if grep -q broken src/main.c; then echo "../src/main.c:1:1: error: this is broken" >&2; exit 1; fi
mkdir -p build && cp app.bin build/project.pbw
`);
  await chmod(join(bin, "pebble"), 0o755);
  await mkdir(join(project, "src"), { recursive: true });
  await writeFile(join(project, "package.json"), "{}");
  await copyFile(join(root, "demo/round2/bench.pbw"), join(project, "app.bin"));
  await writeFile(join(project, "src/main.c"), "one\n");

  server = spawn("python3", ["-u", join(site, "web/serve.py"), "--dev", "8000", demo, "project"],
    { env: { ...process.env, PATH: `${bin}:${process.env.PATH}`, ZAQARU_FROM: scratch }, stdio: ["ignore", "pipe", "inherit"] });
  const url = await new Promise((resolve, reject) => {
    let heard = "";
    server.stdout.on("data", (data) => {
      const match = (heard += data).match(/demo is ready: (\S+)/);
      if (match) resolve(match[1]);
    });
    server.once("exit", (code) => reject(Error(`the server stopped (${code}): ${heard}`)));
  });
  page = await browse(url);
  const { evaluate, until } = page;
  const watch = `document.querySelector("iframe.shown")?.contentDocument`;
  const said = (state, text, seconds = 60) => until(`the page to say \`${text}\``,
    `(() => { const said = ${watch}?.querySelector(".watch-said"); return said?.dataset.state === "${state}" && said.textContent.includes(${JSON.stringify(text)}) && said.textContent; })()`, seconds)
    .catch(async (error) => { throw Error(`${error.message}; it says: ${await evaluate(`${watch}?.querySelector(".watch-said")?.textContent`)}`); });
  log(await said("ok", "the phone installed Bench"));
  await evaluate(`window.sameOne = true`);
  await writeFile(join(project, "src/main.c"), "broken\n");
  log(await said("failed", "main.c:1:1: error: this is broken"));
  await writeFile(join(project, "src/main.c"), "two\n");
  log(await said("ok", "the phone installed Bench"));
  assert.ok(await evaluate("window.sameOne"), "the page was reloaded");
  console.log("passed");
} finally {
  await page?.close();
  if (server && server.exitCode === null) {
    server.kill("SIGTERM");
    await once(server, "exit");
  }
  await rm(scratch, { recursive: true, force: true });
}
