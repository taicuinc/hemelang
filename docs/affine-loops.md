# Counted integer loops

A loop that updates one integer and advances a counter can often compute its
final value in a few operations. The Rust bootstrap compiler recognizes this
after type checking, so ordinary Heme code benefits without an annotation.
This also applies to the compiler in the browser playground.

```heme
fn advance(n: i32, seed: i32, a: i32, b: i32) -> i32 {
  let mut x = seed;
  for i in 0..n { x = x * a + b; }
  x
}

fn digest(s: str) -> i32 {
  let mut x = 0;
  for byte in s { x = x * 31 + byte; }
  x
}
```

## What changes

The [shared matcher](../src/compiler/affine.rs) recognizes a signed `i32`
counter, an exclusive upper bound and a unit increment. A range `for`
evaluates both endpoints once. A `while` must have a stable bound such as
a local, a literal or the length of a local collection. When the start
is at or above the bound, the original counter and accumulator survive.

| Update | Generated work |
| --- | --- |
| `x += b` or `x -= b` | Multiply the invariant increment by the trip count once. |
| `x += i` or `x -= i64(i)` | Compute the sum of successive counter values once. Both signs work at either width. |
| `x += a*i+b` or `x -= b+a*i64(i)` | Multiply the sum by an invariant coefficient and add the offset times the count. |
| `x += i*i` or `x -= i64(i)*i64(i)` | Compute the sum of squares in a fixed number of wrapping operations. |
| `x = x * a + b`, `x = a * x - b` or `x *= a` | Compose repeated steps by squaring. For invariant coefficients this takes at most 32 rounds. LLVM retains its eight-step unroller for eligible literal-coefficient `while` loops under 64 iterations. |
| `x = x * k + xs[i]` or `for v in xs { x = k * x + v; }` | With an `i32` accumulator and a nonzero literal multiplier, process complete groups of bytes or `i32` elements. The scalar loop handles the remainder. LLVM and direct ELF retain their existing reductions for a multiplier of one. |

A signed `i32` range can have 4,294,967,295 steps. Binary powering consumes
the count with a logical right shift. For a range sum the compiler widens
the endpoints before subtraction, then calculates
`start * n + ((n * (n - 1)) >>> 1)` with 64-bit arithmetic. The triangular
product fits an unsigned 64-bit word even when its signed interpretation
is negative. The result wraps at the accumulator width.

Let `S` be that range sum. The sum of `a*i+b` is `a*S+b*n`. For
squares, summing `(i+1)³ - i³ = 3*i² + 3*i + 1` cancels the intermediate
cubes. The compiler computes `(end³ - start³ - n) * inv3 - S` modulo
`2^64`, where `inv3 = 0xaaaaaaaaaaaaaaab` is the multiplicative inverse
of three. Ordinary signed division by three after overflow would lose
information. Truncation gives the low 32 bits when needed. Empty and
reversed ranges still perform no updates.

[LLVM](../src/llvm/affine.rs) maintains 32 lanes across complete groups
and combines them once using powers of the multiplier. Wasm32, Wasm64
and direct Linux x86-64 can combine eight weighted inputs at a time.
The range check requires a nonnegative start below the bound and a bound
no greater than the collection length. Failing that check runs the
original loop, so an empty range still skips the load and an invalid
access still traps. A grouped load never requires padding.

Calls in the update, changes to the bound, additional assignments and
intermediate observations of the accumulator exclude these transformations.
The existing optimizers can still handle some of those cases. Source hashes,
diagnostics and the Heme-written backends retain their existing behavior.

## Verify the arithmetic

