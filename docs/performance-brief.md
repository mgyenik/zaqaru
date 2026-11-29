# Performance: where the next speedups are

Status: discussion, written 2026-11-28. It collects what the existing
measurements say about where zaqaru's remaining speed is, what stands in
the way of each part, and what is still unknown. The background is
[performance.md](performance.md), [architecture.md](architecture.md),
the specialization experiments
([warmed-specialization.md](warmed-specialization.md),
[weval-ten-times.md](weval-ten-times.md),
[two-times-exploration.md](two-times-exploration.md),
`tools/evolution/README.md`) and the record of the removed bake-time
compiler ([archive/tier1-plan.md](archive/tier1-plan.md),
[archive/promotion-plan.md](archive/promotion-plan.md), code at the tag
`before-aot-removal`).

## Where zaqaru stands

From `performance.md`, one machine, under wasmtime:

| Measure | Value |
| --- | --- |
| Plain interpreter | 41–115 MIPS across shapes; about 100 on CPython |
| Bytecode tier, component kernels | 186–341 MIPS |
| Bytecode tier, compute chain (`alu`) | 3.5–4.2× the interpreter |
| Bytecode tier, real CPython | 1.27–1.6× |
| Boot of nginx + gunicorn + Django | 28 s, 3.29 G instructions |
| Warm request | 18–22 ms, about 11 ms of it interpretation |
| Syscall (pipe round trip) | 441 ns, 3× native |

Two results frame everything below.

- **The headroom is measured.** The weval specialization reached 8.19×
  (`calls`) and 10.51× (`mixed`) over the historical engine once warmed
  in Chrome. The removed bake-time translator with register promotion
  reached parity with clang's wasm backend on integer and memory kernels.
- **Nothing has delivered it to a real container.** The weval path takes
  3–4 s to produce and activate a successor, so short jobs are slower
  with it. The bake-time compiler was 1.85× *slower* than the interpreter
  on CPython and 4.4× slower serving when fed a profile, because it had
  to guess what would run and paid entry and exit costs on short blocks.

## Properties any change has to keep

These are what the project already holds, and each speedup below is only
a speedup if they still hold afterwards.

- **Correctness is differential.** The interpreter is the oracle. A tier
  is correct when registers, flags, `rip`, memory, fault address and
  access kind, and retirement match it at every point where control can
  leave the tier, self-modifying code and mid-block faults included. The
  existing differential tests are in `crates/cpu/tests/bytecode.rs`.
- **Determinism.** With a fixed seed the two engines retire the identical
  instruction count, and record/replay depends on it. A tier that decides
  what to compile and when stays deterministic only if those decisions
  are functions of guest-visible state such as retired instructions, and
  never of wall time or host behaviour.
- **Declining is always correct.** A tier may hand any instruction back
  to the interpreter. That can make the engine slower and cannot make it
  wrong.
- **The host boundary is two imports**, `ll_read` and `ll_write`
  (`crates/guest/src/abi.rs`). A design that needs a third changes the
  project's central claim, which is a decision for the project's owner
  and not a detail of an optimization.
- **Normal builds are unaffected by experiments.** The existing opt-in
  CPU features are the pattern.
- **Numbers follow section 3 of `performance.md`**: differences of two
  scales, interleaved, pinned, minimum of several, checksums compared.
  `zaqaru run` is the result; `zaqaru emulate` is an instrument.

## 1. A run-time compiled tier that is cheap to enter

This is the largest lever, and the gap is specific: the 8–10× exists
once code is compiled and warm, and producing that code costs seconds.
The question is whether compilation can be made cheap enough to pay back
within one ordinary process lifetime.

Four things decide it.

- **Transition cost.** It is not yet known where the 3–4 s go: partial
  evaluation, the engine compiling the module, or freezing and resuming
  the continuation. The answer determines whether the existing approach
  can be made cheap or a different one is needed. A useful tier would
  come out ahead on code that runs for a few hundred thousand
  instructions.
- **Selection.** The bake-time compiler lost by guessing what would run.
  A running container knows what is hot, and can count it in retired
  instructions, which keeps the choice deterministic.
- **Granularity.** CPython's blocks are short and its flags are live at
  the computed goto, which is why per-block compiled code lost. A unit
  of compilation that helps CPython has to keep guest state in wasm
  locals across more than one block and across the common internal
  transfers. The `regions` experiment
  (`crates/cpu/src/bytecode/region.rs`) is prior work in this direction,
  with its own measured regressions.
- **Leaving.** Budget checks, faults, dirty code, unknown targets and
  declined instructions all leave compiled code. The cost of leaving and
  re-entering decides whether short-lived code wins or loses, and it has
  not been measured on its own.

What is still open:

