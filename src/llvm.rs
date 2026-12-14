use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::process::Command;

use crate::compiler::{peel_borrow, Block, CompileError, EnumDecl, Expr, Function, ModuleAst, Stmt, Type};

pub type Result<T> = std::result::Result<T, CompileError>;

fn err<T>(message: impl Into<String>) -> Result<T> {
    Err(CompileError(message.into()))
}

fn llvm_type(typ: &Type) -> Result<&'static str> {
    match peel_borrow(typ) {
        Type::I32 => Ok("i32"),
        Type::I64 => Ok("i64"),
        Type::I64x4 => Ok("<4 x i64>"),
        Type::Bool => Ok("i1"),
        Type::Str
        | Type::Array(_, _)
        | Type::Slice(_)
        | Type::MutSlice(_)
        | Type::Tuple(_)
        | Type::Record(_)
        | Type::Enum(_) => Ok("i8*"),
        Type::Unit => Ok("void"),
        other => err(format!(
            "llvm backend does not yet support {} values",
            other.as_str()
        )),
    }
}

fn zero_value(typ: &Type) -> Result<&'static str> {
    match peel_borrow(typ) {
        Type::I32 | Type::I64 => Ok("0"),
        Type::I64x4 => Ok("zeroinitializer"),
        Type::Bool => Ok("false"),
        Type::Str
        | Type::Array(_, _)
        | Type::Slice(_)
        | Type::MutSlice(_)
        | Type::Tuple(_)
        | Type::Record(_)
        | Type::Enum(_) => Ok("null"),
        other => err(format!(
            "llvm backend cannot zero-initialize {}",
            other.as_str()
        )),
    }
}

fn signedness(typ: &Type) -> Result<()> {
    match typ {
        Type::I32 | Type::I64 | Type::I64x4 => Ok(()),
        other => err(format!(
            "llvm arithmetic requires integers or i64x4, got {}",
            other.as_str()
        )),
    }
}

fn array_element_type(typ: &Type) -> Option<Type> {
    match peel_borrow(typ) {
        Type::Array(element, _) | Type::Slice(element) | Type::MutSlice(element) => {
            Some((**element).clone())
        }
        _ => None,
    }
}

fn array_conversion_compatible(from: &Type, to: &Type) -> bool {
    match (peel_borrow(from), peel_borrow(to)) {
        (Type::Array(left, _), Type::Slice(right)) => left == right,
        (Type::Array(left, _), Type::MutSlice(right)) => left == right,
        (Type::MutSlice(left), Type::Slice(right)) => left == right,
        (left, right) => left == right,
    }
}

fn element_stride(typ: &Type) -> Result<u64> {
    match peel_borrow(typ) {
        Type::I32 | Type::Bool => Ok(4),
        Type::I64x4 => Ok(32),
        Type::I64
        | Type::Str
        | Type::Array(_, _)
        | Type::Slice(_)
        | Type::MutSlice(_)
        | Type::Tuple(_)
        | Type::Record(_)
        | Type::Enum(_) => Ok(8),
        other => err(format!(
            "llvm arrays cannot store {}",
            other.as_str()
        )),
    }
}

#[derive(Clone)]
struct Binding {
    ptr: String,
    typ: Type,
}

struct StringGlobals {
    literals: HashMap<String, (String, usize)>,
    definitions: String,
}

struct TailRecursionContext {
    fn_name: String,
    return_type: Type,
    param_slots: Vec<(String, Type)>,
    loop_label: String,
}

struct FunctionCompiler<'m> {
    _module: &'m ModuleAst,
    signatures: HashMap<String, (Vec<Type>, Type)>,
    enums: HashMap<String, EnumDecl>,
    strings: &'m StringGlobals,
    allocas: String,
    body: String,
    scopes: Vec<HashMap<String, Binding>>,
    temp: usize,
    label: usize,
    terminated: bool,
    loops: Vec<(String, String)>,
    tail_rec: Option<TailRecursionContext>,
    self_call_target: Option<(String, String)>,
    unchecked_exprs: HashSet<usize>,
    unchecked_stmts: HashSet<usize>,
}

