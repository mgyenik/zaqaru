import assert from "node:assert/strict";
import { test } from "node:test";
import { ScreenView } from "./screen.js";

/// A screen with no page: what `poll` and `pushed` need of one.
const screen = (live, answer) => {
  const drawn = [];
  const view = Object.assign(Object.create(ScreenView.prototype), {
    frame: null, busy: false, pushedAt: -Infinity, status: {}, live: () => live, read: async () => answer,
    draw(value) { drawn.push(value.frame); this.frame = value.frame; },
  });
  return { view, drawn };
};

test("a live screen that stands still does not go back to an older frame", async () => {
  const { view, drawn } = screen(true, { frame: 3, pixels: "" });
  view.pushed({ frame: 7, pixels: "" });
  view.pushedAt = -Infinity; // nothing new for a while
  await view.poll();
  assert.deepEqual(drawn, [7]);
});

test("at an instant stood at, the frame there is drawn, older or not", async () => {
  const { view, drawn } = screen(false, { frame: 3, pixels: "" });
  view.frame = 7;
  await view.poll();
  assert.deepEqual(drawn, [3]);
});
