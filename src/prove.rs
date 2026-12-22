//! Laws in Lean 4. Heme functions become Lean definitions over the same
//! machine integers, and Lean's kernel checks each proof. The translation
//! covers integers, bools, tuples, records, enums and arrays. Anything else is
//! an error, never an approximation. Arrays are plain values here, which is
//! right because strict checking gives each writable array one owner.
#[path = "prove/loops.rs"]
mod loops;

use crate::compiler::{
    Block, EnumDecl, Expr, Function, MatchArm, ModuleAst, Stmt, Type,
    contracts::{self, Quantifier},
    enum_map, laws::Law, peel_borrow,
    surface::{WILDCARD, is_block},
};
use loops::{Fact, Mode, never};
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

const SUPPORT: &str = include_str!("prove/support.lean");
const TACTICS: &str = include_str!("prove/tactics.lean");
const ARRAYS: &str = include_str!("prove/arrays.lean");
/// Branches that rejoin are translated once per path.
const MAX_TEXT: usize = 256 * 1024;

type Text<T = String> = Result<T, String>;

/// Lean source for one law, and what each part of it stands for.
pub struct Obligation {
    pub source: String,
    /// First line of each definition, with the Heme function it came from.
    pub lines: Vec<(usize, String)>,
    /// The same goal for a SAT solver alone, if it has only plain integers.
    /// A failure then names a counterexample.
    pub search: Option<String>,
}

#[derive(Clone)]
struct Local {
    heme: String,
    typ: Type,
    /// A Lean name, or one name for each part of a destructured payload.
    lean: Vec<String>,
}

impl Local {
    fn text(&self) -> String {
        if self.lean.len() == 1 { self.lean[0].clone() } else { format!("({})", self.lean.join(", ")) }
    }
}

/// What happens to the value of a block.
#[derive(Clone, Copy)]
enum Then<'a, 'b> {
    /// It is the result.
    Done,
    /// The scope of the block ends first.
    Leave { depth: usize, next: &'b Then<'a, 'b> },
    /// It is bound to a local, or dropped, before the rest of a block runs.
    Bind { name: Option<&'a str>, rest: &'a [Stmt], next: &'b Then<'a, 'b> },
    /// A loop body ends.
    Body { mode: Mode<'a, 'b>, depth: usize, next: &'b Then<'a, 'b> },
}

impl Then<'_, '_> {
    fn done(&self) -> bool {
        match self {
            Then::Done => true,
            Then::Leave { next, .. } => next.done(),
            Then::Bind { .. } | Then::Body { .. } => false,
        }
    }
}

struct Lean<'a> {
    functions: HashMap<&'a str, &'a Function>,
    enums: HashMap<String, EnumDecl>,
    fresh: usize,
    size: usize,
    /// The claim of a law is a proposition. A function result is a value.
    claim: bool,
    /// An operand cannot return from the function or assign to its locals.
    operand: Option<usize>,
    /// The function being translated, and the number of its proof tactic.
    current: String,
    /// Functions that depend on it and that it depends on.
    group: Vec<String>,
    tactic: usize,
    /// Lean types of the locals.
    types: HashMap<String, String>,
    facts: Vec<Fact>,
    /// Loops by their text without a name, and their definitions so far.
    loops: HashMap<String, String>,
    defs: Vec<String>,
}

fn quote(kind: &str, name: &str) -> String {
    format!("«{kind}{name}»")
}

fn parts(typ: &Type) -> Option<Vec<(String, Type)>> {
    match typ {
        Type::Tuple(items) if items.len() > 1 => Some(items.iter().enumerate().map(|(i, t)| (i.to_string(), t.clone())).collect()),
        Type::Record(fields) if fields.len() > 1 => Some(fields.clone()),
        _ => None,
    }
}

fn project(value: &str, index: usize, count: usize) -> String {
    if count == 1 {
        return value.into();
    }
    let last = if index + 1 == count { "" } else { ".1" };
    format!("{value}{}{last}", ".2".repeat(index))
}

fn lean_type(typ: &Type) -> Text {
    Ok(match peel_borrow(typ) {
        Type::I32 => "Int32".into(),
        Type::I64 => "Int64".into(),
        Type::Bool => "Bool".into(),
        Type::Unit => "Unit".into(),
        Type::Enum(name) => quote("enum.", name),
        Type::Array(item, _) | Type::Slice(item) | Type::MutSlice(item) => format!("(Heme.Arr {})", lean_type(item)?),
        Type::Tuple(items) => join(items.iter().map(lean_type), " × ")?,
        Type::Record(fields) => join(fields.iter().map(|(_, t)| lean_type(t)), " × ")?,
        other => return Err(format!("values of type {} cannot be used in a proof yet", other.canonical_name())),
    })
}

fn join(items: impl Iterator<Item = Text>, with: &str) -> Text {
    Ok(format!("({})", items.collect::<Text<Vec<_>>>()?.join(with)))
}

fn mentions(typ: &Type, out: &mut Vec<String>) {
    match peel_borrow(typ) {
        Type::Enum(name) => out.push(name.clone()),
        Type::Tuple(items) => items.iter().for_each(|t| mentions(t, out)),
        Type::Record(fields) => fields.iter().for_each(|(_, t)| mentions(t, out)),
        Type::Array(item, _) | Type::Slice(item) | Type::MutSlice(item) => mentions(item, out),
        _ => {}
    }
}

/// An `all` or `any` expression.
fn quantified(e: &Expr) -> Option<Quantifier<'_>> {
    match e {
        Expr::If(c, body, rest) if is_block(c, rest) => contracts::quantifier(body),
        _ => None,
    }
}

/// `see` decides whether to look inside an expression.
fn walk<'a>(e: &'a Expr, see: &mut dyn FnMut(&'a Expr) -> bool) {
    if !see(e) {
        return;
    }
    match e {
        Expr::Unary(_, a) | Expr::TupleIndex(a, _) | Expr::Field(a, _) | Expr::Borrow { target: a, .. } => walk(a, see),
        Expr::Binary(_, a, b) | Expr::Index(a, b) => {
            walk(a, see);
            walk(b, see);
        }
        Expr::Call(_, items) | Expr::ArrayLit(items) => items.iter().for_each(|e| walk(e, see)),
        Expr::If(c, a, b) => {
            walk(c, see);
            visit(a, see);
            visit(b, see);
        }
        Expr::RecordLit(fields) => fields.iter().for_each(|(_, e)| walk(e, see)),
        Expr::EnumConstruct { payload, .. } => payload.iter().for_each(|e| walk(e, see)),
        Expr::Match(value, arms) => {
            walk(value, see);
            arms.iter().for_each(|arm| visit(&arm.body, see));
        }
        Expr::ParMap { start, end, body, .. } => {
            walk(start, see);
            walk(end, see);
            visit(body, see);
        }
        _ => {}
    }
}

fn visit<'a>(block: &'a [Stmt], see: &mut dyn FnMut(&'a Expr) -> bool) {
    for stmt in block {
        match stmt {
            Stmt::Let { expr: e, .. } | Stmt::Assign { expr: e, .. } | Stmt::Return(e) | Stmt::ExprStmt(e) | Stmt::FinalExpr(e) => walk(e, see),
            Stmt::While { cond, body } => {
                walk(cond, see);
                visit(body, see);
            }
            Stmt::IndexAssign { array, index, expr: e } => [array, index, e].into_iter().for_each(|e| walk(e, see)),
            Stmt::Break | Stmt::Continue => {}
        }
    }
}

/// True if a branch returns from the function or changes a local, so that
/// what follows depends on which branch ran.
fn escapes(block: &[Stmt]) -> bool {
    let mut found = false;
    let direct = |block: &[Stmt]| block.iter().any(|s| matches!(s, Stmt::Return(_) | Stmt::Assign { .. } | Stmt::IndexAssign { .. } | Stmt::While { .. } | Stmt::Break | Stmt::Continue));
    visit(block, &mut |e| {
        if quantified(e).is_some() {
            return false;
        }
        match e {
            Expr::If(_, a, b) => found |= direct(a) || direct(b),
            Expr::Match(_, arms) => found |= arms.iter().any(|arm| direct(&arm.body)),
            _ => {}
        }
        true
    });
    found
}

fn literal(e: &Expr) -> bool {
    match e {
        Expr::IntLit(n) => *n != 0,
        Expr::I64Lit(n) => *n != 0,
        Expr::Unary(op, a) => op == "-" && literal(a),
        _ => false,
    }
}

fn calls_in(e: &Expr) -> Vec<(&str, &[Expr])> {
    let mut out = Vec::new();
    walk(e, &mut |e| {
        if let Expr::Call(name, args) = e {
            out.push((name.as_str(), args.as_slice()));
        }
        true
    });
    out
}

fn calls(block: &[Stmt]) -> Vec<(&str, &[Expr])> {
    let mut out = Vec::new();
    visit(block, &mut |e| {
        if let Expr::Call(name, args) = e {
            out.push((name.as_str(), args.as_slice()));
        }
        true
    });
    out
}

/// Groups of names that depend on each other, dependencies first.
fn groups(roots: &[String], edges: &dyn Fn(&str) -> Vec<String>) -> Vec<Vec<String>> {
    let reach = |from: &str| {
        let (mut seen, mut stack) = (HashSet::new(), edges(from));
        while let Some(name) = stack.pop() {
            if seen.insert(name.clone()) {
                stack.extend(edges(&name));
            }
        }
        seen
    };
    let mut order: Vec<(String, HashSet<String>)> = Vec::new();
    for root in roots {
        let mut names = reach(root).into_iter().chain([root.clone()]).collect::<Vec<_>>();
        names.sort();
        for name in names {
            if !order.iter().any(|(n, _)| *n == name) {
                let reach = reach(&name);
                order.push((name, reach));
            }
        }
    }
    // A dependency reaches strictly less than what depends on it.
    order.sort_by(|a, b| (a.1.len(), &a.0).cmp(&(b.1.len(), &b.0)));
    let mut out: Vec<Vec<String>> = Vec::new();
    let mut placed = HashSet::new();
    for (name, reach) in &order {
        if placed.contains(name) {
            continue;
        }
        let group = order.iter().filter(|(n, r)| n == name || reach.contains(n) && r.contains(name)).map(|(n, _)| n.clone()).collect::<Vec<_>>();
        placed.extend(group.iter().cloned());
        out.push(group);
    }
    out
}

impl<'a> Lean<'a> {
    fn name(&mut self, base: &str) -> String {
        self.fresh += 1;
        quote("", &format!("{base}.{}", self.fresh))
    }

