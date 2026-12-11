# Heme benchmark baseline

Command:

```sh
cargo run --bin bench 9
```

Current baseline on this session's Linux VM, process creation included, 9 interleaved ABBA rounds after warmup. Lower `time vs Rust` is better for Heme; below `1.00×` means Heme was faster in this exact harness.

| workload | implementation | median process wall time | binary size | time vs Rust |
|---|---|---:|---:|---:|
| exit(42) | Heme direct x86-64 ELF | 0.161 ms | 155 B | 0.18× |
| exit(42) | Rust `rustc -O` | 0.892 ms | 4,530,616 B | 1.00× |
| fib(10) | Heme direct x86-64 ELF | 0.160 ms | 249 B | 0.18× |
| fib(10) | Rust `rustc -O` | 0.883 ms | 4,530,832 B | 1.00× |
| fib(25) | Heme direct x86-64 ELF | 0.732 ms | 249 B | 0.62× |
| fib(25) | Rust `rustc -O` | 1.172 ms | 4,530,832 B | 1.00× |
| fib(30) | Heme direct x86-64 ELF | 6.497 ms | 249 B | 1.61× |
| fib(30) | Rust `rustc -O` | 4.039 ms | 4,530,832 B | 1.00× |

## Interpretation

These results support one narrow, real win: Heme's tiny static executables beat the compared Rust executables on startup-dominated and small recursive workloads in this harness. Heme is roughly 1.6× faster than Rust at `fib(25)` here and roughly 5.5× faster on `fib(10)`/process-startup-dominated cases.

They do **not** support a general “Heme is faster than Rust” claim. At `fib(30)`, LLVM's optimized recursion wins and Heme is about 1.61× slower. The remaining compute-performance gap is exactly the compiler-backend work that must be measured and closed.

The binary-size gap is real but partly an apples/oranges artifact: the Rust binary is an unstripped dynamically linked executable with standard runtime code, while the Heme executable is a minimal static ELF with no libc. Future benchmarks should also compare stripped/static Rust binaries and pure compute time separately from process startup.

## Rules for future claims

Never claim “faster than Rust” generally. Publish workload, input, machine, compiler flags, harness hash, repetitions, variance, binary size, memory use, and losses. A win counts only when it is reproducible against a well-optimized Rust baseline.
