# Heme Benchmark Suite

This document tracks reproducible, workload-specific benchmarks comparing:

- **Heme direct ELF** (`heme native` — direct x86-64 static Linux ELF emitter, no libc)
- **Heme LLVM** (`heme llvm` — textual LLVM IR + static no-libc runtime compiled via `clang -O3`)
- **Heme WASM** (`heme compile` — direct WebAssembly emitter executed in-process via Python `wasmtime`, where supported)
- **C** (`gcc -O3`, plus `gcc -O3 -s` for stripped binary size)
- **C++** (`g++ -O3`, plus `g++ -O3 -s` for stripped binary size)
- **Rust** (`rustc -O`, plus `rustc -O -C strip=symbols` for stripped binary size)

These results do **not** claim universal superiority over C, C++, or Rust. Both wins and losses are labeled explicitly against the **fastest of C / C++ / Rust** for each workload.

## Reproducing

```sh
cargo build --release
python3 scripts/bench_suite.py --rounds 15 --compile-rounds 5
```

Fixture correctness and WASM/LLVM/native parity are verified by:

```sh
cargo test --test benchmark_fixtures
```

Checked-in benchmark sources live under `benchmarks/<workload>/bench.{heme,c,cpp,rs}`. Narrow legacy harnesses (`cargo run --bin bench 9`, `python3 scripts/bench_systems.py`, `python3 scripts/bench_llvm_compute.py`) remain available as well.

### Methodology

- **Interleaved rounds:** 15 ABBA-alternating rounds per workload after 3 warmup runs.
- **Process wall time:** Native measurements include OS process creation (`fork`/`exec`/`exit`).
- **WASM timing (`*`):** Runs in-process inside the Python `wasmtime` host (pre-compiled `Module`, fresh `Store` + `Instance` + exported `run` call per round). Because it skips OS process creation, WASM ratios are marked with `*` and are not apples-to-apples with process wall time on sub-millisecond workloads.
- **Peak RSS:** Measured in a separate 3-run pass via GNU `/usr/bin/time -f %M` so wrapper overhead never affects wall time.
- **Compile time:** Median of 5 compilations after 1 warmup compile, using `target/release/heme`.
- **Correctness check:** Every target must return the exact same exit code / `i32` result on every run.
- **Verdict threshold:** Compared against the fastest of `C gcc -O3`, `C++ g++ -O3`, and `Rust rustc -O`:
  - `WIN`: `< 0.95×`
  - `TIE`: `0.95× .. 1.05×`
  - `LOSS`: `> 1.05×`

## Environment

- **OS / Kernel:** `Linux-6.8.0-1060-aws-x86_64-with-glibc2.35` (`x86_64`)
- **CPU:** `Intel(R) Xeon(R) Processor` (8 cores)
- **Heme compiler:** `target/release/heme` (built from `ffb9d78` + this benchmark suite)
- **C:** `gcc (Ubuntu 11.4.0-1ubuntu1~22.04.4) 11.4.0` (`-O3`)
- **C++:** `g++ (Ubuntu 11.4.0-1ubuntu1~22.04.4) 11.4.0` (`-O3`)
- **LLVM linker/optimizer for Heme LLVM:** `Ubuntu clang version 14.0.0-1ubuntu1.1` (`-O3`)
- **Rust:** `rustc 1.99.1 (58cf8f9c3 2026-10-13)` (`-O`)
- **WASM host:** Python `wasmtime 51.0.0`

## Summary Scorecard (vs fastest of C / C++ / Rust)

