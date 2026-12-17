# Heme self-hosting

The Rust bootstrap in `src/` builds compiler drivers written in Heme. The front end, typed IR and individual backends are at different stages of coverage. The Heme-written LLVM driver can compile itself on supported hosts.

## Run the fixed-point check

```sh
scripts/bootstrap_selfhost.sh
# Also exercise x86-64 on an Apple Silicon Mac with Rosetta
scripts/bootstrap_selfhost.sh macos-x86_64
```

The script builds the Rust bootstrap in release mode unless `HEME_BIN` names an existing compiler. It compiles `selfhost/llvm_driver.heme` to a host executable, uses that driver to emit its own LLVM text, links it with Clang, and runs the rebuilt driver on the same source. It compares the two LLVM files byte for byte. On macOS it also compares their Linux LLVM output. The final step builds and executes tests of iteration, enums, layout, hexadecimal literals, both `f32` and `f64` arithmetic, division, unit values and process parallelism. Each program must exit 42.

```sh
target/release/heme build selfhost/llvm_driver.heme --backend llvm -o ./stage1
./stage1 examples/fib.heme fib.ll --target macos-arm64
clang -O3 -Wno-override-module -arch arm64 fib.ll -o fib
```

The driver accepts `macos-arm64`, `macos-x86_64` and `linux-x86_64`. Omitting `--target` keeps the original Linux default of this specific driver. For Linux, link the emitted IR with `clang -O3 -nostdlib -static`. Darwin uses libSystem and the [compiler runtime](selfhost/llvm_darwin.heme). Direct Heme-written native emission in `compiler_driver.heme` continues to produce x86‑64 Linux ELF.

The comparison checks reproducible generated text for this driver. Broader bootstrap replacement still depends on matching diagnostics, foreign declarations, host primitives, artifacts, tooling and optimizer coverage. The earlier design stages and engineering notes below describe the path to that goal.

## Bootstrap rules

1. Heme is never lowered into Rust/C/Python/JavaScript source.
2. The bootstrap compiler directly emits WASM bytecode and native machine code.
3. Every bootstrap feature must move toward self-hosting; no convenience feature that makes the bootstrap harder to delete.
4. The Rust implementation is deleted as a required dependency once the Heme compiler compiles itself reproducibly.

## Stages

### Stage 0 — current direct bootstrap

Status: implemented.

- Rust-hosted lexer/parser/type checker;
- direct WASM emitter;
- direct x86-64 ELF emitter;
- direct native executables without libc;
- SQLite content-addressed codebase prototype.

### Stage 1 — self-hosting language subset

Status: mostly implemented in bootstrap form.

Implemented enough for the first compiler components:

- exact-width `i32`, signed `i64`, and conversions (`u8`/`usize` are still missing);
- homogeneous arrays, slices, strings/byte strings, indexing, length, concatenation, equality, and substring extraction;
- heap allocation through a deliberately simple bump arena backed by a 1 GiB zero-fill virtual-memory reservation in direct native executables (ownership/freeing intrinsics are still missing);
- structural tuples/records, recursive nominal enums, and exhaustive pattern matching;
- relative modules/imports with self-hosted import-cycle detection and shared-module caching;
- file and console IO as typed primitive capabilities;
- integer formatting written in Heme itself;
- direct branching and recursion suitable for compiler control flow.

### Stage 2 — compiler written in Heme

Status: started.

