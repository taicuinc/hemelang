//! Claims inside a function: `requires`, `invariant` and `decreases`. They are
//! checked like code, read by `heme prove`, and removed before code generation.
//! `all` and `any` are ordinary expressions that a proof reads as quantifiers.
use super::{
    Block, Expr, Function, ModuleAst, Parser, Result, Stmt, diagnostics::stmt_id,
    generics::{each_statement, statement_ids},
    lower_for, surface::block_expr,
};

/// A claim is a call to one of these at the start of a function or loop body.
/// The dot keeps them apart from functions that source can name.
pub const REQUIRES: &str = ".requires";
pub const INVARIANT: &str = ".invariant";
pub const DECREASES: &str = ".decreases";
/// The result of `all` or `any`.
pub const ALL: &str = ".all";
pub const ANY: &str = ".any";

/// The kind and the expression of a claim.
pub fn claim(stmt: &Stmt) -> Option<(&str, &Expr)> {
    match stmt {
        Stmt::ExprStmt(Expr::Call(name, args)) if matches!(name.as_str(), REQUIRES | INVARIANT | DECREASES) => Some((name, &args[0])),
        _ => None,
    }
}

impl Parser<'_> {
    /// Claims between the head of a function or loop and its body.
    pub(super) fn claims(&mut self, words: &[(&str, &str)]) -> Result<Block> {
        let mut out = Vec::new();
        while let Some((_, name)) = words.iter().find(|(word, _)| self.at_word(word)) {
            let start = self.take(None)?;
            loop {
                let claim = Stmt::ExprStmt(Expr::Call(name.to_string(), vec![self.parse_expr()?]));
                out.push((claim, start.clone()));
                if *name == DECREASES || !self.accept(",") {
                    break;
                }
            }
        }
        self.contracts |= !out.is_empty();
        let (claims, starts): (Vec<_>, Vec<_>) = out.into_iter().unzip();
        if let Some(map) = &mut self.locations {
            map.record(&claims, starts.iter().map(|t| (t.line, t.col)).collect());
        }
        Ok(claims)
    }

    pub(super) fn loop_claims(&mut self) -> Result<Block> {
        self.claims(&[("invariant", INVARIANT), ("decreases", DECREASES)])
    }

    /// A body with its claims in front.
    pub(super) fn claimed(&mut self, claims: Block) -> Result<Block> {
        let body = self.parse_block()?;
        if claims.is_empty() {
            return Ok(body);
        }
        let mut starts = Vec::new();
        if let Some(map) = &mut self.locations {
            starts = map.take_starts(&claims);
            starts.extend(map.take_starts(&body));
        }
        let body = claims.into_iter().chain(body).collect::<Vec<_>>();
        if let Some(map) = &mut self.locations {
            map.record(&body, starts);
        }
        Ok(body)
    }

    pub(super) fn at_quantifier(&self) -> bool {
        (self.at_word("all") || self.at_word("any"))
            && self.peek(1).kind == "ident"
            && self.peek(2).kind == "ident"
            && self.peek(2).value == "in"
    }

    /// `all x in range { p }` holds if p holds for every x. `any` needs one.
    pub(super) fn quantifier(&mut self) -> Result<Expr> {
        let start = self.take(None)?;
        let all = start.value == "all";
        let name = self.binder()?;
        self.take(None)?;
        let first = self.parse_expr()?;
        let inclusive = self.at("..=");
        let end = if self.accept("..") || self.accept("..=") { Some(self.parse_expr()?) } else { None };
        let mut body = self.parse_block()?;
        let test = match body.as_mut_slice() {
            [Stmt::FinalExpr(e)] => std::mem::replace(e, Expr::BoolLit(true)),
            _ => block_expr(body),
        };
        let result = if all { ALL } else { ANY };
        let test = if all { Expr::Unary("!".into(), Box::new(test)) } else { test };
        let found = vec![Stmt::Assign { name: result.into(), expr: Expr::BoolLit(!all) }, Stmt::Break];
        let found = self.located(found, &start);
        let step = self.located(vec![Stmt::ExprStmt(Expr::If(Box::new(test), found, vec![]))], &start);
        let positions = self.locations.as_mut().map(|map| map.take_starts(&step));
        let search = lower_for(name, first, end, inclusive, step);
        if let (Some(map), Some(positions)) = (&mut self.locations, positions) {
            map.record_for_body(&search, positions);
        }
        let body = vec![
            Stmt::Let { name: result.into(), typ: None, expr: Expr::BoolLit(all), mutable: true },
            search,
            Stmt::FinalExpr(Expr::Var(result.into())),
        ];
        Ok(block_expr(self.located(body, &start)))
    }
}

