//! Lower counted integer recurrences after type checking. The generated
//! statements are private to code generation, so source hashes and diagnostics
//! still describe the user's loop. See proofs/Affine.lean for the arithmetic.
use super::{Block, Expr, FOR_INDEX, FOR_ITEMS, Stmt, Type};
use std::collections::HashSet;

fn var(name: &str) -> Expr {
    Expr::Var(name.into())
}

fn named(expr: &Expr, name: &str) -> bool {
    matches!(expr, Expr::Var(id) if id == name)
}

fn binary(op: &str, l: Expr, r: Expr) -> Expr {
    Expr::Binary(op.into(), Box::new(l), Box::new(r))
}

fn assign(name: &str, expr: Expr) -> Stmt {
    Stmt::Assign {
        name: name.into(),
        expr,
    }
}

fn local(name: &str, expr: Expr) -> Stmt {
    Stmt::Let {
        name: name.into(),
        typ: None,
        expr,
        mutable: true,
    }
}

fn when(cond: Expr, body: Block) -> Stmt {
    Stmt::ExprStmt(Expr::If(Box::new(cond), body, vec![]))
}

// Match a commutative operation with the named variable on either side.
fn other<'a>(expr: &'a Expr, op: &str, name: &str) -> Option<&'a Expr> {
    let Expr::Binary(found, l, r) = expr else {
        return None;
    };
    if found != op {
        return None;
    }
    if named(l, name) {
        Some(r)
    } else if named(r, name) {
        Some(l)
    } else {
        None
    }
}

pub(crate) fn match_i32_const(expr: &Expr) -> Option<i32> {
    match expr {
        Expr::IntLit(n) => Some(*n),
        Expr::Unary(op, inner) if op == "-" => match_i32_const(inner).map(i32::wrapping_neg),
        _ => None,
    }
}

pub(crate) fn match_increment_by_one(expr: &Expr, name: &str) -> bool {
    other(expr, "+", name).and_then(match_i32_const) == Some(1)
}

// Split x*a +/- b without assuming either coefficient is invariant yet.
// Missing coefficients mean multiplication by one or addition of zero.
struct Step<'a> {
    factor: Option<&'a Expr>,
    term: Option<&'a Expr>,
    subtract: bool,
}

impl<'a> Step<'a> {
    fn recognize(expr: &'a Expr, acc: &str) -> Option<Self> {
        let Expr::Binary(op, l, r) = expr else {
            return None;
        };
        let (product, term) = match op.as_str() {
            "*" => (expr, None),
            "+" if named(r, acc) || other(r, "*", acc).is_some() => (&**r, Some(&**l)),
            "+" | "-" => (&**l, Some(&**r)),
            _ => return None,
        };
        let factor = if named(product, acc) {
            None
        } else {
            Some(other(product, "*", acc)?)
        };
        Some(Self {
            factor,
            term,
            subtract: op == "-",
        })
    }
}

// The older unroller also handles loops with other observable statements.
// It can only compose constant terms and nontrivial constant multipliers.
pub(crate) fn match_affine_i32_step(expr: &Expr, acc: &str) -> Option<(i32, i32)> {
    let step = Step::recognize(expr, acc)?;
    let a = match_i32_const(step.factor?)?;
    let b = step.term.map_or(Some(0), match_i32_const)?;
    let b = if step.subtract { b.wrapping_neg() } else { b };
    (a != 0 && a != 1).then_some((a, b))
}

struct Counted<'a> {
    counter: &'a str,
    limit: &'a Expr,
    binder: &'a str,
    collection: bool,
    acc: &'a str,
    update: &'a Expr,
}

// The type checker has required a single width for every operation.
enum Summand {
    // i*a+b. Missing coefficients mean 1 and 0 respectively.
    Linear {
        factor: Option<Expr>,
        bias: Option<Expr>,
    },
    Square,
}

