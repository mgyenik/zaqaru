import assert from "node:assert/strict";
import { test } from "node:test";
import { answerOf, Installer, isApp, uploadOf } from "./install.js";

const BANNER = "A Pebble Round 2: …\nfor more.\n$ ";
const file = (name, bytes) => ({ name, arrayBuffer: async () => Uint8Array.from(bytes).buffer });

test("an app goes to the door as one dropped on the terminal does", () => {
  assert.deepEqual([...uploadOf("my app.pbw", Uint8Array.of(1, 10, 2))], [...new TextEncoder().encode("upload my_app.pbw 3\n"), 1, 10, 2]);
  assert.ok(isApp({ name: "Face.PBW" }) && !isApp({ name: "face.zip" }));
});

test("the door's answer is its last line before it prompts again", () => {
  assert.equal(answerOf(BANNER), null);
  assert.equal(answerOf(`${BANNER}uploaded face.pbw, 9 bytes\n`), null);
  assert.deepEqual(answerOf(`${BANNER}uploaded face.pbw, 9 bytes\nthe phone installed face: 9 bytes, in 2 parts\n$ `), { ok: true, text: "the phone installed face: 9 bytes, in 2 parts" });
  assert.ok(answerOf(`${BANNER}the phone rings: a call from Ada\n$ `).ok);
  assert.ok(!answerOf(`${BANNER}the phone could not install face: why\n$ `).ok);
  assert.deepEqual(answerOf(`${BANNER}uploaded face.pbw, 9 bytes\ninstall: face.pbw: not a zip\n$ `), { ok: false, text: "install: face.pbw: not a zip" });
});

test("apps are installed one after another, each on a session of its own", async () => {
  const written = [], closed = [];
  let next = 0;
  const installer = new Installer({ open: () => ++next, write: (id) => written.push(id), close: (id) => closed.push(id) });
  const first = installer.install(file("a.pbw", [1])), second = installer.install(file("b.pbw", [2]));
  const settle = () => new Promise((resolve) => setTimeout(resolve, 5));
  await settle();
  assert.deepEqual(written, [1]);
  assert.equal(installer.heard({ id: 9, data: "x" }), false);
  installer.heard({ id: 1, data: BANNER });
  installer.heard({ id: 1, data: "uploaded\nthe phone installed a: 1 bytes\n$ " });
  assert.ok((await first).ok);
  await settle();
  assert.deepEqual([written, closed], [[1, 2], [1]]);
  installer.heard({ id: 2, ended: true, error: "gone" });
  assert.deepEqual(await second, { ok: false, text: "the bench went away: gone" });
});
