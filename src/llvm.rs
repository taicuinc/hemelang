use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::process::Command;

mod affine;
mod reachable;
mod simd;

use crate::compiler::affine::{match_affine_i32_step, match_i32_const, match_increment_by_one};
use crate::compiler::{
    collect_free_vars_block, heap_scoped_functions, peel_borrow, sys_bytes_result_type, sys_pipe_result_type, sys_statx_result_type, sys_wait_result_type, Block,
    CompileError, EnumDecl, Expr, ForeignFunction, Function, ModuleAst, Stmt, Type,
};

/// Run a compiler tool in its native architecture. Under Rosetta, the
/// system clang and ar shims can otherwise request the Intel slice of
/// libxcrun even when the installed developer tools are arm64-only.
/// The output architecture is selected separately with clang's -arch.
pub fn toolchain_command(tool: &str) -> Command {
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        let mut command = Command::new("/usr/bin/arch");
        command.args(["-arm64", "-x86_64", tool]);
        command
    }
    #[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
    Command::new(tool)
}

pub type Result<T> = std::result::Result<T, CompileError>;

fn err<T>(message: impl Into<String>) -> Result<T> {
    Err(CompileError(message.into()))
}

// A unit result has no LLVM value. As an operand (parameter, local or
// aggregate field) it has the same singleton representation as in Wasm.
fn llvm_result_type(typ: &Type) -> Result<&'static str> {
    if *typ == Type::Unit {
        Ok("void")
    } else {
        llvm_type(typ)
    }
}

// Small homogeneous floating-point aggregates have no observable identity.
// Use an LLVM array rather than a vector so a three-component value has
// stride 3 * sizeof(T), including in par_map buffers. LLVM can pass these
// aggregates in registers or scalarize them after inlining.
fn float_product(typ: &Type) -> Option<(&'static str, u64)> {
    let (first, len) = match peel_borrow(typ) {
        Type::Tuple(items) if (2..=4).contains(&items.len()) => {
            let first = &items[0];
            if !items.iter().all(|ty| ty == first) { return None; }
            (first, items.len())
        }
        Type::Record(fields) if (2..=4).contains(&fields.len()) => {
            let first = &fields[0].1;
            if !fields.iter().all(|(_, ty)| ty == first) { return None; }
            (first, fields.len())
        }
        _ => return None,
    };
    match (first, len) {
        (Type::F32, 2) => Some(("[2 x float]", 8)),
        (Type::F32, 3) => Some(("[3 x float]", 12)),
        (Type::F32, 4) => Some(("[4 x float]", 16)),
        (Type::F64, 2) => Some(("[2 x double]", 16)),
        (Type::F64, 3) => Some(("[3 x double]", 24)),
        (Type::F64, 4) => Some(("[4 x double]", 32)),
        _ => None,
    }
}

fn llvm_type(typ: &Type) -> Result<&'static str> {
    if let Some((llvm, _)) = float_product(typ) {
        return Ok(llvm);
    }
    match peel_borrow(typ) {
        Type::I32 => Ok("i32"),
        Type::I64 => Ok("i64"),
        Type::F32 => Ok("float"),
        Type::F64 => Ok("double"),
        Type::Bool => Ok("i1"),
        Type::Str
        | Type::Ptr
        | Type::Array(_, _)
        | Type::Slice(_)
        | Type::MutSlice(_)
        | Type::Tuple(_)
        | Type::Record(_)
        | Type::Enum(_) => Ok("i8*"),
        Type::Unit => Ok("i32"),
        other => err(format!(
            "llvm backend does not yet support {} values",
            other.as_str()
        )),
    }
}

