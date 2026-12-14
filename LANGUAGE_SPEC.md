# Heme Language Specification

Status: **design draft + executable bootstrap v0.1**. This document defines the target language; only the subset marked “implemented” is executable today.

Heme is a pure, compiled, agent-native systems language inspired by Blood’s safety/incrementality and Bend’s proofs/parallelism. It is not a wrapper, macro layer, DSL, or transpiler over another language.

## 1. Design axioms

1. **Pure language, real compiler.** Heme source is lexed, parsed, type-checked, lowered, optimized, and emitted as native machine code or WebAssembly bytecode. There is no source-to-source translation through Rust, C, C++, Python, JavaScript, or another programming language.
2. **Agent-first correctness.** Autonomous agents must be able to state intent as machine-checked laws, receive precise diagnostics, replay execution, merge code semantically, and validate every patch quickly.
3. **Systems performance without a garbage collector.** Memory ownership is static. Values have quantity-aware affine semantics; reusable copyable data is explicit; allocation strategy is visible when it matters.
4. **Proofs are part of normal development.** A human writes laws; agents write implementations and proofs. The compiler blocks merges when mandated laws fail.
5. **Parallelism is semantic, not an afterthought.** Pure independent work can execute across CPU cores or GPU lanes without user-managed threads, locks, or data races.
6. **The codebase is a database, not only files.** Definitions are immutable, content-addressed, typed objects stored in SQLite. Worktrees are O(1) overlays. Merges understand definitions, types, effects, dependencies, and renames.
7. **Performance claims are scientific.** “Faster than Rust” is never a blanket claim. Heme wins or loses on named workloads under published measurements.

## 2. Positioning

Heme targets one language for:

- operating-system-adjacent and embedded-style native code;
- high-performance services and CLIs;
- CPU/GPU parallel numeric computation;
- WebAssembly components and edge runtimes;
- agent-generated, machine-verified software;
- long-lived codebases where semantic history matters more than text files.

It is not trying to be “better at everything” by slogans. The practical goal is:

- parity with optimized Rust/C on general native workloads;
- wins where affine/effect information enables better aliasing, layout, specialization, or parallel scheduling;
- dramatically better agent iteration cost through incremental checking, proofs, and semantic merges.

## 3. High-level shape

Draft syntax uses explicit braces because they are unambiguous for both humans and coding agents:

```heme
type Positive = { x: i32 | x > 0 }

fn fib(n: i32) -> i32
  requires n >= 0
{
  if n < 2 { n } else { fib(n - 1) + fib(n - 2) }
}

law fib_monotonic:
  for a: Positive, b: Positive
  a <= b implies fib(a) <= fib(b)

proof fib_monotonic:
  # proof script/term written or completed by an agent
  induction a, b

fn main() -> unit with console {
  print_int(fib(10));
}
```

Syntax is provisional. Semantics are stable design commitments.

## 4. Language strata

Heme is stratified so proofs stay sound without sacrificing systems programming.

### 4.1 Heme Kernel

A total pure dependent/affine kernel used for proofs, types, compile-time computation, and pure definitions.

- Recursion must be structurally decreasing or explicitly fuel-bounded.
- No general effects, host IO, or unchecked divergence.
- Propositions are types; proofs are terms.
- Equality, induction, refinement constraints, and type-level computation live here.

### 4.2 Heme Systems

The everyday compiled programming layer.

- Functions, ADTs, records, arrays, slices, references, regions, mutable local state, loops, and direct memory layout control.
- Affine ownership prevents aliasing mutable memory.
- Copyable `Data` values may be reused; linear/affine resources cannot.
- Pure total fragments can be lifted into Kernel proofs.

### 4.3 Heme Effects

A typed effect/capability layer.

- Host interaction is explicit in types.
- Algebraic effects are handled locally; capabilities are values and cannot be forged.
- Effect rows are inferred where safe but can always be written explicitly.
- Proofs may cover pure logic and may state properties about effectful programs through indexed/parameterized models.

## 5. Type system

### 5.1 Base types

Implemented bootstrap: `i32`, `bool`, `unit`.

Target:

