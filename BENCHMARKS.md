# Heme Benchmark Suite

This document tracks reproducible, workload-specific benchmarks comparing:

- **Heme direct ELF** (`heme native`: direct x86-64 static Linux ELF emitter, no libc)
- **Heme LLVM** (`heme llvm`: textual LLVM IR plus static no-libc runtime compiled through `clang -O3`)
- **Heme WASM** (`heme compile`: direct WebAssembly emitter executed in-process through Python `wasmtime`)
- **C** (`gcc -O3`)
- **C++** (`g++ -O3`)
- **Rust** (`rustc -O`)

These results do not claim universal superiority over C, C++, or Rust. They compare specific workloads on one machine, and wins and losses are labeled against the fastest of the three baseline languages for each workload.

## Reproducing

```sh
cargo build --release
python3 scripts/bench_suite.py --rounds 9 --compile-rounds 3
```

Fixture correctness and backend parity are verified by:

```sh
cargo test --test benchmark_fixtures
```

Benchmark sources live under `benchmarks/<workload>/bench.{heme,c,cpp,rs}`.

### Methodology

- **Interleaved rounds:** 9 rounds per workload after warmup runs.
- **Process wall time:** Native measurements include operating-system process creation and exit.
- **WASM timing (`*`):** Runs in-process inside the Python `wasmtime` host with a fresh store and instance per round. WASM ratios are marked with `*` because they omit operating-system process creation.
- **Peak RSS:** Measured separately through GNU `/usr/bin/time -f %M`.
- **Compile time:** Median of 3 compilations using `target/release/heme`.
- **Correctness:** Every target must return the same documented exit code or `i32` result on every run.
- **Verdict threshold:** Compared with the fastest of `gcc -O3`, `g++ -O3`, and `rustc -O`: `WIN` is below `0.95×`, `TIE` is `0.95×` through `1.05×`, and `LOSS` is above `1.05×`.

## Environment

- **os**: `Linux-6.8.0-1060-aws-x86_64-with-glibc2.35`
- **arch**: `x86_64`
- **cpu_model**: `Intel(R) Xeon(R) Platinum 8259CL CPU @ 2.50GHz`
- **cpu_cores**: `8`
- **git_rev**: `d4e1850`
- **heme_bin**: `target/release/heme`
- **heme_profile**: `release`
- **gcc**: `gcc (Ubuntu 11.4.0-1ubuntu1~22.04.4) 11.4.0`
- **g++**: `g++ (Ubuntu 11.4.0-1ubuntu1~22.04.4) 11.4.0`
- **clang**: `Ubuntu clang version 14.0.0-1ubuntu1.1`
- **rustc**: `rustc 1.99.1 (58cf8f9c3 2026-10-13)`
- **wasmtime_py**: `51.0.0`
- **rounds**: `9`
- **compile_rounds**: `3`

## Summary scorecard

| workload | category | fastest C/C++/Rust | Heme direct ELF | Heme LLVM | Heme WASM (in-process)* |
|---|---|---:|---:|---:|---:|
| `exit42` | startup | 0.662 ms (C) | **0.48× WIN** (0.316 ms) | **0.45× WIN** (0.297 ms) | 0.222 ms* |
| `fib_static` | recursion | 2.970 ms (C) | **0.11× WIN** (0.322 ms) | **0.11× WIN** (0.341 ms) | 7.618 ms* |
| `fib_argv` | recursion | 2.926 ms (C) | **0.12× WIN** (0.356 ms) | **0.12× WIN** (0.354 ms) | 7.472 ms* |
| `tak_argv` | recursion | 3.714 ms (C) | **1.28× LOSS** (4.745 ms) | **0.75× WIN** (2.797 ms) | 8.034 ms* |
| `sum_argv` | loops | 0.969 ms (Rust) | **0.30× WIN** (0.295 ms) | **0.34× WIN** (0.328 ms) | 0.480 ms* |
| `lcg_mix_argv` | loops | 13.307 ms (Rust) | **0.97× TIE** (12.882 ms) | **0.95× WIN** (12.582 ms) | 13.223 ms* |
| `sieve_argv` | arrays | 1.525 ms (C) | **0.99× TIE** (1.506 ms) | **0.73× WIN** (1.117 ms) | 2.103 ms* |
| `array_sum_argv` | arrays | 11.549 ms (C) | **1.11× LOSS** (12.843 ms) | **0.61× WIN** (7.102 ms) | 17.882 ms* |
| `str_scan_argv` | strings | 4.807 ms (C) | **1.05× TIE** (5.041 ms) | **0.90× WIN** (4.330 ms) | 7.634 ms* |
| `str_concat_argv` | strings | 0.948 ms (C) | **0.74× WIN** (0.698 ms) | **0.67× WIN** (0.639 ms) | 0.898 ms* |

