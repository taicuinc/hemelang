# Heme command-line tools

Each tool is a standalone program under [examples](../examples/). Run one from source with `heme run examples/hfd.heme -- -e heme '' examples`, or install all seven from the repository root.

```sh
PREFIX="$HOME/.local/bin" scripts/install_cli_tools.sh
```

On macOS the installer builds LLVM Mach-O executables. On x86‑64 Linux, `HEME_BACKEND=best` selects LLVM except for direct ELF `hdu`. Choose `llvm` or `native` to force one backend on Linux. Use `HEME_BIN=heme` or an explicit compiler path to skip the Cargo build. The installer runs each staged program with `--version` before moving any executable into the prefix. All seven tools support `--help` and `--version`.

## Strict builds

The installer, browser build, preview packager and benchmark scripts use
`--strict` and the same [effect lists](../scripts/cli-effects.txt).
The compiler rejects raw pointers, foreign calls and undeclared effects.

| Tools | Allowed effects |
| --- | --- |
| `hcat`, `hwc` | `args,fs` |
| `hfd`, `hgrep`, `hjq` | `args,fs,buffer,process` |
| `hdu` | `args,fs,buffer,process,clock` |
| `hawk` | `args,env,fs,buffer,process` |

```sh
heme check examples/hwc.heme --strict --allow args,fs
heme llvm examples/hgrep.heme --strict --allow args,fs,buffer,process -o hgrep
```

`hwc -l` counts bytes in 256 KiB chunks. `hgrep -n` counts intervening
newlines and formats each line number into checked output storage.
`hawk` can decode four ASCII digits at a time when the separators permit it.
`hjq` caches short, validated keys per input piece. It checks the complete
key, parent, closing quote and colon on a hit. See [checked byte
operations](checked-bytes.md) for the contracts, proofs and timing command.

## Search files and contents

```sh
hfd -e heme 'driver' selfhost
hfd -t f -g '*.md' -0 .
hgrep -F -l 'with console' examples
hgrep -Hn -F 'fn ' examples/fib.heme
hgrep -0 -l 'fn main' examples
hgrep -Ei 'fn [a-z_]+\(' examples/fib.heme
hgrep --files examples
```

`hfd [options] [pattern] [roots...]` searches names by default. Use an empty pattern for every entry. Use `-p` to match the full path, `-F` for literals, `-g` for globs and `-s` or `-i` to override smart case. It supports extensions, depths (`-d`, `--min-depth`, `--exact-depth`), multiple roots, NUL output (`-0`), `--strip-cwd-prefix` and `-j` workers. `-t` filters regular files, directories, symlinks, executables, empty files/directories, sockets, pipes and devices. `-H` includes hidden entries, `-I` disables ignore files, and `-u` combines those two switches.

`hgrep` defaults to a fixed string. Use `-E` for a regex and `-i` for ASCII case folding. `-l` lists files with matches, `-c` counts matching lines, and `--files` lists searchable files without a pattern. Stdin and explicit files are byte streams. Recursive search skips files containing NUL unless `-a` is set. `-u` disables ignore files, `-uu` also includes hidden entries and `-uuu` also searches binary files. Use `-j N` to set the worker limit. Output from chunks of one regular file preserves line order. Parallel directory walks have no global path order. Exit status 0 means a match, 1 means no matches and 2 signals an error.

Use `-n` for 1-based line numbers, `-x` for whole lines and `-v` to select nonmatching lines. `-H` always prints filenames and `-I` suppresses them. Use `-0` to put a NUL after each filename. Line numbers remain relative to the start of a file even when a worker processes a later chunk.

When searching one regular file of at least 8 MiB, each worker owns the lines beginning in its byte range. It reads 256 KiB at a time and makes a larger read for a line that spans a whole chunk. Only matching lines wait in the output queue. Counts and filename searches skip that queue. A simple literal `-l` search can finish before starting workers if it finds a match in the first 64 KiB.

Both search tools use `sys_parallelism()` to size their worker pools. With no override, `hfd` uses up to eight workers and `hgrep` uses up to twelve. Use `-j 1` for a serial walk. `hgrep -j 0` restores automatic sizing. `hfd` requires a positive count.

