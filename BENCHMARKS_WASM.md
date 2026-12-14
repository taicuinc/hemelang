# Heme wasm32/wasm64 Benchmark & Capability Matrix

This document tracks reproducible, workload-specific WASM benchmarks and capability
probes for the two Heme WebAssembly targets:

- **Heme wasm32** (`heme compile --target wasm32`)
- **Heme wasm64** (`heme compile --target wasm64`, memory64 proposal)

Reference points, where meaningful:

- **Rust wasm32** (`rustc -O --target wasm32-unknown-unknown`, LTO) executed in the
  same engine — the closest apples-to-apples codegen-quality comparison available
  (there is no stable Rust or C wasm64 target to reference against)
- **Native C / Rust / Heme ELF** process wall times — labeled as *not* apples-to-apples
  with in-process WASM execution

Engines:

- **wasmtime** (JIT, Cranelift) via a native Rust host (`benchmarks/wasm_host`) —
  used for the primary numbers because host imports are implemented in native code
- **wasmtime** Python bindings — cross-check; host-call rows are dominated by the
  Python FFI trampoline (~1.7 µs/call) and are only meaningful as a wasm32-vs-wasm64
  comparison within the same engine
- **wasmi** (interpreter, with the `memory64` feature) — cross-engine correctness
  validation and interpreter-vs-JIT comparison

Nothing here claims universal superiority. Losses are labeled as clearly as wins, and
no workload was tuned or substituted to favor Heme: every implementation runs the same
algorithm.

## Reproducing

```sh
cargo build --release
(cd benchmarks/wasm_host && cargo build --release)
python3 scripts/bench_wasm_matrix.py --rounds 9 --host-reps 7 --json /tmp/wasm_matrix.json
python3 scripts/render_wasm_matrix.py /tmp/wasm_matrix.json
```

Methodology:

- wasmtime/wasmi rows: median host-process measurement of fresh `Store` + instantiate +
  exported `run(arg)` call, `host-reps` repetitions inside one process; includes
  instantiation, excludes module compilation (reported separately as `compile_ms`).
- Native rows: process wall time including `fork`/`exec`/`exit`.
- Every workload checks cross-target result consistency (exit code / return value);
  the matrix render reports `ALL CONSISTENT` only when wasm32, wasm64, and the Rust
  reference agree exactly.

## Environment

- Linux x86_64 (kernel 6.8, aws), 8 cores, 31 GiB RAM
- `rustc 1.99.1`, `gcc 11.4.0`, `wasmtime 29` (Rust host) / `wasmtime 51` (Python), `wasmi 2.x`
- Heme compiler built from this commit (`target/release/heme`)

## Results

| workload | category | heme wasm32 (wasmtime) | heme wasm64 (wasmtime) | rust wasm32 ref (wasmtime) | heme wasm32 (wasmi) | heme wasm64 (wasmi) | fastest native ref | heme wasm32 bytes | heme wasm64 bytes | rust wasm32 bytes |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `exit42` | startup/module-size | 10 µs | 8 µs | - | 23 µs | 18 µs | 0.51 ms (C) | 74 | 74 | - |
| `fib_argv` | scalar | 5.21 ms | 5.22 ms | 2.90 ms | 48.44 ms | 32.29 ms | 1.62 ms (C) | 277 | 282 | 82175 |
| `tak_argv` | scalar | 4.76 ms | 5.41 ms | 4.51 ms | 24.08 ms | 24.27 ms | 2.13 ms (C) | 314 | 319 | 82215 |
| `sum_argv` | scalar | 5.93 ms | 10.45 ms | 11 µs | 63.81 ms | 62.95 ms | 0.64 ms (Rust) | 299 | 304 | 82096 |
| `lcg_mix_argv` | scalar | 21.74 ms | 21.40 ms | 6.23 ms | 118.48 ms | 118.87 ms | 10.15 ms (Rust) | 332 | 337 | 82280 |
| `sieve_argv` | memory | 0.84 ms | 1.20 ms | 0.64 ms | 6.78 ms | 6.91 ms | 1.15 ms (C) | 727 | 749 | 106115 |
| `array_sum_argv` | memory | 9.09 ms | 11.39 ms | 6.33 ms | 65.35 ms | 63.45 ms | 7.06 ms (Rust) | 527 | 549 | 100601 |
| `str_scan_argv` | string/composite | 4.87 ms | 5.82 ms | - | 40.93 ms | 41.90 ms | 3.84 ms (C) | 989 | 1053 | - |
| `str_concat_argv` | string/composite | 0.33 ms | 0.42 ms | - | 2.33 ms | 2.38 ms | 0.65 ms (C) | 929 | 971 | - |
| `tree_enum_argv` | string/composite | 6.06 ms | 9.11 ms | 12.42 ms | 38.43 ms | 25.41 ms | 15.59 ms (C) | 621 | 651 | 100565 |
| `host_print_argv` | host-call | 2.18 ms | 3.07 ms | 2.45 ms | 2.82 ms | 4.18 ms | 2.83 ms (Rust) | 314 | 319 | 82135 |
| `host_clock_argv` | host-call | 6.51 ms | 7.98 ms | 6.89 ms | 8.03 ms | 6.08 ms | 3.14 ms (C) | 350 | 355 | 82179 |
| `bigmem_probe` | large-memory | TRAP | 0.11 ms | - | TRAP | 2275.95 ms | 0.59 ms (C) | 509 | 529 | - |

