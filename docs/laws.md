# Laws and proofs

A law is a claim about your code that must hold for every input. `heme prove` translates the law and the functions it uses to [Lean 4](https://lean-lang.org), and Lean's kernel checks the proof.

```heme
fn sum(n: i32) -> i32 { if n <= 0 { 0 } else { n + sum(n - 1) } }
law sum_closed(n: i32) requires n >= 0 { 2 * sum(n) == n * (n + 1) }

law absolute(x: i32) { (if x < 0 { -x } else { x }) >= 0 }
```

```text
$ heme prove example.heme
proved sum_closed
REFUTED absolute: it is false for x = -2147483648
  at example.heme:4:1
1 proved, 1 not proved
```

The first law holds even where `sum` overflows, because both sides wrap the same way. The second fails for the one integer with no positive counterpart.

## Write a law

- The body is a `bool` expression or block. A law is pure and can call any pure function, including generic ones.
- `requires` states a condition on the inputs. If no sample input meets it, `heme prove` says so, since a condition that never holds makes any law true.
- `using name, other` lets the proof rely on laws declared earlier. A law counts as proved only if every law it relies on is proved in the same run.
- `law` is a keyword only at the top level. Checking a program checks its laws. Compiled programs do not contain them.

```heme
fn count_up(i: i32, n: i32) -> i32 { if i >= n { 0 } else { 1 + count_up(i + 1, n) } }
law count_from(i: i32, n: i32) requires i <= n { count_up(i, n) == n - i }
law count_all(n: i32) requires n >= 0 using count_from { count_up(0, n) == n }
```

## Loops

A proof about a loop needs an invariant: a claim that is true when the loop starts and stays true after each iteration.

```heme
fn below(n: i32) -> i32 {
  let mut t = 0;
  for i in 0..n invariant 2 * t == i * (i - 1) { t += i; }
  t
}
law below_closed(n: i32) requires n >= 0 { 2 * below(n) == n * (n - 1) }
```

- `invariant A, B` goes before the body of a `for`, `while` or `loop`. After the loop, a proof knows the invariants and why the loop ended, including by `break` or `return`.
- `decreases E` names an integer that gets smaller each time, for a loop whose end Lean cannot see from its condition.
- `fn f(n: i32) -> i32 requires n >= 0 { .. }` states what a function needs. Each call in a proof must meet it.
- `all k in 0..n { p }` and `any x in items { p }` are ordinary `bool` expressions that also work in compiled code. In a proof they mean "for every" and "there is".

Heme adds the plain invariants itself: a counter stays in its range, and an array keeps its length.

`check` tests only the types of `requires`, `invariant` and `decreases`. They are proof claims, not runtime checks, and compiled programs do not contain them.

## Arrays

Every index in a proof must be shown to be in range, so a proved law also rules out out-of-bounds access in the code it covers.

```heme
fn find(a: [i32], x: i32) -> i32 {
  let mut i = 0;
  while i < len(a) invariant all k in 0..i { a[k] != x } {
    if a[i] == x { return i; }
    i += 1;
  }
  -1
}
law found(a: [i32], x: i32) {
  let i = find(a, x);
  if i == -1 { all k in 0..len(a) { a[k] != x } } else { i >= 0 && i < len(a) && a[i] == x }
}
```

The [loop fixture](../tests/fixtures/loops.heme) has 24 proved laws, among them an integer square root by halving, a largest item and a selection sort.

## Test and prove

`heme test` runs each law on up to 160 sample inputs, including the smallest and largest integers, infinities and NaN. It needs no other tools.

`heme prove` first runs the samples, then asks Lean. It tries algebra over wrapping integers, induction along each recursive function, induction over enums, and a SAT solver for bit operations. If the SAT solver suggests a counterexample, Heme runs the law on it before reporting it. There are three results.

| Result | Meaning |
| --- | --- |
| `proved` | Lean accepted a proof for all inputs. |
| `REFUTED` | Heme ran the law on the input shown, and it was false or trapped. |
| `UNPROVED` | Neither. The message gives the reason. The law may still be true. |

The command succeeds only if every law is proved. `--json` prints the results for tools, and `--lean` prints the Lean source, which you can continue by hand.

Install the pinned version with `elan toolchain install leanprover/lean4:v4.34.1`, or set `LEAN` to a `lean` executable. Heme never downloads it.

## What a proof covers

- `i32` and `i64` have their exact wrapping, truncating and masking behavior.
- Each division by a variable needs a proof that the divisor is not zero, and each recursive function needs a proof that it ends. Lean looks for both.
- Each loop needs a proof that it ends, and each index a proof that it is in range.
- A proof does not cover running out of memory or stack.
- You trust Lean's kernel, Heme's translation and Heme's compiler. Tests compare the translation with compiled code on edge cases. A result marked `with a SAT certificate` also trusts Lean's compiled certificate checker.

Laws about strings, floating-point numbers, `par_map`, borrowed mutable arrays and loops that call their own function can be tested but not proved yet. Compare arrays item by item, since `==` on whole arrays has no translation.

Lean often needs a few seconds per law, and longer for nested loops over arrays. The selection sort takes about 8 seconds on an Apple laptop.

## Number theory

`import "std:numbers";` provides `least`, `greatest`, `modulo`, `gcd`, `lcm`, `power`, `multiply_mod`, `power_mod`, `is_prime`, `square_root` and `binomial` for `i64`. [Its source](../lib/numbers.heme) ends with nine proved laws, including that `square_root` is exact for every `n >= 0`. The other functions with loops are tested against simple definitions instead.
