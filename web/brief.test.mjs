import assert from "node:assert/strict";
import { test } from "node:test";
import { changed, duration, shorten } from "./brief.js";
import { fieldOf } from "./field.js";
import { pack, unpack } from "./remote.js";

test("an instant is board time with a unit, or a count of instructions", () => {
  assert.deepEqual(duration("12.4s"), { unit: "ps", count: 12.4e12 });
  assert.deepEqual(duration("300ms"), { unit: "ps", count: 3e11 });
  assert.deepEqual(duration("12_000_000"), { unit: "instructions", count: 12000000 });
  for (const wrong of ["12.4", "soon", "", "5m", "-3s"]) assert.throws(() => duration(wrong));
});

test("a value is cut to fit, and says so", () => {
  const long = { rows: Array.from({ length: 5000 }, (_, i) => ({ i, name: "n".repeat(50) })), text: "x".repeat(100000), last: 1 };
  const said = shorten(long, 2000);
  assert.ok(said.length < 2200, String(said.length));
  assert.match(said, /more/);
  assert.match(said, /"last": 1/);
  assert.equal(shorten(long, 0), JSON.stringify(long, null, 1));
  assert.equal(shorten({ a: 1 }, 2000), '{\n "a": 1\n}');
});

test("changes are told by the path to each", () => {
  assert.deepEqual(changed({ a: { b: [1, 2] }, c: 3 }, { a: { b: [1, 5] }, d: 4 }), ["a.b[1]: 2 → 5", "c: 3 → (none)", "d: (none) → 4"]);
  assert.deepEqual(changed("one\n", "one\ntwo\n"), ['value: + "two\\n"']);
  assert.deepEqual(changed({ a: 1 }, { a: 1 }), []);
});

test("a field is taken by its path", () => {
  assert.equal(fieldOf({ a: [{ b: 7 }] }, "a[0].b"), 7);
  assert.equal(fieldOf({ a: 1 }, "a.b.c"), undefined);
});

test("bytes survive the trip as JSON", () => {
  const sent = { data: new Uint8Array([0, 255, 10]), part: new Uint8Array([1, 2, 3, 4]).subarray(1, 3), text: "é" };
  const { data, part, text } = unpack(pack(sent));
  assert.deepEqual([...data], [0, 255, 10]);
  assert.deepEqual([...part], [2, 3]);
  assert.equal(text, "é");
});