    fn sized(&mut self, text: String) -> Text {
        self.size += text.len();
        if self.size > 16 * MAX_TEXT || text.len() > MAX_TEXT {
            return Err("this code has too many paths to translate".into());
        }
        Ok(text)
    }

    fn field(&mut self, target: &'a Expr, name: &str, env: &[Local]) -> Text<(String, Type)> {
        if let Expr::Var(var) = target
            && let Some(local) = env.iter().rev().find(|l| l.heme == *var)
            && local.lean.len() > 1
        {
            let fields = parts(&local.typ).unwrap_or_default();
            let i = fields.iter().position(|(n, _)| n == name).ok_or("unknown field")?;
            return Ok((local.lean[i].clone(), fields[i].1.clone()));
        }
        let (value, typ) = self.value(target, env)?;
        let fields = match peel_borrow(&typ) {
            Type::Tuple(items) => items.iter().enumerate().map(|(i, t)| (i.to_string(), t.clone())).collect(),
            Type::Record(fields) => fields.clone(),
            other => return Err(format!("no field {name} in {}", other.canonical_name())),
        };
        let i = fields.iter().position(|(n, _)| n == name).ok_or("unknown field")?;
        Ok((project(&value, i, fields.len()), fields[i].1.clone()))
    }

    /// True if evaluating the expression can trap or recurse, so that a proof
    /// about it may need to know what was tested before it.
    fn partial(&self, e: &'a Expr) -> bool {
        let mut found = false;
        walk(e, &mut |e| {
            found |= match e {
                Expr::Binary(op, _, b) => matches!(op.as_str(), "/" | "%") && !literal(b),
                Expr::Call(name, _) => name == "array" || self.functions.contains_key(name.as_str()),
                Expr::Index(..) => true,
                _ => false,
            };
            true
        });
        found
    }

    /// True if the translation holds a proof that may need what was tested
    /// before it.
    fn conditional(&self, e: &'a Expr) -> bool {
        let mut found = false;
        walk(e, &mut |e| {
            found |= match e {
                Expr::Binary(op, _, b) => matches!(op.as_str(), "/" | "%") && !literal(b),
                Expr::Call(name, _) => name == "array" || self.functions.get(name.as_str()).is_some_and(|f| required(f).next().is_some()),
                Expr::Index(..) => true,
                _ => false,
            };
            true
        });
        found
    }

    /// A proof that Lean has to find.
    fn proof(&self, what: &str) -> String {
        format!("(by first | heme_step_{} | fail \"heme: {what}\")", self.tactic)
    }

    /// The proof that an iteration of a loop makes progress.
    fn less(&self) -> String {
        format!("heme_less_{}", self.tactic)
    }

