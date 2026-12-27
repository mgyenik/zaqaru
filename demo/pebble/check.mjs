// Wears the Pebble bench under Node, as the page does in a browser: the
// watch left to boot against the container's clock, its screen touched,
// its buttons pressed and its battery put on the charger by lines typed
// at the door, and its screen read after each.
//
//   node demo/pebble/check.mjs <pebble.wasm> [screens-prefix]
//
// Exits 0 if the watch came up without a fault, drew its round screen,
// drew something else for each thing done to it, lit its backlight when
// shaken, ran its motor for a notification and the charger, answered at
// its firmware's console, took its time zone from its phone, and ran an
// app its phone installed. With a prefix, each screen is written beside it
// as a PPM: prefix-launcher.ppm, and so on.

import { blue, wear } from "./watch.mjs";

const [modulePath, prefix] = process.argv.slice(2);
if (!modulePath) {
  console.error("usage: node demo/pebble/check.mjs <pebble.wasm> [screens-prefix]");
  process.exit(2);
}
const { board, until, after, screen, fail, finish, said } = await wear(modulePath, prefix);
// As fast as the host can go: Pebble OS takes four seconds of its own time
// to come up, most of it its file system's first look at its flash.
await after("speed max", 0);
await until("the launcher", () => /Starting Launcher/.test(board().serial));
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
await after("phone on", 1000);
screen("launcher-with-a-phone");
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
await after("hours 24", 1000);
screen("notification-24h");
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
const from = said().length;
await after("zone 330 Asia/Kolkata", 500);
const offset = board().watch.wall - Date.now() / 1000;
// The phone is done when the watch has its message; the firmware acts on it
// when it gets to it.
for (let asked = 0; asked < 8 && !/Region: Asia/.test(said().slice(from)); asked++) {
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
const answered = said().slice(from);

const last = board();
if (!(litByShake > 0)) fail(`a shake did not light the backlight: ${litByShake}`);
if (!(buzzesAfterNotification > buzzesBeforeNotification)) fail("a notification came and the motor never ran");
if (!(Math.abs(offset) < 30)) fail(`set by its phone, the watch's clock is ${offset.toFixed(0)} s from UTC`);
if (!/the phone set the time, in Asia\/Kolkata \(UTC\+5:30\)/.test(answered)) fail(`\`zone\` did not say the phone set the time:\n${answered}`);
if (!/Offset: 19800[\s\S]*Region: Asia\/Kolkata/.test(answered)) fail(`the firmware does not say it is in Asia/Kolkata:\n${answered}`);
if (!/bench +the image's: Bench, \d+ bytes/.test(answered)) fail(`\`apps\` does not list the bench's app:\n${answered}`);
if (!/the phone installed Bench: \d+ bytes, in 2 parts/.test(answered)) fail(`the app was not installed:\n${answered}`);
if (!/the bench's app is up/.test(last.serial)) fail("the app did not say it was up on the watch's console");
if (/\x1b_/.test(last.serial)) fail("a frame of the phone's shows in the console's text");
// The app is over most of the screen.
if (app && !(blue(app) > 30000)) fail(`the app is not on the screen: ${blue(app)} pixels of its blue`);
if (blue(launcher) > 100) fail("the launcher is the app's blue: the check for the app says nothing");
if (!/Running FW:[\s\S]*short:[0-9a-f]{7}/.test(answered)) fail(`the firmware's console did not say its version:\n${answered}`);
if (swipedBack.digest !== launcher.digest) fail("a swipe to the right did not go back to the launcher");
if (!(last.watch?.buzzes > buzzesBefore)) fail("the charger went on and the motor never ran");
// 2001 is long past: the watch was told the time.
if (!(last.watch?.wall > 1_000_000_000)) fail(`the watch thinks it is ${last.watch?.wall} s after 1970`);

finish();