- `selfhost/lexer.heme` implements the Heme lexer in Heme, including keywords, fixed-width integer tokens, strings/escapes, comments, operators, and structured token/result enums. It is compiled by the bootstrap into validated WASM and a native ELF test executable.
- `selfhost/span.heme` defines `Span`, `OriginTable`, `OriginEntry`, and `format_diagnostic`, tracking source files, byte spans, line/column lookup, and macro/specialization expansion chains.
- `selfhost/parser.heme` now parses the current executable language into a recursive typed AST written in Heme: modules, imports, enum declarations, composite types, functions, precedence-aware expressions, arrays, records, tuples, indexing/field access, enum construction, pattern matching, loops, mutable bindings, assignments, returns, parameters, and effects, recording source `Span`s on structured AST nodes and attaching a module `OriginTable`. Its regression fixture parses all checked-in examples plus `selfhost/lexer.heme` and `selfhost/parser.heme` itself.
- `selfhost/typecheck.heme` implements the first Heme-written type/effect checker: structural type equality and slice compatibility, lexical scoping through persistent environments, function calls and signatures, canonical sorted/deduplicated primitive `console`/`fs`/`args` capabilities, recursive module loading with an import-depth guard and shared `OriginTable`, arrays/slices, tuples, records, enum construction, exhaustive matching, mutation rules, loops, returns, and control-flow validation, emitting `file:line:col` and expansion-chain diagnostics via `format_diagnostic`. It accepts all checked-in examples plus the self-hosted lexer/span/parser/type checker/comptime evaluator and rejects negative type/effect fixtures.
- `selfhost/comptime.heme` implements Phase 1 metaprogramming in `selfhost/pipeline.heme`: pure, deterministic, fuel-bounded evaluation of module-level `const` declarations (with dependency resolution and cycle detection) and `comptime { ... }` blocks, covering scalars, strings, arrays, tuples, records, enums, pure user function calls, and exact wrapping `i32`/`i64` arithmetic, lowering results to concrete AST nodes while recording `OriginComptime` entries in the module `OriginTable`.
- The self-hosted lexer uses a dynamically growing token buffer rather than quadratic token-vector appends. Native executables now reserve a larger bootstrap arena so these compiler-sized workloads can run before ownership/freeing exists.
- `selfhost/backend.heme` implements an amortized binary byte buffer, little-endian ELF64/program-header emission, and direct x86-64 machine-code emission written in Heme. It now supports scalar integer/bool expressions, arithmetic/bitwise/comparison operators, `if` expressions, immutable and mutable local bindings, assignments, plain `while` loops, direct user-function calls with up to six arguments, recursion, runtime string literals/indexing/equality/`concat`/`substring`/`byte_string`/`print`, uniform eight-byte array elements with literals/allocation/indexing/mutation, self-describing record construction/field access, tuples, hash-tagged enum construction plus recursive payload matching, stack-frame size patching, and entry-point relocation. The recursive enum/tree example now compiles end to end through `heme-stage1`. It now also supports primitive `args`/`fs` capabilities (`arg_count`, `arg`, `read_file`, `write_file`), `bytepack`, short-circuit `&&`/`||`, multi-statement `if` branches, loop `break`/`continue`, import loading, forward/mutual calls through a jump table, and enough `i64` scaffolding for compiler dataflow. `heme-stage1` now compiles `selfhost/compiler_driver.heme` into a behaviorally correct `stage2`; `stage2` recompiles the same compiler into a byte-identical `stage3`, and the regression suite verifies that compiler-generation fixed point plus execution of a stage3-compiled program. This is real self-hosting for the implemented compiler subset. Remaining correctness gaps are precise return/match control-flow metadata in mixed-value/Never cases, nested-loop-accurate control patching, and replacing remaining heuristic expression-type recovery with a typed backend IR. It also memoizes eligible pure unary scalar functions in a direct-mapped runtime cache.
- `selfhost/compiler_driver.heme` is the first Heme-written compiler driver. It uses `args` and `fs`, parses and type-checks source through the Heme-written frontend, writes the emitted ELF through `bytepack`/`write_file`, and has regression tests proving emitted executables handle arithmetic, variables, multi-argument calls, recursive fib, and loops.
- `selfhost/tir.heme` is the typed-IR (TIR) skeleton (milestone T0): a hash-consed `TypeTable` with fixed primitive ids and canonical record field order, nominal enum declarations with dense declaration-order tags, the per-target `LayoutInfo` table for wasm32 and x86-64 (bool is `i1` in registers and 4 bytes in memory, enum tag at 0 and payload at 8, naturally aligned tuple/record fields after a 4-byte header, array stride 4 for `i32`/`bool` and 8 otherwise), and a stable `tir_dump`. `selfhost/tir_test.heme` checks interning/deduplication and compares both targets against layout goldens in `selfhost/testdata/`; it runs through the bootstrap, `heme-stage1`, and the Heme-written LLVM emitter. No backend consumes TIR yet.
- `selfhost/elab.heme` is the T1/T2 elaborator. `elaborate_module(module, target)` runs `check_module` first, so diagnostics stay the same. It then lowers every function body to TIR expression/statement/block arenas: literals, locals (`LocalId`), unary/binary operators with opcodes resolved by type (`AddI64`, `EqBool`, explicit `KStrEq`, short-circuit `KAndThen`/`KOrElse`), user calls (`FuncId`), intrinsics, `if`, `while`/`break`/`continue` (`loop_id`), `let`, assignment, `return`, and explicit `KCoerce` for slice coercions. `elab_check_module` is elaborate + discard. T2 adds the data layer: array literals (`KArrayLit`) and `array(n, x)` (`KArrayNew`), indexing (`KIndex`; a `str` index is a byte load), tuples and records as `KAggregate` with fields in canonical (sorted) order plus the source evaluation `order`, `KProject` for `.N`/`.field`, `KVariant` with the tag as the declaration index, `KMatch` with exactly one arm per tag in tag order (payload bindings are `bind` locals), and `TStore` for index assignment. `elab_verify` checks every node's types, coercions, aggregate/projection shapes, and that match arms are exhaustive, unique and tag-ordered, and `elab_dump` prints one stable line per node (goldens in `selfhost/testdata/elab-*.golden`). `selfhost/elab_test.heme` elaborates every example and self-hosted source and checks that negative fixtures report the checker's exact messages.
- `selfhost/wasm_tir_backend.heme` is the first TIR consumer (milestones W1-W3), beside the existing WASM backend rather than replacing it; `selfhost/wasm_tir_driver.heme` is its driver. W1 lowers scalar TIR (`i32`/`i64`/`bool`/unit, locals, calls, `if`, `while`, and `break`/`continue` resolved by `loop_id` to structured branch depths). W2 adds strings, fixed arrays and slices: literals, `array(n, x)`, `len`, indexing and index stores with bounds traps, array-to-slice coercions (pointer-preserving, so every copy aliases), string equality, `concat`, `substring` (bounds-checked like bootstrap WASM and native), `byte_string`, `bytepack`, and the host intrinsics through the existing five `env` imports. Arrays use the TIR layout from `tir.heme` (length at offset 0; 4-byte slots for `i32`/`bool`, 8-byte slots starting at offset 8 for `i64`, strings and nested arrays), not the existing backend's 4-byte pointer slots. Allocation goes through one internal `alloc` helper: an 8-aligned bump pointer at address 0 that calls `memory.grow` on demand and traps on failure; the other memory primitives are 15 more internal helpers emitted once per module. Scalar-only modules are byte-for-byte what W1 emitted (no imports, data or helpers). W3 adds tuples, records, enums, `match`, and `clock_monotonic_ns`; parity tests cover those cases on wasm32 and wasm64. Regression tests run the scalar examples, `selfhost/testdata/tir-wasm/`, the string/array examples and `selfhost/testdata/tir-wasm-data/` (including five bounds-trap programs) under `wasmi`, compare results with the bootstrap WASM backend and native execution, and check that a `heme-stage1`-built TIR driver emits byte-identical modules. Programs using `const`/`comptime` (`selfhost/testdata/tir-wasm/comptime/`) are expanded by the self-hosted frontend before elaboration, so they are compared against the self-hosted AST WASM backend and `heme-stage1` native instead of the Rust bootstrap, which does not parse them. In wasm64 mode the backend emits memory64 and uses pointer-width allocation sizes plus count-to-byte arithmetic while keeping element counts and indices i32, because Heme `len` values and indices are i32. The sparse fixtures in `selfhost/testdata/tir-wasm64/` execute through `selfhost/wasm_tir_driver --wasm64` under wasmtime and prove allocation/addressing across 4 GiB without committing the whole memory, including follow-on allocations and string/record access above that boundary, negative-count and out-of-bounds traps, and unchanged wasm32 overflow behavior. Remaining limits are explicit: TIR-WASM emits core wasm modules only, not component-model or canonical-ABI glue; it supports the intrinsic set described here, not the newer typed syscall surface or `par_map`; nonzero `array(n, init)` initialization remains elementwise, so sparse huge arrays are practical only for zero initialization; allocation is still leak-only bump memory and failed growth traps; strings and array/bytepack length headers remain i32, so memory64 widens byte addressing rather than allowing more than i32 elements or bytes in those individual values.