    fn quantifier(&mut self, q: Quantifier<'a>, env: &[Local]) -> Text {
        let (low, high) = match q.items {
            Some(items) => ("(0 : Int32)".into(), format!("{}.len", self.value(items, env)?.0)),
            None => (self.value(q.first, env)?.0, self.value(q.end, env)?.0),
        };
        let k = self.name(q.name);
        let mut env = env.to_vec();
        let mut item = None;
        match q.items {
            Some(items) => {
                let (items, typ) = self.value(items, &env)?;
                let typ = element(&typ)?;
                let name = self.name(q.name);
                item = Some(format!("let {name} := {items}.at' {k}; "));
                env.push(Local { heme: q.name.into(), typ, lean: vec![name] });
            }
            None => env.push(Local { heme: q.name.into(), typ: Type::I32, lean: vec![k.clone()] }),
        }
        let test = format!("({}{})", item.unwrap_or_default(), self.cond(q.test, &env)?);
        let less = if q.inclusive { "≤" } else { "<" };
        let (a, b) = (self.name("low"), self.name("high"));
        Ok(match (q.all, self.conditional(q.test)) {
            (true, _) => format!("(∀ ({k} : Int32) ({a} : {low} ≤ {k}) ({b} : {k} {less} {high}), {test})"),
            (false, false) => format!("(∃ ({k} : Int32), {low} ≤ {k} ∧ {k} {less} {high} ∧ {test})"),
            (false, true) => format!("(∃ ({k} : Int32) ({a} : {low} ≤ {k}) ({b} : {k} {less} {high}), {test})"),
        })
    }

    /// An array element, with a proof that it exists.
    fn element(&mut self, array: &'a Expr, index: &'a Expr, env: &[Local]) -> Text<(String, String, String, Type)> {
        let ((array, typ), (index, _)) = (self.value(array, env)?, self.value(index, env)?);
        let item = element(&typ)?;
        let h = self.name("h");
        let have = format!("have {h} : 0 ≤ {index} ∧ {index} < {} := {}; ", size(&array, &typ), self.proof("index"));
        Ok((have, array, index, item))
    }

    /// The array that holds a place, with a new value in it.
    fn stored(&mut self, place: &'a Expr, value: String, env: &[Local]) -> Text<(&'a str, String)> {
        match place {
            Expr::Var(name) => Ok((name, value)),
            Expr::Index(array, index) => {
                let (have, whole, index, _) = self.element(array, index, env)?;
                self.stored(array, format!("({have}{whole}.set {index} {value})"), env)
            }
            _ => Err("an assignment through this place cannot be used in a proof yet".into()),
        }
    }

    fn cond(&mut self, e: &'a Expr, env: &[Local]) -> Text {
        if let Some(q) = quantified(e) {
            let text = self.quantifier(q, env)?;
            return self.sized(text);
        }
        let text = match e {
            Expr::BoolLit(true) => "True".into(),
            Expr::BoolLit(false) => "False".into(),
            Expr::Unary(op, a) if op == "!" => format!("(¬ {})", self.cond(a, env)?),
            Expr::Binary(op, a, b) if op == "&&" || op == "||" => {
                let (left, right) = (self.cond(a, env)?, self.cond(b, env)?);
                match (op.as_str(), self.partial(b)) {
                    ("&&", false) => format!("({left} ∧ {right})"),
                    ("||", false) => format!("({left} ∨ {right})"),
                    ("&&", true) => format!("(if {} : {left} then {right} else False)", self.name("h")),
                    _ => format!("(if {} : {left} then True else {right})", self.name("h")),
                }
            }
            Expr::Binary(op, a, b) if matches!(op.as_str(), "==" | "!=" | "<" | "<=" | ">" | ">=") => {
                let ((left, typ), (right, _)) = (self.value(a, env)?, self.value(b, env)?);
                if lean_type(&typ)?.contains("Heme.Arr") {
                    return Err("== on arrays cannot be used in a proof yet. Compare their elements with all".into());
                }
                let op = match op.as_str() {
                    "==" => "=",
                    "!=" => "≠",
                    "<=" => "≤",
                    ">=" => "≥",
                    op => op,
                };
                format!("({left} {op} {right})")
            }
            Expr::If(c, a, b) if !is_block(c, b) => {
                let (saved, claim) = (self.operand.replace(env.len()), std::mem::replace(&mut self.claim, true));
                let c = self.cond(c, env)?;
                let h = self.name("h");
                let a = self.run(a, env.to_vec(), &Then::Done)?.0;
                let b = self.run(b, env.to_vec(), &Then::Done)?.0;
                (self.operand, self.claim) = (saved, claim);
                format!("(if {h} : {c} then {a} else {b})")
            }
            other => format!("({} = true)", self.value(other, env)?.0),
        };
        self.sized(text)
    }

