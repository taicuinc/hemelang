# Heme

Heme is a greenfield agent-native systems programming language inspired by [Blood](https://blood-lang.org/) and [Bend](https://bend-lang.org/).

Heme is a **real compiled language**, not a wrapper, macro layer, DSL, or transpiler. The compiler has its own lexer, parser, type checker, intermediate representation decisions, direct WebAssembly bytecode emitter, and direct x86-64 machine-code/ELF emitter.

The current compiler is a temporary Rust bootstrap. It exists only because a first compiler must execute before Heme can compile itself; it is not the language definition and does not translate Heme into Rust. The roadmap is explicit: replace the bootstrap with a self-hosted Heme compiler as soon as the core language can express it. See [SELF_HOSTING.md](SELF_HOSTING.md).

## Current executable prototype

Implemented in `src/`:

- handwritten bootstrap lexer/parser/type checker plus the first self-hosted lexer written in Heme;
- `i32`, `i64`, `bool`, static `str`, arrays/slices, tuples, records, recursive enums, opaque foreign `ptr`, `unit`;
- functions, recursion, mutable locals, assignment, `while`, `break`, `continue`, `if/else`, arithmetic/comparison/logical/bitwise/shift operators;
- canonical sorted/deduplicated effect annotations checked as part of function signatures, including primitive `console`/`fs`/`args`/`env`/`entropy`/`pipe`/`process` capabilities and the foreign-boundary `ffi` effect;
- explicit C foreign-function declarations with scalar integer, opaque pointer, and string-argument interop through the LLVM backend;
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

## Pure-Heme CLI tools

The `examples/` directory contains command-line tools implemented in Heme itself, not host-language wrappers: `hgrep` (parallel fixed-string grep), `hfd` (parallel find with a pure-Heme regex/glob matcher), `hdu` (parallel disk usage), `hawk` (integer-field awk benchmark subset), and `hjq` (select/projection jq benchmark subset). Install them with:

```sh
scripts/install_cli_tools.sh
# or install elsewhere / choose the direct-native backend
PREFIX=/opt/heme-tools HEME_BACKEND=native scripts/install_cli_tools.sh
```

The installer builds the temporary Rust bootstrap compiler, compiles each `.heme` tool to a standalone executable, and installs `hgrep`, `hfd`, `hdu`, `hawk`, and `hjq` atomically in `$PREFIX` (default `~/.local/bin`). The default `best` mode uses the fastest validated Heme backend per tool; `HEME_BACKEND=llvm` or `HEME_BACKEND=native` forces one backend for all tools. The tools are useful benchmark implementations with explicit feature subsets; they are not yet drop-in replacements for the complete POSIX/GNU, jq, or awk surfaces. Reproduce correctness-gated comparisons against Blood and system tools with:

```sh
python3 scripts/bench_cli_tools.py --rounds 5
```

### Machine-artifact slot layout v1

Direct-native emission places each function body in a fixed-capacity executable slot after `_start`, in final lowered module order. The first slot starts immediately after the fixed 43-byte `_start` trampoline; slots are contiguous, are never reordered, and have capacity `max(16, align_up(used_bytes + 8, 16))`; every unused slack byte is deterministic `0xCC` (`int3`) trap padding. This guarantees 8–23 slack bytes per function while keeping padding overhead below 24 bytes per function. Equal-length machine-code patches therefore preserve every function offset, capacity boundary, relative-call target, digest input, and observer range identity. Byte editing is intentionally not implemented yet.

`heme artifact observe` reports `slotted`, `capacity_bytes`, `used_bytes`, `slack_bytes`, trap-padding statistics, source spans, effects, and source/backend provenance from embedded metadata or the sidecar manifest. For a slotted function, the range digest covers the exact fixed-capacity slot including trap padding; `def_hash` remains the source-level function identity.

## C FFI slice (LLVM backend)

Foreign functions are explicit declarations, not inferred imports:

```heme
foreign "C" fn heme_add(a: i32, b: i32) -> i32;
foreign "C" fn heme_strlen64(text: str) -> i64;
foreign "C" fn heme_cell_ptr() -> ptr;
foreign "C" fn heme_read_cell(p: ptr) -> i32;

fn main() -> i32 with ffi {
  let cell = heme_cell_ptr();
  heme_add(heme_read_cell(cell), i32(heme_strlen64("abcd")))
}
```

Compile and link explicit objects or archives with the LLVM backend:

```sh
clang -O2 -ffreestanding -fno-builtin -c fixture.c -o fixture.o
ar rcs libfixture.a fixture.o
./target/debug/heme llvm program.heme -o program --link libfixture.a
./program
```

Current constraints, deliberately small and explicit:

- only the x86-64 System V C ABI through `heme llvm`; direct-native, core WASM, and component emission reject foreign declarations with explicit unsupported-backend errors, and opaque `ptr` values cannot cross WIT/component boundaries;
- the foreign symbol is exactly the Heme declaration name; symbol renaming is not implemented;
- parameter types are `i32` (`int32_t`/32-bit `int` ABI), `i64` (`int64_t`/64-bit integer ABI), `ptr` (opaque `void*`), and `str` (marshaled to a temporary NUL-terminated `char*`);
- return types are `i32`, `i64`, `ptr`, and `unit` (`void`); bool, floats, structs, varargs, arrays/slices, and foreign string returns are not yet supported;
- calling any foreign function requires the caller to declare `with ffi`; `ffi` is an audit/capability boundary, not a sandbox or proof that foreign code is safe;
- Heme strings containing embedded NUL bytes trap before the call rather than being silently truncated;
- foreign code must not free Heme memory and must not retain a `str` pointer after the call returns; the allocator may reuse temporary memory after heap-scoped functions. Until foreign memory/no-capture contracts exist, functions that directly or indirectly call foreign code are conservatively excluded from heap-scope reset;
- foreign `unit`/`void` returns are supported as expression statements and as returns from `unit` Heme functions; binding or otherwise storing a unit value is rejected explicitly because the LLVM backend does not yet have a first-class unit representation;
- `ptr` is opaque in Heme: no arithmetic, comparison, dereference, provenance, lifetime, or null literal is currently exposed;
- foreign declarations may not capture intrinsic/host names such as `i32`, `i64`, `len`, `array`, `concat`, `substring`, `byte_string`, `bytepack`, `tuple`, `print`, or the `sys_*` primitives, and the LLVM backend rejects foreign symbols colliding with generated/runtime names such as `heme_user_main`, `heme_rt_malloc`, `heme_<user-function>`, `_start`, `abort`, `memcpy`, `memset`, or `memmove` before invoking clang;
- Heme provides global freestanding `memcpy`/`memset`/`memmove` implementations in every LLVM-generated object because LLVM lowering can introduce references to them even when source code never names them. Foreign objects may reference these symbols, but must not define strong symbols with those names; duplicate foreign definitions are outside Heme's declaration-time collision detection and will be rejected by the linker. Other standard or compiler-runtime symbols must still be supplied by the foreign objects/archives;
- linking stays `-nostdlib -static`; foreign objects must be freestanding or bring compatible object/archive implementations of any symbols they need. Heme is not linking libc for the foreign code;
- SQLite codebase ingestion and semantic merge currently reject whole modules containing foreign declarations rather than silently dropping them or omitting them from content identity;
- the self-hosted parser/typechecker do not yet implement FFI parity and explicitly reject `foreign` declarations, `ptr` types, and `ffi` effects instead of accidentally diverging.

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
