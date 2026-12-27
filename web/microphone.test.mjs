import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { Microphone } from "./microphone.js";
import { decodeFrames } from "./speex/speex.js";
import { spoken, textOf } from "./words.js";

const path = (...segments) => segments.map((segment) => new TextEncoder().encode(segment));
const hear = (microphone, samples) => microphone.hear(new Uint8Array(Int16Array.from(samples).buffer));
const ask = (microphone, most) => microphone.read(path("services", "microphone", "pending", String(most)));

test("sound is given once some is in hand, in order, and all of it", () => {
  const microphone = new Microphone();
  assert.equal(ask(microphone, 6400), null);
  microphone.begin();
  hear(microphone, Array.from({ length: 9500 }, (_, n) => n));
  assert.equal(ask(microphone, 6400), null, "too little yet: a gap would be silence");
  hear(microphone, Array.from({ length: 500 }, (_, n) => 9500 + n));
  const heard = [];
  for (let some; (some = ask(microphone, 1400)); ) heard.push(...new Int16Array(some.buffer));
  assert.deepEqual(heard, Array.from({ length: 10000 }, (_, n) => n));
  hear(microphone, new Int16Array(10));
  assert.equal(ask(microphone, 6400), null);
  microphone.end();
  assert.equal(ask(microphone, 6400).length, 20, "the last is given, however little");
  hear(microphone, new Int16Array(5000));
  microphone.begin();
  assert.equal(ask(microphone, 6400), null, "what was left is not heard with what is said next");
});

test("a watch that never listens does not fill the page's memory", () => {
  const microphone = new Microphone();
  for (let n = 0; n < 100; n++) hear(microphone, new Int16Array(16000));
  assert.ok(microphone.length <= 60 * 16000);
});

test("the decoder takes a session's frames, and says what is not Speex", async () => {
  const { exports } = new WebAssembly.Instance(new WebAssembly.Module(await readFile(new URL("./speex/speex.wasm", import.meta.url))));
  // A watch's silence.
  const silence = Buffer.from("GR6dZgAAOc5wABznOAAOc5wABznOk7YAAAc=", "base64");
  assert.equal(silence[0], silence.length - 1);
  const sound = await decodeFrames(new Uint8Array(Buffer.concat([silence, silence, silence])), exports);
  assert.equal(sound.length, 960);
  assert.ok(sound.every((sample) => Math.abs(sample) < 0.01));
  await assert.rejects(decodeFrames(new Uint8Array([4, 255, 255, 255, 255]), exports));
});

test("a speech model's pieces are text", () => {
  assert.equal(textOf(["▁Caf", "<0xC3>", "<0xA9>", "▁at", "▁7", "."]), "Café at 7.");
  assert.equal(textOf([]), "");
});

test("the silence around what is said is not listened to", () => {
  const sound = new Float32Array(16000 * 5);
  for (let i = 32000; i < 48000; i++) sound[i] = Math.sin(i / 10) / 4;
  const part = spoken(sound);
  assert.ok(part.length >= 16000 + 6000 && part.length <= 16000 + 7000, `${part.length}`);
  assert.equal(spoken(new Float32Array(16000)).length, 0);
});