Still to write in Heme:

- lossless trivia/comment preservation and leaf-literal/type-node spans in the AST;
- duplicate-definition validation, complete type-validation edge cases, and richer diagnostics in the self-hosted checker;
- precise control-flow metadata, and typed backend IR;
- SQLite codebase reader/writer through a narrow runtime capability.

The Rust bootstrap compiles this Heme compiler once into `heme-stage1`.

### Stage 3 — reproduction gate

Use `heme-stage1` to compile the same Heme compiler source into `heme-stage2`.

Required acceptance checks:

- `heme-stage1` and `heme-stage2` produce byte-identical output for the compiler input, or a documented canonicalization explains any difference;
- both pass the compiler test suite;
- both compile all language fixtures;
- their emitted WASM/native artifacts match golden hashes;
- no Rust compiler invocation is required after this point.

### Stage 4 — delete the bootstrap

- remove the Rust compiler implementation from the default build;
- keep only a signed, auditable stage0 seed artifact for disaster recovery or new-platform bootstrapping;
- future Heme compilers are compiled by the previous Heme compiler;
- content-addressed codebase history records the compiler chain for trust and reproducibility.

## Original engineering order

1. ~~arrays/slices/strings and memory model~~;
2. ~~records/variants and pattern matching~~;
3. ~~modules and content-addressed imports~~;
4. ~~file/console effects~~;
5. ~~Heme lexer in Heme~~;
6. ~~Heme parser/type checker in Heme~~ (first versions work; hardening continues);
7. direct backend port to Heme (native and WASM backends work for the implemented compiler subset; hardening/optimization continues);
8. stage1/stage2 reproduction gate (native fixed point and WASM fixed point reached; regression automation still needs a portable wasmtime host harness).