- signed/unsigned integers: `i8..i128`, `u8..u128`, `isize`, `usize`;
- floats: `f16`, `f32`, `f64`;
- `bool`, `unit`, `never`;
- machine words, pointers, slices, arrays, tuples, records, variants;
- SIMD vectors such as `simd32x4<f32>`;
- dependent/refinement forms where needed.

### 5.2 Quantities and kinds

Every binding has a quantity:

| Quantity | Meaning | Runtime consequence |
|---|---|---|
| `-x` | erased/type-only | gone after checking |
| plain `x` | affine, use at most once | move semantics |
| `+x` | reusable | allowed only when type is copyable or reference-counted by explicit choice |

Kinds cap reuse:

- `Type`: affine resources such as arrays, handles, capabilities, closures capturing resources;
- `Data`: copyable/reusable plain data;
- `Kind(q)`: generalized quantity-polymorphic types.

This is inspired by Bend’s affine discipline but adapted for direct systems control.

### 5.3 Ownership and memory

Heme has no garbage collector.

- Each affine value has one owner.
- Mutable access requires unique ownership or a unique borrow.
- Shared immutable borrows may coexist.
- Regions/arenas are first-class allocation scopes for high-throughput workloads.
- Escape analysis, affine use information, and effect types give the optimizer precise aliasing facts.
- FFI memory crossing a boundary must be represented as opaque resources or explicitly annotated layout types.

### 5.4 Refinement and dependent types

Refinements constrain values:

```heme
type Nat32 = { x: u32 | true }
type NonZeroU32 = { x: u32 | x != 0 }
type IndexOf<n> = { i: usize | i < n }
```

Dependent functions may use values in types:

```heme
fn index(arr: Array<T, n>, i: { i: usize | i < n }) -> T
```

v0.1 will not implement full dependent type theory. The production sequence is:

1. refinement predicates over integers/bools with SMT backing;
2. sized types and indexes;
3. kernel-level dependent propositions and proof terms;
4. type-level computation required by metaprogramming and GPU shapes.

### 5.5 Algebraic effects

A function’s type includes effects it may perform:

```heme
fn read_config(path: Path) -> Config with fs.read
fn serve(app: App) -> unit with net.listen, net.io, clock
```

Effects can be handled:

```heme
handle read_config(path) with
| fs.read(path, resume) -> resume(test_config_bytes)
```

Design rules:

- unhandled effects remain in the type;
- handlers are typed and scoped;
- capabilities make authority explicit;
- effect inference never hides host interaction from exported API types;
- `unsafe` is not a normal escape hatch. Privileged operations are effects/capabilities and appear in audit reports.

## 6. Laws, proofs, and agent gates

Bend’s central insight is correct: natural-language prompts are ambiguous, while laws are precise. Heme makes laws first-class codebase objects.

```heme
law sort_correct:
  for xs: List<i32>
  sorted(sort(xs)) && permutation(xs, sort(xs))
```

A law is an obligation. A proof is a typed term or proof script satisfying it. CI and semantic merge can require:

```text
ALL LAWS CHECK
```

before accepting a patch.

Important boundaries:

- proofs are mandatory only for declared laws;
- proof automation can use SMT, simplification, induction, equality rewriting, and agent-generated proof terms;
- automation may not silently weaken laws;
- proof obligations are content-addressed and incrementally rechecked only when dependencies change;
- foreign code and privileged effects are excluded from kernel-trusted proofs unless explicitly modeled.

## 7. Parallelism and agents

### 7.1 Pure parallelism

Pure independent calls can execute in parallel:

```heme
par {
  left = render(left_scene)
  right = render(right_scene)
}
join(left, right)
```

Because purity and affine ownership remove mutable sharing, independence is a type-system fact rather than a programmer promise. The compiler/runtime choose sequential, CPU-parallel, SIMD, or GPU execution based on cost/model and target support.

### 7.2 Structured concurrency

Effectful concurrent computations use structured tasks:

```heme
let task = spawn worker(input) with scheduler;
let result = join(task) with scheduler;
```

Guarantees:

