use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::Command;

use crate::compiler::{Block, CompileError, Expr, Function, ModuleAst, Stmt, Type};

pub type Result<T> = std::result::Result<T, CompileError>;

fn err<T>(message: impl Into<String>) -> Result<T> {
    Err(CompileError(message.into()))
}

fn llvm_type(typ: &Type) -> Result<&'static str> {
    match typ {
        Type::I32 => Ok("i32"),
        Type::I64 => Ok("i64"),
        Type::Bool => Ok("i1"),
        Type::Unit => Ok("void"),
        other => err(format!(
            "llvm backend does not yet support {} values",
            other.as_str()
        )),
    }
}

fn zero_value(typ: &Type) -> Result<&'static str> {
    match typ {
        Type::I32 | Type::I64 => Ok("0"),
        Type::Bool => Ok("false"),
        other => err(format!(
            "llvm backend cannot zero-initialize {}",
            other.as_str()
        )),
    }
}

fn signedness(typ: &Type) -> Result<()> {
    match typ {
        Type::I32 | Type::I64 => Ok(()),
        other => err(format!(
            "llvm arithmetic requires integers, got {}",
            other.as_str()
        )),
    }
}

#[derive(Clone)]
struct Binding {
    ptr: String,
    typ: Type,
}

struct FunctionCompiler<'m> {
    _module: &'m ModuleAst,
    signatures: HashMap<String, (Vec<Type>, Type)>,
    allocas: String,
    body: String,
    scopes: Vec<HashMap<String, Binding>>,
    temp: usize,
    label: usize,
    terminated: bool,
    loops: Vec<(String, String)>,
}

impl<'m> FunctionCompiler<'m> {
    fn new(module: &'m ModuleAst) -> Self {
        let signatures = module
            .functions
            .iter()
            .map(|function| {
                (
                    function.name.clone(),
                    (
                        function
                            .params
                            .iter()
                            .map(|param| param.typ.clone())
                            .collect(),
                        function.return_type.clone(),
                    ),
                )
            })
            .collect();
        Self {
            _module: module,
            signatures,
            allocas: String::new(),
            body: String::new(),
            scopes: vec![HashMap::new()],
            temp: 0,
            label: 0,
            terminated: false,
            loops: Vec::new(),
        }
    }

    fn emit(&mut self, line: impl AsRef<str>) {
        self.body.push_str("  ");
        self.body.push_str(line.as_ref());
        self.body.push('\n');
    }

    fn emit_label(&mut self, label: &str) {
        self.body.push_str(label);
        self.body.push_str(":\n");
        self.terminated = false;
    }

    fn fresh_temp(&mut self) -> String {
        self.temp += 1;
        format!("%t{}", self.temp)
    }

    fn fresh_label(&mut self, name: &str) -> String {
        self.label += 1;
        format!("{}{}", name, self.label)
    }

    fn fresh_alloca(&mut self, typ: &Type) -> Result<String> {
        let llvm = llvm_type(typ)?;
        self.temp += 1;
        let ptr = format!("%s{}", self.temp);
        self.allocas.push_str(&format!("  {ptr} = alloca {llvm}\n"));
        Ok(ptr)
    }

    fn lookup(&self, name: &str) -> Result<Binding> {
        for scope in self.scopes.iter().rev() {
            if let Some(binding) = scope.get(name) {
                return Ok(binding.clone());
            }
        }
        err(format!("llvm backend unknown variable {name}"))
    }

    fn infer_block(&mut self, block: &Block) -> Result<Type> {
        self.scopes.push(HashMap::new());
        let mut result = Type::Unit;
        for stmt in block {
            result = match stmt {
                Stmt::Let {
                    name, typ, expr, ..
                } => {
                    let inferred = self.infer_expr(expr)?;
                    let resolved = typ.clone().unwrap_or(inferred);
                    self.scopes.last_mut().unwrap().insert(
                        name.clone(),
                        Binding {
                            ptr: String::new(),
                            typ: resolved,
                        },
                    );
                    Type::Unit
                }
                Stmt::ExprStmt(expr) => {
                    self.infer_expr(expr)?;
                    Type::Unit
                }
                Stmt::FinalExpr(expr) => self.infer_expr(expr)?,
                Stmt::Assign { expr, .. } => {
                    self.infer_expr(expr)?;
                    Type::Unit
                }
                Stmt::Return(_) => Type::Never,
                Stmt::While { cond, body } => {
                    self.infer_expr(cond)?;
                    self.infer_block(body)?;
                    Type::Unit
                }
                Stmt::IndexAssign { .. } => {
                    return err("llvm backend does not yet support array assignment");
                }
                Stmt::Break | Stmt::Continue => Type::Never,
            };
        }
        self.scopes.pop();
        Ok(result)
    }