`hfd` finishes each root before starting the next, including repeated roots. It reuses the output buffer and job counters across roots. Output batches hold up to 256 KiB for a regular file and 64 KiB for a pipe or terminal. With multiple workers, paths can arrive in any order within a root. For filenames containing newlines, use `-0` and a NUL-aware reader.

### Ignore precedence

Rules are attached to their directory. Within a source kind, nearer directories override ancestors and the last matching line wins. Source priority from high to low is the tool file (`.fdignore` for `hfd`, `.rgignore` for `hgrep`), `.ignore`, repository `.gitignore` and `.git/info/exclude`. `--no-ignore-vcs` retains the first two. Global Git configuration and arbitrary external ignore files are outside this implementation.

Blank lines and comments, escaped leading punctuation, negation, directory-only patterns, rooted rules, basename matches, bracket classes, `?`, `*` and `**` are handled by the shared [ignore](../examples/lib/ignore.heme) and [glob](../examples/lib/glob.heme) libraries. A pruned directory cannot be searched for a later file-level exception. Re-include its parent directories first.

The [directory reader](../examples/lib/directory.heme) retries interrupted reads. When a complete directory fits in one batch, the walker uses its filenames to skip probes for absent rules. It checks for end of directory before taking that shortcut. Larger directories, uncertain records and non-ASCII dotfiles get the full set of probes. Case variants still go through the filesystem's normal lookup.

### Pattern language

[regex.heme](../examples/lib/regex.heme) compiles a bounded byte-oriented NFA. It supports literals, anchors, dot, alternation, groups including `(?:...)`, classes and C-locale named classes, `\d`, `\w`, `\s` and their uppercase complements, `*`, `+`, `?` and counted repetition. Matching reuses scratch storage. The AWK matcher can select a leftmost-longest span. Patterns longer than 4,096 bytes, invalid expressions, lookaround and backreferences are rejected. Character classification and case folding operate on bytes.

For repeated yes/no searches, `hfd` and `hgrep` can use Shift-And. The compiler packs short alternatives such as `lib[0-9]|src.|File` into a single 32-bit word. Each input byte updates the set of matches in progress. The optimization requires nonempty branches with a combined width of at most 32 bytes. The NFA remains available for patterns with loops, anchors and other unsupported branches, and for AWK's leftmost-longest matches.

`hgrep` checks eight starting positions at once for case-insensitive literals and eligible groups of two to six alternatives. For a group, every branch must have literal bytes at the same two offsets among the first three positions. For example, `init|sys|[0123]xx` can check the second and third bytes. The filter reads only complete words inside each worker's range. The exact matcher checks every candidate, including punctuation and bytes outside ASCII. After eight consecutive probes skip no input, the matcher works directly for the next 16 KiB before trying the filter again.

Use `python3 scripts/bench_regex.py --heme-bin bin/heme` from an extracted preview to compare these optimizations with a control build and `rg` on the same list of paths. This requires Clang, ripgrep and a populated Cargo registry. Pass `--cargo-root DIR` to use another tree.

## Measure disk use

```sh
hdu -s -k .
hdu --top 10 --sort size examples
hdu -d 2 --json --exclude-caches .
hdu --flat --paths-only -0 examples
```

- `-s` summarizes, `-c` adds a total, `-d N` limits displayed depth, and `--top N` limits ranked output. Specify `--sort size`, `--sort name` or `--sort count`.
- Use `-k` or `-m` for fixed units, `-h` or `--si` for readable sizes and `-b` for apparent bytes. `-a` requests apparent size. Allocated and apparent sizes can differ considerably for sparse files.
- Options include `--min-bytes`, `--threshold`, `-E GLOB`, `--exclude-caches`, `--exclude-kernfs`, `-x` for one filesystem, `-l` for repeated hard links and `-L` to follow symlinks with cycle detection.
- Use the device major, device minor and inode together for file identity. Filesystem block accounting and directory sizes vary by host.

Summary scans skip the row storage and output buffer used by ranked reports. Both `hdu` and `hfd` report an allocation failure on standard error and exit with status 2 if their scan buffers are unavailable.

## Process records with hawk

```sh
printf 'a,1\nb,2\na,3\n' | hawk -F, '{s[$1]+=$2} END{print s["a"]}'
hawk -F, -v threshold=50 '$2 > threshold {print NR, $1}' data.csv
hawk -f report.awk first.log category=next second.log
```