| workload | category | fastest C/C++/Rust | Heme direct ELF | Heme LLVM | Heme WASM (in-proc)* |
|---|---|---:|---:|---:|---:|
| `exit42` | startup | 0.631 ms (C++) | **0.38× WIN** (0.241 ms) | **0.38× WIN** (0.238 ms) | 0.180 ms* |
| `fib_static` | recursion (const) | 2.197 ms (C) | **0.14× WIN** (0.299 ms) | **0.13× WIN** (0.294 ms) | 6.047 ms* |
| `fib_argv` | recursion (unary) | 2.196 ms (C) | **0.13× WIN** (0.277 ms) | **0.13× WIN** (0.296 ms) | 6.080 ms* |
| `tak_argv` | recursion (3-arg) | 2.754 ms (C) | **2.94× LOSS** (8.105 ms) | **1.52× LOSS** (4.185 ms) | 6.119 ms* |
| `sum_argv` | loops (reducible) | 1.162 ms (Rust) | **40.41× LOSS** (46.963 ms) | **0.38× WIN** (0.440 ms) | 12.689 ms* |
| `lcg_mix_argv` | loops (non-reducible) | 11.907 ms (Rust) | **5.58× LOSS** (66.390 ms) | **2.12× LOSS** (25.214 ms) | 27.099 ms* |
| `sieve_argv` | arrays (200k) | 1.520 ms (C) | **2.07× LOSS** (3.144 ms) | **0.74× WIN** (1.119 ms) | 1.450 ms* |
| `array_sum_argv` | arrays (3M / 12 MB) | 9.699 ms (Rust) | **2.85× LOSS** (27.680 ms) | **1.07× LOSS** (10.393 ms) | skipped (>2 MiB) |
| `str_scan_argv` | strings (scan) | 4.718 ms (C) | **3.66× LOSS** (17.256 ms) | **0.90× WIN** (4.268 ms) | 5.151 ms* |
| `str_concat_argv` | strings (alloc) | 0.881 ms (C) | **0.85× WIN** (0.747 ms) | **0.71× WIN** (0.623 ms) | 0.729 ms* |

**Tallies across 10 workloads (native wall time vs fastest C/C++/Rust):**
- **Heme direct ELF:** 4 WINs (`exit42`, `fib_static`, `fib_argv`, `str_concat_argv`), 6 LOSSes (`tak_argv`, `sum_argv`, `lcg_mix_argv`, `sieve_argv`, `array_sum_argv`, `str_scan_argv`).
- **Heme LLVM:** 7 WINs (`exit42`, `fib_static`, `fib_argv`, `sum_argv`, `sieve_argv`, `str_scan_argv`, `str_concat_argv`), 3 LOSSes (`tak_argv`, `lcg_mix_argv`, `array_sum_argv`).

---

## Detailed Measurements

### 1. Startup & Binary Size (`exit42`, exit=42)

Minimal process startup and exit(42).

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 0.241 ms | 0.020 ms | 0.216..0.385 ms | 0.38× | WIN | 171 B | 128 KiB | 2.5 ms |
| Heme LLVM clang -O3 | 0.238 ms | 0.021 ms | 0.210..0.298 ms | 0.38× | WIN | 2,696 B | 128 KiB | 75.8 ms |
| C gcc -O3 | 0.634 ms | 0.049 ms | 0.587..0.749 ms | 1.00× | baseline | 15,776 B | 1,152 KiB | 41.2 ms |
| C++ g++ -O3 | 0.631 ms | 0.081 ms | 0.587..1.893 ms | 1.00× | fastest baseline | 15,776 B | 1,152 KiB | 42.7 ms |
| Rust rustc -O | 0.852 ms | 0.035 ms | 0.782..0.897 ms | 1.35× | baseline | 4,530,528 B | 1,920 KiB | 71.0 ms |
| Heme WASM (wasmtime) | 0.180 ms | 0.133 ms | 0.062..0.212 ms | 0.28×* | WASM (in-proc) | 65 B | in-host | 1.3 ms |

Stripped binary size comparison (removing unstripped-symbol distortion):

| implementation | binary size |
|---|---:|
| Heme direct ELF | 171 B |
| Heme LLVM clang -O3 (static no-libc) | 2,696 B |
| Heme WASM module | 65 B |
| C gcc -O3 -s (stripped) | 14,336 B |
| C++ g++ -O3 -s (stripped) | 14,336 B |
| Rust rustc -O -C strip=symbols | 332,440 B |

### 2. Scalar Recursion

#### `fib_static` (compile-time literal `fib(30) & 127`, exit=40)