- Whether a simple direct translator from the existing bytecode to wasm
  is sufficient, or the partial evaluator is needed for quality. The two
  differ in cost per unit compiled and in steady-state speed, and
  neither figure exists yet for the direct translator.
- How new code becomes callable. A wasm module cannot create code in
  itself, so something outside has to instantiate it. That has a cost
  under wasmtime and a different one under V8, since they compile very
  differently, and it bears on the two-import boundary.
- The cheapest way into and out of generated code. Section 6d of
  `performance.md` priced direct and indirect tail calls against an
  in-function `br_table`: about 1.4 ns, 3.0 ns and 0.2 ns per transfer.
- The hotness at which compiling pays. It is empirical, and it will
  differ between a compute loop and CPython.

Success would look like this: results and retirement identical to the
interpreter on the existing suite and the Django demo under a fixed
seed; a speedup over the bytecode tier on `calls` and `mixed` measured
from process start, with all compilation and transition time included,
on a run of a few seconds; and no regression on the pure-Python compute
loop or the Django boot. Faster on kernels and neutral on CPython would
still be a result worth recording as exactly that.

`calls` and `mixed` are the natural first test, because `tools/evolution`
and its recorded results give a direct comparison.

## 2. The memory access check

`Space::permitted` (`crates/cpu/src/space.rs`) keeps one remembered page
per access kind, forgotten on `protect` and `unmap`. It gave loads and
stores 8–9% and CPython 1.7%; `performance.md` attributes the small
CPython gain to its eval loop touching many pages, which a single
remembered page cannot cover.

There is a caution in the record. An earlier permission cache measured
0% and was rejected (section 6), at a time when dispatch dominated the
cost of every instruction. The check is therefore likely to matter
little for the interpreter and more as section 1 removes dispatch cost,
so its value depends on which tier it is measured on.

Success would be a gain above the 5% noise floor on `memory_random` and
on the CPython compute loop, with `mprotect`, `munmap` and writes to
code pages exactly as observable as they are now.

## 3. Not paying twice for the same code

Work done to prepare guest code for execution is discarded in three
situations, and none of them has been quantified.

- **First execution.** The bytecode tier's one regression is the cold
  request (27 → 40 ms), from transpiling on first execution.
  Transpiling at bake time, keyed by the block's bytes, is item 1 of
  section 7 in `performance.md` and is unbuilt. Unlike compiled wasm, a
  stored bytecode block that never runs costs only its size.
- **Across processes.** A forked worker, or a second `exec` of the same
  binary, runs code the engine has already prepared once. How much
  preparation is repeated under the gunicorn worker model is unknown,
  as is whether sharing it is safe given per-process address spaces.
- **Across cache eviction.** How often prepared code and its hotness
  history are discarded and rebuilt in a long run is unknown.

If the repeated work turns out to be a few percent of a real workload,
this section is closed by that measurement. Success otherwise would be a
cold request no slower than the plain interpreter's and a measured
reduction in repeated preparation on the Django demo.

## 4. Vector instructions

`string` (glibc's SSE routines) is the outlier: 32 MIPS and 882× native,
where every other kernel is 41–115 MIPS. One SSE instruction costs a
full decode and dispatch and most are not lowered, and in the bytecode
tier an unlowered instruction inside a hot loop is a loss, not neutral.

WebAssembly's fixed-width SIMD was specified as a common subset of SSE
and NEON, so much of SSE2 has a direct counterpart. Which vector
instructions dominate in `string` and in a real workload's histogram has
not been tabulated.

The ceiling is low on the reference workload: libc is 4.3% of the Django
import. This matters for string-, copy- and crypto-heavy guests. Success
would be `string` inside the 41–115 MIPS band with bit-identical
results, flags and `MXCSR` behaviour included.

## 5. Boot

Boot is 28 s of interpretation, re-executed identically on every start.
No engine improvement discussed here reaches the two orders of magnitude
it would take to make that fast; a snapshot of a booted container does.

Snapshot and restore exist in `crates/host/src/lib.rs`, and the web
demos use them through `web/preboot.mjs`. No snapshot option was found
in `crates/cli`. What a command-line form would need is a point at which
the snapshot is taken, a place to keep it beside the module, and a way
to rebuild host-side state (mounts, listeners) on restore. Open
connections are the reason to snapshot before the first one.

Success would be `zaqaru run` of the Django demo answering its first
request in under a second from a snapshot, with a replay from a tape
recorded after the restore byte-identical.

## How the items relate

Section 1 is the one the others depend on: it decides how much the
memory check in section 2 is worth and which preparation costs in
section 3 exist at all. Section 5 is independent of the engine and is
the largest user-visible number. Section 4 has the lowest ceiling on the
workloads measured so far.
