//! Surface syntax that lowers to the existing core AST while parsing. Every
//! backend, the ownership checker and the canonical hash see only the core
//! forms. Generated locals start with a dot, so source cannot name them.
use super::{
    AliasMap, Block, CompileError, ConstEvaluator, EnumDecl, Expr, MatchArm, Parser, Result, Stmt,
    Token, Type, canonical_expr, const_to_expr, generics,
};
use std::collections::{HashMap, HashSet};

/// Holds a match scrutinee that must be evaluated once.
const SCRUTINEE: &str = ".match";
/// Prefix of the subscripts saved by a compound indexed assignment.
const SUBSCRIPT: &str = ".at.";
/// Prefix of the value taken apart by a destructuring let.
const PARTS: &str = ".parts.";
/// The variant name of a final `_` arm. Identifier patterns cannot produce it.
pub const WILDCARD: &str = "_";

/// The enum name in the match and early return that `?` becomes, and the
/// variant name of its failing arm. The checker fills in the real names.
pub(super) const TRY: &str = "?";
/// Payload bindings of the arms that `?` becomes.
const PROPAGATED: &str = ".try";
/// Copies made for or-patterns and guard fallbacks, in statements.
const MAX_COPIES: usize = 20_000;

/// Positions of the successful and the failing variant of an enum shaped
/// like Option or Result.
pub(super) fn outcome(decl: &EnumDecl) -> Option<(usize, usize)> {
    let find = |name: &str, payload: bool| {
        decl.variants.iter().position(|v| v.name == name && v.payload.is_some() == payload)
    };
    if decl.variants.len() != 2 {
        return None;
    }
    find("Ok", true).zip(find("Err", true)).or_else(|| find("Some", true).zip(find("None", false)))
}

/// One alternative of a match on an enum.
struct Alternative {
    enum_name: String,
    variant: String,
    binding: Option<String>,
    guard: Option<Expr>,
    body: Block,
    token: Token,
}

#[derive(Clone, Debug)]
pub struct ConstDecl {
    pub name: String,
    pub typ: Type,
    pub value: Expr,
    pub public: bool,
    pub start: usize,
    pub end: usize,
}

/// A block in value position is `if !false` with no else arm. The spelling
/// keeps `if true { 1 }` an error like any other value without an else.
pub(crate) fn block_expr(body: Vec<Stmt>) -> Expr {
    let always = Expr::Unary("!".into(), Box::new(Expr::BoolLit(false)));
    Expr::If(Box::new(always), body, Vec::new())
}

pub fn is_block(cond: &Expr, otherwise: &[Stmt]) -> bool {
    otherwise.is_empty()
        && matches!(cond, Expr::Unary(op, x) if op == "!" && matches!(**x, Expr::BoolLit(false)))
}

fn at(token: &Token, message: impl std::fmt::Display) -> CompileError {
    CompileError(format!(
        "parse error at {}:{}: {message}",
        token.line, token.col
    ))
}

// Evaluating these twice has the same result and cannot run user code.
fn repeatable(expr: &Expr) -> bool {
    match expr {
        Expr::Var(_) | Expr::IntLit(_) | Expr::I64Lit(_) | Expr::BoolLit(_) => true,
        Expr::Unary(_, x) | Expr::Field(x, _) | Expr::TupleIndex(x, _) => repeatable(x),
        Expr::Binary(_, a, b) | Expr::Index(a, b) => repeatable(a) && repeatable(b),
        _ => false,
    }
}

// Save every subscript in evaluation order. A later subscript may contain a
// block that changes a local used by an earlier one.
fn save_subscripts(place: &mut Expr, saved: &mut Vec<Stmt>) -> bool {
    match place {
        Expr::Var(_) => true,
        Expr::Field(base, _) | Expr::TupleIndex(base, _) => save_subscripts(base, saved),
        Expr::Index(base, index) => {
            if !save_subscripts(base, saved) {
                return false;
            }
            let name = format!("{SUBSCRIPT}{}", saved.len());
            let expr = std::mem::replace(index.as_mut(), Expr::Var(name.clone()));
            saved.push(Stmt::Let { name, typ: None, expr, mutable: false });
            true
        }
        _ => false,
    }
}