    fn infer_expr(&mut self, expr: &Expr) -> Result<Type> {
        match expr {
            Expr::IntLit(_) => Ok(Type::I32),
            Expr::I64Lit(_) => Ok(Type::I64),
            Expr::BoolLit(_) => Ok(Type::Bool),
            Expr::StringLit(_) => err("llvm backend does not yet support strings"),
            Expr::Var(name) => Ok(self.lookup(name)?.typ),
            Expr::Unary(op, inner) => {
                if op == "!" {
                    Ok(Type::Bool)
                } else {
                    self.infer_expr(inner)
                }
            }
            Expr::Binary(op, left, _) => match op.as_str() {
                "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" | "<<" | ">>" => {
                    self.infer_expr(left)
                }
                "==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||" => Ok(Type::Bool),
                other => err(format!("llvm backend unknown operator {other}")),
            },
            Expr::Call(name, args) => {
                if name == "i32" {
                    return Ok(Type::I32);
                }
                if name == "i64" {
                    return Ok(Type::I64);
                }
                let Some((params, result)) = self.signatures.get(name) else {
                    return err(format!(
                        "llvm backend does not yet support builtin or unknown call {name}"
                    ));
                };
                if params.len() != args.len() {
                    return err(format!("llvm backend wrong argument count for {name}"));
                }
                Ok(result.clone())
            }
            Expr::If(_, then_block, else_block) => {
                let then_type = self.infer_block(then_block)?;
                if then_type != Type::Unit && then_type != Type::Never {
                    Ok(then_type)
                } else {
                    self.infer_block(else_block)
                }
            }
            Expr::ArrayLit(_)
            | Expr::Index(_, _)
            | Expr::TupleIndex(_, _)
            | Expr::RecordLit(_)
            | Expr::Field(_, _)
            | Expr::EnumConstruct { .. }
            | Expr::Match(_, _) => err("llvm backend does not yet support composite data"),
        }
    }

    fn compile_conversion(
        &mut self,
        value: (String, Type),
        target: &Type,
    ) -> Result<(String, Type)> {
        if value.1 == *target {
            return Ok(value);
        }
        let from_bits = match value.1 {
            Type::I32 => 32,
            Type::I64 => 64,
            Type::Bool => 1,
            _ => return err("llvm conversion requires scalar source"),
        };
        let to_bits = match target {
            Type::I32 => 32,
            Type::I64 => 64,
            Type::Bool => 1,
            _ => return err("llvm conversion requires scalar target"),
        };
        if from_bits == to_bits {
            return Ok((value.0, target.clone()));
        }
        let op = if from_bits < to_bits {
            if value.1 == Type::Bool {
                "zext"
            } else {
                "sext"
            }
        } else {
            "trunc"
        };
        let temp = self.fresh_temp();
        let from = llvm_type(&value.1)?;
        let to = llvm_type(target)?;
        self.emit(format!("{temp} = {op} {from} {} to {to}", value.0));
        Ok((temp, target.clone()))
    }

    fn compile_bool_shortcircuit(
        &mut self,
        op: &str,
        left: &Expr,
        right: &Expr,
    ) -> Result<(String, Type)> {
        let result_ptr = self.fresh_alloca(&Type::Bool)?;
        let lhs = self.compile_expr(left)?;
        let lhs = self.compile_conversion(lhs, &Type::Bool)?;
        let rhs_label = self.fresh_label("sc.rhs");
        let merge_label = self.fresh_label("sc.done");
        let (true_label, false_label) = if op == "&&" {
            (rhs_label.clone(), merge_label.clone())
        } else {
            (merge_label.clone(), rhs_label.clone())
        };
        self.emit(format!(
            "br i1 {}, label %{true_label}, label %{false_label}",
            lhs.0
        ));
        self.terminated = true;

        self.emit_label(&rhs_label);
        let rhs = self.compile_expr(right)?;
        let rhs = self.compile_conversion(rhs, &Type::Bool)?;
        self.emit(format!("store i1 {}, i1* {result_ptr}", rhs.0));
        self.emit(format!("br label %{merge_label}"));
        self.terminated = true;

        self.emit_label(&merge_label);
        let temp = self.fresh_temp();
        self.emit(format!("{temp} = load i1, i1* {result_ptr}"));
        Ok((temp, Type::Bool))
    }

