# Heme wasm32/wasm64 Benchmark & Capability Matrix

This document tracks reproducible, workload-specific WASM benchmarks and capability
probes for the two Heme WebAssembly targets:

- **Heme wasm32** (`heme compile --target wasm32`)
- **Heme wasm64** (`heme compile --target wasm64`, memory64 proposal)

> **Scope note (important):** every benchmark and capability-matrix row in this
> document measures the **bootstrap** compiler's WASM emitter (`src/compiler.rs`),
> which is what `heme compile --target wasm64` produces. The self-hosted TIR-WASM backend
> (`selfhost/wasm_tir_backend.heme`) now uses pointer-width allocation sizes and
> array byte-size arithmetic in wasm64 mode; executable sparse regressions cover
> arrays whose storage crosses 4 GiB, follow-on allocations above that boundary,
> and high-memory string/record access. Those correctness results are not
> benchmark rows: the matrix still measures bootstrap output, not TIR-WASM
> performance.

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
rustup target add wasm32-unknown-unknown   # Rust wasm32 reference modules
pip install 'wasmtime>=51'                 # Python engine cross-check
(cd benchmarks/wasm_host && cargo build --release)   # deps pinned via Cargo.lock (wasmtime 29, wasmi 2)
python3 scripts/bench_wasm_matrix.py --rounds 9 --host-reps 7 --json /tmp/wasm_matrix.json
python3 scripts/render_wasm_matrix.py /tmp/wasm_matrix.json
```

Methodology:

- wasmtime/wasmi host rows: **mean** wall time (`mean_ms` in the JSON; `min_ms` is
  also recorded) of fresh `Store` + instantiate + exported `run(arg)` call over
  `host-reps` repetitions inside one process; includes instantiation, excludes
  module compilation (reported separately as `compile_ms`). The matrix table shows
  the mean. wasmtime-Python rows are medians over `--rounds` repetitions.
- Native rows: median process wall time including `fork`/`exec`/`exit`; native
  reference exit codes are validated for consistency with the WASM results
  (`consistency` in the JSON output, rendered as the consistency line).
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
| `exit42` | startup/module-size | 11 µs | 10 µs | - | 26 µs | 24 µs | 0.44 ms (C) | 74 | 74 | - |
| `fib_argv` | scalar | 4.88 ms | 4.79 ms | 2.59 ms | 24.19 ms | 23.58 ms | 1.67 ms (C) | 277 | 282 | 82175 |
| `tak_argv` | scalar | 4.71 ms | 5.26 ms | 4.41 ms | 23.01 ms | 23.21 ms | 2.26 ms (C) | 314 | 319 | 82215 |
| `sum_argv` | scalar | 12 µs | 10 µs | 11 µs | 52 µs | 43 µs | 0.66 ms (Rust) | 355 | 360 | 82096 |
| `lcg_mix_argv` | scalar | 21.32 ms | 21.45 ms | 9.10 ms | 107.58 ms | 114.94 ms | 9.79 ms (Rust) | 332 | 337 | 82280 |
| `sieve_argv` | memory | 0.79 ms | 1.09 ms | 0.65 ms | 6.61 ms | 6.45 ms | 1.22 ms (C) | 727 | 749 | 106115 |
| `array_sum_argv` | memory | 9.49 ms | 11.42 ms | 6.47 ms | 62.02 ms | 58.42 ms | 6.10 ms (Rust) | 527 | 549 | 100601 |
| `str_scan_argv` | string/composite | 4.84 ms | 5.75 ms | - | 38.49 ms | 36.90 ms | 3.88 ms (C) | 989 | 1053 | - |
| `str_concat_argv` | string/composite | 0.34 ms | 0.44 ms | - | 2.44 ms | 2.35 ms | 0.68 ms (C) | 929 | 971 | - |
| `tree_enum_argv` | string/composite | 6.11 ms | 10.60 ms | 12.32 ms | 22.71 ms | 25.34 ms | 14.59 ms (C) | 621 | 651 | 100565 |
| `host_print_argv` | host-call | 74.36 ms | 73.08 ms | 73.00 ms | 72.98 ms | 73.04 ms | 58.80 ms (C) | 314 | 319 | 82167 |
| `host_clock_argv` | host-call | 4.58 ms | 4.80 ms | 4.55 ms | 6.59 ms | 6.31 ms | 3.19 ms (C) | 350 | 355 | 82179 |
| `bigmem_probe` | large-memory | TRAP | 0.13 ms | - | skipped | skipped | 0.67 ms (C) | 509 | 529 | - |
| `bigmem_control` | large-memory | 43 µs | 40 µs | - | skipped | skipped | 0.60 ms (C) | 509 | 529 | - |

*Measurement revision (current numbers):* this table was re-measured on the final
rebased branch that includes PR #57 (closed-form arithmetic progression loops) —
`sum_argv` rows dropped from ~5.9 ms to ~12 µs as a result — and with the corrected
write-access `/dev/null` host-print measurement described below. The `bigmem_control`
row (2 GiB, fits in wasm32) is now an explicit matrix row rather than a prose
measurement, encoded as the same fixture with arg 500M.

*Measurement notes:* wasmtime/wasmi host rows are **means** over `--host-reps`
repetitions (Python-engine rows are medians) measured in a single measurement process
on a shared 8-core VM; run-to-run variance of ±20% on multi-millisecond rows is normal,
and the wasmi interpreter rows in particular vary with cache state. Treat small deltas
(<15%) as noise. `bigmem_probe` wasm rows are single-shot capability probes, not
benchmarks; its wasmi cells show `skipped` by default because wasmi eagerly
zero-commits grown memory (multi-GiB RSS — opt in with `--wasmi-bigmem`). Native columns are process wall times (include fork/exec) and are **not**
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

- **Scalar loops**: `lcg_mix` (non-reducible) is ~2.4× slower than the Rust wasm32
  reference in the same engine — a real codegen-quality gap: Rust/LLVM vectorizes
  and strength-reduces loop bodies while the Heme emitter does not. `sum_argv`
  previously lost badly here, but since PR #57 the Heme compiler also closes the
  arithmetic progression at compile time, so `sum_argv` is now at parity (~12 µs
  vs the Rust reference's ~11 µs, both constant-folded).
- **Scalar recursion** (`fib`, `tak`): Heme wasm is ~1.5–2× slower than Rust wasm32
  in the same engine. Cause not yet isolated (no tail calls, no cross-function
  optimization); recorded as an open gap.
- **Multi-pass memory workloads** (`array_sum`): Heme wasm32 is ~1.4× slower than
  Rust wasm32 even after the zero-init elision described below.

**Host-call rows (read carefully):** `host_print` performs 100k real write
syscalls in every implementation — the Heme WASM rows (~74 ms) are dominated by
syscall cost, not the wasm→host transition, and sit at parity with the Rust wasm32
reference (~73 ms) and the native C reference (~59 ms). Per call, the wasm→host
round trip plus write is ~0.73 µs vs ~0.58 µs for a native write loop — the wasm
host-call overhead itself is small. The host shims and native fixtures open
`/dev/null` with **write access** (`OpenOptions::new().write(true)`); an earlier
measurement revision of this document used a read-only `File::open`, so every
write failed with EBADF and the rows measured error paths rather than successful
output. The corrected numbers are close (both paths are syscall-dominated on
/dev/null) but these rows now genuinely measure successful byte writes. `host_clock` rows (~4.8 ms/100k, monotonic
`Instant`-based shim) are at parity with the Rust wasm32 reference and within
~1.5× of native `clock_gettime` — the honest cost of crossing the wasm boundary
per call. The Python-engine host rows remain dominated by the Python FFI
trampoline and are not meaningful as host-call cost measurements.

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
| host calls: print/args/clock | yes | yes | import signatures are pointer-width-aware; `wasm_host`'s print shim performs real output work (memory read + write to /dev/null) |
| host calls: typed sys_* syscalls | compile yes, behavior **not validated** | compile yes, behavior **not validated** | benchmark shims return zero/empty stubs — sufficient for compute correctness, but they do not exercise typed-syscall behavior; do not read these rows as syscall validation |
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
  zero-commits grown memory, so the grow itself is linear in size **and consumes
  real resident memory (multiple GiB for this probe)**. An engine property, not a
  Heme one. Because of the OOM risk on small machines, the harness skips wasmi for
  `bigmem_probe` by default; opt in explicitly with `--wasmi-bigmem`.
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
   Effects: `array_sum` (3M elements) ~10% faster end-to-end; a sub-4 GiB control measurement (500M elements, 2 GiB — now encoded as the `bigmem_control` matrix row) went from ~900 ms to ~0.04 ms because it no longer writes 500 million zeros.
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
- `wasmi` host imports perform the same real output work as the wasmtime shims
  (print reads memory and writes bytes); clock/arg shims are simple stubs.
  Sufficient for compute correctness cross-validation; the typed sys_* imports
  remain zero/empty stubs in both engines and are not behavioral validation.