fn scalar_type(value: &Expr) -> Option<Type> {
    Some(match value {
        Expr::IntLit(_) => Type::I32,
        Expr::I64Lit(_) => Type::I64,
        Expr::F32Lit(_) => Type::F32,
        Expr::F64Lit(_) => Type::F64,
        Expr::BoolLit(_) => Type::Bool,
        Expr::StringLit(_) => Type::Str,
        _ => return None,
    })
}

// Integers and booleans use the evaluator behind compile-time calls. IEEE
// arithmetic on finite results is identical on every supported host.
fn const_value(expr: &Expr) -> Option<Expr> {
    match expr {
        Expr::F32Lit(_) | Expr::F64Lit(_) | Expr::StringLit(_) => return Some(expr.clone()),
        Expr::Unary(op, x) if op == "-" => match const_value(x)? {
            Expr::F32Lit(x) => return Some(Expr::F32Lit((-f32::from_bits(x)).to_bits())),
            Expr::F64Lit(x) => return Some(Expr::F64Lit((-f64::from_bits(x)).to_bits())),
            _ => {}
        },
        Expr::Binary(op, a, b) => match (const_value(a)?, const_value(b)?) {
            (Expr::F32Lit(a), Expr::F32Lit(b)) => {
                let (a, b) = (f32::from_bits(a), f32::from_bits(b));
                let x = match op.as_str() {
                    "+" => a + b,
                    "-" => a - b,
                    "*" => a * b,
                    "/" => a / b,
                    _ => return None,
                };
                return x.is_finite().then(|| Expr::F32Lit(x.to_bits()));
            }
            (Expr::F64Lit(a), Expr::F64Lit(b)) => {
                let (a, b) = (f64::from_bits(a), f64::from_bits(b));
                let x = match op.as_str() {
                    "+" => a + b,
                    "-" => a - b,
                    "*" => a * b,
                    "/" => a / b,
                    _ => return None,
                };
                return x.is_finite().then(|| Expr::F64Lit(x.to_bits()));
            }
            _ => {}
        },
        _ => {}
    }
    let value = ConstEvaluator::with(HashMap::new()).eval_expr(expr, &mut HashMap::new()).ok()?;
    const_to_expr(&value)
}

