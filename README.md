# Heme

Heme is an experimental systems language inspired by [Blood](https://blood-lang.org/) and [Bend](https://bend-lang.org/). It combines checked effects, content-addressed definitions and semantic merges with native and WebAssembly compilation.

**Developer preview** · [Lean proofs](proofs/) · [Agent guide](docs/agents.md) · [Numerics](docs/numerics.md) · [Seven CLI tools](docs/cli-tools.md) · [Measurements](docs/preview-measurements.md)

```heme
fn sum(values: [i32]) -> i32 {
  let mut result = 0;
  for n in values { result += n; }
  result
}

fn main() -> i32 with console {
  if sum([12, 14, 16]) == 42 { print("hello from Heme\n"); }
  0
}
```

The effect on `main` allows it to print. Adding the same call to `sum` makes the checker reject the program. See the [language guide and design draft](LANGUAGE_SPEC.md) for the distinction between working features and future guarantees about ownership and proofs.

## Get started

Use a current stable Rust toolchain with Cargo and a C compiler for bundled SQLite. LLVM builds require Clang. On macOS, install the Xcode Command Line Tools. Run these commands from a checkout with an unused directory name for your first project.

```sh
cargo install --locked --path . --bin heme
heme --version
heme new hello
heme check hello --locked --symbols
heme test hello --locked --json
heme run hello/main.heme
heme build hello/main.heme -o hello/app
./hello/app
```

The starter prints `hello from Heme` and exits successfully. `heme new` leaves existing projects untouched. The same program is in [examples/start.heme](examples/start.heme). Cargo installs into its bin directory, typically `$HOME/.cargo/bin`. To work directly from the checkout, use the following commands.

```sh
cargo build --release --locked --bin heme
export PATH="$PWD/target/release:$PATH"
heme run examples/start.heme
heme run examples/hjq.heme -- -nc '[1,2,3] | map(. * .)'
heme check selfhost/llvm_driver.heme --json --symbols
printf 'fn twice(x: i32) -> i32 { x + x }\n' | heme check - --symbols
```

Use `heme check -` to check a single UTF-8 source buffer without writing a file or running it. Embedded `std:` imports work on stdin. Relative imports and packages require a path. The `--symbols` option includes parameter and result types, effects and 1-based source positions. Columns count UTF-8 bytes.

## Agents, safety and libraries

```sh
heme capabilities --json
heme std --find matmul --json
heme test examples/tasks.heme --json
printf 'import "std:vector"; fn main() -> f64 { norm64([3.0, 4.0]) }\n' | heme eval - --json
```

New projects check ownership and effects and pin local dependencies in `heme.lock`. On standalone files use `--strict` to check moves and loans and exclude raw pointers, memory effects and FFI. Add `--allow pure` to prohibit all declared effects. These checks are a preview. Heme still lacks general lifetime inference and destructors.

For an agent running pure functions, `heme test` and `heme eval` use fresh Wasm instances with no host imports and per-call memory and fuel limits. Native programs run with host privileges. See the [agent guide](docs/agents.md) for diagnostics, local packages, task lifetimes and execution limits. The [numerics guide](docs/numerics.md) covers vectors, matrix operations, SIMD, GPU kernels and pure PNG encoding.

## Run a native program

`heme run` passes arguments after `--` to a fresh child process and returns its exit status. `heme build` writes a standalone executable. The default name is the source path without its extension. The executable entry point takes no parameters. An `i32` or `i64` yields the process status, `true` yields 1, and `false` and `unit` yield 0. Use `arg_count()` and `arg(i)` with the `args` effect for command-line arguments.

| Host | Default for `build` and `run` | Other outputs |
| --- | --- | --- |
| Apple Silicon macOS | LLVM and Clang, arm64 Mach-O | x86‑64 Mach-O with the Apple SDK, Linux ELF, Wasm |
| Intel macOS | LLVM and Clang, x86‑64 Mach-O | arm64 Mach-O with the Apple SDK, Linux ELF, Wasm |
| x86‑64 Linux | Direct static ELF | LLVM and Clang, Wasm |

Choose `--backend llvm` explicitly on Linux to use LLVM. Foreign calls and linked objects require LLVM. Standalone LLVM runs can reuse a verified executable for unchanged inputs. The cache is private to the user under the temporary directory, with limits of 64 entries and 128 MiB. Projects, explicit policy checks, linked objects and foreign declarations bypass it. Use `--no-cache` to force a rebuild.

`heme check --json` reports diagnostics with file names, 1-based line numbers and UTF-8 byte columns when available. Add `--symbols` to get function signatures, effects and source locations on success.

## Choose a target

```sh
heme llvm examples/fib.heme -o fib-host
heme llvm-ir examples/fib.heme --target macos-arm64 -o fib-arm.ll
heme llvm-ir examples/fib.heme --target macos-x86_64 -o fib-intel.ll
heme native examples/fib.heme -o fib-linux
heme compile examples/fib.heme -o fib.wasm
heme compile examples/fib.heme --target wasm64 -o fib64.wasm
heme wit examples/fib.heme -o fib.wit
heme component examples/fib.heme -o fib.component.wasm
heme gpu examples/gpu.heme --fn gpu_matmul32 --js -o product.mjs
```

`heme native` always emits x86‑64 Linux ELF with a manifest. `heme llvm` keeps the sibling `.ll` file. Linux LLVM builds are freestanding static executables. Linking one from macOS also needs an x86‑64 Linux-capable Clang and LLD. Mac executables link to libSystem. Linux-flavored syscall primitives on Darwin use a platform adapter. [Platform notes](docs/syscall-roadmap.md) describe the limits.

Wasm defaults to wasm32. Use memory64 for address space. The component encoder supports scalar boundaries and wasm32 exports with byte strings, read-only slices, tuples, records and nonrecursive enums. Heme strings are bytes, so WIT uses `list<u8>`. Composite capability imports beyond byte strings, fixed arrays at component boundaries and composite wasm64 glue remain open.

## Tools written in Heme

| Program | Example |
| --- | --- |
| `hfd` | `hfd -e heme '' examples` |
| `hgrep` | `hgrep -F -l 'fn main' examples` |
| `hdu` | `hdu -s -k examples` |
| `hawk` | `hawk -F, '{ s += $2 } END { print s }' data.csv` |
| `hjq` | `hjq -c 'select(.status >= 400)' access.ndjson` |
| `hwc` | `hwc -lwc examples/fib.heme` |
| `hcat` | `hcat examples/fib.heme` |

```sh
PREFIX="$HOME/.local/bin" scripts/install_cli_tools.sh
```

The installer stages all seven programs before installation. `HEME_BACKEND=best` selects LLVM on macOS. On x86‑64 Linux it chooses direct ELF for `hdu` and LLVM for the other tools. See [CLI features and limits](docs/cli-tools.md) for compatible options and differential tests.

## Benchmarks and verification

The [preview measurements](docs/preview-measurements.md) compare matrix
multiplication with Rust, show the cost of integer loops before and after
optimization, and report the memory used for streaming and temporary arrays.

The bootstrap compiler speeds up counted integer updates, weighted range sums, sums of squares and rolling hashes. See [Lean proofs, compiler checks and paired timings](docs/affine-loops.md) for the exact loop shapes and limits. A [separate proof](proofs/Simd.lean) covers the partition of independent updates into vector batches and a scalar tail. Lean is optional for building and using Heme.

See [earlier native benchmarks](BENCHMARKS.md) for the original workload definitions. [WebAssembly measurements](BENCHMARKS_WASM.md) have a separate methodology.

```sh
cargo test --release --locked -- --test-threads=1
scripts/bootstrap_selfhost.sh
```

The six [Lean files](proofs/) cover affine loops, SIMD batches, ownership,
memory regions, CRC-32 and Adler-32. To check the proofs and compare
Lean-generated cases against compiled Heme, install the [pinned Lean
version](proofs/lean-toolchain) and run

```sh
cargo test --release --locked --test affine_tests --test matrix_tests \
  --test graphics_tests --test region_tests --test ownership_tests \
  -- --include-ignored --test-threads=1
```

These proofs cover specific arithmetic, batching, checksums, ownership and
memory reuse rules. The compiler's choice of when to apply each rule still needs
independent testing.

The [Heme-written compiler](SELF_HOSTING.md) includes its own lexer, parser, checker, typed IR and code generators. The LLVM driver can rebuild itself on the host. The Rust bootstrap remains the reference CLI and implements additional runtime, codebase and FFI features.

## Verifiable Linux artifacts

The direct emitter puts functions after a 43-byte startup routine in deterministic slots of `max(16, align_up(used_bytes + 8, 16))` bytes. A slot has 8–23 spare bytes filled with `0xCC` trap instructions. The slot digest includes those bytes. `def_hash` identifies the source definition.

```sh
heme native old.heme -o app
heme artifact observe app --range fn:add --pretty
heme artifact verify app --source old.heme
receipt=$(heme artifact apply app --base old.heme --source new.heme --range fn:add -o update)
heme artifact verify update/program --source new.heme
heme artifact rollback update --expect "$receipt" -o restored
```

The edit must change only the named function and preserve its machine-code length and all other slots. The verifier rebuilds from source. Use a project directory or an explicit source file with `--source` and `--base`. Add `--locked` to require valid package locks for each input. Apply and rollback each publish a new directory containing the program, its predecessor, both manifests and a receipt. The input stays intact. Keep the printed SHA-256 digest separately for rollback. A digest checks integrity and provides no author authentication.

## C interop

```heme
foreign "C" fn scale(x: f64, factor: f64) -> f64;

fn main() -> i32 with ffi {
  i32(scale(10.5, 4.0))
}
```

Save this as `program.heme`, then build it with a C object.

```sh
printf '%s\n' 'double scale(double x, double k) { return x * k; }' > scale.c
clang -O2 -ffreestanding -fno-builtin -c scale.c -o scale.o
heme build program.heme --link scale.o -o program
./program                               # exits 42
```

- The bootstrap LLVM backend uses the target C ABI. Use matching-architecture objects or archives. `linux-x86_64` uses `-nostdlib -static`, so supply any required dependencies. On a Linux host, select `--target linux-x86_64-libc` to link libc, pthreads and libm. The Linux runtime supplies `memcpy`, `memmove` and `memset`.
- Parameters accept `i32`, `i64`, `f32` (C `float`), `f64` (C `double`), `ptr` and `str`. Results accept the four numeric types, `ptr` and `unit` (C `void`). A Heme unit value can be bound after the call. Booleans, structs, variadic calls, slices and foreign string results remain unsupported.
- The linker symbol equals the declared name. Reserved intrinsic names cannot be redeclared. `ffi` marks an explicit trust boundary. Foreign code runs with the permissions of the program.
- `str` arguments are temporary NUL-terminated byte buffers. Embedded NULs trap. Never retain these pointers or free Heme-owned storage. Raw pointer operations require the caller to establish lifetime, bounds and access rights.
- Direct ELF, Wasm and the self-hosted frontend reject foreign declarations. Codebase ingestion and semantic merge also reject modules with foreign declarations.

## Definition history

```sh
heme ingest examples/fib.heme --db .heme/codebase.db
heme worktree create experiment --parent main --db .heme/codebase.db
heme worktree list --db .heme/codebase.db
heme merge base.heme ours.heme theirs.heme --dry-run --json
heme merge base.heme ours.heme theirs.heme -o merged.heme
```

The SQLite prototype stores definitions and dependency edges by content hash. Worktrees share unchanged data. Three-way merge can reconcile independent changes to expressions, statements and enums. Duplicate declarations are rejected. Check the result with `heme check merged.heme` before using it.

`--dry-run` prints the merged source without opening a database or writing the output. Add `--json` to receive `ok`, `source`, `conflicts` and `error`. A conflict or invalid input returns status 1 and a null source. Invalid command options return status 2.

## Explore the project

- [Progress](PROGRESS.md) and [next steps](CONTINUATION.md)
- [Bootstrap frontend and Wasm](src/compiler.rs), [LLVM](src/llvm.rs), [direct ELF](src/native.rs) and [component encoder](src/component.rs)
- [Self-hosted source](selfhost/), [libraries](lib/), [examples](examples/) and [tests](tests/)
