//! `law name(x: T) requires p using other { claim }`. A law is checked as a
//! pure function that returns bool, then kept out of the generated code.
use super::{Expr, Function, ModuleAst, Param, Parser, Result, Stmt, Type, reachable_from};
use std::collections::HashSet;

/// The dot keeps laws apart from functions that source can name.
pub const PREFIX: &str = "law.";

#[derive(Clone, Debug)]
pub struct Law {
    pub name: String,
    /// The body is `if condition { claim } else { true }`.
    pub requires: bool,
    /// Earlier laws that the proof may rely on.
    pub using: Vec<String>,
}

impl Law {
    pub fn function_name(&self) -> String {
        format!("{PREFIX}{}", self.name)
    }
}

impl Parser<'_> {
    pub(super) fn at_law(&self) -> bool {
        self.at_word("law") && self.peek(1).kind == "ident"
    }

    pub(super) fn law(&mut self) -> Result<(Law, Function)> {
        let start = self.take(None)?;
        let name = self.take(Some("ident"))?.value;
        let function = format!("{PREFIX}{name}");
        if let Some(map) = &mut self.locations {
            map.functions.insert(function.clone(), (start.line, start.col));
        }
        self.take(Some("("))?;
        let mut params = Vec::new();
        while !self.at(")") {
            let name = self.binder()?;
            self.take(Some(":"))?;
            params.push(Param { name, typ: self.parse_type()? });
            if !self.accept(",") {
                break;
            }
        }
        self.take(Some(")"))?;
        let mut condition = None;
        if self.at_word("requires") {
            self.take(None)?;
            condition = Some(self.parse_expr()?);
        }
        let mut using = Vec::new();
        if self.at_word("using") {
            self.take(None)?;
            loop {
                using.push(self.take(Some("ident"))?.value);
                if !self.accept(",") {
                    break;
                }
            }
        }
        let mut body = self.parse_block()?;
        let requires = condition.is_some();
        if let Some(condition) = condition {
            let otherwise = self.located(vec![Stmt::FinalExpr(Expr::BoolLit(true))], &start);
            body = self.located(vec![Stmt::FinalExpr(Expr::If(Box::new(condition), body, otherwise))], &start);
        }
        let end = self.tokens[self.index - 1].end;
        let function = Function { name: function, params, return_type: Type::Bool, effects: vec![], body, start: start.pos, end };
        Ok((Law { name, requires, using }, function))
    }
}

pub(super) fn check(module: &ModuleAst) -> Result<()> {
    let mut earlier = HashSet::new();
    for law in &module.laws {
        if let Some(name) = law.using.iter().find(|name| !earlier.contains(*name)) {
            return super::err(format!("type error in law {}: using {name} needs a law with that name earlier in the program", law.name));
        }
        earlier.insert(&law.name);
    }
    Ok(())
}

/// Which functions the generated program keeps: everything except laws and
/// generic instances that only laws use.
pub(super) fn kept(module: &ModuleAst) -> Vec<bool> {
    let roots = module.functions.iter().filter(|f| !super::generics::is_instance(&f.name)).map(|f| f.name.clone()).collect::<Vec<_>>();
    let live = reachable_from(module, &roots).functions.into_iter().map(|f| f.name).collect::<HashSet<_>>();
    module.functions.iter().map(|f| live.contains(&f.name)).collect()
}
