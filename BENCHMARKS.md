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
- **git_rev**: `b5bed82`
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
| `exit42` | startup | 0.573 ms (C++) | **0.40× WIN** (0.231 ms) | **0.47× WIN** (0.270 ms) | 0.149 ms* |
| `fib_static` | recursion (const) | 2.863 ms (C++) | **0.09× WIN** (0.267 ms) | **0.09× WIN** (0.263 ms) | 7.384 ms* |
| `fib_argv` | recursion (unary) | 2.765 ms (C) | **0.09× WIN** (0.259 ms) | **0.10× WIN** (0.282 ms) | 7.361 ms* |
| `tak_argv` | recursion (3-arg) | 3.579 ms (C) | **1.93× LOSS** (6.923 ms) | **0.77× WIN** (2.744 ms) | 8.073 ms* |
| `sum_argv` | loops (reducible) | 1.077 ms (Rust) | **0.25× WIN** (0.272 ms) | **0.29× WIN** (0.308 ms) | 8.773 ms* |
| `lcg_mix_argv` | loops (non-reducible) | 13.123 ms (Rust) | **2.03× LOSS** (26.705 ms) | **0.95× TIE** (12.509 ms) | 27.905 ms* |
| `sieve_argv` | arrays (200k) | 1.484 ms (C) | **1.13× LOSS** (1.683 ms) | **0.70× WIN** (1.032 ms) | 1.873 ms* |
| `array_sum_argv` | arrays (3M / 12 MiB) | 8.519 ms (C) | **1.53× LOSS** (13.041 ms) | **0.75× WIN** (6.397 ms) | 19.643 ms* |
| `str_scan_argv` | strings (scan) | 4.815 ms (C) | **2.47× LOSS** (11.888 ms) | **0.90× WIN** (4.354 ms) | 7.795 ms* |
| `str_concat_argv` | strings (alloc) | 0.960 ms (C) | **0.77× WIN** (0.737 ms) | **0.67× WIN** (0.646 ms) | 0.734 ms* |

**Tallies across 10 workloads, using native process wall time:**
- **Heme LLVM:** 9 wins, 1 tie, 0 losses.
- **Heme direct ELF:** 5 wins, 0 ties, 5 losses.

## Detailed measurements

### exit42 (startup, arg=none, exit=42)

Minimal process startup and exit(42); also compares stripped C/C++/Rust binary sizes.

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 0.231 ms | 0.032 ms | 0.204..0.344 ms | 0.40× | WIN | 283 B | 128 KiB | 2.8 ms |
| Heme LLVM clang -O3 | 0.270 ms | 0.075 ms | 0.192..0.397 ms | 0.47× | WIN | 2,904 B | 128 KiB | 106.7 ms |
| C gcc -O3 | 0.582 ms | 0.088 ms | 0.545..0.762 ms | 1.02× | baseline | 15,776 B | 1,152 KiB | 35.2 ms |
| C++ g++ -O3 | 0.573 ms | 0.008 ms | 0.548..0.810 ms | 1.00× | fastest baseline | 15,776 B | 1,152 KiB | 48.6 ms |
| Rust rustc -O | 0.830 ms | 0.099 ms | 0.733..0.874 ms | 1.45× | baseline | 4,530,528 B | 1,792 KiB | 96.3 ms |
| Heme WASM (wasmtime) | 0.149 ms | 0.081 ms | 0.086..0.242 ms | 0.26×* | WASM (in-proc) | 74 B | in-host | 1.5 ms |

### Startup binary size comparison (stripped vs unstripped)

| implementation | binary size |
|---|---:|
| Heme direct ELF | 283 B |
| Heme LLVM clang -O3 (static no-libc) | 2,904 B |
| Heme WASM module | 74 B |
| C gcc -O3 -s (stripped) | 14,336 B |
| C++ g++ -O3 -s (stripped) | 14,336 B |
| Rust rustc -O -C strip=symbols | 332,440 B |

### fib_static (recursion, arg=none, exit=40)