    fn compile_expr(&mut self, expr: &Expr) -> Result<(String, Type)> {
        match expr {
            Expr::IntLit(value) => Ok((value.to_string(), Type::I32)),
            Expr::I64Lit(value) => Ok((value.to_string(), Type::I64)),
            Expr::BoolLit(value) => Ok((
                if *value { "true" } else { "false" }.to_string(),
                Type::Bool,
            )),
            Expr::StringLit(_) => err("llvm backend does not yet support strings"),
            Expr::Var(name) => {
                let binding = self.lookup(name)?;
                let temp = self.fresh_temp();
                let llvm = llvm_type(&binding.typ)?;
                self.emit(format!("{temp} = load {llvm}, {llvm}* {}", binding.ptr));
                Ok((temp, binding.typ))
            }
            Expr::Unary(op, inner) => {
                let value = self.compile_expr(inner)?;
                match op.as_str() {
                    "-" => {
                        signedness(&value.1)?;
                        let temp = self.fresh_temp();
                        let llvm = llvm_type(&value.1)?;
                        self.emit(format!("{temp} = sub {llvm} 0, {}", value.0));
                        Ok((temp, value.1))
                    }
                    "!" => {
                        let value = self.compile_conversion(value, &Type::Bool)?;
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = xor i1 {}, true", value.0));
                        Ok((temp, Type::Bool))
                    }
                    other => err(format!("llvm backend unsupported unary operator {other}")),
                }
            }
            Expr::Binary(op, left, right) => {
                if op == "&&" || op == "||" {
                    return self.compile_bool_shortcircuit(op, left, right);
                }
                let lhs = self.compile_expr(left)?;
                let rhs = self.compile_expr(right)?;
                let rhs = self.compile_conversion(rhs, &lhs.1)?;
                let temp = self.fresh_temp();
                match op.as_str() {
                    "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" | "<<" | ">>" => {
                        signedness(&lhs.1)?;
                        let instruction = match op.as_str() {
                            "+" => "add",
                            "-" => "sub",
                            "*" => "mul",
                            "/" => "sdiv",
                            "%" => "srem",
                            "&" => "and",
                            "|" => "or",
                            "^" => "xor",
                            "<<" => "shl",
                            ">>" => "ashr",
                            _ => unreachable!(),
                        };
                        let llvm = llvm_type(&lhs.1)?;
                        self.emit(format!(
                            "{temp} = {instruction} {llvm} {}, {}",
                            lhs.0, rhs.0
                        ));
                        Ok((temp, lhs.1))
                    }
                    "==" | "!=" | "<" | "<=" | ">" | ">=" => {
                        let predicate = match op.as_str() {
                            "==" => "eq",
                            "!=" => "ne",
                            "<" => "slt",
                            "<=" => "sle",
                            ">" => "sgt",
                            ">=" => "sge",
                            _ => unreachable!(),
                        };
                        let llvm = llvm_type(&lhs.1)?;
                        self.emit(format!(
                            "{temp} = icmp {predicate} {llvm} {}, {}",
                            lhs.0, rhs.0
                        ));
                        Ok((temp, Type::Bool))
                    }
                    other => err(format!("llvm backend unsupported binary operator {other}")),
                }
            }
            Expr::Call(name, args) => {
                if name == "i32" || name == "i64" {
                    if args.len() != 1 {
                        return err(format!("{name} expects one argument"));
                    }
                    let value = self.compile_expr(&args[0])?;
                    return self.compile_conversion(
                        value,
                        &if name == "i32" { Type::I32 } else { Type::I64 },
                    );
                }
                let Some((params, result)) = self.signatures.get(name).cloned() else {
                    return err(format!(
                        "llvm backend does not yet support builtin or unknown call {name}"
                    ));
                };
                if params.len() != args.len() {
                    return err(format!("llvm backend wrong argument count for {name}"));
                }
                let mut encoded = Vec::new();
                for (arg, param_type) in args.iter().zip(params.iter()) {
                    let value = self.compile_expr(arg)?;
                    let value = self.compile_conversion(value, param_type)?;
                    encoded.push(format!("{} {}", llvm_type(param_type)?, value.0));
                }
                let llvm_result = llvm_type(&result)?;
                let symbol = if name == "main" {
                    "main".to_string()
                } else {
                    format!("heme_{name}")
                };
                if result == Type::Unit {
                    self.emit(format!("call void @{symbol}({})", encoded.join(", ")));
                    Ok(("void".to_string(), Type::Unit))
                } else {
                    let temp = self.fresh_temp();
                    self.emit(format!(
                        "{temp} = call {llvm_result} @{symbol}({})",
                        encoded.join(", ")
                    ));
                    Ok((temp, result))
                }
            }
            Expr::If(cond, then_block, else_block) => {
                self.compile_if_expr(cond, then_block, else_block)
            }
            Expr::ArrayLit(_)
            | Expr::Index(_, _)
            | Expr::TupleIndex(_, _)
            | Expr::RecordLit(_)
            | Expr::Field(_, _)
            | Expr::EnumConstruct { .. }
            | Expr::Match(_, _) => err("llvm backend does not yet support composite data"),
        }
    }

