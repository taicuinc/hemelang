# Heme continuation plan

This file is the handoff for the next agent. Start from current `main`, not old session worktrees. Read `PROGRESS.md`, `BENCHMARKS.md`, `BENCHMARKS_WASM.md`, `docs/syscall-roadmap.md`, and this file before editing.

## Immediate priority order

### 1. Finish `hfd` ignore semantics

Goal: make default `hfd` behavior match `bfd`/`fd` on real repositories.

Implement in stages:

1. Parse root `.fdignore`, `.ignore`, and `.gitignore` without weakening correctness.
2. Support comments, blank lines, literal names, `*`/`?`/classes through the existing glob matcher, directory-only trailing `/`, basename-only patterns, and root-relative slash patterns.
3. Add negation `!` only after positive matching is correct.
4. Honor precedence: closer/deeper files override parent files; `.fdignore` outranks `.ignore`, which outranks `.gitignore` as documented by `bfd`.
5. Implement `--no-ignore`, `--no-ignore-vcs`, and `-u` exactly.
6. Differential-test on a fixture with nested ignore files and on a real git repository. Sort outputs before comparison because traversal is parallel.

Implementation notes:

- `hfd` is already parallel and passes matching configuration through `hfd_process_entry`, `hfd_walk_fd`, `hfd_walk_root`, and `hfd_parallel_walk`; adding more scalar/string parameters is verbose but safe.
- Heme strings are immutable. Parse ignore files once before forking rather than reparsing per entry.
- Fixed-capacity arrays are acceptable for a first correct slice, but silently ignoring extra rules is not. Either error loudly or design memory for a documented cap.

### 2. Extend and reuse the pure-Heme regex engine

Current engine: `examples/lib/regex.heme`. Keep it pure Heme.

Next correctness features, in order:

1. `\D`, `\W`, `\S`.
2. Counted repetition `{m}`, `{m,}`, `{m,n}` using AST duplication or a compiler-level repetition construction that preserves exact semantics.
3. Noncapturing groups `(?:...)`; reject unsupported lookaround/backreferences loudly rather than treating them as literals.
4. Escape semantics audit against `bfd`/`rg` for `\.` `\*` `\|` `\(` `\)` `\[` `\]` `\/` and malformed trailing backslashes.
5. Case-insensitive class/property correctness beyond ASCII only if Unicode semantics are deliberately designed.

Performance work:

- Reuse NFA scratch arrays instead of allocating `current`, `next`, counts, and `mark` for every filename.
- Add literal-prefix or required-literal prefiltering only when it preserves regex semantics exactly.
- Benchmark `\.rs$`, `lib|core`, `fn [a-z_]+\(`, smart-case literals, and fixed strings against `bfd` on the Cargo corpus with interleaved rounds.

After `hfd`, integrate the regex engine into `hgrep` line matching. `hgrep` must retain literal fast paths and ordered output. Do not regress the merged fixed-string benchmark wins.

### 3. Build out `hdu` output modes

Current `hdu` is a parallel total scanner, not yet bdu's ranked analyzer.

Practical order:

1. Design a shared-memory or post-processing representation for per-directory aggregate sizes. The current worker stats aggregation only keeps six global counters, so ranked output requires a real format change.
2. Implement `--top N`, `--flat`, `--paths-only`, and `-d/--max-depth` using byte-exact size accounting.
3. Implement size formatting and `-h`, `--si`, `-k`, `-m`, `-b` consistently.
4. Implement `-E` excludes using the same glob engine.
5. Implement `--exclude-caches` (CACHEDIR.TAG) and `--exclude-kernfs`.
6. Implement `-L` symlink dereference carefully; symlink loops must not recurse forever.
7. Implement `--json` summary first, then full ncdu-compatible `-o`/`-f` only with schema tests.

Keep exact hardlink semantics from PR #80: identity is `(dev_major, dev_minor, ino)`. Keep `-x` behavior exact.

### 4. Expand `hawk` toward POSIX awk

Do not claim awk parity until the grammar exists. Recommended slices:

