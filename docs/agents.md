# Heme for agents and editor tools

The bootstrap CLI works offline. Ask the installed binary what it supports.
The self-hosted compiler implements a smaller language subset. Use the Rust
bootstrap for strict checking, named tasks, package commands and GPU output.
Check the exit status and parse standard output as JSON when using `--json`.
The discovery commands read compiler data without executing a Heme program.

```sh
heme capabilities --json
heme std --json
heme std --find matmul --json
heme std --find text_count_byte --json
heme std matrix --json
heme std vector --source
```

`capabilities` reports its schema version, supported targets, effects, resource
limits, task features and standard modules. Each standard module lists an
import statement, its declared effects and whether strict checking accepts it.
A name or a case-insensitive function search adds parameter types, result
types, effects, locations, public aliases and enum variants. The `signature`
preserves the source spelling, including aliases. `documentation` contains
comments immediately preceding the declaration. Use the typed fields for automation.

## A short feedback loop

```sh
heme new hello --json
heme check hello --locked --symbols
heme test hello --locked --json
heme test hello --filter sum --fuel 50000 --json
```

The starter includes a test. Add `fn test_name() -> bool` functions to files
reachable from the entry point. A false result, trap, budget exhaustion,
invalid test signature or empty selection makes the command fail. A failing
test does not prevent a later test from running. Imported test functions
participate too. Use `--filter` to match a substring of the function name.
When a call fails, its `results` entry includes a `code` and an `error`.
The corresponding `diagnostics` entry gives the function declaration
location and advice. The location identifies the entry point, which can
be different from the expression that trapped.

For a quick experiment, pass a single UTF-8 file on stdin. Only embedded
`std:` imports are available in this mode.

```sh
printf '%s\n' 'fn square(x: i64) -> i64 { x * x }' |
  heme check - --strict --allow pure --symbols
printf '%s\n' 'fn square(x: i64) -> i64 { x * x }' |
  heme eval - --fn square --arg 12 --json
printf '%s\n' 'import "std:vector"; fn main() -> f64 { norm64([3.0, 4.0]) }' |
  heme eval - --json
```

`eval` takes positional `--arg` values in declaration order and defaults to
`main`. It accepts `i32`, `i64`, `bool`, `f32` and `f64` parameters and results.
A successful call returning false is a valid evaluation. Each result includes
its type. Signed 64-bit values are decimal strings to preserve all bits and
non-finite floats are strings. Finite floats are JSON numbers.

### Execution boundary

| Operation | What it permits |
| --- | --- |
| `check` | Parse and type check. With a path, it reads local imports and package metadata. |
| `eval` and `test` | Strictly checked, effect-free entry points in fresh Wasm32 instances. No host imports, at most 64 MiB of linear memory and 10 million Wasmi fuel units per call by default. |
| `gpu` | Generate shader text or JavaScript. The host chooses the device and submits the workload. |
| `build`, `llvm`, `run` | Native toolchain or normal host process privileges. Only run programs and linked objects you trust. |

The interpreter translates the selected code before metering. Fuel counts
execution work. It does not measure elapsed time or bound
compiler resources. The valid per-call range is 1 through 1,000,000,000.
The CLI limits stdin to 4 MiB. Larger inputs require a path. The parser
checks syntax nesting and expression height separately. Projects and file
paths can read local files, so use stdin for isolated snippets. For hostile
inputs, put the compiler in an OS sandbox with its own time, memory and
filesystem limits.

For pure scalar or unit functions whose arguments cannot retain temporary
addresses, the Wasm compiler clears private storage and restores the heap
cursor on return. Eligible scalar workers recycle scratch space after
each element. Pointer results and stores of references into caller-owned
buffers require longer lifetimes. [Regions.lean](../proofs/Regions.lean)
checks the interval arithmetic, preservation of earlier bytes and clean
reuse. It assumes the compiler has correctly ruled out escaping references.
This is reuse inside linear memory. Its page count can still grow to the
largest live allocation.

## Read diagnostics

`check --symbols` implies JSON. On success, `symbols` contains the function
name, file, line, column, parameters, result type and effects. On failure,
use `diagnostics[].code` for dispatch and `message` and `help` for the repair.
Positions start at 1 and columns count UTF-8 bytes. A missing location means
the issue applies to the input as a whole. Exit 0 means success, 1 means a
program or execution failure, and 2 means a command-line usage error.

| Code | What to inspect |
| --- | --- |
| H0000 through H0004 | Options, lexing, parsing, loading or nesting depth |
| H0100 through H0102 | Types, conflicting borrows or missing effects |
| H0200 | The allowed effects and strict profile |
| H0210 through H0215 | Moves, active loans, loop paths, repeated owners and escaping views |
| H0300 | Manifest, local import graph and dependency pins |
| H0400 | Entry point and evaluation arguments |
| H0401 | A test returned false |
| H0402 | Per-call fuel exhausted |
| H0403 | Memory growth denied |
| H0404 | Runtime trap, including an invalid index or exhausted stack |
| H0500 | Task scope, captures, effects and joins |
| H0600 | The selected GPU kernel and supported types |

## Ownership and tasks

