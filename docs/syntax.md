# Constants, patterns and generics

These forms lower to the core language while parsing or before code generation. They work on LLVM, direct ELF, wasm32 and wasm64 with the same ownership and effect checks as the longer spellings. The [test fixture](../tests/fixtures/surface.heme) runs every form below.

```heme
const WIDTH = 4 * 4;
pub const LIMIT: i64 = 5000000000i64;

fn largest<T>(a: T, b: T) -> T { if a > b { a } else { b } }

fn label(n: i32) -> str {
  match n {
    0 => "none",
    1 | 2 => "few",
    3..=9 => "some",
    _ => "many",
  }
}

fn main() -> i32 {
  let mut counts = array(WIDTH, 0);
  for i in 1..=3 { counts[i] += i * 2; }
  let (low, high) = (counts[1], counts[3]);
  let { name, size: n } = { name: label(low), size: largest(low, high) };
  let total = { let extra = len(name); n + extra };
  loop { counts[0] += 1; if counts[0] == total { break; } }
  counts[0]
}
```

- **Assignment** Every compound operator accepts a local or an indexed place. Subscripts are evaluated once. Records and tuples are immutable, so `p.x = 1` is an error.
- **Loops** `..=` includes its end, even at the largest `i32`. A literal end below that value uses the same loop as `..`, which vectorizes. `loop { }` repeats until `break` or `return`. It has type unit, so a function that returns from inside a loop still needs a final value.
- **Constants** A constant combines literals and earlier constants with operators. Constants and type aliases can appear anywhere at the top level. `pub` exports them to importing files. A local cannot shadow a constant.
- **Match on values** Integers, booleans and strings accept literals, constants, `|` and integer ranges. End with `_`, unless both booleans are covered. Floating-point patterns are rejected.
- **Match on enums** A final `_` arm covers the remaining variants. An arm can be an expression followed by a comma, or a block.
- **Destructuring** Tuples bind by position and records by field name. Use `_` to skip a member and `mut` for a mutable local.
- **Blocks** `{ let y = f(); y * y }` is an expression with its own scope. `{ name: value }` is a record.
- **Generic functions** Calls infer type parameters, so each one must appear in a parameter type. Each distinct list of types compiles to its own function. The compiler checks a template when it is used, and errors name the instance, as in `largest<str>`. A template that is never called is only parsed.

## Options, results and generic enums

```heme
import "std:option";

enum List<T> { Nil, Cons({ head: T, tail: List<T> }) }

fn digit(c: i32) -> Option<i32> { if c >= 48 && c <= 57 { Some(c - 48) } else { None } }

fn parse(text: str) -> Result<i32, str> {
  let mut total = 0;
  for i in 0..len(text) {
    total = total * 10 + digit(text[i]).ok_or("not a digit")?;
  }
  Ok(total)
}

fn size(n: Option<i32>) -> str {
  match n {
    Some(x) if x > 100 => "large",
    Some(_) => "small",
    None => "missing",
  }
}
```

The [second fixture](../tests/fixtures/outcomes.heme) runs these forms.

- **Option and Result** `Option<T>` and `Result<T, E>` need no import. A module can declare its own enum with either name. `std:option` has helpers such as `unwrap_or`, `ok_or` and `is_some`.
- **Early return** `value?` takes the payload of `Some` or `Ok`. Otherwise it returns `None` or the same `Err` from the function. The error types must match.
- **Generic enums** Each list of type arguments makes its own enum. Arguments come from the payload, the other arguments of a call or the expected type. If none of them decides, as in `let x = None;`, add a type.
- **Guards** `Some(x) if x > 100 =>` applies when the condition holds. Each variant still needs an arm without a guard, or a final `_`.
- **Short patterns** The enum name is optional in a pattern, and `Circle(n) | Square(n) =>` covers both variants.
- **Method calls** `x.f(y)` means `f(x, y)` for any function `f`.

- **Quantifiers** `all k in 0..n { a[k] > 0 }` and `any x in items { x == 1 }` are `bool` expressions. Each stops at the first item that decides it.

[Laws](laws.md) state claims about functions, which Lean can prove. `requires`, `invariant` and `decreases` give it facts about functions and loops. All of these words still work as names.

Trait bounds, explicit type arguments and closures are not implemented. Definition ingestion and semantic merge reject modules with laws, proof claims, generic functions or generic enums. The [Heme-written compiler](../SELF_HOSTING.md) does not parse these forms, apart from its own constants and `comptime` blocks.
