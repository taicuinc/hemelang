//! Structured tasks share the checked par_map capture rules. A named
//! single-result task has a hidden binding. The only syntactic consumer is
//! a matching, unconditional await in the same block. Hosted LLVM overlaps
//! the two, and sequential targets are allowed to complete the task eagerly.
use super::{
    Block, Expr, Function, Parser, Result, Signature, Stmt, Type, collect_block_calls, err,
    validate_loop_control_block, validate_no_return_in_par_block,
};
use std::collections::{BTreeSet, HashMap};

pub(crate) const TASK: &str = ".task.";
pub(crate) const GROUP: &str = ".await.index";

impl Parser<'_> {
    pub(super) fn starts_await(&self) -> bool {
        self.at("ident") && self.peek(0).value == "await" && self.peek(1).kind == "ident"
    }

    pub(super) fn await_value(&mut self) -> Result<Expr> {
        self.take(Some("ident"))?;
        let name = self.take(Some("ident"))?.value;
        Ok(Expr::Index(
            Box::new(Expr::Var(format!("{TASK}{name}"))),
            Box::new(Expr::IntLit(0)),
        ))
    }

    pub(super) fn task_binding(
        &mut self,
        name: String,
        mutable: bool,
        typ: Option<Type>,
    ) -> Result<Stmt> {
        let tok = self.take(Some("ident"))?;
        if mutable || typ.is_some() {
            return err(format!(
                "parse error at {}:{}: bind an async task without mut or a type annotation",
                tok.line, tok.col
            ));
        }
        let name = format!("{TASK}{name}");
        let body = self.parse_block()?;
        self.take(Some(";"))?;
        Ok(Stmt::Let {
            name: name.clone(),
            mutable: false,
            typ: None,
            expr: Expr::ParMap {
                var: name,
                start: Box::new(Expr::IntLit(0)),
                end: Box::new(Expr::IntLit(1)),
                body,
            },
        })
    }

    pub(super) fn group(&mut self) -> Result<Expr> {
        let tok = self.take(Some("ident"))?;
        self.take(Some("["))?;
        let mut tasks = Vec::new();
        while !self.at("]") {
            let keyword = self.take(Some("ident"))?;
            if keyword.value != "async" {
                return err(format!(
                    "parse error at {}:{}: expected async task in await group",
                    keyword.line, keyword.col
                ));
            }
            tasks.push(self.parse_block()?);
            if !self.accept(",") {
                break;
            }
        }
        self.take(Some("]"))?;
        if tasks.is_empty() {
            return err(format!(
                "parse error at {}:{}: an await group needs at least one task",
                tok.line, tok.col
            ));
        }
        let n = tasks.len() as i32;
        Ok(Expr::ParMap {
            var: GROUP.into(),
            start: Box::new(Expr::IntLit(0)),
            end: Box::new(Expr::IntLit(n)),
            body: dispatch(&mut tasks, 0),
        })
    }
}

// Balanced selection avoids linear tests per worker. Move the original
// blocks into the leaves, preserving diagnostic locations inside each task.
fn dispatch(tasks: &mut [Block], start: i32) -> Block {
    if tasks.len() == 1 {
        return std::mem::take(&mut tasks[0]);
    }
    let mid = tasks.len() / 2;
    let pivot = start + mid as i32;
    let (left, right) = tasks.split_at_mut(mid);
    vec![Stmt::FinalExpr(Expr::If(
        Box::new(Expr::Binary(
            "<".into(),
            Box::new(Expr::Var(GROUP.into())),
            Box::new(Expr::IntLit(pivot)),
        )),
        dispatch(left, start),
        dispatch(right, pivot),
    ))]
}

pub(crate) fn plain(t: &Type) -> bool {
    match t {
        Type::Bool | Type::I32 | Type::I64 | Type::F32 | Type::F64 | Type::Str => true,
        Type::Tuple(ts) => ts.iter().all(plain),
        Type::Record(fields) => fields.iter().all(|(_, t)| plain(t)),
        _ => false,
    }
}

pub(super) fn shared_input(t: &Type) -> bool {
    matches!(t, Type::Slice(elem) | Type::MutSlice(elem) | Type::Array(elem, _) if plain(elem))
}

pub(super) fn owned_output(t: &Type) -> bool {
    matches!(t, Type::MutSlice(elem) | Type::Array(elem, _) if plain(elem))
}

pub(crate) fn joined(e: &Expr) -> Option<&str> {
    if let Expr::Index(base, index) = e
        && matches!(index.as_ref(), Expr::IntLit(0))
        && let Expr::Var(name) = base.as_ref()
    {
        return name.strip_prefix(TASK);
    }
    None
}

pub(super) fn join_statement(stmt: &Stmt) -> Option<&str> {
    match stmt {
        Stmt::Let { expr, .. }
        | Stmt::Assign { expr, .. }
        | Stmt::FinalExpr(expr)
        | Stmt::ExprStmt(expr)
        | Stmt::Return(expr) => joined(expr),
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct Scope<'a> {
    pending: BTreeSet<&'a str>,
}

impl<'a> Scope<'a> {
    pub(super) fn check(
        &mut self,
        stmt: &'a Stmt,
        f: &Function,
        functions: &HashMap<String, Signature>,
    ) -> Result<()> {
        match stmt {
            Stmt::Let { name, expr, .. } if name.starts_with(TASK) => {
                if !matches!(expr,Expr::ParMap{var,..} if var==name) {
                    return err("invalid async binding");
                }
                self.pending.insert(&name[TASK.len()..]);
                return Ok(());
            }
            Stmt::Let { name, .. } if self.pending.contains(name.as_str()) => {
                return err(format!(
                    "type error in {}: cannot shadow pending task {name}",
                    f.name
                ));
            }
            _ => {}
        }
        if let Some(name) = join_statement(stmt)
            && !self.pending.remove(name)
        {
            return err(format!(
                "type error in {}: await {name} requires a pending task in this block",
                f.name
            ));
        }
        if self.pending.is_empty() {
            return Ok(());
        }
        let items = std::slice::from_ref(stmt);
        if validate_no_return_in_par_block(items, &f.name).is_err()
            || validate_loop_control_block(items, 0, &f.name, &mut None).is_err()
        {
            return err(format!(
                "type error in {}: await pending tasks before leaving this block",
                f.name
            ));
        }
        let mut calls = Vec::new();
        collect_block_calls(items, &mut calls);
        if let Some(name) = calls.iter().find(|name| {
            functions
                .get(*name)
                .is_some_and(|sig| !sig.effects.is_empty())
        }) {
            return err(format!(
                "type error in {}: await pending tasks before effectful call to {name}",
                f.name
            ));
        }
        Ok(())
    }

    pub(super) fn finish(self, f: &Function) -> Result<()> {
        if let Some(name) = self.pending.first() {
            return err(format!(
                "type error in {}: async task {name} must be awaited exactly once in its block",
                f.name
            ));
        }
        Ok(())
    }
}
