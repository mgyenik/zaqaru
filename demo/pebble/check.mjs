// Wears the Pebble bench under Node, as the page does in a browser: the
// watch left to boot against the container's clock, its screen touched,
// its buttons pressed and its battery put on the charger by lines typed
// at the door, and its screen read after each.
//
//   node demo/pebble/check.mjs <pebble.wasm | round2.wasm> [screens-prefix]
//
// Exits 0 if the watch came up without a fault, drew its round screen,
// drew something else for each thing done to it, lit its backlight when
// shaken, ran its motor for a notification and the charger, answered at
// its firmware's console, took its time zone from its phone, and ran an
// app its phone installed. With a prefix, each screen is written beside it
// as a PPM: prefix-launcher.ppm, and so on.

import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { Container, Edge, standardMounts, text } from "../../web/zaqaru.js";

const [modulePath, prefix] = process.argv.slice(2);
if (!modulePath) {
  console.error("usage: node demo/pebble/check.mjs <pebble.wasm> [screens-prefix]");
  process.exit(2);
}
const module = await WebAssembly.compile(readFileSync(modulePath));
const edge = new Edge([80]);
const container = await Container.instantiate(module, standardMounts({ seed: null, edge }));
container.step(0);
let retired = 0;
let terminal = "";
const door = edge.open(80, { onData: (data) => (terminal += text(data)), onClose: () => {} });
const run = () => {
  container.step(retired + 4000000);
  retired = container.value("statistics").retired;
};
const began = performance.now();
const until = async (what, done, seconds = 120) => {
  const from = performance.now();
  while (!done()) {
    if (performance.now() - from > seconds * 1000) {
      console.error(`gave up waiting for ${what}, ${seconds} s on; the door's session:\n${terminal.slice(-600)}`);
      console.error(`the watch's console:\n${container.value("board").serial.slice(-1200)}`);
      process.exit(1);
    }
    run();
    await new Promise(setImmediate);
  }
};
const board = () => container.value("board");
const simulated = () => board().simulated_ms;
const type = (line) => door.send(new TextEncoder().encode(line + "\n"));
/// Types a line and runs the watch on by so many of its own milliseconds.
const after = async (line, ms) => {
  const prompts = terminal.split("$ ").length;
  type(line);
  await until(`\`${line}\` to be answered`, () => terminal.split("$ ").length > prompts);
  const from = simulated();
  await until(`the watch to run ${ms} ms after \`${line}\``, () => simulated() >= from + ms);
};
const screens = [];
const screen = (name) => {
  const display = container.value("board/display/0");
  if (!display.pixels) return fail(`no screen for ${name}: ${JSON.stringify(display)}`);
  const pixels = Buffer.from(display.pixels, "base64");
  const palette = Buffer.from(display.palette, "base64");
  const rgb = display.format === "indexed" ? Buffer.concat([...pixels].map((i) => palette.subarray(3 * i, 3 * i + 3))) : pixels;
  if (prefix) writeFileSync(`${prefix}-${name}.ppm`, Buffer.concat([Buffer.from(`P6 ${display.width} ${display.height} 255\n`), rgb]));
  const colours = new Set();
  for (let i = 0; i < rgb.length; i += 3) colours.add((rgb[i] << 16) | (rgb[i + 1] << 8) | rgb[i + 2]);
  screens.push({ name, display, rgb, digest: createHash("sha256").update(rgb).digest("hex"), colours: colours.size, corner: rgb.subarray(0, 3) });
  return screens.at(-1);
};
const failures = [];
const fail = (why) => failures.push(why);

await until("the door's prompt", () => terminal.endsWith("$ "));
// The watch itself, not the emulator's board: its phone is not told of, and
// its clock's style is its own to set.
const real = board().chip === "sf32lb52j";
// As fast as the host can go: Pebble OS takes four seconds of its own time
// to come up, most of it its file system's first look at its flash.
// The Round 2 has done that already, and once up is asleep so much that at
// full speed its hours would go by: it is left at a watch's pace, and is
// up when it lights its screen.
await after(real ? "speed 1" : "speed max", 0);
await until("the launcher", () => /Starting Launcher/.test(board().serial) && (!real || board().watch.light > 0));
// And then as a watch is worn: a press is held for a tenth of a second
// of the container's time, which at any other speed is not one of the
// watch's.
await after("speed 1", 1500);
const launcher = screen("launcher");
// A finger: a tap opens the row under it, a drag upwards scrolls the menu
// that opened, and a swipe to the right goes back, as the back button does.
await after("tap 130 130", 1500);
screen("settings");
await after("swipe 130 200 130 60", 1500);
screen("settings-scrolled");
await after("swipe 30 130 200 130", 1500);
const swipedBack = screen("launcher-by-swipe");
// What the world tells it: that a phone is there, which the launcher's
// Settings row shows.
if (!real) {
  await after("phone on", 1000);
  screen("launcher-with-a-phone");
}
await after("press back", 1500);
screen("watchface");
// Its backlight, lit by the press, goes out, and a flick of the wrist
// lights it again.
await until("the backlight to go out", () => board().watch.light === 0);
await after("shake", 300);
const litByShake = board().watch.light;
// Its firmware's own console, typed at: a notification, the clock's style
// where the notification writes the time, and an alarm.
const buzzesBeforeNotification = board().watch.buzzes;
await after("notify", 2000);
screen("notification");
const buzzesAfterNotification = board().watch.buzzes;
if (!real) {
  await after("hours 24", 1000);
  screen("notification-24h");
}
await after("press back", 1500);
screen("watchface-again");
await after("alarm", 2000);
screen("alarm");
await after("press down", 1500);
screen("watchface-after-the-alarm");
await after("press select", 1500);
screen("launcher-again");
await after("press down", 1000);
screen("music");
const buzzesBefore = board().watch?.buzzes ?? 0;
await after("battery 20 charging", 2500);
screen("charging");