Compile-time literal fib(30) & 127 (measures constant folding / partial evaluation vs runtime recursion).

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 0.267 ms | 0.030 ms | 0.253..0.554 ms | 0.09× | WIN | 283 B | 128 KiB | 2.6 ms |
| Heme LLVM clang -O3 | 0.263 ms | 0.058 ms | 0.230..0.361 ms | 0.09× | WIN | 3,296 B | 128 KiB | 132.1 ms |
| C gcc -O3 | 2.870 ms | 0.095 ms | 2.716..2.921 ms | 1.00× | baseline | 15,808 B | 1,152 KiB | 69.1 ms |
| C++ g++ -O3 | 2.863 ms | 0.092 ms | 2.704..2.982 ms | 1.00× | fastest baseline | 15,816 B | 1,152 KiB | 85.1 ms |
| Rust rustc -O | 3.950 ms | 0.196 ms | 3.847..4.356 ms | 1.38× | baseline | 4,530,720 B | 1,792 KiB | 84.0 ms |
| Heme WASM (wasmtime) | 7.384 ms | 0.170 ms | 7.245..7.487 ms | 2.58×* | WASM (in-proc) | 121 B | in-host | 1.4 ms |

### fib_argv (recursion, arg=30, exit=40)

Runtime argv fib(30) & 127 (Heme native/LLVM apply automatic unary memoization; C/C++/Rust/WASM do not).

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 0.259 ms | 0.033 ms | 0.231..0.534 ms | 0.09× | WIN | 773 B | 128 KiB | 2.4 ms |
| Heme LLVM clang -O3 | 0.282 ms | 0.030 ms | 0.239..0.367 ms | 0.10× | WIN | 3,864 B | 128 KiB | 117.2 ms |
| C gcc -O3 | 2.765 ms | 0.096 ms | 2.628..2.929 ms | 1.00× | fastest baseline | 15,992 B | 1,152 KiB | 77.7 ms |
| C++ g++ -O3 | 2.850 ms | 0.088 ms | 2.683..3.082 ms | 1.03× | baseline | 16,000 B | 1,152 KiB | 96.5 ms |
| Rust rustc -O | 4.235 ms | 0.119 ms | 4.072..7.503 ms | 1.53× | baseline | 4,534,248 B | 1,792 KiB | 157.7 ms |
| Heme WASM (wasmtime) | 7.361 ms | 0.246 ms | 7.149..7.708 ms | 2.66×* | WASM (in-proc) | 277 B | in-host | 1.3 ms |

### tak_argv (recursion, arg=24, exit=9)

Runtime argv Takeuchi tak(24, 16, 8) & 127 (3-arg unmemoized recursion; tests raw call/recursion overhead).

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 6.923 ms | 0.247 ms | 6.809..8.907 ms | 1.93× | LOSS | 791 B | 128 KiB | 2.5 ms |
| Heme LLVM clang -O3 | 2.744 ms | 0.052 ms | 2.670..9.080 ms | 0.77× | WIN | 4,760 B | 128 KiB | 128.7 ms |
| C gcc -O3 | 3.579 ms | 0.246 ms | 3.436..4.869 ms | 1.00× | fastest baseline | 15,992 B | 1,152 KiB | 99.8 ms |
| C++ g++ -O3 | 3.586 ms | 0.052 ms | 3.476..3.685 ms | 1.00× | baseline | 16,000 B | 1,152 KiB | 121.1 ms |
| Rust rustc -O | 4.785 ms | 0.059 ms | 4.717..4.878 ms | 1.34× | baseline | 4,534,296 B | 1,792 KiB | 133.9 ms |
| Heme WASM (wasmtime) | 8.073 ms | 0.487 ms | 7.728..12.120 ms | 2.26×* | WASM (in-proc) | 314 B | in-host | 1.5 ms |

### sum_argv (loops, arg=20000000, exit=0)

Runtime argv wrapping 32-bit sum(0..20,000,000) & 127 (reducible integer loop).

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 0.272 ms | 0.061 ms | 0.250..0.661 ms | 0.25× | WIN | 771 B | 128 KiB | 2.4 ms |
| Heme LLVM clang -O3 | 0.308 ms | 0.039 ms | 0.269..0.385 ms | 0.29× | WIN | 3,568 B | 128 KiB | 134.4 ms |
| C gcc -O3 | 3.928 ms | 0.203 ms | 3.812..5.344 ms | 3.65× | baseline | 15,960 B | 1,152 KiB | 62.1 ms |
| C++ g++ -O3 | 4.017 ms | 0.165 ms | 3.869..4.218 ms | 3.73× | baseline | 15,968 B | 1,152 KiB | 72.2 ms |
| Rust rustc -O | 1.077 ms | 0.410 ms | 0.886..7.182 ms | 1.00× | fastest baseline | 4,533,768 B | 1,792 KiB | 136.1 ms |
| Heme WASM (wasmtime) | 8.773 ms | 1.921 ms | 8.402..11.735 ms | 8.15×* | WASM (in-proc) | 299 B | in-host | 1.6 ms |

### lcg_mix_argv (loops, arg=20000000, exit=15)