- tasks have typed inputs/outputs/effects;
- cancellation scopes are explicit;
- no detached hidden work survives its scope;
- data-race freedom follows from ownership and effect typing.

### 7.3 Agent-native execution

Heme does not hard-code one AI provider. Instead it provides:

- typed tool/capability interfaces;
- deterministic pure computation;
- journaled effect execution for replay;
- stable machine-readable diagnostics with source/proof locations;
- serializable task graphs;
- distributed worker descriptors;
- content-addressed build inputs and outputs.

LLM/inference integrations belong in libraries built over these primitives.

## 8. Metaprogramming

Heme uses typed, hygienic, effect-restricted metaprogramming.

1. **Templates/compile-time parameters** for zero-cost specialization:

```heme
fn twice(~f: fn(i32) -> i32, x: i32) -> i32 {
  f(f(x))
}
```

Each distinct compile-time argument is specialized; runtime cost is the same as a hand-written function.

2. **Typed macros** operate on typed syntax/AST objects, not raw strings.
3. **Compile-time execution is pure** unless explicitly given a compile-time capability. It cannot access the network, filesystem, or nondeterministic clocks by default.
4. **Macros preserve typing and proof information.** Generated code is content-addressed, incrementalized, and visible in diagnostics.
5. **No arbitrary uncontrolled macro infection.** Expansion is part of the semantic hash, so semantic merge and reproducible builds understand it.

## 9. SQLite content-addressed codebase

Files are a view/import/export format. The canonical codebase is a SQLite database.

### 9.1 Core objects

Conceptual schema:

```sql
defs(
  hash BLOB PRIMARY KEY,       -- content + semantic identity
  name TEXT NOT NULL,
  kind TEXT NOT NULL,          -- fn/type/law/proof/effect/macro/module
  source_blob BLOB NOT NULL,   -- canonical source or serialized AST
  semantic_hash BLOB NOT NULL,
  type_hash BLOB NOT NULL,
  effect_hash BLOB NOT NULL,
  created_at INTEGER NOT NULL
);

def_refs(
  def_hash BLOB NOT NULL,
  ref_hash BLOB,               -- resolved dependency, when known
  ref_name TEXT NOT NULL,
  edge_kind TEXT NOT NULL      -- value/type/effect/proof/macro
);

names(
  name TEXT NOT NULL,
  version TEXT NOT NULL,
  hash BLOB NOT NULL,
  PRIMARY KEY(name, version)
);

worktrees(
  id BLOB PRIMARY KEY,
  parent BLOB,
  created_at INTEGER NOT NULL
);

worktree_overlays(
  worktree BLOB NOT NULL,
  name TEXT NOT NULL,
  hash BLOB,                   -- NULL means tombstone
  PRIMARY KEY(worktree, name)
);

merge_nodes(
  hash BLOB PRIMARY KEY,
  base BLOB NOT NULL,
  ours BLOB NOT NULL,
  theirs BLOB NOT NULL,
  result BLOB,
  status TEXT NOT NULL
);
```

### 9.2 Zero-cost worktrees

Creating or switching a worktree is O(1) metadata creation because definitions are immutable and shared. A worktree is a parent pointer plus overlay entries, never a recursive copy of the codebase.

“Zero-cost” means:

- no filesystem copy;
- no retypechecking unchanged dependencies;
- no runtime indirection in compiled artifacts;
- overlay lookup cost only while editing.

### 9.3 Semantic merging

Textual merge is a fallback, never the model of truth.

The merge engine uses:

1. definition identity and rename/copies detected from semantic fingerprints;
2. type/effect signatures;
3. dependency edges;
4. independent insertions/deletions;
5. AST-level operation merging where sound;
6. proof/law validity after the merge.

Independent additions merge automatically. If both sides change the same definition differently, the engine tries a structured merge. If the result type-checks, preserves effects, and mandated laws still prove, it is accepted. Otherwise it reports a semantic conflict with exact obligations instead of emitting conflict-marker garbage.

## 10. Compiler architecture

