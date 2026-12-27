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
// It is replied to by voice: the microphone hears what is said, the phone
// takes it down, and the watch sends it. The menu has Dismiss first.
await after("press select", 1000);
await after("press down", 500);
await after("press select", 1000);
await after("say on my way with biscuits", 0);
await after("press select", 1000);
screen("listening");
await after("speed 1", 2500);
screen("dictated");
await after("press select", 1500);
screen("replied");
await after("board", 1500);
await after("press back", 0);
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

await after("press back", 1500);
await after("open bench", 2000);
const reopened = screen("app-reopened");
await after("remove Bench", 1500);
screen("app-removed");
await after("apps", 0);

// What goes on on its phone: a call, answered on the watch; something in
// the calendar, which is the first thing down from the watchface; the
// weather and the music, which the launcher shows, and the Music app works.
await after("press back", 1500);
await after("call Ada Lovelace, 555 0199", 1500);
screen("call");
await after("press up", 1500);
screen("call-answered");
await after("press down", 3500);
await after("event 25 30 Standup @ the kitchen", 500);
await after("press down", 2500);
screen("timeline");
await after("press back", 1500);
await after("weather Paris: 18 rain 21 12 sun 25 14", 500);
await after("music on", 500);
await after("press select", 1500);
screen("launcher-with-music");
await after("press select", 2000);
screen("music");
await after("press down", 1500);
screen("music-next");

const answered = said();
if (!(blue(reopened) > 30000)) fail(`the app was not opened by the phone: ${blue(reopened)} pixels of its blue`);
if (!/the phone removed the app Bench/.test(answered)) fail("the app was not removed");
if (/on the watch: Bench/.test(answered)) fail("the phone still has the app it removed");
if (!/the phone put the event Standup on the timeline/.test(answered)) fail("the event was not put on the timeline");
if (!/the phone sent the weather in Paris/.test(answered)) fail("the weather was not sent");
if (!/took down "on my way with biscuits", from [\d.]+ s of sound/.test(answered)) fail("what was said was not taken down, or the microphone heard nothing");
if (!/sent Ada the reply: on my way with biscuits/.test(answered)) fail("the reply was not sent");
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