The Heme-written WASM backend currently covers scalar `i32`/`i64`/`bool` expressions plus static/runtime strings, `concat`, `substring`, deep string equality, indexing/mutation, runtime `array` allocation, bounds-checked indexing/mutation, `len`, `print`, `read_file`/`write_file`, `arg`/`arg_count` host capabilities, heterogeneous tuples and records, recursive enums and pattern matching, locals including branch-local declarations, mutation, `if`, `while`, `break`/`continue`, direct calls, and recursion. Generated scalar, composite-data, recursive-enum, and control-flow modules validate and execute correctly.

Current WASM self-hosting milestone: `selfhost/lexer_test.heme`, `selfhost/typecheck_test.heme`, and the complete `selfhost/compiler_driver.heme` now compile through the Heme-written backend into validating WASM modules. The compiler driver module is about 235 KB and exports executable `main` plus linear memory. Structured `if`/`match` expressions are lowered to a uniform value representation internally, with dummy values discarded for unit contexts; this is a correctness-first backend lowering and later optimization passes should remove unnecessary dummy traffic.

Runtime validation now passes major self-hosting smoke tests under a wasmtime host harness: the lexer module returns the expected token count for `examples/fib.heme`; the typechecker module reports `OK` for every checked-in example plus `selfhost/lexer.heme`, `selfhost/parser.heme`, `selfhost/typecheck.heme`, `selfhost/backend.heme`, and `selfhost/compiler_driver.heme`; the WASM compiler driver compiles `fn main() -> i32 { 42 }` into a native ELF that exits `42`; and the complete Heme-written WASM compiler driver itself runs as WASM and compiles that program into a validating WASM module that returns `42`. Most importantly, the WASM compiler fixed point is reached: a WASM-compiled `selfhost/wasm_driver.heme` recompiles the same source into a byte-identical 254,845-byte WASM module, and the resulting generation repeats that hash when compiling the compiler again. Generated modules now start with only enough linear memory for static data and grow memory dynamically in the bump allocator; compiler self-compilation allocates about 12.72 MB because allocation is leak-only and parser/typechecker construction is copy-heavy; import caching and duplicate symbol elimination already reduced both heap use and compiler module size by roughly one quarter. The direct native backend now reserves enough zero-fill virtual memory for compiler-scale LLVM emission; a direct-native-compiled LLVM driver compiles `selfhost/typecheck_test.heme` and the complete `selfhost/wasm_driver.heme` successfully (about 380 MiB peak RSS for the latter because allocation remains leak-only). Active work is replacing heuristic type recovery with explicit typed IR, reducing memory use and recursion depth, and automating the fixed-point proof in portable regression tests.