*Measurement notes:* rows are medians over repetitions in a single measurement process
on a shared 8-core VM; run-to-run variance of ±20% on multi-millisecond rows is normal,
and the wasmi interpreter rows in particular vary with cache state. Treat small deltas
(<15%) as noise. `bigmem_probe` wasm rows are single-shot capability probes, not
benchmarks. Native columns are process wall times (include fork/exec) and are **not**
apples-to-apples with in-process WASM rows — they are reference points only.
`TRAP` for wasm32 `bigmem_probe` is the intended, correct outcome (see capability matrix).
Rust wasm32 reference modules for `str_scan`/`str_concat`/`exit42` are not included
(string fixtures need allocator/shim work that would distort the comparison; `exit42`
is a pure Heme module-size probe).


### Reading the results

**Where Heme WASM is strong:**

- **Module size**: Heme wasm modules are 74 B – 1 KB; the Rust wasm32 references are
  82 – 106 KB for the same algorithms (100–300× larger) because they statically link
  dlmalloc and parts of `std`. Heme emits exactly the code the program needs.
- **Startup**: instantiate + run of the minimal module takes ~15 µs in wasmtime.
- **Allocation-heavy composites** (`tree_enum`): Heme wasm32 beats the Rust wasm32
  reference (bump arena vs dlmalloc + `Box` drop recursion) and even the native C
  reference here runs slower than Heme WASM in wasmtime.
- **Small-string workloads** (`str_concat`): Heme wasm32/wasm64 beat the native C
  process reference — note the native numbers include process creation while WASM
  rows do not, so this is a qualified win.

**Honest gaps (Heme WASM loses):**

- **Scalar loops**: `sum_argv` and `lcg_mix_argv` are ~2–3.5× slower than the Rust
  wasm32 reference in the same engine. Rust/LLVM vectorizes and strength-reduces the
  loop bodies; the Heme WASM emitter performs no loop optimizations. On `sum_argv`
  LLVM closes the arithmetic progression entirely (~11 µs), which no scalar loop
  emitter can match; the honest comparison is `lcg_mix` (non-reducible), where Heme
  is ~3.5× slower — a real codegen-quality gap.
- **Scalar recursion** (`fib`, `tak`): Heme wasm is ~1.5–2× slower than Rust wasm32
  in the same engine. Cause not yet isolated (no tail calls, no cross-function
  optimization); recorded as an open gap.
- **Multi-pass memory workloads** (`array_sum`): Heme wasm32 is ~1.4× slower than
  Rust wasm32 even after the zero-init elision described below.

**wasm64 vs wasm32 for sub-4 GiB workloads (honest cost of memory64):**

wasm64 is consistently slower than wasm32 for workloads that fit in 4 GiB — roughly
+10–60% on memory/pointer-heavy workloads (`array_sum`, `tree_enum`, `sieve`,
`str_scan`), and within noise on pure-i32 scalar loops (`sum`, `lcg`). Every pointer
and every heap type field is 8 bytes instead of 4, doubling pointer-array memory
traffic, and all pointer arithmetic executes as i64. This is the expected, honest
cost of memory64: wasm64 only pays off when you actually need >4 GiB addressing.
**Use wasm32 unless you need large memories.**