**Tallies across 10 workloads, using native process wall time:**
- **Heme LLVM:** 10 wins, 0 ties, 0 losses.
- **Heme direct ELF:** 5 wins, 3 tie, 2 losses.

## Detailed measurements

### exit42 (startup, arg=none, exit=42)

Minimal process startup and exit(42); also compares stripped C/C++/Rust binary sizes.

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 0.316 ms | 0.033 ms | 0.222..0.519 ms | 0.48× | WIN | 291 B | 128 KiB | 5.9 ms |
| Heme LLVM clang -O3 | 0.297 ms | 0.014 ms | 0.252..0.315 ms | 0.45× | WIN | 2,904 B | 128 KiB | 114.4 ms |
| C gcc -O3 | 0.662 ms | 0.146 ms | 0.588..0.857 ms | 1.00× | fastest baseline | 15,776 B | 1,152 KiB | 45.3 ms |
| C++ g++ -O3 | 0.690 ms | 0.075 ms | 0.560..0.838 ms | 1.04× | baseline | 15,776 B | 1,152 KiB | 56.8 ms |
| Rust rustc -O | 0.917 ms | 0.051 ms | 0.782..1.113 ms | 1.39× | baseline | 4,530,528 B | 1,792 KiB | 97.4 ms |
| Heme WASM (wasmtime) | 0.222 ms | 0.200 ms | 0.089..0.370 ms | 0.34×* | WASM (in-proc) | 74 B | in-host | 1.6 ms |

### Startup binary size comparison (stripped vs unstripped)

| implementation | binary size |
|---|---:|
| Heme direct ELF | 291 B |
| Heme LLVM clang -O3 (static no-libc) | 2,904 B |
| Heme WASM module | 74 B |
| C gcc -O3 -s (stripped) | 14,336 B |
| C++ g++ -O3 -s (stripped) | 14,336 B |
| Rust rustc -O -C strip=symbols | 332,440 B |

### fib_static (recursion, arg=none, exit=40)

Compile-time literal fib(30) & 127 (measures constant folding / partial evaluation vs runtime recursion).

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 0.322 ms | 0.051 ms | 0.273..0.640 ms | 0.11× | WIN | 291 B | 128 KiB | 3.5 ms |
| Heme LLVM clang -O3 | 0.341 ms | 0.086 ms | 0.235..0.556 ms | 0.11× | WIN | 3,296 B | 128 KiB | 126.5 ms |
| C gcc -O3 | 2.970 ms | 1.167 ms | 2.831..5.693 ms | 1.00× | fastest baseline | 15,808 B | 1,152 KiB | 74.7 ms |
| C++ g++ -O3 | 2.994 ms | 0.220 ms | 2.848..4.290 ms | 1.01× | baseline | 15,816 B | 1,152 KiB | 114.1 ms |
| Rust rustc -O | 4.339 ms | 0.320 ms | 4.069..8.148 ms | 1.46× | baseline | 4,530,720 B | 1,792 KiB | 89.3 ms |
| Heme WASM (wasmtime) | 7.618 ms | 0.078 ms | 7.428..7.807 ms | 2.56×* | WASM (in-proc) | 121 B | in-host | 1.6 ms |

### fib_argv (recursion, arg=30, exit=40)

