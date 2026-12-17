# Heme preview measurements

Measured on an Apple M4 running arm64 macOS with Apple Clang 21.0.0,
Rust 1.100.0 and Node.js 22.23.2. These are local medians. Each comparison
uses a different earlier build to isolate a particular change. The timing
files include the exact binary or compiler digests. Linux emulation and
software shader tests provide correctness evidence only.

## Single-threaded matrix multiplication

The [Heme](../benchmarks/matrix/bench.heme) and
[Rust](../benchmarks/matrix/bench.rs) programs multiply row-major `f32`
matrices with the same inputs, four-term grouping and order of addition.
Timing covers allocation of the result and multiplication. Each program
hashes every output element's bits after timing. All digests matched.

| Rows × inner × columns | Earlier Heme | Heme with SIMD | Rust |
| --- | ---: | ---: | ---: |
| 127 × 129 × 131 | 0.107 ms | 0.084 ms | 0.084 ms |
| 255 × 257 × 259 | 0.882 ms | 0.904 ms | 0.890 ms |
| 256 × 256 × 256 | 0.865 ms | 0.773 ms | 0.759 ms |
| 384 × 384 × 384 | 3.080 ms | 2.611 ms | 2.578 ms |
| 512 × 512 × 512 | 7.035 ms | 6.096 ms | 6.065 ms |

The earlier compiler predates explicit float vector batches and alignment.
The new build cut time by 13.3% on the largest shape. The second shape
took 2.5% longer. Rust's unrounded medians were 0.2–1.9% faster across
these cases. Small differences can move between runs. This comparison
covers one CPU algorithm. It says little about other programs or tuned BLAS.

[All 33 samples per program and size](benchmarks/matrix-macos-arm64.json)
use rotating process order after three warmups. The release compiler also
reproduced the timed Heme executable byte for byte.

```sh
cargo build --release --locked --bin heme
python3 benchmarks/matrix/measure.py --rounds 33 --json
```

Add `--before /path/to/older/heme` for the third column of samples.

## Integer series

[All 21 paired samples](benchmarks/series-macos-arm64.json) use the
[same runner](../benchmarks/affine/measure.cjs) and program before and
after the linear and square-sum optimizations. This earlier build already
optimized plain index sums. Each series uses wrapping arithmetic.

| Workload | LLVM before | LLVM after | Wasm32 before | Wasm32 after |
| --- | ---: | ---: | ---: | ---: |
| Weighted sum over `0..80000003` | 1.123 ms | 1.134 ms | 23.194 ms | <0.001 ms |
| Sum of squares over `317..80000003` | 1.101 ms | 1.097 ms | 21.160 ms | <0.001 ms |
| Rolling byte scan | 2.463 ms | 2.484 ms | 7.949 ms | 7.876 ms |
| Sum of 3,000,003 array entries | 2.592 ms | 2.696 ms | 2.432 ms | 2.526 ms |

Heme replaces the two series with fixed-cost formulas. LLVM process
times include launch and exit. The runner compares the low seven bits
of the exit code. The Wasm runner checks the full signed 32-bit value.
It batches up to 262,144 fast calls per sample, including JavaScript
call overhead. The array control took about 4% longer on both targets
in this run. See [the arithmetic and proofs](affine-loops.md) for limits.

## Temporary arrays in WebAssembly

Both [stress tests](../tests/fixtures/regions.heme) use 128 successive
1 MiB temporary arrays. The earlier build needed 2,049 Wasm pages
(134,283,264 bytes) for each test in a fresh instance. Reusing private
storage reduced that to 17 pages (1,114,112 bytes) for both ordinary calls
and `par_map` workers. This measures linear memory size. The host's RSS
includes additional costs. The compiler clears dead bytes before reuse.

```sh
target/release/heme compile tests/fixtures/regions.heme --strict -o regions.wasm
node - <<'JS'
const m = new WebAssembly.Module(require("node:fs").readFileSync("regions.wasm"));
for (const name of ["test_recycle", "test_workers"]) {
  const e = new WebAssembly.Instance(m).exports;
  if (e[name]() !== 1) throw Error(name);
  console.log(name, e.memory.buffer.byteLength);
}
JS
```

## Strict byte streaming

The earlier `hcat` managed its own raw buffer. The checked build uses
`io_read_some` and `io_stdout` with 512 KiB reads and a scalar helper
that releases each chunk. Both builds produced the same bytes from files
and stdin, including embedded zero bytes. The measured checked binary
matches the one in the Apple Silicon archive.

| Input | Earlier median | Strict median | Median peak RSS for each |
| --- | ---: | ---: | ---: |
| 64 KiB | 2.019 ms | 1.981 ms | 1,540,096 bytes |
| 16 MiB | 2.942 ms | 2.920 ms | 1,998,848 bytes |
| 64 MiB | 6.114 ms | 6.047 ms | 1,998,848 bytes |

[All 31 paired samples](benchmarks/stream-macos-arm64.json) measure process
launch through exit with a cached input file and output sent to `/dev/null`.
Each input repeats the byte values 0 through 255. Process order alternates
after four warmups. macOS `wait4` supplies peak RSS in bytes. The small
timing differences give no clear evidence of a speed change.
