/// A field of a value: `watch.light`, `processes[0].comm`; all of it for none.
export function fieldOf(value, field) {
  if (!field) return value;
  return field.split(/[.[\]]+/).filter(Boolean).reduce((held, name) => held?.[name], value);
}