    fn compile_block(&mut self, block: &Block) -> Result<Option<(String, Type)>> {
        self.scopes.push(HashMap::new());
        let mut result = None;
        for stmt in block {
            if self.terminated {
                self.scopes.pop();
                return err(
                    "llvm backend does not yet support unreachable statements after terminating control flow",
                );
            }
            match stmt {
                Stmt::Let {
                    name, typ, expr, ..
                } => {
                    let value = self.compile_expr(expr)?;
                    let resolved = typ.clone().unwrap_or(value.1.clone());
                    let value = self.compile_conversion(value, &resolved)?;
                    let ptr = self.fresh_alloca(&resolved)?;
                    let llvm = llvm_type(&resolved)?;
                    self.emit(format!("store {llvm} {}, {llvm}* {ptr}", value.0));
                    self.scopes
                        .last_mut()
                        .unwrap()
                        .insert(name.clone(), Binding { ptr, typ: resolved });
                }
                Stmt::Assign { name, expr } => {
                    let binding = self.lookup(name)?;
                    let value = self.compile_expr(expr)?;
                    let value = self.compile_conversion(value, &binding.typ)?;
                    let llvm = llvm_type(&binding.typ)?;
                    self.emit(format!("store {llvm} {}, {llvm}* {}", value.0, binding.ptr));
                }
                Stmt::ExprStmt(expr) => {
                    self.compile_expr(expr)?;
                }
                Stmt::FinalExpr(expr) => {
                    result = Some(self.compile_expr(expr)?);
                }
                Stmt::Return(expr) => {
                    let value = self.compile_expr(expr)?;
                    let llvm = llvm_type(&value.1)?;
                    self.emit(format!("ret {llvm} {}", value.0));
                    self.terminated = true;
                }
                Stmt::While { cond, body } => self.compile_while(cond, body)?,
                Stmt::IndexAssign { .. } => {
                    return err("llvm backend does not yet support array assignment");
                }
                Stmt::Break => {
                    let Some((_, end)) = self.loops.last() else {
                        return err("break outside loop");
                    };
                    self.emit(format!("br label %{end}"));
                    self.terminated = true;
                }
                Stmt::Continue => {
                    let Some((start, _)) = self.loops.last() else {
                        return err("continue outside loop");
                    };
                    self.emit(format!("br label %{start}"));
                    self.terminated = true;
                }
            }
        }
        self.scopes.pop();
        Ok(result)
    }

    fn compile_if_expr(
        &mut self,
        cond: &Expr,
        then_block: &Block,
        else_block: &Block,
    ) -> Result<(String, Type)> {
        let cond_value = self.compile_expr(cond)?;
        let cond_value = self.compile_conversion(cond_value, &Type::Bool)?;
        let result_type = {
            let mut clone_scopes = self.scopes.clone();
            std::mem::swap(&mut clone_scopes, &mut self.scopes);
            let inferred = self.infer_expr(&Expr::If(
                Box::new(cond.clone()),
                then_block.clone(),
                else_block.clone(),
            ));
            std::mem::swap(&mut clone_scopes, &mut self.scopes);
            inferred?
        };
        let result_ptr = self.fresh_alloca(&result_type)?;
        let then_label = self.fresh_label("if.then");
        let else_label = self.fresh_label("if.else");
        let merge_label = self.fresh_label("if.end");
        self.emit(format!(
            "br i1 {}, label %{then_label}, label %{else_label}",
            cond_value.0
        ));
        self.terminated = true;

        self.emit_label(&then_label);
        let then_result = self.compile_block(then_block)?;
        if !self.terminated {
            if let Some((value, typ)) = then_result {
                let value = self.compile_conversion((value, typ), &result_type)?;
                let llvm = llvm_type(&result_type)?;
                self.emit(format!("store {llvm} {}, {llvm}* {result_ptr}", value.0));
            } else {
                let llvm = llvm_type(&result_type)?;
                self.emit(format!(
                    "store {llvm} {}, {llvm}* {result_ptr}",
                    zero_value(&result_type)?
                ));
            }
            self.emit(format!("br label %{merge_label}"));
            self.terminated = true;
        }

        self.emit_label(&else_label);
        let else_result = self.compile_block(else_block)?;
        if !self.terminated {
            if let Some((value, typ)) = else_result {
                let value = self.compile_conversion((value, typ), &result_type)?;
                let llvm = llvm_type(&result_type)?;
                self.emit(format!("store {llvm} {}, {llvm}* {result_ptr}", value.0));
            } else {
                let llvm = llvm_type(&result_type)?;
                self.emit(format!(
                    "store {llvm} {}, {llvm}* {result_ptr}",
                    zero_value(&result_type)?
                ));
            }
            self.emit(format!("br label %{merge_label}"));
            self.terminated = true;
        }

        self.emit_label(&merge_label);
        let temp = self.fresh_temp();
        let llvm = llvm_type(&result_type)?;
        self.emit(format!("{temp} = load {llvm}, {llvm}* {result_ptr}"));
        Ok((temp, result_type))
    }

