// Wears the Round 2 bench under Node, as the page does in a browser. The
// watch runs the firmware it ships with, which has no console: all there
// is to go by is what its wearer has — its screen, its buttons, its motor
// and its backlight — and what its phone hears over Bluetooth.
//
//   node demo/round2/check.mjs <round2.wasm> [screens-prefix]
//
// Exits 0 if the watch came up without a fault and found the phone it is
// paired with, drew something else for each thing done to it, lit its
// backlight when shaken, ran its motor for a notification and the charger,
// took the time, the zone and the clock's style from its phone, found it
// again after losing it, and ran an app it installed. With a prefix, each
// screen is written beside it as a PPM: prefix-watchface.ppm, and so on.

import { blue, wear } from "../pebble/watch.mjs";

const [modulePath, prefix] = process.argv.slice(2);
if (!modulePath) {
  console.error("usage: node demo/round2/check.mjs <round2.wasm> [screens-prefix]");
  process.exit(2);
}
const { board, wrongBy, until, after, screen, fail, finish, said } = await wear(modulePath, prefix);
const connected = () => board().watch.phone.connected;

// The file system is made and the phone paired with already (build.sh).
// The watch sleeps so much that at full speed its hours would go by, so it
// is left at a watch's pace.
await after("speed 1", 0);
await until("the watch to light its screen and find its phone", () => board().watch.light > 0 && connected());
await after("speed 1", 2500);
const first = screen("first");

// Its zone, as its phone sets it: the hour hand is somewhere else. The
// watchface looks at the time as each minute begins, and as it is come back
// to, which is sooner.
await after("zone 0 Etc/UTC", 1500);
await after("press back", 1500);
screen("watchface");
await after("zone 330 Asia/Kolkata", 1000);
const offset = wrongBy();
await after("press select", 1500);
await after("press back", 1500);
screen("watchface-in-kolkata");

// A finger: a tap opens the row under it, a drag upwards scrolls the menu
// that opened, and a swipe to the right goes back, as the back button does.
await after("press select", 1500);
const launcher = screen("launcher");
await after("tap 130 130", 1500);
screen("tapped");
await after("swipe 30 130 200 130", 1500);
const swipedBack = screen("launcher-by-swipe");
await after("press down", 1000);
screen("launcher-down");
await after("press back", 1500);
screen("watchface-again");

// Its backlight, lit by the press, goes out, and a flick of the wrist
// lights it again.
await until("the backlight to go out", () => board().watch.light === 0);
await after("shake", 300);
const litByShake = board().watch.light;

// A notification, from its phone; and the phone lost, and found.
const buzzesBeforeNotification = board().watch.buzzes;
await after("notify Ada: The kettle is on", 2000);
screen("notification");
const buzzesAfterNotification = board().watch.buzzes;
// The time is written on it, and on the next in the clock's other style.
await after("press back", 1500);
await after("hours 24", 500);
await after("notify Ada: The kettle is on", 2000);
screen("notification-24h");
await after("hours 12", 500);
await after("press back", 1500);
await after("phone off", 0);
await until("the watch to lose its phone", () => !connected());
await after("phone on", 0);
await until("the watch to find its phone again", connected);

const buzzesBeforeCharger = board().watch.buzzes;
await after("battery 20 charging", 2500);
screen("charging");
const buzzesAfterCharger = board().watch.buzzes;
await after("press back", 1500);

// An app, which the watch starts once its phone has installed it.
await after("apps", 0);
await after("install bench", 2000);
const app = screen("app");
await after("press select", 1500);
screen("app-pressed");

const answered = said();
if (!(litByShake > 0)) fail(`a shake did not light the backlight: ${litByShake}`);
if (!(buzzesAfterNotification > buzzesBeforeNotification)) fail("a notification came and the motor never ran");
if (!(buzzesAfterCharger > buzzesBeforeCharger)) fail("the charger went on and the motor never ran");
if (!(Math.abs(offset) < 30)) fail(`set by its phone, the watch's clock is ${offset.toFixed(0)} s from right`);
if (!/the phone set the time, in Asia\/Kolkata \(UTC\+5:30\)/.test(answered)) fail("`zone` did not say the phone set the time");
if (!/bench +the image's: Bench, \d+ bytes/.test(answered)) fail("`apps` does not list the bench's app");
if (!/the phone installed Bench: \d+ bytes, in 2 parts/.test(answered)) fail("the app was not installed");
if (app && !(blue(app) > 30000)) fail(`the app is not on the screen: ${blue(app)} pixels of its blue`);
if (blue(first) > 100) fail("the first screen is the app's blue: the check for the app says nothing");
if (swipedBack.digest !== launcher.digest) fail("a swipe to the right did not go back to the launcher");

finish();