Runtime argv 20,000,000-step LCG + XOR/shift mix (non-reducible data-dependent integer loop).

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 26.705 ms | 0.898 ms | 26.551..28.544 ms | 2.03× | LOSS | 753 B | 128 KiB | 2.3 ms |
| Heme LLVM clang -O3 | 12.509 ms | 0.068 ms | 12.467..12.771 ms | 0.95× | TIE | 4,008 B | 128 KiB | 135.3 ms |
| C gcc -O3 | 26.743 ms | 0.064 ms | 26.615..43.777 ms | 2.04× | baseline | 15,960 B | 1,152 KiB | 49.2 ms |
| C++ g++ -O3 | 26.795 ms | 0.070 ms | 26.586..28.068 ms | 2.04× | baseline | 15,968 B | 1,152 KiB | 67.9 ms |
| Rust rustc -O | 13.123 ms | 0.396 ms | 12.975..20.616 ms | 1.00× | fastest baseline | 4,533,880 B | 1,792 KiB | 136.8 ms |
| Heme WASM (wasmtime) | 27.905 ms | 0.348 ms | 27.593..28.206 ms | 2.13×* | WASM (in-proc) | 332 B | in-host | 1.6 ms |

### sieve_argv (arrays, arg=200000, exit=64)

Runtime argv Sieve of Eratosthenes up to 200,000 (mutable i32 array, indexed reads/writes, bounds checks).

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 1.683 ms | 0.103 ms | 1.560..1.784 ms | 1.13× | LOSS | 1,081 B | 768 KiB | 2.8 ms |
| Heme LLVM clang -O3 | 1.032 ms | 0.115 ms | 0.968..2.854 ms | 0.70× | WIN | 4,640 B | 768 KiB | 164.9 ms |
| C gcc -O3 | 1.484 ms | 0.245 ms | 1.380..2.047 ms | 1.00× | fastest baseline | 16,048 B | 1,792 KiB | 63.4 ms |
| C++ g++ -O3 | 2.258 ms | 0.305 ms | 2.102..7.048 ms | 1.52× | baseline | 16,048 B | 3,200 KiB | 201.6 ms |
| Rust rustc -O | 1.731 ms | 0.179 ms | 1.597..2.046 ms | 1.17× | baseline | 4,534,592 B | 2,688 KiB | 156.7 ms |
| Heme WASM (wasmtime) | 1.873 ms | 0.453 ms | 1.583..2.135 ms | 1.26×* | WASM (in-proc) | 727 B | in-host | 1.5 ms |

### array_sum_argv (arrays, arg=3000000, exit=96)

Runtime argv allocate 3,000,000 i32 (12 MB), fill (i & 7) + 1, and sum.

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 13.041 ms | 0.757 ms | 10.426..13.616 ms | 1.53× | LOSS | 980 B | 11,648 KiB | 2.4 ms |
| Heme LLVM clang -O3 | 6.397 ms | 0.940 ms | 5.142..6.550 ms | 0.75× | WIN | 4,424 B | 12,304 KiB | 124.0 ms |
| C gcc -O3 | 8.519 ms | 2.216 ms | 6.160..11.012 ms | 1.00× | fastest baseline | 16,048 B | 12,800 KiB | 57.7 ms |
| C++ g++ -O3 | 13.083 ms | 0.667 ms | 9.299..13.626 ms | 1.54× | baseline | 16,160 B | 14,208 KiB | 187.4 ms |
| Rust rustc -O | 10.617 ms | 1.660 ms | 6.206..11.057 ms | 1.25× | baseline | 4,534,040 B | 13,568 KiB | 140.5 ms |
| Heme WASM (wasmtime) | 19.643 ms | 3.722 ms | 15.692..20.118 ms | 2.31×* | WASM (in-proc) | 566 B | in-host | 1.6 ms |

### str_scan_argv (strings, arg=4000, exit=122)

Runtime argv 4,000 passes over a 1,024-byte string built via concat doubling (byte scan + periodic substring ==).

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 11.888 ms | 0.305 ms | 11.681..22.168 ms | 2.47× | LOSS | 4,129 B | 128 KiB | 2.6 ms |
| Heme LLVM clang -O3 | 4.354 ms | 0.062 ms | 4.267..4.497 ms | 0.90× | WIN | 4,456 B | 128 KiB | 130.2 ms |
| C gcc -O3 | 4.815 ms | 0.162 ms | 4.757..5.049 ms | 1.00× | fastest baseline | 16,136 B | 1,280 KiB | 58.8 ms |
| C++ g++ -O3 | 5.714 ms | 0.128 ms | 5.632..5.835 ms | 1.19× | baseline | 16,768 B | 2,944 KiB | 350.4 ms |
| Rust rustc -O | 5.268 ms | 0.406 ms | 4.870..5.700 ms | 1.09× | baseline | 4,535,664 B | 1,792 KiB | 162.1 ms |
| Heme WASM (wasmtime) | 7.795 ms | 0.348 ms | 7.437..9.384 ms | 1.62×* | WASM (in-proc) | 989 B | in-host | 1.7 ms |

