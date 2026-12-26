// Values said briefly, for a reader whose attention is limited: an agent's
// context, a terminal. What is left out is always said to be.

/// JSON of `value` in about `max` characters (0: all of it): long arrays,
/// strings and objects are cut, evenly and saying so, until it fits.
export function shorten(value, max = 0) {
  const full = JSON.stringify(value, null, 1) ?? "null";
  if (!max || full.length <= max) return full;
  let text = full;
  for (const [items, characters] of [[200, 4000], [60, 1500], [25, 600], [10, 250], [5, 120], [3, 80], [2, 40], [1, 24]]) {
    text = JSON.stringify(cut(value, items, characters), null, 1);
    if (text.length <= max) break;
  }
  if (text.length > max) text = text.slice(0, max);
  return `${text}\n… cut from ${full.length} characters: --field takes a part, --max 0 all of it`;
}

function cut(value, items, characters) {
  if (typeof value === "string") return value.length <= characters ? value : `${value.slice(0, characters)}… ${value.length - characters} more characters`;
  if (Array.isArray(value)) {
    const kept = value.slice(0, items).map((held) => cut(held, items, characters));
    return value.length <= items ? kept : [...kept, `… ${value.length - items} more`];
  }
  if (!value || typeof value !== "object") return value;
  // An object's names say what there is to ask for, so more of them are kept.
  const entries = Object.entries(value);
  const most = items * 4;
  const kept = Object.fromEntries(entries.slice(0, most).map(([name, held]) => [name, cut(held, items, characters)]));
  return entries.length <= most ? kept : { ...kept, "…": `${entries.length - most} more` };
}

/// What differs between two values, a line to each: `name.path: before → after`.
export function changed(before, after, at = "") {
  if (Object.is(before, after)) return [];
  const both = (test) => test(before) && test(after);
  if (both((held) => held !== null && typeof held === "object" && !Array.isArray(held)) || both(Array.isArray)) {
    const names = new Set([...Object.keys(before), ...Object.keys(after)]);
    return [...names].flatMap((name) => changed(before[name], after[name], Array.isArray(before) ? `${at}[${name}]` : at ? `${at}.${name}` : name));
  }
  const say = (held) => (held === undefined ? "(none)" : (JSON.stringify(cut(held, 3, 200)) ?? "null"));
  // Text that has grown, as a log does, by what it grew by.
  if (both((held) => typeof held === "string") && before && after.startsWith(before)) return [`${at || "value"}: + ${say(after.slice(before.length))}`];
  return [`${at || "value"}: ${say(before)} → ${say(after)}`];
}

const UNITS = { s: 1e12, ms: 1e9, us: 1e6, ns: 1e3, ps: 1 };

/// An instant or a length of time as typed: `12.4s`, of a board's time, or
/// `12000000`, of instructions. Answers `{ unit: "ps" | "instructions", count }`.
export function duration(typed) {
  const [, number, unit] = /^(\d+(?:\.\d+)?)(s|ms|us|ns|ps)?$/.exec(String(typed).replaceAll(/[_,]/g, "")) ?? [];
  if (number === undefined || (!unit && number.includes("."))) throw `${typed} is not an instant: 12.4s, 300ms, or a count of instructions`;
  return unit ? { unit: "ps", count: Math.round(Number(number) * UNITS[unit]) } : { unit: "instructions", count: Number(number) };
}
