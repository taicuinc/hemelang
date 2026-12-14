# Heme

Heme is a greenfield agent-native systems programming language inspired by [Blood](https://blood-lang.org/) and [Bend](https://bend-lang.org/).

Heme is a **real compiled language**, not a wrapper, macro layer, DSL, or transpiler. The compiler has its own lexer, parser, type checker, intermediate representation decisions, direct WebAssembly bytecode emitter, and direct x86-64 machine-code/ELF emitter.

The current compiler is a temporary Rust bootstrap. It exists only because a first compiler must execute before Heme can compile itself; it is not the language definition and does not translate Heme into Rust. The roadmap is explicit: replace the bootstrap with a self-hosted Heme compiler as soon as the core language can express it. See [SELF_HOSTING.md](SELF_HOSTING.md).

## Current executable prototype

Implemented in `src/`:

- handwritten bootstrap lexer/parser/type checker plus the first self-hosted lexer written in Heme;
- `i32`, `i64`, `bool`, static `str`, arrays/slices, tuples, records, recursive enums, `unit`;
- functions, recursion, mutable locals, assignment, `while`, `break`, `continue`, `if/else`, arithmetic/comparison/logical/bitwise/shift operators;
- canonical sorted/deduplicated effect annotations checked as part of function signatures, including primitive `console`/`fs`/`args`/`env`/`entropy` capabilities;
- direct WebAssembly binary emission, WIT capability-interface generation, and a validated component-model encoder for scalar and wasm32 byte-list canonical-ABI boundaries;
- direct static x86-64 Linux ELF machine-code emission without libc, assembler text, C, or another language intermediate;
- SQLite content-addressed definition store;
- zero-copy worktree metadata;
- semantic three-way merge across imports, enums (including independent variant additions), functions, and simple independent statement edits.

Read [LANGUAGE_SPEC.md](LANGUAGE_SPEC.md) for the target design: effects, proofs, quantities, metaprogramming, semantic merging, zero-cost worktrees, WASM components, parallelism, and benchmark discipline. Read [BENCHMARKS.md](BENCHMARKS.md) for the current honest Rust comparison baseline.

## Build and run

```sh
cd heme-lang
cargo build

# Type-check
./target/debug/heme check examples/fib.heme

# Compile directly to WebAssembly bytecode (wasm32 is the default; wasm64 is opt-in memory64)
./target/debug/heme compile examples/fib.heme -o fib.wasm
./target/debug/heme compile examples/fib.heme -o fib64.wasm --target wasm64

# Emit WIT and a WebAssembly component for supported canonical-ABI boundaries
./target/debug/heme wit examples/fib.heme -o fib.wit
./target/debug/heme component examples/fib.heme -o fib.component.wasm

# Compile directly to a native static x86-64 Linux ELF executable
./target/debug/heme native examples/fib.heme -o fib-native
./fib-native
echo $?
# => 55

# Run tests
cargo test
```

The resulting native executable is not a Heme bytecode interpreter or wrapper binary. It contains x86-64 machine code emitted by the Heme compiler and exits through the Linux syscall interface directly.

### Machine-artifact slot layout v1

Direct-native emission places each function body in a fixed-capacity executable slot after `_start`, in final lowered module order. The first slot starts immediately after the fixed 43-byte `_start` trampoline; slots are contiguous, are never reordered, and have capacity `max(16, align_up(used_bytes + 8, 16))`; every unused slack byte is deterministic `0xCC` (`int3`) trap padding. This guarantees 8–23 slack bytes per function while keeping padding overhead below 24 bytes per function. Equal-length machine-code patches therefore preserve every function offset, capacity boundary, relative-call target, digest input, and observer range identity. Byte editing is intentionally not implemented yet.

`heme artifact observe` reports `slotted`, `capacity_bytes`, `used_bytes`, `slack_bytes`, trap-padding statistics, source spans, effects, and source/backend provenance from embedded metadata or the sidecar manifest. For a slotted function, the range digest covers the exact fixed-capacity slot including trap padding; `def_hash` remains the source-level function identity.

## Codebase database prototype

```sh
./target/debug/heme ingest examples/fib.heme --db .heme/codebase.db
./target/debug/heme worktree create experiment --parent main --db .heme/codebase.db
./target/debug/heme worktree list --db .heme/codebase.db
```

## Repository layout

- `src/compiler.rs` — lexer, parser, type checker, canonical AST, direct WASM emitter
- `src/native.rs` — direct x86-64 Linux ELF machine-code emitter
- `src/codebase.rs` — SQLite content-addressed definitions with typed dependency/effect edges, worktrees, semantic merge prototype
- `src/component.rs` — WIT generation and component-model/canonical-ABI encoding
- `src/main.rs` — command-line interface
- `examples/` — Heme examples
- `selfhost/` — compiler components being rewritten in Heme: lexer, parser, type/effect checker, initial native/LLVM backends, and stage1 drivers
- `tests/` — Rust integration tests for WASM/native/codebase/self-hosting behavior
- `LANGUAGE_SPEC.md` — target language specification

## Honest status

This is an early compiler seed, not the full language. The component-model slice is real but intentionally scoped: WIT generation covers scalar, byte-string (`list<u8>`), list, tuple, record, and nonrecursive variant boundaries plus the host capability interfaces, while binary component encoding currently lifts/exports and lowers/imports scalar `i32`/`i64`/`bool` signatures plus Heme `str` as raw `list<u8>` bytes on wasm32. Composite canonical-ABI glue, memory-passed parameter tuples beyond the flat-parameter limit, and byte-list glue for memory64/wasm64 remain explicit unsupported errors rather than emitted approximations; the wasm32 byte-list runtime uses canonical linear memory and `realloc` with a bump-only allocator; memory is never reclaimed and no canonical post-return cleanup is emitted. The direct compilation pipeline is real and tested. Exact-width wrapping `i32` arithmetic, signed `i64` values and conversions, homogeneous fixed-size arrays of any value type, allocated mutable `[mut T]` slices via `array(len, initial)`, read-only `[T]` slices, `len`, length-prefixed strings with byte indexing, deep equality, `concat`, `byte_string`, and bounds-checked `substring`, heterogeneous nested structural tuples, order-normalized structural records, recursive nominal enums with exhaustive pattern matching, relative file imports with cycle detection, direct WASM memory, direct native heap memory, and typed native `fs` file read/write capabilities with trapping legacy error behavior, typed `args` process-argument access, binary packing through `bytepack`, and a non-trapping typed Linux syscall layer covering `statx`, `openat2`, directory mutation/enumeration, file synchronization/truncation, `getrandom`, `envp`, `auxv`, pipe/fd duplication, and exact `fork`/`execve`/`wait4` process primitives now work. The first self-hosted compiler components are underway: `selfhost/lexer.heme` tokenizes Heme source, and `selfhost/parser.heme` builds a recursive typed AST for modules, imports, enum declarations, composite types, functions, statements, expressions, arrays, records, tuples, enum construction, indexing/fields, and pattern matching. `selfhost/typecheck.heme` implements structural type equality/compatibility, lexical environments, function signatures, primitive `console`/`fs`/`pipe`/`process`/`env`/`entropy` capabilities, recursive module loading, arrays/records/tuples/enums, exhaustive matching, loops, returns, and mutation checks. The parser already parses all checked-in examples plus the self-hosted compiler sources; the type checker accepts those same inputs and rejects negative type/effect fixtures. `selfhost/backend.heme` and `selfhost/compiler_driver.heme` form the first end-to-end Heme-written backend path: the bootstrap compiles the driver once, then that native `heme-stage1` binary parses, type-checks, and emits static x86-64 ELFs for scalar expressions, strings, arrays, tuples, records, recursive enums/matching, process/file primitives, short-circuiting, forward/mutual calls, loop control, variables, loops, multi-argument calls, and recursive functions. These components compile to validating WASM and executable native ELFs through the bootstrap compiler. The native backend now also performs frameless leaf/simple-function emission, linear-tail-recursion reassociation and direct-mapped runtime memoization for qualifying pure integer recurrences, memoized partial evaluation of pure scalar calls with literal arguments, and unreachable-function removal. A separate Heme-written LLVM emitter now compiles scalar/string/composite-array/tuple/record/enum control-flow, byte packing, and primitive I/O programs to textual LLVM IR validated through clang; every checked-in example compiles through it, and compiler-scale lexer/parser/typechecker smoke binaries execute correctly; it can also compile the complete Heme-written native/WASM compiler drivers, which then compile a simple program to working native and WASM outputs. Full effects, proofs, dependent/refinement types, ownership/freeing, generalized patterns, string formatting utilities, metaprogramming, parallel runtime, GPU, full WASI, deeper optimization, complete semantic merge, and full compiler self-hosting are still ahead.
