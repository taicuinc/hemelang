# LLVM backend: bounds-check elimination by loop versioning

Every Heme array/slice/string index is bounds checked and traps (`abort`, exit
status 134) when out of range. The LLVM backend removes those checks from a
loop body only when a single preheader test proves that every check in the loop
would pass. If the test fails, the original checked loop runs instead. Traps
and their order relative to other side effects stay the same.

## What qualifies

A `while` loop is versioned when all of these hold (`src/llvm.rs`,
`try_compile_range_versioned_while`):

- The last statement of the body is `iv = iv + 1` (or `iv = 1 + iv`), and `iv`
  is an `i32` local.
- No other statement in the body assigns `iv`, rebinds it (`let`, match
  binding), or takes `&mut iv`.
- The body contains no nested `while`, so only innermost loops qualify.
- The condition (or one `&&` conjunct of it) is `iv < bound`, `iv <= bound`,
  `bound > iv`, or `bound >= iv`. `bound` must be an `i32`, loop-invariant,
  pure, trap-free expression: literals, variables not assigned or rebound in
  the body, unary ops, `+ - * & | ^ << >> >>>`, and `len(variable)`. `/`, `%`,
  calls other than `len`, and indexing are rejected.
- At least one index site in the body has the form `a[iv]`, `a[iv + off]`,
  `a[off + iv]`, or `a[iv - off]` (a load, or an array element store
  `a[...] = v`). `a` must be a variable of array, slice, borrowed array/slice,
  or string type that is not assigned or rebound in the body. `off` follows the
  same rules as `bound`.

## The preheader test

Let `lo` be `iv` on loop entry and `last` be `bound - 1` (or `bound` for `<=`).
Using exact `i64` arithmetic, for each distinct `(a, off, sign)` the test
requires `lo ± off >= 0` and `last ± off < len(a)`. For `<=`, it also requires
`bound < i32::MAX`, because `iv + 1` would otherwise wrap. If the loop runs
zero times (`lo >= last + 1`), the test passes trivially.

Why this is sound: on every iteration where the body runs, the condition has
just checked `iv <= last`. `iv` only grows from `lo` by `+1` and cannot wrap,
so `lo <= iv <= last`. Because `a`, `off`, and `bound` do not change inside the
loop, and array/string lengths are immutable, each index the test covers stays
in range. Leaving early (`break`, `return`, `continue` before the increment, or
another `&&` conjunct becoming false) only shrinks the range of `iv`. Sites
inside branches are included in the test whether or not they run. That is
conservative: an out-of-range site in an untaken branch makes the test fail and
sends execution to the checked loop. It never removes a needed check.

Because Heme arithmetic wraps and shift amounts are masked, the hoisted `bound`
and `off` expressions cannot trap or create LLVM poison.

## Limitations (left checked)

- Index sites that do not use the affine forms above, for example `a[2 * iv]`,
  `a[iv * w + j]`, `a[b[iv]]`, `a[iv + iv]`, or indexes through another
  variable that tracks `iv` (`let k = iv + 1; a[k]`).
- Loops that step by anything other than `+1`, count down, increment
  somewhere other than the last statement, or use an `i64` induction variable.
- Outer loops of a nest. Inner loops still qualify on their own.
- Bounds or offsets that are assigned in the body, contain `/`, `%`, calls
  other than `len(var)`, or indexing (for example `while i < xs[0]`).
- Arrays reached through fields, tuple elements, or calls (`r.xs[i]`,
  `get()[i]`), and arrays rebound or assigned in the body.
- Index sites in the loop condition itself.
- There is no range analysis across statements outside loops, and no
  value-range propagation for straight-line code, so for example
  `a[0]` after `len(a) > 0` stays checked.
- String stores do not exist. String loads qualify.

The checked fallback loop doubles the code size of each versioned loop. The
existing affine-unrolling optimization applies only to the checked copy.
