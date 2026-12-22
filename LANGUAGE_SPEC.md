# Heme Language Specification

## Executable language

The Rust bootstrap is the reference implementation. [Section 15](#15-bootstrap-v01-implemented-subset) and the tests describe current behavior. The [agent guide](docs/agents.md) covers strict ownership, packages and tasks. The [numerics guide](docs/numerics.md) covers SIMD and WebGPU. The design sections also describe future features, including language-level proof checking and general effect handlers. Checked effects constrain calls at compile time. They provide no runtime isolation from a foreign function or raw pointer.

```heme
pub type Sample = { label: str, value: f64 };

fn sum(samples: [Sample]) -> f64 {
  let mut total = 0.0;
  for sample in samples { total += sample.value; }
  total
}

fn main() -> i32 {
  let data = [{ label: "a", value: 1.25e1 }, { label: "b", value: 29.5 }];
  i32(sum(data))
}
```

### Working semantics

The [syntax guide](docs/syntax.md) covers constants, patterns, guards, block expressions, generic functions and generic enums. [Laws](docs/laws.md) covers `law` and `heme prove`, which replace the draft `law` and `proof` syntax below.

- `type Name = T;` creates an alias. A `pub type` can be used by importing files. Aliases are transparent to type checking. Record fields are structural and layout follows canonical field order. Recursive values use nominal enums. Cyclic alias expansions are rejected.
- `for i in start..end` evaluates two `i32` bounds once, left to right. It visits the half-open interval in increasing order and does nothing for reversed or empty bounds. `for x in values` evaluates the array, slice or string expression once. It visits successive elements, or bytes as `i32` for a string. A loop binding is immutable and scoped to the body. A later iteration can observe an update through another alias of the collection. `continue` advances to the next item. `break` leaves the nearest loop.
- Signed `i32` and `i64` addition, subtraction, negation and multiplication wrap at their width. Division truncates toward zero. Remainder follows the dividend’s sign. A zero divisor traps at runtime and is an error in a required constant evaluation. `MIN / -1` wraps to `MIN` and `MIN % -1` is zero. Shifts mask the count to the operand width. `>>` is arithmetic and `>>>` is logical.
- A `0x` literal gives a 32-bit integer bit pattern. Add `i64` for 64 bits. For example, `0xffffffff` is -1 and `0xffffffffi64` is 4294967295. Values that exceed their selected width are errors.
- `f32` and `f64` use IEEE 754 binary32 and binary64. Unsuffixed decimal fractions and exponents default to `f64`. Use `2f32`, `1.25f32` or `3e-2f32` for single precision. Decimal literals round directly to their declared width, ties to even. Overflowing literals are rejected.
- Float arithmetic and comparisons require the same width. Convert explicitly with `f32(x)`, `f64(x)`, `i32(x)` or `i64(x)`. Float-to-integer conversion truncates and saturates, mapping NaN to zero. `f32_bits` and `f32_from_bits` reinterpret an `f32` as an `i32` and vice versa. The `f64` versions use `i64`. Both preserve negative zero. `f32_sqrt` and `f64_sqrt` compute square roots. The [numeric libraries](lib/) include decimal conversion and math helpers.
- `str` stores immutable bytes with a length and trailing NUL. Indexing, `len` and `substring` count bytes. A triple-quoted literal such as `"""a\b"""` preserves the enclosed bytes without processing escapes. Paths and C strings reject embedded NUL bytes.
- Indexing a string returns an `i32` in `0..=255`. Both search intrinsics return an absolute byte index or `-1` on a miss. Embedded NUL bytes participate in the search.
  - `str_find_byte(text, byte, start)` searches for the low eight bits of `byte`. A negative start or a start at or beyond the length misses.
  - `str_find(text, key, start)` finds the first occurrence at or after `start`. For a nonempty key it treats a negative start as zero. For an empty key it returns `start` unchanged if `start <= len(text)`, otherwise `-1`.
  - `str_count_byte(text: str, byte: i32, start: i32, end: i32) -> i32` counts equal bytes in `[start, end)`. It returns zero unless `0 <= start <= end <= len(text)` and `0 <= byte <= 255`. Embedded NUL bytes count normally.
  - The bootstrap emits these pure operations directly for native code or as private Heme helpers in wasm32 and wasm64. They need no host imports.
- The built-in `ByteBuffer` type is opaque. Its [checked operations](docs/checked-bytes.md) require `buffer` and may also require `fs` or `process`. Copies share the live length within each process. Closing any copy invalidates them all. The caller is responsible for closing a mapping.
- Arrays and slices can share storage. `[T]` restricts writes through that view. Binding a `[mut T]` to another variable transfers the owner under strict checking. Standalone files in legacy mode allow aliases. The current arenas can reclaim temporary allocations on return from a conservatively selected set of scalar-result functions.
- `par_map i in start..end { expr }` produces an ordered array for eligible expressions. The LLVM backend can distribute work across native workers. Pure Heme control flow, builtins and explicit capability annotations are checked. The [platform notes](docs/syscall-roadmap.md) describe syscall availability.
- `unit` is a singleton value. A function returning `unit` can still perform declared effects. The LLVM backend evaluates such calls before binding or passing the result. The external C result type remains `void`.
- A host program has a parameterless `main` returning `i32`, `i64`, `bool` or `unit`. The process receives the low exit-status bits. `true` maps to 1, `false` and `unit` to 0. Wasm exports retain their Wasm result signatures.

Examples in the design sections below can use proposed syntax. See [examples](examples/) and [tests/fixtures](tests/fixtures/) for executable programs.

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

The bootstrap supports signed integers, binary32, binary64, booleans, byte strings, arrays, slices, records, tuples, recursive enums, opaque pointers and unit.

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

The bootstrap has no garbage collector. Projects, `test`, `eval` and `--strict` check moves of fixed arrays, writable slices and aggregates that contain them. Shared borrows allow reads. Mutable borrows require exclusive access. A move on any surviving branch invalidates the old binding until reinitialization. Each path back to a loop condition must restore any consumed outer owner. Repeated initialization cannot duplicate writable storage.

Strict checking also excludes raw pointers, foreign calls and the `memory` and `ffi` effects. A record field or tuple member can move independently. After a partial move, disjoint members remain usable, and whole-value access requires reinitialization. Moving writable storage out of an indexed collection is forbidden. The preview uses lexical loans and conservative checks on escaping views. It lacks general lifetime inference and deterministic destruction.

Passing a named borrow to a function reborrows it for the call after argument evaluation. This allows a nested call in a later argument to use the same binding temporarily. All borrows passed into the outer call must still be compatible. Explicit `&` and `&mut` places begin their loans when evaluated.

The longer-term design has these goals.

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

The bootstrap implements block-scoped pure tasks. A named task must be awaited exactly once in the block that creates it. Pending tasks cannot survive an early exit or overlap effects in the enclosing block. A captured buffer is read-only until all its readers have joined. A task can return its own new array. Grouped tasks return results in source order.

```heme
fn example(x: i32) -> i32 {
  let job = async { x * x };
  let doubled = x + x;
  let squared = await job;
  let values = await [async { squared }, async { doubled }];
  values[0] + values[1]
}
```

Hosted LLVM can overlap independent named tasks on a bounded pool. An implementation can run a task inline. Wasm and freestanding builds complete named tasks eagerly. See [tasks.heme](examples/tasks.heme).

Effectful scheduling, cancellation and the following syntax are proposals.

```heme
let task = spawn worker(input) with scheduler;
let result = join(task) with scheduler;
```

Design goals include the following guarantees.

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

Current targets include direct static x86-64 Linux ELF, LLVM for x86-64 Linux and LLVM for Apple Silicon and Intel macOS. The design also considers the following targets and profiles.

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

Every foreign call requires the `ffi` effect. The bootstrap LLVM backend uses the target C ABI on x86-64 Linux and arm64 or x86-64 macOS. Accepted arguments are `i32`, `i64`, `f32`, `f64`, `ptr` and `str`. Results are `i32`, `i64`, `f32`, `f64`, `ptr` or `unit`. A C string is borrowed for the call and must contain no embedded NUL. See [C interop](README.md#c-interop) for linking, memory and backend restrictions.

### WebAssembly

The bootstrap emits wasm32 and wasm64 modules and can generate WIT. Component exports accept scalars and, on wasm32, byte strings, read-only lists, tuples, records and nonrecursive variants. The encoder supports indirect parameter passing above 16 flat scalar slots and a post-return cleanup step. Capability imports accept scalars and wasm32 byte strings. Fixed arrays, mutable slices, borrows and opaque pointers cannot cross the component boundary. See [the component tests](tests/component_tests.rs).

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

The bootstrap resolves local `heme.json` projects and embedded `std:` modules offline. A `pkg:name` import selects an explicitly declared local dependency. A project always uses strict checking. Each package declares its allowed effects. The root `heme.lock` pins the dependency graph, including source contents, with SHA-256. Use `heme pkg verify DIR` to check pins and `heme check DIR --locked` to require a lock and check the program. Resolution executes no install hooks. The lock must itself be trusted. Publisher authentication and a remote registry remain open.

The intended ecosystem builds on these principles.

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

These features are available in the Rust bootstrap.

- Strict ownership checking, effect allowlists, local package locks and searchable standard modules.
- JSON diagnostics and typed symbols, capability discovery, and fuel-limited pure tests and evaluation in Wasm32.
- Scoped `async` and `await` for pure computations, including ordered groups.
- Checked single- and double-precision matrices, guarded SIMD in LLVM and explicit WGSL emission for a numeric subset.
- Lean-checked arithmetic and partition models for selected loop optimizations. The compiler implementation is tested separately.

- lexer/parser for `import` declarations, functions, `let`, mutable locals, assignment, `return`, `while`, `break`, `continue`, `if/else`, direct calls, integer/bool arithmetic/comparison/logical/bitwise/shift expressions, array literals, tuple construction and numeric field access, record literals and named field access, enum construction, exhaustive `match` expressions, indexing, and index assignment;
- type checker for fixed-width signed `i32`/`i64`, `f32`/`f64`, `bool`, length-prefixed `str`, homogeneous fixed-size `[T; N]` arrays, read-only `[T]` slices, allocated mutable `[mut T]` slices, structural tuple and record types, recursive nominal enum types, opaque foreign `ptr` values, and `unit`;
- mutable array storage with checked bounds on Wasm and native targets. Native arenas can reset on return from functions with a proven local allocation lifetime. Wasm32 and Wasm64 use `memory.fill` before reusing eligible pure functions’ storage. Scalar task bodies can also reclaim private storage per iteration.
- type-polymorphic homogeneous arrays and read-only slice parameters plus primitive `len` and runtime-sized `array(len, initial)` allocation;
- string length, byte indexing, deep equality, `concat`, `byte_string`, binary byte-vector packing through `bytepack`, and bounds-checked `substring` construction with the same bounds-checked memory discipline as arrays;
- effect annotations enforced across function calls, including primitive `print` requiring `console`, checked byte buffers requiring `buffer`, native filesystem syscalls requiring `fs`, pipe/fd duplication syscalls requiring `pipe`, process creation/exec/wait syscalls requiring `process`, environment vector/auxv access requiring `env`, `getrandom` requiring `entropy`, native `arg_count`/`arg` requiring `args`, and foreign calls requiring `ffi` (general operations/handlers are not implemented yet);
- Linux syscall boundary rules in the native backends: path-carrying `str` values are scanned before use as C strings, embedded NUL bytes yield `-EINVAL`/record `errno = 22` in non-trapping syscalls (never silent truncation), legacy `read_file`/`write_file` and out-of-range `sys_envp` indexes trap, and `sys_getdents64` forwards Linux `EINVAL` for zero or too-small positive counts. The process/pipe slice exposes exact Linux x86-64 `pipe2`, `dup`, `dup3`, `fork`, `execve`, and `wait4` primitives with raw `-errno` scalar results or positive-`errno` typed records; `dup3` preserves Linux atomic replacement ownership semantics for `newfd`, `wait4` passes a null rusage pointer and preserves the raw wait-status word (including `EINTR` rather than hiding it), and `execve` validates every path/argv/envp byte string for embedded NULs before entering the kernel. `fork` duplicates only the calling thread as Linux specifies; because Heme has no fork-safe allocator/thread-runtime abstraction yet, the child side is intended to perform only direct fd syscalls and `execve` before touching higher-level runtime facilities (this invariant is documented, not yet machine-enforced);
- explicit `foreign "C"` declarations for the LLVM backend, including scalar integers and doubles, opaque pointer pass-through, checked string marshaling, and static object/archive linking;
- direct WebAssembly binary emission;
- direct static x86-64 Linux ELF machine-code emission, including direct open/read/write/close syscalls for file effects;
- validated WebAssembly modules, with bulk memory for scoped reuse and memory64 for the optional 64-bit target;
- SQLite content-addressed definition ingestion;
- zero-copy worktree metadata;
- semantic three-way merge at definition granularity plus simple independent statement edits;
- wrapping fixed-width `i32` arithmetic in the native backend, `i64` literals/arithmetic/comparisons, explicit `i32`/`i64` conversions, and heterogeneous nested tuples plus order-normalized structural records plus recursive nominal enums stored directly in memory, with exhaustive compile-time `match` checking;
- bit shift operators `<<` (left shift), `>>` (arithmetic/sign-extending right shift), and `>>>` (logical/zero-filling right shift) for matching `i32` or `i64` operands (`(i32, i32) -> i32`, `(i64, i64) -> i64`), left-associative at shift precedence (tighter than `< <= > >=`, looser than `+ -`), with shift counts masked modulo bit width (`rhs & 31` for `i32`, `rhs & 63` for `i64`; never trapping or producing poison) consistently across constant folding, `comptime`, native x86-64, WASM, TIR-WASM, and LLVM backends;
- relative file imports loaded once with circular-import rejection;
- tests proving both WASM validation and native execution;
- native frameless emission for simple functions, linear-tail-recursion reassociation and direct-mapped runtime memoization for qualifying pure integer recurrences, memoized partial evaluation of pure scalar literal calls, and unreachable-function removal;
- a first Heme-written backend/driver that compiles scalar expressions, strings, arrays, tuples, records, recursive enums/matching, locals, loops, direct calls, and recursive functions directly into executable static ELF files end to end, with a verified stage2/stage3 compiler-generation fixed point.

Remaining work includes full effects, proofs about strings and floats, proof terms in Heme, dependent types, metaprogramming, generalized ADT patterns, general ownership and freeing, asynchronous I/O, broader GPU support, full WASI, whole-program optimization, more general semantic merging and full compiler self-hosting.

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
- more precise diagnostic spans and suggested edits.

### M2 — affine/quantity system

- nonlexical lifetimes and safe disjoint indexing;
- quantity-polymorphic types;
- move/copy/drop semantics;
- arena/region allocation;
- no-GC runtime core.

### M3 — effects and concurrency

- algebraic effect rows/handlers;
- capability values;
- effectful scoped tasks, cancellation and channels;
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
- adaptive CPU scheduling;
- additional SIMD patterns and Wasm SIMD;
- GPU reductions, tiling and additional kernel types;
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
