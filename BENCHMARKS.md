# Heme benchmark baseline

Command:

```sh
cargo run --bin bench 9
```

Current baseline on this session's Linux VM, process creation included, 9 interleaved ABBA rounds after warmup. Lower `time vs Rust` is better for Heme; below `1.00×` means Heme was faster in this exact harness.

| workload | implementation | median process wall time | binary size | time vs Rust |
|---|---|---:|---:|---:|
| exit(42) | Heme direct x86-64 ELF | 0.187 ms | 165 B | 0.20× |
| exit(42) | Rust `rustc -O` | 0.913 ms | 4,530,616 B | 1.00× |
| fib(10) | Heme direct x86-64 ELF | 0.186 ms | 165 B | 0.20× |
| fib(10) | Rust `rustc -O` | 0.921 ms | 4,530,832 B | 1.00× |
| fib(25) | Heme direct x86-64 ELF | 0.200 ms | 165 B | 0.16× |
| fib(25) | Rust `rustc -O` | 1.234 ms | 4,530,832 B | 1.00× |
| fib(30) | Heme direct x86-64 ELF | 0.222 ms | 165 B | 0.05× |
| fib(30) | Rust `rustc -O` | 4.101 ms | 4,530,832 B | 1.00× |

## Systems comparison

Command:

```sh
python3 scripts/bench_systems.py
```

Current narrow recursive-fib comparison on this VM, 31 interleaved rounds after warmup:

| static-input implementation | median process wall time | binary size |
|---|---:|---:|
| Heme direct ELF | 0.225 ms | 165 B |
| C `gcc -O3` | 2.691 ms | 15,808 B |
| C++ `g++ -O3` | 2.668 ms | 15,816 B |
| Rust `rustc -O` | 3.851 ms | 4,530,760 B |

| argv-input implementation | median process wall time | binary size |
|---|---:|---:|
| Heme direct ELF | 3.725 ms | 557 B |
| C `gcc -O3` | 2.505 ms | 15,992 B |
| C++ `g++ -O3` | 2.534 ms | 16,000 B |
| Rust `rustc -O` | 4.069 ms | 4,534,264 B |

## Interpretation

The static-input rows measure aggressive compile-time optimization as well as runtime code. Heme now wins those rows because the native bootstrap performs memoized partial evaluation of pure scalar calls with literal arguments and then removes unreachable functions; `fib(30)` is reduced to a constant exit in a 165-byte executable. This is a legitimate optimization for a fixed literal input, but it does not prove dynamic compute superiority.

The argv-input rows prevent that particular fold by making `n` runtime input. There Heme's frameless emission plus linear-tail-recursion reassociation beats `rustc -O` in this harness, but still loses to GCC/G++ `-O3`, whose recursive inlining is currently better. That dynamic GCC gap is the next measurable backend-performance target.

The binary-size gap is real but partly an apples/oranges artifact: the Rust binary is an unstripped dynamically linked executable with standard runtime code, while the Heme executable is a minimal static ELF with no libc. Future benchmarks should also compare stripped/static binaries and pure compute time separately from process startup.

These results do **not** support a general “Heme is faster than C, C++, and Rust” claim. They support narrower claims: Heme's tiny static executables dominate startup/static-folded cases here, dynamic recursive fib beats this particular Rust build, and dynamic recursive fib still loses to this particular GCC/G++ build.

## Rules for future claims

Never claim “faster than C, C++, or Rust” generally. Publish workload, input, machine, compiler flags, harness hash, repetitions, variance, binary size, memory use, and losses. A win counts only when it is reproducible against a well-optimized C, C++, or Rust baseline.