impl<'m> FunctionCompiler<'m> {
    fn new(module: &'m ModuleAst, strings: &'m StringGlobals) -> Self {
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
        let enums = module
            .enums
            .iter()
            .map(|declaration| (declaration.name.clone(), declaration.clone()))
            .collect();
        Self {
            _module: module,
            signatures,
            enums,
            strings,
            allocas: String::new(),
            body: String::new(),
            scopes: vec![HashMap::new()],
            temp: 0,
            label: 0,
            terminated: false,
            loops: Vec::new(),
            tail_rec: None,
            self_call_target: None,
            unchecked_exprs: HashSet::new(),
            unchecked_stmts: HashSet::new(),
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
                return Ok(Binding {
                    ptr: binding.ptr.clone(),
                    typ: peel_borrow(&binding.typ).clone(),
                });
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
                Stmt::IndexAssign { array, index, expr } => {
                    self.infer_expr(array)?;
                    self.infer_expr(index)?;
                    self.infer_expr(expr)?;
                    Type::Unit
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
            Expr::StringLit(_) => Ok(Type::Str),
            Expr::Var(name) => Ok(self.lookup(name)?.typ),
            Expr::Borrow { target, .. } => self.infer_expr(target),
            Expr::Unary(op, inner) => {
                if op == "!" {
                    Ok(Type::Bool)
                } else {
                    self.infer_expr(inner)
                }
            }
            Expr::Binary(op, left, _) => match op.as_str() {
                "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" | "<<" | ">>" | ">>>" => {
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
                if matches!(
                    name.as_str(),
                    "i64x4_splat"
                        | "i64x4_new"
                        | "i64x4_load"
                        | "i64x4_replace"
                        | "i64x4_shuffle"
                        | "i64x4_select"
                ) {
                    return Ok(Type::I64x4);
                }
                if name == "i64x4_extract" {
                    return Ok(Type::I64);
                }
                if name == "i64x4_signmask" {
                    return Ok(Type::I32);
                }
                if name == "i64x4_store" {
                    return Ok(Type::Unit);
                }
                if name == "len" || name == "arg_count" {
                    return Ok(Type::I32);
                }
                if name == "array" {
                    if args.len() != 2 {
                        return err("array expects two arguments");
                    }
                    return Ok(Type::MutSlice(Box::new(self.infer_expr(&args[1])?)));
                }
                if name == "tuple" {
                    return Ok(Type::Tuple(
                        args.iter()
                            .map(|arg| self.infer_expr(arg))
                            .collect::<Result<Vec<_>>>()?,
                    ));
                }
                if name == "arg"
                    || name == "concat"
                    || name == "substring"
                    || name == "byte_string"
                    || name == "bytepack"
                    || name == "read_file"
                {
                    return Ok(Type::Str);
                }
                if name == "write_file" || name == "print" {
                    return Ok(Type::Unit);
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
            Expr::Index(target, _) => {
                let target_type = self.infer_expr(target)?;
                if target_type == Type::Str {
                    Ok(Type::I32)
                } else if let Some(element) = array_element_type(&target_type) {
                    Ok(element)
                } else {
                    err("llvm backend indexing requires a string or array")
                }
            }
            Expr::ArrayLit(items) => {
                let Some(first) = items.first() else {
                    return err("llvm backend cannot infer empty array literals");
                };
                Ok(Type::Array(Box::new(self.infer_expr(first)?), items.len()))
            }
            Expr::TupleIndex(tuple, field) => {
                let Type::Tuple(items) = self.infer_expr(tuple)? else {
                    return err("llvm tuple access requires a tuple");
                };
                items.get(*field).cloned().ok_or_else(|| {
                    CompileError(format!("llvm tuple field .{field} is out of range"))
                })
            }
            Expr::RecordLit(fields) => {
                let mut typed = Vec::new();
                for (name, value) in fields {
                    typed.push((name.clone(), self.infer_expr(value)?));
                }
                typed.sort_by(|a, b| a.0.cmp(&b.0));
                Ok(Type::Record(typed))
            }
            Expr::Field(record, field) => {
                let Type::Record(fields) = self.infer_expr(record)? else {
                    return err("llvm field access requires a record");
                };
                fields
                    .iter()
                    .find(|(name, _)| name == field)
                    .map(|(_, typ)| typ.clone())
                    .ok_or_else(|| CompileError(format!("llvm record has no field {field}")))
            }
            Expr::EnumConstruct { enum_name, .. } => Ok(Type::Enum(enum_name.clone())),
            Expr::Match(scrutinee, arms) => {
                let Type::Enum(enum_name) = self.infer_expr(scrutinee)? else {
                    return err("llvm match scrutinee must be an enum");
                };
                let Some(declaration) = self.enums.get(&enum_name).cloned() else {
                    return err(format!("llvm backend unknown enum {enum_name}"));
                };
                let mut result = Type::Never;
                for arm in arms {
                    self.scopes.push(HashMap::new());
                    if let (Some(variant), Some(binding)) = (
                        declaration.variants.iter().find(|item| item.name == arm.variant),
                        &arm.binding,
                    ) {
                        if let Some(payload) = &variant.payload {
                            self.scopes.last_mut().unwrap().insert(
                                binding.clone(),
                                Binding {
                                    ptr: String::new(),
                                    typ: payload.clone(),
                                },
                            );
                        }
                    }
                    let arm_type = self.infer_block(&arm.body)?;
                    self.scopes.pop();
                    if result == Type::Never {
                        result = arm_type;
                    }
                }
                Ok(result)
            }
        }
    }

    fn compile_conversion(
        &mut self,
        value: (String, Type),
        target: &Type,
    ) -> Result<(String, Type)> {
        let target = peel_borrow(target);
        if value.1 == *target {
            return Ok(value);
        }
        if array_conversion_compatible(&value.1, target) {
            return Ok((value.0, target.clone()));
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

    fn pointer_storage(typ: &Type) -> bool {
        matches!(
            peel_borrow(typ),
            Type::Str
                | Type::Array(_, _)
                | Type::Slice(_)
                | Type::MutSlice(_)
                | Type::Tuple(_)
                | Type::Record(_)
                | Type::Enum(_)
        )
    }

    fn compile_array_range_bounds_check(
        &mut self,
        array: &str,
        index: &str,
        width: u64,
    ) -> Result<String> {
        let lenptr = self.fresh_temp();
        let len = self.fresh_temp();
        let wide = self.fresh_temp();
        let has_room = self.fresh_temp();
        let max_idx = self.fresh_temp();
        let inrange = self.fresh_temp();
        let validindex = self.fresh_temp();
        let valid_label = self.fresh_label("array.range.valid");
        let invalid_label = self.fresh_label("array.range.invalid");
        self.emit(format!("{lenptr} = bitcast i8* {array} to i64*"));
        self.emit(format!("{len} = load i64, i64* {lenptr}, !invariant.load !0"));
        self.emit(format!("{wide} = sext i32 {index} to i64"));
        self.emit(format!("{has_room} = icmp sge i64 {len}, {width}"));
        self.emit(format!("{max_idx} = sub i64 {len}, {width}"));
        self.emit(format!("{inrange} = icmp ule i64 {wide}, {max_idx}"));
        self.emit(format!("{validindex} = and i1 {has_room}, {inrange}"));
        self.emit(format!(
            "br i1 {validindex}, label %{valid_label}, label %{invalid_label}"
        ));
        self.terminated = true;
        self.emit_label(&invalid_label);
        self.emit("call void @abort()");
        self.emit("unreachable");
        self.terminated = true;
        self.emit_label(&valid_label);
        Ok(wide)
    }

    fn emit_i64x4_splat(&mut self, scalar: &str) -> String {
        let v0 = self.fresh_temp();
        let res = self.fresh_temp();
        self.emit(format!(
            "{v0} = insertelement <4 x i64> undef, i64 {scalar}, i32 0"
        ));
        self.emit(format!(
            "{res} = shufflevector <4 x i64> {v0}, <4 x i64> undef, <4 x i32> zeroinitializer"
        ));
        res
    }

    fn compile_array_bounds_check(
        &mut self,
        array: &str,
        index: &str,
    ) -> Result<String> {
        let lenptr = self.fresh_temp();
        let len = self.fresh_temp();
        let wide = self.fresh_temp();
        let validindex = self.fresh_temp();
        let valid_label = self.fresh_label("array.index.valid");
        let invalid_label = self.fresh_label("array.index.invalid");
        self.emit(format!("{lenptr} = bitcast i8* {array} to i64*"));
        self.emit(format!("{len} = load i64, i64* {lenptr}, !invariant.load !0"));
        self.emit(format!("{wide} = sext i32 {index} to i64"));
        self.emit(format!("{validindex} = icmp ult i64 {wide}, {len}"));
        self.emit(format!(
            "br i1 {validindex}, label %{valid_label}, label %{invalid_label}"
        ));
        self.terminated = true;
        self.emit_label(&invalid_label);
        self.emit("call void @abort()");
        self.emit("unreachable");
        self.terminated = true;
        self.emit_label(&valid_label);
        Ok(wide)
    }

    fn compile_array_load(
        &mut self,
        array: &str,
        index64: &str,
        typ: &Type,
    ) -> Result<(String, Type)> {
        let stride = element_stride(typ)?;
        let scaled = self.fresh_temp();
        let offset = self.fresh_temp();
        let byteptr = self.fresh_temp();
        let casted = self.fresh_temp();
        self.emit(format!("{scaled} = mul i64 {index64}, {stride}"));
        self.emit(format!("{offset} = add i64 {scaled}, 8"));
        self.emit(format!("{byteptr} = getelementptr i8, i8* {array}, i64 {offset}"));
        if Self::pointer_storage(typ) {
            let temp = self.fresh_temp();
            self.emit(format!("{casted} = bitcast i8* {byteptr} to i8**"));
            self.emit(format!("{temp} = load i8*, i8** {casted}"));
            Ok((temp, typ.clone()))
        } else {
            match typ {
                Type::I32 => {
                    let temp = self.fresh_temp();
                    self.emit(format!("{casted} = bitcast i8* {byteptr} to i32*"));
                    self.emit(format!("{temp} = load i32, i32* {casted}"));
                    Ok((temp, Type::I32))
                }
                Type::I64 => {
                    let temp = self.fresh_temp();
                    self.emit(format!("{casted} = bitcast i8* {byteptr} to i64*"));
                    self.emit(format!("{temp} = load i64, i64* {casted}"));
                    Ok((temp, Type::I64))
                }
                Type::I64x4 => {
                    let temp = self.fresh_temp();
                    self.emit(format!("{casted} = bitcast i8* {byteptr} to <4 x i64>*"));
                    self.emit(format!("{temp} = load <4 x i64>, <4 x i64>* {casted}, align 8"));
                    Ok((temp, Type::I64x4))
                }
                Type::Bool => {
                    let raw = self.fresh_temp();
                    let temp = self.fresh_temp();
                    self.emit(format!("{casted} = bitcast i8* {byteptr} to i32*"));
                    self.emit(format!("{raw} = load i32, i32* {casted}"));
                    self.emit(format!("{temp} = icmp ne i32 {raw}, 0"));
                    Ok((temp, Type::Bool))
                }
                other => err(format!(
                    "llvm arrays cannot load {}",
                    other.as_str()
                )),
            }
        }
    }

    fn compile_array_store(
        &mut self,
        array: &str,
        index64: &str,
        typ: &Type,
        value: &str,
    ) -> Result<()> {
        let stride = element_stride(typ)?;
        let scaled = self.fresh_temp();
        let offset = self.fresh_temp();
        let byteptr = self.fresh_temp();
        let casted = self.fresh_temp();
        self.emit(format!("{scaled} = mul i64 {index64}, {stride}"));
        self.emit(format!("{offset} = add i64 {scaled}, 8"));
        self.emit(format!("{byteptr} = getelementptr i8, i8* {array}, i64 {offset}"));
        if Self::pointer_storage(typ) {
            self.emit(format!("{casted} = bitcast i8* {byteptr} to i8**"));
            self.emit(format!("store i8* {value}, i8** {casted}"));
            return Ok(());
        }
        match typ {
            Type::I32 => {
                self.emit(format!("{casted} = bitcast i8* {byteptr} to i32*"));
                self.emit(format!("store i32 {value}, i32* {casted}"));
            }
            Type::I64 => {
                self.emit(format!("{casted} = bitcast i8* {byteptr} to i64*"));
                self.emit(format!("store i64 {value}, i64* {casted}"));
            }
            Type::I64x4 => {
                self.emit(format!("{casted} = bitcast i8* {byteptr} to <4 x i64>*"));
                self.emit(format!("store <4 x i64> {value}, <4 x i64>* {casted}, align 8"));
            }
            Type::Bool => {
                let wide = self.fresh_temp();
                self.emit(format!("{wide} = zext i1 {value} to i32"));
                self.emit(format!("{casted} = bitcast i8* {byteptr} to i32*"));
                self.emit(format!("store i32 {wide}, i32* {casted}"));
            }
            other => {
                return err(format!(
                    "llvm arrays cannot store {}",
                    other.as_str()
                ));
            }
        }
        Ok(())
    }

    fn compile_array_allocation(&mut self, len: u64, element: &Type) -> Result<String> {
        let stride = element_stride(element)?;
        let byte_len = len
            .checked_mul(stride)
            .and_then(|value| value.checked_add(8))
            .ok_or_else(|| CompileError("llvm array allocation size overflow".to_string()))?;
        let raw = self.fresh_temp();
        let lenptr = self.fresh_temp();
        self.emit(format!("{raw} = call noalias i8* @heme_rt_malloc(i64 {byte_len})"));
        self.emit(format!("{lenptr} = bitcast i8* {raw} to i64*"));
        self.emit(format!("store i64 {len}, i64* {lenptr}"));
        Ok(raw)
    }

    fn compile_composite_allocation(&mut self, fields: usize) -> Result<String> {
        let byte_len = fields
            .checked_mul(8)
            .ok_or_else(|| CompileError("llvm composite allocation size overflow".to_string()))?;
        let raw = self.fresh_temp();
        self.emit(format!("{raw} = call noalias i8* @heme_rt_malloc(i64 {byte_len})"));
        Ok(raw)
    }

    fn compile_composite_store(
        &mut self,
        composite: &str,
        index: usize,
        typ: &Type,
        value: &str,
    ) -> Result<()> {
        let byteptr = self.fresh_temp();
        let casted = self.fresh_temp();
        let offset = index * 8;
        self.emit(format!(
            "{byteptr} = getelementptr i8, i8* {composite}, i64 {offset}"
        ));
        if Self::pointer_storage(typ) {
            self.emit(format!("{casted} = bitcast i8* {byteptr} to i8**"));
            self.emit(format!("store i8* {value}, i8** {casted}"));
            return Ok(());
        }
        match typ {
            Type::I32 => {
                self.emit(format!("{casted} = bitcast i8* {byteptr} to i32*"));
                self.emit(format!("store i32 {value}, i32* {casted}"));
            }
            Type::I64 => {
                self.emit(format!("{casted} = bitcast i8* {byteptr} to i64*"));
                self.emit(format!("store i64 {value}, i64* {casted}"));
            }
            Type::Bool => {
                let wide = self.fresh_temp();
                self.emit(format!("{wide} = zext i1 {value} to i32"));
                self.emit(format!("{casted} = bitcast i8* {byteptr} to i32*"));
                self.emit(format!("store i32 {wide}, i32* {casted}"));
            }
            other => {
                return err(format!(
                    "llvm composites cannot store {}",
                    other.as_str()
                ));
            }
        }
        Ok(())
    }

    fn compile_composite_load(
        &mut self,
        composite: &str,
        index: usize,
        typ: &Type,
    ) -> Result<(String, Type)> {
        let byteptr = self.fresh_temp();
        let casted = self.fresh_temp();
        let offset = index * 8;
        self.emit(format!(
            "{byteptr} = getelementptr i8, i8* {composite}, i64 {offset}"
        ));
        if Self::pointer_storage(typ) {
            let temp = self.fresh_temp();
            self.emit(format!("{casted} = bitcast i8* {byteptr} to i8**"));
            self.emit(format!("{temp} = load i8*, i8** {casted}"));
            return Ok((temp, typ.clone()));
        }
        match typ {
            Type::I32 => {
                let temp = self.fresh_temp();
                self.emit(format!("{casted} = bitcast i8* {byteptr} to i32*"));
                self.emit(format!("{temp} = load i32, i32* {casted}"));
                Ok((temp, Type::I32))
            }
            Type::I64 => {
                let temp = self.fresh_temp();
                self.emit(format!("{casted} = bitcast i8* {byteptr} to i64*"));
                self.emit(format!("{temp} = load i64, i64* {casted}"));
                Ok((temp, Type::I64))
            }
            Type::Bool => {
                let raw = self.fresh_temp();
                let temp = self.fresh_temp();
                self.emit(format!("{casted} = bitcast i8* {byteptr} to i32*"));
                self.emit(format!("{raw} = load i32, i32* {casted}"));
                self.emit(format!("{temp} = icmp ne i32 {raw}, 0"));
                Ok((temp, Type::Bool))
            }
            other => err(format!(
                "llvm composites cannot load {}",
                other.as_str()
            )),
        }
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
        self.emit(format!("store i1 {}, i1* {result_ptr}", lhs.0));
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
            Expr::StringLit(value) => {
                let Some((global, size)) = self.strings.literals.get(value).cloned() else {
                    return err("llvm backend missing interned string literal");
                };
                let temp = self.fresh_temp();
                self.emit(format!(
                    "{temp} = getelementptr [{size} x i8], [{size} x i8]* @{global}, i64 0, i64 0"
                ));
                Ok((temp, Type::Str))
            }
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
                if lhs.1 == Type::Str {
                    if op != "==" && op != "!=" {
                        return err("llvm backend strings only support equality comparisons");
                    }
                    let temp = self.fresh_temp();
                    self.emit(format!(
                        "{temp} = call i1 @heme_rt_streq(i8* {}, i8* {})",
                        lhs.0, rhs.0
                    ));
                    if op == "!=" {
                        let inverted = self.fresh_temp();
                        self.emit(format!("{inverted} = xor i1 {temp}, true"));
                        return Ok((inverted, Type::Bool));
                    }
                    return Ok((temp, Type::Bool));
                }
                let rhs = if lhs.1 == Type::I64x4
                    && rhs.1 == Type::I64
                    && matches!(op.as_str(), "<<" | ">>" | ">>>")
                {
                    let splatted = self.emit_i64x4_splat(&rhs.0);
                    (splatted, Type::I64x4)
                } else {
                    self.compile_conversion(rhs, &lhs.1)?
                };
                let temp = self.fresh_temp();
                match op.as_str() {
                    "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" | "<<" | ">>" | ">>>" => {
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
                            ">>>" => "lshr",
                            _ => unreachable!(),
                        };
                        let llvm = llvm_type(&lhs.1)?;
                        let rhs_operand = if matches!(op.as_str(), "<<" | ">>" | ">>>") {
                            let masked = self.fresh_temp();
                            if lhs.1 == Type::I64x4 {
                                self.emit(format!(
                                    "{masked} = and <4 x i64> {}, <i64 63, i64 63, i64 63, i64 63>",
                                    rhs.0
                                ));
                            } else {
                                let mask = if lhs.1 == Type::I64 { 63 } else { 31 };
                                self.emit(format!("{masked} = and {llvm} {}, {mask}", rhs.0));
                            }
                            masked
                        } else {
                            rhs.0
                        };
                        self.emit(format!(
                            "{temp} = {instruction} {llvm} {}, {rhs_operand}",
                            lhs.0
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
                match name.as_str() {
                    "i64x4_splat" => {
                        let val = self.compile_expr(&args[0])?;
                        let res = self.emit_i64x4_splat(&val.0);
                        return Ok((res, Type::I64x4));
                    }
                    "i64x4_new" => {
                        let a0 = self.compile_expr(&args[0])?;
                        let a1 = self.compile_expr(&args[1])?;
                        let a2 = self.compile_expr(&args[2])?;
                        let a3 = self.compile_expr(&args[3])?;
                        let t0 = self.fresh_temp();
                        let t1 = self.fresh_temp();
                        let t2 = self.fresh_temp();
                        let t3 = self.fresh_temp();
                        self.emit(format!("{t0} = insertelement <4 x i64> undef, i64 {}, i32 0", a0.0));
                        self.emit(format!("{t1} = insertelement <4 x i64> {t0}, i64 {}, i32 1", a1.0));
                        self.emit(format!("{t2} = insertelement <4 x i64> {t1}, i64 {}, i32 2", a2.0));
                        self.emit(format!("{t3} = insertelement <4 x i64> {t2}, i64 {}, i32 3", a3.0));
                        return Ok((t3, Type::I64x4));
                    }
                    "i64x4_load" => {
                        let arr = self.compile_expr(&args[0])?;
                        let idx = self.compile_expr(&args[1])?;
                        let expr_key = expr as *const Expr as usize;
                        let wide = if self.unchecked_exprs.contains(&expr_key) {
                            let w = self.fresh_temp();
                            self.emit(format!("{w} = sext i32 {} to i64", idx.0));
                            w
                        } else {
                            self.compile_array_range_bounds_check(&arr.0, &idx.0, 4)?
                        };
                        let scaled = self.fresh_temp();
                        let offset = self.fresh_temp();
                        let byteptr = self.fresh_temp();
                        let casted = self.fresh_temp();
                        let res = self.fresh_temp();
                        self.emit(format!("{scaled} = mul i64 {wide}, 8"));
                        self.emit(format!("{offset} = add i64 {scaled}, 8"));
                        self.emit(format!("{byteptr} = getelementptr i8, i8* {}, i64 {offset}", arr.0));
                        self.emit(format!("{casted} = bitcast i8* {byteptr} to <4 x i64>*"));
                        self.emit(format!("{res} = load <4 x i64>, <4 x i64>* {casted}, align 8"));
                        return Ok((res, Type::I64x4));
                    }
                    "i64x4_store" => {
                        let arr = self.compile_expr(&args[0])?;
                        let idx = self.compile_expr(&args[1])?;
                        let val = self.compile_expr(&args[2])?;
                        let expr_key = expr as *const Expr as usize;
                        let wide = if self.unchecked_exprs.contains(&expr_key) {
                            let w = self.fresh_temp();
                            self.emit(format!("{w} = sext i32 {} to i64", idx.0));
                            w
                        } else {
                            self.compile_array_range_bounds_check(&arr.0, &idx.0, 4)?
                        };
                        let scaled = self.fresh_temp();
                        let offset = self.fresh_temp();
                        let byteptr = self.fresh_temp();
                        let casted = self.fresh_temp();
                        self.emit(format!("{scaled} = mul i64 {wide}, 8"));
                        self.emit(format!("{offset} = add i64 {scaled}, 8"));
                        self.emit(format!("{byteptr} = getelementptr i8, i8* {}, i64 {offset}", arr.0));
                        self.emit(format!("{casted} = bitcast i8* {byteptr} to <4 x i64>*"));
                        self.emit(format!("store <4 x i64> {}, <4 x i64>* {casted}, align 8", val.0));
                        return Ok(("void".to_string(), Type::Unit));
                    }
                    "i64x4_extract" => {
                        let vec = self.compile_expr(&args[0])?;
                        let Expr::IntLit(lane) = args[1] else {
                            return err("i64x4_extract lane must be a constant integer in 0..=3");
                        };
                        let res = self.fresh_temp();
                        self.emit(format!("{res} = extractelement <4 x i64> {}, i32 {lane}", vec.0));
                        return Ok((res, Type::I64));
                    }
                    "i64x4_replace" => {
                        let vec = self.compile_expr(&args[0])?;
                        let Expr::IntLit(lane) = args[1] else {
                            return err("i64x4_replace lane must be a constant integer in 0..=3");
                        };
                        let val = self.compile_expr(&args[2])?;
                        let res = self.fresh_temp();
                        self.emit(format!("{res} = insertelement <4 x i64> {}, i64 {}, i32 {lane}", vec.0, val.0));
                        return Ok((res, Type::I64x4));
                    }
                    "i64x4_shuffle" => {
                        let a = self.compile_expr(&args[0])?;
                        let b = self.compile_expr(&args[1])?;
                        let mut lanes = [0i32; 4];
                        for i in 0..4 {
                            let Expr::IntLit(lane) = args[i + 2] else {
                                return err("i64x4_shuffle lanes must be constant integers in 0..=7");
                            };
                            lanes[i] = lane;
                        }
                        let res = self.fresh_temp();
                        self.emit(format!(
                            "{res} = shufflevector <4 x i64> {}, <4 x i64> {}, <4 x i32> <i32 {}, i32 {}, i32 {}, i32 {}>",
                            a.0, b.0, lanes[0], lanes[1], lanes[2], lanes[3]
                        ));
                        return Ok((res, Type::I64x4));
                    }
                    "i64x4_select" => {
                        let mask = self.compile_expr(&args[0])?;
                        let a = self.compile_expr(&args[1])?;
                        let b = self.compile_expr(&args[2])?;
                        let not_mask = self.fresh_temp();
                        let t1 = self.fresh_temp();
                        let t2 = self.fresh_temp();
                        let res = self.fresh_temp();
                        self.emit(format!(
                            "{not_mask} = xor <4 x i64> {}, <i64 -1, i64 -1, i64 -1, i64 -1>",
                            mask.0
                        ));
                        self.emit(format!("{t1} = and <4 x i64> {}, {}", mask.0, a.0));
                        self.emit(format!("{t2} = and <4 x i64> {not_mask}, {}", b.0));
                        self.emit(format!("{res} = or <4 x i64> {t1}, {t2}"));
                        return Ok((res, Type::I64x4));
                    }
                    "i64x4_signmask" => {
                        let vec = self.compile_expr(&args[0])?;
                        let cmp = self.fresh_temp();
                        let bits = self.fresh_temp();
                        let res = self.fresh_temp();
                        self.emit(format!("{cmp} = icmp slt <4 x i64> {}, zeroinitializer", vec.0));
                        self.emit(format!("{bits} = bitcast <4 x i1> {cmp} to i4"));
                        self.emit(format!("{res} = zext i4 {bits} to i32"));
                        return Ok((res, Type::I32));
                    }
                    "tuple" => {
                        let tuple = self.compile_composite_allocation(args.len())?;
                        let mut types = Vec::new();
                        for (index, arg) in args.iter().enumerate() {
                            let value = self.compile_expr(arg)?;
                            types.push(value.1.clone());
                            self.compile_composite_store(&tuple, index, &value.1, &value.0)?;
                        }
                        return Ok((tuple, Type::Tuple(types)));
                    }
                    "array" => {
                        if args.len() != 2 {
                            return err("array expects two arguments");
                        }
                        let len_value = self.compile_expr(&args[0])?;
                        let len_value = self.compile_conversion(len_value, &Type::I32)?;
                        let zero_initial = matches!(
                            &args[1],
                            Expr::IntLit(0) | Expr::I64Lit(0) | Expr::BoolLit(false)
                        );
                        let initial = self.compile_expr(&args[1])?;
                        let element = initial.1.clone();
                        let stride = element_stride(&element)?;
                        let nonnegative = self.fresh_temp();
                        let valid_label = self.fresh_label("array.alloc.valid");
                        let invalid_label = self.fresh_label("array.alloc.invalid");
                        self.emit(format!(
                            "{nonnegative} = icmp sge i32 {}, 0",
                            len_value.0
                        ));
                        self.emit(format!(
                            "br i1 {nonnegative}, label %{valid_label}, label %{invalid_label}"
                        ));
                        self.terminated = true;
                        self.emit_label(&invalid_label);
                        self.emit("call void @abort()");
                        self.emit("unreachable");
                        self.terminated = true;

                        self.emit_label(&valid_label);
                        let lenwide = self.fresh_temp();
                        let bytes = self.fresh_temp();
                        let size = self.fresh_temp();
                        let raw = self.fresh_temp();
                        let lenptr = self.fresh_temp();
                        self.emit(format!("{lenwide} = zext i32 {} to i64", len_value.0));
                        self.emit(format!("{bytes} = mul i64 {lenwide}, {stride}"));
                        self.emit(format!("{size} = add i64 {bytes}, 8"));
                        self.emit(format!("{raw} = call noalias i8* @heme_rt_malloc(i64 {size})"));
                        self.emit(format!("{lenptr} = bitcast i8* {raw} to i64*"));
                        self.emit(format!("store i64 {lenwide}, i64* {lenptr}"));
                        if !zero_initial {
                            let cond_label = self.fresh_label("array.init.cond");
                            let body_label = self.fresh_label("array.init.body");
                            let end_label = self.fresh_label("array.init.end");
                            self.emit(format!("br label %{cond_label}"));
                            self.terminated = true;

                            self.emit_label(&cond_label);
                            let index = self.fresh_temp();
                            let done = self.fresh_temp();
                            let next = self.fresh_temp();
                            self.emit(format!(
                                "{index} = phi i64 [ 0, %{valid_label} ], [ {next}, %{body_label} ]"
                            ));
                            self.emit(format!("{done} = icmp uge i64 {index}, {lenwide}"));
                            self.emit(format!(
                                "br i1 {done}, label %{end_label}, label %{body_label}"
                            ));
                            self.terminated = true;

                            self.emit_label(&body_label);
                            self.compile_array_store(&raw, &index, &element, &initial.0)?;
                            self.emit(format!("{next} = add i64 {index}, 1"));
                            self.emit(format!("br label %{cond_label}"));
                            self.terminated = true;

                            self.emit_label(&end_label);
                        }
                        return Ok((raw, Type::MutSlice(Box::new(element))));
                    }
                    "byte_string" => {
                        if args.len() != 1 {
                            return err("byte_string expects one argument");
                        }
                        let value = self.compile_expr(&args[0])?;
                        let value = self.compile_conversion(value, &Type::I32)?;
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i8* @heme_rt_byte_string(i32 {})",
                            value.0
                        ));
                        return Ok((temp, Type::Str));
                    }
                    "bytepack" => {
                        if args.len() != 1 {
                            return err("bytepack expects one argument");
                        }
                        let value = self.compile_expr(&args[0])?;
                        if array_element_type(&value.1) != Some(Type::I32) {
                            return err("bytepack expects an i32 array or slice");
                        }
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i8* @heme_rt_bytepack(i8* {})",
                            value.0
                        ));
                        return Ok((temp, Type::Str));
                    }
                    "read_file" => {
                        if args.len() != 1 {
                            return err("read_file expects one argument");
                        }
                        let value = self.compile_expr(&args[0])?;
                        if value.1 != Type::Str {
                            return err("read_file expects a string path");
                        }
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i8* @heme_rt_read_file(i8* {})",
                            value.0
                        ));
                        return Ok((temp, Type::Str));
                    }
                    "write_file" => {
                        if args.len() != 2 {
                            return err("write_file expects two arguments");
                        }
                        let path = self.compile_expr(&args[0])?;
                        let data = self.compile_expr(&args[1])?;
                        if path.1 != Type::Str || data.1 != Type::Str {
                            return err("write_file expects string path and data");
                        }
                        self.emit(format!(
                            "call void @heme_rt_write_file(i8* {}, i8* {})",
                            path.0, data.0
                        ));
                        return Ok(("void".to_string(), Type::Unit));
                    }
                    "len" => {
                        if args.len() != 1 {
                            return err("len expects one argument");
                        }
                        let value = self.compile_expr(&args[0])?;
                        if value.1 == Type::Str {
                            let ptr = self.fresh_temp();
                            let temp = self.fresh_temp();
                            self.emit(format!("{ptr} = bitcast i8* {} to i32*", value.0));
                            self.emit(format!("{temp} = load i32, i32* {ptr}"));
                            return Ok((temp, Type::I32));
                        }
                        if array_element_type(&value.1).is_some() {
                            let ptr = self.fresh_temp();
                            let wide = self.fresh_temp();
                            let temp = self.fresh_temp();
                            self.emit(format!("{ptr} = bitcast i8* {} to i64*", value.0));
                            self.emit(format!("{wide} = load i64, i64* {ptr}"));
                            self.emit(format!("{temp} = trunc i64 {wide} to i32"));
                            return Ok((temp, Type::I32));
                        }
                        return err("llvm backend len requires a string or array");
                    }
                    "arg_count" => {
                        if !args.is_empty() {
                            return err("arg_count expects no arguments");
                        }
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i32 @heme_rt_arg_count()"));
                        return Ok((temp, Type::I32));
                    }
                    "arg" => {
                        if args.len() != 1 {
                            return err("arg expects one argument");
                        }
                        let value = self.compile_expr(&args[0])?;
                        let value = self.compile_conversion(value, &Type::I32)?;
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i8* @heme_rt_arg(i32 {})", value.0));
                        return Ok((temp, Type::Str));
                    }
                    "print" => {
                        if args.len() != 1 {
                            return err("print expects one argument");
                        }
                        let value = self.compile_expr(&args[0])?;
                        if value.1 != Type::Str {
                            return err("print expects a string");
                        }
                        self.emit(format!("call void @heme_rt_print(i8* {})", value.0));
                        return Ok(("void".to_string(), Type::Unit));
                    }
                    "concat" => {
                        if args.len() != 2 {
                            return err("concat expects two arguments");
                        }
                        let left = self.compile_expr(&args[0])?;
                        let right = self.compile_expr(&args[1])?;
                        if left.1 != Type::Str || right.1 != Type::Str {
                            return err("concat expects strings");
                        }
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i8* @heme_rt_concat(i8* {}, i8* {})",
                            left.0, right.0
                        ));
                        return Ok((temp, Type::Str));
                    }
                    "substring" => {
                        if args.len() != 3 {
                            return err("substring expects three arguments");
                        }
                        let text = self.compile_expr(&args[0])?;
                        let start = self.compile_expr(&args[1])?;
                        let start = self.compile_conversion(start, &Type::I32)?;
                        let len = self.compile_expr(&args[2])?;
                        let len = self.compile_conversion(len, &Type::I32)?;
                        if text.1 != Type::Str {
                            return err("substring expects a string");
                        }
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i8* @heme_rt_substring(i8* {}, i32 {}, i32 {})",
                            text.0, start.0, len.0
                        ));
                        return Ok((temp, Type::Str));
                    }
                    _ => {}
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
                let symbol = if let Some((self_name, target_symbol)) = &self.self_call_target {
                    if name == self_name {
                        target_symbol.clone()
                    } else if name == "main" {
                        "heme_user_main".to_string()
                    } else {
                        format!("heme_{name}")
                    }
                } else if name == "main" {
                    "heme_user_main".to_string()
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
            Expr::Index(target, index) => {
                let target_value = self.compile_expr(target)?;
                let index_value = self.compile_expr(index)?;
                let index_value = self.compile_conversion(index_value, &Type::I32)?;
                if let Some(element) = array_element_type(&target_value.1) {
                    let expr_key = expr as *const Expr as usize;
                    let wide = if self.unchecked_exprs.contains(&expr_key) {
                        let w = self.fresh_temp();
                        self.emit(format!("{w} = sext i32 {} to i64", index_value.0));
                        w
                    } else {
                        self.compile_array_bounds_check(&target_value.0, &index_value.0)?
                    };
                    return self.compile_array_load(&target_value.0, &wide, &element);
                }
                if target_value.1 != Type::Str {
                    return err("llvm backend indexing requires a string or array");
                }
                let lenptr = self.fresh_temp();
                let len = self.fresh_temp();
                let nonnegative = self.fresh_temp();
                let inrange = self.fresh_temp();
                let validindex = self.fresh_temp();
                let valid_label = self.fresh_label("index.valid");
                let invalid_label = self.fresh_label("index.invalid");
                self.emit(format!("{lenptr} = bitcast i8* {} to i32*", target_value.0));
                self.emit(format!("{len} = load i32, i32* {lenptr}"));
                self.emit(format!("{nonnegative} = icmp sge i32 {}, 0", index_value.0));
                self.emit(format!("{inrange} = icmp slt i32 {}, {len}", index_value.0));
                self.emit(format!("{validindex} = and i1 {nonnegative}, {inrange}"));
                self.emit(format!(
                    "br i1 {validindex}, label %{valid_label}, label %{invalid_label}"
                ));
                self.terminated = true;
                self.emit_label(&invalid_label);
                self.emit("call void @abort()");
                self.emit("unreachable");
                self.terminated = true;
                self.emit_label(&valid_label);
                let wide = self.fresh_temp();
                let offset = self.fresh_temp();
                let ptr = self.fresh_temp();
                let byte = self.fresh_temp();
                let temp = self.fresh_temp();
                self.emit(format!("{wide} = sext i32 {} to i64", index_value.0));
                self.emit(format!("{offset} = add i64 {wide}, 4"));
                self.emit(format!(
                    "{ptr} = getelementptr i8, i8* {}, i64 {offset}",
                    target_value.0
                ));
                self.emit(format!("{byte} = load i8, i8* {ptr}"));
                self.emit(format!("{temp} = zext i8 {byte} to i32"));
                Ok((temp, Type::I32))
            }
            Expr::ArrayLit(items) => {
                let Some(first) = items.first() else {
                    return err("llvm backend cannot compile empty array literals");
                };
                let element = self.infer_expr(first)?;
                let array = self.compile_array_allocation(items.len() as u64, &element)?;
                for (index, item) in items.iter().enumerate() {
                    let value = self.compile_expr(item)?;
                    let value = self.compile_conversion(value, &element)?;
                    self.compile_array_store(&array, &index.to_string(), &element, &value.0)?;
                }
                Ok((array, Type::Array(Box::new(element), items.len())))
            }
            Expr::TupleIndex(tuple, field) => {
                let tuple_value = self.compile_expr(tuple)?;
                let Type::Tuple(items) = tuple_value.1.clone() else {
                    return err("llvm tuple access requires a tuple");
                };
                let Some(element) = items.get(*field).cloned() else {
                    return err(format!("llvm tuple field .{field} is out of range"));
                };
                self.compile_composite_load(&tuple_value.0, *field, &element)
            }
            Expr::RecordLit(fields) => {
                let mut evaluated = Vec::new();
                for (name, value) in fields {
                    let compiled = self.compile_expr(value)?;
                    evaluated.push((name.clone(), compiled));
                }
                evaluated.sort_by(|a, b| a.0.cmp(&b.0));
                let record = self.compile_composite_allocation(evaluated.len())?;
                let mut typed = Vec::new();
                for (index, (name, value)) in evaluated.iter().enumerate() {
                    typed.push((name.clone(), value.1.clone()));
                    self.compile_composite_store(&record, index, &value.1, &value.0)?;
                }
                Ok((record, Type::Record(typed)))
            }
            Expr::Field(record, field) => {
                let record_value = self.compile_expr(record)?;
                let Type::Record(fields) = record_value.1.clone() else {
                    return err("llvm field access requires a record");
                };
                let Some((index, (_, element))) = fields
                    .iter()
                    .enumerate()
                    .find(|(_, (name, _))| name == field)
                else {
                    return err(format!("llvm record has no field {field}"));
                };
                self.compile_composite_load(&record_value.0, index, element)
            }
            Expr::EnumConstruct { enum_name, variant, payload } => {
                let Some(declaration) = self.enums.get(enum_name).cloned() else {
                    return err(format!("llvm backend unknown enum {enum_name}"));
                };
                let Some(tag) = declaration.variants.iter().position(|item| item.name == *variant) else {
                    return err(format!("llvm backend unknown variant {enum_name}::{variant}"));
                };
                let object = self.compile_composite_allocation(2)?;
                self.compile_composite_store(&object, 0, &Type::I32, &tag.to_string())?;
                if let (Some(payload_type), Some(payload_expr)) = (
                    declaration.variants[tag].payload.clone(),
                    payload.as_ref(),
                ) {
                    let value = self.compile_expr(payload_expr)?;
                    let value = self.compile_conversion(value, &payload_type)?;
                    self.compile_composite_store(&object, 1, &payload_type, &value.0)?;
                }
                Ok((object, Type::Enum(enum_name.clone())))
            }
            Expr::Match(scrutinee, arms) => self.compile_match_expr(scrutinee, arms),
            Expr::Borrow { target, .. } => self.compile_expr(target),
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
                    if self.tail_rec.is_some() {
                        self.compile_tail_expr(expr)?;
                    } else {
                        let value = self.compile_expr(expr)?;
                        let llvm = llvm_type(&value.1)?;
                        self.emit(format!("ret {llvm} {}", value.0));
                        self.terminated = true;
                    }
                }
                Stmt::While { cond, body } => self.compile_while(cond, body)?,
                Stmt::IndexAssign { array, index, expr } => {
                    let array_value = self.compile_expr(array)?;
                    let Some(element) = array_element_type(&array_value.1) else {
                        return err("llvm backend index assignment requires an array");
                    };
                    let index_value = self.compile_expr(index)?;
                    let index_value = self.compile_conversion(index_value, &Type::I32)?;
                    let value = self.compile_expr(expr)?;
                    let value = self.compile_conversion(value, &element)?;
                    let stmt_key = stmt as *const Stmt as usize;
                    let wide = if self.unchecked_stmts.contains(&stmt_key) {
                        let w = self.fresh_temp();
                        self.emit(format!("{w} = sext i32 {} to i64", index_value.0));
                        w
                    } else {
                        self.compile_array_bounds_check(&array_value.0, &index_value.0)?
                    };
                    self.compile_array_store(&array_value.0, &wide, &element, &value.0)?;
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

    fn compile_tail_block(&mut self, block: &Block) -> Result<()> {
        self.scopes.push(HashMap::new());
        for stmt in block {
            if self.terminated {
                self.scopes.pop();
                return err(
                    "llvm backend does not yet support unreachable statements after terminating control flow",
                );
            }
            match stmt {
                Stmt::FinalExpr(expr) => {
                    self.compile_tail_expr(expr)?;
                }
                Stmt::Return(expr) => {
                    self.compile_tail_expr(expr)?;
                }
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
                Stmt::While { cond, body } => self.compile_while(cond, body)?,
                Stmt::IndexAssign { array, index, expr } => {
                    let array_value = self.compile_expr(array)?;
                    let Some(element) = array_element_type(&array_value.1) else {
                        return err("llvm backend index assignment requires an array");
                    };
                    let index_value = self.compile_expr(index)?;
                    let index_value = self.compile_conversion(index_value, &Type::I32)?;
                    let value = self.compile_expr(expr)?;
                    let value = self.compile_conversion(value, &element)?;
                    let stmt_key = stmt as *const Stmt as usize;
                    let wide = if self.unchecked_stmts.contains(&stmt_key) {
                        let w = self.fresh_temp();
                        self.emit(format!("{w} = sext i32 {} to i64", index_value.0));
                        w
                    } else {
                        self.compile_array_bounds_check(&array_value.0, &index_value.0)?
                    };
                    self.compile_array_store(&array_value.0, &wide, &element, &value.0)?;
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
        Ok(())
    }

    fn compile_tail_expr(&mut self, expr: &Expr) -> Result<()> {
        let Some(tail_ctx) = self.tail_rec.as_ref() else {
            return err("compile_tail_expr called without tail recursion context");
        };
        let fn_name = tail_ctx.fn_name.clone();
        let return_type = tail_ctx.return_type.clone();
        let param_slots = tail_ctx.param_slots.clone();
        let loop_label = tail_ctx.loop_label.clone();

        match expr {
            Expr::Call(name, args) if name == &fn_name && args.len() == param_slots.len() => {
                let mut evaluated = Vec::with_capacity(args.len());
                for (arg, (_, param_type)) in args.iter().zip(param_slots.iter()) {
                    let value = self.compile_expr(arg)?;
                    let value = self.compile_conversion(value, param_type)?;
                    evaluated.push((llvm_type(param_type)?, value.0));
                }
                for ((slot_ptr, _), (llvm, val)) in param_slots.iter().zip(evaluated.into_iter()) {
                    self.emit(format!("store {llvm} {val}, {llvm}* {slot_ptr}"));
                }
                self.emit(format!("br label %{loop_label}"));
                self.terminated = true;
                Ok(())
            }
            Expr::If(cond, then_block, else_block) => {
                let cond_value = self.compile_expr(cond)?;
                let cond_value = self.compile_conversion(cond_value, &Type::Bool)?;
                let then_label = self.fresh_label("tail.if.then");
                let else_label = self.fresh_label("tail.if.else");
                self.emit(format!(
                    "br i1 {}, label %{then_label}, label %{else_label}",
                    cond_value.0
                ));

                self.emit_label(&then_label);
                self.compile_tail_block(then_block)?;
                if !self.terminated {
                    if return_type == Type::Unit {
                        self.emit("ret void");
                        self.terminated = true;
                    } else {
                        return err("llvm tail if then-branch has no final value");
                    }
                }

                self.emit_label(&else_label);
                self.compile_tail_block(else_block)?;
                if !self.terminated {
                    if return_type == Type::Unit {
                        self.emit("ret void");
                        self.terminated = true;
                    } else {
                        return err("llvm tail if else-branch has no final value");
                    }
                }
                self.terminated = true;
                Ok(())
            }
            _ => {
                let value = self.compile_expr(expr)?;
                if return_type == Type::Unit {
                    self.emit("ret void");
                } else {
                    let value = self.compile_conversion(value, &return_type)?;
                    let llvm = llvm_type(&return_type)?;
                    self.emit(format!("ret {llvm} {}", value.0));
                }
                self.terminated = true;
                Ok(())
            }
        }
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
        let result_ptr = if result_type == Type::Unit || result_type == Type::Never {
            None
        } else {
            Some(self.fresh_alloca(&result_type)?)
        };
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
            if let Some(result_ptr) = &result_ptr {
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
            }
            self.emit(format!("br label %{merge_label}"));
            self.terminated = true;
        }

        self.emit_label(&else_label);
        let else_result = self.compile_block(else_block)?;
        if !self.terminated {
            if let Some(result_ptr) = &result_ptr {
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
            }
            self.emit(format!("br label %{merge_label}"));
            self.terminated = true;
        }

        self.emit_label(&merge_label);
        if let Some(result_ptr) = result_ptr {
            let temp = self.fresh_temp();
            let llvm = llvm_type(&result_type)?;
            self.emit(format!("{temp} = load {llvm}, {llvm}* {result_ptr}"));
            Ok((temp, result_type))
        } else {
            Ok(("void".to_string(), result_type))
        }
    }

    fn compile_match_expr(
        &mut self,
        scrutinee: &Expr,
        arms: &[crate::compiler::MatchArm],
    ) -> Result<(String, Type)> {
        let scrutinee_value = self.compile_expr(scrutinee)?;
        let Type::Enum(enum_name) = scrutinee_value.1.clone() else {
            return err("llvm match scrutinee must be an enum");
        };
        let Some(declaration) = self.enums.get(&enum_name).cloned() else {
            return err(format!("llvm backend unknown enum {enum_name}"));
        };
        let result_type = self.infer_expr(&Expr::Match(
            Box::new(scrutinee.clone()),
            arms.to_vec(),
        ))?;
        let result_ptr = if result_type == Type::Unit || result_type == Type::Never {
            None
        } else {
            Some(self.fresh_alloca(&result_type)?)
        };
        let merge_label = self.fresh_label("match.end");
        let tagptr = self.fresh_temp();
        let tag = self.fresh_temp();
        self.emit(format!("{tagptr} = bitcast i8* {} to i32*", scrutinee_value.0));
        self.emit(format!("{tag} = load i32, i32* {tagptr}"));

        let mut next_labels = Vec::new();
        for _ in arms {
            next_labels.push(self.fresh_label("match.next"));
        }
        for (arm_index, arm) in arms.iter().enumerate() {
            let Some(tag_value) = declaration
                .variants
                .iter()
                .position(|item| item.name == arm.variant)
            else {
                return err(format!(
                    "llvm backend unknown variant {}::{}",
                    arm.enum_name, arm.variant
                ));
            };
            let arm_label = self.fresh_label("match.arm");
            let next_label = next_labels[arm_index].clone();
            let matches = self.fresh_temp();
            self.emit(format!("{matches} = icmp eq i32 {tag}, {tag_value}"));
            self.emit(format!(
                "br i1 {matches}, label %{arm_label}, label %{next_label}"
            ));
            self.terminated = true;

            self.emit_label(&arm_label);
            self.scopes.push(HashMap::new());
            if let (Some(variant), Some(binding)) = (
                declaration.variants.iter().find(|item| item.name == arm.variant),
                &arm.binding,
            ) {
                if let Some(payload_type) = &variant.payload {
                    let payload = self.compile_composite_load(
                        &scrutinee_value.0,
                        1,
                        payload_type,
                    )?;
                    let ptr = self.fresh_alloca(payload_type)?;
                    let llvm = llvm_type(payload_type)?;
                    self.emit(format!("store {llvm} {}, {llvm}* {ptr}", payload.0));
                    self.scopes.last_mut().unwrap().insert(
                        binding.clone(),
                        Binding {
                            ptr,
                            typ: payload_type.clone(),
                        },
                    );
                }
            }
            let arm_result = self.compile_block(&arm.body)?;
            self.scopes.pop();
            if !self.terminated {
                if let Some(result_ptr) = &result_ptr {
                    if let Some((value, typ)) = arm_result {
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
                }
                self.emit(format!("br label %{merge_label}"));
                self.terminated = true;
            }

            self.emit_label(&next_label);
        }
        self.emit("unreachable");
        self.terminated = true;
        self.emit_label(&merge_label);
        if let Some(result_ptr) = result_ptr {
            let temp = self.fresh_temp();
            let llvm = llvm_type(&result_type)?;
            self.emit(format!("{temp} = load {llvm}, {llvm}* {result_ptr}"));
            Ok((temp, result_type))
        } else {
            Ok(("void".to_string(), result_type))
        }
    }

    fn try_compile_unrolled_affine_while(
        &mut self,
        cond: &Expr,
        body: &Block,
        remainder_cond_label: &str,
    ) -> Result<bool> {
        let Expr::Binary(op, left, right) = cond else {
            return Ok(false);
        };
        if op != "<" {
            return Ok(false);
        }
        let Expr::Var(counter) = left.as_ref() else {
            return Ok(false);
        };
        let counter_binding = self.lookup(counter)?;
        if counter_binding.typ != Type::I32 {
            return Ok(false);
        }
        enum LoopLimit {
            Var(String, String),
            Const(i32),
        }
        let limit = match right.as_ref() {
            Expr::Var(limit_name) => {
                if limit_name == counter {
                    return Ok(false);
                }
                let limit_binding = self.lookup(limit_name)?;
                if limit_binding.typ != Type::I32 {
                    return Ok(false);
                }
                LoopLimit::Var(limit_name.clone(), limit_binding.ptr)
            }
            _ => match match_i32_const(right) {
                Some(value) => LoopLimit::Const(value),
                None => return Ok(false),
            },
        };

        if body.len() < 2 || body.len() > 12 {
            return Ok(false);
        }
        let last = &body[body.len() - 1];
        let Stmt::Assign {
            name: last_name,
            expr: last_expr,
        } = last
        else {
            return Ok(false);
        };
        if last_name != counter || !match_increment_by_one(last_expr, counter) {
            return Ok(false);
        }

        let inner = &body[..body.len() - 1];
        for stmt in inner {
            let Stmt::Assign { name, expr } = stmt else {
                return Ok(false);
            };
            if name == counter || !expr_is_pure_scalar_no_trap(expr) {
                return Ok(false);
            }
            if let LoopLimit::Var(limit_name, _) = &limit {
                if name == limit_name {
                    return Ok(false);
                }
            }
        }

        const UNROLL: usize = 8;
        struct AffineRecurrence {
            stmt_index: usize,
            ptr: String,
            coeffs: [(i32, i32); UNROLL],
        }
        let mut recurrences = Vec::new();
        for (idx, stmt) in inner.iter().enumerate() {
            let Stmt::Assign { name, expr } = stmt else {
                continue;
            };
            let binding = self.lookup(name)?;
            if binding.typ != Type::I32 {
                continue;
            }
            let Some((a, b)) = match_affine_i32_step(expr, name) else {
                continue;
            };
            let used_before = inner[..idx].iter().any(|prev| {
                let Stmt::Assign {
                    name: prev_name,
                    expr: prev_expr,
                } = prev
                else {
                    return true;
                };
                prev_name == name || expr_reads_var(prev_expr, name)
            });
            let written_after = inner[idx + 1..].iter().any(|next| {
                matches!(next, Stmt::Assign { name: next_name, .. } if next_name == name)
            });
            if used_before || written_after {
                continue;
            }
            let mut coeffs = [(0i32, 0i32); UNROLL];
            let mut ak = a;
            let mut bk = b;
            for slot in &mut coeffs {
                *slot = (ak, bk);
                ak = ak.wrapping_mul(a);
                bk = bk.wrapping_mul(a).wrapping_add(b);
            }
            recurrences.push(AffineRecurrence {
                stmt_index: idx,
                ptr: binding.ptr,
                coeffs,
            });
        }
        if recurrences.is_empty() {
            return Ok(false);
        }

        let counter_read_in_inner = inner.iter().enumerate().any(|(idx, stmt)| {
            if recurrences.iter().any(|r| r.stmt_index == idx) {
                return false;
            }
            matches!(stmt, Stmt::Assign { expr, .. } if expr_reads_var(expr, counter))
        });

        let limit_val = match &limit {
            LoopLimit::Var(_, ptr) => {
                let temp = self.fresh_temp();
                self.emit(format!("{temp} = load i32, i32* {ptr}"));
                temp
            }
            LoopLimit::Const(value) => value.to_string(),
        };
        let i_init = self.fresh_temp();
        let i_init64 = self.fresh_temp();
        let limit64 = self.fresh_temp();
        let limit_m = self.fresh_temp();
        self.emit(format!("{i_init} = load i32, i32* {}", counter_binding.ptr));
        self.emit(format!("{i_init64} = sext i32 {i_init} to i64"));
        self.emit(format!("{limit64} = sext i32 {limit_val} to i64"));
        self.emit(format!("{limit_m} = sub nsw i64 {limit64}, {UNROLL}"));

        let entry_check = self.fresh_temp();
        let unroll_body = self.fresh_label("while.unroll.body");
        let unroll_exit = self.fresh_label("while.unroll.exit");
        self.emit(format!("{entry_check} = icmp sle i64 {i_init64}, {limit_m}"));
        let preheader_label = self.fresh_label("while.unroll.pre");
        self.emit(format!(
            "br i1 {entry_check}, label %{preheader_label}, label %{remainder_cond_label}"
        ));
        self.terminated = true;

        self.emit_label(&preheader_label);
        self.emit(format!("br label %{unroll_body}"));
        self.terminated = true;

        self.emit_label(&unroll_body);
        let i64_phi = self.fresh_temp();
        let i64_next = self.fresh_temp();
        self.emit(format!(
            "{i64_phi} = phi i64 [ {i_init64}, %{preheader_label} ], [ {i64_next}, %{unroll_body} ]"
        ));

        let mut step_values: Vec<(usize, String, Vec<String>)> =
            Vec::with_capacity(recurrences.len());
        for rec in &recurrences {
            let x0 = self.fresh_temp();
            self.emit(format!("{x0} = load i32, i32* {}", rec.ptr));
            let mut vals = Vec::with_capacity(UNROLL);
            for (ak, bk) in &rec.coeffs {
                let prod = self.fresh_temp();
                self.emit(format!("{prod} = mul i32 {x0}, {ak}"));
                if *bk == 0 {
                    vals.push(prod);
                } else {
                    let sum = self.fresh_temp();
                    self.emit(format!("{sum} = add i32 {prod}, {bk}"));
                    vals.push(sum);
                }
            }
            step_values.push((rec.stmt_index, rec.ptr.clone(), vals));
        }

        let i32_base = if counter_read_in_inner {
            let t = self.fresh_temp();
            self.emit(format!("{t} = trunc i64 {i64_phi} to i32"));
            Some(t)
        } else {
            None
        };

        for step in 0..UNROLL {
            if let Some(base) = &i32_base {
                let ik = if step == 0 {
                    base.clone()
                } else {
                    let t = self.fresh_temp();
                    self.emit(format!("{t} = add i32 {base}, {step}"));
                    t
                };
                self.emit(format!("store i32 {ik}, i32* {}", counter_binding.ptr));
            }
            for (idx, stmt) in inner.iter().enumerate() {
                if let Some((_, ptr, vals)) = step_values.iter().find(|(sidx, _, _)| *sidx == idx) {
                    self.emit(format!("store i32 {}, i32* {ptr}", vals[step]));
                } else if let Stmt::Assign { name, expr } = stmt {
                    let binding = self.lookup(name)?;
                    let value = self.compile_expr(expr)?;
                    let value = self.compile_conversion(value, &binding.typ)?;
                    let llvm = llvm_type(&binding.typ)?;
                    self.emit(format!("store {llvm} {}, {llvm}* {}", value.0, binding.ptr));
                }
            }
        }

        self.emit(format!("{i64_next} = add nsw i64 {i64_phi}, {UNROLL}"));
        let cont = self.fresh_temp();
        self.emit(format!("{cont} = icmp sle i64 {i64_next}, {limit_m}"));
        self.emit(format!(
            "br i1 {cont}, label %{unroll_body}, label %{unroll_exit}"
        ));
        self.terminated = true;

        self.emit_label(&unroll_exit);
        let i_final = self.fresh_temp();
        self.emit(format!("{i_final} = trunc i64 {i64_next} to i32"));
        self.emit(format!("store i32 {i_final}, i32* {}", counter_binding.ptr));
        self.emit(format!("br label %{remainder_cond_label}"));
        self.terminated = true;
        Ok(true)
    }

    fn try_compile_range_versioned_while(&mut self, cond: &Expr, body: &Block) -> Result<bool> {
        let Expr::Binary(op, left, limit_expr) = cond else {
            return Ok(false);
        };
        let inclusive = match op.as_str() {
            "<" => false,
            "<=" => true,
            _ => return Ok(false),
        };
        let Expr::Var(iv) = left.as_ref() else {
            return Ok(false);
        };
        let iv_binding = match self.lookup(iv) {
            Ok(b) if b.typ == Type::I32 => b,
            _ => return Ok(false),
        };
        let Some(Stmt::Assign {
            name: step_name,
            expr: step_expr,
        }) = body.last()
        else {
            return Ok(false);
        };
        if step_name != iv || !match_iv_plus_one(step_expr, iv) {
            return Ok(false);
        }
        if block_has_top_level_continue(body)
            || block_assigns_or_shadows_var(&body[..body.len() - 1], iv)
        {
            return Ok(false);
        }

        let mut reassigned = HashSet::new();
        let mut mutated_arrays = HashSet::new();
        collect_loop_mutations(body, &mut reassigned, &mut mutated_arrays);

        if !expr_is_pure_scalar_no_trap(limit_expr)
            || expr_reads_any(limit_expr, &reassigned)
            || self.infer_expr(limit_expr).ok() != Some(Type::I32)
        {
            return Ok(false);
        }

        let mut direct_affine: std::collections::BTreeMap<String, DirectAffineGroup> =
            std::collections::BTreeMap::new();
        let mut direct_inv: Vec<DirectInvAccess<'_>> = Vec::new();
        let mut indirect_tables: std::collections::BTreeMap<
            (String, String),
            IndirectTableGroup<'_>,
        > = std::collections::BTreeMap::new();

        self.collect_range_version_accesses_block(
            body,
            iv,
            &reassigned,
            &mutated_arrays,
            &mut direct_affine,
            &mut direct_inv,
            &mut indirect_tables,
        );

        if !indirect_tables.is_empty() && self.mutations_may_include_i32_arrays(&mutated_arrays, &reassigned) {
            // Heme arrays and slices are reference-like: a copy under another local name
            // denotes the same backing store. The scan below therefore cannot prove that
            // an index array stays frozen merely because its own spelling is not mutated.
            // Keep direct affine versioning (it depends only on immutable lengths), but
            // fall back to checked indirect accesses whenever any possibly-i32 array
            // memory may be written in the loop.
            indirect_tables.clear();
        }

        if direct_affine.is_empty() && direct_inv.is_empty() && indirect_tables.is_empty() {
            return Ok(false);
        }

        let check_direct_label = self.fresh_label("rv.check.direct");
        let check_indirect_label = self.fresh_label("rv.check.indirect");
        let fast_cond_label = self.fresh_label("rv.fast.cond");
        let fast_body_label = self.fresh_label("rv.fast.body");
        let slow_cond_label = self.fresh_label("rv.slow.cond");
        let slow_body_label = self.fresh_label("rv.slow.body");
        let end_label = self.fresh_label("rv.end");

        let iv_init = self.fresh_temp();
        let iv_start = self.fresh_temp();
        self.emit(format!("{iv_init} = load i32, i32* {}", iv_binding.ptr));
        self.emit(format!("{iv_start} = sext i32 {iv_init} to i64"));

        let limit_val = self.compile_expr(limit_expr)?;
        let limit_val = self.compile_conversion(limit_val, &Type::I32)?;
        let limit_i64 = self.fresh_temp();
        self.emit(format!("{limit_i64} = sext i32 {} to i64", limit_val.0));
        let limit_excl = if inclusive {
            let t = self.fresh_temp();
            self.emit(format!("{t} = add i64 {limit_i64}, 1"));
            t
        } else {
            limit_i64.clone()
        };
        let last_iv = self.fresh_temp();
        self.emit(format!("{last_iv} = sub i64 {limit_excl}, 1"));

        let has_iters = self.fresh_temp();
        self.emit(format!("{has_iters} = icmp slt i64 {iv_start}, {limit_excl}"));
        self.emit(format!(
            "br i1 {has_iters}, label %{check_direct_label}, label %{end_label}"
        ));
        self.terminated = true;

        // Direct bounds checks (proven before any indirect scan reads idx_arr).
        self.emit_label(&check_direct_label);
        let mut direct_ok = if inclusive {
            let no_wrap = self.fresh_temp();
            self.emit(format!("{no_wrap} = icmp slt i64 {limit_i64}, 2147483647"));
            no_wrap
        } else {
            "true".to_string()
        };

        for (arr_name, grp) in &direct_affine {
            let arr_binding = self.lookup(arr_name)?;
            let arr_ptr = self.fresh_temp();
            let lenptr = self.fresh_temp();
            let arr_len = self.fresh_temp();
            self.emit(format!("{arr_ptr} = load i8*, i8** {}", arr_binding.ptr));
            self.emit(format!("{lenptr} = bitcast i8* {arr_ptr} to i64*"));
            self.emit(format!(
                "{arr_len} = load i64, i64* {lenptr}, !invariant.load !0"
            ));

            let lo = self.fresh_temp();
            let hi_idx = self.fresh_temp();
            let hi_end = self.fresh_temp();
            let c1 = self.fresh_temp();
            let c2 = self.fresh_temp();
            let c3 = self.fresh_temp();
            let c12 = self.fresh_temp();
            let c123 = self.fresh_temp();
            self.emit(format!("{lo} = add i64 {iv_start}, {}", grp.min_c));
            self.emit(format!("{hi_idx} = add i64 {last_iv}, {}", grp.max_c));
            self.emit(format!(
                "{hi_end} = add i64 {last_iv}, {}",
                grp.max_c_plus_w
            ));
            self.emit(format!("{c1} = icmp sge i64 {lo}, 0"));
            self.emit(format!("{c2} = icmp sle i64 {hi_idx}, 2147483647"));
            self.emit(format!("{c3} = icmp sle i64 {hi_end}, {arr_len}"));
            self.emit(format!("{c12} = and i1 {c1}, {c2}"));
            self.emit(format!("{c123} = and i1 {c12}, {c3}"));
            if direct_ok == "true" {
                direct_ok = c123;
            } else {
                let next_ok = self.fresh_temp();
                self.emit(format!("{next_ok} = and i1 {direct_ok}, {c123}"));
                direct_ok = next_ok;
            }
        }

        for inv in &direct_inv {
            let arr_binding = self.lookup(&inv.arr_name)?;
            let arr_ptr = self.fresh_temp();
            let lenptr = self.fresh_temp();
            let arr_len = self.fresh_temp();
            self.emit(format!("{arr_ptr} = load i8*, i8** {}", arr_binding.ptr));
            self.emit(format!("{lenptr} = bitcast i8* {arr_ptr} to i64*"));
            self.emit(format!(
                "{arr_len} = load i64, i64* {lenptr}, !invariant.load !0"
            ));
            let idx_val = self.compile_expr(inv.idx_expr)?;
            let idx_val = self.compile_conversion(idx_val, &Type::I32)?;
            let idx64 = self.fresh_temp();
            let end64 = self.fresh_temp();
            let c1 = self.fresh_temp();
            let c2 = self.fresh_temp();
            let c12 = self.fresh_temp();
            self.emit(format!("{idx64} = sext i32 {} to i64", idx_val.0));
            self.emit(format!("{end64} = add i64 {idx64}, {}", inv.width));
            self.emit(format!("{c1} = icmp sge i64 {idx64}, 0"));
            self.emit(format!("{c2} = icmp sle i64 {end64}, {arr_len}"));
            self.emit(format!("{c12} = and i1 {c1}, {c2}"));
            if direct_ok == "true" {
                direct_ok = c12;
            } else {
                let next_ok = self.fresh_temp();
                self.emit(format!("{next_ok} = and i1 {direct_ok}, {c12}"));
                direct_ok = next_ok;
            }
        }

        let after_direct_target = if indirect_tables.is_empty() {
            &fast_cond_label
        } else {
            &check_indirect_label
        };
        self.emit(format!(
            "br i1 {direct_ok}, label %{after_direct_target}, label %{slow_cond_label}"
        ));
        self.terminated = true;

        // Indirect flat-table min/max range guards (safe because idx_arr range is already proven).
        if !indirect_tables.is_empty() {
            self.emit_label(&check_indirect_label);
            let mut indirect_ok = "true".to_string();

            for ((table_name, idx_arr_name), grp) in &indirect_tables {
                let idx_binding = self.lookup(idx_arr_name)?;
                let idx_ptr = self.fresh_temp();
                self.emit(format!("{idx_ptr} = load i8*, i8** {}", idx_binding.ptr));

                let scan_lo = self.fresh_temp();
                let scan_hi = self.fresh_temp();
                self.emit(format!("{scan_lo} = add i64 {iv_start}, {}", grp.idx_min_c));
                self.emit(format!(
                    "{scan_hi} = add i64 {limit_excl}, {}",
                    grp.idx_max_c
                ));

                let scan_k_slot = self.fresh_alloca(&Type::I64)?;
                let min_slot = self.fresh_alloca(&Type::I32)?;
                let max_slot = self.fresh_alloca(&Type::I32)?;
                self.emit(format!("store i64 {scan_lo}, i64* {scan_k_slot}"));
                self.emit(format!("store i32 2147483647, i32* {min_slot}"));
                self.emit(format!("store i32 -2147483648, i32* {max_slot}"));

                let scan_cond = self.fresh_label("rv.scan.cond");
                let scan_body = self.fresh_label("rv.scan.body");
                let scan_done = self.fresh_label("rv.scan.done");
                self.emit(format!("br label %{scan_cond}"));
                self.terminated = true;

                self.emit_label(&scan_cond);
                let k_val = self.fresh_temp();
                let k_lt = self.fresh_temp();
                self.emit(format!("{k_val} = load i64, i64* {scan_k_slot}"));
                self.emit(format!("{k_lt} = icmp slt i64 {k_val}, {scan_hi}"));
                self.emit(format!(
                    "br i1 {k_lt}, label %{scan_body}, label %{scan_done}"
                ));
                self.terminated = true;

                self.emit_label(&scan_body);
                let scaled = self.fresh_temp();
                let byte_off = self.fresh_temp();
                let elem_bptr = self.fresh_temp();
                let elem_ptr = self.fresh_temp();
                let elem_val = self.fresh_temp();
                let cur_min = self.fresh_temp();
                let cur_max = self.fresh_temp();
                let is_lt = self.fresh_temp();
                let is_gt = self.fresh_temp();
                let new_min = self.fresh_temp();
                let new_max = self.fresh_temp();
                let k_next = self.fresh_temp();
                self.emit(format!("{scaled} = mul i64 {k_val}, 4"));
                self.emit(format!("{byte_off} = add i64 {scaled}, 8"));
                self.emit(format!(
                    "{elem_bptr} = getelementptr i8, i8* {idx_ptr}, i64 {byte_off}"
                ));
                self.emit(format!("{elem_ptr} = bitcast i8* {elem_bptr} to i32*"));
                self.emit(format!("{elem_val} = load i32, i32* {elem_ptr}"));
                self.emit(format!("{cur_min} = load i32, i32* {min_slot}"));
                self.emit(format!("{cur_max} = load i32, i32* {max_slot}"));
                self.emit(format!("{is_lt} = icmp slt i32 {elem_val}, {cur_min}"));
                self.emit(format!(
                    "{new_min} = select i1 {is_lt}, i32 {elem_val}, i32 {cur_min}"
                ));
                self.emit(format!("{is_gt} = icmp sgt i32 {elem_val}, {cur_max}"));
                self.emit(format!(
                    "{new_max} = select i1 {is_gt}, i32 {elem_val}, i32 {cur_max}"
                ));
                self.emit(format!("store i32 {new_min}, i32* {min_slot}"));
                self.emit(format!("store i32 {new_max}, i32* {max_slot}"));
                self.emit(format!("{k_next} = add i64 {k_val}, 1"));
                self.emit(format!("store i64 {k_next}, i64* {scan_k_slot}"));
                self.emit(format!("br label %{scan_cond}"));
                self.terminated = true;

                self.emit_label(&scan_done);
                let final_min32 = self.fresh_temp();
                let final_max32 = self.fresh_temp();
                let min_v64 = self.fresh_temp();
                let max_v64 = self.fresh_temp();
                self.emit(format!("{final_min32} = load i32, i32* {min_slot}"));
                self.emit(format!("{final_max32} = load i32, i32* {max_slot}"));
                self.emit(format!("{min_v64} = sext i32 {final_min32} to i64"));
                self.emit(format!("{max_v64} = sext i32 {final_max32} to i64"));

                let table_binding = self.lookup(table_name)?;
                let table_ptr = self.fresh_temp();
                let tlenptr = self.fresh_temp();
                let table_len = self.fresh_temp();
                self.emit(format!(
                    "{table_ptr} = load i8*, i8** {}",
                    table_binding.ptr
                ));
                self.emit(format!("{tlenptr} = bitcast i8* {table_ptr} to i64*"));
                self.emit(format!(
                    "{table_len} = load i64, i64* {tlenptr}, !invariant.load !0"
                ));

                for (inv_terms, width, _) in &grp.accesses {
                    let mut total_off = "0".to_string();
                    let mut sum_neg = "0".to_string();
                    let mut sum_pos = "0".to_string();
                    for term in inv_terms {
                        let tv = self.compile_expr(term)?;
                        let tv = self.compile_conversion(tv, &Type::I32)?;
                        let t64 = self.fresh_temp();
                        let is_neg = self.fresh_temp();
                        let neg_part = self.fresh_temp();
                        let pos_part = self.fresh_temp();
                        let next_tot = self.fresh_temp();
                        let next_neg = self.fresh_temp();
                        let next_pos = self.fresh_temp();
                        self.emit(format!("{t64} = sext i32 {} to i64", tv.0));
                        self.emit(format!("{is_neg} = icmp slt i64 {t64}, 0"));
                        self.emit(format!(
                            "{neg_part} = select i1 {is_neg}, i64 {t64}, i64 0"
                        ));
                        self.emit(format!(
                            "{pos_part} = select i1 {is_neg}, i64 0, i64 {t64}"
                        ));
                        self.emit(format!("{next_tot} = add i64 {total_off}, {t64}"));
                        self.emit(format!("{next_neg} = add i64 {sum_neg}, {neg_part}"));
                        self.emit(format!("{next_pos} = add i64 {sum_pos}, {pos_part}"));
                        total_off = next_tot;
                        sum_neg = next_neg;
                        sum_pos = next_pos;
                    }
                    let lo_chk = self.fresh_temp();
                    let hi_chk = self.fresh_temp();
                    let lo_idx = self.fresh_temp();
                    let hi_idx = self.fresh_temp();
                    let hi_end = self.fresh_temp();
                    let c1 = self.fresh_temp();
                    let c2 = self.fresh_temp();
                    let c3 = self.fresh_temp();
                    let c4 = self.fresh_temp();
                    let c12 = self.fresh_temp();
                    let c34 = self.fresh_temp();
                    let c1234 = self.fresh_temp();
                    self.emit(format!("{lo_chk} = add i64 {min_v64}, {sum_neg}"));
                    self.emit(format!("{hi_chk} = add i64 {max_v64}, {sum_pos}"));
                    self.emit(format!("{lo_idx} = add i64 {min_v64}, {total_off}"));
                    self.emit(format!("{hi_idx} = add i64 {max_v64}, {total_off}"));
                    self.emit(format!("{hi_end} = add i64 {hi_idx}, {width}"));
                    self.emit(format!("{c1} = icmp sge i64 {lo_chk}, -2147483648"));
                    self.emit(format!("{c2} = icmp sle i64 {hi_chk}, 2147483647"));
                    self.emit(format!("{c3} = icmp sge i64 {lo_idx}, 0"));
                    self.emit(format!("{c4} = icmp sle i64 {hi_end}, {table_len}"));
                    self.emit(format!("{c12} = and i1 {c1}, {c2}"));
                    self.emit(format!("{c34} = and i1 {c3}, {c4}"));
                    self.emit(format!("{c1234} = and i1 {c12}, {c34}"));
                    if indirect_ok == "true" {
                        indirect_ok = c1234;
                    } else {
                        let next_ok = self.fresh_temp();
                        self.emit(format!("{next_ok} = and i1 {indirect_ok}, {c1234}"));
                        indirect_ok = next_ok;
                    }
                }
            }

            self.emit(format!(
                "br i1 {indirect_ok}, label %{fast_cond_label}, label %{slow_cond_label}"
            ));
            self.terminated = true;
        }

        // Fast loop: proven-safe accesses omit per-element bounds checks.
        let prev_exprs = self.unchecked_exprs.clone();
        let prev_stmts = self.unchecked_stmts.clone();
        for grp in direct_affine.values() {
            for site in &grp.sites {
                match *site {
                    AccessSite::Expr(p) => {
                        self.unchecked_exprs.insert(p);
                    }
                    AccessSite::Stmt(p) => {
                        self.unchecked_stmts.insert(p);
                    }
                }
            }
        }
        for inv in &direct_inv {
            match inv.site {
                AccessSite::Expr(p) => {
                    self.unchecked_exprs.insert(p);
                }
                AccessSite::Stmt(p) => {
                    self.unchecked_stmts.insert(p);
                }
            }
        }
        for grp in indirect_tables.values() {
            for (_, _, site) in &grp.accesses {
                match *site {
                    AccessSite::Expr(p) => {
                        self.unchecked_exprs.insert(p);
                    }
                    AccessSite::Stmt(p) => {
                        self.unchecked_stmts.insert(p);
                    }
                }
            }
        }

        self.emit_label(&fast_cond_label);
        let fast_cond = self.compile_expr(cond)?;
        let fast_cond = self.compile_conversion(fast_cond, &Type::Bool)?;
        self.emit(format!(
            "br i1 {}, label %{fast_body_label}, label %{end_label}",
            fast_cond.0
        ));
        self.terminated = true;
        self.emit_label(&fast_body_label);
        self.loops.push((fast_cond_label.clone(), end_label.clone()));
        self.compile_block(body)?;
        self.loops.pop();
        if !self.terminated {
            self.emit(format!("br label %{fast_cond_label}"));
            self.terminated = true;
        }

        self.unchecked_exprs = prev_exprs;
        self.unchecked_stmts = prev_stmts;

        // Slow loop: original checked body preserving exact OOB abort semantics.
        self.emit_label(&slow_cond_label);
        let slow_cond = self.compile_expr(cond)?;
        let slow_cond = self.compile_conversion(slow_cond, &Type::Bool)?;
        self.emit(format!(
            "br i1 {}, label %{slow_body_label}, label %{end_label}",
            slow_cond.0
        ));
        self.terminated = true;
        self.emit_label(&slow_body_label);
        self.loops.push((slow_cond_label.clone(), end_label.clone()));
        self.compile_block(body)?;
        self.loops.pop();
        if !self.terminated {
            self.emit(format!("br label %{slow_cond_label}"));
            self.terminated = true;
        }

        self.emit_label(&end_label);
        Ok(true)
    }

    fn mutations_may_include_i32_arrays(
        &self,
        mutated_arrays: &HashSet<String>,
        reassigned: &HashSet<String>,
    ) -> bool {
        mutated_arrays.iter().any(|name| {
            if reassigned.contains(name) {
                return true;
            }
            let Ok(binding) = self.lookup(name) else {
                return true;
            };
            type_may_contain_i32_array(&binding.typ, &self.enums)
        })
    }

    fn collect_range_version_accesses_block<'a>(
        &mut self,
        block: &'a Block,
        iv: &str,
        reassigned: &HashSet<String>,
        mutated_arrays: &HashSet<String>,
        direct_affine: &mut std::collections::BTreeMap<String, DirectAffineGroup>,
        direct_inv: &mut Vec<DirectInvAccess<'a>>,
        indirect_tables: &mut std::collections::BTreeMap<(String, String), IndirectTableGroup<'a>>,
    ) {
        for stmt in block {
            match stmt {
                Stmt::Let { expr, .. }
                | Stmt::Assign { expr, .. }
                | Stmt::ExprStmt(expr)
                | Stmt::FinalExpr(expr)
                | Stmt::Return(expr) => {
                    self.collect_range_version_accesses_expr(
                        expr,
                        iv,
                        reassigned,
                        mutated_arrays,
                        direct_affine,
                        direct_inv,
                        indirect_tables,
                    );
                }
                Stmt::IndexAssign { array, index, expr } => {
                    self.try_record_array_access(
                        array,
                        index,
                        1,
                        AccessSite::Stmt(stmt as *const Stmt as usize),
                        iv,
                        reassigned,
                        mutated_arrays,
                        direct_affine,
                        direct_inv,
                        indirect_tables,
                    );
                    self.collect_range_version_accesses_expr(
                        expr,
                        iv,
                        reassigned,
                        mutated_arrays,
                        direct_affine,
                        direct_inv,
                        indirect_tables,
                    );
                }
                Stmt::While { .. } | Stmt::Break | Stmt::Continue => {}
            }
        }
    }

    fn collect_range_version_accesses_expr<'a>(
        &mut self,
        expr: &'a Expr,
        iv: &str,
        reassigned: &HashSet<String>,
        mutated_arrays: &HashSet<String>,
        direct_affine: &mut std::collections::BTreeMap<String, DirectAffineGroup>,
        direct_inv: &mut Vec<DirectInvAccess<'a>>,
        indirect_tables: &mut std::collections::BTreeMap<(String, String), IndirectTableGroup<'a>>,
    ) {
        match expr {
            Expr::Index(target, index) => {
                if !self.try_record_array_access(
                    target,
                    index,
                    1,
                    AccessSite::Expr(expr as *const Expr as usize),
                    iv,
                    reassigned,
                    mutated_arrays,
                    direct_affine,
                    direct_inv,
                    indirect_tables,
                ) {
                    self.collect_range_version_accesses_expr(
                        target,
                        iv,
                        reassigned,
                        mutated_arrays,
                        direct_affine,
                        direct_inv,
                        indirect_tables,
                    );
                    self.collect_range_version_accesses_expr(
                        index,
                        iv,
                        reassigned,
                        mutated_arrays,
                        direct_affine,
                        direct_inv,
                        indirect_tables,
                    );
                }
            }
            Expr::Call(name, args) if name == "i64x4_load" && args.len() == 2 => {
                if !self.try_record_array_access(
                    &args[0],
                    &args[1],
                    4,
                    AccessSite::Expr(expr as *const Expr as usize),
                    iv,
                    reassigned,
                    mutated_arrays,
                    direct_affine,
                    direct_inv,
                    indirect_tables,
                ) {
                    self.collect_range_version_accesses_expr(
                        &args[0],
                        iv,
                        reassigned,
                        mutated_arrays,
                        direct_affine,
                        direct_inv,
                        indirect_tables,
                    );
                    self.collect_range_version_accesses_expr(
                        &args[1],
                        iv,
                        reassigned,
                        mutated_arrays,
                        direct_affine,
                        direct_inv,
                        indirect_tables,
                    );
                }
            }
            Expr::Call(name, args) if name == "i64x4_store" && args.len() == 3 => {
                if !self.try_record_array_access(
                    &args[0],
                    &args[1],
                    4,
                    AccessSite::Expr(expr as *const Expr as usize),
                    iv,
                    reassigned,
                    mutated_arrays,
                    direct_affine,
                    direct_inv,
                    indirect_tables,
                ) {
                    self.collect_range_version_accesses_expr(
                        &args[0],
                        iv,
                        reassigned,
                        mutated_arrays,
                        direct_affine,
                        direct_inv,
                        indirect_tables,
                    );
                    self.collect_range_version_accesses_expr(
                        &args[1],
                        iv,
                        reassigned,
                        mutated_arrays,
                        direct_affine,
                        direct_inv,
                        indirect_tables,
                    );
                }
                self.collect_range_version_accesses_expr(
                    &args[2],
                    iv,
                    reassigned,
                    mutated_arrays,
                    direct_affine,
                    direct_inv,
                    indirect_tables,
                );
            }
            Expr::Unary(_, inner)
            | Expr::TupleIndex(inner, _)
            | Expr::Field(inner, _)
            | Expr::Borrow { target: inner, .. } => {
                self.collect_range_version_accesses_expr(
                    inner,
                    iv,
                    reassigned,
                    mutated_arrays,
                    direct_affine,
                    direct_inv,
                    indirect_tables,
                );
            }
            Expr::Binary(_, left, right) => {
                self.collect_range_version_accesses_expr(
                    left,
                    iv,
                    reassigned,
                    mutated_arrays,
                    direct_affine,
                    direct_inv,
                    indirect_tables,
                );
                self.collect_range_version_accesses_expr(
                    right,
                    iv,
                    reassigned,
                    mutated_arrays,
                    direct_affine,
                    direct_inv,
                    indirect_tables,
                );
            }
            Expr::Call(_, args) | Expr::ArrayLit(args) => {
                for arg in args {
                    self.collect_range_version_accesses_expr(
                        arg,
                        iv,
                        reassigned,
                        mutated_arrays,
                        direct_affine,
                        direct_inv,
                        indirect_tables,
                    );
                }
            }
            Expr::If(c, then_b, else_b) => {
                self.collect_range_version_accesses_expr(
                    c,
                    iv,
                    reassigned,
                    mutated_arrays,
                    direct_affine,
                    direct_inv,
                    indirect_tables,
                );
                self.collect_range_version_accesses_block(
                    then_b,
                    iv,
                    reassigned,
                    mutated_arrays,
                    direct_affine,
                    direct_inv,
                    indirect_tables,
                );
                self.collect_range_version_accesses_block(
                    else_b,
                    iv,
                    reassigned,
                    mutated_arrays,
                    direct_affine,
                    direct_inv,
                    indirect_tables,
                );
            }
            Expr::RecordLit(fields) => {
                for (_, value) in fields {
                    self.collect_range_version_accesses_expr(
                        value,
                        iv,
                        reassigned,
                        mutated_arrays,
                        direct_affine,
                        direct_inv,
                        indirect_tables,
                    );
                }
            }
            Expr::EnumConstruct { payload, .. } => {
                if let Some(p) = payload {
                    self.collect_range_version_accesses_expr(
                        p,
                        iv,
                        reassigned,
                        mutated_arrays,
                        direct_affine,
                        direct_inv,
                        indirect_tables,
                    );
                }
            }
            Expr::Match(target, arms) => {
                self.collect_range_version_accesses_expr(
                    target,
                    iv,
                    reassigned,
                    mutated_arrays,
                    direct_affine,
                    direct_inv,
                    indirect_tables,
                );
                for arm in arms {
                    self.collect_range_version_accesses_block(
                        &arm.body,
                        iv,
                        reassigned,
                        mutated_arrays,
                        direct_affine,
                        direct_inv,
                        indirect_tables,
                    );
                }
            }
            Expr::IntLit(_)
            | Expr::I64Lit(_)
            | Expr::BoolLit(_)
            | Expr::StringLit(_)
            | Expr::Var(_) => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn try_record_array_access<'a>(
        &mut self,
        target: &'a Expr,
        index: &'a Expr,
        width: u64,
        site: AccessSite,
        iv: &str,
        reassigned: &HashSet<String>,
        mutated_arrays: &HashSet<String>,
        direct_affine: &mut std::collections::BTreeMap<String, DirectAffineGroup>,
        direct_inv: &mut Vec<DirectInvAccess<'a>>,
        indirect_tables: &mut std::collections::BTreeMap<(String, String), IndirectTableGroup<'a>>,
    ) -> bool {
        let Expr::Var(arr_name) = target else {
            return false;
        };
        if reassigned.contains(arr_name) {
            return false;
        }
        let Ok(binding) = self.lookup(arr_name) else {
            return false;
        };
        if array_element_type(&binding.typ).is_none() {
            return false;
        }

        if let Some(c) = match_affine_iv(index, iv) {
            record_direct_affine(direct_affine, arr_name, c, width, site);
            return true;
        }

        if let Some((idx_arr_name, idx_c, idx_site, inv_terms)) =
            self.match_indirect_table_index(index, iv, reassigned, mutated_arrays)
        {
            record_direct_affine(direct_affine, &idx_arr_name, idx_c, 1, idx_site);
            let entry = indirect_tables
                .entry((arr_name.clone(), idx_arr_name))
                .or_insert_with(|| IndirectTableGroup {
                    idx_min_c: idx_c,
                    idx_max_c: idx_c,
                    accesses: Vec::new(),
                });
            entry.idx_min_c = entry.idx_min_c.min(idx_c);
            entry.idx_max_c = entry.idx_max_c.max(idx_c);
            entry.accesses.push((inv_terms, width, site));
            return true;
        }

        if expr_is_pure_scalar_no_trap(index)
            && !expr_reads_any(index, reassigned)
            && self.infer_expr(index).ok() == Some(Type::I32)
        {
            direct_inv.push(DirectInvAccess {
                arr_name: arr_name.clone(),
                idx_expr: index,
                width,
                site,
            });
            return true;
        }

        false
    }

    fn match_indirect_table_index<'a>(
        &mut self,
        expr: &'a Expr,
        iv: &str,
        reassigned: &HashSet<String>,
        mutated_arrays: &HashSet<String>,
    ) -> Option<(String, i64, AccessSite, Vec<&'a Expr>)> {
        let mut terms = Vec::new();
        flatten_add_terms(expr, &mut terms);
        let mut found_idx: Option<(String, i64, AccessSite)> = None;
        let mut inv_terms = Vec::new();
        for term in terms {
            if let Expr::Index(target, inner_idx) = term {
                if found_idx.is_some() {
                    return None;
                }
                let Expr::Var(idx_arr) = target.as_ref() else {
                    return None;
                };
                if reassigned.contains(idx_arr) || mutated_arrays.contains(idx_arr) {
                    return None;
                }
                let binding = self.lookup(idx_arr).ok()?;
                if array_element_type(&binding.typ) != Some(Type::I32) {
                    return None;
                }
                let c = match_affine_iv(inner_idx, iv)?;
                found_idx = Some((
                    idx_arr.clone(),
                    c,
                    AccessSite::Expr(term as *const Expr as usize),
                ));
            } else {
                if !expr_is_pure_scalar_no_trap(term)
                    || expr_reads_any(term, reassigned)
                    || self.infer_expr(term).ok() != Some(Type::I32)
                {
                    return None;
                }
                inv_terms.push(term);
            }
        }
        let (idx_arr, c, site) = found_idx?;
        Some((idx_arr, c, site, inv_terms))
    }

    fn compile_while(&mut self, cond: &Expr, body: &Block) -> Result<()> {
        let cond_label = self.fresh_label("while.cond");
        let body_label = self.fresh_label("while.body");
        let end_label = self.fresh_label("while.end");
        let emitted_unroll = self.try_compile_unrolled_affine_while(cond, body, &cond_label)?;
        if !emitted_unroll {
            if self.try_compile_range_versioned_while(cond, body)? {
                return Ok(());
            }
            self.emit(format!("br label %{cond_label}"));
            self.terminated = true;
        }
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

#[derive(Clone, Copy)]
enum AccessSite {
    Expr(usize),
    Stmt(usize),
}

struct DirectAffineGroup {
    min_c: i64,
    max_c: i64,
    max_c_plus_w: i64,
    sites: Vec<AccessSite>,
}

struct DirectInvAccess<'a> {
    arr_name: String,
    idx_expr: &'a Expr,
    width: u64,
    site: AccessSite,
}

struct IndirectTableGroup<'a> {
    idx_min_c: i64,
    idx_max_c: i64,
    accesses: Vec<(Vec<&'a Expr>, u64, AccessSite)>,
}

fn record_direct_affine(
    map: &mut std::collections::BTreeMap<String, DirectAffineGroup>,
    arr_name: &str,
    c: i64,
    width: u64,
    site: AccessSite,
) {
    let c_plus_w = c + width as i64;
    let entry = map
        .entry(arr_name.to_string())
        .or_insert_with(|| DirectAffineGroup {
            min_c: c,
            max_c: c,
            max_c_plus_w: c_plus_w,
            sites: Vec::new(),
        });
    entry.min_c = entry.min_c.min(c);
    entry.max_c = entry.max_c.max(c);
    entry.max_c_plus_w = entry.max_c_plus_w.max(c_plus_w);
    entry.sites.push(site);
}

fn flatten_add_terms<'a>(expr: &'a Expr, out: &mut Vec<&'a Expr>) {
    if let Expr::Binary(op, left, right) = expr {
        if op == "+" {
            flatten_add_terms(left, out);
            flatten_add_terms(right, out);
            return;
        }
    }
    out.push(expr);
}

fn match_iv_plus_one(expr: &Expr, iv: &str) -> bool {
    let Expr::Binary(op, left, right) = expr else {
        return false;
    };
    if op != "+" {
        return false;
    }
    (matches!(left.as_ref(), Expr::Var(v) if v == iv) && match_i32_const(right) == Some(1))
        || (matches!(right.as_ref(), Expr::Var(v) if v == iv) && match_i32_const(left) == Some(1))
}

fn match_affine_iv(expr: &Expr, iv: &str) -> Option<i64> {
    match expr {
        Expr::Var(v) if v == iv => Some(0),
        Expr::Binary(op, left, right) if op == "+" => {
            if matches!(left.as_ref(), Expr::Var(v) if v == iv) {
                match_i32_const(right).map(|c| c as i64)
            } else if matches!(right.as_ref(), Expr::Var(v) if v == iv) {
                match_i32_const(left).map(|c| c as i64)
            } else {
                None
            }
        }
        Expr::Binary(op, left, right) if op == "-" => {
            if matches!(left.as_ref(), Expr::Var(v) if v == iv) {
                match_i32_const(right).map(|c| -(c as i64))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn expr_reads_any(expr: &Expr, vars: &HashSet<String>) -> bool {
    match expr {
        Expr::Var(name) => vars.contains(name),
        Expr::Unary(_, inner) => expr_reads_any(inner, vars),
        Expr::Binary(_, left, right) => {
            expr_reads_any(left, vars) || expr_reads_any(right, vars)
        }
        _ => false,
    }
}

fn block_has_top_level_continue(block: &Block) -> bool {
    for stmt in block {
        match stmt {
            Stmt::Continue => return true,
            Stmt::ExprStmt(expr) | Stmt::FinalExpr(expr) | Stmt::Let { expr, .. }
            | Stmt::Assign { expr, .. } | Stmt::Return(expr) => {
                if expr_has_top_level_continue(expr) {
                    return true;
                }
            }
            Stmt::IndexAssign { array, index, expr } => {
                if expr_has_top_level_continue(array)
                    || expr_has_top_level_continue(index)
                    || expr_has_top_level_continue(expr)
                {
                    return true;
                }
            }
            Stmt::While { .. } | Stmt::Break => {}
        }
    }
    false
}

fn expr_has_top_level_continue(expr: &Expr) -> bool {
    match expr {
        Expr::If(c, then_b, else_b) => {
            expr_has_top_level_continue(c)
                || block_has_top_level_continue(then_b)
                || block_has_top_level_continue(else_b)
        }
        Expr::Match(target, arms) => {
            expr_has_top_level_continue(target)
                || arms.iter().any(|a| block_has_top_level_continue(&a.body))
        }
        Expr::Unary(_, inner)
        | Expr::TupleIndex(inner, _)
        | Expr::Field(inner, _)
        | Expr::Borrow { target: inner, .. } => expr_has_top_level_continue(inner),
        Expr::Binary(_, l, r) | Expr::Index(l, r) => {
            expr_has_top_level_continue(l) || expr_has_top_level_continue(r)
        }
        Expr::Call(_, args) | Expr::ArrayLit(args) => {
            args.iter().any(expr_has_top_level_continue)
        }
        Expr::RecordLit(fields) => fields.iter().any(|(_, v)| expr_has_top_level_continue(v)),
        Expr::EnumConstruct { payload, .. } => {
            payload.as_deref().is_some_and(expr_has_top_level_continue)
        }
        Expr::IntLit(_)
        | Expr::I64Lit(_)
        | Expr::BoolLit(_)
        | Expr::StringLit(_)
        | Expr::Var(_) => false,
    }
}

fn block_assigns_or_shadows_var(block: &[Stmt], var: &str) -> bool {
    for stmt in block {
        match stmt {
            Stmt::Let { name, expr, .. } | Stmt::Assign { name, expr } => {
                if name == var || expr_assigns_or_shadows_var(expr, var) {
                    return true;
                }
            }
            Stmt::ExprStmt(expr) | Stmt::FinalExpr(expr) | Stmt::Return(expr) => {
                if expr_assigns_or_shadows_var(expr, var) {
                    return true;
                }
            }
            Stmt::While { cond, body } => {
                if expr_assigns_or_shadows_var(cond, var) || block_assigns_or_shadows_var(body, var)
                {
                    return true;
                }
            }
            Stmt::IndexAssign { array, index, expr } => {
                if expr_assigns_or_shadows_var(array, var)
                    || expr_assigns_or_shadows_var(index, var)
                    || expr_assigns_or_shadows_var(expr, var)
                {
                    return true;
                }
            }
            Stmt::Break | Stmt::Continue => {}
        }
    }
    false
}

fn expr_assigns_or_shadows_var(expr: &Expr, var: &str) -> bool {
    match expr {
        Expr::If(c, then_b, else_b) => {
            expr_assigns_or_shadows_var(c, var)
                || block_assigns_or_shadows_var(then_b, var)
                || block_assigns_or_shadows_var(else_b, var)
        }
        Expr::Match(target, arms) => {
            expr_assigns_or_shadows_var(target, var)
                || arms.iter().any(|a| block_assigns_or_shadows_var(&a.body, var))
        }
        Expr::Unary(_, inner)
        | Expr::TupleIndex(inner, _)
        | Expr::Field(inner, _)
        | Expr::Borrow { target: inner, .. } => expr_assigns_or_shadows_var(inner, var),
        Expr::Binary(_, l, r) | Expr::Index(l, r) => {
            expr_assigns_or_shadows_var(l, var) || expr_assigns_or_shadows_var(r, var)
        }
        Expr::Call(_, args) | Expr::ArrayLit(args) => {
            args.iter().any(|a| expr_assigns_or_shadows_var(a, var))
        }
        Expr::RecordLit(fields) => fields
            .iter()
            .any(|(_, v)| expr_assigns_or_shadows_var(v, var)),
        Expr::EnumConstruct { payload, .. } => payload
            .as_deref()
            .is_some_and(|p| expr_assigns_or_shadows_var(p, var)),
        Expr::IntLit(_)
        | Expr::I64Lit(_)
        | Expr::BoolLit(_)
        | Expr::StringLit(_)
        | Expr::Var(_) => false,
    }
}

fn type_may_contain_i32_array(typ: &Type, enums: &HashMap<String, EnumDecl>) -> bool {
    fn go(typ: &Type, enums: &HashMap<String, EnumDecl>, seen: &mut HashSet<String>) -> bool {
        match peel_borrow(typ) {
            Type::Array(elem, _) | Type::Slice(elem) | Type::MutSlice(elem) => {
                **elem == Type::I32 || go(elem, enums, seen)
            }
            Type::Tuple(items) => items.iter().any(|item| go(item, enums, seen)),
            Type::Record(fields) => fields.iter().any(|(_, item)| go(item, enums, seen)),
            Type::Enum(name) => {
                if !seen.insert(name.clone()) {
                    return false;
                }
                let Some(decl) = enums.get(name) else {
                    return true;
                };
                decl.variants.iter().any(|variant| {
                    variant
                        .payload
                        .as_ref()
                        .is_some_and(|payload| go(payload, enums, seen))
                })
            }
            _ => false,
        }
    }

    go(typ, enums, &mut HashSet::new())
}

fn collect_root_vars_expr(expr: &Expr, vars: &mut HashSet<String>) {
    match expr {
        Expr::Var(name) => {
            vars.insert(name.clone());
        }
        Expr::Unary(_, inner)
        | Expr::TupleIndex(inner, _)
        | Expr::Field(inner, _)
        | Expr::Borrow { target: inner, .. } => collect_root_vars_expr(inner, vars),
        Expr::Binary(_, left, right) | Expr::Index(left, right) => {
            collect_root_vars_expr(left, vars);
            collect_root_vars_expr(right, vars);
        }
        Expr::Call(_, args) | Expr::ArrayLit(args) => {
            for arg in args {
                collect_root_vars_expr(arg, vars);
            }
        }
        Expr::If(cond, then_block, else_block) => {
            collect_root_vars_expr(cond, vars);
            collect_root_vars_block(then_block, vars);
            collect_root_vars_block(else_block, vars);
        }
        Expr::RecordLit(fields) => {
            for (_, value) in fields {
                collect_root_vars_expr(value, vars);
            }
        }
        Expr::EnumConstruct { payload, .. } => {
            if let Some(payload) = payload {
                collect_root_vars_expr(payload, vars);
            }
        }
        Expr::Match(target, arms) => {
            collect_root_vars_expr(target, vars);
            for arm in arms {
                collect_root_vars_block(&arm.body, vars);
            }
        }
        Expr::IntLit(_) | Expr::I64Lit(_) | Expr::BoolLit(_) | Expr::StringLit(_) => {}
    }
}

fn collect_root_vars_block(block: &Block, vars: &mut HashSet<String>) {
    for stmt in block {
        match stmt {
            Stmt::Let { expr, .. }
            | Stmt::Assign { expr, .. }
            | Stmt::ExprStmt(expr)
            | Stmt::FinalExpr(expr)
            | Stmt::Return(expr) => collect_root_vars_expr(expr, vars),
            Stmt::While { cond, body } => {
                collect_root_vars_expr(cond, vars);
                collect_root_vars_block(body, vars);
            }
            Stmt::IndexAssign { array, index, expr } => {
                collect_root_vars_expr(array, vars);
                collect_root_vars_expr(index, vars);
                collect_root_vars_expr(expr, vars);
            }
            Stmt::Break | Stmt::Continue => {}
        }
    }
}

fn collect_loop_mutations(
    block: &Block,
    reassigned: &mut HashSet<String>,
    mutated_arrays: &mut HashSet<String>,
) {
    for stmt in block {
        match stmt {
            Stmt::Let { name, expr, .. } | Stmt::Assign { name, expr } => {
                reassigned.insert(name.clone());
                collect_expr_mutations(expr, reassigned, mutated_arrays);
            }
            Stmt::ExprStmt(expr) | Stmt::FinalExpr(expr) | Stmt::Return(expr) => {
                collect_expr_mutations(expr, reassigned, mutated_arrays);
            }
            Stmt::While { cond, body } => {
                collect_expr_mutations(cond, reassigned, mutated_arrays);
                collect_loop_mutations(body, reassigned, mutated_arrays);
            }
            Stmt::IndexAssign { array, index, expr } => {
                collect_root_vars_expr(array, mutated_arrays);
                collect_expr_mutations(array, reassigned, mutated_arrays);
                collect_expr_mutations(index, reassigned, mutated_arrays);
                collect_expr_mutations(expr, reassigned, mutated_arrays);
            }
            Stmt::Break | Stmt::Continue => {}
        }
    }
}

fn collect_expr_mutations(
    expr: &Expr,
    reassigned: &mut HashSet<String>,
    mutated_arrays: &mut HashSet<String>,
) {
    match expr {
        Expr::Borrow { mutable: true, target } => {
            collect_root_vars_expr(target, mutated_arrays);
            collect_expr_mutations(target, reassigned, mutated_arrays);
        }
        Expr::Borrow { mutable: false, target }
        | Expr::Unary(_, target)
        | Expr::TupleIndex(target, _)
        | Expr::Field(target, _) => {
            collect_expr_mutations(target, reassigned, mutated_arrays);
        }
        Expr::Binary(_, l, r) | Expr::Index(l, r) => {
            collect_expr_mutations(l, reassigned, mutated_arrays);
            collect_expr_mutations(r, reassigned, mutated_arrays);
        }
        Expr::Call(name, args) => {
            if name == "i64x4_store" {
                if let Some(target) = args.first() {
                    collect_root_vars_expr(target, mutated_arrays);
                }
            } else if !is_llvm_builtin_name(name) && !name.starts_with("i64x4_") {
                for arg in args {
                    collect_root_vars_expr(arg, mutated_arrays);
                }
            }
            for arg in args {
                collect_expr_mutations(arg, reassigned, mutated_arrays);
            }
        }
        Expr::ArrayLit(items) => {
            for item in items {
                collect_expr_mutations(item, reassigned, mutated_arrays);
            }
        }
        Expr::If(c, then_b, else_b) => {
            collect_expr_mutations(c, reassigned, mutated_arrays);
            collect_loop_mutations(then_b, reassigned, mutated_arrays);
            collect_loop_mutations(else_b, reassigned, mutated_arrays);
        }
        Expr::RecordLit(fields) => {
            for (_, v) in fields {
                collect_expr_mutations(v, reassigned, mutated_arrays);
            }
        }
        Expr::EnumConstruct { payload, .. } => {
            if let Some(p) = payload {
                collect_expr_mutations(p, reassigned, mutated_arrays);
            }
        }
        Expr::Match(target, arms) => {
            collect_expr_mutations(target, reassigned, mutated_arrays);
            for arm in arms {
                if let Some(binding) = &arm.binding {
                    // Match payload bindings are scoped inside the arm and are not
                    // visible to the outer compiler environment used for lookup.
                    // Treat them like other loop-local shadowing names: their type
                    // cannot be resolved conservatively from the outer scope.
                    reassigned.insert(binding.clone());
                }
                collect_loop_mutations(&arm.body, reassigned, mutated_arrays);
            }
        }
        Expr::IntLit(_)
        | Expr::I64Lit(_)
        | Expr::BoolLit(_)
        | Expr::StringLit(_)
        | Expr::Var(_) => {}
    }
}

fn expr_is_pure_scalar_no_trap(expr: &Expr) -> bool {
    match expr {
        Expr::IntLit(_) | Expr::I64Lit(_) | Expr::BoolLit(_) | Expr::Var(_) => true,
        Expr::Unary(_, inner) => expr_is_pure_scalar_no_trap(inner),
        Expr::Binary(op, left, right) => {
            op != "/"
                && op != "%"
                && op != "&&"
                && op != "||"
                && expr_is_pure_scalar_no_trap(left)
                && expr_is_pure_scalar_no_trap(right)
        }
        _ => false,
    }
}

fn expr_reads_var(expr: &Expr, target: &str) -> bool {
    match expr {
        Expr::Var(name) => name == target,
        Expr::Unary(_, inner) => expr_reads_var(inner, target),
        Expr::Binary(_, left, right) => {
            expr_reads_var(left, target) || expr_reads_var(right, target)
        }
        _ => false,
    }
}

fn match_i32_const(expr: &Expr) -> Option<i32> {
    match expr {
        Expr::IntLit(v) => Some(*v),
        Expr::Unary(op, inner) if op == "-" => match_i32_const(inner).map(|v| v.wrapping_neg()),
        _ => None,
    }
}

fn match_var_mul_const(expr: &Expr, var: &str) -> Option<i32> {
    let Expr::Binary(op, left, right) = expr else {
        return None;
    };
    if op != "*" {
        return None;
    }
    if matches!(left.as_ref(), Expr::Var(name) if name == var) {
        return match_i32_const(right);
    }
    if matches!(right.as_ref(), Expr::Var(name) if name == var) {
        return match_i32_const(left);
    }
    None
}

fn match_affine_i32_step(expr: &Expr, var: &str) -> Option<(i32, i32)> {
    let (a, b) = if let Some(a) = match_var_mul_const(expr, var) {
        (a, 0)
    } else if let Expr::Binary(op, left, right) = expr {
        match op.as_str() {
            "+" => {
                if let (Some(a), Some(b)) = (match_var_mul_const(left, var), match_i32_const(right))
                {
                    (a, b)
                } else if let (Some(b), Some(a)) =
                    (match_i32_const(left), match_var_mul_const(right, var))
                {
                    (a, b)
                } else {
                    return None;
                }
            }
            "-" => {
                if let (Some(a), Some(b)) = (match_var_mul_const(left, var), match_i32_const(right))
                {
                    (a, b.wrapping_neg())
                } else {
                    return None;
                }
            }
            _ => return None,
        }
    } else {
        return None;
    };
    if a == 0 || a == 1 {
        return None;
    }
    Some((a, b))
}

fn match_increment_by_one(expr: &Expr, var: &str) -> bool {
    let Expr::Binary(op, left, right) = expr else {
        return false;
    };
    if op != "+" {
        return false;
    }
    (matches!(left.as_ref(), Expr::Var(name) if name == var) && match_i32_const(right) == Some(1))
        || (match_i32_const(left) == Some(1)
            && matches!(right.as_ref(), Expr::Var(name) if name == var))
}

fn compile_function(
    module: &ModuleAst,
    function: &Function,
    strings: &StringGlobals,
    symbol_override: Option<&str>,
    self_call_target: Option<(String, String)>,
    fn_attrs: &str,
) -> Result<String> {
    let mut compiler = FunctionCompiler::new(module, strings);
    compiler.self_call_target = self_call_target;
    let mut params = Vec::new();
    let mut param_slots = Vec::new();
    for param in &function.params {
        let llvm = llvm_type(&param.typ)?;
        params.push(format!("{llvm} %arg_{}", param.name));
    }
    for param in &function.params {
        let ptr = compiler.fresh_alloca(&param.typ)?;
        let llvm = llvm_type(&param.typ)?;
        compiler.emit(format!("store {llvm} %arg_{}, {llvm}* {ptr}", param.name));
        param_slots.push((ptr.clone(), param.typ.clone()));
        compiler.scopes.last_mut().unwrap().insert(
            param.name.clone(),
            Binding {
                ptr,
                typ: param.typ.clone(),
            },
        );
    }
    if tail_recursion_candidate(function) {
        let loop_label = compiler.fresh_label("tail.loop");
        compiler.emit(format!("br label %{loop_label}"));
        compiler.emit_label(&loop_label);
        compiler.tail_rec = Some(TailRecursionContext {
            fn_name: function.name.clone(),
            return_type: function.return_type.clone(),
            param_slots,
            loop_label,
        });
        compiler.compile_tail_block(&function.body)?;
        if !compiler.terminated {
            if function.return_type == Type::Unit {
                compiler.emit("ret void");
            } else {
                return err(format!(
                    "llvm function body has no final value: {}",
                    function.name
                ));
            }
        }
    } else {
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
    }
    let result_type = llvm_type(&function.return_type)?;
    let symbol = symbol_override.map(str::to_string).unwrap_or_else(|| {
        if function.name == "main" {
            "heme_user_main".to_string()
        } else {
            format!("heme_{}", function.name)
        }
    });
    let linkage = "internal ";
    let attrs_suffix = if fn_attrs.is_empty() {
        String::new()
    } else {
        format!(" {fn_attrs}")
    };
    let mut text = format!(
        "define {linkage}{result_type} @{symbol}({}){attrs_suffix} {{\n",
        params.join(", ")
    );
    text.push_str("entry:\n");
    text.push_str(&compiler.allocas);
    text.push_str(&compiler.body);
    text.push_str("}\n\n");
    Ok(text)
}

fn expr_has_tail_self_call(expr: &Expr, fn_name: &str, arity: usize) -> bool {
    match expr {
        Expr::Call(name, args) => name == fn_name && args.len() == arity,
        Expr::If(_, then_block, else_block) => {
            block_has_tail_self_call(then_block, fn_name, arity, true)
                || block_has_tail_self_call(else_block, fn_name, arity, true)
        }
        _ => false,
    }
}

fn block_has_tail_self_call(block: &Block, fn_name: &str, arity: usize, in_tail: bool) -> bool {
    for stmt in block {
        match stmt {
            Stmt::FinalExpr(expr) if in_tail => {
                if expr_has_tail_self_call(expr, fn_name, arity) {
                    return true;
                }
            }
            Stmt::Return(expr) => {
                if expr_has_tail_self_call(expr, fn_name, arity) {
                    return true;
                }
            }
            Stmt::While { body, .. } => {
                if block_has_tail_self_call(body, fn_name, arity, false) {
                    return true;
                }
            }
            Stmt::ExprStmt(Expr::If(_, then_block, else_block)) => {
                if block_has_tail_self_call(then_block, fn_name, arity, false)
                    || block_has_tail_self_call(else_block, fn_name, arity, false)
                {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

fn is_llvm_builtin_name(name: &str) -> bool {
    matches!(
        name,
        "i32"
            | "i64"
            | "tuple"
            | "array"
            | "byte_string"
            | "bytepack"
            | "read_file"
            | "write_file"
            | "len"
            | "arg_count"
            | "arg"
            | "print"
            | "concat"
            | "substring"
    )
}

fn tail_recursion_candidate(function: &Function) -> bool {
    function.name != "main"
        && !is_llvm_builtin_name(&function.name)
        && !function
            .params
            .iter()
            .any(|param| matches!(param.typ, Type::Borrow { .. }))
        && block_has_tail_self_call(&function.body, &function.name, function.params.len(), true)
}

#[derive(Default)]
struct RecursionStats {
    nodes: usize,
    non_tail_self_calls: usize,
    has_while: bool,
}

fn scan_expr_recursion(
    expr: &Expr,
    fn_name: &str,
    arity: usize,
    in_tail: bool,
    stats: &mut RecursionStats,
) {
    stats.nodes += 1;
    match expr {
        Expr::IntLit(_) | Expr::I64Lit(_) | Expr::BoolLit(_) | Expr::StringLit(_) | Expr::Var(_) => {}
        Expr::Unary(_, inner)
        | Expr::TupleIndex(inner, _)
        | Expr::Field(inner, _)
        | Expr::Borrow { target: inner, .. } => {
            scan_expr_recursion(inner, fn_name, arity, false, stats);
        }
        Expr::Binary(_, left, right) | Expr::Index(left, right) => {
            scan_expr_recursion(left, fn_name, arity, false, stats);
            scan_expr_recursion(right, fn_name, arity, false, stats);
        }
        Expr::Call(name, args) => {
            let is_tail_self = in_tail && name == fn_name && args.len() == arity;
            if name == fn_name && !is_tail_self {
                stats.non_tail_self_calls += 1;
            }
            for arg in args {
                scan_expr_recursion(arg, fn_name, arity, false, stats);
            }
        }
        Expr::If(cond, then_block, else_block) => {
            scan_expr_recursion(cond, fn_name, arity, false, stats);
            scan_block_recursion(then_block, fn_name, arity, in_tail, stats);
            scan_block_recursion(else_block, fn_name, arity, in_tail, stats);
        }
        Expr::ArrayLit(items) => {
            for item in items {
                scan_expr_recursion(item, fn_name, arity, false, stats);
            }
        }
        Expr::RecordLit(fields) => {
            for (_, value) in fields {
                scan_expr_recursion(value, fn_name, arity, false, stats);
            }
        }
        Expr::EnumConstruct { payload, .. } => {
            if let Some(payload) = payload {
                scan_expr_recursion(payload, fn_name, arity, false, stats);
            }
        }
        Expr::Match(target, arms) => {
            scan_expr_recursion(target, fn_name, arity, false, stats);
            for arm in arms {
                scan_block_recursion(&arm.body, fn_name, arity, false, stats);
            }
        }
    }
}

fn scan_block_recursion(
    block: &Block,
    fn_name: &str,
    arity: usize,
    in_tail: bool,
    stats: &mut RecursionStats,
) {
    for stmt in block {
        stats.nodes += 1;
        match stmt {
            Stmt::Let { expr, .. } | Stmt::Assign { expr, .. } | Stmt::ExprStmt(expr) => {
                scan_expr_recursion(expr, fn_name, arity, false, stats);
            }
            Stmt::FinalExpr(expr) => {
                scan_expr_recursion(expr, fn_name, arity, in_tail, stats);
            }
            Stmt::Return(expr) => {
                scan_expr_recursion(expr, fn_name, arity, true, stats);
            }
            Stmt::While { cond, body } => {
                stats.has_while = true;
                scan_expr_recursion(cond, fn_name, arity, false, stats);
                scan_block_recursion(body, fn_name, arity, false, stats);
            }
            Stmt::IndexAssign { array, index, expr } => {
                scan_expr_recursion(array, fn_name, arity, false, stats);
                scan_expr_recursion(index, fn_name, arity, false, stats);
                scan_expr_recursion(expr, fn_name, arity, false, stats);
            }
            Stmt::Break | Stmt::Continue => {}
        }
    }
}

fn recursive_inline_depth(function: &Function) -> usize {
    if function.name == "main"
        || is_llvm_builtin_name(&function.name)
        || function
            .params
            .iter()
            .any(|param| matches!(param.typ, Type::Borrow { .. }))
    {
        return 0;
    }
    let mut stats = RecursionStats::default();
    scan_block_recursion(&function.body, &function.name, function.params.len(), true, &mut stats);
    if stats.has_while || stats.non_tail_self_calls == 0 {
        return 0;
    }
    if stats.nodes <= 30 && stats.non_tail_self_calls <= 3 {
        2
    } else if stats.nodes <= 45 && stats.non_tail_self_calls <= 4 {
        1
    } else {
        0
    }
}



fn expr_calls_function(expr: &Expr, name: &str) -> bool {
    match expr {
        Expr::IntLit(_) | Expr::I64Lit(_) | Expr::BoolLit(_) | Expr::StringLit(_) | Expr::Var(_) => false,
        Expr::Unary(_, inner)
        | Expr::TupleIndex(inner, _)
        | Expr::Field(inner, _)
        | Expr::Borrow { target: inner, .. } => {
            expr_calls_function(inner, name)
        }
        Expr::Binary(_, left, right) | Expr::Index(left, right) => {
            expr_calls_function(left, name) || expr_calls_function(right, name)
        }
        Expr::Call(call_name, args) => {
            call_name == name || args.iter().any(|arg| expr_calls_function(arg, name))
        }
        Expr::If(cond, then_block, else_block) => {
            expr_calls_function(cond, name)
                || block_calls_function(then_block, name)
                || block_calls_function(else_block, name)
        }
        Expr::ArrayLit(items) => items.iter().any(|item| expr_calls_function(item, name)),
        Expr::RecordLit(fields) => fields.iter().any(|(_, value)| expr_calls_function(value, name)),
        Expr::EnumConstruct { payload, .. } => payload
            .as_ref()
            .is_some_and(|payload| expr_calls_function(payload, name)),
        Expr::Match(target, arms) => {
            expr_calls_function(target, name)
                || arms.iter().any(|arm| block_calls_function(&arm.body, name))
        }
    }
}

fn block_calls_function(block: &Block, name: &str) -> bool {
    block.iter().any(|stmt| match stmt {
        Stmt::Let { expr, .. }
        | Stmt::Assign { expr, .. }
        | Stmt::Return(expr)
        | Stmt::ExprStmt(expr)
        | Stmt::FinalExpr(expr) => expr_calls_function(expr, name),
        Stmt::While { cond, body } => {
            expr_calls_function(cond, name) || block_calls_function(body, name)
        }
        Stmt::IndexAssign { array, index, expr } => {
            expr_calls_function(array, name)
                || expr_calls_function(index, name)
                || expr_calls_function(expr, name)
        }
        Stmt::Break | Stmt::Continue => false,
    })
}

fn memoization_candidate(function: &Function) -> bool {
    function.effects.is_empty()
        && function.params.len() == 1
        && function.params[0].typ == Type::I32
        && function.return_type == Type::I32
        && function.name != "main"
        && block_calls_function(&function.body, &function.name)
}

fn compile_memo_wrapper(function: &Function) -> String {
    let name = &function.name;
    format!(
        r#"@heme_memo_{name} = internal global [3072 x i32] zeroinitializer

define internal i32 @heme_{name}(i32 %arg_value) {{
entry:
  %masked = and i32 %arg_value, 1023
  %slotbase = mul i32 %masked, 3
  %base64 = zext i32 %slotbase to i64
  %validptr = getelementptr [3072 x i32], [3072 x i32]* @heme_memo_{name}, i64 0, i64 %base64
  %keyindex = add i64 %base64, 1
  %keyptr = getelementptr [3072 x i32], [3072 x i32]* @heme_memo_{name}, i64 0, i64 %keyindex
  %valid = load i32, i32* %validptr
  %hasvalue = icmp ne i32 %valid, 0
  br i1 %hasvalue, label %checkkey, label %miss

checkkey:
  %key = load i32, i32* %keyptr
  %samekey = icmp eq i32 %key, %arg_value
  br i1 %samekey, label %hit, label %miss

hit:
  %valueindex = add i64 %base64, 2
  %valueptr = getelementptr [3072 x i32], [3072 x i32]* @heme_memo_{name}, i64 0, i64 %valueindex
  %cached = load i32, i32* %valueptr
  ret i32 %cached

miss:
  %result = call i32 @heme_impl_{name}(i32 %arg_value)
  store i32 1, i32* %validptr
  store i32 %arg_value, i32* %keyptr
  %resultindex = add i64 %base64, 2
  %resultptr = getelementptr [3072 x i32], [3072 x i32]* @heme_memo_{name}, i64 0, i64 %resultindex
  store i32 %result, i32* %resultptr
  ret i32 %result
}}

"#
    )
}

fn collect_expr_strings(expr: &Expr, literals: &mut Vec<String>) {
    match expr {
        Expr::StringLit(value) => {
            if !literals.iter().any(|existing| existing == value) {
                literals.push(value.clone());
            }
        }
        Expr::IntLit(_) | Expr::I64Lit(_) | Expr::BoolLit(_) | Expr::Var(_) => {}
        Expr::Unary(_, inner)
        | Expr::TupleIndex(inner, _)
        | Expr::Field(inner, _)
        | Expr::Borrow { target: inner, .. } => {
            collect_expr_strings(inner, literals);
        }
        Expr::Binary(_, left, right) | Expr::Index(left, right) => {
            collect_expr_strings(left, literals);
            collect_expr_strings(right, literals);
        }
        Expr::Call(_, args) | Expr::ArrayLit(args) => {
            for arg in args {
                collect_expr_strings(arg, literals);
            }
        }
        Expr::If(cond, then_block, else_block) => {
            collect_expr_strings(cond, literals);
            collect_block_strings(then_block, literals);
            collect_block_strings(else_block, literals);
        }
        Expr::RecordLit(fields) => {
            for (_, value) in fields {
                collect_expr_strings(value, literals);
            }
        }
        Expr::EnumConstruct { payload, .. } => {
            if let Some(payload) = payload {
                collect_expr_strings(payload, literals);
            }
        }
        Expr::Match(target, arms) => {
            collect_expr_strings(target, literals);
            for arm in arms {
                collect_block_strings(&arm.body, literals);
            }
        }
    }
}

fn collect_block_strings(block: &Block, literals: &mut Vec<String>) {
    for stmt in block {
        match stmt {
            Stmt::Let { expr, .. }
            | Stmt::Assign { expr, .. }
            | Stmt::Return(expr)
            | Stmt::ExprStmt(expr)
            | Stmt::FinalExpr(expr) => collect_expr_strings(expr, literals),
            Stmt::While { cond, body } => {
                collect_expr_strings(cond, literals);
                collect_block_strings(body, literals);
            }
            Stmt::IndexAssign { array, index, expr } => {
                collect_expr_strings(array, literals);
                collect_expr_strings(index, literals);
                collect_expr_strings(expr, literals);
            }
            Stmt::Break | Stmt::Continue => {}
        }
    }
}

fn llvm_bytes_literal(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("\\{byte:02X}")).collect()
}

fn collect_string_globals(module: &ModuleAst) -> StringGlobals {
    let mut ordered = Vec::new();
    for function in &module.functions {
        collect_block_strings(&function.body, &mut ordered);
    }
    let mut literals = HashMap::new();
    let mut definitions = String::new();
    for (index, value) in ordered.iter().enumerate() {
        let name = format!(".str{index}");
        let content = value.as_bytes();
        let mut bytes = (content.len() as u32).to_le_bytes().to_vec();
        bytes.extend_from_slice(content);
        bytes.push(0);
        definitions.push_str(&format!(
            "@{name} = private constant [{} x i8] c\"{}\"\n",
            bytes.len(),
            llvm_bytes_literal(&bytes)
        ));
        literals.insert(value.clone(), (name, bytes.len()));
    }
    if !definitions.is_empty() {
        definitions.push('\n');
    }
    StringGlobals { literals, definitions }
}

const MAIN_WRAPPER_IR: &str = r#"
module asm ".globl _start\0A_start:\0A  movq (%rsp), %rdi\0A  leaq 8(%rsp), %rsi\0A  andq $-16, %rsp\0A  call heme_start\0A"

define void @heme_start(i64 %argc64, i8** %argv) {
entry:
  %argc = trunc i64 %argc64 to i32
  store i32 %argc, i32* @heme_argc
  store i8** %argv, i8*** @heme_argv
  %result = call i32 @heme_user_main()
  %exitcode = zext i32 %result to i64
  %exit = call i64 @heme_rt_syscall(i64 231, i64 %exitcode, i64 0, i64 0, i64 0, i64 0, i64 0)
  unreachable
}
"#;

const LLVM_RUNTIME_IR: &str = r#"
@heme_argc = internal global i32 0
@heme_argv = internal global i8** null
@heme_heap_base = internal global i8* null
@heme_heap_offset = internal global i64 0
@heme_heap_end = internal global i64 0

define internal i64 @heme_rt_syscall(i64 %num, i64 %a1, i64 %a2, i64 %a3, i64 %a4, i64 %a5, i64 %a6) {
entry:
  %ret = call i64 asm sideeffect "syscall", "={rax},{rax},{rdi},{rsi},{rdx},{r10},{r8},{r9},~{rcx},~{r11},~{memory}"(i64 %num, i64 %a1, i64 %a2, i64 %a3, i64 %a4, i64 %a5, i64 %a6)
  ret i64 %ret
}

define internal void @abort() {
entry:
  %exit = call i64 @heme_rt_syscall(i64 231, i64 134, i64 0, i64 0, i64 0, i64 0, i64 0)
  unreachable
}

define internal i8* @heme_rt_malloc(i64 %size) {
entry:
  %aligned0 = add i64 %size, 15
  %aligned = and i64 %aligned0, -16
  %offset = load i64, i64* @heme_heap_offset
  %end = load i64, i64* @heme_heap_end
  %remaining = sub i64 %end, %offset
  %fits = icmp uge i64 %remaining, %aligned
  br i1 %fits, label %current, label %grow

current:
  %base = load i8*, i8** @heme_heap_base
  %ptr = getelementptr i8, i8* %base, i64 %offset
  %newoffset = add i64 %offset, %aligned
  store i64 %newoffset, i64* @heme_heap_offset
  ret i8* %ptr

grow:
  %big = icmp ugt i64 %aligned, 1048576
  %capacity = select i1 %big, i64 %aligned, i64 1048576
  %mapint = call i64 @heme_rt_syscall(i64 9, i64 0, i64 %capacity, i64 3, i64 34, i64 -1, i64 0)
  %map = inttoptr i64 %mapint to i8*
  store i8* %map, i8** @heme_heap_base
  store i64 %aligned, i64* @heme_heap_offset
  store i64 %capacity, i64* @heme_heap_end
  ret i8* %map
}

define i8* @memcpy(i8* %dst, i8* %src, i64 %len) {
entry:
  %dstint = ptrtoint i8* %dst to i64
  %srcint = ptrtoint i8* %src to i64
  call void asm sideeffect "rep movsb", "{rdi},{rsi},{rcx},~{memory},~{flags}"(i64 %dstint, i64 %srcint, i64 %len)
  ret i8* %dst
}

define i8* @memset(i8* %dst, i32 %value, i64 %len) {
entry:
  %dstint = ptrtoint i8* %dst to i64
  call void asm sideeffect "rep stosb", "{rdi},{eax},{rcx},~{memory},~{flags}"(i64 %dstint, i32 %value, i64 %len)
  ret i8* %dst
}

define i8* @memmove(i8* %dst, i8* %src, i64 %len) {
entry:
  %dstint = ptrtoint i8* %dst to i64
  %srcint = ptrtoint i8* %src to i64
  %forward = icmp ult i64 %dstint, %srcint
  br i1 %forward, label %copy_forward, label %copy_backward

copy_forward:
  call void @heme_rt_memcpy(i8* %dst, i8* %src, i64 %len)
  ret i8* %dst

copy_backward:
  br label %loop

loop:
  %index = phi i64 [ %len, %copy_backward ], [ %next, %body ]
  %done = icmp eq i64 %index, 0
  br i1 %done, label %finish, label %body

body:
  %next = sub i64 %index, 1
  %srcptr = getelementptr i8, i8* %src, i64 %next
  %dstptr = getelementptr i8, i8* %dst, i64 %next
  %byte = load i8, i8* %srcptr
  store i8 %byte, i8* %dstptr
  br label %loop

finish:
  ret i8* %dst
}

define internal void @heme_rt_memcpy(i8* %dst, i8* %src, i64 %len) {
entry:
  br label %loop

loop:
  %index = phi i64 [ 0, %entry ], [ %next, %body ]
  %done = icmp uge i64 %index, %len
  br i1 %done, label %finish, label %body

body:
  %srcptr = getelementptr i8, i8* %src, i64 %index
  %dstptr = getelementptr i8, i8* %dst, i64 %index
  %byte = load i8, i8* %srcptr
  store i8 %byte, i8* %dstptr
  %next = add i64 %index, 1
  br label %loop

finish:
  ret void
}

define internal i64 @heme_rt_strlen(i8* %text) {
entry:
  br label %loop

loop:
  %index = phi i64 [ 0, %entry ], [ %next, %body ]
  %ptr = getelementptr i8, i8* %text, i64 %index
  %byte = load i8, i8* %ptr
  %done = icmp eq i8 %byte, 0
  br i1 %done, label %finish, label %body

body:
  %next = add i64 %index, 1
  br label %loop

finish:
  ret i64 %index
}

define internal i32 @heme_rt_memcmp(i8* %left, i8* %right, i64 %len) {
entry:
  br label %loop

loop:
  %index = phi i64 [ 0, %entry ], [ %next, %continue ]
  %done = icmp uge i64 %index, %len
  br i1 %done, label %equal, label %body

body:
  %leftptr = getelementptr i8, i8* %left, i64 %index
  %rightptr = getelementptr i8, i8* %right, i64 %index
  %leftbyte = load i8, i8* %leftptr
  %rightbyte = load i8, i8* %rightptr
  %same = icmp eq i8 %leftbyte, %rightbyte
  br i1 %same, label %continue, label %different

continue:
  %next = add i64 %index, 1
  br label %loop

different:
  %leftwide = zext i8 %leftbyte to i32
  %rightwide = zext i8 %rightbyte to i32
  %difference = sub i32 %leftwide, %rightwide
  ret i32 %difference

equal:
  ret i32 0
}

define internal i8* @heme_rt_alloc_string(i32 %len) {
entry:
  %wide = zext i32 %len to i64
  %size = add i64 %wide, 5
  %raw = call i8* @heme_rt_malloc(i64 %size)
  %lenptr = bitcast i8* %raw to i32*
  store i32 %len, i32* %lenptr
  ret i8* %raw
}

define internal i32 @heme_rt_arg_count() {
entry:
  %count = load i32, i32* @heme_argc
  ret i32 %count
}

define internal i8* @heme_rt_arg(i32 %index) {
entry:
  %argc = load i32, i32* @heme_argc
  %nonnegative = icmp sge i32 %index, 0
  %inrange = icmp slt i32 %index, %argc
  %validindex = and i1 %nonnegative, %inrange
  br i1 %validindex, label %valid, label %invalid

valid:
  %argv = load i8**, i8*** @heme_argv
  %index64 = sext i32 %index to i64
  %slot = getelementptr i8*, i8** %argv, i64 %index64
  %cstr = load i8*, i8** %slot
  %len64 = call i64 @heme_rt_strlen(i8* %cstr)
  %len32 = trunc i64 %len64 to i32
  %out = call i8* @heme_rt_alloc_string(i32 %len32)
  %dst = getelementptr i8, i8* %out, i64 4
  call void @heme_rt_memcpy(i8* %dst, i8* %cstr, i64 %len64)
  %nul = getelementptr i8, i8* %dst, i64 %len64
  store i8 0, i8* %nul
  ret i8* %out

invalid:
  %empty = call i8* @heme_rt_alloc_string(i32 0)
  ret i8* %empty
}

define internal void @heme_rt_print(i8* %text) {
entry:
  %lenptr = bitcast i8* %text to i32*
  %len32 = load i32, i32* %lenptr
  %len64 = zext i32 %len32 to i64
  %data = getelementptr i8, i8* %text, i64 4
  br label %printloop

printloop:
  %offset = phi i64 [ 0, %entry ], [ %nextoffset, %printcheck ]
  %remaining = sub i64 %len64, %offset
  %dest = getelementptr i8, i8* %data, i64 %offset
  %destint = ptrtoint i8* %dest to i64
  %chunk = call i64 @heme_rt_syscall(i64 1, i64 1, i64 %destint, i64 %remaining, i64 0, i64 0, i64 0)
  %printfailed = icmp sle i64 %chunk, 0
  br i1 %printfailed, label %printcheckzero, label %printcheck

printcheckzero:
  %emptywrite = icmp eq i64 %remaining, 0
  br i1 %emptywrite, label %printdone, label %printfail

printcheck:
  %nextoffset = add i64 %offset, %chunk
  %atend = icmp eq i64 %nextoffset, %len64
  br i1 %atend, label %printdone, label %printloop

printdone:
  ret void

printfail:
  call void @abort()
  unreachable
}

define internal i8* @heme_rt_concat(i8* %left, i8* %right) {
entry:
  %leftlenptr = bitcast i8* %left to i32*
  %leftlen = load i32, i32* %leftlenptr
  %rightlenptr = bitcast i8* %right to i32*
  %rightlen = load i32, i32* %rightlenptr
  %totallen = add i32 %leftlen, %rightlen
  %out = call i8* @heme_rt_alloc_string(i32 %totallen)
  %dst = getelementptr i8, i8* %out, i64 4
  %leftdata = getelementptr i8, i8* %left, i64 4
  %leftwide = zext i32 %leftlen to i64
  call void @heme_rt_memcpy(i8* %dst, i8* %leftdata, i64 %leftwide)
  %rightdst = getelementptr i8, i8* %dst, i64 %leftwide
  %rightdata = getelementptr i8, i8* %right, i64 4
  %rightwide = zext i32 %rightlen to i64
  call void @heme_rt_memcpy(i8* %rightdst, i8* %rightdata, i64 %rightwide)
  %totalwide = zext i32 %totallen to i64
  %nul = getelementptr i8, i8* %dst, i64 %totalwide
  store i8 0, i8* %nul
  ret i8* %out
}

define internal i8* @heme_rt_substring(i8* %text, i32 %start, i32 %len) {
entry:
  %lenptr = bitcast i8* %text to i32*
  %textlen = load i32, i32* %lenptr
  %startnegative = icmp slt i32 %start, 0
  %lennegative = icmp slt i32 %len, 0
  %end = add i32 %start, %len
  %toolong = icmp sgt i32 %end, %textlen
  %badstart = or i1 %startnegative, %lennegative
  %invalid = or i1 %badstart, %toolong
  br i1 %invalid, label %invalidblock, label %valid

valid:
  %out = call i8* @heme_rt_alloc_string(i32 %len)
  %dst = getelementptr i8, i8* %out, i64 4
  %startwide = sext i32 %start to i64
  %sourcebase = getelementptr i8, i8* %text, i64 4
  %source = getelementptr i8, i8* %sourcebase, i64 %startwide
  %lenwide = zext i32 %len to i64
  call void @heme_rt_memcpy(i8* %dst, i8* %source, i64 %lenwide)
  %nul = getelementptr i8, i8* %dst, i64 %lenwide
  store i8 0, i8* %nul
  ret i8* %out

invalidblock:
  call void @abort()
  unreachable
}

define internal i1 @heme_rt_streq(i8* %left, i8* %right) {
entry:
  %leftlenptr = bitcast i8* %left to i32*
  %leftlen = load i32, i32* %leftlenptr
  %rightlenptr = bitcast i8* %right to i32*
  %rightlen = load i32, i32* %rightlenptr
  %samlen = icmp eq i32 %leftlen, %rightlen
  br i1 %samlen, label %compare, label %different

compare:
  %leftdata = getelementptr i8, i8* %left, i64 4
  %rightdata = getelementptr i8, i8* %right, i64 4
  %lenwide = zext i32 %leftlen to i64
  %cmp = call i32 @heme_rt_memcmp(i8* %leftdata, i8* %rightdata, i64 %lenwide)
  %samecontent = icmp eq i32 %cmp, 0
  br label %merge

different:
  br label %merge

merge:
  %same = phi i1 [ %samecontent, %compare ], [ false, %different ]
  ret i1 %same
}

define internal i8* @heme_rt_byte_string(i32 %value) {
entry:
  %out = call i8* @heme_rt_alloc_string(i32 1)
  %byte = trunc i32 %value to i8
  %dst = getelementptr i8, i8* %out, i64 4
  store i8 %byte, i8* %dst
  %nul = getelementptr i8, i8* %out, i64 5
  store i8 0, i8* %nul
  ret i8* %out
}

define internal i8* @heme_rt_bytepack(i8* %array) {
entry:
  %lenptr = bitcast i8* %array to i64*
  %len64 = load i64, i64* %lenptr
  %len32 = trunc i64 %len64 to i32
  %out = call i8* @heme_rt_alloc_string(i32 %len32)
  br label %loop

loop:
  %index = phi i64 [ 0, %entry ], [ %next, %body ]
  %done = icmp uge i64 %index, %len64
  br i1 %done, label %finish, label %body

body:
  %scaled = mul i64 %index, 4
  %offset = add i64 %scaled, 8
  %srcbytes = getelementptr i8, i8* %array, i64 %offset
  %srcptr = bitcast i8* %srcbytes to i32*
  %value = load i32, i32* %srcptr
  %byte = trunc i32 %value to i8
  %dstbase = getelementptr i8, i8* %out, i64 4
  %dst = getelementptr i8, i8* %dstbase, i64 %index
  store i8 %byte, i8* %dst
  %next = add i64 %index, 1
  br label %loop

finish:
  %nulbase = getelementptr i8, i8* %out, i64 4
  %nul = getelementptr i8, i8* %nulbase, i64 %len64
  store i8 0, i8* %nul
  ret i8* %out
}

define internal i8* @heme_rt_cstring(i8* %text) {
entry:
  %lenptr = bitcast i8* %text to i32*
  %len32 = load i32, i32* %lenptr
  %len64 = zext i32 %len32 to i64
  %size = add i64 %len64, 1
  %raw = call i8* @heme_rt_malloc(i64 %size)
  %src = getelementptr i8, i8* %text, i64 4
  call void @heme_rt_memcpy(i8* %raw, i8* %src, i64 %len64)
  %nul = getelementptr i8, i8* %raw, i64 %len64
  store i8 0, i8* %nul
  ret i8* %raw
}

define internal i8* @heme_rt_read_file(i8* %path) {
entry:
  %cpath = call i8* @heme_rt_cstring(i8* %path)
  %cpathint = ptrtoint i8* %cpath to i64
  %fd = call i64 @heme_rt_syscall(i64 257, i64 -100, i64 %cpathint, i64 0, i64 0, i64 0, i64 0)
  %opened = icmp sge i64 %fd, 0
  br i1 %opened, label %openedfile, label %failed

openedfile:
  %end = call i64 @heme_rt_syscall(i64 8, i64 %fd, i64 0, i64 2, i64 0, i64 0, i64 0)
  %validend = icmp sge i64 %end, 0
  br i1 %validend, label %readblock, label %closefailed

readblock:
  %start = call i64 @heme_rt_syscall(i64 8, i64 %fd, i64 0, i64 0, i64 0, i64 0, i64 0)
  %len32 = trunc i64 %end to i32
  %out = call i8* @heme_rt_alloc_string(i32 %len32)
  %data = getelementptr i8, i8* %out, i64 4
  br label %readloop

readloop:
  %offset = phi i64 [ 0, %readblock ], [ %nextoffset, %readmore ]
  %remaining = sub i64 %end, %offset
  %dest = getelementptr i8, i8* %data, i64 %offset
  %destint = ptrtoint i8* %dest to i64
  %chunk = call i64 @heme_rt_syscall(i64 0, i64 %fd, i64 %destint, i64 %remaining, i64 0, i64 0, i64 0)
  %readfailed = icmp slt i64 %chunk, 0
  br i1 %readfailed, label %closefailed, label %readcheck

readcheck:
  %eof = icmp eq i64 %chunk, 0
  br i1 %eof, label %readdone, label %readmore

readmore:
  %nextoffset = add i64 %offset, %chunk
  %atend = icmp eq i64 %nextoffset, %end
  br i1 %atend, label %readdone, label %readloop

readdone:
  %finaloffset = phi i64 [ %offset, %readcheck ], [ %nextoffset, %readmore ]
  %final32 = trunc i64 %finaloffset to i32
  %outlenptr = bitcast i8* %out to i32*
  store i32 %final32, i32* %outlenptr
  %finalnul = getelementptr i8, i8* %data, i64 %finaloffset
  store i8 0, i8* %finalnul
  %closed = call i64 @heme_rt_syscall(i64 3, i64 %fd, i64 0, i64 0, i64 0, i64 0, i64 0)
  ret i8* %out

closefailed:
  %closedbad = call i64 @heme_rt_syscall(i64 3, i64 %fd, i64 0, i64 0, i64 0, i64 0, i64 0)
  call void @abort()
  unreachable

failed:
  call void @abort()
  unreachable
}

define internal void @heme_rt_write_file(i8* %path, i8* %text) {
entry:
  %cpath = call i8* @heme_rt_cstring(i8* %path)
  %cpathint = ptrtoint i8* %cpath to i64
  %fd = call i64 @heme_rt_syscall(i64 257, i64 -100, i64 %cpathint, i64 577, i64 420, i64 0, i64 0)
  %opened = icmp sge i64 %fd, 0
  br i1 %opened, label %writeblock, label %failed

writeblock:
  %lenptr = bitcast i8* %text to i32*
  %len32 = load i32, i32* %lenptr
  %len64 = zext i32 %len32 to i64
  %data = getelementptr i8, i8* %text, i64 4
  br label %writeloop

writeloop:
  %offset = phi i64 [ 0, %writeblock ], [ %nextoffset, %writecheck ]
  %remaining = sub i64 %len64, %offset
  %dest = getelementptr i8, i8* %data, i64 %offset
  %destint = ptrtoint i8* %dest to i64
  %chunk = call i64 @heme_rt_syscall(i64 1, i64 %fd, i64 %destint, i64 %remaining, i64 0, i64 0, i64 0)
  %writefailed = icmp sle i64 %chunk, 0
  br i1 %writefailed, label %writecheckzero, label %writecheck

writecheckzero:
  %emptywrite = icmp eq i64 %remaining, 0
  br i1 %emptywrite, label %writedone, label %closewritefailed

writecheck:
  %nextoffset = add i64 %offset, %chunk
  %atend = icmp eq i64 %nextoffset, %len64
  br i1 %atend, label %writedone, label %writeloop

writedone:
  %closed = call i64 @heme_rt_syscall(i64 3, i64 %fd, i64 0, i64 0, i64 0, i64 0, i64 0)
  ret void

closewritefailed:
  %closedbadwrite = call i64 @heme_rt_syscall(i64 3, i64 %fd, i64 0, i64 0, i64 0, i64 0, i64 0)
  call void @abort()
  unreachable

failed:
  call void @abort()
  unreachable
}
"#;

pub fn compile_llvm_ir(module: &ModuleAst) -> Result<String> {
    let Some(main_function) = module.functions.iter().find(|function| function.name == "main") else {
        return err("llvm backend requires a main function");
    };
    if main_function.return_type != Type::I32 {
        return err("llvm backend currently requires main to return i32");
    }
    let strings = collect_string_globals(module);
    let mut out = String::from("target triple = \"x86_64-pc-linux-gnu\"\n\n");
    out.push_str(&strings.definitions);
    let memoized: HashSet<String> = module
        .functions
        .iter()
        .filter(|function| memoization_candidate(function))
        .map(|function| function.name.clone())
        .collect();
    for function in &module.functions {
        if memoized.contains(&function.name) {
            out.push_str(&compile_memo_wrapper(function));
            let mut implementation = function.clone();
            implementation.name = format!("__unused_{}", function.name);
            out.push_str(&compile_function(
                module,
                &implementation,
                &strings,
                Some(&format!("heme_impl_{}", function.name)),
                None,
                "nounwind",
            )?);
        } else {
            let depth = recursive_inline_depth(function);
            let base_symbol = format!("heme_{}", function.name);
            if depth == 2 {
                let inline1 = format!("heme.inline1.{}", function.name);
                let inline2 = format!("heme.inline2.{}", function.name);
                out.push_str(&compile_function(
                    module,
                    function,
                    &strings,
                    Some(&inline1),
                    Some((function.name.clone(), base_symbol.clone())),
                    "alwaysinline nounwind",
                )?);
                out.push_str(&compile_function(
                    module,
                    function,
                    &strings,
                    Some(&inline2),
                    Some((function.name.clone(), inline1)),
                    "alwaysinline nounwind",
                )?);
                out.push_str(&compile_function(
                    module,
                    function,
                    &strings,
                    None,
                    Some((function.name.clone(), inline2)),
                    "nounwind",
                )?);
            } else if depth == 1 {
                let inline1 = format!("heme.inline1.{}", function.name);
                out.push_str(&compile_function(
                    module,
                    function,
                    &strings,
                    Some(&inline1),
                    Some((function.name.clone(), base_symbol)),
                    "alwaysinline nounwind",
                )?);
                out.push_str(&compile_function(
                    module,
                    function,
                    &strings,
                    None,
                    Some((function.name.clone(), inline1)),
                    "nounwind",
                )?);
            } else {
                out.push_str(&compile_function(
                    module,
                    function,
                    &strings,
                    None,
                    None,
                    "nounwind",
                )?);
            }
        }
    }
    out.push_str(LLVM_RUNTIME_IR);
    out.push_str(MAIN_WRAPPER_IR);
    out.push_str("!0 = !{}\n");
    Ok(out)
}

pub fn write_llvm_executable(module: &ModuleAst, output: &Path) -> Result<()> {
    write_llvm_executable_with_cpu(module, output, None)
}

pub fn write_llvm_executable_with_cpu(
    module: &ModuleAst,
    output: &Path,
    cpu: Option<&str>,
) -> Result<()> {
    let ir = compile_llvm_ir(module)?;
    let ir_path = output.with_extension("ll");
    fs::write(&ir_path, ir)
        .map_err(|e| CompileError(format!("failed to write {}: {e}", ir_path.display())))?;
    let mut cmd = Command::new("clang");
    cmd.arg("-O3");
    if let Some(target_cpu) = cpu {
        cmd.arg(format!("-march={target_cpu}"));
    }
    let status = cmd
        .arg("-nostdlib")
        .arg("-static")
        .arg("-Wl,-z,noseparate-code")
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