fn zero_value(typ: &Type) -> Result<&'static str> {
    if float_product(typ).is_some() {
        return Ok("zeroinitializer");
    }
    match peel_borrow(typ) {
        Type::I32 | Type::I64 | Type::Unit => Ok("0"),
        Type::F32 | Type::F64 => Ok("0.0"),
        Type::Bool => Ok("false"),
        Type::Str
        | Type::Ptr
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
        Type::I32 | Type::I64 => Ok(()),
        other => err(format!(
            "llvm arithmetic requires integers, got {}",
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

// The type checker only constructs a fixed array from exactly this many
// elements. Slices, dynamic indices and invalid literals keep their trap.
fn fixed_index_in_bounds(array: &Type, index: &Expr) -> bool {
    matches!((peel_borrow(array), index),
        (Type::Array(_, len), Expr::IntLit(i)) if *i >= 0 && (*i as usize) < *len)
}

fn element_stride(typ: &Type) -> Result<u64> {
    if let Some((_, bytes)) = float_product(typ) {
        return Ok(bytes);
    }
    match peel_borrow(typ) {
        Type::I32 | Type::F32 | Type::Bool => Ok(4),
        Type::I64
        | Type::F64
        | Type::Str
        | Type::Ptr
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

/// Whole-program tables that every function shares.
struct Globals<'m> {
    literals: HashMap<String, (String, usize)>,
    definitions: String,
    signatures: HashMap<&'m str, (Vec<Type>, Type)>,
    foreigns: HashMap<&'m str, &'m ForeignFunction>,
    enums: HashMap<&'m str, &'m EnumDecl>,
}

struct TailRecursionContext {
    fn_name: String,
    return_type: Type,
    param_slots: Vec<(String, Type)>,
    loop_label: String,
}

struct FunctionCompiler<'m> {
    _module: &'m ModuleAst,
    globals: &'m Globals<'m>,
    allocas: String,
    body: String,
    scopes: Vec<HashMap<String, Binding>>,
    temp: usize,
    label: usize,
    terminated: bool,
    loops: Vec<(String, String)>,
    tail_rec: Option<TailRecursionContext>,
    self_call_target: Option<(String, String)>,
    fn_symbol: String,
    par_counter: usize,
    extra_functions: Vec<String>,
    proven_index_exprs: HashSet<usize>,
    proven_index_stmts: HashSet<usize>,
    proven_nsw_add_exprs: HashSet<usize>,
}

impl<'m> FunctionCompiler<'m> {
    fn new(module: &'m ModuleAst, globals: &'m Globals<'m>) -> Self {
        Self {
            _module: module,
            globals,
            allocas: String::new(),
            body: String::new(),
            scopes: vec![HashMap::new()],
            temp: 0,
            label: 0,
            terminated: false,
            loops: Vec::new(),
            tail_rec: None,
            self_call_target: None,
            fn_symbol: String::new(),
            par_counter: 0,
            extra_functions: Vec::new(),
            proven_index_exprs: HashSet::new(),
            proven_index_stmts: HashSet::new(),
            proven_nsw_add_exprs: HashSet::new(),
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
            Expr::F32Lit(_) => Ok(Type::F32),
            Expr::F64Lit(_) => Ok(Type::F64),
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
                if let Some(typ) = crate::compiler::numeric_result(name)
                    .filter(|_| !self.globals.signatures.contains_key(name.as_str()))
                {
                    return Ok(typ);
                }
                if name == "clock_monotonic_ns"
                    || name == "sys_openat"
                    || name == "sys_openat_ptr"
                    || name == "sys_close"
                    || name == "sys_write"
                    || name == "sys_lseek"
                    || name == "sys_fstat_size"
                    || name == "sys_clock_gettime_ns"
                    || name == "sys_openat2"
                    || name == "sys_openat2_ptr"
                    || name == "sys_mkdirat"
                    || name == "sys_unlinkat"
                    || name == "sys_renameat2"
                    || name == "sys_ftruncate"
                    || name == "sys_fsync"
                    || name == "sys_auxv"
                    || name == "sys_dup"
                    || name == "sys_dup3"
                    || name == "sys_fork"
                    || name == "sys_execve"
                {
                    return Ok(Type::I64);
                }
                if name == "sys_is_err" || name == "sys_ptr_is_null" {
                    return Ok(Type::Bool);
                }
                if name == "len"
                    || name == "arg_count"
                    || name == "sys_errno"
                    || name == "sys_envp_count"
                    || name == "sys_parallelism"
                    || name == "str_find_byte"
                    || name == "str_count_byte"
                    || name == "str_find"
                    || name == "sys_ptr_read_byte"
                {
                    return Ok(Type::I32);
                }
                if name == "sys_read"
                    || name == "sys_getdents64"
                    || name == "sys_read_dir"
                    || name == "sys_getrandom"
                {
                    return Ok(sys_bytes_result_type());
                }
                if name == "sys_statx" || name == "sys_statx_ptr" {
                    return Ok(sys_statx_result_type());
                }
                if name == "sys_pipe2" {
                    return Ok(sys_pipe_result_type());
                }
                if name == "sys_wait4" {
                    return Ok(sys_wait_result_type());
                }
                if name == "sys_atomic_add"
                    || name == "sys_atomic_add_at"
                    || name == "sys_write_ptr"
                    || name == "sys_read_ptr"
                    || name == "sys_ptr_read_i64"
                    || name == "sys_ptr_count_byte"
                    || name == "sys_ptr_find_byte"
                    || name == "sys_munmap"
                {
                    return Ok(Type::I64);
                }
                if name == "sys_ptr_write_byte" || name == "sys_ptr_write_str" || name == "sys_ptr_write_str_range" || name == "sys_ptr_write_i64" {
                    return Ok(Type::Unit);
                }
                if name == "sys_mmap_shared" || name == "sys_mmap_private" || name == "sys_mmap_file" || name == "sys_str_ptr" {
                    return Ok(Type::Ptr);
                }
                if name == "sys_exit" || name == "sys_sched_yield" {
                    return Ok(Type::Unit);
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
                    || name == "sys_envp"
                    || name == "concat"
                    || name == "substring"
                    || name == "byte_string"
                    || name == "bytepack"
                    || name == "read_file"
                    || name == "read_file_at"
                    || name == "sys_memory_str"
                {
                    return Ok(Type::Str);
                }
                if name == "write_file" || name == "print" {
                    return Ok(Type::Unit);
                }
                let Some((params, result)) = self.globals.signatures.get(name.as_str()) else {
                    return err(format!(
                        "llvm backend does not yet support builtin or unknown call {name}"
                    ));
                };
                if params.len() != args.len() {
                    return err(format!("llvm backend wrong argument count for {name}"));
                }
                Ok(result.clone())
            }
            Expr::If(cond, then_block, else_block) => {
                let then_type = self.infer_block(then_block)?;
                if crate::compiler::surface::is_block(cond, else_block) || then_type != Type::Unit && then_type != Type::Never {
                    Ok(then_type)
                } else {
                    // Only two diverging arms diverge together.
                    let else_type = self.infer_block(else_block)?;
                    Ok(if else_type == Type::Never { then_type } else { else_type })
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
                let Some(declaration) = self.globals.enums.get(enum_name.as_str()).copied() else {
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
            Expr::ParMap { var, body, .. } => {
                self.scopes.push(HashMap::new());
                self.scopes.last_mut().unwrap().insert(
                    var.clone(),
                    Binding {
                        ptr: String::new(),
                        typ: Type::I32,
                    },
                );
                let elem = self.infer_block(body)?;
                self.scopes.pop();
                Ok(Type::MutSlice(Box::new(elem)))
            }
        }
    }

    fn compile_foreign_call(&mut self, foreign: &ForeignFunction, args: &[Expr]) -> Result<(String, Type)> {
        if args.len() != foreign.params.len() {
            return err(format!("llvm backend wrong argument count for foreign {}", foreign.name));
        }
        let mut encoded = Vec::new();
        for (arg, param) in args.iter().zip(foreign.params.iter()) {
            let value = self.compile_expr(arg)?;
            if param.typ == Type::Str {
                if value.1 != Type::Str {
                    return err(format!("llvm foreign {} parameter {} expects str", foreign.name, param.name));
                }
                let cstring = self.fresh_temp();
                self.emit(format!("{cstring} = call i8* @heme_rt_foreign_cstring(i8* {})", value.0));
                encoded.push(format!("i8* {cstring}"));
            } else {
                let value = self.compile_conversion(value, &param.typ)?;
                encoded.push(format!("{} {}", llvm_type(&param.typ)?, value.0));
            }
        }
        let llvm_result = llvm_result_type(&foreign.return_type)?;
        if foreign.return_type == Type::Unit {
            self.emit(format!("call void @{}({})", foreign.name, encoded.join(", ")));
            Ok(("0".to_string(), Type::Unit))
        } else {
            let temp = self.fresh_temp();
            self.emit(format!(
                "{temp} = call {llvm_result} @{}({})",
                foreign.name,
                encoded.join(", ")
            ));
            Ok((temp, foreign.return_type.clone()))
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
        // Losing write access, including inside immutable composites,
        // leaves the representation of the value unchanged.
        let source = peel_borrow(&value.1);
        if crate::compiler::types_compatible(target, source)
            || matches!((source, target), (Type::Array(a, _), Type::MutSlice(b)) if a == b)
        {
            return Ok((value.0, target.clone()));
        }
        if matches!(target, Type::F32 | Type::F64) || matches!(source, Type::F32 | Type::F64) {
            let temp = self.fresh_temp();
            let from = llvm_type(source)?;
            let to = llvm_type(target)?;
            let op = match (source, target) {
                (Type::I32 | Type::I64, Type::F32 | Type::F64) => "sitofp",
                (Type::F32, Type::F64) => "fpext",
                (Type::F64, Type::F32) => "fptrunc",
                (Type::F32 | Type::F64, Type::I32 | Type::I64) => {
                    // Plain fptosi is poison on NaN and overflow.
                    self.emit(format!(
                        "{temp} = call {to} @llvm.fptosi.sat.{to}.{}({from} {})",
                        source.as_str(), value.0
                    ));
                    return Ok((temp, target.clone()));
                }
                _ => return err("llvm conversion requires a numeric operand"),
            };
            self.emit(format!("{temp} = {op} {from} {} to {to}", value.0));
            return Ok((temp, target.clone()));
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
                | Type::Ptr
                | Type::Array(_, _)
                | Type::Slice(_)
                | Type::MutSlice(_)
                | Type::Tuple(_)
                | Type::Record(_)
                | Type::Enum(_)
        )
    }

    fn compile_array_bounds_check(
        &mut self,
        array: &str,
        index: &str,
    ) -> Result<String> {
        let lenptr = self.fresh_temp();
        let len = self.fresh_temp();
        let wide = self.fresh_temp();
        let nonnegative = self.fresh_temp();
        let widelen = self.fresh_temp();
        let validindex = self.fresh_temp();
        let valid_label = self.fresh_label("array.index.valid");
        let invalid_label = self.fresh_label("array.index.invalid");
        self.emit(format!("{lenptr} = bitcast i8* {array} to i64*"));
        self.emit(format!("{len} = load i64, i64* {lenptr}"));
        self.emit(format!("{wide} = sext i32 {index} to i64"));
        self.emit(format!("{nonnegative} = icmp sge i32 {index}, 0"));
        self.emit(format!("{widelen} = icmp slt i64 {wide}, {len}"));
        self.emit(format!("{validindex} = and i1 {nonnegative}, {widelen}"));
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

    fn compile_proven_index(&mut self, index: &str) -> String {
        let wide = self.fresh_temp();
        self.emit(format!("{wide} = sext i32 {index} to i64"));
        wide
    }

    fn compile_string_byte_load(&mut self, text: &str, index64: &str) -> Result<(String, Type)> {
        let data = self.fresh_temp();
        let ptr = self.fresh_temp();
        let byte = self.fresh_temp();
        let temp = self.fresh_temp();
        self.emit(format!("{data} = getelementptr inbounds i8, i8* {text}, i64 4"));
        self.emit(format!("{ptr} = getelementptr inbounds i8, i8* {data}, i64 {index64}"));
        self.emit(format!("{byte} = load i8, i8* {ptr}"));
        self.emit(format!("{temp} = zext i8 {byte} to i32"));
        Ok((temp, Type::I32))
    }

    fn compile_index_assign(
        &mut self,
        stmt: &Stmt,
        array: &Expr,
        index: &Expr,
        expr: &Expr,
    ) -> Result<()> {
        let proven = self
            .proven_index_stmts
            .contains(&(stmt as *const Stmt as usize));
        let array_value = self.compile_expr(array)?;
        let Some(element) = array_element_type(&array_value.1) else {
            return err("llvm backend index assignment requires an array");
        };
        let index_value = self.compile_expr(index)?;
        let index_value = self.compile_conversion(index_value, &Type::I32)?;
        let value = self.compile_expr(expr)?;
        let value = self.compile_conversion(value, &element)?;
        let wide = if proven || fixed_index_in_bounds(&array_value.1, index) {
            self.compile_proven_index(&index_value.0)
        } else {
            self.compile_array_bounds_check(&array_value.0, &index_value.0)?
        };
        self.compile_array_store(&array_value.0, &wide, &element, &value.0)
    }

    fn compile_array_element_ptr(
        &mut self,
        array: &str,
        index64: &str,
        elem_llvm: &str,
    ) -> String {
        let data_i8 = self.fresh_temp();
        let data_ptr = self.fresh_temp();
        let elem_ptr = self.fresh_temp();
        self.emit(format!("{data_i8} = getelementptr inbounds i8, i8* {array}, i64 8"));
        self.emit(format!("{data_ptr} = bitcast i8* {data_i8} to {elem_llvm}*"));
        self.emit(format!(
            "{elem_ptr} = getelementptr inbounds {elem_llvm}, {elem_llvm}* {data_ptr}, i64 {index64}"
        ));
        elem_ptr
    }

    fn compile_array_load(
        &mut self,
        array: &str,
        index64: &str,
        typ: &Type,
    ) -> Result<(String, Type)> {
        element_stride(typ)?;
        let ty = if *typ == Type::Bool { "i32" } else { llvm_type(typ)? };
        let ptr = self.compile_array_element_ptr(array, index64, ty);
        let raw = self.fresh_temp();
        self.emit(format!("{raw} = load {ty}, {ty}* {ptr}"));
        if *typ == Type::Bool {
            let temp = self.fresh_temp();
            self.emit(format!("{temp} = icmp ne i32 {raw}, 0"));
            return Ok((temp, Type::Bool));
        }
        Ok((raw, typ.clone()))
    }

    fn compile_array_store(
        &mut self,
        array: &str,
        index64: &str,
        typ: &Type,
        value: &str,
    ) -> Result<()> {
        element_stride(typ)?;
        let (ty, val) = if *typ == Type::Bool {
            let wide = self.fresh_temp();
            self.emit(format!("{wide} = zext i1 {value} to i32"));
            ("i32", wide)
        } else {
            (llvm_type(typ)?, value.to_owned())
        };
        let ptr = self.compile_array_element_ptr(array, index64, ty);
        self.emit(format!("store {ty} {val}, {ty}* {ptr}"));
        Ok(())
    }

    fn compile_array_allocation(&mut self, len: u64, element: &Type) -> Result<String> {
        let stride = element_stride(element)?;
        let byte_len = len
            .checked_mul(stride)
            .and_then(|value| value.checked_add(8))
            .ok_or_else(|| CompileError("llvm array allocation size overflow".to_string()))?;
        let raw = self.compile_filled_allocation(byte_len);
        let lenptr = self.fresh_temp();
        self.emit(format!("{lenptr} = bitcast i8* {raw} to i64*"));
        self.emit(format!("store i64 {len}, i64* {lenptr}"));
        Ok(raw)
    }

    fn compile_composite_allocation(&mut self, fields: usize) -> Result<String> {
        let byte_len = fields
            .checked_mul(8)
            .ok_or_else(|| CompileError("llvm composite allocation size overflow".to_string()))?;
        Ok(self.compile_filled_allocation(byte_len as u64))
    }

    /// Allocates memory that the caller fills completely, so it can skip the
    /// clearing that `heme_rt_malloc` does for reused bytes.
    fn compile_filled_allocation(&mut self, bytes: u64) -> String {
        let raw = self.fresh_temp();
        if bytes <= 4096 {
            let size = bytes.max(1).next_multiple_of(16);
            self.emit(format!("{raw} = call noalias i8* @heme_rt_alloc(i64 {size})"));
        } else {
            self.emit(format!("{raw} = call noalias i8* @heme_rt_malloc(i64 {bytes})"));
        }
        raw
    }

    fn compile_product<'a>(
        &mut self,
        typ: Type,
        values: impl ExactSizeIterator<Item = &'a (String, Type)>,
    ) -> Result<(String, Type)> {
        if let Some((ty, _)) = float_product(&typ) {
            let mut result = "undef".to_string();
            for (i, (value, element)) in values.enumerate() {
                let tmp = self.fresh_temp();
                let scalar = llvm_type(element)?;
                self.emit(format!("{tmp} = insertvalue {ty} {result}, {scalar} {value}, {i}"));
                result = tmp;
            }
            return Ok((result, typ));
        }
        let result = self.compile_composite_allocation(values.len())?;
        for (i, (value, element)) in values.enumerate() {
            self.compile_composite_store(&result, i, element, value)?;
        }
        Ok((result, typ))
    }

    fn compile_projection(
        &mut self,
        aggregate: &(String, Type),
        index: usize,
        element: &Type,
    ) -> Result<(String, Type)> {
        if let Some((ty, _)) = float_product(&aggregate.1) {
            let tmp = self.fresh_temp();
            self.emit(format!("{tmp} = extractvalue {ty} {}, {index}", aggregate.0));
            return Ok((tmp, element.clone()));
        }
        self.compile_composite_load(&aggregate.0, index, element)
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
            // Mixed records, enum payloads and capture environments retain
            // their uniform eight-byte slots. Box only at that boundary.
            if let Some((ty, bytes)) = float_product(typ) {
                let raw = self.compile_filled_allocation(bytes);
                let slot = self.fresh_temp();
                self.emit(format!("{slot} = bitcast i8* {raw} to {ty}*"));
                self.emit(format!("store {ty} {value}, {ty}* {slot}"));
                self.emit(format!("store i8* {raw}, i8** {casted}"));
            } else {
                self.emit(format!("store i8* {value}, i8** {casted}"));
            }
            return Ok(());
        }
        match typ {
            Type::I32 => {
                self.emit(format!("{casted} = bitcast i8* {byteptr} to i32*"));
                self.emit(format!("store i32 {value}, i32* {casted}"));
            }
            Type::I64 | Type::F32 | Type::F64 => {
                let ty = llvm_type(typ)?;
                self.emit(format!("{casted} = bitcast i8* {byteptr} to {ty}*"));
                self.emit(format!("store {ty} {value}, {ty}* {casted}"));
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
            if let Some((ty, _)) = float_product(typ) {
                let slot = self.fresh_temp();
                let result = self.fresh_temp();
                self.emit(format!("{slot} = bitcast i8* {temp} to {ty}*"));
                self.emit(format!("{result} = load {ty}, {ty}* {slot}"));
                return Ok((result, typ.clone()));
            }
            return Ok((temp, typ.clone()));
        }
        match typ {
            Type::I32 => {
                let temp = self.fresh_temp();
                self.emit(format!("{casted} = bitcast i8* {byteptr} to i32*"));
                self.emit(format!("{temp} = load i32, i32* {casted}"));
                Ok((temp, Type::I32))
            }
            Type::I64 | Type::F32 | Type::F64 => {
                let ty = llvm_type(typ)?;
                let temp = self.fresh_temp();
                self.emit(format!("{casted} = bitcast i8* {byteptr} to {ty}*"));
                self.emit(format!("{temp} = load {ty}, {ty}* {casted}"));
                Ok((temp, typ.clone()))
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

    // LLVM sdiv and srem are undefined for zero and MIN/-1. Trap on
    // zero, and use MIN/1 and MIN%1 for the two wrapping results.
    fn checked_divisor(&mut self, ty: &str, lhs: &str, rhs: &str) -> String {
        if matches!(rhs.parse::<i64>(), Ok(v) if v != 0 && v != -1) {
            return rhs.to_owned();
        }
        let zero = self.fresh_temp();
        let invalid = self.fresh_label("div.zero");
        let valid = self.fresh_label("div.nonzero");
        self.emit(format!("{zero} = icmp eq {ty} {rhs}, 0"));
        self.emit(format!("br i1 {zero}, label %{invalid}, label %{valid}"));
        self.terminated = true;
        self.emit_label(&invalid);
        self.emit("call void @abort()");
        self.emit("unreachable");
        self.terminated = true;
        self.emit_label(&valid);
        let min = if ty == "i64" {
            i64::MIN
        } else {
            i64::from(i32::MIN)
        };
        let is_min = self.fresh_temp();
        let minus_one = self.fresh_temp();
        let overflow = self.fresh_temp();
        let safe = self.fresh_temp();
        self.emit(format!("{is_min} = icmp eq {ty} {lhs}, {min}"));
        self.emit(format!("{minus_one} = icmp eq {ty} {rhs}, -1"));
        self.emit(format!("{overflow} = and i1 {is_min}, {minus_one}"));
        self.emit(format!("{safe} = select i1 {overflow}, {ty} 1, {ty} {rhs}"));
        safe
    }

    fn compile_expr(&mut self, expr: &Expr) -> Result<(String, Type)> {
        match expr {
            Expr::IntLit(value) => Ok((value.to_string(), Type::I32)),
            Expr::I64Lit(value) => Ok((value.to_string(), Type::I64)),
            // LLVM writes hexadecimal float constants as exact binary64 bit patterns.
            Expr::F32Lit(bits) => Ok((
                format!("0x{:016X}", f64::from(f32::from_bits(*bits)).to_bits()), Type::F32,
            )),
            Expr::F64Lit(bits) => Ok((format!("0x{bits:016X}"), Type::F64)),
            Expr::BoolLit(value) => Ok((
                if *value { "true" } else { "false" }.to_string(),
                Type::Bool,
            )),
            Expr::StringLit(value) => {
                let Some((global, size)) = self.globals.literals.get(value).cloned() else {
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
                    "-" if matches!(value.1, Type::F32 | Type::F64) => {
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = fneg {} {}", llvm_type(&value.1)?, value.0));
                        Ok((temp, value.1))
                    }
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
                let rhs = self.compile_conversion(rhs, &lhs.1)?;
                let temp = self.fresh_temp();
                if matches!(peel_borrow(&lhs.1), Type::F32 | Type::F64) {
                    let (instruction, typ) = match op.as_str() {
                        "+" => ("fadd", lhs.1.clone()),
                        "-" => ("fsub", lhs.1.clone()),
                        "*" => ("fmul", lhs.1.clone()),
                        "/" => ("fdiv", lhs.1.clone()),
                        "==" => ("fcmp oeq", Type::Bool),
                        "!=" => ("fcmp une", Type::Bool),
                        "<" => ("fcmp olt", Type::Bool),
                        "<=" => ("fcmp ole", Type::Bool),
                        ">" => ("fcmp ogt", Type::Bool),
                        ">=" => ("fcmp oge", Type::Bool),
                        _ => return err(format!("invalid float operator {op}")),
                    };
                    self.emit(format!(
                        "{temp} = {instruction} {} {}, {}",
                        llvm_type(&lhs.1)?, lhs.0, rhs.0
                    ));
                    return Ok((temp, typ));
                }
                match op.as_str() {
                    "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" | "<<" | ">>" | ">>>" => {
                        signedness(&lhs.1)?;
                        let instruction = match op.as_str() {
                            "+" if self
                                .proven_nsw_add_exprs
                                .contains(&(expr as *const Expr as usize)) =>
                            {
                                "add nsw"
                            }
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
                        let rhs_operand = if matches!(op.as_str(), "/" | "%") {
                            self.checked_divisor(llvm, &lhs.0, &rhs.0)
                        } else if matches!(op.as_str(), "<<" | ">>" | ">>>") {
                            let mask = if lhs.1 == Type::I64 { 63 } else { 31 };
                            let masked = self.fresh_temp();
                            self.emit(format!("{masked} = and {llvm} {}, {mask}", rhs.0));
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
                if let Some(typ) = crate::compiler::numeric_result(name)
                    .filter(|_| !self.globals.signatures.contains_key(name.as_str()))
                {
                    let (value, from) = self.compile_expr(&args[0])?;
                    if matches!(name.as_str(), "i32" | "i64" | "f32" | "f64") {
                        return self.compile_conversion((value, from), &typ);
                    }
                    let temp = self.fresh_temp();
                    let to = llvm_type(&typ)?;
                    if matches!(name.as_str(), "f32_sqrt" | "f64_sqrt") {
                        self.emit(format!(
                            "{temp} = call {to} @llvm.sqrt.{}({to} {value})", typ.as_str()
                        ));
                    } else {
                        self.emit(format!(
                            "{temp} = bitcast {} {value} to {to}", llvm_type(&from)?
                        ));
                    }
                    return Ok((temp, typ));
                }
                match name.as_str() {
                    "tuple" => {
                        let values = args.iter().map(|a| self.compile_expr(a)).collect::<Result<Vec<_>>>()?;
                        let types = values.iter().map(|(_, ty)| ty.clone()).collect();
                        return self.compile_product(Type::Tuple(types), values.iter());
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
                                | Expr::F32Lit(0) | Expr::F64Lit(0)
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
                        if matches!(element, Type::F32 | Type::F64) {
                            // Keep the length at data[-8] like every other array, while
                            // preserving the allocator's 16-byte alignment for SIMD.
                            let base = self.fresh_temp();
                            self.emit(format!("{size} = add i64 {bytes}, 16"));
                            self.emit(format!("{base} = call noalias i8* @heme_rt_malloc(i64 {size})"));
                            self.emit(format!("{raw} = getelementptr inbounds i8, i8* {base}, i64 8"));
                        } else {
                            self.emit(format!("{size} = add i64 {bytes}, 8"));
                            self.emit(format!("{raw} = call noalias i8* @heme_rt_malloc(i64 {size})"));
                        }
                        self.emit(format!("{lenptr} = bitcast i8* {raw} to i64*"));
                        self.emit(format!("store i64 {lenwide}, i64* {lenptr}"));
                        if !zero_initial {
                            let cond_label = self.fresh_label("array.init.cond");
                            let body_label = self.fresh_label("array.init.body");
                            let end_label = self.fresh_label("array.init.end");
                            if matches!(element, Type::I32 | Type::I64 | Type::F32 | Type::F64 | Type::Bool) {
                                // heme_rt_malloc always returns zeroed bytes (fresh mappings,
                                // or reused ones it re-zeroes); skipping the fill also leaves
                                // untouched pages unfaulted.
                                let llvm = llvm_type(&element)?;
                                let is_zero = self.fresh_temp();
                                if matches!(element, Type::F32 | Type::F64) {
                                    // Only positive zero has an all-zero storage pattern.
                                    let int = if element == Type::F32 { "i32" } else { "i64" };
                                    let bits = self.fresh_temp();
                                    self.emit(format!("{bits} = bitcast {llvm} {} to {int}", initial.0));
                                    self.emit(format!("{is_zero} = icmp eq {int} {bits}, 0"));
                                } else {
                                    self.emit(format!("{is_zero} = icmp eq {llvm} {}, 0", initial.0));
                                }
                                self.emit(format!(
                                    "br i1 {is_zero}, label %{end_label}, label %{cond_label}"
                                ));
                            } else {
                                self.emit(format!("br label %{cond_label}"));
                            }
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
                    "read_file_at" => {
                        if args.len() != 2 {
                            return err("read_file_at expects (dirfd, path)");
                        }
                        let dirfd = self.compile_expr(&args[0])?;
                        let dirfd = self.compile_conversion(dirfd, &Type::I32)?;
                        let path = self.compile_expr(&args[1])?;
                        if path.1 != Type::Str {
                            return err("read_file_at expects a string path");
                        }
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i8* @heme_rt_read_file_at(i32 {}, i8* {})",
                            dirfd.0, path.0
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
                        return Ok(("0".to_string(), Type::Unit));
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
                    "clock_monotonic_ns" => {
                        if !args.is_empty() {
                            return err("clock_monotonic_ns expects no arguments");
                        }
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i64 @heme_rt_clock_monotonic_ns()"));
                        return Ok((temp, Type::I64));
                    }
                    "str_find" => {
                        if args.len() != 3 {
                            return err("str_find expects (haystack, needle, start)");
                        }
                        let haystack = self.compile_expr(&args[0])?;
                        if haystack.1 != Type::Str { return err("str_find haystack must be str"); }
                        let needle = self.compile_expr(&args[1])?;
                        if needle.1 != Type::Str { return err("str_find needle must be str"); }
                        let start = self.compile_expr(&args[2])?;
                        let start = self.compile_conversion(start, &Type::I32)?;
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i32 @heme_rt_str_find(i8* {}, i8* {}, i32 {})", haystack.0, needle.0, start.0));
                        return Ok((temp, Type::I32));
                    }
                    "str_count_byte" => {
                        let [text, byte, start, end] = args.as_slice() else {
                            return err("str_count_byte expects (text, byte, start, end)");
                        };
                        let text = self.compile_expr(text)?;
                        let byte = self.compile_expr(byte)?;
                        let start = self.compile_expr(start)?;
                        let end = self.compile_expr(end)?;
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i32 @heme_rt_str_count_byte(i8* {}, i32 {}, i32 {}, i32 {})",
                            text.0, byte.0, start.0, end.0
                        ));
                        return Ok((temp, Type::I32));
                    }
                    "str_find_byte" => {
                        if args.len() != 3 {
                            return err("str_find_byte expects (haystack, byte, start)");
                        }
                        let haystack = self.compile_expr(&args[0])?;
                        if haystack.1 != Type::Str {
                            return err("str_find_byte haystack must be str");
                        }
                        let byte = self.compile_expr(&args[1])?;
                        let byte = self.compile_conversion(byte, &Type::I32)?;
                        let start = self.compile_expr(&args[2])?;
                        let start = self.compile_conversion(start, &Type::I32)?;
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i32 @heme_rt_str_find_byte(i8* {}, i32 {}, i32 {})",
                            haystack.0, byte.0, start.0
                        ));
                        return Ok((temp, Type::I32));
                    }
                    "sys_is_err" => {
                        if args.len() != 1 {
                            return err("sys_is_err expects one i64 argument");
                        }
                        let value = self.compile_expr(&args[0])?;
                        let value = self.compile_conversion(value, &Type::I64)?;
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = icmp uge i64 {}, -4095", value.0));
                        return Ok((temp, Type::Bool));
                    }
                    "sys_errno" => {
                        if args.len() != 1 {
                            return err("sys_errno expects one i64 argument");
                        }
                        let value = self.compile_expr(&args[0])?;
                        let value = self.compile_conversion(value, &Type::I64)?;
                        let is_err = self.fresh_temp();
                        let neg = self.fresh_temp();
                        let neg32 = self.fresh_temp();
                        let temp = self.fresh_temp();
                        self.emit(format!("{is_err} = icmp uge i64 {}, -4095", value.0));
                        self.emit(format!("{neg} = sub i64 0, {}", value.0));
                        self.emit(format!("{neg32} = trunc i64 {neg} to i32"));
                        self.emit(format!("{temp} = select i1 {is_err}, i32 {neg32}, i32 0"));
                        return Ok((temp, Type::I32));
                    }
                    "sys_openat" => {
                        if args.len() != 4 {
                            return err("sys_openat expects (dirfd, path, flags, mode)");
                        }
                        let dirfd = self.compile_expr(&args[0])?;
                        let dirfd = self.compile_conversion(dirfd, &Type::I32)?;
                        let path = self.compile_expr(&args[1])?;
                        if path.1 != Type::Str {
                            return err("sys_openat path must be str");
                        }
                        let flags = self.compile_expr(&args[2])?;
                        let flags = self.compile_conversion(flags, &Type::I32)?;
                        let mode = self.compile_expr(&args[3])?;
                        let mode = self.compile_conversion(mode, &Type::I32)?;
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i64 @heme_rt_sys_openat(i32 {}, i8* {}, i32 {}, i32 {})",
                            dirfd.0, path.0, flags.0, mode.0
                        ));
                        return Ok((temp, Type::I64));
                    }
                    "sys_openat_ptr" => {
                        if args.len() != 4 { return err("sys_openat_ptr expects (dirfd, pathptr, flags, mode)"); }
                        let dirfd_raw = self.compile_expr(&args[0])?;
                        let dirfd = self.compile_conversion(dirfd_raw, &Type::I32)?;
                        let path = self.compile_expr(&args[1])?;
                        if path.1 != Type::Ptr { return err("sys_openat_ptr path must be ptr"); }
                        let flags_raw = self.compile_expr(&args[2])?;
                        let flags = self.compile_conversion(flags_raw, &Type::I32)?;
                        let mode_raw = self.compile_expr(&args[3])?;
                        let mode = self.compile_conversion(mode_raw, &Type::I32)?;
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i64 @heme_rt_sys_openat_ptr(i32 {}, i8* {}, i32 {}, i32 {})", dirfd.0, path.0, flags.0, mode.0));
                        return Ok((temp, Type::I64));
                    }
                    "sys_close" => {
                        if args.len() != 1 {
                            return err("sys_close expects one i32 fd");
                        }
                        let fd = self.compile_expr(&args[0])?;
                        let fd = self.compile_conversion(fd, &Type::I32)?;
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i64 @heme_rt_sys_close(i32 {})", fd.0));
                        return Ok((temp, Type::I64));
                    }
                    "sys_read" => {
                        if args.len() != 2 {
                            return err("sys_read expects (fd, max_bytes)");
                        }
                        let fd = self.compile_expr(&args[0])?;
                        let fd = self.compile_conversion(fd, &Type::I32)?;
                        let max_bytes = self.compile_expr(&args[1])?;
                        let max_bytes = self.compile_conversion(max_bytes, &Type::I32)?;
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i8* @heme_rt_sys_read(i32 {}, i32 {})",
                            fd.0, max_bytes.0
                        ));
                        return Ok((
                            temp,
                            Type::Record(vec![
                                ("data".to_string(), Type::Str),
                                ("errno".to_string(), Type::I32),
                            ]),
                        ));
                    }
                    "sys_write" => {
                        if args.len() != 2 {
                            return err("sys_write expects (fd, data)");
                        }
                        let fd = self.compile_expr(&args[0])?;
                        let fd = self.compile_conversion(fd, &Type::I32)?;
                        let data = self.compile_expr(&args[1])?;
                        if data.1 != Type::Str {
                            return err("sys_write data must be str");
                        }
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i64 @heme_rt_sys_write(i32 {}, i8* {})",
                            fd.0, data.0
                        ));
                        return Ok((temp, Type::I64));
                    }
                    "sys_lseek" => {
                        if args.len() != 3 {
                            return err("sys_lseek expects (fd, offset, whence)");
                        }
                        let fd = self.compile_expr(&args[0])?;
                        let fd = self.compile_conversion(fd, &Type::I32)?;
                        let offset = self.compile_expr(&args[1])?;
                        let offset = self.compile_conversion(offset, &Type::I64)?;
                        let whence = self.compile_expr(&args[2])?;
                        let whence = self.compile_conversion(whence, &Type::I32)?;
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i64 @heme_rt_sys_lseek(i32 {}, i64 {}, i32 {})",
                            fd.0, offset.0, whence.0
                        ));
                        return Ok((temp, Type::I64));
                    }
                    "sys_fstat_size" => {
                        if args.len() != 1 {
                            return err("sys_fstat_size expects one i32 fd");
                        }
                        let fd = self.compile_expr(&args[0])?;
                        let fd = self.compile_conversion(fd, &Type::I32)?;
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i64 @heme_rt_sys_fstat_size(i32 {})",
                            fd.0
                        ));
                        return Ok((temp, Type::I64));
                    }
                    "sys_clock_gettime_ns" => {
                        if args.len() != 1 {
                            return err("sys_clock_gettime_ns expects one i32 clock_id");
                        }
                        let clock_id = self.compile_expr(&args[0])?;
                        let clock_id = self.compile_conversion(clock_id, &Type::I32)?;
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i64 @heme_rt_sys_clock_gettime_ns(i32 {})",
                            clock_id.0
                        ));
                        return Ok((temp, Type::I64));
                    }
                    "sys_statx" => {
                        if args.len() != 4 {
                            return err("sys_statx expects (dirfd, path, flags, mask)");
                        }
                        let dirfd_raw = self.compile_expr(&args[0])?;
                        let dirfd = self.compile_conversion(dirfd_raw, &Type::I32)?;
                        let path = self.compile_expr(&args[1])?;
                        if path.1 != Type::Str {
                            return err("sys_statx path must be str");
                        }
                        let flags_raw = self.compile_expr(&args[2])?;
                        let flags = self.compile_conversion(flags_raw, &Type::I32)?;
                        let mask_raw = self.compile_expr(&args[3])?;
                        let mask = self.compile_conversion(mask_raw, &Type::I32)?;
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i8* @heme_rt_sys_statx(i32 {}, i8* {}, i32 {}, i32 {})",
                            dirfd.0, path.0, flags.0, mask.0
                        ));
                        return Ok((temp, sys_statx_result_type()));
                    }
                    "sys_statx_ptr" => {
                        if args.len() != 4 { return err("sys_statx_ptr expects (dirfd, pathptr, flags, mask)"); }
                        let dirfd_raw = self.compile_expr(&args[0])?;
                        let dirfd = self.compile_conversion(dirfd_raw, &Type::I32)?;
                        let path = self.compile_expr(&args[1])?;
                        if path.1 != Type::Ptr { return err("sys_statx_ptr path must be ptr"); }
                        let flags_raw = self.compile_expr(&args[2])?;
                        let flags = self.compile_conversion(flags_raw, &Type::I32)?;
                        let mask_raw = self.compile_expr(&args[3])?;
                        let mask = self.compile_conversion(mask_raw, &Type::I32)?;
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i8* @heme_rt_sys_statx_ptr(i32 {}, i8* {}, i32 {}, i32 {})", dirfd.0, path.0, flags.0, mask.0));
                        return Ok((temp, sys_statx_result_type()));
                    }
                    "sys_openat2" => {
                        if args.len() != 5 {
                            return err("sys_openat2 expects (dirfd, path, flags, mode, resolve)");
                        }
                        let dirfd_raw = self.compile_expr(&args[0])?;
                        let dirfd = self.compile_conversion(dirfd_raw, &Type::I32)?;
                        let path = self.compile_expr(&args[1])?;
                        if path.1 != Type::Str {
                            return err("sys_openat2 path must be str");
                        }
                        let flags_raw = self.compile_expr(&args[2])?;
                        let flags = self.compile_conversion(flags_raw, &Type::I32)?;
                        let mode_raw = self.compile_expr(&args[3])?;
                        let mode = self.compile_conversion(mode_raw, &Type::I32)?;
                        let resolve_raw = self.compile_expr(&args[4])?;
                        let resolve = self.compile_conversion(resolve_raw, &Type::I64)?;
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i64 @heme_rt_sys_openat2(i32 {}, i8* {}, i32 {}, i32 {}, i64 {})",
                            dirfd.0, path.0, flags.0, mode.0, resolve.0
                        ));
                        return Ok((temp, Type::I64));
                    }
                    "sys_openat2_ptr" => {
                        if args.len() != 5 { return err("sys_openat2_ptr expects (dirfd, pathptr, flags, mode, resolve)"); }
                        let dirfd_raw = self.compile_expr(&args[0])?;
                        let dirfd = self.compile_conversion(dirfd_raw, &Type::I32)?;
                        let path = self.compile_expr(&args[1])?;
                        if path.1 != Type::Ptr { return err("sys_openat2_ptr path must be ptr"); }
                        let flags_raw = self.compile_expr(&args[2])?;
                        let flags = self.compile_conversion(flags_raw, &Type::I32)?;
                        let mode_raw = self.compile_expr(&args[3])?;
                        let mode = self.compile_conversion(mode_raw, &Type::I32)?;
                        let resolve = self.compile_expr(&args[4])?;
                        let resolve = self.compile_conversion(resolve, &Type::I64)?;
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i64 @heme_rt_sys_openat2_ptr(i32 {}, i8* {}, i32 {}, i32 {}, i64 {})", dirfd.0, path.0, flags.0, mode.0, resolve.0));
                        return Ok((temp, Type::I64));
                    }
                    "sys_mkdirat" => {
                        if args.len() != 3 {
                            return err("sys_mkdirat expects (dirfd, path, mode)");
                        }
                        let dirfd_raw = self.compile_expr(&args[0])?;
                        let dirfd = self.compile_conversion(dirfd_raw, &Type::I32)?;
                        let path = self.compile_expr(&args[1])?;
                        if path.1 != Type::Str {
                            return err("sys_mkdirat path must be str");
                        }
                        let mode_raw = self.compile_expr(&args[2])?;
                        let mode = self.compile_conversion(mode_raw, &Type::I32)?;
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i64 @heme_rt_sys_mkdirat(i32 {}, i8* {}, i32 {})",
                            dirfd.0, path.0, mode.0
                        ));
                        return Ok((temp, Type::I64));
                    }
                    "sys_unlinkat" => {
                        if args.len() != 3 {
                            return err("sys_unlinkat expects (dirfd, path, flags)");
                        }
                        let dirfd_raw = self.compile_expr(&args[0])?;
                        let dirfd = self.compile_conversion(dirfd_raw, &Type::I32)?;
                        let path = self.compile_expr(&args[1])?;
                        if path.1 != Type::Str {
                            return err("sys_unlinkat path must be str");
                        }
                        let flags_raw = self.compile_expr(&args[2])?;
                        let flags = self.compile_conversion(flags_raw, &Type::I32)?;
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i64 @heme_rt_sys_unlinkat(i32 {}, i8* {}, i32 {})",
                            dirfd.0, path.0, flags.0
                        ));
                        return Ok((temp, Type::I64));
                    }
                    "sys_renameat2" => {
                        if args.len() != 5 {
                            return err("sys_renameat2 expects (olddirfd, oldpath, newdirfd, newpath, flags)");
                        }
                        let olddirfd_raw = self.compile_expr(&args[0])?;
                        let olddirfd = self.compile_conversion(olddirfd_raw, &Type::I32)?;
                        let oldpath = self.compile_expr(&args[1])?;
                        let newdirfd_raw = self.compile_expr(&args[2])?;
                        let newdirfd = self.compile_conversion(newdirfd_raw, &Type::I32)?;
                        let newpath = self.compile_expr(&args[3])?;
                        if oldpath.1 != Type::Str || newpath.1 != Type::Str {
                            return err("sys_renameat2 paths must be str");
                        }
                        let flags_raw = self.compile_expr(&args[4])?;
                        let flags = self.compile_conversion(flags_raw, &Type::I32)?;
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i64 @heme_rt_sys_renameat2(i32 {}, i8* {}, i32 {}, i8* {}, i32 {})",
                            olddirfd.0, oldpath.0, newdirfd.0, newpath.0, flags.0
                        ));
                        return Ok((temp, Type::I64));
                    }
                    "sys_getdents64" | "sys_read_dir" => {
                        if args.len() != if name == "sys_read_dir" { 3 } else { 2 } {
                            return err(format!("{name}: wrong argument count"));
                        }
                        let fd_raw = self.compile_expr(&args[0])?;
                        let fd = self.compile_conversion(fd_raw, &Type::I32)?;
                        let max_bytes_raw = self.compile_expr(&args[1])?;
                        let max_bytes = self.compile_conversion(max_bytes_raw, &Type::I32)?;
                        let detail = if name == "sys_read_dir" {
                            let metadata = self.compile_expr(&args[2])?;
                            let flag = self.fresh_temp();
                            self.emit(format!("{flag} = zext i1 {} to i64", metadata.0));
                            flag
                        } else {
                            "0".to_owned()
                        };
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i8* @heme_rt_sys_getdents64(i32 {}, i32 {}, i64 {detail})",
                            fd.0, max_bytes.0
                        ));
                        return Ok((temp, sys_bytes_result_type()));
                    }
                    "sys_ftruncate" => {
                        if args.len() != 2 {
                            return err("sys_ftruncate expects (fd, length)");
                        }
                        let fd_raw = self.compile_expr(&args[0])?;
                        let fd = self.compile_conversion(fd_raw, &Type::I32)?;
                        let length_raw = self.compile_expr(&args[1])?;
                        let length = self.compile_conversion(length_raw, &Type::I64)?;
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i64 @heme_rt_sys_ftruncate(i32 {}, i64 {})",
                            fd.0, length.0
                        ));
                        return Ok((temp, Type::I64));
                    }
                    "sys_fsync" => {
                        if args.len() != 1 {
                            return err("sys_fsync expects one i32 fd");
                        }
                        let fd_raw = self.compile_expr(&args[0])?;
                        let fd = self.compile_conversion(fd_raw, &Type::I32)?;
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i64 @heme_rt_sys_fsync(i32 {})", fd.0));
                        return Ok((temp, Type::I64));
                    }
                    "sys_pipe2" => {
                        if args.len() != 1 {
                            return err("sys_pipe2 expects flags");
                        }
                        let flags_raw = self.compile_expr(&args[0])?;
                        let flags = self.compile_conversion(flags_raw, &Type::I32)?;
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i8* @heme_rt_sys_pipe2(i32 {})", flags.0));
                        return Ok((temp, sys_pipe_result_type()));
                    }
                    "sys_dup" => {
                        if args.len() != 1 {
                            return err("sys_dup expects one i32 oldfd");
                        }
                        let oldfd_raw = self.compile_expr(&args[0])?;
                        let oldfd = self.compile_conversion(oldfd_raw, &Type::I32)?;
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i64 @heme_rt_sys_dup(i32 {})", oldfd.0));
                        return Ok((temp, Type::I64));
                    }
                    "sys_dup3" => {
                        if args.len() != 3 {
                            return err("sys_dup3 expects (oldfd, newfd, flags)");
                        }
                        let oldfd_raw = self.compile_expr(&args[0])?;
                        let oldfd = self.compile_conversion(oldfd_raw, &Type::I32)?;
                        let newfd_raw = self.compile_expr(&args[1])?;
                        let newfd = self.compile_conversion(newfd_raw, &Type::I32)?;
                        let flags_raw = self.compile_expr(&args[2])?;
                        let flags = self.compile_conversion(flags_raw, &Type::I32)?;
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i64 @heme_rt_sys_dup3(i32 {}, i32 {}, i32 {})",
                            oldfd.0, newfd.0, flags.0
                        ));
                        return Ok((temp, Type::I64));
                    }
                    "sys_ptr_read_byte" => {
                        if args.len() != 2 { return err("sys_ptr_read_byte expects (address, offset)"); }
                        let address = self.compile_expr(&args[0])?;
                        if address.1 != Type::Ptr { return err("sys_ptr_read_byte address must be ptr"); }
                        let offset = self.compile_expr(&args[1])?;
                        let offset = self.compile_conversion(offset, &Type::I64)?;
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i32 @heme_rt_sys_ptr_read_byte(i8* {}, i64 {})", address.0, offset.0));
                        return Ok((temp, Type::I32));
                    }
                    "sys_ptr_count_byte" | "sys_ptr_find_byte" => {
                        if args.len() != 4 {
                            return err(format!("{name} expects (address, offset, count, byte)"));
                        }
                        let address = self.compile_expr(&args[0])?;
                        if address.1 != Type::Ptr {
                            return err(format!("{name} address must be ptr"));
                        }
                        let offset = self.compile_expr(&args[1])?;
                        let offset = self.compile_conversion(offset, &Type::I64)?;
                        let count = self.compile_expr(&args[2])?;
                        let count = self.compile_conversion(count, &Type::I64)?;
                        let byte = self.compile_expr(&args[3])?;
                        let byte = self.compile_conversion(byte, &Type::I32)?;
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i64 @heme_rt_{name}(i8* {}, i64 {}, i64 {}, i32 {})",
                            address.0, offset.0, count.0, byte.0
                        ));
                        return Ok((temp, Type::I64));
                    }
                    "sys_ptr_read_i64" => {
                        if args.len() != 2 { return err("sys_ptr_read_i64 expects (address, offset)"); }
                        let address = self.compile_expr(&args[0])?;
                        if address.1 != Type::Ptr { return err("sys_ptr_read_i64 address must be ptr"); }
                        let offset = self.compile_expr(&args[1])?;
                        let offset = self.compile_conversion(offset, &Type::I64)?;
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i64 @heme_rt_sys_ptr_read_i64(i8* {}, i64 {})", address.0, offset.0));
                        return Ok((temp, Type::I64));
                    }
                    "sys_ptr_write_i64" => {
                        if args.len() != 3 { return err("sys_ptr_write_i64 expects (address, offset, value)"); }
                        let address = self.compile_expr(&args[0])?;
                        if address.1 != Type::Ptr { return err("sys_ptr_write_i64 address must be ptr"); }
                        let offset = self.compile_expr(&args[1])?;
                        let offset = self.compile_conversion(offset, &Type::I64)?;
                        let value = self.compile_expr(&args[2])?;
                        let value = self.compile_conversion(value, &Type::I64)?;
                        self.emit(format!("call void @heme_rt_sys_ptr_write_i64(i8* {}, i64 {}, i64 {})", address.0, offset.0, value.0));
                        return Ok(("0".to_string(), Type::Unit));
                    }
                    "sys_ptr_write_byte" => {
                        if args.len() != 3 {
                            return err("sys_ptr_write_byte expects (address, offset, byte)");
                        }
                        let address = self.compile_expr(&args[0])?;
                        if address.1 != Type::Ptr { return err("sys_ptr_write_byte address must be ptr"); }
                        let offset = self.compile_expr(&args[1])?;
                        let offset = self.compile_conversion(offset, &Type::I64)?;
                        let byte = self.compile_expr(&args[2])?;
                        let byte = self.compile_conversion(byte, &Type::I32)?;
                        self.emit(format!("call void @heme_rt_sys_ptr_write_byte(i8* {}, i64 {}, i32 {})", address.0, offset.0, byte.0));
                        return Ok(("0".to_string(), Type::Unit));
                    }
                    "sys_ptr_write_str" => {
                        if args.len() != 3 {
                            return err("sys_ptr_write_str expects (address, offset, text)");
                        }
                        let address = self.compile_expr(&args[0])?;
                        if address.1 != Type::Ptr { return err("sys_ptr_write_str address must be ptr"); }
                        let offset = self.compile_expr(&args[1])?;
                        let offset = self.compile_conversion(offset, &Type::I64)?;
                        let text = self.compile_expr(&args[2])?;
                        if text.1 != Type::Str { return err("sys_ptr_write_str text must be str"); }
                        self.emit(format!("call void @heme_rt_sys_ptr_write_str(i8* {}, i64 {}, i8* {})", address.0, offset.0, text.0));
                        return Ok(("0".to_string(), Type::Unit));
                    }
                    "sys_ptr_write_str_range" => {
                        if args.len() != 5 { return err("sys_ptr_write_str_range expects (address, offset, text, start, count)"); }
                        let address = self.compile_expr(&args[0])?;
                        if address.1 != Type::Ptr { return err("sys_ptr_write_str_range address must be ptr"); }
                        let offset = self.compile_expr(&args[1])?;
                        let offset = self.compile_conversion(offset, &Type::I64)?;
                        let text = self.compile_expr(&args[2])?;
                        if text.1 != Type::Str { return err("sys_ptr_write_str_range text must be str"); }
                        let start = self.compile_expr(&args[3])?;
                        let start = self.compile_conversion(start, &Type::I32)?;
                        let count = self.compile_expr(&args[4])?;
                        let count = self.compile_conversion(count, &Type::I32)?;
                        self.emit(format!("call void @heme_rt_sys_ptr_write_str_range(i8* {}, i64 {}, i8* {}, i32 {}, i32 {})", address.0, offset.0, text.0, start.0, count.0));
                        return Ok(("0".to_string(), Type::Unit));
                    }
                    "sys_write_ptr" | "sys_read_ptr" => {
                        if args.len() != 4 {
                            return err(format!("{name} expects (fd, address, offset, count)"));
                        }
                        let fd = self.compile_expr(&args[0])?;
                        let fd = self.compile_conversion(fd, &Type::I32)?;
                        let address = self.compile_expr(&args[1])?;
                        if address.1 != Type::Ptr {
                            return err(format!("{name} address must be ptr"));
                        }
                        let offset = self.compile_expr(&args[2])?;
                        let offset = self.compile_conversion(offset, &Type::I64)?;
                        let count = self.compile_expr(&args[3])?;
                        let count = self.compile_conversion(count, &Type::I64)?;
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i64 @heme_rt_{name}(i32 {}, i8* {}, i64 {}, i64 {})",
                            fd.0, address.0, offset.0, count.0
                        ));
                        return Ok((temp, Type::I64));
                    }
                    "sys_ptr_is_null" => {
                        if args.len() != 1 {
                            return err("sys_ptr_is_null expects a pointer");
                        }
                        let address = self.compile_expr(&args[0])?;
                        if address.1 != Type::Ptr {
                            return err("sys_ptr_is_null address must be ptr");
                        }
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = icmp eq i8* {}, null", address.0));
                        return Ok((temp, Type::Bool));
                    }
                    "sys_munmap" => {
                        if args.len() != 2 {
                            return err("sys_munmap expects (address, bytes)");
                        }
                        let address = self.compile_expr(&args[0])?;
                        if address.1 != Type::Ptr {
                            return err("sys_munmap address must be ptr");
                        }
                        let bytes = self.compile_expr(&args[1])?;
                        let bytes = self.compile_conversion(bytes, &Type::I64)?;
                        let raw = self.fresh_temp();
                        self.emit(format!("{raw} = ptrtoint i8* {} to i64", address.0));
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i64 @heme_rt_syscall(i64 11, i64 {raw}, i64 {}, i64 0, i64 0, i64 0, i64 0)", bytes.0));
                        return Ok((temp, Type::I64));
                    }
                    "sys_mmap_file" => {
                        if args.len() != 3 { return err("sys_mmap_file expects (fd, offset, bytes)"); }
                        let fd = self.compile_expr(&args[0])?;
                        let fd = self.compile_conversion(fd, &Type::I32)?;
                        let offset = self.compile_expr(&args[1])?;
                        let offset = self.compile_conversion(offset, &Type::I64)?;
                        let bytes = self.compile_expr(&args[2])?;
                        let bytes = self.compile_conversion(bytes, &Type::I64)?;
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i8* @heme_rt_sys_mmap_file(i32 {}, i64 {}, i64 {})", fd.0, offset.0, bytes.0));
                        return Ok((temp, Type::Ptr));
                    }
                    "sys_str_ptr" => {
                        if args.len() != 2 { return err("sys_str_ptr expects (text, offset)"); }
                        let text = self.compile_expr(&args[0])?;
                        if text.1 != Type::Str { return err("sys_str_ptr text must be str"); }
                        let offset = self.compile_expr(&args[1])?;
                        let offset = self.compile_conversion(offset, &Type::I32)?;
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i8* @heme_rt_sys_str_ptr(i8* {}, i32 {})", text.0, offset.0));
                        return Ok((temp, Type::Ptr));
                    }
                    "sys_memory_str" => {
                        if args.len() != 2 { return err("sys_memory_str expects (address, offset)"); }
                        let address = self.compile_expr(&args[0])?;
                        if address.1 != Type::Ptr { return err("sys_memory_str address must be ptr"); }
                        let offset = self.compile_expr(&args[1])?;
                        let offset = self.compile_conversion(offset, &Type::I64)?;
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i8* @heme_rt_sys_memory_str(i8* {}, i64 {})", address.0, offset.0));
                        return Ok((temp, Type::Str));
                    }
                    "sys_mmap_private" => {
                        if args.len() != 1 {
                            return err("sys_mmap_private expects one byte count");
                        }
                        let bytes = self.compile_expr(&args[0])?;
                        let bytes = self.compile_conversion(bytes, &Type::I64)?;
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i8* @heme_rt_sys_mmap_private(i64 {})", bytes.0));
                        return Ok((temp, Type::Ptr));
                    }
                    "sys_mmap_shared" => {
                        if args.len() != 1 {
                            return err("sys_mmap_shared expects one byte count");
                        }
                        let bytes = self.compile_expr(&args[0])?;
                        let bytes = self.compile_conversion(bytes, &Type::I64)?;
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i8* @heme_rt_sys_mmap_shared(i64 {})", bytes.0));
                        return Ok((temp, Type::Ptr));
                    }
                    "sys_atomic_add" => {
                        if args.len() != 2 {
                            return err("sys_atomic_add expects (address, delta)");
                        }
                        let address = self.compile_expr(&args[0])?;
                        if address.1 != Type::Ptr {
                            return err("sys_atomic_add address must be ptr");
                        }
                        let delta = self.compile_expr(&args[1])?;
                        let delta = self.compile_conversion(delta, &Type::I64)?;
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i64 @heme_rt_sys_atomic_add(i8* {}, i64 {})", address.0, delta.0));
                        return Ok((temp, Type::I64));
                    }
                    "sys_atomic_add_at" => {
                        if args.len() != 3 { return err("sys_atomic_add_at expects (address, offset, delta)"); }
                        let address = self.compile_expr(&args[0])?;
                        if address.1 != Type::Ptr { return err("sys_atomic_add_at address must be ptr"); }
                        let offset = self.compile_expr(&args[1])?;
                        let offset = self.compile_conversion(offset, &Type::I64)?;
                        let delta = self.compile_expr(&args[2])?;
                        let delta = self.compile_conversion(delta, &Type::I64)?;
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i64 @heme_rt_sys_atomic_add_at(i8* {}, i64 {}, i64 {})", address.0, offset.0, delta.0));
                        return Ok((temp, Type::I64));
                    }
                    "sys_parallelism" => {
                        if !args.is_empty() {
                            return err("sys_parallelism expects no arguments");
                        }
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i32 @heme_rt_detect_cpus()"));
                        return Ok((temp, Type::I32));
                    }
                    "sys_sched_yield" => {
                        if !args.is_empty() { return err("sys_sched_yield expects no arguments"); }
                        self.emit("call void @heme_rt_sys_sched_yield()".to_string());
                        return Ok(("0".to_string(), Type::Unit));
                    }
                    "sys_exit" => {
                        if args.len() != 1 {
                            return err("sys_exit expects one status argument");
                        }
                        let status = self.compile_expr(&args[0])?;
                        let status = self.compile_conversion(status, &Type::I32)?;
                        self.emit(format!("call void @heme_rt_sys_exit(i32 {})", status.0));
                        return Ok(("0".to_string(), Type::Unit));
                    }
                    "sys_fork" => {
                        if !args.is_empty() {
                            return err("sys_fork expects no arguments");
                        }
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i64 @heme_rt_sys_fork()"));
                        return Ok((temp, Type::I64));
                    }
                    "sys_execve" => {
                        if args.len() != 3 {
                            return err("sys_execve expects (path, argv, envp)");
                        }
                        let path = self.compile_expr(&args[0])?;
                        if path.1 != Type::Str {
                            return err("sys_execve path must be str");
                        }
                        let argv = self.compile_expr(&args[1])?;
                        let argv = self.compile_conversion(argv, &Type::Slice(Box::new(Type::Str)))?;
                        let envp = self.compile_expr(&args[2])?;
                        let envp = self.compile_conversion(envp, &Type::Slice(Box::new(Type::Str)))?;
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i64 @heme_rt_sys_execve(i8* {}, i8* {}, i8* {})",
                            path.0, argv.0, envp.0
                        ));
                        return Ok((temp, Type::I64));
                    }
                    "sys_wait4" => {
                        if args.len() != 2 {
                            return err("sys_wait4 expects (pid, options)");
                        }
                        let pid_raw = self.compile_expr(&args[0])?;
                        let pid = self.compile_conversion(pid_raw, &Type::I32)?;
                        let options_raw = self.compile_expr(&args[1])?;
                        let options = self.compile_conversion(options_raw, &Type::I32)?;
                        let temp = self.fresh_temp();
                        self.emit(format!(
                            "{temp} = call i8* @heme_rt_sys_wait4(i32 {}, i32 {})",
                            pid.0, options.0
                        ));
                        return Ok((temp, sys_wait_result_type()));
                    }
                    "sys_getrandom" => {
                        if args.len() != 1 {
                            return err("sys_getrandom expects max_bytes");
                        }
                        let max_bytes_raw = self.compile_expr(&args[0])?;
                        let max_bytes = self.compile_conversion(max_bytes_raw, &Type::I32)?;
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i8* @heme_rt_sys_getrandom(i32 {})", max_bytes.0));
                        return Ok((temp, sys_bytes_result_type()));
                    }
                    "sys_envp_count" => {
                        if !args.is_empty() {
                            return err("sys_envp_count expects no arguments");
                        }
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i32 @heme_rt_sys_envp_count()"));
                        return Ok((temp, Type::I32));
                    }
                    "sys_envp" => {
                        if args.len() != 1 {
                            return err("sys_envp expects one i32 index");
                        }
                        let index_raw = self.compile_expr(&args[0])?;
                        let index = self.compile_conversion(index_raw, &Type::I32)?;
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i8* @heme_rt_sys_envp(i32 {})", index.0));
                        return Ok((temp, Type::Str));
                    }
                    "sys_auxv" => {
                        if args.len() != 1 {
                            return err("sys_auxv expects one i64 key");
                        }
                        let key_raw = self.compile_expr(&args[0])?;
                        let key = self.compile_conversion(key_raw, &Type::I64)?;
                        let temp = self.fresh_temp();
                        self.emit(format!("{temp} = call i64 @heme_rt_sys_auxv(i64 {})", key.0));
                        return Ok((temp, Type::I64));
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
                        return Ok(("0".to_string(), Type::Unit));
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
                if let Some(foreign) = self.globals.foreigns.get(name.as_str()).copied() {
                    return self.compile_foreign_call(&foreign, args);
                }
                let Some((params, result)) = self.globals.signatures.get(name.as_str()).cloned() else {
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
                let llvm_result = llvm_result_type(&result)?;
                let symbol = match &self.self_call_target {
                    Some((self_name, inner)) if name == self_name => inner.clone(),
                    _ => llvm_user_symbol(name),
                };
                if result == Type::Unit {
                    self.emit(format!("call void @{symbol}({})", encoded.join(", ")));
                    Ok(("0".to_string(), Type::Unit))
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
                if let Some(name) = crate::compiler::tasks::joined(expr) {
                    let slot = self.lookup(&format!(".join.{name}"))?;
                    let handle = self.fresh_temp();
                    self.emit(format!("{handle} = load i8*, i8** {}", slot.ptr));
                    self.emit(format!("call void @heme_rt_async_join(i8* {handle})"));
                }
                let proven = self
                    .proven_index_exprs
                    .contains(&(expr as *const Expr as usize));
                let target_value = self.compile_expr(target)?;
                let index_value = self.compile_expr(index)?;
                let index_value = self.compile_conversion(index_value, &Type::I32)?;
                if let Some(element) = array_element_type(&target_value.1) {
                    let wide = if proven || fixed_index_in_bounds(&target_value.1, index) {
                        self.compile_proven_index(&index_value.0)
                    } else {
                        self.compile_array_bounds_check(&target_value.0, &index_value.0)?
                    };
                    return self.compile_array_load(&target_value.0, &wide, &element);
                }
                if target_value.1 != Type::Str {
                    return err("llvm backend indexing requires a string or array");
                }
                if proven {
                    let wide = self.compile_proven_index(&index_value.0);
                    return self.compile_string_byte_load(&target_value.0, &wide);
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
                let wide = self.compile_proven_index(&index_value.0);
                self.compile_string_byte_load(&target_value.0, &wide)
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
                self.compile_projection(&tuple_value, *field, &element)
            }
            Expr::RecordLit(fields) => {
                let mut evaluated = Vec::new();
                for (name, value) in fields {
                    let compiled = self.compile_expr(value)?;
                    evaluated.push((name.clone(), compiled));
                }
                evaluated.sort_by(|a, b| a.0.cmp(&b.0));
                let fields = evaluated.iter().map(|(name, (_, ty))| (name.clone(), ty.clone())).collect();
                self.compile_product(Type::Record(fields), evaluated.iter().map(|(_, v)| v))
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
                self.compile_projection(&record_value, index, element)
            }
            Expr::EnumConstruct { enum_name, variant, payload } => {
                let Some(declaration) = self.globals.enums.get(enum_name.as_str()).copied() else {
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
            Expr::ParMap { var, start, end, body } => {
                self.compile_par_map(var, start, end, body)
            }
        }
    }

    fn compile_par_map(
        &mut self,
        var: &str,
        start: &Expr,
        end: &Expr,
        body: &Block,
    ) -> Result<(String, Type)> {
        self.scopes.push(HashMap::new());
        self.scopes.last_mut().unwrap().insert(
            var.to_string(),
            Binding {
                ptr: String::new(),
                typ: Type::I32,
            },
        );
        let element_type = self.infer_block(body)?;
        self.scopes.pop();

        let start_val = self.compile_expr(start)?;
        let start_val = self.compile_conversion(start_val, &Type::I32)?;
        let end_val = self.compile_expr(end)?;
        let end_val = self.compile_conversion(end_val, &Type::I32)?;

        let has_elems = self.fresh_temp();
        let diff = self.fresh_temp();
        let len32 = self.fresh_temp();
        let len64 = self.fresh_temp();
        let stride = element_stride(&element_type)?;
        let data_bytes = self.fresh_temp();
        let total_bytes = self.fresh_temp();
        let out_ptr = self.fresh_temp();
        let lenptr = self.fresh_temp();

        self.emit(format!(
            "{has_elems} = icmp sgt i32 {}, {}",
            end_val.0, start_val.0
        ));
        self.emit(format!("{diff} = sub i32 {}, {}", end_val.0, start_val.0));
        self.emit(format!("{len32} = select i1 {has_elems}, i32 {diff}, i32 0"));
        // A positive mathematical distance may exceed the language's i32
        // length. Reject it before allocating or starting any workers.
        let valid = self.fresh_temp();
        let allocate = self.fresh_label("par.range.valid");
        let overflow = self.fresh_label("par.range.overflow");
        self.emit(format!("{valid} = icmp sge i32 {len32}, 0"));
        self.emit(format!(
            "br i1 {valid}, label %{allocate}, label %{overflow}"
        ));
        self.terminated = true;
        self.emit_label(&overflow);
        self.emit("call void @abort()");
        self.emit("unreachable");
        self.terminated = true;
        self.emit_label(&allocate);
        self.emit(format!("{len64} = zext i32 {len32} to i64"));
        self.emit(format!("{data_bytes} = mul i64 {len64}, {stride}"));
        self.emit(format!("{total_bytes} = add i64 {data_bytes}, 8"));
        self.emit(format!(
            "{out_ptr} = call noalias i8* @heme_rt_malloc(i64 {total_bytes})"
        ));
        self.emit(format!("{lenptr} = bitcast i8* {out_ptr} to i64*"));
        self.emit(format!("store i64 {len64}, i64* {lenptr}"));

        // Collect captured free variables from outer scopes in deterministic order.
        let mut bound = HashSet::new();
        bound.insert(var.to_string());
        let mut free_vars = Vec::new();
        collect_free_vars_block(body, &bound, &mut free_vars);

        let mut captures: Vec<(String, Type, String)> = Vec::new();
        for name in free_vars {
            if let Ok(binding) = self.lookup(&name) {
                let llvm = llvm_type(&binding.typ)?;
                let loaded = self.fresh_temp();
                self.emit(format!("{loaded} = load {llvm}, {llvm}* {}", binding.ptr));
                captures.push((name, binding.typ, loaded));
            }
        }

        // Pack stack-allocated capture environment:
        // slot 0 = out_ptr (i8*), slot 1 = start (i32), slots 2.. = captures.
        let env_slots = 2 + captures.len();
        let env_bytes = env_slots * 8;
        let env_alloca = self.fresh_temp();
        self.allocas.push_str(&format!(
            "  {env_alloca} = alloca [{env_bytes} x i8], align 8\n"
        ));
        let env_ptr = self.fresh_temp();
        self.emit(format!(
            "{env_ptr} = bitcast [{env_bytes} x i8]* {env_alloca} to i8*"
        ));

        self.compile_composite_store(
            &env_ptr,
            0,
            &Type::MutSlice(Box::new(element_type.clone())),
            &out_ptr,
        )?;
        self.compile_composite_store(&env_ptr, 1, &Type::I32, &start_val.0)?;
        for (idx, (_, cap_typ, cap_val)) in captures.iter().enumerate() {
            self.compile_composite_store(&env_ptr, 2 + idx, cap_typ, cap_val)?;
        }

        // Outline worker function: void @worker(i32 %chunk_start, i32 %chunk_end, i8* %env)
        self.par_counter += 1;
        let worker_sym = format!("{}.par.{}", self.fn_symbol, self.par_counter);
        let mut worker = FunctionCompiler::new(self._module, self.globals);
        worker.fn_symbol = worker_sym.clone();

        let (w_out, _) = worker.compile_composite_load(
            "%env",
            0,
            &Type::MutSlice(Box::new(element_type.clone())),
        )?;
        let (w_base_start, _) = worker.compile_composite_load("%env", 1, &Type::I32)?;
        for (idx, (cap_name, cap_typ, _)) in captures.iter().enumerate() {
            let (loaded, _) = worker.compile_composite_load("%env", 2 + idx, cap_typ)?;
            let slot = worker.fresh_alloca(cap_typ)?;
            let llvm = llvm_type(cap_typ)?;
            worker.emit(format!("store {llvm} {loaded}, {llvm}* {slot}"));
            worker.scopes[0].insert(
                cap_name.clone(),
                Binding {
                    ptr: slot,
                    typ: cap_typ.clone(),
                },
            );
        }

        let idx_slot = worker.fresh_alloca(&Type::I32)?;
        worker.emit(format!("store i32 %chunk_start, i32* {idx_slot}"));
        let loop_cond = worker.fresh_label("par.cond");
        let loop_body = worker.fresh_label("par.body");
        let loop_exit = worker.fresh_label("par.exit");

        worker.emit(format!("br label %{loop_cond}"));
        worker.terminated = true;

        worker.emit_label(&loop_cond);
        let cur_idx = worker.fresh_temp();
        let more = worker.fresh_temp();
        worker.emit(format!("{cur_idx} = load i32, i32* {idx_slot}"));
        worker.emit(format!("{more} = icmp slt i32 {cur_idx}, %chunk_end"));
        worker.emit(format!(
            "br i1 {more}, label %{loop_body}, label %{loop_exit}"
        ));
        worker.terminated = true;

        worker.emit_label(&loop_body);
        worker.scopes.push(HashMap::new());
        worker.scopes.last_mut().unwrap().insert(
            var.to_string(),
            Binding {
                ptr: idx_slot.clone(),
                typ: Type::I32,
            },
        );
        // The output buffer belongs to the caller and predates this mark.
        // Recycle private allocations on the worker that actually made them.
        let scratch = crate::compiler::worker_needs_scratch(body, &element_type, |name| {
            self.globals.signatures.get(name).is_some_and(|s| crate::compiler::type_is_pointer(&s.1))
        });
        if scratch {
            worker.emit("%scratch = call { i8*, i64 } @heme_rt_heap_mark()");
            worker.emit("%scratch.base = extractvalue { i8*, i64 } %scratch, 0");
            worker.emit("%scratch.offset = extractvalue { i8*, i64 } %scratch, 1");
        }
        let elem_val = worker.compile_block(body)?;
        worker.scopes.pop();
        if !worker.terminated {
            let Some((val_name, val_typ)) = elem_val else {
                return err("llvm par_map body produced no value");
            };
            let converted = worker.compile_conversion((val_name, val_typ), &element_type)?;
            let out_idx32 = worker.fresh_temp();
            let out_idx64 = worker.fresh_temp();
            worker.emit(format!("{out_idx32} = sub i32 {cur_idx}, {w_base_start}"));
            worker.emit(format!("{out_idx64} = zext i32 {out_idx32} to i64"));
            worker.compile_array_store(&w_out, &out_idx64, &element_type, &converted.0)?;
            if scratch {
                worker.emit("call void @heme_rt_heap_reset(i8* %scratch.base, i64 %scratch.offset)");
            }
            let next_idx = worker.fresh_temp();
            worker.emit(format!("{next_idx} = add i32 {cur_idx}, 1"));
            worker.emit(format!("store i32 {next_idx}, i32* {idx_slot}"));
            worker.emit(format!("br label %{loop_cond}"));
            worker.terminated = true;
        }

        worker.emit_label(&loop_exit);
        worker.emit("ret void");

        let mut worker_ir = format!(
            "define internal void @{worker_sym}(i32 %chunk_start, i32 %chunk_end, i8* %env) nounwind {{\nentry:\n"
        );
        worker_ir.push_str(&worker.allocas);
        worker_ir.push_str(&worker.body);
        worker_ir.push_str("}\n\n");
        self.extra_functions.extend(worker.extra_functions);
        self.extra_functions.push(worker_ir);

        if let Some(name) = var.strip_prefix(crate::compiler::tasks::TASK) {
            let ptr = self.fresh_alloca(&Type::Ptr)?;
            let handle = self.fresh_temp();
            self.emit(format!("{handle} = call i8* @heme_rt_async_start(void (i32, i32, i8*)* @{worker_sym}, i8* {env_ptr})"));
            self.emit(format!("store i8* {handle}, i8** {ptr}"));
            self.scopes.last_mut().unwrap().insert(format!(".join.{name}"), Binding {ptr,typ:Type::Ptr});
        } else {
            self.emit(format!(
                "call void @heme_rt_par_dispatch(i32 {}, i32 {}, void (i32, i32, i8*)* @{worker_sym}, i8* {env_ptr})",
                start_val.0, end_val.0
            ));
        }

        Ok((out_ptr, Type::MutSlice(Box::new(element_type))))
    }

    fn compile_block(&mut self, block: &Block) -> Result<Option<(String, Type)>> {
        self.scopes.push(HashMap::new());
        let mut result = None;
        for stmt in block {
            // The type checker accepts code after a return. It never runs.
            if self.terminated {
                break;
            }
            match stmt {
                Stmt::Let {
                    name, typ, expr, ..
                } => {
                    let value = self.compile_expr(expr)?;
                    if self.terminated {
                        break;
                    }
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
                        if value.1 == Type::Unit {
                            self.emit("ret void");
                        } else {
                            let llvm = llvm_type(&value.1)?;
                            self.emit(format!("ret {llvm} {}", value.0));
                        }
                        self.terminated = true;
                    }
                }
                Stmt::While { cond, body } => self.compile_while(cond, body)?,
                Stmt::IndexAssign { array, index, expr } => {
                    self.compile_index_assign(stmt, array, index, expr)?;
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
            // The type checker accepts code after a return. It never runs.
            if self.terminated {
                break;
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
                    if self.terminated {
                        break;
                    }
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
                    self.compile_index_assign(stmt, array, index, expr)?;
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
            if result_type == Type::Never {
                // Every path left the block before reaching this label.
                self.emit("unreachable");
                self.terminated = true;
            }
            Ok(("0".to_string(), result_type))
        }
    }

    fn finish_match_arm(
        &mut self,
        value: Option<(String, Type)>,
        result_type: &Type,
        result_ptr: &Option<String>,
        merge_label: &str,
    ) -> Result<()> {
        if self.terminated {
            return Ok(());
        }
        if let Some(result_ptr) = result_ptr {
            let llvm = llvm_type(result_type)?;
            let value = match value {
                Some(value) => self.compile_conversion(value, result_type)?.0,
                None => zero_value(result_type)?.to_string(),
            };
            self.emit(format!("store {llvm} {value}, {llvm}* {result_ptr}"));
        }
        self.emit(format!("br label %{merge_label}"));
        self.terminated = true;
        Ok(())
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
        let Some(declaration) = self.globals.enums.get(enum_name.as_str()).copied() else {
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
            if arm.variant == crate::compiler::surface::WILDCARD {
                let arm_label = self.fresh_label("match.rest");
                self.emit(format!("br label %{arm_label}"));
                self.terminated = true;
                self.emit_label(&arm_label);
                let value = self.compile_block(&arm.body)?;
                self.finish_match_arm(value, &result_type, &result_ptr, &merge_label)?;
                self.emit_label(&next_labels[arm_index]);
                continue;
            }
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
            self.finish_match_arm(arm_result, &result_type, &result_ptr, &merge_label)?;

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
            if result_type == Type::Never {
                // Every path left the block before reaching this label.
                self.emit("unreachable");
                self.terminated = true;
            }
            Ok(("0".to_string(), result_type))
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

    fn compile_while(&mut self, cond: &Expr, body: &Block) -> Result<()> {
        use crate::compiler::affine::{lower, Plan};
        let casts = !self.globals.signatures.contains_key("i32") && !self.globals.signatures.contains_key("i64");
        match lower(cond, body, casts, |name| self.lookup(name).ok().map(|binding| binding.typ)) {
            Some(Plan::Complete(fast)) => return self.compile_affine_jump(cond, body, &fast),
            // LLVM already vectorizes the bounds-versioned plain sum.
            Some(Plan::Batches(batch)) if batch.factor != 1 => {
                self.compile_affine_groups(&batch)?;
                return self.compile_while_loop(cond, body, false);
            }
            _ => {}
        }
        if self.try_compile_range_versioned_while(cond, body)? {
            return Ok(());
        }
        self.compile_while_loop(cond, body, true)
    }

    /// Loop versioning for bounds checks: for an innermost `while iv < bound` /
    /// `while iv <= bound` loop whose induction variable only advances by a final
    /// `iv = iv + 1`, every body access `a[iv]`, `a[iv + off]`, `a[off + iv]`, or
    /// `a[iv - off]` (with `a`, `off`, and `bound` loop-invariant) touches indexes
    /// inside one contiguous interval. A preheader test proves the whole interval
    /// is in range in exact i64 arithmetic; if it holds, a copy of the loop runs
    /// without those checks, otherwise the original checked loop runs, so traps
    /// and their ordering relative to side effects are unchanged.
    fn try_compile_range_versioned_while(&mut self, cond: &Expr, body: &Block) -> Result<bool> {
        let Some(last) = body.last() else {
            return Ok(false);
        };
        let Stmt::Assign { name: iv, expr: step } = last else {
            return Ok(false);
        };
        if !match_increment_by_one(step, iv) {
            return Ok(false);
        }
        let Ok(iv_binding) = self.lookup(iv) else {
            return Ok(false);
        };
        if iv_binding.typ != Type::I32 {
            return Ok(false);
        }

        let mut effects = BodyEffects::default();
        scan_block_effects(&body[..body.len() - 1], &mut effects);
        if effects.has_loop
            || effects.assigned.contains(iv.as_str())
            || effects.bound.contains(iv.as_str())
        {
            return Ok(false);
        }
        let invariant = |expr: &Expr, effects: &BodyEffects| {
            let mut vars = HashSet::new();
            loop_invariant_pure_expr(expr, &mut vars)
                && vars.iter().all(|var| {
                    var != iv
                        && !effects.assigned.contains(var.as_str())
                        && !effects.bound.contains(var.as_str())
                })
        };

        let mut guard = None;
        let mut conjuncts = Vec::new();
        collect_conjuncts(cond, &mut conjuncts);
        for conjunct in conjuncts {
            let Expr::Binary(op, left, right) = conjunct else {
                continue;
            };
            let (bound, inclusive) = match (op.as_str(), left.as_ref(), right.as_ref()) {
                ("<", Expr::Var(name), bound) if name == iv => (bound, false),
                ("<=", Expr::Var(name), bound) if name == iv => (bound, true),
                (">", bound, Expr::Var(name)) if name == iv => (bound, false),
                (">=", bound, Expr::Var(name)) if name == iv => (bound, true),
                _ => continue,
            };
            if invariant(bound, &effects) && self.infer_expr(bound).ok() == Some(Type::I32) {
                guard = Some((bound, inclusive));
                break;
            }
        }
        let Some((bound, inclusive)) = guard else {
            return Ok(false);
        };

        let mut sites = Vec::new();
        collect_block_index_sites(&body[..body.len() - 1], &mut sites);
        struct RangeCheck<'e> {
            array: String,
            offset: Option<&'e Expr>,
            negate: bool,
            is_str: bool,
        }
        let mut checks: Vec<RangeCheck> = Vec::new();
        let mut keys: Vec<String> = Vec::new();
        let mut proven_exprs = HashSet::new();
        let mut proven_stmts = HashSet::new();
        for site in sites {
            if effects.assigned.contains(site.array)
                || effects.bound.contains(site.array)
            {
                continue;
            }
            let Ok(array_binding) = self.lookup(site.array) else {
                continue;
            };
            let is_str = array_binding.typ == Type::Str;
            if !is_str && array_element_type(&array_binding.typ).is_none() {
                continue;
            }
            if site.is_store && is_str {
                continue;
            }
            let Some((offset, negate)) = split_affine_index(site.index, iv) else {
                continue;
            };
            if let Some(offset) = offset {
                if !invariant(offset, &effects) || self.infer_expr(offset).ok() != Some(Type::I32) {
                    continue;
                }
            }
            let key = format!("{}|{:?}|{}", site.array, offset, negate);
            if !keys.contains(&key) {
                keys.push(key);
                checks.push(RangeCheck {
                    array: site.array.to_string(),
                    offset,
                    negate,
                    is_str,
                });
            }
            if site.is_store {
                proven_stmts.insert(site.addr);
            } else {
                proven_exprs.insert(site.addr);
            }
        }
        if checks.is_empty() {
            return Ok(false);
        }

        let lo = self.fresh_temp();
        let lo64 = self.fresh_temp();
        self.emit(format!("{lo} = load i32, i32* {}", iv_binding.ptr));
        self.emit(format!("{lo64} = sext i32 {lo} to i64"));
        let bound_value = self.compile_expr(bound)?;
        let bound64 = self.fresh_temp();
        self.emit(format!("{bound64} = sext i32 {} to i64", bound_value.0));
        let end64 = if inclusive {
            let temp = self.fresh_temp();
            self.emit(format!("{temp} = add i64 {bound64}, 1"));
            temp
        } else {
            bound64.clone()
        };
        let last64 = self.fresh_temp();
        self.emit(format!("{last64} = sub i64 {end64}, 1"));
        let mut all_ok = "true".to_string();
        for check in &checks {
            let array_value = self.compile_expr(&Expr::Var(check.array.clone()))?;
            let len64 = if check.is_str {
                let lenptr = self.fresh_temp();
                let len32 = self.fresh_temp();
                let len64 = self.fresh_temp();
                self.emit(format!("{lenptr} = bitcast i8* {} to i32*", array_value.0));
                self.emit(format!("{len32} = load i32, i32* {lenptr}"));
                self.emit(format!("{len64} = sext i32 {len32} to i64"));
                len64
            } else {
                let lenptr = self.fresh_temp();
                let len64 = self.fresh_temp();
                self.emit(format!("{lenptr} = bitcast i8* {} to i64*", array_value.0));
                self.emit(format!("{len64} = load i64, i64* {lenptr}"));
                len64
            };
            let (first, last_index) = match check.offset {
                None => (lo64.clone(), last64.clone()),
                Some(offset) => {
                    let offset_value = self.compile_expr(offset)?;
                    let offset64 = self.fresh_temp();
                    self.emit(format!("{offset64} = sext i32 {} to i64", offset_value.0));
                    let instruction = if check.negate { "sub" } else { "add" };
                    let first = self.fresh_temp();
                    let last_index = self.fresh_temp();
                    self.emit(format!("{first} = {instruction} i64 {lo64}, {offset64}"));
                    self.emit(format!("{last_index} = {instruction} i64 {last64}, {offset64}"));
                    (first, last_index)
                }
            };
            let lower_ok = self.fresh_temp();
            let upper_ok = self.fresh_temp();
            let both = self.fresh_temp();
            self.emit(format!("{lower_ok} = icmp sge i64 {first}, 0"));
            self.emit(format!("{upper_ok} = icmp slt i64 {last_index}, {len64}"));
            self.emit(format!("{both} = and i1 {lower_ok}, {upper_ok}"));
            let combined = self.fresh_temp();
            self.emit(format!("{combined} = and i1 {all_ok}, {both}"));
            all_ok = combined;
        }
        if inclusive {
            // `iv <= i32::MAX` would wrap `iv + 1`, so the interval argument fails.
            let no_wrap = self.fresh_temp();
            let combined = self.fresh_temp();
            self.emit(format!("{no_wrap} = icmp slt i64 {bound64}, 2147483647"));
            self.emit(format!("{combined} = and i1 {all_ok}, {no_wrap}"));
            all_ok = combined;
        }
        let empty = self.fresh_temp();
        let use_fast = self.fresh_temp();
        self.emit(format!("{empty} = icmp sge i64 {lo64}, {end64}"));
        self.emit(format!("{use_fast} = select i1 {empty}, i1 true, i1 {all_ok}"));
        let fast_label = self.fresh_label("while.rangeok");
        let checked_label = self.fresh_label("while.checked");
        let join_label = self.fresh_label("while.versioned.end");
        self.emit(format!(
            "br i1 {use_fast}, label %{fast_label}, label %{checked_label}"
        ));
        self.terminated = true;

        self.emit_label(&fast_label);
        let mut proven_nsw = HashSet::new();
        proven_nsw.insert(step as *const Expr as usize);
        let saved_exprs = std::mem::replace(&mut self.proven_index_exprs, proven_exprs);
        let saved_stmts = std::mem::replace(&mut self.proven_index_stmts, proven_stmts);
        let saved_nsw = std::mem::replace(&mut self.proven_nsw_add_exprs, proven_nsw);
        self.float_prefix(cond, body, &lo64, &end64, &iv_binding.ptr)?;
        let fast = self.compile_while_loop(cond, body, false);
        self.proven_index_exprs = saved_exprs;
        self.proven_index_stmts = saved_stmts;
        self.proven_nsw_add_exprs = saved_nsw;
        fast?;
        if !self.terminated {
            self.emit(format!("br label %{join_label}"));
            self.terminated = true;
        }

        self.emit_label(&checked_label);
        self.compile_while_loop(cond, body, true)?;
        if !self.terminated {
            self.emit(format!("br label %{join_label}"));
            self.terminated = true;
        }
        self.emit_label(&join_label);
        Ok(true)
    }

    fn compile_while_loop(&mut self, cond: &Expr, body: &Block, allow_unroll: bool) -> Result<()> {
        let cond_label = self.fresh_label("while.cond");
        let body_label = self.fresh_label("while.body");
        let end_label = self.fresh_label("while.end");
        let emitted_unroll =
            allow_unroll && self.try_compile_unrolled_affine_while(cond, body, &cond_label)?;
        if !emitted_unroll {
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

#[derive(Default)]
struct BodyEffects {
    assigned: HashSet<String>,
    bound: HashSet<String>,
    has_loop: bool,
}

fn scan_block_effects(block: &[Stmt], effects: &mut BodyEffects) {
    for stmt in block {
        match stmt {
            Stmt::Let { name, expr, .. } => {
                effects.bound.insert(name.clone());
                scan_expr_effects(expr, effects);
            }
            Stmt::Assign { name, expr } => {
                effects.assigned.insert(name.clone());
                scan_expr_effects(expr, effects);
            }
            Stmt::Return(expr) | Stmt::ExprStmt(expr) | Stmt::FinalExpr(expr) => {
                scan_expr_effects(expr, effects)
            }
            Stmt::While { cond, body } => {
                effects.has_loop = true;
                scan_expr_effects(cond, effects);
                scan_block_effects(body, effects);
            }
            Stmt::IndexAssign { array, index, expr } => {
                scan_expr_effects(array, effects);
                scan_expr_effects(index, effects);
                scan_expr_effects(expr, effects);
            }
            Stmt::Break | Stmt::Continue => {}
        }
    }
}

fn scan_expr_effects(expr: &Expr, effects: &mut BodyEffects) {
    match expr {
        Expr::IntLit(_)
        | Expr::I64Lit(_)
        | Expr::F32Lit(_)
        | Expr::F64Lit(_)
        | Expr::BoolLit(_)
        | Expr::StringLit(_)
        | Expr::Var(_) => {}
        Expr::Unary(_, inner) | Expr::TupleIndex(inner, _) | Expr::Field(inner, _) => {
            scan_expr_effects(inner, effects)
        }
        Expr::Binary(_, left, right) | Expr::Index(left, right) => {
            scan_expr_effects(left, effects);
            scan_expr_effects(right, effects);
        }
        Expr::Call(_, args) | Expr::ArrayLit(args) => {
            for arg in args {
                scan_expr_effects(arg, effects);
            }
        }
        Expr::If(cond, then_block, else_block) => {
            scan_expr_effects(cond, effects);
            scan_block_effects(then_block, effects);
            scan_block_effects(else_block, effects);
        }
        Expr::RecordLit(fields) => {
            for (_, value) in fields {
                scan_expr_effects(value, effects);
            }
        }
        Expr::EnumConstruct { payload, .. } => {
            if let Some(payload) = payload {
                scan_expr_effects(payload, effects);
            }
        }
        Expr::Match(scrutinee, arms) => {
            scan_expr_effects(scrutinee, effects);
            for arm in arms {
                if let Some(binding) = &arm.binding {
                    effects.bound.insert(binding.clone());
                }
                scan_block_effects(&arm.body, effects);
            }
        }
        Expr::Borrow { target, mutable } => {
            if *mutable {
                if let Expr::Var(name) = target.as_ref() {
                    effects.assigned.insert(name.clone());
                }
            }
            scan_expr_effects(target, effects);
        }
        Expr::ParMap { var, start, end, body } => {
            effects.has_loop = true;
            effects.bound.insert(var.clone());
            scan_expr_effects(start, effects);
            scan_expr_effects(end, effects);
            scan_block_effects(body, effects);
        }
    }
}

/// Pure, trap-free scalar expressions (plus `len(x)` of a variable, since array
/// and string lengths are immutable) whose value depends only on `vars`.
fn loop_invariant_pure_expr(expr: &Expr, vars: &mut HashSet<String>) -> bool {
    match expr {
        Expr::IntLit(_) | Expr::I64Lit(_) | Expr::F32Lit(_) | Expr::F64Lit(_) | Expr::BoolLit(_) => true,
        Expr::Var(name) => {
            vars.insert(name.clone());
            true
        }
        Expr::Unary(_, inner) => loop_invariant_pure_expr(inner, vars),
        Expr::Binary(op, left, right) => {
            !matches!(op.as_str(), "/" | "%" | "&&" | "||")
                && loop_invariant_pure_expr(left, vars)
                && loop_invariant_pure_expr(right, vars)
        }
        Expr::Call(name, args) if name == "len" && args.len() == 1 => {
            matches!(&args[0], Expr::Var(_)) && loop_invariant_pure_expr(&args[0], vars)
        }
        _ => false,
    }
}

fn collect_conjuncts<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
    match expr {
        Expr::Binary(op, left, right) if op == "&&" => {
            collect_conjuncts(left, out);
            collect_conjuncts(right, out);
        }
        other => out.push(other),
    }
}

/// Splits `iv`, `iv + off`, `off + iv`, or `iv - off` into `(off, negate)`.
fn split_affine_index<'e>(index: &'e Expr, iv: &str) -> Option<(Option<&'e Expr>, bool)> {
    let is_iv = |expr: &Expr| matches!(expr, Expr::Var(name) if name == iv);
    if is_iv(index) {
        return Some((None, false));
    }
    let Expr::Binary(op, left, right) = index else {
        return None;
    };
    match op.as_str() {
        "+" if is_iv(left) => Some((Some(right.as_ref()), false)),
        "+" if is_iv(right) => Some((Some(left.as_ref()), false)),
        "-" if is_iv(left) => Some((Some(right.as_ref()), true)),
        _ => None,
    }
}

struct IndexSite<'e> {
    addr: usize,
    array: &'e str,
    index: &'e Expr,
    is_store: bool,
}

fn collect_block_index_sites<'e>(block: &'e [Stmt], sites: &mut Vec<IndexSite<'e>>) {
    for stmt in block {
        match stmt {
            Stmt::Let { expr, .. }
            | Stmt::Assign { expr, .. }
            | Stmt::Return(expr)
            | Stmt::ExprStmt(expr)
            | Stmt::FinalExpr(expr) => collect_expr_index_sites(expr, sites),
            Stmt::While { cond, body } => {
                collect_expr_index_sites(cond, sites);
                collect_block_index_sites(body, sites);
            }
            Stmt::IndexAssign { array, index, expr } => {
                if let Expr::Var(name) = array {
                    sites.push(IndexSite {
                        addr: stmt as *const Stmt as usize,
                        array: name,
                        index,
                        is_store: true,
                    });
                }
                collect_expr_index_sites(array, sites);
                collect_expr_index_sites(index, sites);
                collect_expr_index_sites(expr, sites);
            }
            Stmt::Break | Stmt::Continue => {}
        }
    }
}

fn collect_expr_index_sites<'e>(expr: &'e Expr, sites: &mut Vec<IndexSite<'e>>) {
    match expr {
        Expr::IntLit(_)
        | Expr::I64Lit(_)
        | Expr::F32Lit(_)
        | Expr::F64Lit(_)
        | Expr::BoolLit(_)
        | Expr::StringLit(_)
        | Expr::Var(_) => {}
        Expr::Index(target, index) => {
            if let Expr::Var(name) = target.as_ref() {
                sites.push(IndexSite {
                    addr: expr as *const Expr as usize,
                    array: name,
                    index,
                    is_store: false,
                });
            }
            collect_expr_index_sites(target, sites);
            collect_expr_index_sites(index, sites);
        }
        Expr::Unary(_, inner)
        | Expr::TupleIndex(inner, _)
        | Expr::Field(inner, _)
        | Expr::Borrow { target: inner, .. } => collect_expr_index_sites(inner, sites),
        Expr::Binary(_, left, right) => {
            collect_expr_index_sites(left, sites);
            collect_expr_index_sites(right, sites);
        }
        Expr::Call(_, args) | Expr::ArrayLit(args) => {
            for arg in args {
                collect_expr_index_sites(arg, sites);
            }
        }
        Expr::If(cond, then_block, else_block) => {
            collect_expr_index_sites(cond, sites);
            collect_block_index_sites(then_block, sites);
            collect_block_index_sites(else_block, sites);
        }
        Expr::RecordLit(fields) => {
            for (_, value) in fields {
                collect_expr_index_sites(value, sites);
            }
        }
        Expr::EnumConstruct { payload, .. } => {
            if let Some(payload) = payload {
                collect_expr_index_sites(payload, sites);
            }
        }
        Expr::Match(scrutinee, arms) => {
            collect_expr_index_sites(scrutinee, sites);
            for arm in arms {
                collect_block_index_sites(&arm.body, sites);
            }
        }
        Expr::ParMap { start, end, .. } => {
            collect_expr_index_sites(start, sites);
            collect_expr_index_sites(end, sites);
        }
    }
}

fn expr_is_pure_scalar_no_trap(expr: &Expr) -> bool {
    match expr {
        Expr::IntLit(_) | Expr::I64Lit(_) | Expr::F32Lit(_) | Expr::F64Lit(_) | Expr::BoolLit(_) | Expr::Var(_) => {
            true
        }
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

fn compile_function(
    module: &ModuleAst,
    function: &Function,
    globals: &Globals,
    symbol_override: Option<&str>,
    self_call_target: Option<(String, String)>,
    fn_attrs: &str,
) -> Result<String> {
    let symbol = symbol_override
        .map(str::to_string)
        .unwrap_or_else(|| llvm_user_symbol(&function.name));
    let mut compiler = FunctionCompiler::new(module, globals);
    compiler.self_call_target = self_call_target;
    compiler.fn_symbol = symbol.clone();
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
    let result_type = llvm_result_type(&function.return_type)?;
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
    for extra in compiler.extra_functions {
        text.push_str(&extra);
    }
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
    crate::compiler::numeric_result(name).is_some() || matches!(
        name,
        "tuple"
            | "array"
            | "byte_string"
            | "bytepack"
            | "read_file"
            | "read_file_at"
            | "str_find_byte"
            | "str_count_byte"
            | "str_find"
            | "write_file"
            | "len"
            | "arg_count"
            | "arg"
            | "clock_monotonic_ns"
            | "sys_is_err"
            | "sys_errno"
            | "sys_openat"
            | "sys_openat_ptr"
            | "sys_close"
            | "sys_read"
            | "sys_write"
            | "sys_lseek"
            | "sys_fstat_size"
            | "sys_clock_gettime_ns"
            | "sys_statx"
            | "sys_statx_ptr"
            | "sys_openat2"
            | "sys_openat2_ptr"
            | "sys_mkdirat"
            | "sys_unlinkat"
            | "sys_renameat2"
            | "sys_getdents64"
            | "sys_read_dir"
            | "sys_ftruncate"
            | "sys_fsync"
            | "sys_pipe2"
            | "sys_dup"
            | "sys_dup3"
            | "sys_fork"
            | "sys_parallelism"
            | "sys_exit"
            | "sys_sched_yield"
            | "sys_mmap_shared"
            | "sys_mmap_private"
            | "sys_mmap_file"
            | "sys_munmap"
            | "sys_ptr_is_null"
            | "sys_memory_str"
            | "sys_str_ptr"
            | "sys_ptr_write_byte"
            | "sys_ptr_read_i64"
            | "sys_ptr_read_byte"
            | "sys_ptr_count_byte"
            | "sys_ptr_find_byte"
            | "sys_ptr_write_i64"
            | "sys_ptr_write_str"
            | "sys_ptr_write_str_range"
            | "sys_write_ptr"
            | "sys_read_ptr"
            | "sys_atomic_add"
            | "sys_execve"
            | "sys_wait4"
            | "sys_getrandom"
            | "sys_envp_count"
            | "sys_envp"
            | "sys_auxv"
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
        Expr::IntLit(_)
        | Expr::I64Lit(_)
        | Expr::F32Lit(_)
        | Expr::F64Lit(_)
        | Expr::BoolLit(_)
        | Expr::StringLit(_)
        | Expr::Var(_) => {}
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
        Expr::ParMap { start, end, body, .. } => {
            scan_expr_recursion(start, fn_name, arity, false, stats);
            scan_expr_recursion(end, fn_name, arity, false, stats);
            scan_block_recursion(body, fn_name, arity, false, stats);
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
        Expr::IntLit(_)
        | Expr::I64Lit(_)
        | Expr::F32Lit(_)
        | Expr::F64Lit(_)
        | Expr::BoolLit(_)
        | Expr::StringLit(_)
        | Expr::Var(_) => false,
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
        Expr::ParMap { start, end, body, .. } => {
            expr_calls_function(start, name)
                || expr_calls_function(end, name)
                || block_calls_function(body, name)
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

fn compile_heap_scope_wrapper(function: &Function, inner_symbol: &str) -> Result<String> {
    let result_type = llvm_result_type(&function.return_type)?;
    let mut params = Vec::new();
    let mut args = Vec::new();
    for param in &function.params {
        let llvm = llvm_type(&param.typ)?;
        params.push(format!("{llvm} %arg_{}", param.name));
        args.push(format!("{llvm} %arg_{}", param.name));
    }
    let call = format!("@{inner_symbol}({})", args.join(", "));
    let (call_line, ret_line) = if function.return_type == Type::Unit {
        (format!("  call void {call}"), "  ret void".to_string())
    } else {
        (
            format!("  %result = call {result_type} {call}"),
            format!("  ret {result_type} %result"),
        )
    };
    Ok(format!(
        "define internal {result_type} @{name}({params}) nounwind {{\nentry:\n  %heapmark = call {{ i8*, i64 }} @heme_rt_heap_mark()\n  %heapbase = extractvalue {{ i8*, i64 }} %heapmark, 0\n  %heapoffset = extractvalue {{ i8*, i64 }} %heapmark, 1\n{call_line}\n  call void @heme_rt_heap_reset(i8* %heapbase, i64 %heapoffset)\n{ret_line}\n}}\n\n",
        name = llvm_user_symbol(&function.name),
        params = params.join(", "),
    ))
}

fn compile_memo_wrapper(function: &Function) -> String {
    let symbol = llvm_user_symbol(&function.name);
    let name = &function.name;
    format!(
        r#"@heme_memo_{name} = internal global [3072 x i32] zeroinitializer, align 64

define internal i32 @{symbol}(i32 %arg_value) {{
entry:
  %masked = and i32 %arg_value, 1023
  %slotbase = mul i32 %masked, 3
  %base64 = zext i32 %slotbase to i64
  %stateptr = getelementptr inbounds [3072 x i32], [3072 x i32]* @heme_memo_{name}, i64 0, i64 %base64
  %keyindex = add nuw nsw i64 %base64, 1
  %keyptr = getelementptr inbounds [3072 x i32], [3072 x i32]* @heme_memo_{name}, i64 0, i64 %keyindex
  %state = load atomic i32, i32* %stateptr acquire, align 4
  %isvalid = icmp eq i32 %state, 2
  br i1 %isvalid, label %checkkey, label %miss

checkkey:
  %key = load i32, i32* %keyptr, align 4
  %samekey = icmp eq i32 %key, %arg_value
  br i1 %samekey, label %hit, label %collision

hit:
  %valueindex = add nuw nsw i64 %base64, 2
  %valueptr = getelementptr inbounds [3072 x i32], [3072 x i32]* @heme_memo_{name}, i64 0, i64 %valueindex
  %cached = load i32, i32* %valueptr, align 4
  ret i32 %cached

collision:
  %collresult = call i32 @heme_impl_{name}(i32 %arg_value)
  ret i32 %collresult

miss:
  %result = call i32 @heme_impl_{name}(i32 %arg_value)
  %claim = cmpxchg i32* %stateptr, i32 0, i32 1 acq_rel monotonic
  %won = extractvalue {{ i32, i1 }} %claim, 1
  br i1 %won, label %publish, label %done

publish:
  store i32 %arg_value, i32* %keyptr, align 4
  %resultindex = add nuw nsw i64 %base64, 2
  %resultptr = getelementptr inbounds [3072 x i32], [3072 x i32]* @heme_memo_{name}, i64 0, i64 %resultindex
  store i32 %result, i32* %resultptr, align 4
  store atomic i32 2, i32* %stateptr release, align 4
  br label %done

done:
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
        Expr::IntLit(_) | Expr::I64Lit(_) | Expr::F32Lit(_) | Expr::F64Lit(_) | Expr::BoolLit(_) | Expr::Var(_) => {}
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
        Expr::ParMap { start, end, body, .. } => {
            collect_expr_strings(start, literals);
            collect_expr_strings(end, literals);
            collect_block_strings(body, literals);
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

fn collect_globals(module: &ModuleAst) -> Globals<'_> {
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
    let mut signatures: HashMap<&str, (Vec<Type>, Type)> = HashMap::new();
    for function in &module.functions {
        let params = function.params.iter().map(|param| param.typ.clone()).collect();
        signatures.insert(&function.name, (params, function.return_type.clone()));
    }
    for foreign in &module.foreigns {
        let params = foreign.params.iter().map(|param| param.typ.clone()).collect();
        signatures.insert(&foreign.name, (params, foreign.return_type.clone()));
    }
    Globals {
        literals,
        definitions,
        signatures,
        foreigns: module.foreigns.iter().map(|foreign| (foreign.name.as_str(), foreign)).collect(),
        enums: module.enums.iter().map(|decl| (decl.name.as_str(), decl)).collect(),
    }
}

const MAIN_WRAPPER_IR: &str = r#"
module asm ".globl _start\0A_start:\0A  movq (%rsp), %rdi\0A  leaq 8(%rsp), %rsi\0A  andq $-16, %rsp\0A  call heme_start\0A"

define void @heme_start(i64 %argc64, i8** %argv) {
entry:
  %tls0 = getelementptr [32 x [8 x i64]], [32 x [8 x i64]]* @heme_tls_slabs, i64 0, i64 0, i64 0
  %tls0_int = ptrtoint i64* %tls0 to i64
  store i64 %tls0_int, i64* %tls0
  %arch = call i64 @heme_rt_syscall(i64 158, i64 4098, i64 %tls0_int, i64 0, i64 0, i64 0, i64 0)
  %arch_bad = icmp ne i64 %arch, 0
  br i1 %arch_bad, label %tls_fail, label %tls_ok

tls_fail:
  call void @abort()
  unreachable

tls_ok:
  %argc = trunc i64 %argc64 to i32
  store i32 %argc, i32* @heme_argc
  store i8** %argv, i8*** @heme_argv
  %result = call i32 @heme.entry()
  %exitcode = zext i32 %result to i64
  %exit = call i64 @heme_rt_syscall(i64 231, i64 %exitcode, i64 0, i64 0, i64 0, i64 0, i64 0)
  unreachable
}
"#;

const LINUX_STARTUP_IR: &str = r#"
module asm ".globl heme_rt_clone_thread\0Aheme_rt_clone_thread:\0A  subq $16, %rdi\0A  movq %rsi, 0(%rdi)\0A  movq %rdx, 8(%rdi)\0A  movq %rdi, %rsi\0A  movq $0x50f00, %rdi\0A  xorq %rdx, %rdx\0A  xorq %r10, %r10\0A  xorq %r8, %r8\0A  movq $56, %rax\0A  syscall\0A  testq %rax, %rax\0A  jnz .Lheme_clone_parent\0A  xorq %rbp, %rbp\0A  popq %rax\0A  popq %rdi\0A  call *%rax\0A  xorq %rdi, %rdi\0A  movq $60, %rax\0A  syscall\0A.Lheme_clone_parent:\0A  ret\0A"

declare i64 @heme_rt_clone_thread(i8*, void (i8*)*, i8*)
declare i64 @llvm.ctpop.i64(i64)

@heme_argc = internal global i32 0
@heme_argv = internal global i8** null
@heme_tls_slabs = internal global [32 x [8 x i64]] zeroinitializer, align 64

@heme_par_active = internal global i32 0, align 4
@heme_par_initialized = internal global i32 0, align 4
@heme_par_num_workers = internal global i32 0, align 4
@heme_par_epoch = internal global i32 0, align 4
@heme_par_remaining = internal global i32 0, align 4
@heme_par_fn = internal global void (i32, i32, i8*)* null, align 8
@heme_par_env = internal global i8* null, align 8
@heme_par_end = internal global i64 0, align 8
@heme_par_next = internal global i64 0, align 8
@heme_par_chunk = internal global i64 1, align 8

"#;

const LINUX_SYSCALL_AND_TRAPS_IR: &str = r#"define internal i64 @heme_rt_syscall(i64 %num, i64 %a1, i64 %a2, i64 %a3, i64 %a4, i64 %a5, i64 %a6) {
entry:
  %ret = call i64 asm sideeffect "syscall", "={rax},{rax},{rdi},{rsi},{rdx},{r10},{r8},{r9},~{rcx},~{r11},~{memory}"(i64 %num, i64 %a1, i64 %a2, i64 %a3, i64 %a4, i64 %a5, i64 %a6)
  ret i64 %ret
}

define internal void @abort() {
entry:
  %exit = call i64 @heme_rt_syscall(i64 231, i64 134, i64 0, i64 0, i64 0, i64 0, i64 0)
  unreachable
}

define internal void @heme_rt_trap() noreturn {
entry:
  call void asm sideeffect "ud2", "~{memory}"()
  unreachable
}

"#;

const LINUX_PRIVATE_SLAB_IR: &str = r#"define internal i64* @heme_rt_slab() alwaysinline {
  %slab_int = call i64 asm "movq %fs:0, $0", "=r"()
  %slab = inttoptr i64 %slab_int to i64*
  ret i64* %slab
}
"#;

const HEAP_IR: &str = r#"
; Allocates a record, enum value or array literal. The size is a nonzero
; multiple of 16. The caller stores every field, so reused bytes are not
; cleared. One shared copy keeps call sites small.
define internal noalias i8* @heme_rt_alloc(i64 %size) noinline nounwind {
entry:
  %slab = call i64* @heme_rt_slab()
  %off_slot = getelementptr i64, i64* %slab, i64 2
  %end_slot = getelementptr i64, i64* %slab, i64 3
  %offset = load i64, i64* %off_slot
  %end = load i64, i64* %end_slot
  %left = sub i64 %end, %offset
  %fits = icmp uge i64 %left, %size
  br i1 %fits, label %bump, label %slow

bump:
  %base_slot = getelementptr i64, i64* %slab, i64 1
  %base_int = load i64, i64* %base_slot
  %base = inttoptr i64 %base_int to i8*
  %ptr = getelementptr i8, i8* %base, i64 %offset
  %next = add i64 %offset, %size
  store i64 %next, i64* %off_slot
  ret i8* %ptr

slow:
  %fresh = call noalias i8* @heme_rt_malloc_dirty(i64 %size)
  ret i8* %fresh
}

define internal noalias i8* @heme_rt_malloc(i64 %size) noinline nounwind {
entry:
  %nonzero = icmp eq i64 %size, 0
  %effective = select i1 %nonzero, i64 16, i64 %size
  %aligned0 = add i64 %effective, 15
  %aligned = and i64 %aligned0, -16
  %slab = call i64* @heme_rt_slab()
  %base_slot = getelementptr i64, i64* %slab, i64 1
  %off_slot = getelementptr i64, i64* %slab, i64 2
  %end_slot = getelementptr i64, i64* %slab, i64 3
  %offset = load i64, i64* %off_slot
  %end = load i64, i64* %end_slot
  %remaining = sub i64 %end, %offset
  %fits = icmp uge i64 %remaining, %aligned
  br i1 %fits, label %current, label %grow

current:
  %base_int = load i64, i64* %base_slot
  %base = inttoptr i64 %base_int to i8*
  %ptr = getelementptr i8, i8* %base, i64 %offset
  %newoffset = add i64 %offset, %aligned
  store i64 %newoffset, i64* %off_slot
  %dirty_slot = getelementptr i64, i64* %slab, i64 4
  %dirty = load i64, i64* %dirty_slot
  %reused = icmp ult i64 %offset, %dirty
  br i1 %reused, label %rezero, label %done

rezero:
  %dirtyleft = sub i64 %dirty, %offset
  %rezerofits = icmp ult i64 %aligned, %dirtyleft
  %rezerolen = select i1 %rezerofits, i64 %aligned, i64 %dirtyleft
  %zeroed = call i8* @memset(i8* %ptr, i32 0, i64 %rezerolen)
  br label %done

done:
  ret i8* %ptr

grow:
  %big = icmp ugt i64 %aligned, 1048576
  %hugeround0 = add i64 %aligned, 2097151
  %hugeround = and i64 %hugeround0, -2097152
  %capacity = select i1 %big, i64 %hugeround, i64 1048576
  %mapint = call i64 @heme_rt_syscall(i64 9, i64 0, i64 %capacity, i64 3, i64 34, i64 -1, i64 0)
  %bad = icmp uge i64 %mapint, -4095
  br i1 %bad, label %oom, label %check_huge

oom:
  call void @abort()
  unreachable

check_huge:
  br i1 %big, label %hugepages, label %mapped

hugepages:
  %advised = call i64 @heme_rt_syscall(i64 28, i64 %mapint, i64 %capacity, i64 14, i64 0, i64 0, i64 0)
  br label %mapped

mapped:
  %map = inttoptr i64 %mapint to i8*
  store i64 %mapint, i64* %base_slot
  store i64 %aligned, i64* %off_slot
  store i64 %capacity, i64* %end_slot
  %newdirty_slot = getelementptr i64, i64* %slab, i64 4
  store i64 0, i64* %newdirty_slot
  ret i8* %map
}

define internal noalias i8* @heme_rt_malloc_dirty(i64 %size) noinline nounwind {
entry:
  %nonzero = icmp eq i64 %size, 0
  %effective = select i1 %nonzero, i64 16, i64 %size
  %aligned0 = add i64 %effective, 15
  %aligned = and i64 %aligned0, -16
  %slab = call i64* @heme_rt_slab()
  %base_slot = getelementptr i64, i64* %slab, i64 1
  %off_slot = getelementptr i64, i64* %slab, i64 2
  %end_slot = getelementptr i64, i64* %slab, i64 3
  %offset = load i64, i64* %off_slot
  %end = load i64, i64* %end_slot
  %remaining = sub i64 %end, %offset
  %fits = icmp uge i64 %remaining, %aligned
  br i1 %fits, label %current, label %grow

current:
  %base_int = load i64, i64* %base_slot
  %base = inttoptr i64 %base_int to i8*
  %ptr = getelementptr i8, i8* %base, i64 %offset
  %newoffset = add i64 %offset, %aligned
  store i64 %newoffset, i64* %off_slot
  %dirty_slot = getelementptr i64, i64* %slab, i64 4
  %dirty = load i64, i64* %dirty_slot
  %reused = icmp eq i64 0, 1
  br i1 %reused, label %rezero, label %done

rezero:
  %dirtyleft = sub i64 %dirty, %offset
  %rezerofits = icmp ult i64 %aligned, %dirtyleft
  %rezerolen = select i1 %rezerofits, i64 %aligned, i64 %dirtyleft
  %zeroed = call i8* @memset(i8* %ptr, i32 0, i64 %rezerolen)
  br label %done

done:
  ret i8* %ptr

grow:
  %big = icmp ugt i64 %aligned, 1048576
  %hugeround0 = add i64 %aligned, 2097151
  %hugeround = and i64 %hugeround0, -2097152
  %capacity = select i1 %big, i64 %hugeround, i64 1048576
  %mapint = call i64 @heme_rt_syscall(i64 9, i64 0, i64 %capacity, i64 3, i64 34, i64 -1, i64 0)
  %bad = icmp uge i64 %mapint, -4095
  br i1 %bad, label %oom, label %check_huge

oom:
  call void @abort()
  unreachable

check_huge:
  br i1 %big, label %hugepages, label %mapped

hugepages:
  %advised = call i64 @heme_rt_syscall(i64 28, i64 %mapint, i64 %capacity, i64 14, i64 0, i64 0, i64 0)
  br label %mapped

mapped:
  %map = inttoptr i64 %mapint to i8*
  store i64 %mapint, i64* %base_slot
  store i64 %aligned, i64* %off_slot
  store i64 %capacity, i64* %end_slot
  %newdirty_slot = getelementptr i64, i64* %slab, i64 4
  store i64 0, i64* %newdirty_slot
  ret i8* %map
}

; Entry mark for heap_scoped_functions wrappers: the calling thread's bump
; chunk base and offset from its TLS slab (slot 1 base, 2 offset, 3 end,
; 4 dirty high-water mark).
define internal { i8*, i64 } @heme_rt_heap_mark() {
entry:
  %slab = call i64* @heme_rt_slab()
  %base_slot = getelementptr i64, i64* %slab, i64 1
  %off_slot = getelementptr i64, i64* %slab, i64 2
  %base_int = load i64, i64* %base_slot
  %base = inttoptr i64 %base_int to i8*
  %offset = load i64, i64* %off_slot
  %withbase = insertvalue { i8*, i64 } undef, i8* %base, 0
  %mark = insertvalue { i8*, i64 } %withbase, i64 %offset, 1
  ret { i8*, i64 } %mark
}

; Rolls the calling thread's bump pointer back to a heap_scoped_functions entry
; mark. Only this thread's slab is touched, so other workers' memory is never
; reset. Bytes of the current chunk below the dirty mark may hold dead data;
; heme_rt_malloc zeroes them again before reuse.
define internal void @heme_rt_heap_reset(i8* %savedbase, i64 %savedoffset) {
entry:
  %slab = call i64* @heme_rt_slab()
  %base_slot = getelementptr i64, i64* %slab, i64 1
  %off_slot = getelementptr i64, i64* %slab, i64 2
  %dirty_slot = getelementptr i64, i64* %slab, i64 4
  %base_int = load i64, i64* %base_slot
  %base = inttoptr i64 %base_int to i8*
  %offset = load i64, i64* %off_slot
  %dirty = load i64, i64* %dirty_slot
  %same = icmp eq i8* %base, %savedbase
  %start = select i1 %same, i64 %savedoffset, i64 0
  %grew = icmp ugt i64 %offset, %dirty
  %newdirty = select i1 %grew, i64 %offset, i64 %dirty
  store i64 %newdirty, i64* %dirty_slot
  store i64 %start, i64* %off_slot
  ret void
}

"#;

const LINUX_WORKERS_AND_MEMORY_IR: &str = r#"
define internal i32 @heme_rt_detect_cpus() {
entry:
  %mask = alloca [16 x i64], align 8
  %maski8 = bitcast [16 x i64]* %mask to i8*
  %zero = call i8* @memset(i8* %maski8, i32 0, i64 128)
  %maskint = ptrtoint i8* %maski8 to i64
  %ret = call i64 @heme_rt_syscall(i64 204, i64 0, i64 128, i64 %maskint, i64 0, i64 0, i64 0)
  %ok = icmp sgt i64 %ret, 0
  br i1 %ok, label %count_init, label %fallback

count_init:
  br label %count_loop

count_loop:
  %i = phi i64 [ 0, %count_init ], [ %next_i, %count_body ]
  %acc = phi i64 [ 0, %count_init ], [ %next_acc, %count_body ]
  %more = icmp ult i64 %i, 16
  br i1 %more, label %count_body, label %count_done

count_body:
  %elem_ptr = getelementptr [16 x i64], [16 x i64]* %mask, i64 0, i64 %i
  %word = load i64, i64* %elem_ptr
  %bits = call i64 @llvm.ctpop.i64(i64 %word)
  %next_acc = add i64 %acc, %bits
  %next_i = add i64 %i, 1
  br label %count_loop

count_done:
  %at_least_one = icmp sgt i64 %acc, 0
  %clamped_lo = select i1 %at_least_one, i64 %acc, i64 1
  %too_many = icmp sgt i64 %clamped_lo, 32
  %clamped = select i1 %too_many, i64 32, i64 %clamped_lo
  %res = trunc i64 %clamped to i32
  ret i32 %res

fallback:
  ret i32 1
}

define internal void @heme_rt_par_work_loop() {
entry:
  %fn = load void (i32, i32, i8*)*, void (i32, i32, i8*)** @heme_par_fn
  %env = load i8*, i8** @heme_par_env
  %end = load i64, i64* @heme_par_end
  %chunk = load i64, i64* @heme_par_chunk
  br label %steal

steal:
  %lo = atomicrmw add i64* @heme_par_next, i64 %chunk monotonic
  %done = icmp sge i64 %lo, %end
  br i1 %done, label %exit, label %run_chunk

run_chunk:
  %hi_raw = add i64 %lo, %chunk
  %over = icmp sgt i64 %hi_raw, %end
  %hi = select i1 %over, i64 %end, i64 %hi_raw
  %lo32 = trunc i64 %lo to i32
  %hi32 = trunc i64 %hi to i32
  call void %fn(i32 %lo32, i32 %hi32, i8* %env)
  br label %steal

exit:
  ret void
}

define internal void @heme_rt_par_worker(i8* %tls_ptr) {
entry:
  %tls_int = ptrtoint i8* %tls_ptr to i64
  %tls_slot0 = bitcast i8* %tls_ptr to i64*
  store i64 %tls_int, i64* %tls_slot0
  %arch = call i64 @heme_rt_syscall(i64 158, i64 4098, i64 %tls_int, i64 0, i64 0, i64 0, i64 0)
  %arch_bad = icmp ne i64 %arch, 0
  br i1 %arch_bad, label %tls_fail, label %sleep_loop

tls_fail:
  call void @abort()
  unreachable

sleep_loop:
  %seen = phi i32 [ 0, %entry ], [ %seen, %sleep_wait ], [ %seen, %sleep_pause ], [ %cur_epoch, %run_job ], [ %cur_epoch, %wake_main ]
  %cur_epoch = load atomic i32, i32* @heme_par_epoch acquire, align 4
  %changed = icmp ne i32 %cur_epoch, %seen
  br i1 %changed, label %run_job, label %sleep_wait

sleep_wait:
  %epoch_addr = ptrtoint i32* @heme_par_epoch to i64
  %seen64 = zext i32 %seen to i64
  %fw = call i64 @heme_rt_syscall(i64 202, i64 %epoch_addr, i64 128, i64 %seen64, i64 0, i64 0, i64 0)
  %fw_err = icmp slt i64 %fw, 0
  br i1 %fw_err, label %sleep_pause, label %sleep_loop

sleep_pause:
  call void asm sideeffect "pause", "~{memory}"()
  br label %sleep_loop

run_job:
  call void @heme_rt_par_work_loop()
  %prev_rem = atomicrmw sub i32* @heme_par_remaining, i32 1 acq_rel
  %is_last = icmp eq i32 %prev_rem, 1
  br i1 %is_last, label %wake_main, label %sleep_loop

wake_main:
  %rem_addr = ptrtoint i32* @heme_par_remaining to i64
  %wake = call i64 @heme_rt_syscall(i64 202, i64 %rem_addr, i64 129, i64 1, i64 0, i64 0, i64 0)
  br label %sleep_loop
}

define internal void @heme_rt_par_init_pool() {
entry:
  %ncpus = call i32 @heme_rt_detect_cpus()
  %target_workers = sub i32 %ncpus, 1
  br label %spawn_loop

spawn_loop:
  %i = phi i32 [ 0, %entry ], [ %next_i, %spawn_continue ]
  %spawned = phi i32 [ 0, %entry ], [ %next_spawned, %spawn_continue ]
  %more = icmp slt i32 %i, %target_workers
  br i1 %more, label %spawn_one, label %spawn_done

spawn_one:
  %stack_int = call i64 @heme_rt_syscall(i64 9, i64 0, i64 8392704, i64 3, i64 34, i64 -1, i64 0)
  %stack_bad = icmp uge i64 %stack_int, -4095
  br i1 %stack_bad, label %spawn_fail, label %do_clone

do_clone:
  %guard = call i64 @heme_rt_syscall(i64 10, i64 %stack_int, i64 4096, i64 0, i64 0, i64 0, i64 0)
  %stack_top_int = add i64 %stack_int, 8392704
  %stack_top = inttoptr i64 %stack_top_int to i8*
  %worker_slot_idx32 = add i32 %spawned, 1
  %worker_slot_idx = zext i32 %worker_slot_idx32 to i64
  %worker_tls_i64 = getelementptr [32 x [8 x i64]], [32 x [8 x i64]]* @heme_tls_slabs, i64 0, i64 %worker_slot_idx, i64 0
  %worker_tls = bitcast i64* %worker_tls_i64 to i8*
  %tid = call i64 @heme_rt_clone_thread(i8* %stack_top, void (i8*)* @heme_rt_par_worker, i8* %worker_tls)
  %clone_ok = icmp sgt i64 %tid, 0
  br i1 %clone_ok, label %spawn_ok, label %spawn_fail_unmap

spawn_ok:
  %inc_spawned = add i32 %spawned, 1
  br label %spawn_continue

spawn_fail_unmap:
  %unmap = call i64 @heme_rt_syscall(i64 11, i64 %stack_int, i64 8392704, i64 0, i64 0, i64 0, i64 0)
  br label %spawn_fail

spawn_fail:
  br label %spawn_continue

spawn_continue:
  %next_spawned = phi i32 [ %inc_spawned, %spawn_ok ], [ %spawned, %spawn_fail ]
  %next_i = add i32 %i, 1
  br label %spawn_loop

spawn_done:
  store i32 %spawned, i32* @heme_par_num_workers
  store i32 1, i32* @heme_par_initialized
  ret void
}

define internal void @heme_rt_par_dispatch(i32 %start, i32 %end, void (i32, i32, i8*)* %fn, i8* %env) {
entry:
  %start64 = sext i32 %start to i64
  %end64 = sext i32 %end to i64
  %count = sub i64 %end64, %start64
  %empty = icmp sle i64 %count, 0
  br i1 %empty, label %done, label %check_trivial

check_trivial:
  %single = icmp eq i64 %count, 1
  br i1 %single, label %run_seq_unlocked, label %try_acquire

try_acquire:
  %acq = cmpxchg i32* @heme_par_active, i32 0, i32 1 acq_rel monotonic
  %got = extractvalue { i32, i1 } %acq, 1
  br i1 %got, label %ensure_init, label %run_seq_unlocked

run_seq_unlocked:
  call void %fn(i32 %start, i32 %end, i8* %env)
  ret void

ensure_init:
  %inited = load i32, i32* @heme_par_initialized
  %need_init = icmp eq i32 %inited, 0
  br i1 %need_init, label %do_init, label %check_workers

do_init:
  call void @heme_rt_par_init_pool()
  br label %check_workers

check_workers:
  %nworkers = load i32, i32* @heme_par_num_workers
  %no_workers = icmp sle i32 %nworkers, 0
  br i1 %no_workers, label %run_seq_locked, label %dispatch_par

run_seq_locked:
  call void %fn(i32 %start, i32 %end, i8* %env)
  store atomic i32 0, i32* @heme_par_active release, align 4
  ret void

dispatch_par:
  %total_threads32 = add i32 %nworkers, 1
  %total_threads = sext i32 %total_threads32 to i64
  %target_chunks = mul i64 %total_threads, 512
  %raw_chunk = sdiv i64 %count, %target_chunks
  %chunk_gt0 = icmp sgt i64 %raw_chunk, 0
  %chunk = select i1 %chunk_gt0, i64 %raw_chunk, i64 1

  store void (i32, i32, i8*)* %fn, void (i32, i32, i8*)** @heme_par_fn
  store i8* %env, i8** @heme_par_env
  store i64 %end64, i64* @heme_par_end
  store i64 %chunk, i64* @heme_par_chunk
  store atomic i64 %start64, i64* @heme_par_next monotonic, align 8
  store atomic i32 %nworkers, i32* @heme_par_remaining monotonic, align 4

  %old_epoch = atomicrmw add i32* @heme_par_epoch, i32 1 release
  %epoch_addr = ptrtoint i32* @heme_par_epoch to i64
  %wake = call i64 @heme_rt_syscall(i64 202, i64 %epoch_addr, i64 129, i64 2147483647, i64 0, i64 0, i64 0)

  call void @heme_rt_par_work_loop()
  br label %wait_workers

wait_workers:
  %rem = load atomic i32, i32* @heme_par_remaining acquire, align 4
  %all_done = icmp eq i32 %rem, 0
  br i1 %all_done, label %release_active, label %wait_futex

wait_futex:
  %rem_addr = ptrtoint i32* @heme_par_remaining to i64
  %rem64 = zext i32 %rem to i64
  %fw = call i64 @heme_rt_syscall(i64 202, i64 %rem_addr, i64 128, i64 %rem64, i64 0, i64 0, i64 0)
  %fw_err = icmp slt i64 %fw, 0
  br i1 %fw_err, label %wait_pause, label %wait_workers

wait_pause:
  call void asm sideeffect "pause", "~{memory}"()
  br label %wait_workers

release_active:
  store atomic i32 0, i32* @heme_par_active release, align 4
  ret void

done:
  ret void
}

define i8* @memcpy(i8* %dst, i8* %src, i64 %len) {
entry:
  %dstint = ptrtoint i8* %dst to i64
  %srcint = ptrtoint i8* %src to i64
  %out = call { i64, i64, i64 } asm sideeffect "rep movsb", "={rdi},={rsi},={rcx},0,1,2,~{memory},~{flags}"(i64 %dstint, i64 %srcint, i64 %len)
  ret i8* %dst
}

define i8* @memset(i8* %dst, i32 %value, i64 %len) {
entry:
  %dstint = ptrtoint i8* %dst to i64
  %out = call { i64, i32, i64 } asm sideeffect "rep stosb", "={rdi},={eax},={rcx},0,1,2,~{memory},~{flags}"(i64 %dstint, i32 %value, i64 %len)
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

"#;

const LINUX_BYTE_ROUTINES_IR: &str = r#"define internal void @heme_rt_memcpy(i8* %dst, i8* %src, i64 %len) {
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
  ; Keep LLVM's loop idiom pass from introducing a libc strlen dependency
  ; when it inlines this scan into argv and envp readers.
  %byte = load volatile i8, i8* %ptr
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

declare i32 @llvm.cttz.i32(i32, i1)
declare i64 @llvm.cttz.i64(i64, i1)
"#;

const STRINGS_IR: &str = r#"
declare void @llvm.memcpy.p0i8.p0i8.i64(i8*, i8*, i64, i1)

define internal noalias i8* @heme_rt_alloc_string(i32 %len) {
entry:
  %wide = zext i32 %len to i64
  %size = add i64 %wide, 5
  %raw = call noalias i8* @heme_rt_malloc_dirty(i64 %size)
  %lenptr = bitcast i8* %raw to i32*
  store i32 %len, i32* %lenptr
  %nul64 = zext i32 %len to i64
  %nulbase = getelementptr i8, i8* %raw, i64 4
  %nulptr = getelementptr i8, i8* %nulbase, i64 %nul64
  store i8 0, i8* %nulptr
  ret i8* %raw
}

define internal i32 @heme_rt_arg_count() {
entry:
  %count = load i32, i32* @heme_argc
  ret i32 %count
}

define internal i64 @heme_rt_clock_monotonic_ns() {
entry:
  %ns = call i64 @heme_rt_sys_clock_gettime_ns(i32 1)
  %failed = icmp uge i64 %ns, -4095
  br i1 %failed, label %fail, label %ok

fail:
  call void @abort()
  unreachable

ok:
  ret i64 %ns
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
  %rc = call i64 @heme_rt_sys_write(i32 1, i8* %text)
  %failed = icmp uge i64 %rc, -4095
  br i1 %failed, label %printfail, label %printdone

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
  %leftempty = icmp eq i32 %leftlen, 0
  br i1 %leftempty, label %returnright, label %checkright
returnright:
  ret i8* %right
checkright:
  %rightempty = icmp eq i32 %rightlen, 0
  br i1 %rightempty, label %returnleft, label %copyboth
returnleft:
  ret i8* %left
copyboth:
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
  %textlen = load i32, i32* %lenptr, align 1
  %startnegative = icmp slt i32 %start, 0
  %lennegative = icmp slt i32 %len, 0
  %end = add i32 %start, %len
  ; A sum of two nonnegative i32 arguments can cross the signed limit.
  %toolong = icmp ugt i32 %end, %textlen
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


"#;

const X86_SEARCH_IR: &str = r#"
@heme_rt_avx2_state = internal global i32 -1, align 4
@heme_rt_avx512bw_state = internal global i32 -1, align 4


define internal i32 @heme_rt_cpu_has_avx512bw() {
entry:
  %cached = load i32, i32* @heme_rt_avx512bw_state, align 4
  %known = icmp sge i32 %cached, 0
  br i1 %known, label %done, label %probe

probe:
  %maxleaf = call { i32, i32, i32, i32 } asm sideeffect "cpuid", "={ax},={bx},={cx},={dx},{ax},{cx}"(i32 0, i32 0)
  %max = extractvalue { i32, i32, i32, i32 } %maxleaf, 0
  %leaf = icmp sge i32 %max, 7
  br i1 %leaf, label %features, label %savezero

features:
  %r = call { i32, i32, i32, i32 } asm sideeffect "cpuid", "={ax},={bx},={cx},={dx},{ax},{cx}"(i32 7, i32 0)
  %ebx = extractvalue { i32, i32, i32, i32 } %r, 1
  %fbit = and i32 %ebx, 65536
  %bwbit = and i32 %ebx, 1073741824
  %hasf = icmp ne i32 %fbit, 0
  %hasbw = icmp ne i32 %bwbit, 0
  %yes = and i1 %hasf, %hasbw
  %value = zext i1 %yes to i32
  store i32 %value, i32* @heme_rt_avx512bw_state, align 4
  br label %done

savezero:
  store i32 0, i32* @heme_rt_avx512bw_state, align 4
  br label %done

done:
  %final = phi i32 [ %cached, %entry ], [ %value, %features ], [ 0, %savezero ]
  ret i32 %final
}

define internal i32 @heme_rt_cpu_has_avx2() {
entry:
  %cached = load i32, i32* @heme_rt_avx2_state, align 4
  %known = icmp sge i32 %cached, 0
  br i1 %known, label %done, label %probe

probe:
  %maxleaf = call { i32, i32, i32, i32 } asm sideeffect "cpuid", "={ax},={bx},={cx},={dx},{ax},{cx}"(i32 0, i32 0)
  %max = extractvalue { i32, i32, i32, i32 } %maxleaf, 0
  %leaf = icmp sge i32 %max, 7
  br i1 %leaf, label %features, label %savezero

features:
  %r = call { i32, i32, i32, i32 } asm sideeffect "cpuid", "={ax},={bx},={cx},={dx},{ax},{cx}"(i32 7, i32 0)
  %ebx = extractvalue { i32, i32, i32, i32 } %r, 1
  %bit = and i32 %ebx, 32
  %yes = icmp ne i32 %bit, 0
  %value = zext i1 %yes to i32
  store i32 %value, i32* @heme_rt_avx2_state, align 4
  br label %done

savezero:
  store i32 0, i32* @heme_rt_avx2_state, align 4
  br label %done

done:
  %final = phi i32 [ %cached, %entry ], [ %value, %features ], [ 0, %savezero ]
  ret i32 %final
}


define internal i32 @heme_rt_str_find_avx2(i8* %haystack, i8* %needle, i32 %start) "target-features"="+avx2" {
entry:
  %hp32 = bitcast i8* %haystack to i32*
  %hlen = load i32, i32* %hp32
  %np32 = bitcast i8* %needle to i32*
  %nlen = load i32, i32* %np32
  %hdata = getelementptr i8, i8* %haystack, i64 4
  %ndata = getelementptr i8, i8* %needle, i64 4
  %empty = icmp eq i32 %nlen, 0
  br i1 %empty, label %emptycase, label %nonempty

emptycase:
  %startok = icmp sle i32 %start, %hlen
  %er = select i1 %startok, i32 %start, i32 -1
  ret i32 %er

nonempty:
  %stneg = icmp slt i32 %start, 0
  %st0 = select i1 %stneg, i32 0, i32 %start
  %space = sub i32 %hlen, %nlen
  %possible = icmp sle i32 %st0, %space
  br i1 %possible, label %setup, label %missret

setup:
  %nlasti = sub i32 %nlen, 1
  %nlast64 = zext i32 %nlasti to i64
  %firstptr = getelementptr i8, i8* %ndata, i64 0
  %lastptr = getelementptr i8, i8* %ndata, i64 %nlast64
  %first8 = load i8, i8* %firstptr
  %last8 = load i8, i8* %lastptr
  %f32 = zext i8 %first8 to i32
  %l32 = zext i8 %last8 to i32
  %fv0 = insertelement <32 x i8> undef, i8 %first8, i32 0
  %fv1 = shufflevector <32 x i8> %fv0, <32 x i8> undef, <32 x i32> zeroinitializer
  %lv0 = insertelement <32 x i8> undef, i8 %last8, i32 0
  %lv1 = shufflevector <32 x i8> %lv0, <32 x i8> undef, <32 x i32> zeroinitializer
  %vecmax = sub i32 %space, 31
  %canvec = icmp sle i32 %st0, %vecmax
  br i1 %canvec, label %vloop, label %scalar

vloop:
  %pos = phi i32 [ %st0, %setup ], [ %nextpos, %vadvance ]
  %pos64 = zext i32 %pos to i64
  %fp = getelementptr i8, i8* %hdata, i64 %pos64
  %fpv = bitcast i8* %fp to <32 x i8>*
  %fchunk = load <32 x i8>, <32 x i8>* %fpv, align 1
  %lastbase32 = add i32 %pos, %nlasti
  %lastbase = zext i32 %lastbase32 to i64
  %lp = getelementptr i8, i8* %hdata, i64 %lastbase
  %lpv = bitcast i8* %lp to <32 x i8>*
  %lchunk = load <32 x i8>, <32 x i8>* %lpv, align 1
  %fcmp = icmp eq <32 x i8> %fchunk, %fv1
  %lcmp = icmp eq <32 x i8> %lchunk, %lv1
  %fbits = bitcast <32 x i1> %fcmp to i32
  %lbits = bitcast <32 x i1> %lcmp to i32
  %bits = and i32 %fbits, %lbits
  %hasbits = icmp ne i32 %bits, 0
  br i1 %hasbits, label %bitloop, label %vadvance

bitloop:
  %curbits = phi i32 [ %bits, %vloop ], [ %clearbits, %notcand ]
  %bit = call i32 @llvm.cttz.i32(i32 %curbits, i1 false)
  %cand = add i32 %pos, %bit
  %candvalid = icmp sle i32 %cand, %space
  br i1 %candvalid, label %verify, label %notcand

verify:
  %vi = phi i32 [ 0, %bitloop ], [ %vinext, %vnextbyte ]
  %vcontinue = icmp slt i32 %vi, %nlen
  br i1 %vcontinue, label %vcmp, label %vdone

vcmp:
  %cand64a = zext i32 %cand to i64
  %vi64 = zext i32 %vi to i64
  %hbo = add i64 %cand64a, %vi64
  %hbp = getelementptr i8, i8* %hdata, i64 %hbo
  %hb = load i8, i8* %hbp
  %nbp = getelementptr i8, i8* %ndata, i64 %vi64
  %nb = load i8, i8* %nbp
  %beq = icmp eq i8 %hb, %nb
  br i1 %beq, label %vnextbyte, label %notcand

vnextbyte:
  %vinext = add i32 %vi, 1
  br label %verify

vdone:
  ret i32 %cand

notcand:
  %minusone = sub i32 %curbits, 1
  %clearbits = and i32 %curbits, %minusone
  %morebits = icmp ne i32 %clearbits, 0
  br i1 %morebits, label %bitloop, label %vadvance

vadvance:
  %nextpos = add i32 %pos, 32
  %vmore = icmp sle i32 %nextpos, %vecmax
  br i1 %vmore, label %vloop, label %scalar

scalar:
  %spos = phi i32 [ %st0, %setup ], [ %nextpos, %vadvance ]
  br label %sloop

sloop:
  %sp = phi i32 [ %spos, %scalar ], [ %snext, %sfail ]
  %sinrange = icmp sle i32 %sp, %space
  br i1 %sinrange, label %scheckfirst, label %missret

scheckfirst:
  %sp64 = zext i32 %sp to i64
  %shp = getelementptr i8, i8* %hdata, i64 %sp64
  %shb = load i8, i8* %shp
  %feq = icmp eq i8 %shb, %first8
  br i1 %feq, label %sverify, label %sfail

sverify:
  %si = phi i32 [ 1, %scheckfirst ], [ %sinext, %snextbyte ]
  %sicontinue = icmp slt i32 %si, %nlen
  br i1 %sicontinue, label %sicmp, label %shit

sicmp:
  %sp64b = zext i32 %sp to i64
  %si64 = zext i32 %si to i64
  %sofs = add i64 %sp64b, %si64
  %shp2 = getelementptr i8, i8* %hdata, i64 %sofs
  %shb2 = load i8, i8* %shp2
  %snp2 = getelementptr i8, i8* %ndata, i64 %si64
  %snb2 = load i8, i8* %snp2
  %seq = icmp eq i8 %shb2, %snb2
  br i1 %seq, label %snextbyte, label %sfail

snextbyte:
  %sinext = add i32 %si, 1
  br label %sverify

shit:
  ret i32 %sp

sfail:
  %snext = add i32 %sp, 1
  br label %sloop

missret:
  ret i32 -1
}


define internal i32 @heme_rt_str_find_avx512bw(i8* %haystack, i8* %needle, i32 %start) "target-features"="+avx512f,+avx512bw" {
entry:
  %hp32 = bitcast i8* %haystack to i32*
  %hlen = load i32, i32* %hp32
  %np32 = bitcast i8* %needle to i32*
  %nlen = load i32, i32* %np32
  %hdata = getelementptr i8, i8* %haystack, i64 4
  %ndata = getelementptr i8, i8* %needle, i64 4
  %empty = icmp eq i32 %nlen, 0
  br i1 %empty, label %emptycase, label %nonempty

emptycase:
  %startok = icmp sle i32 %start, %hlen
  %er = select i1 %startok, i32 %start, i32 -1
  ret i32 %er

nonempty:
  %stneg = icmp slt i32 %start, 0
  %st0 = select i1 %stneg, i32 0, i32 %start
  %space = sub i32 %hlen, %nlen
  %possible = icmp sle i32 %st0, %space
  br i1 %possible, label %setup, label %missret

setup:
  %nlasti = sub i32 %nlen, 1
  %nlast64 = zext i32 %nlasti to i64
  %firstptr = getelementptr i8, i8* %ndata, i64 0
  %lastptr = getelementptr i8, i8* %ndata, i64 %nlast64
  %first8 = load i8, i8* %firstptr
  %last8 = load i8, i8* %lastptr
  %f32 = zext i8 %first8 to i32
  %l32 = zext i8 %last8 to i32
  %fv0 = insertelement <64 x i8> undef, i8 %first8, i32 0
  %fv1 = shufflevector <64 x i8> %fv0, <64 x i8> undef, <64 x i32> zeroinitializer
  %lv0 = insertelement <64 x i8> undef, i8 %last8, i32 0
  %lv1 = shufflevector <64 x i8> %lv0, <64 x i8> undef, <64 x i32> zeroinitializer
  %vecmax = sub i32 %space, 63
  %canvec = icmp sle i32 %st0, %vecmax
  br i1 %canvec, label %vloop, label %scalar

vloop:
  %pos = phi i32 [ %st0, %setup ], [ %nextpos, %vadvance ]
  %pos64 = zext i32 %pos to i64
  %fp = getelementptr i8, i8* %hdata, i64 %pos64
  %fpv = bitcast i8* %fp to <64 x i8>*
  %fchunk = load <64 x i8>, <64 x i8>* %fpv, align 1
  %lastbase32 = add i32 %pos, %nlasti
  %lastbase = zext i32 %lastbase32 to i64
  %lp = getelementptr i8, i8* %hdata, i64 %lastbase
  %lpv = bitcast i8* %lp to <64 x i8>*
  %lchunk = load <64 x i8>, <64 x i8>* %lpv, align 1
  %fcmp = icmp eq <64 x i8> %fchunk, %fv1
  %lcmp = icmp eq <64 x i8> %lchunk, %lv1
  %fbits = bitcast <64 x i1> %fcmp to i64
  %lbits = bitcast <64 x i1> %lcmp to i64
  %bits = and i64 %fbits, %lbits
  %hasbits = icmp ne i64 %bits, 0
  br i1 %hasbits, label %bitloop, label %vadvance

bitloop:
  %curbits = phi i64 [ %bits, %vloop ], [ %clearbits, %notcand ]
  %bit64 = call i64 @llvm.cttz.i64(i64 %curbits, i1 false)
  %bit = trunc i64 %bit64 to i32
  %cand = add i32 %pos, %bit
  %candvalid = icmp sle i32 %cand, %space
  br i1 %candvalid, label %verify, label %notcand

verify:
  %vi = phi i32 [ 0, %bitloop ], [ %vinext, %vnextbyte ]
  %vcontinue = icmp slt i32 %vi, %nlen
  br i1 %vcontinue, label %vcmp, label %vdone

vcmp:
  %cand64a = zext i32 %cand to i64
  %vi64 = zext i32 %vi to i64
  %hbo = add i64 %cand64a, %vi64
  %hbp = getelementptr i8, i8* %hdata, i64 %hbo
  %hb = load i8, i8* %hbp
  %nbp = getelementptr i8, i8* %ndata, i64 %vi64
  %nb = load i8, i8* %nbp
  %beq = icmp eq i8 %hb, %nb
  br i1 %beq, label %vnextbyte, label %notcand

vnextbyte:
  %vinext = add i32 %vi, 1
  br label %verify

vdone:
  ret i32 %cand

notcand:
  %minusone = sub i64 %curbits, 1
  %clearbits = and i64 %curbits, %minusone
  %morebits = icmp ne i64 %clearbits, 0
  br i1 %morebits, label %bitloop, label %vadvance

vadvance:
  %nextpos = add i32 %pos, 64
  %vmore = icmp sle i32 %nextpos, %vecmax
  br i1 %vmore, label %vloop, label %scalar

scalar:
  %spos = phi i32 [ %st0, %setup ], [ %nextpos, %vadvance ]
  br label %sloop

sloop:
  %sp = phi i32 [ %spos, %scalar ], [ %snext, %sfail ]
  %sinrange = icmp sle i32 %sp, %space
  br i1 %sinrange, label %scheckfirst, label %missret

scheckfirst:
  %sp64 = zext i32 %sp to i64
  %shp = getelementptr i8, i8* %hdata, i64 %sp64
  %shb = load i8, i8* %shp
  %feq = icmp eq i8 %shb, %first8
  br i1 %feq, label %sverify, label %sfail

sverify:
  %si = phi i32 [ 1, %scheckfirst ], [ %sinext, %snextbyte ]
  %sicontinue = icmp slt i32 %si, %nlen
  br i1 %sicontinue, label %sicmp, label %shit

sicmp:
  %sp64b = zext i32 %sp to i64
  %si64 = zext i32 %si to i64
  %sofs = add i64 %sp64b, %si64
  %shp2 = getelementptr i8, i8* %hdata, i64 %sofs
  %shb2 = load i8, i8* %shp2
  %snp2 = getelementptr i8, i8* %ndata, i64 %si64
  %snb2 = load i8, i8* %snp2
  %seq = icmp eq i8 %shb2, %snb2
  br i1 %seq, label %snextbyte, label %sfail

snextbyte:
  %sinext = add i32 %si, 1
  br label %sverify

shit:
  ret i32 %sp

sfail:
  %snext = add i32 %sp, 1
  br label %sloop

missret:
  ret i32 -1
}

define internal i32 @heme_rt_str_find_scalar_entry(i8* %haystack, i8* %needle, i32 %start) {
entry:
  %hp32 = bitcast i8* %haystack to i32*
  %hlen = load i32, i32* %hp32
  %np32 = bitcast i8* %needle to i32*
  %nlen = load i32, i32* %np32
  %hdata = getelementptr i8, i8* %haystack, i64 4
  %ndata = getelementptr i8, i8* %needle, i64 4
  %empty = icmp eq i32 %nlen, 0
  br i1 %empty, label %emptycase, label %nonempty
emptycase:
  %startok = icmp sle i32 %start, %hlen
  %er = select i1 %startok, i32 %start, i32 -1
  ret i32 %er
nonempty:
  %stneg = icmp slt i32 %start, 0
  %st0 = select i1 %stneg, i32 0, i32 %start
  %space = sub i32 %hlen, %nlen
  %possible = icmp sle i32 %st0, %space
  br i1 %possible, label %firstload, label %miss
firstload:
  %fbp = getelementptr i8, i8* %ndata, i64 0
  %fb = load i8, i8* %fbp
  br label %loop
loop:
  %pos = phi i32 [ %st0, %firstload ], [ %next, %fail ]
  %inrange = icmp sle i32 %pos, %space
  br i1 %inrange, label %check, label %miss
check:
  %pos64 = zext i32 %pos to i64
  %hp = getelementptr i8, i8* %hdata, i64 %pos64
  %hb = load i8, i8* %hp
  %eq = icmp eq i8 %hb, %fb
  br i1 %eq, label %verify, label %fail
verify:
  %i = phi i32 [ 1, %check ], [ %inext, %vnext ]
  %go = icmp slt i32 %i, %nlen
  br i1 %go, label %cmp, label %hit
cmp:
  %i64v = zext i32 %i to i64
  %base = zext i32 %pos to i64
  %off = add i64 %base, %i64v
  %hp2 = getelementptr i8, i8* %hdata, i64 %off
  %hb2 = load i8, i8* %hp2
  %np2 = getelementptr i8, i8* %ndata, i64 %i64v
  %nb2 = load i8, i8* %np2
  %beq = icmp eq i8 %hb2, %nb2
  br i1 %beq, label %vnext, label %fail
vnext:
  %inext = add i32 %i, 1
  br label %verify
hit:
  ret i32 %pos
fail:
  %next = add i32 %pos, 1
  br label %loop
miss:
  ret i32 -1
}

define internal i32 @heme_rt_str_find(i8* %haystack, i8* %needle, i32 %start) {
entry:
  %avx512 = call i32 @heme_rt_cpu_has_avx512bw()
  %yes512 = icmp eq i32 %avx512, 1
  br i1 %yes512, label %useavx512, label %checkavx
useavx512:
  %r512 = call i32 @heme_rt_str_find_avx512bw(i8* %haystack, i8* %needle, i32 %start)
  ret i32 %r512
checkavx:
  %avx = call i32 @heme_rt_cpu_has_avx2()
  %yes = icmp eq i32 %avx, 1
  br i1 %yes, label %useavx, label %usescalar
useavx:
  %r = call i32 @heme_rt_str_find_avx2(i8* %haystack, i8* %needle, i32 %start)
  ret i32 %r
usescalar:
  %s = call i32 @heme_rt_str_find_scalar_entry(i8* %haystack, i8* %needle, i32 %start)
  ret i32 %s
}

define internal i32 @heme_rt_str_find_byte_avx2(i8* %str, i32 %byte, i32 %start) "target-features"="+avx2" {
entry:
  %lenptr = bitcast i8* %str to i32*
  %len = load i32, i32* %lenptr
  %start_ok = icmp sge i32 %start, 0
  %start_in = icmp slt i32 %start, %len
  %valid = and i1 %start_ok, %start_in
  br i1 %valid, label %prepare, label %notfound

prepare:
  %byte8 = trunc i32 %byte to i8
  %v0 = insertelement <32 x i8> undef, i8 %byte8, i32 0
  %needlevec = shufflevector <32 x i8> %v0, <32 x i8> undef, <32 x i32> zeroinitializer
  br label %veccheck

veccheck:
  %posv = phi i32 [ %start, %prepare ], [ %nextv, %vecadvance ]
  %poslen = add i32 %posv, 32
  %canvec = icmp sle i32 %poslen, %len
  br i1 %canvec, label %vecbody, label %tailcheck

vecbody:
  %pos64 = sext i32 %posv to i64
  %base0 = getelementptr inbounds i8, i8* %str, i64 4
  %p = getelementptr inbounds i8, i8* %base0, i64 %pos64
  %vp = bitcast i8* %p to <32 x i8>*
  %chunk = load <32 x i8>, <32 x i8>* %vp, align 1
  %cmp = icmp eq <32 x i8> %chunk, %needlevec
  %mask = bitcast <32 x i1> %cmp to i32
  %has = icmp ne i32 %mask, 0
  br i1 %has, label %vecfound, label %vecadvance

vecadvance:
  %nextv = add i32 %posv, 32
  br label %veccheck

vecfound:
  %tz = call i32 @llvm.cttz.i32(i32 %mask, i1 false)
  %hitv = add i32 %posv, %tz
  ret i32 %hitv

tailcheck:
  %post = phi i32 [ %posv, %veccheck ], [ %nextt, %tailnext ]
  %in = icmp slt i32 %post, %len
  br i1 %in, label %tailbody, label %notfound

tailbody:
  %t64 = sext i32 %post to i64
  %tb0 = getelementptr inbounds i8, i8* %str, i64 4
  %tp = getelementptr inbounds i8, i8* %tb0, i64 %t64
  %tv = load i8, i8* %tp
  %eq = icmp eq i8 %tv, %byte8
  br i1 %eq, label %tailfound, label %tailnext

tailnext:
  %nextt = add i32 %post, 1
  br label %tailcheck

tailfound:
  ret i32 %post

notfound:
  ret i32 -1
}

define internal i32 @heme_rt_str_find_byte(i8* %str, i32 %byte, i32 %start) {
entry:
  %avx = call i32 @heme_rt_cpu_has_avx2()
  %use_avx = icmp ne i32 %avx, 0
  br i1 %use_avx, label %avxpath, label %ssepath

avxpath:
  %avr = call i32 @heme_rt_str_find_byte_avx2(i8* %str, i32 %byte, i32 %start)
  ret i32 %avr

ssepath:
  %sser = call i32 @heme_rt_str_find_byte_sse2(i8* %str, i32 %byte, i32 %start)
  ret i32 %sser
}


define internal i32 @heme_rt_str_find_byte_sse2(i8* %str, i32 %byte, i32 %start) {
entry:
  %lenptr = bitcast i8* %str to i32*
  %len = load i32, i32* %lenptr
  %start_ok = icmp sge i32 %start, 0
  %start_in = icmp slt i32 %start, %len
  %valid = and i1 %start_ok, %start_in
  br i1 %valid, label %prepare, label %notfound

prepare:
  %byte8 = trunc i32 %byte to i8
  %v0 = insertelement <16 x i8> undef, i8 %byte8, i32 0
  %needlevec = shufflevector <16 x i8> %v0, <16 x i8> undef, <16 x i32> zeroinitializer
  br label %veccheck

veccheck:
  %posv = phi i32 [ %start, %prepare ], [ %nextv, %vecadvance ]
  %poslen = add i32 %posv, 16
  %canvec = icmp sle i32 %poslen, %len
  br i1 %canvec, label %vecbody, label %tailcheck

vecbody:
  %pos64 = sext i32 %posv to i64
  %base0 = getelementptr inbounds i8, i8* %str, i64 4
  %p = getelementptr inbounds i8, i8* %base0, i64 %pos64
  %vp = bitcast i8* %p to <16 x i8>*
  %chunk = load <16 x i8>, <16 x i8>* %vp, align 1
  %cmp = icmp eq <16 x i8> %chunk, %needlevec
  %mask = bitcast <16 x i1> %cmp to i16
  %has = icmp ne i16 %mask, 0
  br i1 %has, label %vecfound, label %vecadvance

vecadvance:
  %nextv = add i32 %posv, 16
  br label %veccheck

vecfound:
  %tz = call i16 @llvm.cttz.i16(i16 %mask, i1 false)
  %tz32 = zext i16 %tz to i32
  %hitv = add i32 %posv, %tz32
  ret i32 %hitv

tailcheck:
  %post = phi i32 [ %posv, %veccheck ], [ %nextt, %tailnext ]
  %in = icmp slt i32 %post, %len
  br i1 %in, label %tailbody, label %notfound

tailbody:
  %t64 = sext i32 %post to i64
  %tb0 = getelementptr inbounds i8, i8* %str, i64 4
  %tp = getelementptr inbounds i8, i8* %tb0, i64 %t64
  %tv = load i8, i8* %tp
  %eq = icmp eq i8 %tv, %byte8
  br i1 %eq, label %tailfound, label %tailnext

tailnext:
  %nextt = add i32 %post, 1
  br label %tailcheck

tailfound:
  ret i32 %post

notfound:
  ret i32 -1
}

"#;

const BUILTINS_IR: &str = r#"
declare i32 @llvm.fptosi.sat.i32.f32(float)
declare i64 @llvm.fptosi.sat.i64.f32(float)
declare float @llvm.sqrt.f32(float)
declare i32 @llvm.fptosi.sat.i32.f64(double)
declare i64 @llvm.fptosi.sat.i64.f64(double)
declare double @llvm.sqrt.f64(double)
declare i32 @llvm.vector.reduce.add.v32i32(<32 x i32>)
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
  %raw = call noalias i8* @heme_rt_malloc(i64 %size)
  %src = getelementptr i8, i8* %text, i64 4
  call void @heme_rt_memcpy(i8* %raw, i8* %src, i64 %len64)
  %nul = getelementptr i8, i8* %raw, i64 %len64
  store i8 0, i8* %nul
  ret i8* %raw
}

define internal i8* @heme_rt_foreign_cstring(i8* %text) {
entry:
  %lenptr = bitcast i8* %text to i32*
  %len32 = load i32, i32* %lenptr
  %len64 = zext i32 %len32 to i64
  %size = add i64 %len64, 1
  %raw = call noalias i8* @heme_rt_malloc(i64 %size)
  %src = getelementptr i8, i8* %text, i64 4
  br label %scan

scan:
  %index = phi i64 [ 0, %entry ], [ %next, %copy ]
  %done = icmp uge i64 %index, %len64
  br i1 %done, label %finish, label %check

check:
  %srcptr = getelementptr i8, i8* %src, i64 %index
  %ch = load i8, i8* %srcptr
  %isnul = icmp eq i8 %ch, 0
  br i1 %isnul, label %invalid, label %copy

copy:
  %dst = getelementptr i8, i8* %raw, i64 %index
  store i8 %ch, i8* %dst
  %next = add i64 %index, 1
  br label %scan

finish:
  %nul = getelementptr i8, i8* %raw, i64 %len64
  store i8 0, i8* %nul
  ret i8* %raw

invalid:
  call void @abort()
  unreachable
}

define internal i8* @heme_rt_read_file(i8* %path) {
entry:
  %out = call i8* @heme_rt_read_file_at(i32 -100, i8* %path)
  ret i8* %out
}

define internal i8* @heme_rt_read_file_at(i32 %dirfd, i8* %path) {
entry:
  %embedded = call i1 @heme_rt_path_has_embedded_nul(i8* %path)
  br i1 %embedded, label %invalid_path, label %valid_path

invalid_path:
  call void @heme_rt_trap()
  unreachable

valid_path:
  %fd = call i64 @heme_rt_sys_openat(i32 %dirfd, i8* %path, i32 524288, i32 0)
  %opened = icmp ult i64 %fd, -4095
  br i1 %opened, label %openedfile, label %failed

openedfile:
  %fd32 = trunc i64 %fd to i32
  %st_size = call i64 @heme_rt_sys_fstat_size(i32 %fd32)
  %valid_stat = icmp ult i64 %st_size, -4095
  br i1 %valid_stat, label %readblock, label %closefailed

readblock:
  %use_min = icmp eq i64 %st_size, 0
  %cap = select i1 %use_min, i64 1048576, i64 %st_size
  %cap32 = trunc i64 %cap to i32
  %out = call i8* @heme_rt_alloc_string(i32 %cap32)
  %data = getelementptr i8, i8* %out, i64 4
  br label %readloop

readloop:
  %offset = phi i64 [ 0, %readblock ], [ %nextoffset, %readmore ], [ %offset, %readeintr ]
  %remaining = sub i64 %cap, %offset
  %dest = getelementptr i8, i8* %data, i64 %offset
  %destint = ptrtoint i8* %dest to i64
  %chunk = call i64 @heme_rt_syscall(i64 0, i64 %fd, i64 %destint, i64 %remaining, i64 0, i64 0, i64 0)
  %is_eintr = icmp eq i64 %chunk, -4
  br i1 %is_eintr, label %readeintr, label %check_err

readeintr:
  br label %readloop

check_err:
  %readfailed = icmp uge i64 %chunk, -4095
  br i1 %readfailed, label %closefailed, label %readcheck

readcheck:
  %eof = icmp eq i64 %chunk, 0
  br i1 %eof, label %readdone, label %readmore

readmore:
  %nextoffset = add i64 %offset, %chunk
  %atend = icmp eq i64 %nextoffset, %cap
  br i1 %atend, label %readdone, label %readloop

readdone:
  %finaloffset = phi i64 [ %offset, %readcheck ], [ %nextoffset, %readmore ]
  %final32 = trunc i64 %finaloffset to i32
  %outlenptr = bitcast i8* %out to i32*
  store i32 %final32, i32* %outlenptr
  %finalnul = getelementptr i8, i8* %data, i64 %finaloffset
  store i8 0, i8* %finalnul
  %closed = call i64 @heme_rt_sys_close(i32 %fd32)
  ret i8* %out

closefailed:
  %closedbad = call i64 @heme_rt_sys_close(i32 %fd32)
  call void @abort()
  unreachable

failed:
  call void @abort()
  unreachable
}

define internal void @heme_rt_write_file(i8* %path, i8* %text) {
entry:
  %embedded = call i1 @heme_rt_path_has_embedded_nul(i8* %path)
  br i1 %embedded, label %invalid_path, label %valid_path

invalid_path:
  call void @heme_rt_trap()
  unreachable

valid_path:
  %fd = call i64 @heme_rt_sys_openat(i32 -100, i8* %path, i32 524865, i32 493)
  %opened = icmp ult i64 %fd, -4095
  br i1 %opened, label %writeblock, label %failed

writeblock:
  %fd32 = trunc i64 %fd to i32
  %written = call i64 @heme_rt_sys_write(i32 %fd32, i8* %text)
  %closed = call i64 @heme_rt_sys_close(i32 %fd32)
  %writefailed = icmp uge i64 %written, -4095
  br i1 %writefailed, label %failed, label %writedone

writedone:
  ret void

failed:
  call void @abort()
  unreachable
}
"#;

const LINUX_CLOCK_IR: &str = r#"
@heme_vdso_clock_gettime = internal global i8* null, align 8
@heme_vdso_probed = internal global i32 0, align 4
@.vdso_cg_name = private constant [21 x i8] c"__vdso_clock_gettime\00"

define internal i1 @heme_rt_cstr_eq_vdso_cg(i8* %s) {
entry:
  br label %loop

loop:
  %i = phi i64 [ 0, %entry ], [ %next, %cont ]
  %p1 = getelementptr i8, i8* %s, i64 %i
  %b1 = load i8, i8* %p1
  %p2 = getelementptr [21 x i8], [21 x i8]* @.vdso_cg_name, i64 0, i64 %i
  %b2 = load i8, i8* %p2
  %eq = icmp eq i8 %b1, %b2
  br i1 %eq, label %check_end, label %mismatch

check_end:
  %done = icmp eq i64 %i, 20
  br i1 %done, label %matched, label %cont

cont:
  %next = add i64 %i, 1
  br label %loop

matched:
  ret i1 true

mismatch:
  ret i1 false
}

define internal i8* @heme_rt_vdso_resolve_clock_gettime() noinline {
entry:
  %probed = load atomic i32, i32* @heme_vdso_probed acquire, align 4
  %ready = icmp eq i32 %probed, 2
  br i1 %ready, label %cached, label %try_claim

cached:
  %fn_cached = load atomic i8*, i8** @heme_vdso_clock_gettime monotonic, align 8
  ret i8* %fn_cached

try_claim:
  %claim = cmpxchg i32* @heme_vdso_probed, i32 0, i32 1 acq_rel acquire
  %won = extractvalue { i32, i1 } %claim, 1
  br i1 %won, label %probe, label %contended

contended:
  %prev = extractvalue { i32, i1 } %claim, 0
  %now_ready = icmp eq i32 %prev, 2
  br i1 %now_ready, label %cached, label %fallback_now

fallback_now:
  ret i8* null

probe:
  %argv = load i8**, i8*** @heme_argv
  %argv_null = icmp eq i8** %argv, null
  br i1 %argv_null, label %fail, label %walk_env

walk_env:
  %argc32 = load i32, i32* @heme_argc
  %argc64 = sext i32 %argc32 to i64
  %env_idx0 = add i64 %argc64, 1
  %env0 = getelementptr i8*, i8** %argv, i64 %env_idx0
  br label %env_loop

env_loop:
  %ep = phi i8** [ %env0, %walk_env ], [ %ep_next, %env_cont ]
  %ev = load i8*, i8** %ep
  %ev_null = icmp eq i8* %ev, null
  br i1 %ev_null, label %auxv_start, label %env_cont

env_cont:
  %ep_next = getelementptr i8*, i8** %ep, i64 1
  br label %env_loop

auxv_start:
  %aux_raw = getelementptr i8*, i8** %ep, i64 1
  %aux0 = bitcast i8** %aux_raw to i64*
  br label %auxv_loop

auxv_loop:
  %ap = phi i64* [ %aux0, %auxv_start ], [ %ap_next, %auxv_cont ]
  %atype = load i64, i64* %ap
  %at_null = icmp eq i64 %atype, 0
  br i1 %at_null, label %fail, label %auxv_check

auxv_check:
  %is_ehdr = icmp eq i64 %atype, 33
  br i1 %is_ehdr, label %auxv_found, label %auxv_cont

auxv_cont:
  %ap_next = getelementptr i64, i64* %ap, i64 2
  br label %auxv_loop

auxv_found:
  %val_ptr = getelementptr i64, i64* %ap, i64 1
  %vdso_base = load i64, i64* %val_ptr
  %vdso_zero = icmp eq i64 %vdso_base, 0
  br i1 %vdso_zero, label %fail, label %parse_ehdr

parse_ehdr:
  %ehdr = inttoptr i64 %vdso_base to i8*
  %magic_ptr = bitcast i8* %ehdr to i32*
  %magic = load i32, i32* %magic_ptr
  %magic_ok = icmp eq i32 %magic, 1179403647
  br i1 %magic_ok, label %read_phdrs, label %fail

read_phdrs:
  %phoff_b = getelementptr i8, i8* %ehdr, i64 32
  %phoff_p = bitcast i8* %phoff_b to i64*
  %phoff = load i64, i64* %phoff_p
  %phent_b = getelementptr i8, i8* %ehdr, i64 54
  %phent_p = bitcast i8* %phent_b to i16*
  %phent16 = load i16, i16* %phent_p
  %phent = zext i16 %phent16 to i64
  %phnum_b = getelementptr i8, i8* %ehdr, i64 56
  %phnum_p = bitcast i8* %phnum_b to i16*
  %phnum16 = load i16, i16* %phnum_p
  %phnum = zext i16 %phnum16 to i64
  br label %phdr_loop

phdr_loop:
  %pi = phi i64 [ 0, %read_phdrs ], [ %pi_next, %phdr_step ]
  %bias = phi i64 [ %vdso_base, %read_phdrs ], [ %bias_next, %phdr_step ]
  %bias_set = phi i1 [ false, %read_phdrs ], [ %bias_set_next, %phdr_step ]
  %dyn_va = phi i64 [ 0, %read_phdrs ], [ %dyn_va_next, %phdr_step ]
  %pdone = icmp uge i64 %pi, %phnum
  br i1 %pdone, label %phdr_done, label %phdr_body

phdr_body:
  %poff_mul = mul i64 %pi, %phent
  %poff = add i64 %phoff, %poff_mul
  %phdr = getelementptr i8, i8* %ehdr, i64 %poff
  %ptype_p = bitcast i8* %phdr to i32*
  %ptype = load i32, i32* %ptype_p
  %p_offset_b = getelementptr i8, i8* %phdr, i64 8
  %p_offset_p = bitcast i8* %p_offset_b to i64*
  %p_offset = load i64, i64* %p_offset_p
  %p_vaddr_b = getelementptr i8, i8* %phdr, i64 16
  %p_vaddr_p = bitcast i8* %p_vaddr_b to i64*
  %p_vaddr = load i64, i64* %p_vaddr_p
  %is_load = icmp eq i32 %ptype, 1
  %off_zero = icmp eq i64 %p_offset, 0
  %not_set = xor i1 %bias_set, true
  %take_bias0 = and i1 %is_load, %off_zero
  %take_bias = and i1 %take_bias0, %not_set
  %cand_bias = sub i64 %vdso_base, %p_vaddr
  %bias_next = select i1 %take_bias, i64 %cand_bias, i64 %bias
  %bias_set_next = or i1 %bias_set, %take_bias
  %is_dyn = icmp eq i32 %ptype, 2
  %dyn_va_next = select i1 %is_dyn, i64 %p_vaddr, i64 %dyn_va
  br label %phdr_step

phdr_step:
  %pi_next = add i64 %pi, 1
  br label %phdr_loop

phdr_done:
  %no_dyn = icmp eq i64 %dyn_va, 0
  br i1 %no_dyn, label %fail, label %dyn_init

dyn_init:
  %dyn_addr = add i64 %bias, %dyn_va
  %dyn0 = inttoptr i64 %dyn_addr to i64*
  br label %dyn_loop

dyn_loop:
  %dp = phi i64* [ %dyn0, %dyn_init ], [ %dp_next, %dyn_step ]
  %strtab = phi i64 [ 0, %dyn_init ], [ %strtab_next, %dyn_step ]
  %symtab = phi i64 [ 0, %dyn_init ], [ %symtab_next, %dyn_step ]
  %hashtab = phi i64 [ 0, %dyn_init ], [ %hashtab_next, %dyn_step ]
  %dtag = load i64, i64* %dp
  %ddone = icmp eq i64 %dtag, 0
  br i1 %ddone, label %dyn_done, label %dyn_body

dyn_body:
  %dval_p = getelementptr i64, i64* %dp, i64 1
  %dval = load i64, i64* %dval_p
  %is_hash = icmp eq i64 %dtag, 4
  %is_str = icmp eq i64 %dtag, 5
  %is_sym = icmp eq i64 %dtag, 6
  %hashtab_next = select i1 %is_hash, i64 %dval, i64 %hashtab
  %strtab_next = select i1 %is_str, i64 %dval, i64 %strtab
  %symtab_next = select i1 %is_sym, i64 %dval, i64 %symtab
  br label %dyn_step

dyn_step:
  %dp_next = getelementptr i64, i64* %dp, i64 2
  br label %dyn_loop

dyn_done:
  %no_str = icmp eq i64 %strtab, 0
  %no_sym = icmp eq i64 %symtab, 0
  %no_hash = icmp eq i64 %hashtab, 0
  %miss0 = or i1 %no_str, %no_sym
  %miss = or i1 %miss0, %no_hash
  br i1 %miss, label %fail, label %sym_init

sym_init:
  %str_addr = add i64 %bias, %strtab
  %sym_addr = add i64 %bias, %symtab
  %hash_addr = add i64 %bias, %hashtab
  %str_ptr = inttoptr i64 %str_addr to i8*
  %sym_ptr = inttoptr i64 %sym_addr to i8*
  %hash_ptr = inttoptr i64 %hash_addr to i32*
  %nchains_p = getelementptr i32, i32* %hash_ptr, i64 1
  %nchains32 = load i32, i32* %nchains_p
  %nchains = zext i32 %nchains32 to i64
  br label %sym_loop

sym_loop:
  %si = phi i64 [ 0, %sym_init ], [ %si_next, %sym_cont ]
  %sdone = icmp uge i64 %si, %nchains
  br i1 %sdone, label %fail, label %sym_body

sym_body:
  %soff = mul i64 %si, 24
  %sym = getelementptr i8, i8* %sym_ptr, i64 %soff
  %st_name_p = bitcast i8* %sym to i32*
  %st_name32 = load i32, i32* %st_name_p
  %st_name = zext i32 %st_name32 to i64
  %st_val_b = getelementptr i8, i8* %sym, i64 8
  %st_val_p = bitcast i8* %st_val_b to i64*
  %st_val = load i64, i64* %st_val_p
  %val_ok = icmp ne i64 %st_val, 0
  br i1 %val_ok, label %sym_cmp, label %sym_cont

sym_cmp:
  %name_ptr = getelementptr i8, i8* %str_ptr, i64 %st_name
  %is_match = call i1 @heme_rt_cstr_eq_vdso_cg(i8* %name_ptr)
  br i1 %is_match, label %sym_found, label %sym_cont

sym_cont:
  %si_next = add i64 %si, 1
  br label %sym_loop

sym_found:
  %fn_addr = add i64 %bias, %st_val
  %fn_ptr = inttoptr i64 %fn_addr to i8*
  store atomic i8* %fn_ptr, i8** @heme_vdso_clock_gettime monotonic, align 8
  store atomic i32 2, i32* @heme_vdso_probed release, align 4
  ret i8* %fn_ptr

fail:
  store atomic i32 2, i32* @heme_vdso_probed release, align 4
  ret i8* null
}

define internal i64 @heme_rt_sys_clock_gettime_ns(i32 %clock_id) {
entry:
  %ts = alloca [2 x i64], align 8
  %tsptr = bitcast [2 x i64]* %ts to i8*
  %probed = load atomic i32, i32* @heme_vdso_probed acquire, align 4
  %ready = icmp eq i32 %probed, 2
  br i1 %ready, label %load_cached, label %do_resolve

load_cached:
  %fn_fast = load atomic i8*, i8** @heme_vdso_clock_gettime monotonic, align 8
  br label %dispatch

do_resolve:
  %fn_slow = call i8* @heme_rt_vdso_resolve_clock_gettime()
  br label %dispatch

dispatch:
  %vdso_raw = phi i8* [ %fn_fast, %load_cached ], [ %fn_slow, %do_resolve ]
  %has_vdso = icmp ne i8* %vdso_raw, null
  br i1 %has_vdso, label %call_vdso, label %call_syscall

call_vdso:
  %vdso_fn = bitcast i8* %vdso_raw to i32 (i32, i8*)*
  %vrc32 = call i32 %vdso_fn(i32 %clock_id, i8* %tsptr)
  %vrc64 = sext i32 %vrc32 to i64
  br label %check_rc

call_syscall:
  %cid64 = sext i32 %clock_id to i64
  %tsint = ptrtoint i8* %tsptr to i64
  %src64 = call i64 @heme_rt_syscall(i64 228, i64 %cid64, i64 %tsint, i64 0, i64 0, i64 0, i64 0)
  br label %check_rc

check_rc:
  %rc = phi i64 [ %vrc64, %call_vdso ], [ %src64, %call_syscall ]
  %failed = icmp uge i64 %rc, -4095
  br i1 %failed, label %ret_err, label %ret_ok

ret_err:
  ret i64 %rc

ret_ok:
  %secptr = getelementptr [2 x i64], [2 x i64]* %ts, i64 0, i64 0
  %nsecptr = getelementptr [2 x i64], [2 x i64]* %ts, i64 0, i64 1
  %sec = load i64, i64* %secptr, align 8
  %nsec = load i64, i64* %nsecptr, align 8
  %sec_ns = mul i64 %sec, 1000000000
  %total = add i64 %sec_ns, %nsec
  ret i64 %total
}

"#;

const SYSCALL_IR: &str = r#"
define internal i1 @heme_rt_path_has_embedded_nul(i8* %path) {
entry:
  %lenptr = bitcast i8* %path to i32*
  %len32 = load i32, i32* %lenptr
  %len64 = zext i32 %len32 to i64
  %base = getelementptr i8, i8* %path, i64 4
  br label %loop

loop:
  %index = phi i64 [ 0, %entry ], [ %next, %advance ]
  %done = icmp uge i64 %index, %len64
  br i1 %done, label %valid, label %check

check:
  %byteptr = getelementptr i8, i8* %base, i64 %index
  %byte = load i8, i8* %byteptr
  %isnul = icmp eq i8 %byte, 0
  br i1 %isnul, label %invalid, label %advance

advance:
  %next = add i64 %index, 1
  br label %loop

valid:
  ret i1 false

invalid:
  ret i1 true
}

define internal i64 @heme_rt_sys_openat(i32 %dirfd, i8* %path, i32 %flags, i32 %mode) {
entry:
  %embedded = call i1 @heme_rt_path_has_embedded_nul(i8* %path)
  br i1 %embedded, label %invalid_path, label %valid_path

invalid_path:
  ret i64 -22

valid_path:
  %dirfd64 = sext i32 %dirfd to i64
  %cpath = getelementptr i8, i8* %path, i64 4
  %cpathint = ptrtoint i8* %cpath to i64
  %flags64 = sext i32 %flags to i64
  %mode64 = zext i32 %mode to i64
  br label %loop

loop:
  %rc = call i64 @heme_rt_syscall(i64 257, i64 %dirfd64, i64 %cpathint, i64 %flags64, i64 %mode64, i64 0, i64 0)
  %is_eintr = icmp eq i64 %rc, -4
  br i1 %is_eintr, label %loop, label %done

done:
  ret i64 %rc
}

define internal i64 @heme_rt_sys_openat_ptr(i32 %dirfd, i8* %cpath, i32 %flags, i32 %mode) {
entry:
  %dirfd64 = sext i32 %dirfd to i64
  %cpathint = ptrtoint i8* %cpath to i64
  %flags64 = sext i32 %flags to i64
  %mode64 = zext i32 %mode to i64
  br label %loop

loop:
  %rc = call i64 @heme_rt_syscall(i64 257, i64 %dirfd64, i64 %cpathint, i64 %flags64, i64 %mode64, i64 0, i64 0)
  %is_eintr = icmp eq i64 %rc, -4
  br i1 %is_eintr, label %loop, label %done

done:
  ret i64 %rc
}

define internal i64 @heme_rt_sys_close(i32 %fd) {
entry:
  %fd64 = sext i32 %fd to i64
  %rc = call i64 @heme_rt_syscall(i64 3, i64 %fd64, i64 0, i64 0, i64 0, i64 0, i64 0)
  ret i64 %rc
}

define internal i64 @heme_rt_sys_lseek(i32 %fd, i64 %offset, i32 %whence) {
entry:
  %fd64 = sext i32 %fd to i64
  %whence64 = sext i32 %whence to i64
  %rc = call i64 @heme_rt_syscall(i64 8, i64 %fd64, i64 %offset, i64 %whence64, i64 0, i64 0, i64 0)
  ret i64 %rc
}

define internal i64 @heme_rt_sys_fstat_size(i32 %fd) {
entry:
  %st = alloca [18 x i64], align 8
  %stptr = bitcast [18 x i64]* %st to i8*
  %stint = ptrtoint i8* %stptr to i64
  %fd64 = sext i32 %fd to i64
  %rc = call i64 @heme_rt_syscall(i64 5, i64 %fd64, i64 %stint, i64 0, i64 0, i64 0, i64 0)
  %failed = icmp uge i64 %rc, -4095
  br i1 %failed, label %err, label %ok

err:
  ret i64 %rc

ok:
  %szptr = getelementptr [18 x i64], [18 x i64]* %st, i64 0, i64 6
  %sz = load i64, i64* %szptr, align 8
  ret i64 %sz
}

define internal i64 @heme_rt_sys_write(i32 %fd, i8* %text) {
entry:
  %fd64 = sext i32 %fd to i64
  %lenptr = bitcast i8* %text to i32*
  %len32 = load i32, i32* %lenptr
  %len64 = zext i32 %len32 to i64
  %is_empty = icmp eq i64 %len64, 0
  br i1 %is_empty, label %ret_zero, label %start

ret_zero:
  ret i64 0

start:
  %data = getelementptr i8, i8* %text, i64 4
  br label %loop

loop:
  %offset = phi i64 [ 0, %start ], [ %nextoffset, %advance ], [ %offset, %retry ]
  %remaining = sub i64 %len64, %offset
  %dest = getelementptr i8, i8* %data, i64 %offset
  %destint = ptrtoint i8* %dest to i64
  %chunk = call i64 @heme_rt_syscall(i64 1, i64 %fd64, i64 %destint, i64 %remaining, i64 0, i64 0, i64 0)
  %is_eintr = icmp eq i64 %chunk, -4
  br i1 %is_eintr, label %retry, label %check_err

retry:
  br label %loop

check_err:
  %is_err = icmp uge i64 %chunk, -4095
  br i1 %is_err, label %ret_err, label %check_zero

check_zero:
  %is_zero = icmp eq i64 %chunk, 0
  br i1 %is_zero, label %ret_partial, label %advance

advance:
  %nextoffset = add i64 %offset, %chunk
  %done = icmp eq i64 %nextoffset, %len64
  br i1 %done, label %ret_done, label %loop

ret_err:
  ret i64 %chunk

ret_partial:
  ret i64 %offset

ret_done:
  ret i64 %nextoffset
}

; The syscall result string is the most recent allocation. Return its
; unused tail to this thread's arena, keeping the length, bytes, terminator
; and alignment. heap_reset records the previous dirty high-water mark so
; later zeroed allocations cannot observe bytes from this syscall.
define internal void @heme_rt_finish_read(i8* %rec, i8* %buf, i64 %capacity, i64 %chunk) {
entry:
  %error = icmp uge i64 %chunk, -4095
  %used = select i1 %error, i64 0, i64 %chunk
  %neg = sub i64 0, %chunk
  %errno = select i1 %error, i64 %neg, i64 0
  %length = trunc i64 %used to i32
  %code = trunc i64 %errno to i32
  %lenptr = bitcast i8* %buf to i32*
  store i32 %length, i32* %lenptr
  %data = getelementptr i8, i8* %buf, i64 4
  %nul = getelementptr i8, i8* %data, i64 %used
  store i8 0, i8* %nul
  %strptr = bitcast i8* %rec to i8**
  store i8* %buf, i8** %strptr
  %slot = getelementptr i8, i8* %rec, i64 8
  %codeptr = bitcast i8* %slot to i32*
  store i32 %code, i32* %codeptr

  ; Round 4 bytes of length + data + 1 NUL up to 16 bytes.
  %cap_plus = add i64 %capacity, 20
  %reserved = and i64 %cap_plus, -16
  %size_plus = add i64 %used, 20
  %needed = and i64 %size_plus, -16
  %short = icmp ult i64 %needed, %reserved
  br i1 %short, label %check_last, label %done

check_last:
  %end = call { i8*, i64 } @heme_rt_heap_mark()
  %base = extractvalue { i8*, i64 } %end, 0
  %off = extractvalue { i8*, i64 } %end, 1
  %heap = ptrtoint i8* %base to i64
  %addr = ptrtoint i8* %buf to i64
  %start = sub i64 %addr, %heap
  %past = add i64 %start, %reserved
  %last = icmp eq i64 %past, %off
  %in_chunk = icmp uge i64 %off, %reserved
  %ok = and i1 %last, %in_chunk
  br i1 %ok, label %trim, label %done

trim:
  %next = add i64 %start, %needed
  call void @heme_rt_heap_reset(i8* %base, i64 %next)
  br label %done

done:
  ret void
}

define internal i8* @heme_rt_sys_read(i32 %fd, i32 %max_bytes) {
entry:
  %rec = call noalias i8* @heme_rt_malloc(i64 16)
  %neg = icmp slt i32 %max_bytes, 0
  br i1 %neg, label %invalid, label %check_zero

invalid:
  %empty_inv = call i8* @heme_rt_alloc_string(i32 0)
  %inv_nul = getelementptr i8, i8* %empty_inv, i64 4
  store i8 0, i8* %inv_nul
  %rec_d0 = bitcast i8* %rec to i8**
  store i8* %empty_inv, i8** %rec_d0
  %rec_e0b = getelementptr i8, i8* %rec, i64 8
  %rec_e0 = bitcast i8* %rec_e0b to i32*
  store i32 22, i32* %rec_e0
  ret i8* %rec

check_zero:
  %zero = icmp eq i32 %max_bytes, 0
  br i1 %zero, label %ret_empty, label %alloc_buf

ret_empty:
  %empty_z = call i8* @heme_rt_alloc_string(i32 0)
  %z_nul = getelementptr i8, i8* %empty_z, i64 4
  store i8 0, i8* %z_nul
  %rec_dz = bitcast i8* %rec to i8**
  store i8* %empty_z, i8** %rec_dz
  %rec_ezb = getelementptr i8, i8* %rec, i64 8
  %rec_ez = bitcast i8* %rec_ezb to i32*
  store i32 0, i32* %rec_ez
  ret i8* %rec

alloc_buf:
  %max64 = zext i32 %max_bytes to i64
  %space = add i64 %max64, 5
  %buf = call noalias i8* @heme_rt_malloc_dirty(i64 %space)
  %data = getelementptr i8, i8* %buf, i64 4
  %dataint = ptrtoint i8* %data to i64
  %fd64 = sext i32 %fd to i64
  br label %loop

loop:
  %chunk = call i64 @heme_rt_syscall(i64 0, i64 %fd64, i64 %dataint, i64 %max64, i64 0, i64 0, i64 0)
  %is_eintr = icmp eq i64 %chunk, -4
  br i1 %is_eintr, label %loop, label %check_err

check_err:
  call void @heme_rt_finish_read(i8* %rec, i8* %buf, i64 %max64, i64 %chunk)
  ret i8* %rec
}

define internal i64 @heme_rt_sys_openat2(i32 %dirfd, i8* %path, i32 %flags, i32 %mode, i64 %resolve) {
entry:
  %embedded = call i1 @heme_rt_path_has_embedded_nul(i8* %path)
  br i1 %embedded, label %invalid_path, label %valid_path

invalid_path:
  ret i64 -22

valid_path:
  %how = alloca [3 x i64], align 8
  %flags64 = zext i32 %flags to i64
  %mode64 = zext i32 %mode to i64
  %fslot = getelementptr [3 x i64], [3 x i64]* %how, i64 0, i64 0
  %mslot = getelementptr [3 x i64], [3 x i64]* %how, i64 0, i64 1
  %rslot = getelementptr [3 x i64], [3 x i64]* %how, i64 0, i64 2
  store i64 %flags64, i64* %fslot, align 8
  store i64 %mode64, i64* %mslot, align 8
  store i64 %resolve, i64* %rslot, align 8
  %dirfd64 = sext i32 %dirfd to i64
  %cpath = getelementptr i8, i8* %path, i64 4
  %cpathint = ptrtoint i8* %cpath to i64
  %howraw = bitcast [3 x i64]* %how to i8*
  %howint = ptrtoint i8* %howraw to i64
  br label %loop

loop:
  %rc = call i64 @heme_rt_syscall(i64 437, i64 %dirfd64, i64 %cpathint, i64 %howint, i64 24, i64 0, i64 0)
  %is_eintr = icmp eq i64 %rc, -4
  br i1 %is_eintr, label %loop, label %done

done:
  ret i64 %rc
}

define internal i64 @heme_rt_sys_openat2_ptr(i32 %dirfd, i8* %cpath, i32 %flags, i32 %mode, i64 %resolve) {
entry:
  %how = alloca [3 x i64], align 8
  %flags64 = zext i32 %flags to i64
  %mode64 = zext i32 %mode to i64
  %fslot = getelementptr [3 x i64], [3 x i64]* %how, i64 0, i64 0
  %mslot = getelementptr [3 x i64], [3 x i64]* %how, i64 0, i64 1
  %rslot = getelementptr [3 x i64], [3 x i64]* %how, i64 0, i64 2
  store i64 %flags64, i64* %fslot, align 8
  store i64 %mode64, i64* %mslot, align 8
  store i64 %resolve, i64* %rslot, align 8
  %dirfd64 = sext i32 %dirfd to i64
  %cpathint = ptrtoint i8* %cpath to i64
  %howraw = bitcast [3 x i64]* %how to i8*
  %howint = ptrtoint i8* %howraw to i64
  br label %loop

loop:
  %rc = call i64 @heme_rt_syscall(i64 437, i64 %dirfd64, i64 %cpathint, i64 %howint, i64 24, i64 0, i64 0)
  %is_eintr = icmp eq i64 %rc, -4
  br i1 %is_eintr, label %loop, label %done

done:
  ret i64 %rc
}

define internal i64 @heme_rt_sys_mkdirat(i32 %dirfd, i8* %path, i32 %mode) {
entry:
  %embedded = call i1 @heme_rt_path_has_embedded_nul(i8* %path)
  br i1 %embedded, label %invalid_path, label %valid_path

invalid_path:
  ret i64 -22

valid_path:
  %dirfd64 = sext i32 %dirfd to i64
  %cpath = getelementptr i8, i8* %path, i64 4
  %cpathint = ptrtoint i8* %cpath to i64
  %mode64 = zext i32 %mode to i64
  %rc = call i64 @heme_rt_syscall(i64 258, i64 %dirfd64, i64 %cpathint, i64 %mode64, i64 0, i64 0, i64 0)
  ret i64 %rc
}

define internal i64 @heme_rt_sys_unlinkat(i32 %dirfd, i8* %path, i32 %flags) {
entry:
  %embedded = call i1 @heme_rt_path_has_embedded_nul(i8* %path)
  br i1 %embedded, label %invalid_path, label %valid_path

invalid_path:
  ret i64 -22

valid_path:
  %dirfd64 = sext i32 %dirfd to i64
  %cpath = getelementptr i8, i8* %path, i64 4
  %cpathint = ptrtoint i8* %cpath to i64
  %flags64 = sext i32 %flags to i64
  %rc = call i64 @heme_rt_syscall(i64 263, i64 %dirfd64, i64 %cpathint, i64 %flags64, i64 0, i64 0, i64 0)
  ret i64 %rc
}

define internal i64 @heme_rt_sys_renameat2(i32 %olddirfd, i8* %oldpath, i32 %newdirfd, i8* %newpath, i32 %flags) {
entry:
  %oldembedded = call i1 @heme_rt_path_has_embedded_nul(i8* %oldpath)
  br i1 %oldembedded, label %invalid_path, label %check_newpath

check_newpath:
  %newembedded = call i1 @heme_rt_path_has_embedded_nul(i8* %newpath)
  br i1 %newembedded, label %invalid_path, label %valid_path

invalid_path:
  ret i64 -22

valid_path:
  %olddirfd64 = sext i32 %olddirfd to i64
  %oldcpath = getelementptr i8, i8* %oldpath, i64 4
  %oldcpathint = ptrtoint i8* %oldcpath to i64
  %newdirfd64 = sext i32 %newdirfd to i64
  %newcpath = getelementptr i8, i8* %newpath, i64 4
  %newcpathint = ptrtoint i8* %newcpath to i64
  %flags64 = zext i32 %flags to i64
  %rc = call i64 @heme_rt_syscall(i64 316, i64 %olddirfd64, i64 %oldcpathint, i64 %newdirfd64, i64 %newcpathint, i64 %flags64, i64 0)
  ret i64 %rc
}

define internal i64 @heme_rt_sys_ftruncate(i32 %fd, i64 %length) {
entry:
  %fd64 = sext i32 %fd to i64
  %rc = call i64 @heme_rt_syscall(i64 77, i64 %fd64, i64 %length, i64 0, i64 0, i64 0, i64 0)
  ret i64 %rc
}

define internal i64 @heme_rt_sys_fsync(i32 %fd) {
entry:
  %fd64 = sext i32 %fd to i64
  %rc = call i64 @heme_rt_syscall(i64 74, i64 %fd64, i64 0, i64 0, i64 0, i64 0, i64 0)
  ret i64 %rc
}

define internal i8* @heme_rt_sys_statx(i32 %dirfd, i8* %path, i32 %flags, i32 %mask) {
entry:
  %st = alloca [32 x i64], align 8
  %straw = bitcast [32 x i64]* %st to i8*
  %embedded = call i1 @heme_rt_path_has_embedded_nul(i8* %path)
  br i1 %embedded, label %invalid_path, label %valid_path

invalid_path:
  br label %have_result

valid_path:
  %stint = ptrtoint i8* %straw to i64
  %dirfd64 = sext i32 %dirfd to i64
  %cpath = getelementptr i8, i8* %path, i64 4
  %cpathint = ptrtoint i8* %cpath to i64
  %flags64 = sext i32 %flags to i64
  %mask64 = zext i32 %mask to i64
  %sysrc = call i64 @heme_rt_syscall(i64 332, i64 %dirfd64, i64 %cpathint, i64 %flags64, i64 %mask64, i64 %stint, i64 0)
  br label %have_result

have_result:
  %rc = phi i64 [ -22, %invalid_path ], [ %sysrc, %valid_path ]
  %failed = icmp uge i64 %rc, -4095
  %rec = call noalias i8* @heme_rt_malloc(i64 88)
  br i1 %failed, label %err, label %ok

err:
  %z0 = getelementptr i8, i8* %rec, i64 0
  %z0p = bitcast i8* %z0 to i64*
  store i64 0, i64* %z0p
  %z8 = getelementptr i8, i8* %rec, i64 8
  %z8p = bitcast i8* %z8 to i64*
  store i64 0, i64* %z8p
  %z16 = getelementptr i8, i8* %rec, i64 16
  %z16p = bitcast i8* %z16 to i64*
  store i64 0, i64* %z16p
  %z24 = getelementptr i8, i8* %rec, i64 24
  %z24p = bitcast i8* %z24 to i64*
  store i64 0, i64* %z24p
  %z32 = getelementptr i8, i8* %rec, i64 32
  %z32p = bitcast i8* %z32 to i64*
  store i64 0, i64* %z32p
  %z40 = getelementptr i8, i8* %rec, i64 40
  %z40p = bitcast i8* %z40 to i64*
  store i64 0, i64* %z40p
  %z48 = getelementptr i8, i8* %rec, i64 48
  %z48p = bitcast i8* %z48 to i64*
  store i64 0, i64* %z48p
  %z56 = getelementptr i8, i8* %rec, i64 56
  %z56p = bitcast i8* %z56 to i64*
  store i64 0, i64* %z56p
  %z64 = getelementptr i8, i8* %rec, i64 64
  %z64p = bitcast i8* %z64 to i64*
  store i64 0, i64* %z64p
  %z72 = getelementptr i8, i8* %rec, i64 72
  %z72p = bitcast i8* %z72 to i64*
  store i64 0, i64* %z72p
  %z80 = getelementptr i8, i8* %rec, i64 80
  %z80p = bitcast i8* %z80 to i64*
  store i64 0, i64* %z80p
  %neg = sub i64 0, %rc
  %errno = trunc i64 %neg to i32
  %e24 = getelementptr i8, i8* %rec, i64 24
  %e24p = bitcast i8* %e24 to i32*
  store i32 %errno, i32* %e24p
  ret i8* %rec

ok:
  %eok24 = getelementptr i8, i8* %rec, i64 24
  %eokp = bitcast i8* %eok24 to i32*
  store i32 0, i32* %eokp
  %dmajorb = getelementptr i8, i8* %straw, i64 136
  %dmajorp = bitcast i8* %dmajorb to i32*
  %dmajor = load i32, i32* %dmajorp
  %dminorb = getelementptr i8, i8* %straw, i64 140
  %dminorp = bitcast i8* %dminorb to i32*
  %dminor = load i32, i32* %dminorp
  %nlinkb = getelementptr i8, i8* %straw, i64 16
  %nlinkp = bitcast i8* %nlinkb to i32*
  %nlink = load i32, i32* %nlinkp
  %uidb = getelementptr i8, i8* %straw, i64 20
  %uidp = bitcast i8* %uidb to i32*
  %uid = load i32, i32* %uidp
  %gidb = getelementptr i8, i8* %straw, i64 24
  %gidp = bitcast i8* %gidb to i32*
  %gid = load i32, i32* %gidp
  %modeb = getelementptr i8, i8* %straw, i64 28
  %modep = bitcast i8* %modeb to i32*
  %moderaw = load i32, i32* %modep
  %mode = and i32 %moderaw, 65535
  %inob = getelementptr i8, i8* %straw, i64 32
  %inop = bitcast i8* %inob to i64*
  %ino = load i64, i64* %inop
  %sizeb = getelementptr i8, i8* %straw, i64 40
  %sizep = bitcast i8* %sizeb to i64*
  %size = load i64, i64* %sizep
  %blocksb = getelementptr i8, i8* %straw, i64 48
  %blocksp = bitcast i8* %blocksb to i64*
  %blocks = load i64, i64* %blocksp
  %mtsecb = getelementptr i8, i8* %straw, i64 112
  %mtsecp = bitcast i8* %mtsecb to i64*
  %mtsec = load i64, i64* %mtsecp
  %mtnsecb = getelementptr i8, i8* %straw, i64 120
  %mtnsecp = bitcast i8* %mtnsecb to i32*
  %mtnsec32 = load i32, i32* %mtnsecp
  %mtnsec = zext i32 %mtnsec32 to i64
  %mtsecns = mul i64 %mtsec, 1000000000
  %mtns = add i64 %mtsecns, %mtnsec

  %b0 = bitcast i8* %rec to i64*
  store i64 %blocks, i64* %b0
  %dm8 = getelementptr i8, i8* %rec, i64 8
  %dm8p = bitcast i8* %dm8 to i32*
  store i32 %dmajor, i32* %dm8p
  %dn16 = getelementptr i8, i8* %rec, i64 16
  %dn16p = bitcast i8* %dn16 to i32*
  store i32 %dminor, i32* %dn16p
  %g32 = getelementptr i8, i8* %rec, i64 32
  %g32p = bitcast i8* %g32 to i32*
  store i32 %gid, i32* %g32p
  %i40 = getelementptr i8, i8* %rec, i64 40
  %i40p = bitcast i8* %i40 to i64*
  store i64 %ino, i64* %i40p
  %m48 = getelementptr i8, i8* %rec, i64 48
  %m48p = bitcast i8* %m48 to i32*
  store i32 %mode, i32* %m48p
  %t56 = getelementptr i8, i8* %rec, i64 56
  %t56p = bitcast i8* %t56 to i64*
  store i64 %mtns, i64* %t56p
  %n64 = getelementptr i8, i8* %rec, i64 64
  %n64p = bitcast i8* %n64 to i32*
  store i32 %nlink, i32* %n64p
  %s72 = getelementptr i8, i8* %rec, i64 72
  %s72p = bitcast i8* %s72 to i64*
  store i64 %size, i64* %s72p
  %u80 = getelementptr i8, i8* %rec, i64 80
  %u80p = bitcast i8* %u80 to i32*
  store i32 %uid, i32* %u80p
  ret i8* %rec
}
define internal i8* @heme_rt_sys_statx_ptr(i32 %dirfd, i8* %path, i32 %flags, i32 %mask) {
entry:
  %st = alloca [32 x i64], align 8
  %straw = bitcast [32 x i64]* %st to i8*
  %stint = ptrtoint i8* %straw to i64
  %dirfd64 = sext i32 %dirfd to i64
  %cpathint = ptrtoint i8* %path to i64
  %flags64 = sext i32 %flags to i64
  %mask64 = zext i32 %mask to i64
  %sysrc = call i64 @heme_rt_syscall(i64 332, i64 %dirfd64, i64 %cpathint, i64 %flags64, i64 %mask64, i64 %stint, i64 0)
  br label %have_result

have_result:
  %rc = add i64 %sysrc, 0
  %failed = icmp uge i64 %rc, -4095
  %rec = call noalias i8* @heme_rt_malloc(i64 88)
  br i1 %failed, label %err, label %ok

err:
  %z0 = getelementptr i8, i8* %rec, i64 0
  %z0p = bitcast i8* %z0 to i64*
  store i64 0, i64* %z0p
  %z8 = getelementptr i8, i8* %rec, i64 8
  %z8p = bitcast i8* %z8 to i64*
  store i64 0, i64* %z8p
  %z16 = getelementptr i8, i8* %rec, i64 16
  %z16p = bitcast i8* %z16 to i64*
  store i64 0, i64* %z16p
  %z24 = getelementptr i8, i8* %rec, i64 24
  %z24p = bitcast i8* %z24 to i64*
  store i64 0, i64* %z24p
  %z32 = getelementptr i8, i8* %rec, i64 32
  %z32p = bitcast i8* %z32 to i64*
  store i64 0, i64* %z32p
  %z40 = getelementptr i8, i8* %rec, i64 40
  %z40p = bitcast i8* %z40 to i64*
  store i64 0, i64* %z40p
  %z48 = getelementptr i8, i8* %rec, i64 48
  %z48p = bitcast i8* %z48 to i64*
  store i64 0, i64* %z48p
  %z56 = getelementptr i8, i8* %rec, i64 56
  %z56p = bitcast i8* %z56 to i64*
  store i64 0, i64* %z56p
  %z64 = getelementptr i8, i8* %rec, i64 64
  %z64p = bitcast i8* %z64 to i64*
  store i64 0, i64* %z64p
  %z72 = getelementptr i8, i8* %rec, i64 72
  %z72p = bitcast i8* %z72 to i64*
  store i64 0, i64* %z72p
  %z80 = getelementptr i8, i8* %rec, i64 80
  %z80p = bitcast i8* %z80 to i64*
  store i64 0, i64* %z80p
  %neg = sub i64 0, %rc
  %errno = trunc i64 %neg to i32
  %e24 = getelementptr i8, i8* %rec, i64 24
  %e24p = bitcast i8* %e24 to i32*
  store i32 %errno, i32* %e24p
  ret i8* %rec

ok:
  %eok24 = getelementptr i8, i8* %rec, i64 24
  %eokp = bitcast i8* %eok24 to i32*
  store i32 0, i32* %eokp
  %dmajorb = getelementptr i8, i8* %straw, i64 136
  %dmajorp = bitcast i8* %dmajorb to i32*
  %dmajor = load i32, i32* %dmajorp
  %dminorb = getelementptr i8, i8* %straw, i64 140
  %dminorp = bitcast i8* %dminorb to i32*
  %dminor = load i32, i32* %dminorp
  %nlinkb = getelementptr i8, i8* %straw, i64 16
  %nlinkp = bitcast i8* %nlinkb to i32*
  %nlink = load i32, i32* %nlinkp
  %uidb = getelementptr i8, i8* %straw, i64 20
  %uidp = bitcast i8* %uidb to i32*
  %uid = load i32, i32* %uidp
  %gidb = getelementptr i8, i8* %straw, i64 24
  %gidp = bitcast i8* %gidb to i32*
  %gid = load i32, i32* %gidp
  %modeb = getelementptr i8, i8* %straw, i64 28
  %modep = bitcast i8* %modeb to i32*
  %moderaw = load i32, i32* %modep
  %mode = and i32 %moderaw, 65535
  %inob = getelementptr i8, i8* %straw, i64 32
  %inop = bitcast i8* %inob to i64*
  %ino = load i64, i64* %inop
  %sizeb = getelementptr i8, i8* %straw, i64 40
  %sizep = bitcast i8* %sizeb to i64*
  %size = load i64, i64* %sizep
  %blocksb = getelementptr i8, i8* %straw, i64 48
  %blocksp = bitcast i8* %blocksb to i64*
  %blocks = load i64, i64* %blocksp
  %mtsecb = getelementptr i8, i8* %straw, i64 112
  %mtsecp = bitcast i8* %mtsecb to i64*
  %mtsec = load i64, i64* %mtsecp
  %mtnsecb = getelementptr i8, i8* %straw, i64 120
  %mtnsecp = bitcast i8* %mtnsecb to i32*
  %mtnsec32 = load i32, i32* %mtnsecp
  %mtnsec = zext i32 %mtnsec32 to i64
  %mtsecns = mul i64 %mtsec, 1000000000
  %mtns = add i64 %mtsecns, %mtnsec

  %b0 = bitcast i8* %rec to i64*
  store i64 %blocks, i64* %b0
  %dm8 = getelementptr i8, i8* %rec, i64 8
  %dm8p = bitcast i8* %dm8 to i32*
  store i32 %dmajor, i32* %dm8p
  %dn16 = getelementptr i8, i8* %rec, i64 16
  %dn16p = bitcast i8* %dn16 to i32*
  store i32 %dminor, i32* %dn16p
  %g32 = getelementptr i8, i8* %rec, i64 32
  %g32p = bitcast i8* %g32 to i32*
  store i32 %gid, i32* %g32p
  %i40 = getelementptr i8, i8* %rec, i64 40
  %i40p = bitcast i8* %i40 to i64*
  store i64 %ino, i64* %i40p
  %m48 = getelementptr i8, i8* %rec, i64 48
  %m48p = bitcast i8* %m48 to i32*
  store i32 %mode, i32* %m48p
  %t56 = getelementptr i8, i8* %rec, i64 56
  %t56p = bitcast i8* %t56 to i64*
  store i64 %mtns, i64* %t56p
  %n64 = getelementptr i8, i8* %rec, i64 64
  %n64p = bitcast i8* %n64 to i32*
  store i32 %nlink, i32* %n64p
  %s72 = getelementptr i8, i8* %rec, i64 72
  %s72p = bitcast i8* %s72 to i64*
  store i64 %size, i64* %s72p
  %u80 = getelementptr i8, i8* %rec, i64 80
  %u80p = bitcast i8* %u80 to i32*
  store i32 %uid, i32* %u80p
  ret i8* %rec
}
define internal i8* @heme_rt_sys_getdents64(i32 %fd, i32 %max_bytes, i64 %detail) {
entry:
  %rec = call noalias i8* @heme_rt_malloc(i64 16)
  %neg = icmp slt i32 %max_bytes, 0
  br i1 %neg, label %invalid, label %alloc_buf

invalid:
  %empty_inv = call i8* @heme_rt_alloc_string(i32 0)
  %inv_nul = getelementptr i8, i8* %empty_inv, i64 4
  store i8 0, i8* %inv_nul
  %rec_d0 = bitcast i8* %rec to i8**
  store i8* %empty_inv, i8** %rec_d0
  %rec_e0b = getelementptr i8, i8* %rec, i64 8
  %rec_e0 = bitcast i8* %rec_e0b to i32*
  store i32 22, i32* %rec_e0
  ret i8* %rec

alloc_buf:
  %max64 = zext i32 %max_bytes to i64
  %space = add i64 %max64, 5
  %buf = call noalias i8* @heme_rt_malloc_dirty(i64 %space)
  %data = getelementptr i8, i8* %buf, i64 4
  %dataint = ptrtoint i8* %data to i64
  %fd64 = sext i32 %fd to i64
  br label %loop

loop:
  %chunk = call i64 @heme_rt_syscall(i64 217, i64 %fd64, i64 %dataint, i64 %max64, i64 %detail, i64 0, i64 0)
  %is_eintr = icmp eq i64 %chunk, -4
  br i1 %is_eintr, label %loop, label %check_err

check_err:
  call void @heme_rt_finish_read(i8* %rec, i8* %buf, i64 %max64, i64 %chunk)
  ret i8* %rec
}

define internal i8* @heme_rt_sys_getrandom(i32 %max_bytes) {
entry:
  %rec = call noalias i8* @heme_rt_malloc(i64 16)
  %neg = icmp slt i32 %max_bytes, 0
  br i1 %neg, label %invalid, label %check_zero

invalid:
  %empty_inv = call i8* @heme_rt_alloc_string(i32 0)
  %inv_nul = getelementptr i8, i8* %empty_inv, i64 4
  store i8 0, i8* %inv_nul
  %rec_d0 = bitcast i8* %rec to i8**
  store i8* %empty_inv, i8** %rec_d0
  %rec_e0b = getelementptr i8, i8* %rec, i64 8
  %rec_e0 = bitcast i8* %rec_e0b to i32*
  store i32 22, i32* %rec_e0
  ret i8* %rec

check_zero:
  %zero = icmp eq i32 %max_bytes, 0
  br i1 %zero, label %ret_empty, label %alloc_buf

ret_empty:
  %empty_z = call i8* @heme_rt_alloc_string(i32 0)
  %z_nul = getelementptr i8, i8* %empty_z, i64 4
  store i8 0, i8* %z_nul
  %rec_dz = bitcast i8* %rec to i8**
  store i8* %empty_z, i8** %rec_dz
  %rec_ezb = getelementptr i8, i8* %rec, i64 8
  %rec_ez = bitcast i8* %rec_ezb to i32*
  store i32 0, i32* %rec_ez
  ret i8* %rec

alloc_buf:
  %max64 = zext i32 %max_bytes to i64
  %space = add i64 %max64, 5
  %buf = call noalias i8* @heme_rt_malloc_dirty(i64 %space)
  %data = getelementptr i8, i8* %buf, i64 4
  %dataint = ptrtoint i8* %data to i64
  br label %loop

loop:
  %chunk = call i64 @heme_rt_syscall(i64 318, i64 %dataint, i64 %max64, i64 0, i64 0, i64 0, i64 0)
  %is_eintr = icmp eq i64 %chunk, -4
  br i1 %is_eintr, label %loop, label %check_err

check_err:
  call void @heme_rt_finish_read(i8* %rec, i8* %buf, i64 %max64, i64 %chunk)
  ret i8* %rec
}


define internal i8* @heme_rt_sys_pipe2(i32 %flags) {
entry:
  %fds = alloca [2 x i32], align 4
  %fdsraw = bitcast [2 x i32]* %fds to i8*
  %fdsint = ptrtoint i8* %fdsraw to i64
  %flags64 = sext i32 %flags to i64
  %rc = call i64 @heme_rt_syscall(i64 293, i64 %fdsint, i64 %flags64, i64 0, i64 0, i64 0, i64 0)
  %rec = call noalias i8* @heme_rt_malloc(i64 24)
  %failed = icmp uge i64 %rc, -4095
  br i1 %failed, label %err, label %ok

err:
  %neg = sub i64 0, %rc
  %errno = trunc i64 %neg to i32
  %e0 = bitcast i8* %rec to i32*
  store i32 %errno, i32* %e0
  %r8 = getelementptr i8, i8* %rec, i64 8
  %r8p = bitcast i8* %r8 to i32*
  store i32 0, i32* %r8p
  %w16 = getelementptr i8, i8* %rec, i64 16
  %w16p = bitcast i8* %w16 to i32*
  store i32 0, i32* %w16p
  ret i8* %rec

ok:
  %eok = bitcast i8* %rec to i32*
  store i32 0, i32* %eok
  %f0p = getelementptr [2 x i32], [2 x i32]* %fds, i64 0, i64 0
  %f1p = getelementptr [2 x i32], [2 x i32]* %fds, i64 0, i64 1
  %f0 = load i32, i32* %f0p
  %f1 = load i32, i32* %f1p
  %r8ok = getelementptr i8, i8* %rec, i64 8
  %r8okp = bitcast i8* %r8ok to i32*
  store i32 %f0, i32* %r8okp
  %w16ok = getelementptr i8, i8* %rec, i64 16
  %w16okp = bitcast i8* %w16ok to i32*
  store i32 %f1, i32* %w16okp
  ret i8* %rec
}

define internal i64 @heme_rt_sys_dup(i32 %oldfd) {
entry:
  %oldfd64 = sext i32 %oldfd to i64
  %rc = call i64 @heme_rt_syscall(i64 32, i64 %oldfd64, i64 0, i64 0, i64 0, i64 0, i64 0)
  ret i64 %rc
}

define internal i64 @heme_rt_sys_dup3(i32 %oldfd, i32 %newfd, i32 %flags) {
entry:
  %oldfd64 = sext i32 %oldfd to i64
  %newfd64 = sext i32 %newfd to i64
  %flags64 = sext i32 %flags to i64
  %rc = call i64 @heme_rt_syscall(i64 292, i64 %oldfd64, i64 %newfd64, i64 %flags64, i64 0, i64 0, i64 0)
  ret i64 %rc
}

define internal i64 @heme_rt_sys_ptr_read_i64(i8* %address, i64 %offset) {
entry:
  %dst = getelementptr i8, i8* %address, i64 %offset
  %cell = bitcast i8* %dst to i64*
  %value = load volatile i64, i64* %cell, align 1
  ret i64 %value
}

define internal void @heme_rt_sys_ptr_write_i64(i8* %address, i64 %offset, i64 %value) {
entry:
  %dst = getelementptr i8, i8* %address, i64 %offset
  %cell = bitcast i8* %dst to i64*
  store volatile i64 %value, i64* %cell, align 1
  ret void
}

define internal i32 @heme_rt_sys_ptr_read_byte(i8* %address, i64 %offset) {
entry:
  %src = getelementptr i8, i8* %address, i64 %offset
  %byte = load volatile i8, i8* %src
  %out = zext i8 %byte to i32
  ret i32 %out
}

define internal void @heme_rt_sys_ptr_write_byte(i8* %address, i64 %offset, i32 %byte) {
entry:
  %dst = getelementptr i8, i8* %address, i64 %offset
  %byte8 = trunc i32 %byte to i8
  store volatile i8 %byte8, i8* %dst
  ret void
}

define internal void @heme_rt_sys_ptr_write_str(i8* %address, i64 %offset, i8* %text) {
entry:
  %lenptr = bitcast i8* %text to i32*
  %len32 = load i32, i32* %lenptr
  %len = zext i32 %len32 to i64
  %dst = getelementptr i8, i8* %address, i64 %offset
  %src = getelementptr i8, i8* %text, i64 4
  call void @llvm.memcpy.p0i8.p0i8.i64(i8* %dst, i8* %src, i64 %len, i1 false)
  ret void
}

define internal void @heme_rt_sys_ptr_write_str_range(i8* %address, i64 %offset, i8* %text, i32 %start, i32 %count) {
entry:
  %dst = getelementptr i8, i8* %address, i64 %offset
  %start64 = zext i32 %start to i64
  %srcbase = getelementptr i8, i8* %text, i64 4
  %src = getelementptr i8, i8* %srcbase, i64 %start64
  %count64 = zext i32 %count to i64
  call void @llvm.memcpy.p0i8.p0i8.i64(i8* %dst, i8* %src, i64 %count64, i1 false)
  ret void
}

define internal i64 @heme_rt_sys_write_ptr(i32 %fd, i8* %address, i64 %offset, i64 %count) {
entry:
  %fd64 = sext i32 %fd to i64
  %base = getelementptr i8, i8* %address, i64 %offset
  %addr = ptrtoint i8* %base to i64
  %rc = call i64 @heme_rt_syscall(i64 1, i64 %fd64, i64 %addr, i64 %count, i64 0, i64 0, i64 0)
  ret i64 %rc
}

define internal i64 @heme_rt_sys_read_ptr(i32 %fd, i8* %address, i64 %offset, i64 %count) {
entry:
  %fd64 = sext i32 %fd to i64
  %base = getelementptr i8, i8* %address, i64 %offset
  %addr = ptrtoint i8* %base to i64
  %rc = call i64 @heme_rt_syscall(i64 0, i64 %fd64, i64 %addr, i64 %count, i64 0, i64 0, i64 0)
  ret i64 %rc
}

define internal i8* @heme_rt_sys_mmap_file(i32 %fd, i64 %offset, i64 %bytes) {
entry:
  %fd64 = sext i32 %fd to i64
  %rc = call i64 @heme_rt_syscall(i64 9, i64 0, i64 %bytes, i64 3, i64 2, i64 %fd64, i64 %offset)
  %bad = icmp uge i64 %rc, -4095
  %map = inttoptr i64 %rc to i8*
  %out = select i1 %bad, i8* null, i8* %map
  ret i8* %out
}

define internal i8* @heme_rt_sys_str_ptr(i8* %text, i32 %offset) {
entry:
  %base = getelementptr i8, i8* %text, i64 4
  %offset64 = zext i32 %offset to i64
  %out = getelementptr i8, i8* %base, i64 %offset64
  ret i8* %out
}

define internal i8* @heme_rt_sys_memory_str(i8* %address, i64 %offset) {
entry:
  %out = getelementptr i8, i8* %address, i64 %offset
  ret i8* %out
}

define internal i8* @heme_rt_sys_mmap_private(i64 %bytes) {
entry:
  %rc = call i64 @heme_rt_syscall(i64 9, i64 0, i64 %bytes, i64 3, i64 34, i64 -1, i64 0)
  %bad = icmp uge i64 %rc, -4095
  br i1 %bad, label %ret, label %advise
advise:
  %madv = call i64 @heme_rt_syscall(i64 28, i64 %rc, i64 %bytes, i64 14, i64 0, i64 0, i64 0)
  br label %ret
ret:
  %map = inttoptr i64 %rc to i8*
  %out = select i1 %bad, i8* null, i8* %map
  ret i8* %out
}

define internal i8* @heme_rt_sys_mmap_shared(i64 %bytes) {
entry:
  %rc = call i64 @heme_rt_syscall(i64 9, i64 0, i64 %bytes, i64 3, i64 33, i64 -1, i64 0)
  %bad = icmp uge i64 %rc, -4095
  br i1 %bad, label %ret, label %advise
advise:
  %madv = call i64 @heme_rt_syscall(i64 28, i64 %rc, i64 %bytes, i64 14, i64 0, i64 0, i64 0)
  br label %ret
ret:
  %map = inttoptr i64 %rc to i8*
  %out = select i1 %bad, i8* null, i8* %map
  ret i8* %out
}

define internal i64 @heme_rt_sys_atomic_add(i8* %address, i64 %delta) {
entry:
  %cell = bitcast i8* %address to i64*
  %old = atomicrmw add i64* %cell, i64 %delta seq_cst
  ret i64 %old
}

define internal i64 @heme_rt_sys_atomic_add_at(i8* %address, i64 %offset, i64 %delta) {
entry:
  %base = getelementptr i8, i8* %address, i64 %offset
  %cell = bitcast i8* %base to i64*
  %old = atomicrmw add i64* %cell, i64 %delta seq_cst
  ret i64 %old
}

define internal void @heme_rt_sys_sched_yield() {
entry:
  %rc = call i64 @heme_rt_syscall(i64 24, i64 0, i64 0, i64 0, i64 0, i64 0, i64 0)
  ret void
}

define internal void @heme_rt_sys_exit(i32 %status) noreturn {
entry:
  %status64 = sext i32 %status to i64
  %rc = call i64 @heme_rt_syscall(i64 231, i64 %status64, i64 0, i64 0, i64 0, i64 0, i64 0)
  unreachable
}

define internal i64 @heme_rt_sys_fork() {
entry:
  %rc = call i64 @heme_rt_syscall(i64 57, i64 0, i64 0, i64 0, i64 0, i64 0, i64 0)
  ret i64 %rc
}

define internal i8* @heme_rt_sys_wait4(i32 %pid, i32 %options) {
entry:
  %statusslot = alloca i32, align 4
  %statusraw = bitcast i32* %statusslot to i8*
  %statusint = ptrtoint i8* %statusraw to i64
  %pid64 = sext i32 %pid to i64
  %options64 = sext i32 %options to i64
  %rc = call i64 @heme_rt_syscall(i64 61, i64 %pid64, i64 %statusint, i64 %options64, i64 0, i64 0, i64 0)
  %rec = call noalias i8* @heme_rt_malloc(i64 24)
  %failed = icmp uge i64 %rc, -4095
  br i1 %failed, label %err, label %ok

err:
  %neg = sub i64 0, %rc
  %errno = trunc i64 %neg to i32
  %e0 = bitcast i8* %rec to i32*
  store i32 %errno, i32* %e0
  %p8 = getelementptr i8, i8* %rec, i64 8
  %p8p = bitcast i8* %p8 to i32*
  store i32 0, i32* %p8p
  %s16 = getelementptr i8, i8* %rec, i64 16
  %s16p = bitcast i8* %s16 to i32*
  store i32 0, i32* %s16p
  ret i8* %rec

ok:
  %eok = bitcast i8* %rec to i32*
  store i32 0, i32* %eok
  %pid32 = trunc i64 %rc to i32
  %status = load i32, i32* %statusslot
  %p8ok = getelementptr i8, i8* %rec, i64 8
  %p8okp = bitcast i8* %p8ok to i32*
  store i32 %pid32, i32* %p8okp
  %s16ok = getelementptr i8, i8* %rec, i64 16
  %s16okp = bitcast i8* %s16ok to i32*
  store i32 %status, i32* %s16okp
  ret i8* %rec
}

define internal i64 @heme_rt_sys_execve(i8* %path, i8* %argv, i8* %envp) {
entry:
  %pathbad = call i1 @heme_rt_path_has_embedded_nul(i8* %path)
  br i1 %pathbad, label %invalid, label %valid

invalid:
  ret i64 -22

valid:
  %argvlenp = bitcast i8* %argv to i64*
  %argc = load i64, i64* %argvlenp
  %envlenp = bitcast i8* %envp to i64*
  %envc = load i64, i64* %envlenp
  %count0 = add i64 %argc, %envc
  %count = add i64 %count0, 2
  %bytes = mul i64 %count, 8
  %vec = call noalias i8* @heme_rt_malloc(i64 %bytes)
  %vecwords = bitcast i8* %vec to i8**
  br label %argv_loop

argv_loop:
  %argi = phi i64 [ 0, %valid ], [ %argnext, %argv_advance ]
  %argdone = icmp uge i64 %argi, %argc
  br i1 %argdone, label %argv_done, label %argv_check

argv_check:
  %argvdata = getelementptr i8, i8* %argv, i64 8
  %argvwords = bitcast i8* %argvdata to i8**
  %argstrslot = getelementptr i8*, i8** %argvwords, i64 %argi
  %argstr = load i8*, i8** %argstrslot
  %argbad = call i1 @heme_rt_path_has_embedded_nul(i8* %argstr)
  br i1 %argbad, label %invalid, label %argv_copy

argv_copy:
  %argcstr = getelementptr i8, i8* %argstr, i64 4
  %argdest = getelementptr i8*, i8** %vecwords, i64 %argi
  store i8* %argcstr, i8** %argdest
  br label %argv_advance

argv_advance:
  %argnext = add i64 %argi, 1
  br label %argv_loop

argv_done:
  %argvnull = getelementptr i8*, i8** %vecwords, i64 %argc
  store i8* null, i8** %argvnull
  %envbase = add i64 %argc, 1
  br label %env_loop

env_loop:
  %envi = phi i64 [ 0, %argv_done ], [ %envnext, %env_advance ]
  %envdone = icmp uge i64 %envi, %envc
  br i1 %envdone, label %env_done, label %env_check

env_check:
  %envdata = getelementptr i8, i8* %envp, i64 8
  %envwords = bitcast i8* %envdata to i8**
  %envstrslot = getelementptr i8*, i8** %envwords, i64 %envi
  %envstr = load i8*, i8** %envstrslot
  %envbad = call i1 @heme_rt_path_has_embedded_nul(i8* %envstr)
  br i1 %envbad, label %invalid, label %env_copy

env_copy:
  %envcstr = getelementptr i8, i8* %envstr, i64 4
  %envindex = add i64 %envbase, %envi
  %envdest = getelementptr i8*, i8** %vecwords, i64 %envindex
  store i8* %envcstr, i8** %envdest
  br label %env_advance

env_advance:
  %envnext = add i64 %envi, 1
  br label %env_loop

env_done:
  %envendindex = add i64 %envbase, %envc
  %envnull = getelementptr i8*, i8** %vecwords, i64 %envendindex
  store i8* null, i8** %envnull
  %cpath = getelementptr i8, i8* %path, i64 4
  %cpathint = ptrtoint i8* %cpath to i64
  %vecint = ptrtoint i8* %vec to i64
  %envbyteoffset = mul i64 %envbase, 8
  %envvec = getelementptr i8, i8* %vec, i64 %envbyteoffset
  %envvecint = ptrtoint i8* %envvec to i64
  %rc = call i64 @heme_rt_syscall(i64 59, i64 %cpathint, i64 %vecint, i64 %envvecint, i64 0, i64 0, i64 0)
  ret i64 %rc
}

define internal i32 @heme_rt_sys_envp_count() {
entry:
  %env0 = call i8** @heme_rt_env_base()
  br label %loop

loop:
  %idx = phi i64 [ 0, %entry ], [ %next, %advance ]
  %slot = getelementptr i8*, i8** %env0, i64 %idx
  %value = load i8*, i8** %slot
  %isnull = icmp eq i8* %value, null
  br i1 %isnull, label %done, label %advance

advance:
  %next = add i64 %idx, 1
  br label %loop

done:
  %count = trunc i64 %idx to i32
  ret i32 %count
}

define internal i8* @heme_rt_sys_envp(i32 %index) {
entry:
  %count = call i32 @heme_rt_sys_envp_count()
  %nonnegative = icmp sge i32 %index, 0
  %inrange = icmp slt i32 %index, %count
  %validindex = and i1 %nonnegative, %inrange
  br i1 %validindex, label %valid, label %invalid

valid:
  %env0 = call i8** @heme_rt_env_base()
  %index64 = sext i32 %index to i64
  %slot = getelementptr i8*, i8** %env0, i64 %index64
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
  call void @heme_rt_trap()
  unreachable
}

"#;

const LINUX_AUXV_IR: &str = r#"
define internal i8** @heme_rt_env_base() {
  %argv = load i8**, i8*** @heme_argv
  %argc = load i32, i32* @heme_argc
  %argc64 = sext i32 %argc to i64
  %envbaseidx = add i64 %argc64, 1
  %env0 = getelementptr i8*, i8** %argv, i64 %envbaseidx
  ret i8** %env0
}

define internal i64 @heme_rt_sys_auxv(i64 %key) {
entry:
  %argv = load i8**, i8*** @heme_argv
  %argc = load i32, i32* @heme_argc
  %argc64 = sext i32 %argc to i64
  %envbaseidx = add i64 %argc64, 1
  %env0 = getelementptr i8*, i8** %argv, i64 %envbaseidx
  br label %envloop

envloop:
  %envidx = phi i64 [ 0, %entry ], [ %envnext, %envadvance ]
  %envslot = getelementptr i8*, i8** %env0, i64 %envidx
  %envvalue = load i8*, i8** %envslot
  %envnull = icmp eq i8* %envvalue, null
  br i1 %envnull, label %auxstart, label %envadvance

envadvance:
  %envnext = add i64 %envidx, 1
  br label %envloop

auxstart:
  %auxidx0 = add i64 %envidx, 1
  %aux0 = getelementptr i8*, i8** %env0, i64 %auxidx0
  %auxwords = bitcast i8** %aux0 to i64*
  br label %auxloop

auxloop:
  %pairidx = phi i64 [ 0, %auxstart ], [ %pairnext, %auxadvance ]
  %wordidx = mul i64 %pairidx, 2
  %keyptr = getelementptr i64, i64* %auxwords, i64 %wordidx
  %curkey = load i64, i64* %keyptr
  %isend = icmp eq i64 %curkey, 0
  br i1 %isend, label %missing, label %checkkey

checkkey:
  %ismatch = icmp eq i64 %curkey, %key
  br i1 %ismatch, label %found, label %auxadvance

auxadvance:
  %pairnext = add i64 %pairidx, 1
  br label %auxloop

found:
  %validx = add i64 %wordidx, 1
  %valptr = getelementptr i64, i64* %auxwords, i64 %validx
  %value = load i64, i64* %valptr
  ret i64 %value

missing:
  ret i64 0
}
"#;

fn reserved_llvm_symbol(symbol: &str) -> bool {
    matches!(
        symbol,
        "_start"
            | "abort"
            | "memcpy"
            | "memset"
            | "memmove"
            | "heme_user_main"
            | "heme_start"
            | "heme_argc"
            | "heme_argv"
            | "heme_envp"
            | "heme_tls"
            | "heme_tls_slabs"
    ) || [
        "heme_rt_",
        "heme_memo_",
        "heme_impl_",
        "heme_par_",
        "heme_vdso_",
    ]
    .iter()
    .any(|prefix| symbol.starts_with(prefix))
}

// Keep ordinary names stable for IR consumers. A dot cannot appear in a
// Heme identifier, so the escape namespace and worker suffixes cannot be
// spelled by source code, even for functions named like runtime globals.
fn llvm_user_symbol(name: &str) -> String {
    if name == "main" {
        return "heme_user_main".to_owned();
    }
    let candidate = format!("heme_{name}");
    if reserved_llvm_symbol(&candidate) {
        format!("heme.fn.{name}")
    } else {
        candidate
    }
}

fn validate_foreign_symbols(module: &ModuleAst) -> Result<()> {
    let mut seen = HashSet::new();
    for foreign in &module.foreigns {
        if !seen.insert(foreign.name.clone()) {
            return err(format!("llvm backend duplicate foreign symbol {}", foreign.name));
        }
        if reserved_llvm_symbol(&foreign.name) {
            return err(format!(
                "llvm backend foreign symbol {} collides with a reserved runtime/generated symbol",
                foreign.name
            ));
        }
        for function in &module.functions {
            let generated = llvm_user_symbol(&function.name);
            if foreign.name == generated {
                return err(format!(
                    "llvm backend foreign symbol {} collides with generated symbol for Heme function {}",
                    foreign.name,
                    function.name
                ));
            }
        }
    }
    Ok(())
}

fn compile_foreign_declarations(module: &ModuleAst) -> Result<String> {
    validate_foreign_symbols(module)?;
    let mut out = String::new();
    for foreign in &module.foreigns {
        let mut params = Vec::new();
        for param in &foreign.params {
            params.push(if param.typ == Type::Str {
                "i8*".to_string()
            } else {
                llvm_type(&param.typ)?.to_string()
            });
        }
        out.push_str(&format!(
            "declare {} @{}({})\n",
            llvm_result_type(&foreign.return_type)?,
            foreign.name,
            params.join(", ")
        ));
    }
    if !module.foreigns.is_empty() {
        out.push('\n');
    }
    Ok(out)
}

/// The direct ELF emitter stays Linux-specific. Hosted LLVM targets leave
/// process startup and thread-local storage to libc or Darwin libSystem.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LlvmTarget {
    LinuxX86_64,
    LinuxX86_64Libc,
    MacOsArm64,
    MacOsX86_64,
}

impl LlvmTarget {
    pub fn host() -> Self {
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            Self::MacOsArm64
        } else if cfg!(target_os = "macos") {
            Self::MacOsX86_64
        } else {
            Self::LinuxX86_64
        }
    }

    fn triple(self) -> &'static str {
        match self {
            Self::LinuxX86_64 | Self::LinuxX86_64Libc => "x86_64-pc-linux-gnu",
            Self::MacOsArm64 => "arm64-apple-macosx11.0.0",
            Self::MacOsX86_64 => "x86_64-apple-macosx11.0.0",
        }
    }

    fn append_runtime(self, out: &mut String) {
        if self == Self::LinuxX86_64 {
            out.push_str(r#"
define internal i8* @heme_rt_async_start(void (i32, i32, i8*)* %fn, i8* %env) {
  call void %fn(i32 0, i32 1, i8* %env)
  ret i8* null
}
define internal void @heme_rt_async_join(i8* %task) {
  ret void
}
"#);
        } else {
            out.push_str("declare i8* @heme_rt_async_start(void (i32, i32, i8*)*, i8*)\ndeclare void @heme_rt_async_join(i8*)\n");
        }
        if matches!(self, Self::LinuxX86_64 | Self::LinuxX86_64Libc) {
            let freestanding = self == Self::LinuxX86_64;
            out.push_str(if freestanding {
                LINUX_STARTUP_IR
            } else {
                include_str!("runtime/linux_libc.ll")
            });
            out.push_str(LINUX_SYSCALL_AND_TRAPS_IR);
            if freestanding {
                out.push_str(LINUX_PRIVATE_SLAB_IR);
                out.push_str(LINUX_WORKERS_AND_MEMORY_IR);
            }
            out.push_str(LINUX_BYTE_ROUTINES_IR);
            out.push_str(X86_SEARCH_IR);
            out.push_str(LINUX_CLOCK_IR);
            out.push_str(LINUX_AUXV_IR);
            if freestanding {
                out.push_str(MAIN_WRAPPER_IR);
            }
        } else {
            out.push_str(include_str!("runtime/macos.ll"));
        }
        out.push_str(include_str!("runtime/byte_scan.ll"));
        out.push_str(HEAP_IR);
        out.push_str(STRINGS_IR);
        out.push_str(BUILTINS_IR);
        out.push_str(SYSCALL_IR);
    }
}

fn compile_llvm_ir_impl(module: &ModuleAst, target: LlvmTarget) -> Result<String> {
    let linked = crate::compiler::buffers::link(module);
    let module = linked.as_ref();
    let Some(main_function) = module.functions.iter().find(|function| function.name == "main") else {
        return err("llvm backend requires a main function");
    };
    // Preserve the declared signature for calls from Heme. Only the OS
    // entry point converts a scalar result to a process status.
    let exit_value = match main_function.return_type {
        Type::I32 => "  %result = call i32 @heme_user_main()\n  ret i32 %result",
        Type::I64 => {
            "  %result = call i64 @heme_user_main()\n  %code = trunc i64 %result to i32\n  ret i32 %code"
        }
        Type::Bool => {
            "  %result = call i1 @heme_user_main()\n  %code = zext i1 %result to i32\n  ret i32 %code"
        }
        Type::Unit => "  call void @heme_user_main()\n  ret i32 0",
        _ => return err("llvm executable requires main to return i32, i64, bool or unit"),
    };
    if !main_function.params.is_empty() {
        return err(
            "llvm backend requires main to take no parameters; use arg_count() and arg(i) with args",
        );
    }
    let globals = collect_globals(module);
    let mut out = format!("target triple = \"{}\"\n\n", target.triple());
    out.push_str(&compile_foreign_declarations(module)?);
    out.push_str(&globals.definitions);
    let memoized: HashSet<String> = module
        .functions
        .iter()
        .filter(|function| memoization_candidate(function))
        .map(|function| function.name.clone())
        .collect();
    let heap_scoped = heap_scoped_functions(module, &memoized);
    for function in &module.functions {
        if memoized.contains(&function.name) {
            out.push_str(&compile_memo_wrapper(function));
            let mut implementation = function.clone();
            implementation.name = format!("__unused_{}", function.name);
            out.push_str(&compile_function(
                module,
                &implementation,
                &globals,
                Some(&format!("heme_impl_{}", function.name)),
                None,
                "nounwind",
            )?);
        } else {
            let depth = recursive_inline_depth(function);
            let scoped = heap_scoped.contains(&function.name);
            let base_symbol = if scoped {
                format!("heme.scoped.{}", function.name)
            } else {
                llvm_user_symbol(&function.name)
            };
            let final_symbol = scoped.then(|| base_symbol.clone());
            // Keeping the scoped body out of line means every access to memory it
            // allocated happens before the wrapper's heme_rt_heap_reset, so the
            // `noalias` results of later heme_rt_malloc calls cannot be reordered
            // against them.
            let body_attrs = if scoped { "noinline nounwind" } else { "nounwind" };
            if scoped {
                out.push_str(&compile_heap_scope_wrapper(function, &base_symbol)?);
            }
            if depth == 2 {
                let inline1 = format!("heme.inline1.{}", function.name);
                let inline2 = format!("heme.inline2.{}", function.name);
                out.push_str(&compile_function(
                    module,
                    function,
                    &globals,
                    Some(&inline1),
                    Some((function.name.clone(), base_symbol.clone())),
                    "alwaysinline nounwind",
                )?);
                out.push_str(&compile_function(
                    module,
                    function,
                    &globals,
                    Some(&inline2),
                    Some((function.name.clone(), inline1)),
                    "alwaysinline nounwind",
                )?);
                out.push_str(&compile_function(
                    module,
                    function,
                    &globals,
                    final_symbol.as_deref(),
                    Some((function.name.clone(), inline2)),
                    body_attrs,
                )?);
            } else if depth == 1 {
                let inline1 = format!("heme.inline1.{}", function.name);
                out.push_str(&compile_function(
                    module,
                    function,
                    &globals,
                    Some(&inline1),
                    Some((function.name.clone(), base_symbol)),
                    "alwaysinline nounwind",
                )?);
                out.push_str(&compile_function(
                    module,
                    function,
                    &globals,
                    final_symbol.as_deref(),
                    Some((function.name.clone(), inline1)),
                    body_attrs,
                )?);
            } else {
                out.push_str(&compile_function(
                    module,
                    function,
                    &globals,
                    final_symbol.as_deref(),
                    scoped.then(|| (function.name.clone(), base_symbol.clone())),
                    body_attrs,
                )?);
            }
        }
    }
    out.push_str("define internal i32 @heme.entry() alwaysinline {\n");
    out.push_str(exit_value);
    out.push_str("\n}\n");
    target.append_runtime(&mut out);
    Ok(reachable::prune(&out))
}

pub fn compile_llvm_ir(module: &ModuleAst) -> Result<String> {
    compile_llvm_ir_for_target(module, LlvmTarget::host())
}

pub fn compile_llvm_ir_for_target(module: &ModuleAst, target: LlvmTarget) -> Result<String> {
    // Deeply nested Heme control flow is compiled recursively. Run that recursion
    // on a dedicated large-stack thread instead of depending on the caller's
    // platform/test-harness stack size.
    std::thread::scope(|scope| {
        let handle = std::thread::Builder::new()
            .name("heme-llvm-compiler".to_string())
            .stack_size(64 * 1024 * 1024)
            .spawn_scoped(scope, || compile_llvm_ir_impl(module, target))
            .map_err(|e| CompileError(format!("failed to spawn LLVM compiler thread: {e}")))?;
        match handle.join() {
            Ok(result) => result,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    })
}

pub fn write_llvm_executable(module: &ModuleAst, output: &Path) -> Result<()> {
    write_llvm_executable_with_objects(module, output, &[] as &[&Path])
}

pub fn write_llvm_executable_with_objects(
    module: &ModuleAst,
    output: &Path,
    objects: &[impl AsRef<Path>],
) -> Result<()> {
    write_llvm_executable_for_target(module, output, objects, LlvmTarget::host())
}

pub fn write_llvm_executable_for_target(
    module: &ModuleAst,
    output: &Path,
    objects: &[impl AsRef<Path>],
    target: LlvmTarget,
) -> Result<()> {
    let ir = compile_llvm_ir_for_target(module, target)?;
    let ir_path = output.with_extension("ll");
    fs::write(&ir_path, &ir)
        .map_err(|e| CompileError(format!("failed to write {}: {e}", ir_path.display())))?;
    let mut flags = vec!["-O3"];
    match target {
        LlvmTarget::LinuxX86_64 | LlvmTarget::LinuxX86_64Libc => {
            if cfg!(target_os = "macos") {
                flags.extend(["--target=x86_64-pc-linux-gnu", "-fuse-ld=lld"]);
            }
            if target == LlvmTarget::LinuxX86_64 {
                flags.extend(["-nostdlib", "-static", "-Wl,-z,noseparate-code"]);
            } else {
                flags.push("-pthread");
            }
        }
        LlvmTarget::MacOsArm64 => flags.extend(["-arch", "arm64"]),
        LlvmTarget::MacOsX86_64 => flags.extend(["-arch", "x86_64"]),
    }
    let runtime = c_runtime(&ir, target);
    let mut link = toolchain_command("clang");
    link.args(&flags);
    if matches!(target, LlvmTarget::MacOsArm64 | LlvmTarget::MacOsX86_64) {
        // The program and the C runtime are independent, so compile them at
        // the same time and optimize each once.
        let program = TempObject(output.with_extension("program.o"));
        let support = TempObject(output.with_extension("runtime.o"));
        let mut compile = toolchain_command("clang");
        compile.args(&flags).args(["-Wno-override-module", "-c"]).arg(&ir_path);
        compile.arg("-o").arg(&program.0);
        let mut compile_runtime = toolchain_command("clang");
        compile_runtime.args(&flags).arg("-c").arg("-o").arg(&support.0);
        let compile = spawn_clang(compile, None)?;
        let compile_runtime = spawn_clang(compile_runtime, Some(&runtime));
        // Wait for both before returning, so no compiler outlives its files.
        let compiled = finish_clang(compile);
        finish_clang(compile_runtime?)?;
        compiled?;
        link.arg("-Wl,-dead_strip").arg(&program.0).arg(&support.0);
        for object in objects {
            link.arg(object.as_ref());
        }
        link.arg("-o").arg(output);
        return finish_clang(spawn_clang(link, None)?);
    }
    link.arg(&ir_path);
    for object in objects {
        link.arg(object.as_ref());
    }
    // Darwin provides libm through libSystem. On hosted Linux it is a
    // separate library and must follow the object files that reference it.
    if target == LlvmTarget::LinuxX86_64Libc {
        link.arg("-lm");
    }
    link.arg("-o").arg(output);
    let runtime = (target == LlvmTarget::LinuxX86_64Libc).then_some(runtime.as_str());
    finish_clang(spawn_clang(link, runtime)?)
}

/// The platform bindings a program refers to, as C source. They are embedded
/// so installed compilers need no checkout.
fn c_runtime(ir: &str, target: LlvmTarget) -> String {
    let mut source = String::new();
    if target != LlvmTarget::LinuxX86_64Libc {
        if ir.contains("@heme_rt_str_find") {
            source.push_str("#define HEME_SEARCH\n");
        }
        source.push_str(include_str!("runtime/macos.c"));
        source.push('\n');
    }
    if ["@heme_rt_async_", "@heme_rt_par_dispatch", "@heme_rt_detect_cpus"]
        .iter()
        .any(|name| ir.contains(name))
    {
        source.push_str(include_str!("runtime/posix_threads.c"));
    }
    source
}

struct TempObject(std::path::PathBuf);

impl Drop for TempObject {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

type Clang = (std::process::Child, std::io::Result<()>);

fn spawn_clang(mut command: Command, source: Option<&str>) -> Result<Clang> {
    use std::io::Write;

    if source.is_some() {
        command.args(["-x", "c", "-"]).stdin(std::process::Stdio::piped());
    }
    let mut child =
        command.spawn().map_err(|e| CompileError(format!("failed to run clang: {e}")))?;
    let sent = match (child.stdin.take(), source) {
        (Some(mut pipe), Some(source)) => pipe.write_all(source.as_bytes()),
        _ => Ok(()),
    };
    Ok((child, sent))
}

fn finish_clang((mut child, sent): Clang) -> Result<()> {
    let status =
        child.wait().map_err(|e| CompileError(format!("failed to wait for clang: {e}")))?;
    sent.map_err(|e| CompileError(format!("failed to send hosted runtime to clang: {e}")))?;
    if !status.success() {
        return err(format!("clang failed with status {status}"));
    }
    Ok(())
}
