# Heme progress report

Current integration point: `main` at `d52378a` (`Add pure-Heme regex matching to hfd (#82)`), plus merged PRs through #82.

## Non-negotiable direction

Heme is a real compiled programming language, not a wrapper, transpiler, macro layer, or DSL over another language. Rust is temporary bootstrap scaffolding only. LLVM and WebAssembly are backend targets, not the definition of the language. Performance statements must be workload-specific, reproducible, and include losses; never claim universal superiority over C, C++, Rust, Blood tools, ripgrep, jq, or awk.

## What is working now

### Compiler and runtime

- Direct x86-64 static Linux ELF backend with custom `_start`, direct syscalls, no libc, small binaries, scoped heap reset, recursive-call optimizations, in-place arithmetic, tail calls, and slotted machine-artifact layout.
- LLVM backend emitting textual LLVM IR compiled with `clang -O3`, with lazy/zero-fill heap optimizations, typed syscalls, static no-libc linking, and a capability-gated x86-64 SysV C FFI slice.
- Direct WebAssembly backend with wasm32 default and wasm64/memory64 support. wasm32 remains the recommended default below 4 GiB; wasm64 is for large-memory/capability work and is not inherently faster.
- Initial WebAssembly component-model support: WIT generation, scalar canonical ABI, and byte strings represented honestly as `list<u8>` rather than Unicode WIT `string`.
- Typed Linux syscall foundation across direct-native and LLVM: files, `statx`/`openat2`/`openat` raw-pointer forms, directories, entropy, environment/auxv, pipes, process creation/exec/wait, shared memory, atomics, and scoped heap behavior.
- Structured process-parallel runtime primitives used by the CLI tools.
- Self-hosted compiler pipeline and typed-IR backends exist and are covered by the release suite; Rust remains bootstrap infrastructure.
- Machine-artifact observer validates canonical fixed-capacity function slots and metadata. Transactional byte editing is not implemented yet.

### Pure-Heme CLI tools

All of these are implemented in `.heme` source, not host-language wrappers:

| tool | current status | important remaining gaps |
|---|---|---|
| `hgrep` | Parallel recursive fixed-string grep; count/files/print benchmark cores; exact-output validated against `bgrep`/`rg` on covered cases | no full regex/PCRE/compression/encoding/ignore/json/vimgrep surface yet |
| `hfd` | Parallel fd-style finder; regex/fixed/glob matching, ASCII smart case, `-i`/`-s`, hidden controls, extensions, all practical `-t` types, min/max/exact depth, NUL output, multiple roots | no ignore-file semantics, full fd regex syntax, owner/size/time filters, exec modes, tracked mode, follow semantics, color/details |
| `hdu` | Parallel disk usage scanner; exact GNU `du -k -s` totals on benchmark corpora; exact `(dev,ino)` hardlink dedup; `-x` filesystem boundary support | no ranked/default top-N view, TUI, full JSON/ncdu export/import, extension breakdown, tree/flat output, excludes, dereference modes, threshold/unit complete surface |
| `hawk` | Parallel validated integer-field awk benchmark core; very fast on sum/count CSV workloads | not POSIX awk: no full grammar, floats, regex FS/RS, arrays, user functions, printf, getline, ranges, CSV quoting |
| `hjq` | Parallel validated select/projection jq benchmark core; byte-exact on tested NDJSON workloads | no full jq grammar, arrays/composites, update operations, sort/group/unique, regex, slurp/raw modes, streaming, variables/functions |
| `hcat`, `hwc` | Small validated CLI apps; `hcat` streams in bounded memory | simple apps, not the main Blood-compatibility targets |

### Pure-Heme regex library

`examples/lib/regex.heme` is a real Heme implementation of:

- literals and escaped literals
- `.`
- ASCII/byte character classes, ranges, and negation
- concatenation
- alternation
- grouping
- `*`, `+`, `?`
- `^` and `$`
- Thompson NFA execution with exact-byte semantics
- ASCII case-insensitive matching used by `hfd`

Validated with `examples/rxtest.heme` and `examples/rxci.heme` on both LLVM and direct-native backends, plus differential `hfd`-versus-`bfd` fixtures.

Unsupported regex features include counted repetition `{m,n}`, lookaround, backreferences, Unicode classes, noncapturing/flag groups,`\D`/`\W`/`\S`, and many PCRE/Rust-regex edge cases.

## Benchmark evidence

Compiler microbenchmarks are in `BENCHMARKS.md`; wasm32/wasm64 matrix and caveats are in `BENCHMARKS_WASM.md`. The CLI harness is `scripts/bench_cli_tools.py` and installs tools through `scripts/install_cli_tools.sh`.