```text
Heme source / SQLite codebase
  -> lossless syntax tree
  -> name resolution against content-addressed definition graph
  -> quantity/type/effect/refinement checking
  -> proof kernel obligations
  -> typed HIR
  -> monomorphization/template expansion
  -> MIR with ownership/region/parallelism annotations
  -> optimization pipeline
  -> backend IR
  -> direct WASM bytecode or native machine code/object code
```

Key requirements:

- content-addressed incremental query cache;
- definition-granular rechecking;
- parallel compilation;
- machine-readable diagnostics;
- deterministic/reproducible artifacts;
- small binaries through dead-code elimination and no unnecessary runtime;
- optional LLVM/Cranelift backend libraries may be used, but never source-to-source translation. Long-term performance-critical paths may use a custom backend.

Bootstrap status:

- direct WebAssembly binary emitter: implemented for the initial subset;
- direct x86-64 Linux ELF machine-code emitter: implemented for the initial subset;
- temporary Rust-hosted bootstrap compiler: implementation scaffolding only; emitted programs are real WASM/native binaries and do not wrap or interpret another language. The bootstrap is explicitly slated for replacement by a self-hosted Heme compiler.

## 11. WASM and native targets

### Native

Initial target: static x86-64 Linux ELF without libc. Production targets:

- x86-64 SysV and Windows;
- aarch64 Linux/macOS;
- static and dynamic linking;
- embedded/freestanding profiles;
- optional GPU offload through Vulkan/Metal/CUDA-level backends where available.

### Foreign code boundary

Foreign machine code is never implicitly linked or hidden. The implemented first slice uses explicit declarations:

```heme
foreign "C" fn heme_add(a: i32, b: i32) -> i32;
```

Every foreign call carries the `ffi` effect, so pure and non-`ffi` functions cannot invoke foreign code. The initial LLVM-backend implementation supports x86-64 SysV C calls with `i32`, `i64`, opaque `ptr`, and `str` parameters plus `i32`/`i64`/`ptr`/`unit` returns. Heme strings are copied into checked NUL-terminated temporary C strings; embedded NUL bytes trap. Foreign functions must not free or retain Heme memory. Foreign `unit` returns are valid as expression statements or `unit` returns, but unit-value storage is explicitly rejected until the LLVM backend has a first-class representation. Functions that directly or indirectly call foreign code are conservatively excluded from heap-scope reset until the boundary gains memory/no-capture contracts. Foreign declarations cannot capture intrinsic/host names or generated/runtime symbol names; Heme provides global freestanding `memcpy`/`memset`/`memmove` implementations because LLVM lowering can emit references to them; foreign objects may reference those symbols but must not redefine them, and must provide any other standard/compiler-runtime symbols they need. SQLite ingestion/semantic merge currently reject modules containing foreign declarations rather than dropping them, and the self-hosted front end explicitly diagnoses `foreign`/`ptr`/`ffi` as unsupported. This boundary is an audit capability, not a safety proof: foreign code can violate memory safety unless separately verified or sandboxed.

### WebAssembly

WASM is a first-class backend, not a JavaScript wrapper.

Roadmap:

1. WASM MVP numeric/control subset;
2. memory/import/export support;
3. WASI preview component APIs;
4. WASM SIMD;
5. threads/atomics where supported;
6. tail calls and exception handling;
7. component-model typed interfaces;
8. browser/edge/embedded runtimes.

GPU parallelism inside WASM is limited by host capability. Heme will expose it through portable effects/capabilities rather than pretending every target has CUDA.

## 12. Runtime model

- no tracing or reference-counted global GC;
- small runtime for task scheduling, effect dispatch, panic/fault reporting, and parallel execution;
- runtime entry points are capabilities;
- pure computation has no runtime effect dependency;
- allocators are pluggable and explicit for systems code;
- deterministic replay journals effect results, not pure recomputation.

## 13. Package ecosystem and security

- immutable packages identified by content hash;
- readable aliases are only versioned pointers to hashes;
- dependency resolution is reproducible by construction;
- every package carries type/effect/capability metadata;
- package pages/audits distinguish pure, effectful, foreign, unsafe/privileged code;
- foreign code is a boundary, never invisible;
- builds do not execute arbitrary package code unless explicitly authorized.

## 14. Benchmark discipline