`hawk` parses a program once. It handles `BEGIN` and `END`, ordinary and range patterns, field selection and assignment, record rebuilding, `NF`, `NR`, `FNR`, `FS`, `RS`, `OFS`, `ORS`, `RT`, `ARGV`, `ENVIRON`, string and numeric comparisons, concatenation, associative arrays, functions and recursion. Control flow includes loops, `break`, `continue`, `next`, `nextfile` and `exit`. Builtins cover string operations, `split`, `match`, `sub`, `gsub`, math, `printf`, `sprintf`, `getline`, local file redirection and `close`. Repeated `-f`, `-v` and command-line assignments are supported.

Unconditional independent integer reductions over eligible regular files can use `-j N` workers. The fast path checks the total magnitude of the contributions so regrouping cannot round an intermediate sum. Unsupported records, fractional inputs or dependent updates fall back to sequential evaluation. Use `-j 1` to limit workers. A comma field separator splits literal commas and does not parse quoted CSV.

This is a subset of AWK. Shell pipes, `system()`, general GNU extensions and locale-sensitive Unicode behavior are outside the tested surface. The current interpreter uses a 128 MiB primary input window and up to 16 redirected streams with 16 MiB windows. Its variable store reserves 512 MiB of virtual address space. The largest field index is 1,048,575.

## Filter JSON with hjq

```sh
printf '%s\n' '{"status":404,"path":"/docs"}' | hjq -c 'select(.status >= 400) | {path}'
hjq -s 'map(select(.status >= 400)) | length' access.ndjson
hjq -nc --arg name Heme '{"name": $name, "squares": [range(4) | . * .]}'
```

`hjq` handles a stream of JSON values. Filters include paths, array iteration and slicing, optional access, pipes, comma, arithmetic, comparisons, object construction, variables, conditionals, `select`, `map`, `length`, sorting, grouping and string formatting. See [the differential cases](../scripts/check_hjq.py) for tested combinations.

- Use `-c` for compact output, `-r` or `-j` for raw output, `-R` for input lines, `-n` for null input, `-s` to slurp, `-S` for sorted keys, `-a` for ASCII escapes, `-e` to set status from the final output, and `-f` for a filter file.
- Arguments include `--arg`, `--argjson`, `--args`, `--jsonargs` and `--rawfile`. `--raw-output0`, `--unbuffered`, `--tab` and `--indent` control output.
- The ordinary stream reader has a 64 MiB input window per value. Most slurping filters materialize all values. Eligible length and filtered-count plans accumulate counts without retaining the complete input. Simple filters on large regular files can scan independent regions and emit in input order. Ambiguous input returns to the full parser.
- For strings, `indices`, `index` and `rindex` use UTF-8 byte offsets as in jq 1.7.1. For instance, `"éx" | index("x")` returns `2`. The same query returns `1` in jq 1.8.2, which counts code points. String slices in `hjq` use code points.
- The implementation covers a subset of jq. Check exact output for your filters, especially around high-precision numbers, Unicode, error recovery and extension functions.

## Count and copy

`hwc [-lwc] [--] [files...]` counts LF bytes, words separated by ASCII whitespace, and bytes with 64-bit totals. `hcat [--] [files...]` streams 512 KiB chunks through the checked `io` module, retries interrupted or short I/O, and rejects an input that aliases the regular file on stdout, including hard links. Both support `-` and default to stdin.

## Reproduce correctness checks

Run from the project root. The Python suites compare against installed fd, ripgrep, du, wc, cat, GNU awk and jq. The Rust integration tests also include malformed input, directory, pipe and hard-link fixtures.

```sh
cargo test --release --locked --test cli_app_tests -- --test-threads=1
bin=$(mktemp -d)
PREFIX="$bin" scripts/install_cli_tools.sh
python3 scripts/check_cli_tools.py "$bin"
python3 scripts/check_hawk.py "$bin/hawk"
python3 scripts/check_hjq.py "$bin/hjq"
python3 scripts/bench_cli_tools.py --bin-dir "$bin" --extended --rounds 7
```

The benchmark includes Blood by default. Where the Blood executables are unavailable, `--without-blood` runs only the system-tool comparisons. The harness checks every measured invocation and refuses to publish results for a mismatched workload.