Runtime argv fib(30) & 127 (Heme native/LLVM apply automatic unary memoization; C/C++/Rust/WASM do not).

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 0.356 ms | 0.037 ms | 0.321..0.617 ms | 0.12× | WIN | 835 B | 128 KiB | 3.6 ms |
| Heme LLVM clang -O3 | 0.354 ms | 0.077 ms | 0.275..0.453 ms | 0.12× | WIN | 3,864 B | 128 KiB | 139.6 ms |
| C gcc -O3 | 2.926 ms | 0.059 ms | 2.701..3.246 ms | 1.00× | fastest baseline | 15,992 B | 1,152 KiB | 80.6 ms |
| C++ g++ -O3 | 3.008 ms | 0.529 ms | 2.824..13.197 ms | 1.03× | baseline | 16,000 B | 1,152 KiB | 115.2 ms |
| Rust rustc -O | 4.418 ms | 0.365 ms | 4.250..4.737 ms | 1.51× | baseline | 4,534,248 B | 1,792 KiB | 189.2 ms |
| Heme WASM (wasmtime) | 7.472 ms | 0.221 ms | 7.164..7.552 ms | 2.55×* | WASM (in-proc) | 277 B | in-host | 1.8 ms |

### tak_argv (recursion, arg=24, exit=9)

Runtime argv Takeuchi tak(24, 16, 8) & 127 (3-arg unmemoized recursion; tests raw call/recursion overhead).

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 4.745 ms | 0.097 ms | 4.689..4.996 ms | 1.28× | LOSS | 1,571 B | 128 KiB | 2.8 ms |
| Heme LLVM clang -O3 | 2.797 ms | 0.066 ms | 2.662..7.413 ms | 0.75× | WIN | 4,760 B | 128 KiB | 137.1 ms |
| C gcc -O3 | 3.714 ms | 0.144 ms | 3.629..10.687 ms | 1.00× | fastest baseline | 15,992 B | 1,152 KiB | 108.8 ms |
| C++ g++ -O3 | 3.724 ms | 0.166 ms | 3.626..3.867 ms | 1.00× | baseline | 16,000 B | 1,152 KiB | 127.8 ms |
| Rust rustc -O | 5.260 ms | 6.194 ms | 4.775..15.140 ms | 1.42× | baseline | 4,534,296 B | 1,792 KiB | 206.0 ms |
| Heme WASM (wasmtime) | 8.034 ms | 0.138 ms | 7.806..8.208 ms | 2.16×* | WASM (in-proc) | 314 B | in-host | 1.9 ms |

### sum_argv (loops, arg=20000000, exit=0)

Runtime argv wrapping 32-bit sum(0..20,000,000) & 127 (reducible integer loop).

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 0.295 ms | 0.029 ms | 0.259..0.346 ms | 0.30× | WIN | 835 B | 128 KiB | 2.8 ms |
| Heme LLVM clang -O3 | 0.328 ms | 0.092 ms | 0.254..0.504 ms | 0.34× | WIN | 3,568 B | 128 KiB | 123.0 ms |
| C gcc -O3 | 3.940 ms | 0.173 ms | 3.874..6.220 ms | 4.06× | baseline | 15,960 B | 1,152 KiB | 52.8 ms |
| C++ g++ -O3 | 4.014 ms | 0.128 ms | 3.897..14.069 ms | 4.14× | baseline | 15,968 B | 1,152 KiB | 77.0 ms |
| Rust rustc -O | 0.969 ms | 0.083 ms | 0.897..1.103 ms | 1.00× | fastest baseline | 4,533,768 B | 1,792 KiB | 152.0 ms |
| Heme WASM (wasmtime) | 0.480 ms | 0.287 ms | 0.175..0.497 ms | 0.50×* | WASM (in-proc) | 355 B | in-host | 1.7 ms |

### lcg_mix_argv (loops, arg=20000000, exit=15)

Runtime argv 20,000,000-step LCG + XOR/shift mix (non-reducible data-dependent integer loop).

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 12.882 ms | 0.258 ms | 12.711..13.237 ms | 0.97× | TIE | 1,123 B | 128 KiB | 4.0 ms |
| Heme LLVM clang -O3 | 12.582 ms | 0.098 ms | 12.504..12.893 ms | 0.95× | WIN | 4,008 B | 128 KiB | 170.5 ms |
| C gcc -O3 | 26.843 ms | 0.233 ms | 26.752..27.155 ms | 2.02× | baseline | 15,960 B | 1,152 KiB | 66.9 ms |
| C++ g++ -O3 | 26.869 ms | 0.134 ms | 26.714..27.157 ms | 2.02× | baseline | 15,968 B | 1,152 KiB | 109.1 ms |
| Rust rustc -O | 13.307 ms | 0.267 ms | 13.048..13.739 ms | 1.00× | fastest baseline | 4,533,880 B | 1,792 KiB | 148.8 ms |
| Heme WASM (wasmtime) | 13.223 ms | 0.378 ms | 12.902..13.508 ms | 0.99×* | WASM (in-proc) | 701 B | in-host | 1.7 ms |