Measures compile-time partial evaluation / memoization versus runtime recursion.

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 0.299 ms | 0.044 ms | 0.255..0.903 ms | 0.14× | WIN | 171 B | 128 KiB | 2.0 ms |
| Heme LLVM clang -O3 | 0.294 ms | 0.077 ms | 0.230..0.425 ms | 0.13× | WIN | 2,936 B | 128 KiB | 78.5 ms |
| C gcc -O3 | 2.197 ms | 0.095 ms | 2.124..2.428 ms | 1.00× | fastest baseline | 15,808 B | 1,152 KiB | 58.5 ms |
| C++ g++ -O3 | 2.268 ms | 0.165 ms | 2.118..12.198 ms | 1.03× | baseline | 15,816 B | 1,152 KiB | 80.6 ms |
| Rust rustc -O | 3.578 ms | 0.220 ms | 3.495..4.043 ms | 1.63× | baseline | 4,530,720 B | 1,792 KiB | 86.6 ms |
| Heme WASM (wasmtime) | 6.047 ms | 0.157 ms | 5.813..6.601 ms | 2.75×* | WASM (in-proc) | 112 B | in-host | 1.4 ms |

#### `fib_argv` (runtime `argv[1]=30`, `fib(30) & 127`, exit=40)

Heme direct ELF and Heme LLVM apply automatic direct-mapped memoization to effect-free unary `i32 -> i32` recursion (a memory/time trade-off); C, C++, Rust, and bootstrap WASM execute unmemoized recursion.

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 0.277 ms | 0.026 ms | 0.256..0.646 ms | 0.13× | WIN | 662 B | 128 KiB | 1.9 ms |
| Heme LLVM clang -O3 | 0.296 ms | 0.063 ms | 0.249..0.399 ms | 0.13× | WIN | 3,920 B | 128 KiB | 102.5 ms |
| C gcc -O3 | 2.196 ms | 0.151 ms | 2.064..2.391 ms | 1.00× | fastest baseline | 15,992 B | 1,152 KiB | 64.8 ms |
| C++ g++ -O3 | 2.256 ms | 0.123 ms | 2.139..2.567 ms | 1.03× | baseline | 16,000 B | 1,152 KiB | 85.5 ms |
| Rust rustc -O | 3.900 ms | 0.149 ms | 3.598..6.784 ms | 1.78× | baseline | 4,534,248 B | 1,920 KiB | 128.9 ms |
| Heme WASM (wasmtime) | 6.080 ms | 0.234 ms | 5.905..8.006 ms | 2.77×* | WASM (in-proc) | 268 B | in-host | 1.3 ms |

#### `tak_argv` (runtime `argv[1]=24`, `tak(24, 16, 8) & 127`, exit=9)

3-argument Takeuchi recursion. Unary memoization does **not** apply here, exposing raw unmemoized recursion and call-frame overhead.

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 8.105 ms | 0.264 ms | 8.007..11.762 ms | 2.94× | LOSS | 732 B | 128 KiB | 2.1 ms |
| Heme LLVM clang -O3 | 4.185 ms | 0.143 ms | 4.088..5.171 ms | 1.52× | LOSS | 3,904 B | 128 KiB | 99.0 ms |
| C gcc -O3 | 2.754 ms | 0.066 ms | 2.673..2.909 ms | 1.00× | fastest baseline | 15,992 B | 1,152 KiB | 83.9 ms |
| C++ g++ -O3 | 2.779 ms | 0.094 ms | 2.675..2.966 ms | 1.01× | baseline | 16,000 B | 1,152 KiB | 99.5 ms |
| Rust rustc -O | 5.149 ms | 0.475 ms | 4.732..6.705 ms | 1.87× | baseline | 4,534,296 B | 1,920 KiB | 115.3 ms |
| Heme WASM (wasmtime) | 6.119 ms | 0.208 ms | 5.827..6.633 ms | 2.22×* | WASM (in-proc) | 305 B | in-host | 1.4 ms |

### 3. Integer Loops

#### `sum_argv` (runtime `argv[1]=20000000`, wrapping `sum(0..n) & 127`, exit=0)