    fn value(&mut self, e: &'a Expr, env: &[Local]) -> Text<(String, Type)> {
        if quantified(e).is_some() {
            return Ok((format!("(decide {})", self.cond(e, env)?), Type::Bool));
        }
        let (text, typ) = match e {
            Expr::IntLit(n) => (format!("({n} : Int32)"), Type::I32),
            Expr::I64Lit(n) => (format!("({n} : Int64)"), Type::I64),
            Expr::BoolLit(b) => (b.to_string(), Type::Bool),
            Expr::Var(name) => {
                let local = env.iter().rev().find(|l| l.heme == *name).ok_or_else(|| format!("unknown variable {name}"))?;
                (local.text(), local.typ.clone())
            }
            Expr::Borrow { target, mutable: false } => self.value(target, env)?,
            Expr::Unary(op, a) if op == "-" => {
                let (a, typ) = self.value(a, env)?;
                lean_type(&typ)?;
                (format!("(-{a})"), typ)
            }
            Expr::Binary(op, a, b) if matches!(op.as_str(), "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" | "<<" | ">>" | ">>>") => {
                let zero_free = literal(b);
                let ((a, typ), (b, _)) = (self.value(a, env)?, self.value(b, env)?);
                let wide = match peel_borrow(&typ) {
                    Type::I32 => "32",
                    Type::I64 => "64",
                    other => return Err(format!("{} arithmetic cannot be used in a proof yet", other.canonical_name())),
                };
                let text = match op.as_str() {
                    "/" | "%" if !zero_free => {
                        let h = self.name("h");
                        format!("(have {h} : {b} ≠ 0 := (by first | heme_divisor | heme_step_{} | fail \"heme: divisor\"); {a} {op} {b})", self.tactic)
                    }
                    "&" => format!("({a} &&& {b})"),
                    "|" => format!("({a} ||| {b})"),
                    "^" => format!("({a} ^^^ {b})"),
                    "<<" => format!("({a} <<< {b})"),
                    ">>" => format!("({a} >>> {b})"),
                    ">>>" => format!("(({a}.toUInt{wide} >>> {b}.toUInt{wide}).toInt{wide})"),
                    op => format!("({a} {op} {b})"),
                };
                (text, typ)
            }
            Expr::Unary(..) | Expr::Binary(..) => (format!("(decide {})", self.cond(e, env)?), Type::Bool),
            Expr::Call(name, args) => {
                let values = args.iter().map(|a| self.value(a, env)).collect::<Text<Vec<_>>>()?;
                match (name.as_str(), values.as_slice()) {
                    ("tuple", items) => (
                        format!("({})", items.iter().map(|(v, _)| v.as_str()).collect::<Vec<_>>().join(", ")),
                        Type::Tuple(items.iter().map(|(_, t)| t.clone()).collect()),
                    ),
                    ("i32", [(v, Type::I64)]) => (format!("({v}.toInt32)"), Type::I32),
                    ("i64", [(v, Type::I32)]) => (format!("({v}.toInt64)"), Type::I64),
                    ("i32", [(v, Type::I32)]) => (v.clone(), Type::I32),
                    ("i64", [(v, Type::I64)]) => (v.clone(), Type::I64),
                    ("len", [(v, typ)]) if element(typ).is_ok() => (size(v, typ), Type::I32),
                    ("array", [(n, _), (v, typ)]) => {
                        let h = self.name("h");
                        (format!("(have {h} : 0 ≤ {n} := {}; Heme.Arr.make {n} {v} {h})", self.proof("length")), Type::MutSlice(Box::new(typ.clone())))
                    }
                    _ => {
                        let f = self.functions.get(name.as_str()).ok_or_else(|| format!("{name} cannot be used in a proof yet"))?;
                        let f = *f;
                        let mut args = values.iter().map(|(v, _)| format!(" {v}")).collect::<String>();
                        if required(f).next().is_some() {
                            args += &format!(" {}", self.proof("requires"));
                        }
                        (format!("({}{args})", quote("fn.", name)), f.return_type.clone())
                    }
                }
            }
            Expr::TupleIndex(target, i) => self.field(target, &i.to_string(), env)?,
            Expr::Field(target, name) => self.field(target, name, env)?,
            Expr::RecordLit(fields) => {
                let mut values = fields.iter().map(|(n, e)| Ok((n.clone(), self.value(e, env)?))).collect::<Text<Vec<_>>>()?;
                values.sort_by(|a, b| a.0.cmp(&b.0));
                let text = values.iter().map(|(_, (v, _))| v.as_str()).collect::<Vec<_>>().join(", ");
                (format!("({text})"), Type::Record(values.into_iter().map(|(n, (_, t))| (n, t)).collect()))
            }
            Expr::EnumConstruct { enum_name, variant, payload } => {
                let typ = Type::Enum(enum_name.clone());
                let make = format!("{}.{}", quote("enum.", enum_name), quote("", variant));
                let declared = self.enums[enum_name].variants.iter().find(|v| v.name == *variant).and_then(|v| v.payload.clone());
                let text = match (payload, declared.as_ref().and_then(parts)) {
                    (None, _) => make,
                    (Some(e), None) => format!("({make} {})", self.value(e, env)?.0),
                    (Some(e), Some(fields)) => {
                        let value = self.value(e, env)?.0;
                        // Build from the parts, so that a proof sees them.
                        match &**e {
                            Expr::RecordLit(items) => {
                                let mut items = items.iter().collect::<Vec<_>>();
                                items.sort_by(|a, b| a.0.cmp(&b.0));
                                let args = items.iter().map(|(_, e)| Ok(format!(" {}", self.value(e, env)?.0))).collect::<Text<String>>()?;
                                format!("({make}{args})")
                            }
                            Expr::Call(name, items) if name == "tuple" => {
                                let args = items.iter().map(|e| Ok(format!(" {}", self.value(e, env)?.0))).collect::<Text<String>>()?;
                                format!("({make}{args})")
                            }
                            _ => {
                                let p = self.name("p");
                                let args = (0..fields.len()).map(|i| format!(" {}", project(&p, i, fields.len()))).collect::<String>();
                                format!("(let {p} := {value}; {make}{args})")
                            }
                        }
                    }
                };
                (text, typ)
            }
            Expr::If(..) | Expr::Match(..) => {
                let (saved, claim) = (self.operand.replace(env.len()), std::mem::replace(&mut self.claim, false));
                let out = self.branch(e, env.to_vec(), &Then::Done)?;
                (self.operand, self.claim) = (saved, claim);
                out
            }
            Expr::StringLit(_) => return Err("strings cannot be used in a proof yet".into()),
            Expr::F32Lit(_) | Expr::F64Lit(_) => return Err("floating-point numbers cannot be used in a proof yet".into()),
            Expr::ArrayLit(items) => {
                let values = items.iter().map(|e| self.value(e, env)).collect::<Text<Vec<_>>>()?;
                let k = self.name("k");
                let ((last, typ), rest) = values.split_last().ok_or("empty array")?;
                let body = rest.iter().enumerate().rev().fold(last.clone(), |text, (i, (v, _))| format!("if {k} = {i} then {v} else {text}"));
                let n = values.len();
                (format!("(Heme.Arr.mk {n} (fun ({k} : Int32) => {body}) (by decide))"), Type::Array(Box::new(typ.clone()), n))
            }
            Expr::Index(array, index) => {
                let (have, array, index, typ) = self.element(array, index, env)?;
                (format!("({have}{array}.at' {index})"), typ)
            }
            Expr::ParMap { .. } => return Err("par_map cannot be used in a proof yet".into()),
            Expr::Borrow { .. } => return Err("mutable borrows cannot be used in a proof yet".into()),
        };
        Ok((self.sized(text)?, typ))
    }