Claims must be workload-specific and reproducible.

Initial benchmark matrix:

| Domain | Comparator | Measurements |
|---|---|---|
| fib/ackermann microcontrol | Rust `rustc -O`, C `clang -O3` | wall time, binary size |
| JSON parsing | Rust serde_json, C/simdjson | throughput, RSS |
| ripgrep-like search | Rust ripgrep | wall time, RSS, output parity |
| allocator-heavy trees | Rust/C++ arenas | wall time, peak RSS |
| numeric SIMD/nbody | Rust, C, Mojo where available | throughput, scaling |
| compile-time incrementality | Rust/cargo, Zig | recheck latency |
| WASM numeric kernels | Rust wasm32, C wasm32 | runtime, artifact bytes |
| parallel CPU/GPU workloads | Rust rayon/CUDA/Mojo | speedup, efficiency |

Methodology: fixed machine metadata, warm/cold cache separation, interleaved ABBA repetitions, medians plus variance, pinned compiler flags, published harness hashes, and honest “where Heme loses” tables.

## 15. Bootstrap v0.1 implemented subset

Implemented now:

- lexer/parser for `import` declarations, functions, `let`, mutable locals, assignment, `return`, `while`, `break`, `continue`, `if/else`, direct calls, integer/bool arithmetic/comparison/logical/bitwise/shift expressions, array literals, tuple construction and numeric field access, record literals and named field access, enum construction, exhaustive `match` expressions, indexing, and index assignment;
- type checker for fixed-width signed `i32`/`i64`, `bool`, length-prefixed `str`, homogeneous fixed-size `[T; N]` arrays, read-only `[T]` slices, allocated mutable `[mut T]` slices, structural tuple and record types, recursive nominal enum types, opaque foreign `ptr` values, and `unit`;
- direct mutable linear memory for arrays on WASM and native x86-64, with runtime bounds checks that trap (`unreachable`/`ud2`); allocation is a leak-only bump arena in the bootstrap, not the final ownership model;
- type-polymorphic homogeneous arrays and read-only slice parameters plus primitive `len` and runtime-sized `array(len, initial)` allocation;
- string length, byte indexing, deep equality, `concat`, `byte_string`, binary byte-vector packing through `bytepack`, and bounds-checked `substring` construction with the same bounds-checked memory discipline as arrays;
- effect annotations enforced across function calls, including primitive `print` requiring `console`, native filesystem syscalls requiring `fs`, pipe/fd duplication syscalls requiring `pipe`, process creation/exec/wait syscalls requiring `process`, environment vector/auxv access requiring `env`, `getrandom` requiring `entropy`, native `arg_count`/`arg` requiring `args`, and foreign calls requiring `ffi` (general operations/handlers are not implemented yet);
- Linux syscall boundary rules in the native backends: path-carrying `str` values are scanned before use as C strings, embedded NUL bytes yield `-EINVAL`/record `errno = 22` in non-trapping syscalls (never silent truncation), legacy `read_file`/`write_file` and out-of-range `sys_envp` indexes trap, and `sys_getdents64` forwards Linux `EINVAL` for zero or too-small positive counts. The process/pipe slice exposes exact Linux x86-64 `pipe2`, `dup`, `dup3`, `fork`, `execve`, and `wait4` primitives with raw `-errno` scalar results or positive-`errno` typed records; `dup3` preserves Linux atomic replacement ownership semantics for `newfd`, `wait4` passes a null rusage pointer and preserves the raw wait-status word (including `EINTR` rather than hiding it), and `execve` validates every path/argv/envp byte string for embedded NULs before entering the kernel. `fork` duplicates only the calling thread as Linux specifies; because Heme has no fork-safe allocator/thread-runtime abstraction yet, the child side is intended to perform only direct fd syscalls and `execve` before touching higher-level runtime facilities (this invariant is documented, not yet machine-enforced);
- explicit `foreign "C"` declarations for the LLVM backend, including scalar integers, opaque pointer pass-through, checked string marshaling, and static object/archive linking;
- direct WebAssembly binary emission;
- direct static x86-64 Linux ELF machine-code emission, including direct open/read/write/close syscalls for file effects (bootstrap `read_file` reads at most 1MiB);
- exported WASM functions validated as well-formed MVP modules;
- SQLite content-addressed definition ingestion;
- zero-copy worktree metadata;
- semantic three-way merge at definition granularity plus simple independent statement edits;
- wrapping fixed-width `i32` arithmetic in the native backend, `i64` literals/arithmetic/comparisons, explicit `i32`/`i64` conversions, and heterogeneous nested tuples plus order-normalized structural records plus recursive nominal enums stored directly in memory, with exhaustive compile-time `match` checking;
- bit shift operators `<<` (left shift), `>>` (arithmetic/sign-extending right shift), and `>>>` (logical/zero-filling right shift) for matching `i32` or `i64` operands (`(i32, i32) -> i32`, `(i64, i64) -> i64`), left-associative at shift precedence (tighter than `< <= > >=`, looser than `+ -`), with shift counts masked modulo bit width (`rhs & 31` for `i32`, `rhs & 63` for `i64`; never trapping or producing poison) consistently across constant folding, `comptime`, native x86-64, WASM, TIR-WASM, and LLVM backends;
- relative file imports loaded once with circular-import rejection;
- tests proving both WASM validation and native execution;
- native frameless emission for simple functions, linear-tail-recursion reassociation and direct-mapped runtime memoization for qualifying pure integer recurrences, memoized partial evaluation of pure scalar literal calls, and unreachable-function removal;
- a first Heme-written backend/driver that compiles scalar expressions, strings, arrays, tuples, records, recursive enums/matching, locals, loops, direct calls, and recursive functions directly into executable static ELF files end to end, with a verified stage2/stage3 compiler-generation fixed point.