impl Parser<'_> {
    pub(super) fn at_word(&self, word: &str) -> bool {
        self.at("ident") && self.peek(0).value == word
    }

    /// Token positions of top-level `type` and `const` items. They are
    /// parsed first, so functions and enums may precede them.
    pub(super) fn header_items(&self) -> Vec<usize> {
        let mut out = Vec::new();
        let (mut depth, mut start) = (0usize, true);
        for (i, token) in self.tokens.iter().enumerate().skip(self.index) {
            if start && depth == 0 && token.kind == "ident"
                && matches!(token.value.as_str(), "type" | "pub" | "const")
            {
                out.push(i);
            }
            match token.kind {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth = depth.saturating_sub(1),
                _ => {}
            }
            start = matches!(token.kind, ";" | "}");
        }
        out
    }

    /// An identifier that introduces a local. Constants are substituted by
    /// name, so a local with the same name would silently change meaning.
    pub(super) fn binder(&mut self) -> Result<String> {
        let token = self.take(Some("ident"))?;
        if self.constants.contains_key(&token.value) {
            return Err(at(&token, format!("{} is a constant and cannot be shadowed", token.value)));
        }
        Ok(token.value)
    }

    /// Parse a constant after the caller consumed an optional `pub`.
    pub(super) fn constant(&mut self, public: bool, start: usize) -> Result<ConstDecl> {
        self.take(Some("ident"))?;
        let name = self.take(Some("ident"))?;
        if self.constants.contains_key(&name.value) {
            return Err(at(&name, format!("duplicate constant {}", name.value)));
        }
        let declared = if self.accept(":") { Some(self.parse_type()?) } else { None };
        self.take(Some("="))?;
        let token = self.peek(0).clone();
        let expr = self.parse_expr()?;
        let end = self.take(Some(";"))?.end;
        let value = const_value(&expr).ok_or_else(|| at(&token, format!(
            "constant {} must combine literals and earlier constants with operators, without overflowing a float or dividing by zero",
            name.value
        )))?;
        let actual = scalar_type(&value).expect("scalar constant");
        if let Some(typ) = declared.filter(|typ| *typ != actual) {
            return Err(at(&token, format!(
                "constant {} is {}, value is {}",
                name.value, typ.canonical_name(), actual.canonical_name()
            )));
        }
        let decl = ConstDecl { name: name.value, typ: actual, value, public, start, end };
        self.constants.insert(decl.name.clone(), decl.clone());
        Ok(decl)
    }

    /// Parse `<T, U>` after a function name.
    pub(super) fn type_params(&mut self, aliases: &AliasMap) -> Result<Vec<String>> {
        let mut out: Vec<String> = Vec::new();
        if !self.accept("<") {
            return Ok(out);
        }
        loop {
            let token = self.take(Some("ident"))?;
            if out.contains(&token.value)
                || aliases.contains_key(&token.value)
                || !matches!(Type::parse(&token.value, 0, 0)?, Type::Enum(_))
            {
                return Err(at(&token, format!("duplicate or reserved type parameter {}", token.value)));
            }
            out.push(token.value);
            if !self.accept(",") || self.at(">") {
                break;
            }
        }
        self.take(Some(">"))?;
        Ok(out)
    }

    /// `place[index] op= value`. Each subscript is evaluated exactly once.
    pub(super) fn compound_index(
        &mut self,
        token: &Token,
        target: Expr,
        op: &str,
        value: Expr,
    ) -> Result<Stmt> {
        // The place appears twice in the result.
        self.height += 3;
        self.check_height()?;
        let assign = |place: Expr| {
            let read = place.clone();
            let Expr::Index(array, index) = place else { unreachable!("indexed place") };
            Stmt::IndexAssign {
                array: *array,
                index: *index,
                expr: Expr::Binary(op.into(), Box::new(read), Box::new(value)),
            }
        };
        if repeatable(&target) {
            return Ok(assign(target));
        }
        let (mut place, mut body) = (target, Vec::new());
        if !save_subscripts(&mut place, &mut body) {
            return Err(at(token, "compound assignment needs a named array. Bind the array to a local first"));
        }
        body.push(assign(place));
        Ok(Stmt::ExprStmt(block_expr(body)))
    }

    /// `let (a, mut b) = value;` and `let { x, y: z } = value;`
    pub(super) fn destructure(&mut self, position: usize) -> Result<Vec<Stmt>> {
        self.take(Some("let"))?;
        let record = self.at("{");
        let opening = self.take(None)?;
        let source = format!("{PARTS}{position}");
        let whole = || Box::new(Expr::Var(source.clone()));
        let close = if record { "}" } else { ")" };
        let mut parts = Vec::new();
        let mut fields = 0usize;
        while !self.at(close) {
            let (mutable, name, expr) = if record && self.peek(1).kind == ":" {
                let field = self.take(Some("ident"))?.value;
                self.take(Some(":"))?;
                let mutable = self.accept("mut");
                (mutable, self.binder()?, Expr::Field(whole(), field))
            } else {
                let mutable = self.accept("mut");
                let name = self.binder()?;
                let expr = if record {
                    Expr::Field(whole(), name.clone())
                } else {
                    Expr::TupleIndex(whole(), fields)
                };
                (mutable, name, expr)
            };
            fields += 1;
            if name != "_" {
                parts.push(Stmt::Let { name, typ: None, expr, mutable });
            }
            if !self.accept(",") {
                break;
            }
        }
        self.take(Some(close))?;
        if fields < if record { 1 } else { 2 } {
            return Err(at(&opening, "a destructuring pattern needs a field name or at least two tuple elements"));
        }
        self.take(Some("="))?;
        let expr = if self.starts_await() { self.await_value()? } else { self.parse_expr()? };
        self.take(Some(";"))?;
        let mut out = vec![Stmt::Let { name: source, typ: None, expr, mutable: false }];
        out.append(&mut parts);
        Ok(out)
    }

    fn arm_body(&mut self) -> Result<Vec<Stmt>> {
        self.take(Some("=>"))?;
        if self.at("{") {
            let body = self.parse_block()?;
            self.accept(",");
            return Ok(body);
        }
        let expr = self.parse_expr()?;
        if !self.at("}") {
            self.take(Some(","))?;
        }
        Ok(vec![Stmt::FinalExpr(expr)])
    }

    pub(super) fn match_expr(&mut self) -> Result<Expr> {
        let token = self.take(Some("match"))?;
        let scrutinee = self.parse_expr()?;
        self.take(Some("{"))?;
        let names_variant = self.peek(1).kind == "::"
            || self.at("ident") && !self.at_word(WILDCARD) && !self.constants.contains_key(&self.peek(0).value);
        if !names_variant && !self.at("}") {
            return self.literal_match(&token, scrutinee);
        }
        let mut arms: Vec<Alternative> = Vec::new();
        let mut fallback = None;
        while !self.at("}") {
            if !arms.is_empty() && self.at_word(WILDCARD) {
                self.take(None)?;
                fallback = Some(self.arm_body()?);
                break;
            }
            let first = arms.len();
            loop {
                let token = self.peek(0).clone();
                let mut enum_name = String::new();
                if self.peek(1).kind == "::" {
                    enum_name = self.take(Some("ident"))?.value;
                    self.take(Some("::"))?;
                }
                let variant = self.take(Some("ident"))?.value;
                let binding = if self.accept("(") {
                    let name = self.binder()?;
                    self.take(Some(")"))?;
                    Some(name)
                } else {
                    None
                };
                arms.push(Alternative { enum_name, variant, binding, guard: None, body: Vec::new(), token });
                if !self.accept("|") {
                    break;
                }
            }
            let guard = if self.accept("if") { Some(self.parse_expr()?) } else { None };
            let mut body = self.arm_body()?;
            for i in first + 1..arms.len() {
                arms[i].body = self.copy_block(&mut body, &token)?;
                arms[i].guard = guard.clone();
            }
            (arms[first].body, arms[first].guard) = (body, guard);
        }
        if !self.at("}") {
            return Err(at(self.peek(0), "a _ arm must be the last arm of a match"));
        }
        self.take(Some("}"))?;
        let arms = self.lower_guards(arms, fallback)?;
        Ok(Expr::Match(Box::new(scrutinee), arms))
    }

    /// Copy statements together with their source positions.
    fn copy_block(&mut self, body: &mut Block, token: &Token) -> Result<Block> {
        let mut copy = body.clone();
        let originals = generics::statement_ids(body);
        self.copies += originals.len() + 1;
        if self.copies > MAX_COPIES {
            return Err(at(token, "this match repeats too much code. Move large arms into functions"));
        }
        if let Some(map) = &mut self.locations {
            map.copy(&generics::statement_ids(&mut copy), &originals);
        }
        Ok(copy)
    }

    // A core match has one arm for each variant. A guarded arm tests its
    // guard inside that arm, and continues with the next arm for the same
    // variant or with a copy of the _ arm.
    fn lower_guards(&mut self, arms: Vec<Alternative>, mut fallback: Option<Block>) -> Result<Vec<MatchArm>> {
        let guarded = arms.iter().any(|arm| arm.guard.is_some());
        if !guarded {
            let rest = fallback.map(|body| MatchArm { enum_name: arms[0].enum_name.clone(), variant: WILDCARD.into(), binding: None, body });
            return Ok(arms.into_iter()
                .map(|Alternative { enum_name, variant, binding, body, .. }| MatchArm { enum_name, variant, binding, body })
                .chain(rest).collect());
        }
        let mut out: Vec<MatchArm> = Vec::new();
        let mut groups: Vec<Vec<Alternative>> = Vec::new();
        for arm in arms {
            match groups.iter_mut().find(|g| g[0].variant == arm.variant && g.last().is_some_and(|a| a.guard.is_some())) {
                Some(group) => group.push(arm),
                None => groups.push(vec![arm]),
            }
        }
        for mut group in groups {
            let variant = group[0].variant.clone();
            if let Some(other) = group.iter().find(|arm| arm.binding.is_some() != group[0].binding.is_some()) {
                return Err(at(&other.token, format!("every arm for {variant} must bind its payload, or none of them")));
            }
            // A later arm may need a payload that this arm ignores.
            for i in (1..group.len()).rev() {
                if group[i - 1].binding.as_deref() == Some(WILDCARD) {
                    group[i - 1].binding = group[i].binding.clone();
                }
            }
            let names = group.iter().filter_map(|arm| arm.binding.clone()).collect::<Vec<_>>();
            for arm in &group {
                self.check_hidden(arm.guard.as_ref(), &arm.body, &names, arm.binding.as_deref(), &arm.token)?;
            }
            let (enum_name, binding) = (group[0].enum_name.clone(), group[0].binding.clone());
            let last = group.pop().expect("nonempty group");
            let mut next = last.binding.clone();
            let mut rest = match (last.guard, &mut fallback) {
                (None, _) => last.body,
                (Some(_), None) => {
                    return Err(at(&last.token, format!("every arm for {variant} has a guard. Add an arm without one or a final _ arm")));
                }
                (Some(guard), Some(fallback)) => {
                    let rest = self.copy_block(fallback, &last.token)?;
                    self.check_hidden(None, &rest, &names, None, &last.token)?;
                    self.choice(guard, last.body, rest, &last.token)?
                }
            };
            for arm in group.into_iter().rev() {
                // The payload moves to the name that the next arm uses.
                if let (Some(from), Some(to)) = (&arm.binding, &next)
                    && from != to
                    && to != WILDCARD
                {
                    let rename = Stmt::Let { name: to.clone(), typ: None, expr: Expr::Var(from.clone()), mutable: false };
                    let mut body = self.located(vec![rename], &arm.token);
                    body.push(Stmt::FinalExpr(block_expr(rest)));
                    rest = self.located(body, &arm.token);
                }
                next = arm.binding.clone();
                rest = self.choice(arm.guard.expect("guarded arm"), arm.body, rest, &arm.token)?;
            }
            out.push(MatchArm { enum_name, variant, binding, body: rest });
        }
        if let Some(body) = fallback {
            let enum_name = out[0].enum_name.clone();
            // With guards, every variant may already have an arm. The binding
            // tells the checker that this arm may then be dropped.
            let binding = guarded.then(|| WILDCARD.to_string());
            out.push(MatchArm { enum_name, variant: WILDCARD.into(), binding, body });
        }
        Ok(out)
    }

    /// Bindings of other arms for the same variant are in scope in the
    /// lowered code. Reject source that would read one of them by accident.
    fn check_hidden(&self, guard: Option<&Expr>, body: &Block, names: &[String], own: Option<&str>, token: &Token) -> Result<()> {
        let mut all = body.clone();
        all.extend(guard.map(|guard| Stmt::ExprStmt(guard.clone())));
        match names.iter().find(|name| *name != WILDCARD && own != Some(name.as_str()) && uses(&all, name)) {
            Some(name) => Err(at(token, format!("this match also binds {name} in a guarded arm for the same variant. Rename that binding"))),
            None => Ok(()),
        }
    }

    fn choice(&mut self, guard: Expr, body: Block, rest: Block, token: &Token) -> Result<Block> {
        self.height += 1;
        self.check_height()?;
        Ok(self.located(vec![Stmt::FinalExpr(Expr::If(Box::new(guard), body, rest))], token))
    }

    /// Give generated statements the position of the source they come from.
    pub(super) fn located(&mut self, body: Block, token: &Token) -> Block {
        if let Some(map) = &mut self.locations {
            map.record(&body, vec![(token.line, token.col); body.len()]);
        }
        body
    }

    /// `value?` takes the payload of Ok or Some, or returns the failure from
    /// the enclosing function.
    pub(super) fn propagate(&mut self, value: Expr) -> Result<Expr> {
        let token = self.take(Some("?"))?;
        let payload = || Expr::Var(PROPAGATED.into());
        let failure = Expr::EnumConstruct {
            enum_name: TRY.into(),
            variant: TRY.into(),
            payload: Some(Box::new(payload())),
        };
        let bodies = [vec![Stmt::FinalExpr(payload())], vec![Stmt::Return(failure)]];
        let arms = bodies.into_iter().zip([".ok", TRY]).map(|(body, variant)| MatchArm {
            enum_name: TRY.into(),
            variant: variant.into(),
            binding: Some(PROPAGATED.into()),
            body: self.located(body, &token),
        });
        let arms = arms.collect();
        self.height += 2;
        self.check_height()?;
        Ok(Expr::Match(Box::new(value), arms))
    }

    pub(super) fn call_args(&mut self, args: &mut Vec<Expr>) -> Result<()> {
        self.take(Some("("))?;
        while !self.at(")") {
            args.push(self.parse_expr()?);
            if !self.accept(",") {
                break;
            }
        }
        self.take(Some(")"))?;
        Ok(())
    }

    /// `Some(x)`, `Ok(x)` and `Err(x)` build the prelude enums. A program
    /// that declares a function with one of these names keeps its calls.
    pub(super) fn short_call(&self, name: String, mut args: Vec<Expr>) -> Expr {
        let enum_name = match name.as_str() {
            "Some" => "Option",
            "Ok" | "Err" => "Result",
            _ => return Expr::Call(name, args),
        };
        let declared = self.tokens.windows(2).any(|t| t[0].kind == "fn" && t[1].value == name);
        if declared || args.len() != 1 {
            return Expr::Call(name, args);
        }
        let payload = args.pop().map(Box::new);
        Expr::EnumConstruct { enum_name: enum_name.into(), variant: name, payload }
    }

    /// Take the `>` after type arguments. In `A<B<T>>` and `let x: A<T>= y`
    /// it is the first character of a longer operator.
    pub(super) fn close_angle(&mut self) -> Result<()> {
        let index = self.index;
        let token = &mut self.tokens[index];
        if token.kind.len() > 1 && token.kind.starts_with('>') {
            token.kind = &token.kind[1..];
            token.value.remove(0);
            token.pos += 1;
            token.col += 1;
            return Ok(());
        }
        self.take(Some(">")).map(|_| ())
    }

    fn pattern_literal(&mut self) -> Result<Expr> {
        let token = self.peek(0).clone();
        let expr = self.parse_unary()?;
        match const_value(&expr) {
            Some(value) if !matches!(value, Expr::F32Lit(_) | Expr::F64Lit(_)) => Ok(value),
            Some(_) => Err(at(&token, "floating-point patterns are not supported. Compare with if")),
            None => Err(at(&token, "expected a literal, a constant, a range or _ pattern")),
        }
    }

    // A chain of comparisons ending in an unconditional arm. The backends
    // need no new control flow, and LLVM can form a switch.
    fn literal_match(&mut self, token: &Token, scrutinee: Expr) -> Result<Expr> {
        let named = matches!(scrutinee, Expr::Var(_));
        let value = if named { scrutinee.clone() } else { Expr::Var(SCRUTINEE.into()) };
        let compare = |op: &str, a: Expr, b: Expr| Expr::Binary(op.into(), Box::new(a), Box::new(b));
        let mut seen = HashSet::new();
        let mut arms = Vec::new();
        let mut fallback = None;
        let mut guarded = false;
        while !self.at("}") {
            if self.at_word(WILDCARD) {
                self.take(None)?;
                fallback = Some(self.arm_body()?);
                break;
            }
            let mut condition: Option<Expr> = None;
            loop {
                let start = self.peek(0).clone();
                let low = self.pattern_literal()?;
                let inclusive = self.at("..=");
                let test = if self.accept("..") || self.accept("..=") {
                    let high = self.pattern_literal()?;
                    let empty = match (&low, &high) {
                        (Expr::IntLit(a), Expr::IntLit(b)) => a > b || a == b && !inclusive,
                        (Expr::I64Lit(a), Expr::I64Lit(b)) => a > b || a == b && !inclusive,
                        _ => return Err(at(&start, "range patterns need two integer bounds of the same type")),
                    };
                    if empty {
                        return Err(at(&start, "this range pattern matches nothing"));
                    }
                    compare("&&",
                        compare(">=", value.clone(), low),
                        compare(if inclusive { "<=" } else { "<" }, value.clone(), high))
                } else {
                    if !seen.insert(canonical_expr(&low)) && !guarded {
                        return Err(at(&start, "this pattern already appeared in the match"));
                    }
                    compare("==", value.clone(), low)
                };
                condition = Some(match condition {
                    Some(before) => compare("||", before, test),
                    None => test,
                });
                self.height += 1;
                self.check_height()?;
                if !self.accept("|") {
                    break;
                }
            }
            let mut condition = condition.expect("pattern");
            if self.accept("if") {
                condition = compare("&&", condition, self.parse_expr()?);
                guarded = true;
                self.height += 1;
            }
            let body = self.arm_body()?;
            arms.push((condition, body));
            self.height += 1;
            self.check_height()?;
        }
        if !self.at("}") {
            return Err(at(self.peek(0), "a _ arm must be the last arm of a match"));
        }
        self.take(Some("}"))?;
        // Both booleans cover the type, so the later arm needs no test.
        let booleans = [true, false].iter().all(|b| seen.contains(&canonical_expr(&Expr::BoolLit(*b))));
        let mut rest = match fallback {
            Some(body) => body,
            None if booleans && !guarded => arms.pop().expect("boolean arm").1,
            None => return Err(at(token, "a match on values needs a final _ arm")),
        };
        for (condition, body) in arms.into_iter().rev() {
            rest = vec![Stmt::FinalExpr(Expr::If(Box::new(condition), body, rest))];
        }
        if !named {
            rest.insert(0, Stmt::Let {
                name: SCRUTINEE.into(),
                typ: None,
                expr: scrutinee,
                mutable: false,
            });
            return Ok(block_expr(rest));
        }
        if let [Stmt::FinalExpr(Expr::If(..))] = rest.as_slice()
            && let Some(Stmt::FinalExpr(chain)) = rest.pop()
        {
            return Ok(chain);
        }
        Ok(block_expr(rest))
    }
}