    /// Translate `if` or `match` with everything that follows it inside each
    /// branch, so branches may return early or assign to outer locals.
    fn branch(&mut self, e: &'a Expr, env: Vec<Local>, then: &Then<'a, '_>) -> Text<(String, Type)> {
        let (text, typ) = match e {
            // A block expression. Its other branch is empty and never runs.
            Expr::If(c, body, rest) if is_block(c, rest) || matches!(**c, Expr::BoolLit(true)) => return self.run(body, env, then),
            Expr::If(c, a, b) => {
                let c = self.cond(c, &env)?;
                let h = self.name("h");
                let mark = self.facts.len();
                self.facts.push(Fact { name: h.clone(), proof: h.clone(), claim: c.clone() });
                let (a, typ) = self.run(a, env.clone(), then)?;
                self.facts.truncate(mark);
                self.facts.push(Fact { name: h.clone(), proof: h.clone(), claim: format!("(¬ {c})") });
                let (b, other) = self.run(b, env, then)?;
                self.facts.truncate(mark);
                (format!("(if {h} : {c} then {a} else {b})"), if typ == never() { other } else { typ })
            }
            Expr::Match(value, arms) => {
                let (value, _) = self.value(value, &env)?;
                let mut text = format!("(match {value} with");
                let mut result = never();
                for arm in arms {
                    let (pattern, env) = self.pattern(arm, &env)?;
                    let (body, typ) = self.run(&arm.body, env, then)?;
                    write!(text, " | {pattern} => {body}").unwrap();
                    if result == never() {
                        result = typ;
                    }
                }
                (text + ")", result)
            }
            _ => unreachable!("not a branch"),
        };
        Ok((self.sized(text)?, typ))
    }

    fn pattern(&mut self, arm: &'a MatchArm, env: &[Local]) -> Text<(String, Vec<Local>)> {
        let mut env = env.to_vec();
        if arm.variant == WILDCARD {
            return Ok(("_".into(), env));
        }
        let mut text = format!("{}.{}", quote("enum.", &arm.enum_name), quote("", &arm.variant));
        let payload = self.enums[&arm.enum_name].variants.iter().find(|v| v.name == arm.variant).and_then(|v| v.payload.clone());
        if let Some(typ) = payload {
            let names = parts(&typ).map_or_else(|| vec![String::new()], |fields| fields.into_iter().map(|(n, _)| format!(".{n}")).collect());
            let binding = arm.binding.as_deref().unwrap_or(WILDCARD);
            let lean = names.iter().map(|n| self.name(&format!("{binding}{n}"))).collect::<Vec<_>>();
            let types = parts(&typ).map_or_else(|| vec![typ.clone()], |fields| fields.into_iter().map(|(_, t)| t).collect());
            for (n, typ) in lean.iter().zip(types) {
                write!(text, " {n}").unwrap();
                self.types.insert(n.clone(), lean_type(&typ)?);
            }
            env.push(Local { heme: binding.into(), typ, lean });
        }
        Ok((text, env))
    }

    fn run(&mut self, block: &'a [Stmt], env: Vec<Local>, then: &Then<'a, '_>) -> Text<(String, Type)> {
        let depth = env.len();
        self.statements(block, env, &Then::Leave { depth, next: then })
    }

    /// The value of an expression, passed on to what follows it.
    fn tail(&mut self, e: &'a Expr, env: Vec<Local>, then: &Then<'a, '_>) -> Text<(String, Type)> {
        let branches = matches!(e, Expr::If(..) | Expr::Match(..)) && quantified(e).is_none();
        if branches && (then.done() || escapes(std::slice::from_ref(&Stmt::FinalExpr(e.clone())))) {
            return self.branch(e, env, then);
        }
        let value = if self.claim && then.done() { (self.cond(e, &env)?, Type::Bool) } else { self.value(e, &env)? };
        self.finish(value, env, then)
    }

    fn finish(&mut self, value: (String, Type), mut env: Vec<Local>, then: &Then<'a, '_>) -> Text<(String, Type)> {
        match then {
            Then::Done => Ok(value),
            Then::Leave { depth, next } => {
                env.truncate(*depth);
                self.finish(value, env, next)
            }
            Then::Bind { name, rest, next } => {
                let lean = self.name(name.unwrap_or(WILDCARD));
                let mark = self.facts.len();
                self.remember(&lean, &value.1, &value.0);
                env.push(Local { heme: name.unwrap_or(WILDCARD).into(), typ: value.1, lean: vec![lean.clone()] });
                let (rest, typ) = self.statements(rest, env, next)?;
                self.facts.truncate(mark);
                Ok((self.sized(format!("(let {lean} := {}; {rest})", value.0))?, typ))
            }
            Then::Body { mode, .. } => Ok(self.next_iteration(*mode, &env)),
        }
    }

    /// Keep what a new local stands for, for the loops that follow.
    fn remember(&mut self, lean: &str, typ: &Type, value: &str) {
        let Ok(typ) = lean_type(typ) else { return };
        self.types.insert(lean.into(), typ);
        if !["let ", "match ", "fun "].iter().any(|w| value.contains(w)) {
            let name = self.name("is");
            self.facts.push(Fact { name, proof: "rfl".into(), claim: format!("({lean} = {value})") });
        }
    }

    fn statements(&mut self, block: &'a [Stmt], env: Vec<Local>, then: &Then<'a, '_>) -> Text<(String, Type)> {
        let Some((first, rest)) = block.split_first() else {
            return self.finish(("()".into(), Type::Unit), env, then);
        };
        if contracts::claim(first).is_some() {
            return self.statements(rest, env, then);
        }
        match first {
            Stmt::FinalExpr(e) => self.tail(e, env, then),
            Stmt::Let { name, expr, .. } => self.tail(expr, env, &Then::Bind { name: Some(name), rest, next: then }),
            Stmt::ExprStmt(e) => self.tail(e, env, &Then::Bind { name: None, rest, next: then }),
            Stmt::Return(e) if self.operand.is_none() => match Self::returns(then) {
                Some(exit) => Ok((exit, never())),
                None => self.tail(e, env, &Then::Done),
            },
            Stmt::Return(_) => Err("an early return inside an operand cannot be translated yet. Bind the value with let first".into()),
            Stmt::Assign { name, expr } => {
                let value = self.value(expr, &env)?.0;
                self.assign(name, value, rest, env, then)
            }
            Stmt::IndexAssign { array, index, expr } => {
                let value = self.value(expr, &env)?.0;
                let (have, whole, index, _) = self.element(array, index, &env)?;
                let (name, value) = self.stored(array, format!("({have}{whole}.set {index} {value})"), &env)?;
                self.assign(name, value, rest, env, then)
            }
            Stmt::While { cond, body } => {
                if let Some((name, _)) = calls(body).into_iter().chain(calls_in(cond)).find(|(name, _)| self.group.iter().any(|g| g == name)) {
                    return Err(format!("a loop that calls {name} again cannot be used in a proof yet"));
                }
                self.looped(cond, body, rest, env, then)
            }
            Stmt::Break => self.leave(then, env),
            Stmt::Continue => self.again(then, env),
        }
    }

