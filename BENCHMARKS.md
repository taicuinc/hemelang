# Heme benchmark baseline

Command:

```sh
cargo run --bin bench 9
```

Current baseline on this session's Linux VM, process creation included, 9 interleaved ABBA rounds after warmup. Lower `time vs Rust` is better for Heme; below `1.00×` means Heme was faster in this exact harness.

| workload | implementation | median process wall time | binary size | time vs Rust |
|---|---|---:|---:|---:|
| exit(42) | Heme direct x86-64 ELF | 0.188 ms | 171 B | 0.21× |
| exit(42) | Rust `rustc -O` | 0.916 ms | 4,530,616 B | 1.00× |
| fib(10) | Heme direct x86-64 ELF | 0.187 ms | 171 B | 0.20× |
| fib(10) | Rust `rustc -O` | 0.915 ms | 4,530,832 B | 1.00× |
| fib(25) | Heme direct x86-64 ELF | 0.185 ms | 171 B | 0.15× |
| fib(25) | Rust `rustc -O` | 1.238 ms | 4,530,832 B | 1.00× |
| fib(30) | Heme direct x86-64 ELF | 0.203 ms | 171 B | 0.05× |
| fib(30) | Rust `rustc -O` | 4.066 ms | 4,530,832 B | 1.00× |

## Systems comparison

Command:

```sh
python3 scripts/bench_systems.py
```

Current narrow recursive-fib comparison on this VM, 31 interleaved rounds after warmup:

| static-input implementation | median process wall time | binary size |
|---|---:|---:|
| Heme direct ELF | 0.217 ms | 171 B |
| C `gcc -O3` | 2.739 ms | 15,808 B |
| C++ `g++ -O3` | 2.715 ms | 15,816 B |
| Rust `rustc -O` | 3.845 ms | 4,530,760 B |

| argv-input implementation | median process wall time | binary size |
|---|---:|---:|
| Heme direct ELF | 0.232 ms | 632 B |
| C `gcc -O3` | 2.506 ms | 15,992 B |
| C++ `g++ -O3` | 2.509 ms | 16,000 B |
| Rust `rustc -O` | 4.071 ms | 4,534,264 B |


## Heme-written WASM backend memoization

Narrow recursive `fib(30)` smoke benchmark on this VM, using the Python wasmtime harness and including module instantiation in each iteration:

| WASM backend | median wall time | result |
|---|---:|---:|
| before scalar memoization | about 8.9 ms | 832040 |
| direct-mapped scalar memoization | about 1.7 ms | 832040 |

This is a backend before/after measurement, not a comparison against Rust/C/C++. The optimization applies only to effect-free unary `i32 -> i32` functions and uses a fixed collision-prone memory table, so it is a memory/time trade-off rather than a general proof of superiority.

## WASM constant folding

The Heme-written WASM backend constant-folds nested pure literal `i32` arithmetic, unary operators, bitwise, shift, comparison, and constant boolean expressions during code emission. Constant-foldable `if` conditions emit only the selected branch, so dead constant branches do not generate WASM instructions. Division and remainder folding preserve runtime trap semantics by refusing to fold zero divisors and the signed-overflow edge case. Example: `(2 + 3) * 4 + (20 / 5) - (7 % 3)` is emitted as the single constant `23`. This is a local scalar optimization only; it is not interprocedural partial evaluation.

## Lexer memory footprint

Lexing `selfhost/wasm_backend.heme` in the self-hosted WASM lexer uses about 1.07 MB of bump-allocated heap after canonical keyword/operator token text, versus about 1.34 MB before fixed-token canonicalization and identifier interning with per-token dynamically copied text. This is a narrow frontend memory measurement, not a runtime performance claim.

## LLVM backend scalar baseline

The bootstrap compiler now has a real LLVM IR backend for scalar integer/boolean functions, length-prefixed strings, direct calls, `if`, locals, mutation, `while` control flow, console output, and process arguments. It emits textual LLVM IR plus a small LLVM-IR runtime and uses `clang -O3` only as the machine-code linker/assembler for that backend. On this VM, narrow recursive `fib(30)` process benchmarks produced:

| implementation | median process wall time | binary size |
|---|---:|---:|
static input:

| implementation | median process wall time | binary size |
|---|---:|---:|
| Heme direct x86-64 ELF | 0.236 ms | 171 B |
| Heme LLVM IR + clang -O3 | 0.211 ms | 1,824 B |
| C gcc -O3 | 2.743 ms | 15,808 B |
| C++ g++ -O3 | 2.731 ms | 15,816 B |
| Rust rustc -O | 3.953 ms | 4,530,760 B |

