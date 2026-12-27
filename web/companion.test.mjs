import assert from "node:assert/strict";
import { test } from "node:test";
import { settingsPage } from "./companion.js";
import "./companion-frame.js";

const { encode, decode } = globalThis.dictionaries;
const KEYS = { TEXT: 10000, NUMBER: 10001 };

test("a dictionary is laid out as Pebble lays one out", () => {
  assert.deepEqual([...encode({ TEXT: "é", 5: -2, NUMBER: true, 6: [1, 256 + 2, "a"] }, KEYS)], [
    4,
    5, 0, 0, 0, 3, 4, 0, 0xfe, 0xff, 0xff, 0xff,
    6, 0, 0, 0, 0, 3, 0, 1, 2, 97,
    0x10, 0x27, 0, 0, 1, 3, 0, 0xc3, 0xa9, 0,
    0x11, 0x27, 0, 0, 3, 4, 0, 1, 0, 0, 0,
  ]);
  assert.throws(() => encode({ OTHER: 1 }, KEYS), /not one of the app's message keys/);
  assert.throws(() => encode({ TEXT: {} }, KEYS), /neither/);
});

test("one from the watch has its values by name and by number", () => {
  const bytes = Uint8Array.of(4, 0x10, 0x27, 0, 0, 1, 3, 0, 0xc3, 0xa9, 0, 7, 0, 0, 0, 2, 2, 0, 0xff, 0xff, 8, 0, 0, 0, 3, 1, 0, 0xff, 9, 0, 0, 0, 0, 2, 0, 1, 2);
  const payload = decode(bytes, KEYS);
  assert.deepEqual(payload, { TEXT: "é", 7: 65535, 8: -1, 9: [1, 2] });
  assert.equal(payload[10000], "é");
});

test("a settings page gives its answer to a page here", () => {
  const { html } = settingsPage(`data:text/html;charset=utf-8,${encodeURIComponent("<a href='pebblejs://close#x'>é, </a>")}`);
  assert.match(html, /^<a href='[^']*\/companion-close\.html#x'>é, <\/a>$/);
  const { url } = settingsPage("https://example.com/settings?a=1#b");
  assert.match(new URL(url).searchParams.get("return_to"), /companion-close\.html\?$/);
  assert.throws(() => settingsPage("javascript:alert(1)"));
});