    fn assign(&mut self, name: &str, value: String, rest: &'a [Stmt], mut env: Vec<Local>, then: &Then<'a, '_>) -> Text<(String, Type)> {
        let at = env.iter().rposition(|l| l.heme == *name).ok_or_else(|| format!("unknown variable {name}"))?;
        if self.operand.is_some_and(|outer| at < outer) {
            return Err(format!("an assignment to {name} inside an operand cannot be translated yet"));
        }
        let lean = self.name(name);
        let mark = self.facts.len();
        self.remember(&lean, &env[at].typ.clone(), &value);
        env[at].lean = vec![lean.clone()];
        let (rest, typ) = self.statements(rest, env, then)?;
        self.facts.truncate(mark);
        Ok((self.sized(format!("(let {lean} := {value}; {rest})"))?, typ))
    }

    fn params(&mut self, f: &'a Function) -> Text<(String, Vec<Local>)> {
        let mut text = String::new();
        let mut env = Vec::new();
        for p in &f.params {
            let lean = quote("", &p.name);
            write!(text, " ({lean} : {})", lean_type(&p.typ)?).unwrap();
            self.types.insert(lean.clone(), lean_type(&p.typ)?);
            env.push(Local { heme: p.name.clone(), typ: p.typ.clone(), lean: vec![lean] });
        }
        self.facts.clear();
        let required = required(f).map(|e| Ok((self.cond(e, &env)?, self.conditional(e)))).collect::<Text<Vec<_>>>()?;
        if !required.is_empty() {
            let given = loops::all_of(&required, &mut || self.name("h"));
            write!(text, " («given» : {given})").unwrap();
            self.facts.push(Fact { name: "«given»".into(), proof: "«given»".into(), claim: given });
        }
        Ok((text, env))
    }

    /// The tactics that look for the proofs inside the definitions that come
    /// next. They may use what is defined so far.
    fn tactics(&mut self, known: &[&[String]], plain: &[String]) -> String {
        self.tactic += 1;
        let k = self.tactic;
        let known = known.concat().join(", ");
        let grind = if known.is_empty() { "grind".to_string() } else { format!("grind [{known}]") };
        let unfold = if plain.is_empty() { String::new() } else { format!("(try simp only [{}, Heme.after_eq, dite_eq_ite] at *); ", plain.join(", ")) };
        // A proof outside the definition keeps the definition small. Its own
        // lemma also gets checked at once, so a bad attempt can still fail.
        let split = format!("as_aux_lemma => (heme_facts <;> first | quickly (heme_linear; {grind}) | attempts (heme_meet <;> quickly {grind}) | quickly {grind} | attempt (heme_cases <;> {grind}) | attempt (heme_same; {grind}))");
        let mut look = format!("attempt (heme_values; as_aux_lemma => (heme_facts <;> heme_linear <;> {grind})) | quickly (heme_values; as_aux_lemma => {grind}) | attempts (heme_values; {split})");
        // Algebra and case splits need to see what the called functions do.
        if !plain.is_empty() {
            write!(look, " | attempts (heme_values; {unfold}heme_values; {split})").unwrap();
        }
        let ends = ["gap", "gap1", "down", "falls"].iter().flat_map(|l| ["Int32", "Int64"].map(|t| format!(" | ((with_reducible apply {t}.heme_{l}) <;> heme_look_{k})"))).collect::<String>();
        format!(
            "macro \"heme_look_{k}\" : tactic => `(tactic| first | {look})\n\
             macro \"heme_step_{k}\" : tactic => `(tactic| first | heme_look_{k} | attempt (heme_values; as_aux_lemma => (simp_all; done)) | attempt ({unfold}bv_decide (timeout := 5)))\n\
             macro \"heme_less_{k}\" : tactic => `(tactic| (heme_values; first{ends} | attempt heme_ends | fail \"heme: ends\"))\n"
        )
    }

    /// A law as a Lean signature.
    fn statement(&mut self, law: &Law, f: &Function) -> Text {
        let f = self.functions[f.name.as_str()];
        self.current = f.name.clone();
        let (mut params, env) = self.params(f)?;
        let (condition, claim) = split(law, f);
        if let Some(c) = condition {
            let given = self.cond(c, &env)?;
            write!(params, " («given» : {given})").unwrap();
            self.facts.push(Fact { name: "«given»".into(), proof: "«given»".into(), claim: given });
        }
        self.claim = true;
        let claim = self.run(claim, env, &Then::Done)?.0;
        self.claim = false;
        Ok(format!("{}{params} : {claim}", quote("law.", &law.name)))
    }