### str_concat_argv (strings, arg=10000, exit=31)

Runtime argv 10,000 iterations of string concat + substring + equality + byte index (Heme bump-allocates without freeing).

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 0.737 ms | 0.112 ms | 0.631..0.973 ms | 0.77× | WIN | 4,150 B | 256 KiB | 2.7 ms |
| Heme LLVM clang -O3 | 0.646 ms | 0.081 ms | 0.544..0.715 ms | 0.67× | WIN | 4,088 B | 384 KiB | 143.5 ms |
| C gcc -O3 | 0.960 ms | 0.075 ms | 0.880..1.096 ms | 1.00× | fastest baseline | 16,048 B | 1,152 KiB | 55.8 ms |
| C++ g++ -O3 | 1.772 ms | 0.044 ms | 1.746..1.898 ms | 1.85× | baseline | 17,072 B | 2,816 KiB | 317.2 ms |
| Rust rustc -O | 1.182 ms | 0.165 ms | 1.117..1.310 ms | 1.23× | baseline | 4,534,816 B | 1,792 KiB | 164.0 ms |
| Heme WASM (wasmtime) | 0.734 ms | 0.106 ms | 0.623..0.809 ms | 0.76×* | WASM (in-proc) | 929 B | in-host | 1.6 ms |

### Compiler-scale build (`selfhost/wasm_driver.heme`)

| backend | median compile time | output size |
|---|---:|---:|
| Heme direct ELF (`heme native`) | 140.2 ms | 396,127 B |
| Heme LLVM (`heme llvm`) | 7169.6 ms | 235,584 B |
| Heme WASM (`heme compile`) | 87.1 ms | 373,815 B |



## Interpretation

### Workload-specific wins

- **Startup, size, and RSS:** Direct-native and LLVM-produced Heme executables remain static, no-libc, small, and fast to start. Direct-native `exit42` is 283 bytes with a 0.231 ms median in this run.
- **LLVM compute performance:** Heme LLVM wins 9 of 10 measured workloads in this run and ties the remaining non-reducible integer loop. The wins include `tak_argv` (0.77×), `array_sum_argv` (0.75×), `sieve_argv` (0.70×), and `str_scan_argv` (0.90×) relative to the fastest C/C++/Rust baseline.
- **Compile speed:** `heme native` and `heme compile` compile small programs in milliseconds and the self-hosted WASM driver in 140.2 ms and 87.1 ms respectively. `heme llvm` is much slower because it invokes `clang -O3` on textual LLVM IR.
- **Narrow specialization wins:** `fib_static` benefits from compile-time evaluation; `fib_argv` benefits from automatic memoization of effect-free unary recursion; `sum_argv` benefits from exact closed-form loop optimization; `str_concat_argv` benefits from bump allocation. These are legitimate compiler/runtime trade-offs, but they are not evidence of universal superiority.

### Remaining losses and gaps

- **Direct-native compute:** The direct x86-64 backend still loses `tak_argv` (1.93×), `lcg_mix_argv` (2.03×), `sieve_argv` (1.13×), `array_sum_argv` (1.53×), and `str_scan_argv` (2.47×). It lacks LLVM-class instruction selection, loop optimization, and vectorization.
- **Non-reducible integer loops:** `lcg_mix_argv` is only a tie for Heme LLVM (0.95×, which rounds to the tie boundary). Rust's newer LLVM backend pipeline remains the reference point for this loop shape.
- **WASM compute and memory:** WASM is competitive on small string/array workloads but remains slower on recursion, scalar loops, large arrays, and scan-heavy workloads. Wasmtime measurements are in-process and therefore not directly comparable with process startup measurements.
- **LLVM compile time at scale:** Compiling `selfhost/wasm_driver.heme` through `heme llvm` takes 7.17 seconds in this run because `clang -O3` performs the optimization work.

## Rules for future claims

Never claim that Heme is generally faster than C, C++, or Rust. Publish the workload, input, machine, compiler versions and flags, repetitions, variance, binary size, peak RSS, compile time, and explicit losses alongside wins. Benchmark results are evidence only for the measured workload and environment.