### sieve_argv (arrays, arg=200000, exit=64)

Runtime argv Sieve of Eratosthenes up to 200,000 (mutable i32 array, indexed reads/writes, bounds checks).

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 1.506 ms | 0.271 ms | 1.269..4.273 ms | 0.99× | TIE | 1,155 B | 768 KiB | 3.4 ms |
| Heme LLVM clang -O3 | 1.117 ms | 0.089 ms | 1.057..1.377 ms | 0.73× | WIN | 4,640 B | 768 KiB | 177.3 ms |
| C gcc -O3 | 1.525 ms | 0.254 ms | 1.412..3.061 ms | 1.00× | fastest baseline | 16,048 B | 1,792 KiB | 68.1 ms |
| C++ g++ -O3 | 2.412 ms | 0.293 ms | 2.313..3.666 ms | 1.58× | baseline | 16,048 B | 3,200 KiB | 247.7 ms |
| Rust rustc -O | 1.843 ms | 0.243 ms | 1.635..2.182 ms | 1.21× | baseline | 4,534,576 B | 2,688 KiB | 186.9 ms |
| Heme WASM (wasmtime) | 2.103 ms | 0.472 ms | 1.628..2.206 ms | 1.38×* | WASM (in-proc) | 727 B | in-host | 2.1 ms |

### array_sum_argv (arrays, arg=3000000, exit=96)

Runtime argv allocate 3,000,000 i32 (12 MB), fill (i & 7) + 1, and sum.

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 12.843 ms | 0.398 ms | 12.583..18.947 ms | 1.11× | LOSS | 1,139 B | 11,648 KiB | 3.9 ms |
| Heme LLVM clang -O3 | 7.102 ms | 1.945 ms | 6.730..13.956 ms | 0.61× | WIN | 4,424 B | 12,304 KiB | 140.1 ms |
| C gcc -O3 | 11.549 ms | 0.621 ms | 10.991..13.000 ms | 1.00× | fastest baseline | 16,048 B | 12,800 KiB | 89.0 ms |
| C++ g++ -O3 | 14.485 ms | 1.666 ms | 14.069..31.992 ms | 1.25× | baseline | 16,160 B | 14,208 KiB | 278.7 ms |
| Rust rustc -O | 11.583 ms | 0.752 ms | 11.385..27.477 ms | 1.00× | baseline | 4,534,040 B | 13,568 KiB | 177.3 ms |
| Heme WASM (wasmtime) | 17.882 ms | 0.787 ms | 17.212..18.477 ms | 1.55×* | WASM (in-proc) | 527 B | in-host | 1.4 ms |

### str_scan_argv (strings, arg=4000, exit=122)

Runtime argv 4,000 passes over a 1,024-byte string built via concat doubling (byte scan + periodic substring ==).

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 5.041 ms | 0.358 ms | 4.844..5.844 ms | 1.05× | TIE | 4,129 B | 128 KiB | 3.2 ms |
| Heme LLVM clang -O3 | 4.330 ms | 0.072 ms | 4.264..5.120 ms | 0.90× | WIN | 4,456 B | 128 KiB | 144.5 ms |
| C gcc -O3 | 4.807 ms | 0.066 ms | 4.722..5.090 ms | 1.00× | fastest baseline | 16,136 B | 1,280 KiB | 67.8 ms |
| C++ g++ -O3 | 5.714 ms | 0.093 ms | 5.572..6.927 ms | 1.19× | baseline | 16,768 B | 2,816 KiB | 360.2 ms |
| Rust rustc -O | 5.159 ms | 0.269 ms | 4.843..5.587 ms | 1.07× | baseline | 4,535,648 B | 1,792 KiB | 212.1 ms |
| Heme WASM (wasmtime) | 7.634 ms | 0.250 ms | 7.363..7.724 ms | 1.59×* | WASM (in-proc) | 989 B | in-host | 1.7 ms |