impl<'a> Counted<'a> {
    fn recognize(cond: &'a Expr, body: &'a [Stmt]) -> Option<Self> {
        let Expr::Binary(op, l, limit) = cond else {
            return None;
        };
        let Expr::Var(counter) = &**l else {
            return None;
        };
        if op != "<" {
            return None;
        }
        // A lowered for saves the current value before incrementing its
        // private counter. A range variable can shadow an outer local.
        let (work, inc, binder, collection) = match body {
            [work, inc] => (work, inc, counter, false),
            [
                Stmt::Let {
                    name,
                    expr,
                    mutable: false,
                    ..
                },
                inc,
                work,
            ] if counter == FOR_INDEX => {
                let collection = match expr {
                    Expr::Var(v) if v == counter => false,
                    Expr::Index(xs, i) if named(xs, FOR_ITEMS) && named(i, counter) => true,
                    _ => return None,
                };
                (work, inc, name, collection)
            }
            _ => return None,
        };
        let Stmt::Assign { name, expr } = inc else {
            return None;
        };
        if name != counter || !match_increment_by_one(expr, counter) {
            return None;
        }
        let Stmt::Assign {
            name: acc,
            expr: update,
        } = work
        else {
            return None;
        };
        if acc == counter || acc == binder {
            return None;
        }
        match &**limit {
            Expr::Var(v) if v != counter && v != acc => {}
            e if match_i32_const(e).is_some() => {}
            Expr::Call(f, args) if f == "len" && matches!(args.as_slice(), [Expr::Var(_)]) => {}
            _ => return None,
        }
        Some(Self {
            counter,
            limit,
            binder,
            collection,
            acc,
            update,
        })
    }

    fn invariant(&self, e: &Expr) -> bool {
        match e {
            Expr::IntLit(_) | Expr::I64Lit(_) => true,
            Expr::Var(v) => v != self.counter && v != self.binder && v != self.acc,
            Expr::Unary(op, val) if op == "-" => self.invariant(val),
            _ => false,
        }
    }

    fn summand(&self, input: &Expr, ty: &Type) -> Option<Summand> {
        if self.collection {
            return None;
        }
        let index = |e: &Expr| match e {
            Expr::Call(f, args) if f == "i64" && *ty == Type::I64 => {
                matches!(args.as_slice(), [i] if named(i, self.binder))
            }
            i => *ty == Type::I32 && named(i, self.binder),
        };
        // Only pull invariants through the sum. In particular, widening the
        // product of two i32 values after it has wrapped is a different loop.
        if matches!(input, Expr::Binary(op, x, y) if op == "*" && index(x) && index(y)) {
            return Some(Summand::Square);
        }
        let (product, bias) = match input {
            Expr::Binary(op, x, b) if (op == "+" || op == "-") && self.invariant(b) => {
                let b = if op == "-" {
                    Expr::Unary("-".into(), b.clone())
                } else {
                    (**b).clone()
                };
                (&**x, Some(b))
            }
            Expr::Binary(op, b, x) if op == "+" && self.invariant(b) => (&**x, Some((**b).clone())),
            _ => (input, None),
        };
        let factor = match product {
            i if index(i) => None,
            Expr::Binary(op, i, a) if op == "*" && index(i) && self.invariant(a) => {
                Some((**a).clone())
            }
            Expr::Binary(op, a, i) if op == "*" && index(i) && self.invariant(a) => {
                Some((**a).clone())
            }
            _ => return None,
        };
        Some(Summand::Linear { factor, bias })
    }

    // The largest n is 2^32-1. Its triangular product fits *unsigned* i64,
    // so the logical shift is exact. See Affine.range_sum_correct.
    fn progression(&self, ty: Type, op: &str, summand: Summand) -> Block {
        const N: &str = ".affine.count";
        let i = var(self.counter);
        let stop = self.limit.clone();
        let widen = |e| Expr::Call("i64".into(), vec![e]);
        let n = binary("-", widen(stop.clone()), widen(i.clone()));
        let product = binary("*", var(N), binary("-", var(N), Expr::I64Lit(1)));
        let triangular = binary(">>>", product, Expr::I64Lit(1));
        let series = binary("+", binary("*", widen(i.clone()), var(N)), triangular);
        let narrow = |e| {
            if ty == Type::I32 {
                Expr::Call("i32".into(), vec![e])
            } else {
                e
            }
        };
        let delta = match summand {
            Summand::Linear { factor, bias } => {
                let mut sum = narrow(series);
                if let Some(a) = factor {
                    sum = binary("*", sum, a);
                }
                if let Some(b) = bias {
                    sum = binary("+", sum, binary("*", narrow(var(N)), b));
                }
                sum
            }
            Summand::Square => {
                // (x+1)^3-x^3 = 1 + 3*(x+x*x). Use the inverse of 3
                // modulo 2^64. Ordinary signed division after overflow
                // would be incorrect. See Affine.square_sum_correct.
                let cube = |e: Expr| binary("*", binary("*", e.clone(), e.clone()), e);
                let diff = binary("-", cube(widen(stop.clone())), cube(widen(i.clone())));
                let inverse = Expr::I64Lit(0xaaaa_aaaa_aaaa_aaabu64 as i64);
                let sum = binary("*", binary("-", diff, var(N)), inverse);
                narrow(binary("-", sum, series))
            }
        };
        let body = vec![
            local(N, n),
            assign(self.acc, binary(op, var(self.acc), delta)),
            assign(self.counter, stop.clone()),
        ];
        vec![when(binary("<", i, stop), body)]
    }