/// The parts of a lowered `all` or `any`.
pub struct Quantifier<'a> {
    pub all: bool,
    pub name: &'a str,
    /// The array of `all x in items`, or the first number of a range.
    pub items: Option<&'a Expr>,
    pub first: &'a Expr,
    pub end: &'a Expr,
    pub inclusive: bool,
    pub test: &'a Expr,
}

pub fn quantifier(body: &[Stmt]) -> Option<Quantifier<'_>> {
    let [Stmt::Let { name: result, .. }, Stmt::ExprStmt(Expr::If(_, scope, _)), Stmt::FinalExpr(_)] = body else { return None };
    if result != ALL && result != ANY {
        return None;
    }
    let all = result == ALL;
    let (items, scope) = match scope.as_slice() {
        [Stmt::Let { name, expr, .. }, rest @ ..] if name == super::FOR_ITEMS => (Some(expr), rest),
        scope => (None, scope),
    };
    let [Stmt::Let { expr: first, .. }, Stmt::Let { expr: end, .. }, Stmt::While { cond: Expr::Binary(op, ..), body }] = scope else { return None };
    let [Stmt::Let { name, .. }, _, Stmt::ExprStmt(Expr::If(test, ..))] = body.as_slice() else { return None };
    let test = match &**test {
        Expr::Unary(_, test) if all => test,
        test => test,
    };
    Some(Quantifier { all, name, items, first, end, inclusive: op == "<=", test })
}

/// Remove every claim. Statements move, so `moved` learns their new places.
pub fn strip(functions: &mut [Function], moved: &mut dyn FnMut(&[usize], &[usize])) {
    const GONE: &str = ".gone";
    let gone = |stmt: &Stmt| matches!(stmt, Stmt::ExprStmt(Expr::Var(name)) if name == GONE);
    for f in functions {
        let mut found = Vec::new();
        each_statement(&mut f.body, &mut |stmt| {
            if claim(stmt).is_some() {
                *stmt = Stmt::ExprStmt(Expr::Var(GONE.into()));
                found.push(stmt_id(stmt));
            }
        }, &mut |_| {});
        if found.is_empty() {
            continue;
        }
        let mut before = statement_ids(&mut f.body);
        before.retain(|id| !found.contains(id));
        f.body.retain(|s| !gone(s));
        each_statement(&mut f.body, &mut |stmt| {
            if let Stmt::While { body, .. } = stmt {
                body.retain(|s| !gone(s));
            }
        }, &mut |_| {});
        moved(&before, &statement_ids(&mut f.body));
    }
}

/// A module without claims, for code that runs.
pub fn stripped(module: &ModuleAst) -> ModuleAst {
    let mut module = module.clone();
    if module.contracts {
        strip(&mut module.functions, &mut |_, _| {});
        module.contracts = false;
    }
    module
}

/// Replace each array length by one that never returns when it is huge, so
/// that a sandbox reports running too long and not a failure of the program.
pub fn bound_arrays(functions: &mut [Function], most: i32) {
    const SIZE: &str = ".size";
    for f in functions {
        each_statement(&mut f.body, &mut |_| {}, &mut |e| {
            if let Expr::Call(name, args) = e && name == "array" && !matches!(args[0], Expr::IntLit(_)) {
                let size = || Expr::Var(SIZE.into());
                let n = std::mem::replace(&mut args[0], Expr::IntLit(0));
                args[0] = block_expr(vec![
                    Stmt::Let { name: SIZE.into(), typ: None, expr: n, mutable: false },
                    Stmt::While { cond: Expr::Binary(">".into(), Box::new(size()), Box::new(Expr::IntLit(most))), body: vec![] },
                    Stmt::FinalExpr(size()),
                ]);
            }
        });
    }
}