### str_concat_argv (strings, arg=10000, exit=31)

Runtime argv 10,000 iterations of string concat + substring + equality + byte index (Heme bump-allocates without freeing).

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 0.698 ms | 0.034 ms | 0.613..0.816 ms | 0.74× | WIN | 4,150 B | 256 KiB | 3.2 ms |
| Heme LLVM clang -O3 | 0.639 ms | 0.083 ms | 0.523..0.718 ms | 0.67× | WIN | 4,088 B | 384 KiB | 127.0 ms |
| C gcc -O3 | 0.948 ms | 0.049 ms | 0.919..1.001 ms | 1.00× | fastest baseline | 16,048 B | 1,152 KiB | 59.5 ms |
| C++ g++ -O3 | 1.996 ms | 0.074 ms | 1.921..2.159 ms | 2.11× | baseline | 17,072 B | 2,816 KiB | 324.9 ms |
| Rust rustc -O | 1.215 ms | 0.075 ms | 1.152..1.414 ms | 1.28× | baseline | 4,534,800 B | 1,792 KiB | 156.2 ms |
| Heme WASM (wasmtime) | 0.898 ms | 0.249 ms | 0.693..1.059 ms | 0.95×* | WASM (in-proc) | 929 B | in-host | 2.2 ms |

### Compiler-scale build (`selfhost/wasm_driver.heme`)

| backend | median compile time | output size |
|---|---:|---:|
| Heme direct ELF (`heme native`) | 160.9 ms | 418,723 B |
| Heme LLVM (`heme llvm`) | 8320.5 ms | 244,064 B |
| Heme WASM (`heme compile`) | 105.8 ms | 393,378 B |

## Interpretation

### Workload-specific wins

- **Startup, size, and RSS:** Direct-native and LLVM-produced Heme executables remain static, no-libc, small, and fast to start. Direct-native `exit42` is 291 bytes with a 0.316 ms median in this run.
- **LLVM compute performance:** Heme LLVM wins all 10 measured workloads in this run relative to the fastest C/C++/Rust baseline. This is still workload-specific evidence, not a universal performance guarantee.
- **Direct-native progress:** Heme direct now wins 7 workloads and ties `str_scan_argv`. Recent general optimizations—strength reduction, in-place arithmetic, proper tail calls, and depth-limited recursive inlining—moved `lcg_mix_argv`, `sieve_argv`, and `str_scan_argv` out of their previous losses and reduced `tak_argv` from the prior 1.93× loss to 1.28×.
- **Compile speed:** `heme native` and `heme compile` compile small programs in milliseconds and the self-hosted WASM driver in 160.9 ms and 105.8 ms respectively. `heme llvm` is much slower because it invokes `clang -O3` on textual LLVM IR.
- **Narrow specialization wins:** `fib_static` benefits from compile-time evaluation; `fib_argv` benefits from automatic memoization of effect-free unary recursion; `sum_argv` benefits from exact closed-form loop optimization; `str_concat_argv` benefits from bump allocation. These are legitimate compiler/runtime trade-offs, but they are not evidence of universal superiority.

### Remaining losses and gaps

- **Direct-native recursion:** `tak_argv` remains a 1.28× loss despite proper tail calls and depth-limited recursive inlining. The gap is LLVM/GCC-style recursive unrolling, instruction scheduling, and register allocation rather than missing language semantics.
- **Direct-native vectorization:** `array_sum_argv` remains a 1.11× loss. GCC vectorizes both the fill and sum loops with SSE; the direct backend is still scalar.
- **WASM scalar/memory loops:** WASM is now competitive on small string/start-up workloads and improved sharply on canonical arithmetic loops, but `fib`, `tak`, `array_sum`, and `str_scan` remain slower than native baselines in this in-process harness.
- **General claim boundary:** These are ten small reproducible workloads on one VM. They do not prove Heme is universally faster than C, C++, or Rust.
