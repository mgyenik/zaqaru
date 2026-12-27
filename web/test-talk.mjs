// Talking to a watch, in headless Chrome: a recording is the browser's
// microphone, and what is said while Talk is held goes through the page, the
// watch's own microphone, its firmware's Speex and its Bluetooth to its phone;
// what the phone heard is held against the recording.
//
//   node web/test-talk.mjs [demo]     default round2
//
// With WORDS=1 the page also fetches its speech model, 47 MB, from the web,
// and the watch is to be told what was said, made out from what its phone
// heard.
//
// With HEADLESS=1 the watch is a headless session's, and the page has joined
// it; and going back to when it was being talked to finds the same memory.
//
// The recording is made with macOS's `say`, or is SPEECH: a mono WAV, 16 bits
// at 48,000 a second. HEARD names a WAV to write what the phone heard to, and
// SHOTS a prefix for a picture of the page, at the end or as it failed.
import assert from "node:assert/strict";
import { execFile, execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { browse, root, serve } from "./test-chrome.mjs";

const demo = process.argv[2] ?? "round2";
const started = Date.now();
const log = (line) => console.log(`[${((Date.now() - started) / 1000).toFixed(0)} s] ${line}`);
const work = await mkdtemp(join(tmpdir(), "zaqaru-talk-"));
let speech = process.env.SPEECH;
if (!speech) {
  speech = join(work, "speech.wav");
  execFileSync("say", ["-o", join(work, "speech.aiff"), "Tell her I will be there at seven with the biscuits"]);
  execFileSync("afconvert", ["-f", "WAVE", "-d", "LEI16@48000", "-c", "1", join(work, "speech.aiff"), speech]);
}

/// How loud a sound is, each 50 ms of it.
function loudness(samples, rate) {
  const out = [];
  const step = rate / 20;
  for (let at = 0; at + step <= samples.length; at += step) out.push(Math.sqrt(samples.slice(at, at + step).reduce((sum, x) => sum + x * x, 0) / step));
  return out;
}
/// How alike two sounds are, wherever one begins in the other, to a
/// hundredth of a second: 1 is the same.
function alike(said, heard) {
  const a = loudness(said, 48000);
  let best = 0;
  for (let late = 0; late < 5; late++) {
    const b = loudness(heard.slice(late * 160), 16000);
    for (let shift = -20; shift < b.length; shift++) {
      const pairs = a.map((x, i) => [x, b[i + shift] ?? 0]);
      const mean = (n) => pairs.reduce((sum, pair) => sum + pair[n], 0) / pairs.length;
      const [ma, mb] = [mean(0), mean(1)];
      const [ab, aa, bb] = pairs.reduce(([ab, aa, bb], [x, y]) => [ab + (x - ma) * (y - mb), aa + (x - ma) ** 2, bb + (y - mb) ** 2], [0, 0, 0]);
      best = Math.max(best, ab / Math.sqrt(aa * bb || 1));
    }
  }
  return best;
}

let server = null;
let page;
let debug;
let id;
if (process.env.HEADLESS) {
  const child = spawn(process.execPath, [join(root, "web/headless.mjs"), "--port", "0"], { stdio: ["ignore", "pipe", "inherit"] });
  const url = /http:\S+?:\d+/.exec(String((await once(child.stdout, "data"))[0]))[0];
  const port = new URL(url).port;
  server = { url, close: () => child.kill() };
  debug = (...args) => new Promise((resolve, reject) => execFile(process.execPath, [join(root, "web/debug.mjs"), ...args], { env: { ...process.env, ZAQARU_DEBUG_PORT: port }, maxBuffer: 1 << 26 }, (error, out, err) => (error ? reject(Error(`${args.join(" ")}: ${err}`)) : resolve(out.trim()))));
  id = await debug("open", demo);
} else server = await serve();
try {
  // Chrome's audio service, in its sandbox, cannot read the recording, and
  // is silent: this test's Chrome has it in the browser's own process.
  page = await browse(id ? await debug("page", id) : `${server.url}/web/?demo=${demo}`, ["--use-fake-ui-for-media-stream", "--use-fake-device-for-media-stream", `--use-file-for-fake-audio-capture=${speech}%noloop`, "--disable-features=AudioServiceSandbox,AudioServiceOutOfProcess", "--autoplay-policy=no-user-gesture-required"]);
  const { evaluate, until } = page;
  // By the watch's clock, not this one: a busy computer's watch is behind,
  // and a press too short for it is no press.
  const after = async (ms) => {
    const now = () => evaluate(`window.zaqaruDebug.read("board").then((b) => b.simulated_ms)`);
    for (const [from, began] = [await now(), Date.now()]; (await now()) < from + ms; await new Promise((resolve) => setTimeout(resolve, 20))) assert.ok(Date.now() - began < 60000, "the watch has stopped");
  };
  const press = async (code) => {
    const key = (type) => evaluate(`(() => { const c = document.querySelector(".screen-canvas"); c.focus(); c.dispatchEvent(new KeyboardEvent("${type}", { code: "${code}" })); })()`);
    await key("keydown");
    await after(150);
    await key("keyup");
    await after(1500);
  };
  const phone = async (name) => {
    await evaluate(`document.querySelector(".watch-said").dataset.state = "", [...document.querySelectorAll(".watch-phone button")].find((b) => b.textContent === "${name}").click()`);
    await until(name, `document.querySelector(".watch-said").dataset.state === "ok"`, 60)
      .catch(async (error) => { throw Error(`${error.message}; beside the watch: ${await evaluate(`document.querySelector(".watch-said").outerHTML + document.getElementById("play").textContent`)}`); });
  };
  await until("the watch, and its button to talk", `!!document.querySelector(".watch-talk")`);
  if (process.env.WORDS) {
    await evaluate(`document.querySelector(".watch-words").click()`);
    await until("the speech model", `document.querySelector(".watch-words").hidden || document.querySelector(".watch-said").dataset.state === "failed"`, 90);
    log(await evaluate(`document.querySelector(".watch-said").textContent`));
  }
  await phone("Notify");
  await after(2000);
  await press("ArrowRight"); // its actions: Dismiss, and Reply
  await press("ArrowDown");
  await press("ArrowRight"); // Reply, and by voice
  await press("ArrowRight");
  const before = await evaluate(`window.zaqaruDebug.read("board").then((b) => b.watch.phone.outcomes)`);
  log(`the watch should be listening, ${before} outcomes so far`);
  const talk = (type) => evaluate(`document.querySelector(".watch-talk").dispatchEvent(new KeyboardEvent("${type}", { code: "Space" }))`);
  await talk("keydown");
  // As its user is told to wait for, while the browser opens a microphone.
  await until("the microphone", `document.querySelector(".watch-said").textContent.startsWith("talk:")`, 30);
  await new Promise((resolve) => setTimeout(resolve, 1500));
  let mid = null;
  if (id) {
    // As it is now, mid-sentence: to be found again once it is past.
    await debug("pause", id);
    const { board } = JSON.parse(await debug("status", id, "--max", "0"));
    mid = { at: `${board.time_ps}ps`, memory: await debug("read", id, "board/digest/memory") };
    await debug("run", id);
  }
  await new Promise((resolve) => setTimeout(resolve, 1500));
  await talk("keyup");
  // Twenty seconds of the watch's, which a busy computer takes longer over.
  const clock = () => evaluate(`window.zaqaruDebug.read("board").then((b) => b.simulated_ms)`);
  const heardBy = async () => {
    for (const [from, began] = [await clock(), Date.now()]; !(await evaluate(`!!window.zaqaruHeard`)); await new Promise((resolve) => setTimeout(resolve, 200)))
      if ((await clock()) > from + 20000 || Date.now() - began > 180000) throw Error("the phone has not heard it");
  };
  await heardBy()
    .catch(async (error) => { throw Error(`${error.message}; beside the watch: ${await evaluate(`document.querySelector(".watch-said").textContent`)}\n${JSON.stringify(await evaluate(`window.zaqaruDebug.read("board").then((b) => b.watch.phone)`))}`); });
  const heard = await evaluate(`Array.from(window.zaqaruHeard.sound)`);
  log(`the phone heard ${(heard.length / 16000).toFixed(1)} s`);
  if (process.env.HEARD) {
    const wav = Buffer.alloc(44 + 2 * heard.length);
    wav.write("RIFF"), wav.writeUInt32LE(36 + 2 * heard.length, 4), wav.write("WAVEfmt ", 8), wav.writeUInt32LE(16, 16);
    wav.writeUInt16LE(1, 20), wav.writeUInt16LE(1, 22), wav.writeUInt32LE(16000, 24), wav.writeUInt32LE(32000, 28), wav.writeUInt16LE(2, 32), wav.writeUInt16LE(16, 34);
    wav.write("data", 36), wav.writeUInt32LE(2 * heard.length, 40);
    heard.forEach((x, i) => wav.writeInt16LE(Math.round(x * 32767), 44 + 2 * i));
    await writeFile(process.env.HEARD, wav);
  }
  const file = await readFile(speech);
  const data = file.indexOf("data") + 8;
  const said = Array.from(new Int16Array(file.buffer.slice(file.byteOffset + data, file.byteOffset + data + (file.length - data & ~1))));
  const likeness = alike(said, heard);
  log(`it is ${(100 * likeness).toFixed(0)}% like what was said`);
  assert.ok(likeness > 0.95, "what the phone heard is not what was said");
  if (mid) {
    await debug("read", id, "board/digest/memory", "--at", "3s");
    const past = async () => debug("read", id, "board/digest/memory", "--at", mid.at);
    assert.equal(await past(), mid.memory, "talked to again, the watch is not as it was");
    log("gone back to, it hears the same");
  }
  assert.ok(await evaluate(`!document.querySelector(".watch-heard").hidden`), "what was heard cannot be played");
  if (process.env.WORDS) {
    const made = await until("its words", `(({ textContent, dataset }) => (/made out|speech/.test(textContent) && dataset.state !== "busy" ? textContent : ""))(document.querySelector(".watch-said"))`, 15);
    log(made);
    if (!process.env.SPEECH) for (const word of ["there", "seven|7", "biscuits"]) assert.match(made, RegExp(word));
    const told = () => evaluate(`window.zaqaruDebug.read("board").then((b) => b.watch.phone.outcomes)`);
    for (const from = Date.now(); (await told()) <= before; await new Promise((resolve) => setTimeout(resolve, 200))) assert.ok(Date.now() - from < 15000, "the watch was not told");
    await new Promise((resolve) => setTimeout(resolve, 1500));
  }
  if (process.env.SHOTS) await writeFile(`${process.env.SHOTS}.png`, Buffer.from((await page.send("Page.captureScreenshot")).data, "base64"));
  console.log("passed");
} catch (error) {
  if (page && process.env.SHOTS) await writeFile(`${process.env.SHOTS}-failed.png`, Buffer.from((await page.send("Page.captureScreenshot")).data, "base64"));
  throw error;
} finally {
  await page?.close();
  server.close();
  await rm(work, { recursive: true, force: true });
}