    fn compile_while(&mut self, cond: &Expr, body: &Block) -> Result<()> {
        let cond_label = self.fresh_label("while.cond");
        let body_label = self.fresh_label("while.body");
        let end_label = self.fresh_label("while.end");
        self.emit(format!("br label %{cond_label}"));
        self.terminated = true;
        self.emit_label(&cond_label);
        let cond_value = self.compile_expr(cond)?;
        let cond_value = self.compile_conversion(cond_value, &Type::Bool)?;
        self.emit(format!(
            "br i1 {}, label %{body_label}, label %{end_label}",
            cond_value.0
        ));
        self.terminated = true;
        self.emit_label(&body_label);
        self.loops.push((cond_label.clone(), end_label.clone()));
        self.compile_block(body)?;
        self.loops.pop();
        if !self.terminated {
            self.emit(format!("br label %{cond_label}"));
            self.terminated = true;
        }
        self.emit_label(&end_label);
        Ok(())
    }
}

fn compile_function(module: &ModuleAst, function: &Function) -> Result<String> {
    let mut compiler = FunctionCompiler::new(module);
    let mut params = Vec::new();
    for param in &function.params {
        let llvm = llvm_type(&param.typ)?;
        params.push(format!("{llvm} %arg_{}", param.name));
    }
    for param in &function.params {
        let ptr = compiler.fresh_alloca(&param.typ)?;
        let llvm = llvm_type(&param.typ)?;
        compiler.emit(format!("store {llvm} %arg_{}, {llvm}* {ptr}", param.name));
        compiler.scopes.last_mut().unwrap().insert(
            param.name.clone(),
            Binding {
                ptr,
                typ: param.typ.clone(),
            },
        );
    }
    let result = compiler.compile_block(&function.body)?;
    if !compiler.terminated {
        if function.return_type == Type::Unit {
            compiler.emit("ret void");
        } else {
            let Some((value, typ)) = result else {
                return err(format!(
                    "llvm function body has no final value: {}",
                    function.name
                ));
            };
            let value = compiler.compile_conversion((value, typ), &function.return_type)?;
            let llvm = llvm_type(&function.return_type)?;
            compiler.emit(format!("ret {llvm} {}", value.0));
        }
    }
    let result_type = llvm_type(&function.return_type)?;
    let symbol = if function.name == "main" {
        "main".to_string()
    } else {
        format!("heme_{}", function.name)
    };
    let linkage = if function.name == "main" {
        ""
    } else {
        "internal "
    };
    let mut text = format!(
        "define {linkage}{result_type} @{symbol}({}) {{\n",
        params.join(", ")
    );
    text.push_str("entry:\n");
    text.push_str(&compiler.allocas);
    text.push_str(&compiler.body);
    text.push_str("}\n\n");
    Ok(text)
}

pub fn compile_llvm_ir(module: &ModuleAst) -> Result<String> {
    if !module.enums.is_empty() {
        return err("llvm backend does not yet support enums");
    }
    let mut out = String::from("target triple = \"x86_64-pc-linux-gnu\"\n\n");
    for function in &module.functions {
        out.push_str(&compile_function(module, function)?);
    }
    Ok(out)
}

pub fn write_llvm_executable(module: &ModuleAst, output: &Path) -> Result<()> {
    let ir = compile_llvm_ir(module)?;
    let ir_path = output.with_extension("ll");
    fs::write(&ir_path, ir)
        .map_err(|e| CompileError(format!("failed to write {}: {e}", ir_path.display())))?;
    let status = Command::new("clang")
        .arg("-O3")
        .arg(&ir_path)
        .arg("-o")
        .arg(output)
        .status()
        .map_err(|e| CompileError(format!("failed to run clang: {e}")))?;
    if !status.success() {
        return err(format!("clang failed with status {status}"));
    }
    Ok(())
}