[Affine.lean](../proofs/Affine.lean) uses Lean's built-in bit vectors.
`fast_correct` relates the optimized result and final counter to the
source loop's execution rules. `jump_budget` proves that 32 logical shifts
suffice for every trip count. `range_sum_correct` covers both accumulator
widths. `linear32_correct`, `linear64_correct` and `square_sum_correct`
cover the weighted sums and squares, including negative bounds.
`batch_correct` and `vector_correct` show that the grouped
calculations preserve input order and the result of any scalar suffix.
`batch_bounds` checks signed subscript and counter arithmetic under the
emitted guard. These theorems cover the arithmetic model. Instruction
selection, the Rust matcher and memory layouts are tested separately.

With [the pinned Lean version](../proofs/lean-toolchain) installed, run
the following from the repository root.

```sh
(cd proofs && lean -DwarningAsError=true Affine.lean)
cargo test --release --locked --test affine_tests -- --include-ignored --test-threads=1
```

The [integration test](../tests/affine_tests.rs) runs Lean to generate
48 integer cases and 103 byte-scan results. It compares them with
compiled Heme functions on both Wasm widths. A fuel limit makes a
regression to billions of scalar steps fail quickly. The default Cargo
suite runs the independent wrapping-arithmetic, bounds and
[cross-backend fixture](../tests/fixtures/affine.heme) checks without Lean.

## Measure generated programs

Build two release compilers, saving the first executable before updating
the source tree. Run the [paired benchmark](../benchmarks/affine/measure.cjs)
with Clang and Node.js available.

```sh
cargo build --release --locked --bin heme
node benchmarks/affine/measure.cjs --before /path/to/previous/heme --after target/release/heme --rounds 21
```

The script compiles the same sources with both compilers, excludes three
warmups, alternates execution order and checks every result against a
scalar JavaScript calculation. LLVM times include process launch and exit. The runner checks the
seven-bit exit status outside the timed region. Wasm32 timings measure calls to
exports on an instantiated module. Short, allocation-free calls are
batched to reduce timer noise. The script records calls per sample,
binary sizes, compiler and source digests, and the individual timings.

### Apple M4 measurements

See the [preview measurements](preview-measurements.md) for weighted sums,
squares, array controls and the raw samples from the newer compiler.

These historical results predate the weighted and square-sum cases.
They are medians from [21 paired samples](benchmarks/affine-macos-arm64.json)
per workload on macOS arm64, with Apple Clang 21.0.0 and Node.js 22.23.2.
The baseline is the local working tree before the compiler changes.
Both compiler binaries were built with Cargo's locked release profile.
The [integer fixture](../benchmarks/affine/bench.heme) runs a wrapping
linear congruential update or adds the indices of a range. The
[byte scan](../benchmarks/str_scan_argv/bench.heme) makes 40,001 passes
over 1,024 bytes. The [array control](../benchmarks/array_sum_argv/bench.heme)
also includes allocation and initialization.

| Workload | LLVM before | LLVM after | Wasm32 before | Wasm32 after |
| --- | ---: | ---: | ---: | ---: |
| 17 updates, repeated 1,000,001 times | 4.05 ms | 4.05 ms | 3.08 ms | 2.23 ms |
| 80,000,003 updates | 10.16 ms | 1.08 ms | 9.22 ms | <0.001 ms |
| Sum of 80,000,003 indices | 1.05 ms | 1.03 ms | 19.54 ms | <0.001 ms |
| Rolling byte scan | 21.56 ms | 2.26 ms | 41.98 ms | 8.12 ms |
| Sum of 3,000,003 array entries | 2.82 ms | 2.84 ms | 3.42 ms | 2.70 ms |

The rolling scan was 9.55× faster with LLVM and 5.17× faster on Wasm32.
Grouping adds code. The Wasm32 scan grew from 989 to 1,201 bytes, and the
array control grew from 527 to 735 bytes. The integer fixture shrank from
683 to 530 bytes. Small differences in launch-dominated LLVM runs can be
noise. The two fastest Wasm32 results include JavaScript call overhead
and are reported only as sub-microsecond averages. These measurements
apply to these programs and this host. Linux x86-64 was exercised under
emulation for correctness only.