Reducible loop: LLVM (`heme llvm` and `rustc`) reduces the arithmetic progression to O(1); `gcc`/`g++` execute a vectorized loop; Heme direct ELF executes an unoptimized scalar loop.

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 46.963 ms | 7.415 ms | 39.747..61.522 ms | 40.41× | LOSS | 666 B | 128 KiB | 2.5 ms |
| Heme LLVM clang -O3 | 0.440 ms | 0.131 ms | 0.350..1.522 ms | 0.38× | WIN | 3,752 B | 128 KiB | 103.3 ms |
| C gcc -O3 | 3.743 ms | 0.169 ms | 3.638..13.851 ms | 3.22× | baseline | 15,960 B | 1,152 KiB | 49.1 ms |
| C++ g++ -O3 | 3.747 ms | 0.158 ms | 3.656..28.894 ms | 3.22× | baseline | 15,968 B | 1,152 KiB | 63.5 ms |
| Rust rustc -O | 1.162 ms | 0.176 ms | 0.946..1.348 ms | 1.00× | fastest baseline | 4,533,768 B | 1,920 KiB | 115.1 ms |
| Heme WASM (wasmtime) | 12.689 ms | 0.531 ms | 12.140..23.776 ms | 10.92×* | WASM (in-proc) | 290 B | in-host | 1.4 ms |

#### `lcg_mix_argv` (runtime `argv[1]=20000000`, 32-bit LCG + XOR/shift mix, exit=15)

Non-reducible data-dependent loop that cannot be closed-formed to O(1).

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 66.390 ms | 25.093 ms | 65.012..139.085 ms | 5.58× | LOSS | 743 B | 128 KiB | 2.3 ms |
| Heme LLVM clang -O3 | 25.214 ms | 0.820 ms | 24.381..44.564 ms | 2.12× | LOSS | 3,920 B | 128 KiB | 120.5 ms |
| C gcc -O3 | 25.746 ms | 1.998 ms | 25.016..49.617 ms | 2.16× | baseline | 15,960 B | 1,152 KiB | 49.6 ms |
| C++ g++ -O3 | 25.386 ms | 0.692 ms | 24.903..51.324 ms | 2.13× | baseline | 15,968 B | 1,152 KiB | 64.4 ms |
| Rust rustc -O | 11.907 ms | 0.638 ms | 11.676..25.714 ms | 1.00× | fastest baseline | 4,533,880 B | 1,920 KiB | 122.8 ms |
| Heme WASM (wasmtime) | 27.099 ms | 4.069 ms | 26.469..34.517 ms | 2.28×* | WASM (in-proc) | 323 B | in-host | 1.3 ms |

### 4. Arrays & Memory Access

#### `sieve_argv` (runtime `argv[1]=200000`, Sieve of Eratosthenes, exit=64)