    fn jump(&self, ty: Type, a: Expr, b: Option<Expr>) -> Block {
        let i = var(self.counter);
        let stop = self.limit.clone();
        let mut body = vec![];
        if !matches!(a, Expr::IntLit(1) | Expr::I64Lit(1)) {
            // Consume one bit per round, at most 32. Square the transformation
            // using the old multiplier for both coefficients.
            const N: &str = ".affine.remaining";
            const A: &str = ".affine.mul";
            const B: &str = ".affine.add";
            body.push(local(N, binary("-", stop.clone(), i.clone())));
            body.push(local(A, a));
            let mut next = binary("*", var(self.acc), var(A));
            if let Some(b) = &b {
                body.push(local(B, b.clone()));
                next = binary("+", next, var(B));
            }
            let odd = binary("!=", binary("&", var(N), Expr::IntLit(1)), Expr::IntLit(0));
            let mut round = vec![when(odd, vec![assign(self.acc, next)])];
            if b.is_some() {
                round.push(assign(B, binary("+", binary("*", var(B), var(A)), var(B))));
            }
            round.push(assign(A, binary("*", var(A), var(A))));
            round.push(assign(N, binary(">>>", var(N), Expr::IntLit(1))));
            body.push(Stmt::While {
                cond: binary("!=", var(N), Expr::IntLit(0)),
                body: round,
            });
        } else if let Some(b) = b {
            // The difference can be as large as 2^32-1. Widen endpoints
            // separately when the accumulator needs all 64 bits.
            let widen = |e| {
                if ty == Type::I64 {
                    Expr::Call("i64".into(), vec![e])
                } else {
                    e
                }
            };
            let n = binary("-", widen(stop.clone()), widen(i.clone()));
            body.push(assign(
                self.acc,
                binary("+", var(self.acc), binary("*", b, n)),
            ));
        }
        body.push(assign(self.counter, stop.clone()));
        vec![when(binary("<", i, stop), body)]
    }

    // One direct load per iteration, including the hidden load in a collection
    // for. Never substitute a shadowed loop variable for an outer array.
    fn input(&self, expr: &'a Expr) -> Option<&'a str> {
        if self.collection {
            return named(expr, self.binder).then_some(FOR_ITEMS);
        }
        let Expr::Index(xs, index) = expr else {
            return None;
        };
        let Expr::Var(array) = &**xs else { return None };
        (named(index, self.binder) && self.invariant(xs)).then_some(array.as_str())
    }
}

// All reads are of array[counter] and all other operands are invariant.
// A group changes only the integer accumulator and the induction variable.
pub(crate) struct Batch<'a> {
    pub counter: &'a str,
    pub limit: &'a Expr,
    pub acc: &'a str,
    pub array: &'a str,
    pub factor: i32,
}