## Earlier LLVM backend milestones

A bootstrap LLVM backend now exists as a separate compiler target (`heme llvm` / `heme llvm-ir`). It is not a transpilation layer or wrapper language: Heme source is still parsed and type-checked by the Heme compiler, then lowered directly to LLVM IR. Its runtime is written in LLVM IR and uses direct Linux syscalls with a custom `_start` and bump allocator, so generated executables are small static no-libc binaries rather than libc-dependent wrappers. The initial backend covers scalar `i32`/`i64`/`bool`, direct calls, arithmetic/bitwise/comparison operators, short-circuiting, locals, mutation, `if`, `while`/`break`/`continue`, length-prefixed strings, console output, process arguments, scalar and composite arrays/slices with runtime allocation, bounds-checked indexing/mutation, heterogeneous tuples/records, recursive enums/pattern matching, and direct-mapped memoization of effect-free unary recursive `i32 -> i32` functions; file capabilities and byte packing are implemented, and every checked-in example now compiles through the LLVM backend. Compiler-scale validation is much stronger than example coverage: the LLVM backend compiles the complete Heme-written `selfhost/wasm_driver.heme` into a static native executable, and that executable correctly compiles `fn main() -> i32 { 42 }` into validating WASM. The first Heme-written LLVM emitter now exists in `selfhost/llvm_backend.heme` with `selfhost/llvm_driver.heme`: it emits textual LLVM IR for `i32`/`i64`/`bool`, length-prefixed strings, scalar and composite arrays/slices, heterogeneous tuples/records, recursive nominal enums, payload pattern matching, process arguments, file/console capabilities, byte packing, unit-returning and value-returning functions, calls, recursion, locals, mutation, `if`, short-circuiting, and `while`/`break`/`continue`. Every checked-in example now compiles through this Heme-written LLVM path. Compiler-scale validation is now substantial: emitted lexer, parser, and typechecker test binaries assemble with clang and return their expected results; the typechecker binary reports `OK` across the example suite. The Heme-written LLVM emitter also compiles the complete Heme-written WASM and native compiler drivers to LLVM IR. After clang assembly, those compiler binaries compile `fn main() -> i32 { 42 }` into validating 354-byte WASM and into a native ELF that exits `42`. Regression tests compile the emitter through the bootstrap LLVM backend, run it as a native executable, assemble its emitted IR with clang, and execute scalar, composite-data, enum/match, array, string, process/file, lexer, parser, typechecker, and compiler-driver programs correctly. Generalized effects/runtime coverage, typed IR, memory reuse/ownership, and deeper optimization remain open.