    fn function(&mut self, f: &'a Function, recursive: bool, mutual: bool) -> Text {
        if !f.effects.is_empty() {
            return Err("it has effects".into());
        }
        let (params, env) = self.params(f)?;
        let result = lean_type(&f.return_type)?;
        let body = self.run(&f.body, env, &Then::Done)?.0;
        let mut text = format!("def {}{params} : {result} := {body}\n", quote("fn.", &f.name));
        if recursive && !mutual && let Some(measure) = measure(f) {
            // The range of a parameter is a fact that omega cannot see.
            let ranges = f.params.iter().filter_map(|p| match p.typ {
                Type::I32 => Some(format!("try have := Int32.heme_range {}\n  ", quote("", &p.name))),
                Type::I64 => Some(format!("try have := Int64.heme_range {}\n  ", quote("", &p.name))),
                _ => None,
            }).collect::<String>();
            writeln!(text, "termination_by {measure}\ndecreasing_by all_goals\n  {ranges}heme_ends").unwrap();
        }
        Ok(text)
    }
}

/// The conditions that a function needs.
fn required(f: &Function) -> impl Iterator<Item = &Expr> {
    f.body.iter().map_while(contracts::claim).map(|(_, e)| e)
}

fn element(typ: &Type) -> Text<Type> {
    match peel_borrow(typ) {
        Type::Array(item, _) | Type::Slice(item) | Type::MutSlice(item) => Ok((**item).clone()),
        other => Err(format!("values of type {} cannot be used in a proof yet", other.canonical_name())),
    }
}

/// The length of an array. A type can fix it.
fn size(array: &str, typ: &Type) -> String {
    match peel_borrow(typ) {
        Type::Array(_, n) => format!("({n} : Int32)"),
        _ => format!("{array}.len"),
    }
}

/// A number that gets smaller with each recursive call, judging by how the
/// arguments look. Lean checks that it does. Lean finds recursion over an
/// enum by itself.
fn measure(f: &Function) -> Option<String> {
    let calls = calls(&f.body).into_iter().filter(|(name, _)| *name == f.name).map(|(_, args)| args).collect::<Vec<_>>();
    let is = |e: &Expr, i: usize| matches!(e, Expr::Var(n) if *n == f.params[i].name);
    let shrinks = |i: usize| calls.iter().all(|args| match &args[i] {
        Expr::Binary(op, a, _) if op == "-" || op == "/" => is(a, i),
        Expr::Binary(op, _, b) if op == "%" => is(b, i),
        _ => false,
    });
    let integers = (0..f.params.len()).filter(|i| matches!(f.params[*i].typ, Type::I32 | Type::I64)).collect::<Vec<_>>();
    let name = |i: usize| quote("", &f.params[i].name);
    if let Some(i) = integers.iter().find(|i| shrinks(**i)) {
        return Some(format!("{}.toInt.natAbs", name(*i)));
    }
    if (0..f.params.len()).any(|i| matches!(f.params[i].typ, Type::Enum(_)) && calls.iter().any(|args| !is(&args[i], i))) {
        return None;
    }
    let grows = |i: usize| calls.iter().any(|args| matches!(&args[i], Expr::Binary(op, a, _) if op == "+" && is(a, i)));
    if let Some(low) = integers.iter().find(|i| grows(**i))
        && let Some(high) = integers.iter().find(|i| *i != low && calls.iter().any(|args| is(&args[**i], **i)))
    {
        return Some(format!("({}.toInt - {}.toInt).toNat", name(*high), name(*low)));
    }
    integers.first().map(|i| format!("{}.toInt.natAbs", name(*i)))
}

fn declare(decl: &EnumDecl) -> Text {
    let name = quote("enum.", &decl.name);
    let mut text = format!("inductive {name} where");
    for variant in &decl.variants {
        write!(text, " | {}", quote("", &variant.name)).unwrap();
        if let Some(payload) = &variant.payload {
            let types = parts(payload).map_or_else(|| vec![payload.clone()], |fields| fields.into_iter().map(|(_, t)| t).collect());
            for typ in types {
                write!(text, " (_ : {})", lean_type(&typ)?).unwrap();
            }
        }
    }
    Ok(text + "\n")
}

/// The proof attempts, cheapest first. `parts` holds facts that equate the
/// payloads of equal enum values.
fn attempts(law: &Law, claim: &Function, plain: &[String], recursive: &[String], parts: &[String], loops: bool) -> Vec<String> {
    let used = law.using.iter().map(|n| quote("law.", n)).collect::<Vec<_>>();
    let grind = |names: &[&[String]]| if names.iter().all(|n| n.is_empty()) { "grind".to_string() } else { format!("grind [{}]", names.concat().join(", ")) };
    let full = grind(&[plain, recursive, &used]);
    let mut out = vec![grind(&[plain, &used])];
    if claim.params.is_empty() {
        out.insert(0, "decide".into());
    }
    if recursive.is_empty() {
        let unfold = if plain.is_empty() { String::new() } else { format!("(try simp only [{}, Heme.after_eq, dite_eq_ite] at *); ", plain.join(", ")) };
        out.push(format!("{unfold}heme_remainders; bv_decide (timeout := 5)"));
        out.push(format!("{unfold}bv_decide (timeout := 5)"));
        // Follow every branch down to facts about plain integers.
        out.push(format!(
            "{unfold}(repeat' first | split | split at *) <;> (try simp only [{}] at *) <;> (try subst_vars) <;> first | contradiction | bv_decide (timeout := 5) | {full}",
            [&["reduceCtorEq".to_string()], parts].concat().join(", ")
        ));
    }
    // State what each loop guarantees and look at each case.
    let stated = {
        let unfold = if plain.is_empty() { String::new() } else { format!("(try simp only [{}, Heme.after_eq] at *); ", plain.join(", ")) };
        let look = format!("{unfold}heme_values; heme_loops; heme_open");
        [
            format!("{look}; heme_same; {}", grind(&[&used])),
            format!("{look}; heme_facts <;> first | quickly (heme_linear; {full}) | quickly {full} | attempts (heme_meet <;> quickly {full}) | attempt (heme_cases <;> {full})"),
        ]
    };
    if loops {
        out.extend(stated.clone());
    }
    // One step of a definition is often enough, and never runs away.
    for f in recursive {
        let rest = grind(&[plain, &used]);
        let tidy = "try simp only [Int32.add_sub_cancel, Int64.add_sub_cancel, Int32.sub_add_cancel, Int64.sub_add_cancel]";
        out.push(format!("rw [{f}]; {tidy}; {rest}"));
        out.push(format!("conv => lhs; rw [{f}]\n    {tidy}; {rest}"));
    }
    let mut seen = HashSet::new();
    for (name, args) in calls(&claim.body) {
        // Lean needs distinct variables, but a constant works where the
        // function passes its parameter on unchanged.
        let mut vars = HashSet::new();
        let args = args.iter().map(|a| match a {
            Expr::Var(n) if claim.params.iter().any(|p| p.name == *n) && vars.insert(n) => Some(quote("", n)),
            Expr::IntLit(n) => Some(format!("({n} : Int32)")),
            Expr::I64Lit(n) => Some(format!("({n} : Int64)")),
            _ => None,
        }).collect::<Option<Vec<_>>>();
        let f = quote("fn.", name);
        if let Some(args) = args && !vars.is_empty() && recursive.contains(&f) {
            let call = format!("{f} {}", args.join(" "));
            if seen.insert(call.clone()) {
                out.push(format!("fun_induction {call} <;> {full}"));
            }
        }
    }
    for p in claim.params.iter().filter(|p| matches!(p.typ, Type::Enum(_))) {
        out.push(format!("induction {} <;> {full}", quote("", &p.name)));
    }
    if !recursive.is_empty() {
        out.push(full);
    }
    if !loops {
        out.extend(stated);
    }
    out
}

/// The function of a law, split into its precondition and its claim.
pub fn split<'a>(law: &Law, f: &'a Function) -> (Option<&'a Expr>, &'a Block) {
    match f.body.as_slice() {
        [Stmt::FinalExpr(Expr::If(condition, claim, _))] if law.requires => (Some(condition), claim),
        _ => (None, &f.body),
    }
}

const OPTIONS: &str = "set_option autoImplicit false\nset_option linter.all false\nset_option maxHeartbeats 0\n";

/// What every obligation starts with.
pub fn prelude() -> String {
    let mut source = format!("import Std.Tactic.BVDecide\nimport Lean.Elab.Tactic\n{OPTIONS}");
    source += &SUPPORT.replace("INT", "Int32").replace("HALF", "2147483648").replace("BITS", "32").replace("ROOT", "46340");
    source += &SUPPORT.replace("INT", "Int64").replace("HALF", "9223372036854775808").replace("BITS", "64").replace("ROOT", "3037000499");
    source + ARRAYS + TACTICS
}

