// A watch's bench under Node, as the page runs it in a browser: lines typed
// at its door, its screen read, and what is wrong with it collected. For
// check.mjs here and demo/round2's.

import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { Container, Edge, standardMounts, text } from "../../web/zaqaru.js";

/// Runs the module at `modulePath` as far as its door's prompt. With a
/// `prefix`, each screen read is written beside it as a PPM.
export async function wear(modulePath, prefix) {
  const module = await WebAssembly.compile(readFileSync(modulePath));
  const edge = new Edge([80]);
  const powered = Date.now();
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
  /// How far the watch's clock is from right, in seconds. It is right by the
  /// time it was turned on, and how long it has run since: on a busy host
  /// that is less than has passed.
  const wrongBy = () => board().watch.wall - (powered + simulated()) / 1000;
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

  /// Says how the run went, and leaves: 0 if nothing was wrong.
  const finish = () => {
    const last = board();
    const { display } = screens[0];
    if (!(display.width === 260 && display.height === 260 && display.round && display.watch)) {
      fail(`the screen is not a Round 2's: ${display.width}×${display.height}, round ${display.round}, watch ${display.watch}`);
    }
    // Outside the circle nothing shows, and inside it something is drawn.
    if (screens[0].corner.some((channel) => channel !== 0)) fail("the corner of a round screen is not black");
    for (const { name, colours } of screens) if (colours < 3) fail(`the ${name} screen is blank: ${colours} colours`);
    for (let i = 1; i < screens.length; i++) {
      if (screens[i].digest === screens[i - 1].digest) fail(`the ${screens[i].name} screen is the ${screens[i - 1].name} screen: nothing happened`);
    }
    if (last.faults !== 0) fail(`${last.faults} faults`);
    if (last.state !== "running") fail(`the watch is ${last.state}`);
    if (last.core !== "Cortex-M33") fail(`its core is a ${last.core}`);
    console.log(
      `${((performance.now() - began) / 1000).toFixed(1)} s here: the watch ran ${(last.simulated_ms / 1000).toFixed(1)} s, ` +
        `${(last.instructions / 1e6).toFixed(0)} M instructions, drew ${last.display.frames} frames and buzzed ${last.watch?.buzzes} times`,
    );
    for (const why of failures) console.error(`check: ${why}`);
    if (failures.length) console.error(`the door's session:\n${terminal.slice(-1200)}\nthe watch's console:\n${last.serial.slice(-1200)}`);
    process.exit(failures.length ? 1 : 0);
  };

  await until("the door's prompt", () => terminal.endsWith("$ "));
  return { board, wrongBy, until, after, screen, screens, fail, finish, said: () => terminal };
}

/// How much of a screen is the bench's app's own background, a blue
/// nothing of the system's is: in pixels.
export const blue = ({ rgb }) => {
  let count = 0;
  for (let i = 0; i < rgb.length; i += 3) count += rgb[i] === 0 && rgb[i + 1] === 0 && rgb[i + 2] === 0x55;
  return count;
};
