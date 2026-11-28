// Boots a container under Node and writes it to a file once it is quiet, so
// that the debugger can start from a booted server rather than boot one.
//
//   node web/preboot.mjs <module.wasm> <out.snapshot> [--publish 80,8080]
//                        [--quiet-ms 3000] [--quiet-instructions 2000000]
//                        [--brotli [quality]]
//
// The container runs live against this process's clock and entropy, with
// the ports named published on an edge nobody sends anything to. It is
// quiet when, for `quiet-ms` of wall time, it retires fewer than
// `quiet-instructions` — a server whose processes are all parked on
// timeouts, waking only to see nothing has happened. What is written is
// what `snapshot.js` describes; the boot's own syscall log is not kept,
// since nothing can seek into the time before the file.

import { readFileSync, writeFileSync } from "node:fs";
import { brotliCompressSync, constants } from "node:zlib";
import { wrap } from "./brotli.js";
import { Container, Edge, KIND, standardMounts, text } from "./zaqaru.js";
import { changedSince, encode, gzip, omit, prepare } from "./snapshot.js";
import { VirtualRuntime } from "./virtual-runtime.mjs";
import { checkJupyter, jupyterDemo } from "./check-jupyter.mjs";

const args = process.argv.slice(2);
const positional = args.filter((a) => !a.startsWith("--"));
const option = (name, fallback) => {
  const at = args.indexOf(`--${name}`);
  return at >= 0 ? args[at + 1] : fallback;
};
const [modulePath, outPath] = positional;
if (!outPath) {
  console.error("usage: node web/preboot.mjs <module.wasm> <out.snapshot> [--publish 80] [--quiet-ms 3000] [--quiet-instructions 2000000]");
  process.exit(2);
}
const publish = (option("publish", "") || "").split(",").map((s) => Number(s.trim())).filter(Boolean);
const quietMs = Number(option("quiet-ms", 3000));
const quietInstructions = Number(option("quiet-instructions", 2000000));
const brotli = args.includes("--brotli") ? Number(option("brotli", "9")) || 9 : null;

const started = performance.now();
console.error('demo-progress: Loading Wasm and booting the container');
const module = await WebAssembly.compile(readFileSync(modulePath));
const fresh = await Container.instantiate(module, standardMounts());
const freshMemory = new Uint8Array(fresh.memory.buffer).slice();

const edge = new Edge(publish);
const mounts = standardMounts({ seed: null, config: { trace: 1 }, edge, echo: (path, data) => process.stderr.write(text(data)) });
const container = await Container.instantiate(module, mounts);
container.step(0);

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
let retired = 0;
let finished = null;
let windowStart = performance.now();
let windowRetired = 0;
let lastReport = 0;
let warmed = !args.includes('--warm-jupyter');
let warming = false, warmError;
for (;;) {
  const turn = container.step(retired + 5000000);
  retired = container.value("statistics").retired;
  if (turn.kind === KIND.FINISHED) {
    finished = turn.status;
    break;
  }
  if (turn.kind === KIND.IDLE) await sleep(5);
  if (!warmed && !warming && edge.reachable(8888)) {
    console.error('demo-progress: Warming the notebook frontend and Python kernel');
    warming = true;
    // The loop below remains the only execution pump. The runtime wrapper
    // supplies its normal virtual HTTP/WebSocket transport to the warm-up.
    const runtime = new VirtualRuntime();
    Object.assign(runtime, {container, edge, demo: jupyterDemo, stopped: false});
    checkJupyter(runtime, {warm: true}).then(() => {
      warmed = true; windowStart = performance.now(); windowRetired = retired;
    }, error => { warmError = error; });
  }
  if (warming && !warmed) await sleep(0);
  if (warmError) throw warmError;
  const now = performance.now();
  if (now - lastReport > 5000) {
    lastReport = now;
    console.error(`preboot: ${retired.toLocaleString()} instructions, ${((now - started) / 1000).toFixed(0)} s, listening on ${[...edge.listening].join(", ") || "nothing"}`);
  }
  if (now - windowStart >= quietMs) {
    if (warmed && retired - windowRetired < quietInstructions && publish.every((port) => edge.reachable(port))) break;
    windowStart = now;
    windowRetired = retired;
  }
}
if (finished !== null) {
  console.error(`preboot: the container exited ${finished} before it was quiet; nothing written`);
  process.exit(1);
}

// What the kernel keeps that the file need not — see `prepare`: the block
// caches are thrown away (decoded again on demand, and zeroed as they go),
// the pooled page buffers are zeroed, the decompressed files' buffers are
// left out and refilled by whoever continues from the file, and guest pages
// no process maps are left out since they are filled before reuse.
console.error('demo-progress: Preparing the booted memory snapshot');
const { flushed, pooled, cache, cacheRanges, gaps } = prepare(container);
const memory = new Uint8Array(container.memory.buffer);
const pages = changedSince(freshMemory, memory);
const all = pages.size;
const cached = omit(pages, cacheRanges, freshMemory.length);
const unmapped = omit(pages, gaps, freshMemory.length);
const file = encode({
  at: retired,
  stackPointer: container.stackPointer,
  length: memory.length,
  pages,
  refill: true,
  mounts: mounts.save({ drop: ["iso/log"] }),
});
// gzip, or brotli wrapped with the inflated length (see brotli.js): about
// a fifth smaller, at the cost of the page inflating it itself.
const compressing = performance.now();
console.error(`demo-progress: Compressing ${(file.length / 1048576).toFixed(1)} MB with ${brotli ? `Brotli quality ${brotli}` : 'gzip'}${brotli === 10 ? ' — rough estimate: about 2 minutes, varies by machine' : ''}`);
const compressed = brotli
  ? wrap(brotliCompressSync(file, { params: { [constants.BROTLI_PARAM_QUALITY]: brotli, [constants.BROTLI_PARAM_LGWIN]: 24, [constants.BROTLI_PARAM_SIZE_HINT]: file.length } }), file.length)
  : await gzip(file);
const compressedIn = performance.now() - compressing;
console.error('demo-progress: Writing the compressed snapshot');
writeFileSync(outPath, compressed);
console.error(
  `preboot: quiet at ${retired.toLocaleString()} instructions after ${((performance.now() - started) / 1000).toFixed(0)} s; ` +
    `${(flushed.bytes / 1048576).toFixed(0)} MB of ${flushed.flushed} decoded blocks flushed, ${pooled} pooled buffers zeroed; ${all} pages changed of ${(memory.length / 1048576).toFixed(0)} MB, less ${cached} of ${cache.files} decompressed files (${(cache.bytes / 1048576).toFixed(0)} MB) and ${unmapped} unmapped: ${pages.size} kept; ` +
    `${(file.length / 1048576).toFixed(1)} MB, ${(compressed.length / 1048576).toFixed(1)} MB as ${brotli ? `brotli-${brotli}` : "gzip"} in ${(compressedIn / 1000).toFixed(0)} s → ${outPath}`,
);