Not implemented yet:

- full effects, laws/proofs, dependent types, metaprogramming, generalized ADT patterns, ownership/freeing, parallel runtime, GPU, full WASI, optimizer, semantic AST merge, or full compiler self-hosting.

## 16. Roadmap

### M0 — executable foundation (current)

- prove direct WASM and native compilation;
- establish codebase database and merge prototype;
- define benchmark harness.

### M1 — real core language

- additional integer widths, generalized patterns, string formatting utilities;
- ownership/freeing, aliasing control, and memory import/export in WASM;
- richer object-file/native linking: symbol renaming, more ABI types, direct-native FFI, WASM host imports, header/model binding generation, and foreign artifact provenance;
- formatter, LSP-friendly lossless syntax tree;
- structured error codes.

### M2 — affine/quantity system

- ownership/borrow checking;
- quantity-polymorphic types;
- move/copy/drop semantics;
- arena/region allocation;
- no-GC runtime core.

### M3 — effects and concurrency

- algebraic effect rows/handlers;
- capability values;
- structured tasks/channels;
- effect journaling/replay;
- WASI/console/fs/clock/network effects.

### M4 — proofs

- refinement checker with SMT backend;
- law/proof objects in codebase;
- proof kernel;
- merge gates;
- proof search/automation interfaces for agents.

### M5 — parallelism and GPU

- parallel purity analysis;
- CPU scheduler;
- SIMD lowering;
- GPU backend for regular numeric kernels;
- deterministic parallel reduction modes.

### M6 — semantic codebase

- complete SQLite object model;
- AST operation merge;
- rename detection;
- zero-copy worktree workflows;
- immutable package registry mirroring.

### M7 — production compiler

- optimization pipeline;
- aarch64 and Windows;
- WASM component model;
- self-hosting plan;
- benchmark-driven backend work.

## 17. Open design questions

1. Exact surface syntax: Rust-like braces versus a Python-shaped Bend-inspired layout.
2. Whether algebraic effects or monadic capabilities are the primary surface model; current direction is algebraic effects with capabilities.
3. How much dependent type theory belongs in the sound kernel versus an SMT refinement layer.
4. The shortest viable path to self-hosting the Heme compiler in Heme.
5. GPU portability strategy across CUDA/Metal/Vulkan/WebGPU-like environments.
6. How semantic merge should represent unresolved proof obligations without blocking independent work.