1. Floating-point numbers and correct numeric/string conversion rules.
2. Multiple program actions and pattern/action parsing instead of benchmark-special forms.
3. `BEGIN`/`END` already need exact validation if present; add range patterns.
4. Regex `FS`/`RS` using the Heme regex engine after regex performance improves.
5. Associative arrays, user functions, `printf`, `getline`, `sub`/`gsub`/`match`.
6. CSV quoting only if intentionally supporting a documented extension; do not confuse it with POSIX awk.

Every new grammar slice needs output comparison against `bawk`, `mawk`, and `gawk` on the same input, including exit codes and stderr behavior where practical.

### 5. Expand `hjq` toward jq

Recommended slices:

1. Preserve exact JSON parsing/output semantics before adding filters.
2. Arrays and object construction beyond the current projection core.
3. `|=`, `+=` and update assignment forms.
4. `sort_by`, `group_by`, `unique_by`.
5. `-r`, `-c`, `-s`, `-R`, `-n`, `--arg`, `--argjson` exact output modes.
6. Regex functions only after regex engine maturation.
7. Streaming/memory behavior: keep streaming bounded where `bjq` does; do not regress to whole-input buffering silently.

Validate byte-exact output against both `bjq` and system `jq` on deterministic and randomized NDJSON corpora.

### 6. Close compiler performance gaps

Current documented direct-native gaps:

- `tak_argv`: recursion/codegen loss.
- `array_sum_argv`: scalar direct backend versus GCC vectorization.

Do not special-case benchmark names or inputs. General improvements to register allocation, instruction selection, vectorization, and recursive inlining are appropriate. Update `BENCHMARKS.md` only from real runs.

WASM priorities:

- Keep wasm32 default; wasm64/memory64 is for large-memory capability, not speed below 4 GiB.
- TIR wasm64 has correctness support for large-memory arithmetic, but benchmark claims need separate evidence.
- Component-model composites beyond byte strings are still open.

### 7. Machine-artifact verifier and transactional edits

Current state is fixed-capacity slotted layout plus strict observation. Missing:

- verified equal-length patch application
- transactional edit receipts
- rollback semantics
- stronger provenance linkage

Do not weaken canonical trap-padding or fail-closed observer behavior to make tests easier.

## Reproduction assets used in the prior session

These paths existed on the prior VM and may need recreation elsewhere:

- Blood tools: `/tmp/blood-tools/{bfd,bdu,bjq,bawk}` and `/tmp/bgrep-install/bgrep`
- Cargo corpus: `/home/ubuntu/.cargo/registry/src` (about 179 MiB, 13,718 grep-visible files)
- synthetic fd/du tree: `/tmp/fdtree`
- large CSV: `/tmp/hawkbig.csv` (about 263 MiB)
- NDJSON: `/tmp/access.ndjson`, `/tmp/jrandom.ndjson`

If missing, regenerate deterministic fixtures or use `scripts/bench_cli_tools.py` after installing/rusting crates. Never compare against stale outputs as if they were fresh executions.

## Required validation workflow

Before opening or merging a PR:

```sh
cargo test --release -- --test-threads=1
```

For CLI feature work also run focused exact-output differentials against Blood tools and at least one strong baseline (`fd`/`du`/`mawk`/`jq`/`rg` when available). Then run:

```sh
python3 scripts/bench_cli_tools.py --rounds 5
```

For installer changes:

```sh
PREFIX=/tmp/heme-install-test scripts/install_cli_tools.sh
```

Validate both backends when compiler/runtime/intrinsic behavior changes:

```sh
cargo run --release --bin heme -- llvm <file.heme> -o /tmp/tool-llvm
cargo run --release --bin heme -- native <file.heme> -o /tmp/tool-native
```

## Hard rules for future agents

- Heme tools must remain pure Heme programs. Do not implement the tool in Rust/Python/C and expose a thin `.heme` wrapper.
- Compiler intrinsics are acceptable only as language/runtime primitives; tool-specific algorithms belong in `.heme`.
- Never hardcode benchmark answers, corpus names, input sizes, or outputs.
- Never weaken correctness gates, comparison exactness, or baseline strength to make Heme win.
- Report losses and unsupported surfaces plainly.
- Keep direct-native and LLVM behavior consistent unless a documented backend restriction exists.
- Do not touch restricted stacked PRs #27/#30 manually.
