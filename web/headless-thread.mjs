// One session of the headless server's, in a thread of its own, so that a
// long re-execution in one keeps nobody else waiting. Loads what
// `workerData` names, then serves the session's store by message:
// `{ id, op, path, value }` in, `{ id, result, value | error }` out.

import { readFile } from "node:fs/promises";
import { parentPort, workerData } from "node:worker_threads";
import { load } from "./session.js";
import * as store from "./store.js";

const { module, tape, snapshot, publish, every, budget } = workerData;
const file = async (path) => (path ? await readFile(path) : null);

try {
  await load({ module: await file(module), tape: await file(tape), snapshot: await file(snapshot), checkpointEvery: every ?? undefined, budget: budget ?? undefined, publish, demo: null });
  parentPort.postMessage({ ready: true });
} catch (why) {
  parentPort.postMessage({ ready: false, error: String(why?.message ?? why) });
}

parentPort.on("message", async ({ id, op, path, value }) => {
  try {
    parentPort.postMessage({ id, result: "ok", value: await (op === "read" ? store.read(path) : store.write(path, value)) });
  } catch (why) {
    parentPort.postMessage({ id, result: "error", error: String(why?.stack ?? why) });
  }
});