/// The same source with the prelude as an imported module, so that Lean
/// checks it once for many laws. Line numbers stay the same.
pub fn importing(source: &str, prelude: &str, module: &str) -> String {
    let own = source.strip_prefix(prelude).expect("an obligation starts with the prelude");
    let header = format!("import {module}\n{OPTIONS}");
    let blank = "\n".repeat(prelude.lines().count() - header.lines().count());
    header + &blank + own
}

/// Lean source that proves one law of a checked module.
pub fn obligation(module: &ModuleAst, law: &Law) -> Text<Obligation> {
    let functions = module.functions.iter().map(|f| (f.name.as_str(), f)).collect::<HashMap<_, _>>();
    let laws = module.laws.iter().map(|l| (l.name.as_str(), l)).collect::<HashMap<_, _>>();
    let mut lean = Lean {
        functions, enums: enum_map(module), fresh: 0, size: 0, claim: false, operand: None, current: String::new(), group: vec![], tactic: 0,
        types: HashMap::new(), facts: vec![], loops: HashMap::new(), defs: vec![],
    };
    let of = |law: &Law| module.functions.iter().find(|f| f.name == law.function_name()).ok_or("missing law");
    let edges = |name: &str| {
        let f = module.functions.iter().find(|f| f.name == name);
        f.map_or_else(Vec::new, |f| {
            let mut names = calls(&f.body).into_iter().map(|(n, _)| n.to_string()).filter(|n| module.functions.iter().any(|f| f.name == *n)).collect::<Vec<_>>();
            names.sort();
            names.dedup();
            names
        })
    };
    let roots = law.using.iter().map(|n| laws[n.as_str()].function_name()).chain([law.function_name()]).collect::<Vec<_>>();
    let order = groups(&roots, &edges);

    let mut types = Vec::new();
    for f in order.iter().flatten().filter_map(|n| lean.functions.get(n.as_str()).copied()) {
        f.params.iter().map(|p| &p.typ).chain([&f.return_type]).for_each(|t| mentions(t, &mut types));
        visit(&f.body, &mut |e| {
            if let Expr::EnumConstruct { enum_name, .. } = e {
                types.push(enum_name.clone());
            }
            true
        });
    }
    types.sort();
    types.dedup();
    let enums = lean.enums.clone();
    let payloads = |name: &str| {
        let mut out = Vec::new();
        enums.get(name).into_iter().flat_map(|e| &e.variants).filter_map(|v| v.payload.as_ref()).for_each(|t| mentions(t, &mut out));
        out.sort();
        out.dedup();
        out
    };

    let mut source = prelude();
    let mut lines = Vec::new();
    let mut add = |source: &mut String, what: &str, text: &str| {
        lines.push((source.lines().count() + 1, what.to_string()));
        source.push_str(text);
    };
    for group in groups(&types, &payloads) {
        let text = group.iter().map(|n| declare(&enums[n])).collect::<Text<String>>()?;
        let text = if group.len() > 1 { format!("mutual\n{text}end\n") } else { text };
        add(&mut source, "", &text);
    }
    // Quantifiers make some conditions undecidable by computation.
    source += "attribute [local instance low] Classical.propDecidable\nnoncomputable section\n";
    let (mut plain, mut recursive) = (Vec::new(), Vec::new());
    let mut assumed = Vec::<String>::new();
    let mut done = HashSet::<&str>::new();
    for group in order.iter().map(Some).chain([None]) {
        if group.is_some_and(|g| g[0].starts_with(crate::compiler::laws::PREFIX)) {
            continue;
        }
        // A law can help with everything after the functions it mentions.
        // Each law named here has its own proof. See `weak` in the driver.
        for law in law.using.iter().map(|n| laws[n.as_str()]) {
            let name = quote("law.", &law.name);
            let ready = || groups(&[law.function_name()], &edges).iter().flatten().all(|n| n.starts_with(crate::compiler::laws::PREFIX) || done.contains(n.as_str()));
            if !assumed.contains(&name) && ready() {
                source += &lean.tactics(&[&plain, &recursive, &assumed], &plain);
                let text = lean.statement(law, of(law)?)?;
                let defs = std::mem::take(&mut lean.defs).concat();
                add(&mut source, "law", &defs);
                add(&mut source, "law", &format!("axiom {text}\n"));
                assumed.push(name);
            }
        }
        let Some(group) = group else { break };
        let mutual = group.len() > 1;
        source += &lean.tactics(&[&plain, &recursive, &assumed], &plain);
        lean.group = group.clone();
        let mut text = String::new();
        for name in group {
            let f = lean.functions[name.as_str()];
            let looped = mutual || edges(name).contains(name);
            lean.current = name.clone();
            text += &lean.function(f, looped, mutual).map_err(|e| format!("fn {name}: {e}"))?;
            if looped { &mut recursive } else { &mut plain }.push(quote("fn.", name));
            done.insert(name);
        }
        let text = if mutual { format!("mutual\n{text}end\n") } else { text };
        let defs = std::mem::take(&mut lean.defs).concat();
        add(&mut source, &group[0], &(defs + &text));
    }
    lean.group.clear();
    source += &lean.tactics(&[&plain, &recursive, &assumed], &plain);
    let theorem = lean.statement(law, of(law)?)?;
    let defs = std::mem::take(&mut lean.defs).concat();
    add(&mut source, "law", &defs);
    let facts = types.iter().filter_map(|n| enums.get(n)).flat_map(|e| {
        e.variants.iter().filter(|v| v.payload.is_some()).map(|v| format!("{}.{}.injEq", quote("enum.", &e.name), quote("", &v.name)))
    }).collect::<Vec<_>>();
    let tries = attempts(law, of(law)?, &plain, &recursive, &facts, !lean.loops.is_empty()).iter().map(|t| format!("  | {}\n    {t}\n", if t.contains("quickly") { "attempts" } else { "attempt" })).collect::<String>();
    let scalar = of(law)?.params.iter().all(|p| matches!(p.typ, Type::I32 | Type::I64 | Type::Bool));
    let search = (recursive.is_empty() && scalar && lean.loops.is_empty()).then(|| {
        let unfold = if plain.is_empty() { String::new() } else { format!("  try simp only [{}, Heme.after_eq, dite_eq_ite] at *\n", plain.join(", ")) };
        format!("{source}theorem {theorem} := by\n{unfold}  bv_decide\n")
    });
    add(&mut source, "law", &format!("theorem {theorem} := by first\n{tries}  | fail \"heme: law\"\n"));
    source += &format!("#print axioms {}\n", quote("law.", &law.name));
    Ok(Obligation { source, lines, search })
}