Projects always enable strict checking. Use `--strict` on a standalone file
for the same checks. A fixed array, a writable slice and a value containing
one have a single owner. Passing such a value by value transfers ownership.
Use a shared slice for a read-only operation or an exclusive parameter for a
mutation. A call returning a possible view into a buffer may consume the
owner. A loan cannot outlive its lexical scope. A loop must restore an
owner it consumes on every path back to its condition.

Moves of named record fields and tuple members are independent. Taking
`pair.left` leaves `pair.right` usable. The parent `pair` cannot be passed
as a whole until you replace it. Taking a writable element from an array
by index is forbidden.

[Ownership.lean](../proofs/Ownership.lean) checks which field paths conflict,
how reachable branches combine and which moves a loop can carry into its
next iteration. It assumes the compiler has correctly identified the
bindings, field paths and exits. The integration test generates 972 Heme
programs from these rules and compares the diagnostic codes.

```heme
fn test_fields() -> bool {
  let pair = { left: array(1, 20), right: array(1, 22) };
  let mut a = pair.left;
  let b = pair.right;
  a[0] = a[0] + b[0];
  a[0] == 42
}
```

```heme
fn bump(a: &mut [mut i32]) -> unit { a[0] = a[0] + 1; }

fn test_join() -> bool {
  let mut a = array(2, 20);
  let previous = async { a[0] };
  let other = a[1] + 1;
  let before = await previous;
  bump(&mut a);
  before + other + (a[0] - before) == 42
}
```

Named tasks capture plain values at spawn. Arrays of plain values stay
shared read-only until all readers join. An owned array created by a task
can transfer to its caller. Using arrays with named tasks enables strict
checking for the module, even when the file is standalone. Await a named
task exactly once in its own block, in a binding, standalone statement,
return or final expression. Complete pending tasks before effects or exits.
`await [async { a }, async { b }]` produces results in source order.
See [tasks.heme](../examples/tasks.heme).

Hosted LLVM on macOS and Linux with libc can overlap named tasks in a
bounded pool. Nested or saturated work can execute inline. Wasm and
freestanding targets complete named tasks eagerly. Groups use the target's
`par_map` implementation. Tasks are pure CPU computations. There are no
detached tasks, asynchronous I/O operations or cancellation handles.

Strict mode excludes raw pointers, foreign code and the `memory` and `ffi`
effects. It is conservative about indexed storage and escaping views.
Heme still lacks general lifetime inference and deterministic destructors.
Standalone files without strict checking retain the legacy alias rules.
Use `--allow pure` or an explicit list such as `--allow args,console` to narrow
the declared effects of the entire imported program.

## Byte streams

For a pure count in `[start, end)`, use `str_count_byte(text, byte, start, end)`.
For the full string, use `text_count_byte(text, byte)` from `std:text`.
Look up `byte_count` and `buffers.signatures` in `heme capabilities --json`.
The [checked byte operations](checked-bytes.md) need no raw pointers.
Use the `buffer` effect for mutable mappings, close each one once and
treat all its local copies as closed afterwards.

`std:io` works with strict ownership. Use `io_read_some(fd, capacity)` for
one chunk and `io_write_all(fd, data)` to finish a write, including short
writes. `io_stdout` and `io_stderr` return zero on success or an errno.
All four functions require the `fs` effect. The [hcat example](../examples/hcat.heme)
uses only `args` and `fs`, including when copying binary data.

```sh
heme std io --json
heme check examples/hcat.heme --strict --allow args,fs --json
heme check examples/hwc.heme --strict --allow args,fs --json
heme check examples/hjq.heme --strict --allow args,fs,buffer,process --json
```

## Local packages

```sh
heme new calc --lib
heme pkg add hello calc --json
heme pkg tree hello --json
heme pkg verify hello --json
```

Put this in `hello/main.heme` to use the generated library.

```heme
import "pkg:calc";
fn test_answer() -> bool { twice(21) == 42 }
fn main() -> i32 { if test_answer() { 0 } else { 1 } }
```

```sh
heme check hello --locked --json
heme test hello --locked --json
```

`heme.json` names the package, its exact three-part version, entry file,
allowed effects and local dependencies. Each dependency has a name, version
and relative directory path. `pkg add` takes paths relative to the command's
working directory and stores a path relative to the project. Symbols still
share a flat namespace. Use distinctive exported names.

The root `heme.lock` records SHA-256 pins for dependencies and their
transitive source imports. Builds check the same source bytes they compile.
The root's own files remain editable. Changing an imported dependency requires
reviewing the diff and explicitly running `heme pkg lock hello` before a new
build. `pkg verify` checks pins. `check` also checks types and effects.
`--locked` requires a project and a lock even when it has no dependencies.
Remove the import before `heme pkg remove hello calc`.

The direct Linux emitter can build a locked project on any supported host.
Verify the resulting ELF against the same project or an explicit source file.

```sh
heme native hello --locked --allow pure -o sample-linux
heme artifact verify sample-linux --source hello --locked --allow pure
```

The verifier recompiles the supplied project and compares the executable
and manifest without running the program. `artifact apply` checks both
`--base` and `--source` against their own locks and the requested policy.

Resolution reads local packages without a registry, install hooks or network
access. A lock protects integrity relative to a trusted file. It does not
authenticate a publisher. Inspect the manifest, allowed effects and lock
together. The [numerics guide](numerics.md) covers matrices, SIMD, images
and WebGPU.