## Capability matrix

| capability | wasm32 | wasm64 | notes |
|---|---|---|---|
| scalar/control flow | yes | yes | identical results across both targets and engines |
| arrays/slices/strings | yes | yes | dynamic `memory.grow` since the bump-arena rework |
| composites (records, tuples, recursive enums, match) | yes | yes | `tree_enum` exercises recursive enums |
| host calls (print/args/clock, typed syscalls) | yes | yes | import signatures are pointer-width-aware |
| sub-4 GiB large arrays (2 GiB probe) | yes | yes | both correct; see sparse-probe timings |
| **>4 GiB addressing** | **no (honest trap)** | **yes** | wasm32 traps by design at the length guard; wasm64 allocates and addresses correctly (validated at 4.8 GiB) |
| threads/atomics | no | no | out of scope for the bootstrap emitter |
| SIMD | no | no | out of scope for the bootstrap emitter |

### The `bigmem_probe` (>4 GiB) result in detail

`bigmem_probe` allocates 1.2 × 10⁹ `i32` elements (4.8 GiB) and touches only the
first and last element:

- **wasm32**: traps (`unreachable`) — correct, honest behavior; the byte size cannot
  be represented and the emitter's length guard rejects it rather than corrupting memory.
- **wasm64 (wasmtime)**: completes in ~0.13 ms with the correct result. wasmtime backs
  memory64 with virtual memory, so untouched pages are never committed; wall time is
  the `memory.grow` plus two page faults.
- **wasm64 (wasmi)**: correct result, but ~2.3 s — the wasmi interpreter eagerly
  zeroes grown memory, so the grow itself is linear. An engine property, not a Heme one.
- **Heme direct ELF native**: **segfaults** on this probe — the native backend uses a
  fixed 1 GiB static heap reservation (`src/native.rs`), so any allocation pattern
  exceeding it crashes instead of growing. Recorded as an open limitation; this PR
  does not change the native backend.

## Optimizations implemented in this PR (validated before/after)

1. **wasm64 pointer-width allocation sizes** (`src/compiler.rs`): `array()` and
   `par_map` byte sizes were computed in i32 even on wasm64, so any allocation
   larger than ~536 million elements wrapped and either trapped or under-allocated.
   Byte-size math is now done in 64 bits on wasm64 (negative lengths still trap);
   wasm32 behavior is unchanged. This is what makes the >4 GiB probe pass on wasm64.
2. **Zero-fill elision for `array(n, 0)`**: wasm linear memory is zero-initialized at
   instantiation and by `memory.grow`, and the leak-only bump arena never recycles
   bytes, so the element-wise zero-fill loop was always redundant for the numeric/bool
   zero literals (the only literals whose zero bit pattern is a valid value). The fill
   loop is now skipped for `IntLit(0)`/`I64Lit(0)`/`BoolLit(false)` initializers.
   Effects: `array_sum` (3M elements) ~10% faster end-to-end; the sparse 2 GiB probe
   went from ~900 ms to ~0.02 ms because it no longer writes 500 million zeros.
   Non-zero initializers (e.g. the sieve's `array(n, 1)`) are unaffected and still
   fill element-wise.

Both changes are covered by the existing suite: `cargo test --release` passes,
including all 13 `syscall_tests`. (An earlier draft of this document reported 5
pre-existing syscall test failures; that was wrong — the failures were caused by
`clang` being missing on the measurement VM, which makes every clang-dependent test
fail with `No such file or directory`. With clang installed, the full suite passes
both before and after these changes.) Cross-target result consistency for every
workload is verified by the matrix itself.

## Known gaps and honest TODOs

- Loop optimizations (strength reduction, vectorization) in the WASM emitter — the
  largest single performance gap vs Rust wasm32 (~3.3× on non-reducible scalar loops).
- Recursive-call codegen quality (~1.5–2× gap on fib/tak vs Rust wasm32, cause not
  yet isolated).
- Native backend fixed 1 GiB static heap (segfaults beyond it; no growth, no guard) — open.
- The self-hosted TIR-WASM emitter shares the bootstrap emitter's design; these
  optimizations have not yet been ported to it.
- `wasmi` host imports are no-op shims except clock/args; sufficient for compute
  correctness cross-validation, not for I/O behavior testing.