impl Batch<'_> {
    // Check the signed range before subtracting a group width. If it is
    // invalid, leave the whole loop to the original code, including traps.
    pub fn guard(&self) -> Expr {
        let i = || var(self.counter);
        let stop = || self.limit.clone();
        let len = Expr::Call("len".into(), vec![var(self.array)]);
        binary(
            "&&",
            binary(">=", i(), Expr::IntLit(0)),
            binary("&&", binary("<", i(), stop()), binary("<=", stop(), len)),
        )
    }

    pub fn unrolled(&self) -> (Block, HashSet<usize>) {
        let a = self.factor;
        let i = || var(self.counter);
        let stop = || self.limit.clone();
        let base = binary("*", var(self.acc), Expr::IntLit(a.wrapping_pow(8)));
        let terms = weighted_inputs(a, self.array, self.counter, 0, 8);
        let sum = binary("+", base, terms);

        // Only the generated loads below the guard are proven. Record the
        // identity of each boxed node, never a variable name or a user site.
        let mut proven = HashSet::with_capacity(8);
        super::visit_expr(&sum, &mut |e| {
            if matches!(e, Expr::Index(..)) {
                proven.insert(e as *const Expr as usize);
            }
        });
        let eight = Expr::IntLit(8);
        let full = binary(">=", stop(), eight.clone());
        let groups = Stmt::While {
            cond: binary("<=", i(), binary("-", stop(), eight.clone())),
            body: vec![
                assign(self.acc, sum),
                assign(self.counter, binary("+", i(), eight)),
            ],
        };
        (
            vec![when(binary("&&", full, self.guard()), vec![groups])],
            proven,
        )
    }
}

// The eight terms of Affine.batch, in input order. Balancing the sum
// leaves only three dependent additions between the products and the result.
fn weighted_inputs(a: i32, array: &str, counter: &str, start: i32, len: i32) -> Expr {
    if len > 1 {
        let half = len / 2;
        return binary(
            "+",
            weighted_inputs(a, array, counter, start, half),
            weighted_inputs(a, array, counter, start + half, half),
        );
    }
    let i = if start == 0 {
        var(counter)
    } else {
        binary("+", var(counter), Expr::IntLit(start))
    };
    let load = Expr::Index(Box::new(var(array)), Box::new(i));
    let power = a.wrapping_pow((7 - start) as u32);
    if power == 1 {
        load
    } else {
        binary("*", load, Expr::IntLit(power))
    }
}

pub(crate) enum Plan<'a> {
    Complete(Block),
    // Execute this block first, then the original loop on the remaining input.
    Batches(Batch<'a>),
}

pub(crate) fn lower<'a>(
    cond: &'a Expr,
    body: &'a [Stmt],
    builtin_casts: bool,
    lookup: impl Fn(&str) -> Option<Type>,
) -> Option<Plan<'a>> {
    // Widening the endpoints and narrowing the result must never call user
    // code. Numeric intrinsic names may be shadowed in this module.
    if !builtin_casts {
        return None;
    }
    let counted = Counted::recognize(cond, body)?;
    let step = Step::recognize(counted.update, counted.acc)?;
    if lookup(counted.counter)? != Type::I32 {
        return None;
    }
    let ty = lookup(counted.acc)?;
    let one = match ty {
        Type::I32 => Expr::IntLit(1),
        Type::I64 => Expr::I64Lit(1),
        _ => return None,
    };
    let a = step.factor.unwrap_or(&one);
    if !counted.invariant(a) {
        return None;
    }
    if let Some(input) = step.term.filter(|e| !counted.invariant(e)) {
        if matches!(a, Expr::IntLit(1) | Expr::I64Lit(1))
            && let Some(summand) = counted.summand(input, &ty)
        {
            let op = if step.subtract { "-" } else { "+" };
            return Some(Plan::Complete(counted.progression(ty, op, summand)));
        }
        let factor = match_i32_const(a)?;
        if step.subtract || ty != Type::I32 || factor == 0 {
            return None;
        }
        let array = counted.input(input)?;
        let source = lookup(array)?;
        if source != Type::Str && super::array_element_type(&source) != Some(Type::I32) {
            return None;
        }
        return Some(Plan::Batches(Batch {
            counter: counted.counter,
            limit: counted.limit,
            acc: counted.acc,
            array,
            factor,
        }));
    }
    if counted.collection {
        return None;
    }
    let b = step.term.map(|e| {
        if step.subtract {
            Expr::Unary("-".into(), Box::new(e.clone()))
        } else {
            e.clone()
        }
    });
    Some(Plan::Complete(counted.jump(ty, a.clone(), b)))
}