fn uses(body: &Block, name: &str) -> bool {
    let mut found = false;
    let mut body = body.clone();
    let mut assigned = false;
    generics::each_statement(
        &mut body,
        &mut |stmt| assigned |= matches!(stmt, Stmt::Assign { name: n, .. } if n == name),
        &mut |expr| found |= matches!(expr, Expr::Var(n) if n == name),
    );
    found || assigned
}

/// The closest known name within a third of its length.
pub(super) fn suggest<'a>(name: &str, known: impl Iterator<Item = &'a str>) -> String {
    let distance = |other: &str| {
        let (a, b) = (name.as_bytes(), other.as_bytes());
        let mut row = (0..=b.len()).collect::<Vec<_>>();
        let mut before: Vec<usize> = Vec::new();
        for i in 0..a.len() {
            let mut next = vec![i + 1];
            for j in 0..b.len() {
                let mut cost = (row[j] + usize::from(a[i] != b[j])).min(row[j + 1] + 1).min(next[j] + 1);
                // Count swapped neighbors as one edit.
                if i > 0 && j > 0 && a[i] == b[j - 1] && a[i - 1] == b[j] {
                    cost = cost.min(before[j - 1] + 1);
                }
                next.push(cost);
            }
            before = std::mem::replace(&mut row, next);
        }
        row[b.len()]
    };
    let limit = name.len().div_ceil(3).min(3);
    known
        .filter(|other| !other.starts_with('.') && other.len().abs_diff(name.len()) <= limit)
        .map(|other| (distance(other), other))
        .filter(|(edits, other)| *edits <= limit && *edits < other.len())
        .min()
        .map_or_else(String::new, |(_, other)| format!(". Did you mean {other}?"))
}