// Its time zone, set by its phone as the page sets it to the zone where
// it is shown — its clock stays UTC's — and the console, asked what the
// firmware made of it and what is running.
const said = terminal.length;
await after("zone 330 Asia/Kolkata", 500);
const offset = board().watch.wall - Date.now() / 1000;
// The phone is done when the watch has its message; the firmware acts on it
// when it gets to it.
for (let asked = 0; asked < 8 && !/Region: Asia/.test(terminal.slice(said)); asked++) {
  await after("pbl pebble time show", 250);
}
await after("pbl pebble version", 0);
// An app, installed by the phone: the watch starts it. The charger's
// notice is put away first, which would lie over it.
await after("press back", 1500);
await after("apps", 0);
await after("install bench", 2000);
const app = screen("app");
await after("press select", 1500);
screen("app-pressed");
const answered = terminal.slice(said);

const last = board();
const { display } = launcher;
if (!(display.width === 260 && display.height === 260 && display.round && display.watch)) {
  fail(`the screen is not a Round 2's: ${display.width}×${display.height}, round ${display.round}, watch ${display.watch}`);
}
// Outside the circle nothing shows, and inside it something is drawn.
if (launcher.corner.some((channel) => channel !== 0)) fail("the corner of a round screen is not black");
for (const { name, colours } of screens) if (colours < 3) fail(`the ${name} screen is blank: ${colours} colours`);
for (let i = 1; i < screens.length; i++) {
  if (screens[i].digest === screens[i - 1].digest) fail(`the ${screens[i].name} screen is the ${screens[i - 1].name} screen: nothing happened`);
}
if (last.faults !== 0) fail(`${last.faults} faults`);
if (last.state !== "running") fail(`the watch is ${last.state}`);
if (last.core !== "Cortex-M33") fail(`its core is a ${last.core}`);
if (!(litByShake > 0)) fail(`a shake did not light the backlight: ${litByShake}`);
if (!(buzzesAfterNotification > buzzesBeforeNotification)) fail("a notification came and the motor never ran");
if (!(Math.abs(offset) < 30)) fail(`set by its phone, the watch's clock is ${offset.toFixed(0)} s from UTC`);
if (!/the phone set the time, in Asia\/Kolkata \(UTC\+5:30\)/.test(answered)) fail(`\`zone\` did not say the phone set the time:\n${answered}`);
if (!/Offset: 19800[\s\S]*Region: Asia\/Kolkata/.test(answered)) fail(`the firmware does not say it is in Asia/Kolkata:\n${answered}`);
if (!/bench +the image's: Bench, \d+ bytes/.test(answered)) fail(`\`apps\` does not list the bench's app:\n${answered}`);
if (!/the phone installed Bench: \d+ bytes, in 2 parts/.test(answered)) fail(`the app was not installed:\n${answered}`);
if (!/the bench's app is up/.test(last.serial)) fail("the app did not say it was up on the watch's console");
if (/\x1b_/.test(last.serial)) fail("a frame of the phone's shows in the console's text");
// The app's own background, a blue nothing of the system's is, over most
// of the screen.
const blue = (rgb) => {
  let count = 0;
  for (let i = 0; i < rgb.length; i += 3) count += rgb[i] === 0 && rgb[i + 1] === 0 && rgb[i + 2] === 0x55;
  return count;
};
if (app && !(blue(app.rgb) > 30000)) fail(`the app is not on the screen: ${blue(app.rgb)} pixels of its blue`);
if (blue(launcher.rgb) > 100) fail("the launcher is the app's blue: the check for the app says nothing");
if (!/Running FW:[\s\S]*short:[0-9a-f]{7}/.test(answered)) fail(`the firmware's console did not say its version:\n${answered}`);
if (swipedBack.digest !== launcher.digest) fail("a swipe to the right did not go back to the launcher");
if (!(last.watch?.buzzes > buzzesBefore)) fail("the charger went on and the motor never ran");
// 2001 is long past: the watch was told the time.
if (!(last.watch?.wall > 1_000_000_000)) fail(`the watch thinks it is ${last.watch?.wall} s after 1970`);

console.log(
  `${((performance.now() - began) / 1000).toFixed(1)} s here: the watch ran ${(last.simulated_ms / 1000).toFixed(1)} s, ` +
    `${(last.instructions / 1e6).toFixed(0)} M instructions, drew ${last.display.frames} frames and buzzed ${last.watch?.buzzes} times`,
);
for (const why of failures) console.error(`check: ${why}`);
if (failures.length) console.error(`the watch's console:\n${last.serial.slice(-1200)}`);
process.exit(failures.length ? 1 : 0);