Mutable `i32` array (800 KB, fits in WASM's 2 MiB heap), indexed reads/writes, and bounds checks.

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 3.144 ms | 0.146 ms | 3.054..5.522 ms | 2.07× | LOSS | 1,155 B | 768 KiB | 2.1 ms |
| Heme LLVM clang -O3 | 1.119 ms | 0.083 ms | 1.042..1.347 ms | 0.74× | WIN | 4,792 B | 768 KiB | 123.4 ms |
| C gcc -O3 | 1.520 ms | 0.139 ms | 1.461..2.093 ms | 1.00× | fastest baseline | 16,048 B | 1,792 KiB | 55.8 ms |
| C++ g++ -O3 | 2.141 ms | 0.093 ms | 2.085..13.699 ms | 1.41× | baseline | 16,048 B | 3,200 KiB | 168.8 ms |
| Rust rustc -O | 1.798 ms | 0.316 ms | 1.673..2.829 ms | 1.18× | baseline | 4,534,592 B | 2,688 KiB | 134.9 ms |
| Heme WASM (wasmtime) | 1.450 ms | 0.257 ms | 1.206..1.845 ms | 0.95×* | WASM (in-proc) | 657 B | in-host | 1.4 ms |

#### `array_sum_argv` (runtime `argv[1]=3000000`, 12 MB fill & sum, exit=96)

Allocates 3,000,000 `i32` elements, fills `(i & 7) + 1`, and sums. WASM is skipped because 12 MB exceeds the bootstrap WASM emitter's fixed 2 MiB (32-page) linear memory limit.

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 27.680 ms | 15.381 ms | 26.798..57.259 ms | 2.85× | LOSS | 929 B | 11,648 KiB | 2.2 ms |
| Heme LLVM clang -O3 | 10.393 ms | 0.407 ms | 9.971..20.341 ms | 1.07× | LOSS | 4,704 B | 11,648 KiB | 114.0 ms |
| C gcc -O3 | 9.901 ms | 1.837 ms | 9.159..29.762 ms | 1.02× | baseline | 16,048 B | 12,800 KiB | 51.7 ms |
| C++ g++ -O3 | 12.233 ms | 3.568 ms | 11.477..22.295 ms | 1.26× | baseline | 16,160 B | 14,208 KiB | 208.2 ms |
| Rust rustc -O | 9.699 ms | 0.516 ms | 9.250..19.273 ms | 1.00× | fastest baseline | 4,534,040 B | 13,696 KiB | 146.4 ms |

### 5. String Processing

#### `str_scan_argv` (runtime `argv[1]=4000`, 4,000 passes over 1,024-byte string, exit=122)

Builds a 1,024-byte string via `concat` doubling, then runs 4,000 passes of rolling byte hash plus periodic `substring` + equality checks.

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 17.256 ms | 0.305 ms | 16.885..21.019 ms | 3.66× | LOSS | 1,281 B | 128 KiB | 2.0 ms |
| Heme LLVM clang -O3 | 4.268 ms | 0.501 ms | 4.163..9.132 ms | 0.90× | WIN | 8,832 B | 128 KiB | 185.7 ms |
| C gcc -O3 | 4.718 ms | 0.401 ms | 4.608..8.603 ms | 1.00× | fastest baseline | 16,136 B | 1,280 KiB | 54.6 ms |
| C++ g++ -O3 | 5.477 ms | 0.332 ms | 5.228..7.040 ms | 1.16× | baseline | 16,768 B | 2,944 KiB | 264.0 ms |
| Rust rustc -O | 5.045 ms | 0.122 ms | 4.806..5.497 ms | 1.07× | baseline | 4,535,664 B | 1,920 KiB | 148.9 ms |
| Heme WASM (wasmtime) | 5.151 ms | 0.143 ms | 4.987..5.477 ms | 1.09×* | WASM (in-proc) | 844 B | in-host | 1.5 ms |

#### `str_concat_argv` (runtime `argv[1]=10000`, 10,000 `concat` + `substring` + `==`, exit=31)

Allocation-heavy string concatenation, slicing, equality, and byte indexing. **Important caveat:** Heme uses a bump allocator that does not free intermediate strings during process execution (trading unbounded memory growth in long-running processes for fast allocation), whereas C (`malloc`/`free`), C++ (`std::string`), and Rust (`String`) reclaim memory every iteration.

| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| Heme direct ELF | 0.747 ms | 0.052 ms | 0.718..2.260 ms | 0.85× | WIN | 1,146 B | 256 KiB | 2.2 ms |
| Heme LLVM clang -O3 | 0.623 ms | 0.021 ms | 0.577..0.779 ms | 0.71× | WIN | 4,496 B | 384 KiB | 117.5 ms |
| C gcc -O3 | 0.881 ms | 0.057 ms | 0.843..1.138 ms | 1.00× | fastest baseline | 16,048 B | 1,152 KiB | 50.8 ms |
| C++ g++ -O3 | 1.722 ms | 0.043 ms | 1.662..1.859 ms | 1.95× | baseline | 17,072 B | 2,816 KiB | 258.6 ms |
| Rust rustc -O | 1.125 ms | 0.043 ms | 1.062..1.214 ms | 1.28× | baseline | 4,534,816 B | 1,920 KiB | 147.7 ms |
| Heme WASM (wasmtime) | 0.729 ms | 0.137 ms | 0.571..1.049 ms | 0.83×* | WASM (in-proc) | 784 B | in-host | 1.4 ms |

### 6. Compiler-Scale Build (`selfhost/wasm_driver.heme`)

Measures bootstrap compilation time and output size on the full self-hosted WASM compiler driver.

| backend | median compile time | output size |
|---|---:|---:|
| Heme direct ELF (`heme native`) | 42.8 ms | 207,619 B |
| Heme LLVM (`heme llvm`) | 4,753.5 ms | 236,880 B |
| Heme WASM (`heme compile`) | 32.5 ms | 126,975 B |

---

## Interpretation: Where Heme Wins and Where It Loses

### Real wins (with scope)
- **Startup latency, binary size, and baseline RSS (`exit42`):** Heme's static no-libc Linux binaries start in ~0.24 ms with 128 KiB RSS and 171 B (direct ELF) or 2.7 KB (LLVM), beating dynamically linked C/C++ (~0.63 ms, 14.3 KB stripped, 1,152 KiB RSS) and Rust (~0.85 ms, 332 KB stripped, 1,920 KiB RSS).
- **Compile speed (direct backends):** `heme native` (~2 ms on small programs, 42.8 ms on `selfhost/wasm_driver.heme`) and `heme compile` (~1.4 ms / 32.5 ms) are 20×–100× faster to compile than `gcc`, `g++`, `clang`, and `rustc`.
- **Heme LLVM on short-to-medium compute (`sum_argv`, `sieve_argv`, `str_scan_argv`):** Combining LLVM `-O3` optimization with Heme's 0.24 ms no-libc startup lets `heme llvm` beat C/C++/Rust on `sum_argv` (0.38×), `sieve_argv` (0.74×), and `str_scan_argv` (0.90×). On `sieve_argv` and `str_scan_argv`, lower startup accounts for ~0.4 ms of the margin.
- **Narrow specialization wins (`fib_static`, `fib_argv`, `str_concat_argv`):** `fib_static` benefits from compile-time partial evaluation; `fib_argv` benefits from automatic direct-mapped memoization of pure unary `i32 -> i32` recursion (a memory/time trade-off); `str_concat_argv` benefits from bump allocation without deallocation (a memory-retention trade-off).

### Real losses (what needs work)
- **Heme direct ELF on compute-bound workloads:** Without register allocation, loop optimization, or instruction scheduling, `heme native` loses every non-trivial compute benchmark (`tak_argv` 2.94×, `sum_argv` 40.41×, `lcg_mix_argv` 5.58×, `sieve_argv` 2.07×, `array_sum_argv` 2.85×, `str_scan_argv` 3.66×).
- **Unmemoized multi-argument recursion (`tak_argv`):** Even with LLVM `-O3`, Heme LLVM (4.185 ms) loses to `gcc -O3` (2.754 ms) and `g++ -O3` (2.779 ms) by 1.52× (though it beats `rustc -O` at 5.149 ms).
- **Non-reducible tight integer loops (`lcg_mix_argv`):** Heme LLVM (25.214 ms, matching `gcc -O3` at 25.746 ms and `g++ -O3` at 25.386 ms) loses 2.12× to `rustc 1.99.1 -O` (11.907 ms), which benefits from a newer LLVM backend than Ubuntu 22.04's `clang 14.0.0`.
- **Large memory-bandwidth arrays (`array_sum_argv`, 12 MB):** Heme LLVM (10.393 ms) slightly trails `rustc -O` (9.699 ms) and `gcc -O3` (9.901 ms) because `array(n, 0)` zero-initializes before the fill loop and bounds checks remain on indexing.
- **Heme LLVM compile time at scale:** Compiling `selfhost/wasm_driver.heme` through `heme llvm` takes 4.75 s (vs 42.8 ms for `heme native`) due to `clang -O3` optimizing the generated textual LLVM IR.
- **WASM limitations:** Bootstrap WASM does not apply scalar memoization (6.08 ms on `fib_argv`) and uses a fixed 2 MiB linear memory (preventing `array_sum_argv` at 12 MB).

## Historical Frontend/WASM Notes

- **Self-hosted WASM memoization (narrow before/after):** The Heme-written WASM backend (`selfhost/wasm_backend.heme`) applies direct-mapped scalar memoization to effect-free unary `i32 -> i32` functions, reducing its `fib(30)` smoke benchmark from ~8.9 ms to ~1.7 ms in `wasmtime`.
- **Self-hosted WASM constant folding:** Pure literal `i32` arithmetic, bitwise, shift, comparison, and boolean expressions fold at emission time while preserving runtime trap semantics for division/remainder by zero and signed overflow.
- **Self-hosted lexer memory footprint:** Lexing `selfhost/wasm_backend.heme` uses ~1.07 MB of bump-allocated heap after keyword/operator canonicalization (down from ~1.34 MB).

## Rules for Future Claims

Never claim “faster than C, C++, or Rust” generally. Always publish workload, input, machine, compiler versions and flags, repetitions, variance (IQR and min..max), binary size (including stripped baselines), peak RSS, compile time, and explicit losses alongside wins.