argv input:

| implementation | median process wall time | binary size |
|---|---:|---:|
| Heme direct x86-64 ELF | 0.228 ms | 632 B |
| Heme LLVM IR + clang -O3 | 0.229 ms | 2,832 B |
| C gcc -O3 | 2.582 ms | 15,992 B |
| C++ g++ -O3 | 2.540 ms | 16,000 B |
| Rust rustc -O | 4.148 ms | 4,534,264 B |

This shows the LLVM backend now wins this narrow recursive-fib benchmark against all three compared optimizing compilers because it applies direct-mapped memoization to effect-free unary recursive `i32 -> i32` functions. The LLVM backend now uses a no-libc static Linux runtime (direct syscalls, bump allocation, custom `_start`) and nearly matches the direct ELF backend while retaining LLVM optimization. This is a memory/time trade-off for qualifying scalar recursive workloads, not a general superiority proof.

## LLVM compute workloads

Command:

```sh
python3 scripts/bench_llvm_compute.py
```

Current narrow runtime-input measurements on this VM, 9 interleaved rounds after warmup. Process creation is included. The sum workload accumulates modulo 32 bits without relying on signed-overflow undefined behavior in the C/C++/Rust baselines.

| sum(0..20,000,000) implementation | median process wall time | binary size |
|---|---:|---:|
| Heme LLVM clang -O3 | 0.214 ms | 3,744 B |
| C gcc -O3 | 3.785 ms | 15,960 B |
| C++ g++ -O3 | 3.748 ms | 15,960 B |
| Rust rustc -O | 0.745 ms | 4,533,744 B |

| array fill/sum(3,000,000) implementation | median process wall time | binary size |
|---|---:|---:|
| Heme LLVM clang -O3 | 7.815 ms | 4,480 B |
| C gcc -O3 | 8.135 ms | 16,008 B |
| C++ g++ -O3 | 8.086 ms | 16,008 B |
| Rust rustc -O | 8.093 ms | 4,533,944 B |

The sum row shows LLVM's scalar-loop optimization plus Heme's low-startup no-libc runtime. The array row is mostly memory-bandwidth/allocation work and is effectively a tie with a small Heme advantage in this harness. Neither row is a universal superiority proof.

## LLVM compiler-scale validation

The LLVM backend is no longer limited to small examples: it compiles the complete Heme-written `selfhost/wasm_driver.heme` into a 229 KB static no-libc executable. That LLVM-compiled compiler then compiles `fn main() -> i32 { 42 }` into a validating 354-byte WASM module returning `42`. This is a correctness/self-hosting milestone, not a benchmark of compiler throughput.

## Interpretation

The static-input rows measure aggressive compile-time optimization as well as runtime code. Heme now wins those rows because the native bootstrap performs memoized partial evaluation of pure scalar calls with literal arguments and then removes unreachable functions; `fib(30)` is reduced to a constant exit in a 165-byte executable. This is a legitimate optimization for a fixed literal input, but it does not prove dynamic compute superiority.

The argv-input rows prevent that particular fold by making `n` runtime input. There Heme's frameless emission, linear-tail-recursion reassociation, and direct-mapped memoization of qualifying pure scalar recurrences beat all three compared optimizing compilers in this narrow harness. The memo table is fixed-size and collision-based, so this is a memory/time trade-off rather than a free win; it applies only to qualifying pure scalar recurrence shapes, not arbitrary code.

The binary-size gap is real but partly an apples/oranges artifact: the Rust binary is an unstripped dynamically linked executable with standard runtime code, while the Heme executable is a minimal static ELF with no libc. Future benchmarks should also compare stripped/static binaries and pure compute time separately from process startup.

These results do **not** support a general “Heme is faster than C, C++, and Rust” claim. They support narrower claims: Heme's tiny static executables dominate startup/static-folded cases here, and this particular dynamic recursive fib workload is faster after linear-recurrence reassociation plus memoization. Arbitrary dynamic compute still needs broader benchmarks and backend optimization.

## Rules for future claims

Never claim “faster than C, C++, or Rust” generally. Publish workload, input, machine, compiler flags, harness hash, repetitions, variance, binary size, memory use, and losses. A win counts only when it is reproducible against a well-optimized C, C++, or Rust baseline.