Representative merged measurements from the unified harness on the session VM:

| workload | Heme | Blood | ratio |
|---|---:|---:|---:|
| `hgrep` files-with-matches | 47.01 ms | 50.83 ms | 1.08× faster |
| `hgrep` count | 53.05 ms | 66.47 ms | 1.25× faster |
| `hfd` synthetic all | 18.80 ms | 20.43 ms | 1.09× faster |
| `hfd` Cargo all | 17.34 ms | 18.31 ms | 1.06× faster |
| `hfd` Cargo extension | 17.08 ms | 18.74 ms | 1.10× faster |
| `hdu` synthetic | 34.93 ms | 51.16 ms | 1.46× faster |
| `hdu` Cargo | 17.23 ms | 24.35 ms | 1.41× faster |
| `hawk` sum column | 198.69 ms | 1250.12 ms | 6.29× faster |
| `hawk` count records | 127.77 ms | 528.50 ms | 4.14× faster |
| `hjq` select/project | 40.33 ms | 106.80 ms | 2.65× faster |

Newer local one-round checks after `hfd` regex integration still showed literal `hfd` faster than `bfd`; some regex workloads are close but slightly slower. Treat those regex numbers as noisy until rerun with `--rounds 5` or more.

Compiler microbenchmark state in `BENCHMARKS.md`: Heme LLVM wins all 10 measured small workloads in the recorded run; direct-native wins/ties most but still loses `tak_argv` recursion and `array_sum_argv` vectorization. These are narrow reproducible workloads only.

## Recent merged compatibility PRs

- PR #80: exact `statx` device metadata, cross-device hardlink-safe `hdu`, and `hdu -x`.
- PR #81: expanded `hfd` depth, type, glob, multi-root coverage.
- PR #82: pure-Heme regex engine, regex default matching, fixed-string mode, and ASCII smart case in `hfd`.

## Validation commands

Use the serial release suite for integration validation:

```sh
cargo test --release -- --test-threads=1
```

Useful focused checks:

```sh
cargo test --release --test syscall_tests -- --test-threads=1
cargo run --release --bin heme -- llvm examples/rxtest.heme -o /tmp/rxtest && /tmp/rxtest
cargo run --release --bin heme -- native examples/rxtest.heme -o /tmp/rxtest-native && /tmp/rxtest-native
python3 scripts/bench_cli_tools.py --rounds 5
scripts/install_cli_tools.sh
```

The unified CLI benchmark harness exits nonzero on correctness mismatches; keep it that way. Do not weaken correctness gates to improve timings.

## Laws and generic enums

- `src/prove.rs` translates laws to Lean. Anything it cannot translate exactly must stay an error. `lean_definitions_agree_with_compiled_code` compares the translation with Wasm.
- `src/driver/laws.rs` accepts a proof only if Lean exits cleanly and names no axiom beyond its three standard ones, SAT certificates and laws listed in `using`.
- Run `cargo test --release --test law_tests -- --include-ignored` after changing either file or the pinned Lean version.
- `src/prove/loops.rs` turns each loop into a recursive Lean definition that is opaque outside its own proof. `heme prove` relies on strict ownership, since the array model has no aliasing.
- The self-hosted frontend does not parse laws, loop claims, quantifiers, generic enums, `?` or guards.

## Important correctness model

- Heme arrays/slices are reference-like mutable memory. Rebinding a mutable slice copies the reference, not the elements. Transformations must preserve object identity/aliasing.
- Heme strings are immutable, length-prefixed byte strings with a NUL terminator. They are not Unicode WIT strings.
- Exact-width `i32`/`i64` arithmetic is wrapping and documented.
- Linux path syscalls must reject embedded NULs rather than truncating silently.
- `read`/`write` can be short; loops are mandatory.
- `sys_statx` records now include `dev_major`/`dev_minor`; hardlink identity must use `(dev_major, dev_minor, ino)`, not inode alone.
- `sys_openat`/`sys_openat2` raw pointer forms assume already NUL-terminated byte addresses.
- Parallel output must preserve deterministic or documented ordering; do not trade correctness for speed.

## Restricted PRs / process warnings

PRs #27 and #30 are part of a restricted stack. Do not manually retarget, merge, enqueue, or bypass the stack restriction for them.

Do not use Devin Review or child sessions unless the user has quota and explicitly wants it. The durable user preference is SWE 2.1 for child/review sessions when child sessions are used, but recent operation was parent-only because quota suspended children.
