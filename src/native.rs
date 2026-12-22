use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::artifact::{
    canonical_slot_capacity, serialize_embedded_metadata, sha256_prefixed, sidecar_manifest_path,
    EmbeddedArtifactMetadata, EmbeddedEnvelopeMeta, EmbeddedFunctionMeta, EMBEDDED_META_SCHEMA,
};
use crate::compiler::{
    Block, CompileError, EnumDecl, Expr, Function, ModuleAst, Signature, Stmt, Type,
    array_element_type, canonical_function, collect_string_literals, enum_map, fold_constant_calls,
    heap_scoped_functions, remove_unreachable_functions, signatures, sys_bytes_result_type,
    sys_pipe_result_type, sys_statx_result_type, sys_wait_result_type, wasm_expr_reads_var,
    affine::{match_affine_i32_step, match_increment_by_one},
};

mod vector;

type Result<T> = std::result::Result<T, CompileError>;

const ARG_REGS: &[&str] = &["rdi", "rsi", "rdx", "rcx", "r8", "r9"];
const ARG_REG_ENUMS: &[Reg] = &[Reg::Rdi, Reg::Rsi, Reg::Rdx, Reg::Rcx, Reg::R8, Reg::R9];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Reg {
    Rax = 0,
    Rcx = 1,
    Rdx = 2,
    Rbx = 3,
    Rsp = 4,
    Rsi = 6,
    Rdi = 7,
    R8 = 8,
    R9 = 9,
    R10 = 10,
    R11 = 11,
    R12 = 12,
    R13 = 13,
    R14 = 14,
    R15 = 15,
}

impl Reg {
    fn low3(self) -> u8 { (self as u8) & 7 }
    fn is_ext(self) -> bool { (self as u8) >= 8 }
}

const TIER1_REGS: &[Reg] = &[Reg::R12, Reg::R13, Reg::R14, Reg::Rbx];
const TIER2_REGS: &[Reg] = &[Reg::R10, Reg::R8, Reg::R9, Reg::Rsi, Reg::Rdi];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AluOp {
    Add,
    Or,
    And,
    Sub,
    Xor,
    Cmp,
    Imul,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShiftOp {
    Shl,
    Shr,
    Sar,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConstVal {
    I32(i32),
    I64(i64),
    Bool(bool),
}

impl ConstVal {
    fn as_i64(self) -> i64 {
        match self {
            ConstVal::I32(v) => v as i64,
            ConstVal::I64(v) => v,
            ConstVal::Bool(b) => if b { 1 } else { 0 },
        }
    }

    fn as_i32_exact(self) -> Option<i32> {
        let v = self.as_i64();
        i32::try_from(v).ok()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BufferSyscallKind {
    Read,
    Getdents64,
    Getrandom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VarLoc {
    Const(ConstVal),
    Reg(Reg),
    Slot(usize),
}

#[derive(Clone, Debug)]
struct VarInfo {
    loc: VarLoc,
    mutable: bool,
    typ: Type,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum CheckedIndex {
    Var(String),
    AddVar(String, String),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum BceCandidate {
    Direct(String),
    Offset(String, String),
}

#[derive(Clone, Debug)]
enum PlanLoc {
    Const(ConstVal),
    Reg(Reg),
    Slot(usize), // var_id key for lazy unique slot allocation
}

struct VarPlan {
    param_locs: Vec<PlanLoc>,
    let_locs: HashMap<usize, PlanLoc>,
    used_callee_saved: Vec<Reg>,
    used_array_clobbered: Vec<Reg>,
}

// The static heap and literal pool fit in 32 bits. Raw pointers and
// sys_memory_str views can point anywhere in the process address space.
// Keep compressed references to other heap objects, including enums.
fn type_width(typ: &Type) -> u32 {
    match crate::compiler::peel_borrow(typ) {
        Type::I64 | Type::F64 | Type::Ptr | Type::Str => 8,
        _ => 4,
    }
}

fn native_layout<'a>(fields: impl Iterator<Item = &'a Type>) -> (Vec<u32>, u32) {
    // Packed x86-64 layout, with a 32-bit length or field count header.
    let mut offset = 4;
    let offsets = fields
        .map(|field| {
            let start = offset;
            offset += type_width(field);
            start
        })
        .collect();
    (offsets, offset)
}

fn record_layout(fields: &[(String, Type)]) -> (Vec<u32>, u32) {
    native_layout(fields.iter().map(|(_, field)| field))
}

fn tuple_layout(items: &[Type]) -> (Vec<u32>, u32) {
    native_layout(items.iter())
}

fn is_wide_type(typ: &Type) -> bool {
    !matches!(crate::compiler::peel_borrow(typ), Type::I32 | Type::F32 | Type::Bool | Type::Unit)
}

fn rex_byte(w: bool, r: bool, x: bool, b: bool) -> u8 {
    0x40 | ((w as u8) << 3) | ((r as u8) << 2) | ((x as u8) << 1) | (b as u8)
}

fn modrm(mod_bits: u8, reg: u8, rm: u8) -> u8 {
    ((mod_bits & 3) << 6) | ((reg & 7) << 3) | (rm & 7)
}

fn sib(scale_bits: u8, index: u8, base: u8) -> u8 {
    ((scale_bits & 3) << 6) | ((index & 7) << 3) | (base & 7)
}

fn i32bytes(value: i32) -> [u8; 4] { value.to_le_bytes() }

fn err<T>(message: impl Into<String>) -> Result<T> { Err(CompileError(message.into())) }

fn pop_reg(reg: &str) -> &'static [u8] {
    match reg {
        "rdi" => b"\x5f",
        "rsi" => b"\x5e",
        "rdx" => b"\x5a",
        "rcx" => b"\x59",
        "r8" => b"\x41\x58",
        "r9" => b"\x41\x59",
        _ => unreachable!(),
    }
}

fn setcc(op: &str) -> u8 {
    match op {
        "==" => 0x94,
        "!=" => 0x95,
        "<" => 0x9c,
        "<=" => 0x9e,
        ">" => 0x9f,
        ">=" => 0x9d,
        _ => unreachable!(),
    }
}

fn eval_const_expr(expr: &Expr, const_scopes: &[HashMap<String, Option<ConstVal>>]) -> Option<ConstVal> {
    match expr {
        Expr::IntLit(v) => Some(ConstVal::I32(*v)),
        Expr::I64Lit(v) => Some(ConstVal::I64(*v)),
        Expr::BoolLit(b) => Some(ConstVal::Bool(*b)),
        Expr::Var(name) => {
            for scope in const_scopes.iter().rev() {
                if let Some(entry) = scope.get(name) {
                    return *entry;
                }
            }
            None
        }
        Expr::Call(name, args) if args.len() == 1 && (name == "i64" || name == "i32") => {
            let v = eval_const_expr(&args[0], const_scopes)?;
            if name == "i64" {
                match v {
                    ConstVal::I32(x) => Some(ConstVal::I64(x as i64)),
                    ConstVal::I64(x) => Some(ConstVal::I64(x)),
                    ConstVal::Bool(_) => None,
                }
            } else {
                match v {
                    ConstVal::I32(x) => Some(ConstVal::I32(x)),
                    ConstVal::I64(x) => Some(ConstVal::I32(x as i32)),
                    ConstVal::Bool(_) => None,
                }
            }
        }
        Expr::Unary(op, inner) => {
            let v = eval_const_expr(inner, const_scopes)?;
            match (op.as_str(), v) {
                ("-", ConstVal::I32(x)) => Some(ConstVal::I32(x.wrapping_neg())),
                ("-", ConstVal::I64(x)) => Some(ConstVal::I64(x.wrapping_neg())),
                ("!", ConstVal::Bool(b)) => Some(ConstVal::Bool(!b)),
                _ => None,
            }
        }
        Expr::Binary(op, left, right) => {
            let l = eval_const_expr(left, const_scopes)?;
            let r = eval_const_expr(right, const_scopes)?;
            match (l, r) {
                (ConstVal::I32(a), ConstVal::I32(b)) => Some(match op.as_str() {
                    "+" => ConstVal::I32(a.wrapping_add(b)),
                    "-" => ConstVal::I32(a.wrapping_sub(b)),
                    "*" => ConstVal::I32(a.wrapping_mul(b)),
                    "&" => ConstVal::I32(a & b),
                    "|" => ConstVal::I32(a | b),
                    "^" => ConstVal::I32(a ^ b),
                    "<<" => ConstVal::I32(a.wrapping_shl(b as u32)),
                    ">>" => ConstVal::I32(a.wrapping_shr(b as u32)),
                    ">>>" => ConstVal::I32((a as u32).wrapping_shr(b as u32) as i32),
                    "==" => ConstVal::Bool(a == b),
                    "!=" => ConstVal::Bool(a != b),
                    "<" => ConstVal::Bool(a < b),
                    "<=" => ConstVal::Bool(a <= b),
                    ">" => ConstVal::Bool(a > b),
                    ">=" => ConstVal::Bool(a >= b),
                    _ => return None,
                }),
                (ConstVal::I64(a), ConstVal::I64(b)) => Some(match op.as_str() {
                    "+" => ConstVal::I64(a.wrapping_add(b)),
                    "-" => ConstVal::I64(a.wrapping_sub(b)),
                    "*" => ConstVal::I64(a.wrapping_mul(b)),
                    "&" => ConstVal::I64(a & b),
                    "|" => ConstVal::I64(a | b),
                    "^" => ConstVal::I64(a ^ b),
                    "<<" => ConstVal::I64(a.wrapping_shl(b as u32)),
                    ">>" => ConstVal::I64(a.wrapping_shr(b as u32)),
                    ">>>" => ConstVal::I64((a as u64).wrapping_shr(b as u32) as i64),
                    "==" => ConstVal::Bool(a == b),
                    "!=" => ConstVal::Bool(a != b),
                    "<" => ConstVal::Bool(a < b),
                    "<=" => ConstVal::Bool(a <= b),
                    ">" => ConstVal::Bool(a > b),
                    ">=" => ConstVal::Bool(a >= b),
                    _ => return None,
                }),
                (ConstVal::Bool(a), ConstVal::Bool(b)) => Some(match op.as_str() {
                    "&&" => ConstVal::Bool(a && b),
                    "||" => ConstVal::Bool(a || b),
                    "==" => ConstVal::Bool(a == b),
                    "!=" => ConstVal::Bool(a != b),
                    _ => return None,
                }),
                _ => None,
            }
        }
        _ => None,
    }
}

fn expr_clobbers_caller_saved(expr: &Expr) -> bool {
    match expr {
        Expr::Unary(_, inner) => expr_clobbers_caller_saved(inner),
        Expr::Binary(op, left, right) => {
            // String == / != uses r8; conservatively treat any ==/!= as safe unless string,
            // or check conservatively: wait, string_eq uses r8, so check if either side could be str
            // by checking StringLit/concat/substring/arg/byte_string/bytepack or any Call.
            let _ = op;
            expr_clobbers_caller_saved(left) || expr_clobbers_caller_saved(right)
        }
        Expr::Call(name, args) => {
            let safe_builtin = matches!(name.as_str(), "i32" | "i64" | "len" | "array" | "arg_count" | "byte_string" | "tuple");
            !safe_builtin || args.iter().any(expr_clobbers_caller_saved)
        }
        Expr::If(cond, then_block, else_block) => {
            expr_clobbers_caller_saved(cond) || block_clobbers_caller_saved(then_block) || block_clobbers_caller_saved(else_block)
        }
        Expr::ArrayLit(items) => items.iter().any(expr_clobbers_caller_saved),
        Expr::Index(target, index) => expr_clobbers_caller_saved(target) || expr_clobbers_caller_saved(index),
        Expr::TupleIndex(target, _) | Expr::Field(target, _) | Expr::Borrow { target, .. } => expr_clobbers_caller_saved(target),
        Expr::RecordLit(fields) => fields.iter().any(|(_, v)| expr_clobbers_caller_saved(v)),
        Expr::EnumConstruct { payload, .. } => payload.as_ref().map(|v| expr_clobbers_caller_saved(v)).unwrap_or(false),
        Expr::Match(scrutinee, arms) => {
            expr_clobbers_caller_saved(scrutinee) || arms.iter().any(|a| block_clobbers_caller_saved(&a.body))
        }
        Expr::ParMap { .. } => true,
        _ => false,
    }
}

fn block_clobbers_caller_saved(block: &Block) -> bool {
    block.iter().any(|stmt| match stmt {
        Stmt::Let { expr, .. } | Stmt::Assign { expr, .. } | Stmt::Return(expr) | Stmt::ExprStmt(expr) | Stmt::FinalExpr(expr) => {
            expr_clobbers_caller_saved(expr)
        }
        Stmt::IndexAssign { array, index, expr } => {
            expr_clobbers_caller_saved(array) || expr_clobbers_caller_saved(index) || expr_clobbers_caller_saved(expr)
        }
        Stmt::While { cond, body } => expr_clobbers_caller_saved(cond) || block_clobbers_caller_saved(body),
        Stmt::Break | Stmt::Continue => false,
    })
}

fn block_has_str_eq_candidate(block: &Block) -> bool {
    fn expr_has(expr: &Expr) -> bool {
        match expr {
            Expr::Unary(_, inner) => expr_has(inner),
            Expr::Binary(op, l, r) => {
                (matches!(op.as_str(), "==" | "!=") && (matches!(l.as_ref(), Expr::StringLit(_)) || matches!(r.as_ref(), Expr::StringLit(_))))
                    || expr_has(l) || expr_has(r)
            }
            Expr::Call(_, args) => args.iter().any(expr_has),
            Expr::If(c, t, e) => expr_has(c) || block_has_str_eq_candidate(t) || block_has_str_eq_candidate(e),
            Expr::ArrayLit(items) => items.iter().any(expr_has),
            Expr::Index(a, i) => expr_has(a) || expr_has(i),
            Expr::TupleIndex(t, _) | Expr::Field(t, _) | Expr::Borrow { target: t, .. } => expr_has(t),
            Expr::RecordLit(fs) => fs.iter().any(|(_, v)| expr_has(v)),
            Expr::EnumConstruct { payload, .. } => payload.as_ref().map(|v| expr_has(v)).unwrap_or(false),
            Expr::Match(s, arms) => expr_has(s) || arms.iter().any(|a| block_has_str_eq_candidate(&a.body)),
            _ => false,
        }
    }
    block.iter().any(|stmt| match stmt {
        Stmt::Let { expr, .. } | Stmt::Assign { expr, .. } | Stmt::Return(expr) | Stmt::ExprStmt(expr) | Stmt::FinalExpr(expr) => expr_has(expr),
        Stmt::IndexAssign { array, index, expr } => expr_has(array) || expr_has(index) || expr_has(expr),
        Stmt::While { cond, body } => expr_has(cond) || block_has_str_eq_candidate(body),
        Stmt::Break | Stmt::Continue => false,
    })
}

fn expr_is_pure_no_assign(expr: &Expr) -> bool {
    match expr {
        Expr::IntLit(_)
        | Expr::I64Lit(_)
        | Expr::F32Lit(_)
        | Expr::F64Lit(_)
        | Expr::BoolLit(_)
        | Expr::StringLit(_)
        | Expr::Var(_) => true,
        Expr::Unary(_, inner) => expr_is_pure_no_assign(inner),
        Expr::Binary(_, l, r) => expr_is_pure_no_assign(l) && expr_is_pure_no_assign(r),
        Expr::Index(a, i) => expr_is_pure_no_assign(a) && expr_is_pure_no_assign(i),
        Expr::TupleIndex(t, _) | Expr::Field(t, _) | Expr::Borrow { target: t, .. } => expr_is_pure_no_assign(t),
        Expr::Call(name, args) => {
            matches!(name.as_str(), "i32" | "i64" | "len") && args.iter().all(expr_is_pure_no_assign)
        }
        _ => false,
    }
}

struct VarAnalysisEntry {
    def_pos: usize,
    last_use_pos: usize,
    weight: u64,
    is_param: Option<usize>,
    let_ptr: Option<usize>,
}

fn analyze_function_vars(f: &Function, frameless: bool) -> VarPlan {
    if frameless {
        let mut param_locs = Vec::new();
        if !f.params.is_empty() {
            param_locs.push(PlanLoc::Reg(Reg::R12));
        }
        return VarPlan {
            param_locs,
            let_locs: HashMap::new(),
            used_callee_saved: if f.params.is_empty() { Vec::new() } else { vec![Reg::R12] },
            used_array_clobbered: Vec::new(),
        };
    }

    let can_use_tier2 = !block_clobbers_caller_saved(&f.body) && !block_has_str_eq_candidate(&f.body);
    // A self-recursive function's parameters are usually hot even when the
    // static loop depth is zero (for example divide-and-conquer or nested
    // recursive calls). Do not apply the cold-function callee-save heuristic
    // that would spill all non-primary parameters in exactly those functions.
    let recursive_hot = block_contains_call(&f.body, &f.name);
    let mut vars: Vec<VarAnalysisEntry> = Vec::new();
    let mut let_consts: HashMap<usize, ConstVal> = HashMap::new();
    let mut id_scopes: Vec<HashMap<String, Option<usize>>> = vec![HashMap::new()];
    let mut const_scopes: Vec<HashMap<String, Option<ConstVal>>> = vec![HashMap::new()];
    // All parameters arrive together. Even an unused parameter participates
    // in the prologue moves and must not overwrite another incoming value.
    for (idx, param) in f.params.iter().enumerate() {
        let id = vars.len();
        vars.push(VarAnalysisEntry {
            def_pos: 0,
            last_use_pos: 0,
            weight: 1,
            is_param: Some(idx),
            let_ptr: None,
        });
        id_scopes[0].insert(param.name.clone(), Some(id));
        const_scopes[0].insert(param.name.clone(), None);
    }
    let mut pos = 1;

    fn loop_weight(depth: u32) -> u64 {
        match depth {
            0 => 1,
            1 => 10,
            2 => 100,
            3 => 1_000,
            _ => 10_000,
        }
    }

    fn record_use(
        name: &str,
        pos: usize,
        weight: u64,
        id_scopes: &[HashMap<String, Option<usize>>],
        vars: &mut [VarAnalysisEntry],
    ) {
        for scope in id_scopes.iter().rev() {
            if let Some(entry) = scope.get(name) {
                if let Some(id) = *entry {
                    if pos > vars[id].last_use_pos {
                        vars[id].last_use_pos = pos;
                    }
                    vars[id].weight = vars[id].weight.saturating_add(weight);
                }
                return;
            }
        }
    }

    fn visit_expr(
        expr: &Expr,
        depth: u32,
        pos: &mut usize,
        id_scopes: &mut Vec<HashMap<String, Option<usize>>>,
        const_scopes: &mut Vec<HashMap<String, Option<ConstVal>>>,
        vars: &mut Vec<VarAnalysisEntry>,
        let_consts: &mut HashMap<usize, ConstVal>,
    ) {
        let w = loop_weight(depth);
        match expr {
            Expr::Var(name) => record_use(name, *pos, w, id_scopes, vars),
            Expr::Unary(_, inner) => visit_expr(inner, depth, pos, id_scopes, const_scopes, vars, let_consts),
            Expr::Binary(_, l, r) => {
                visit_expr(l, depth, pos, id_scopes, const_scopes, vars, let_consts);
                visit_expr(r, depth, pos, id_scopes, const_scopes, vars, let_consts);
            }
            Expr::Call(_, args) | Expr::ArrayLit(args) => {
                for a in args {
                    visit_expr(a, depth, pos, id_scopes, const_scopes, vars, let_consts);
                }
            }
            Expr::Index(a, i) => {
                visit_expr(a, depth, pos, id_scopes, const_scopes, vars, let_consts);
                visit_expr(i, depth, pos, id_scopes, const_scopes, vars, let_consts);
            }
            Expr::TupleIndex(t, _) | Expr::Field(t, _) | Expr::Borrow { target: t, .. } => {
                visit_expr(t, depth, pos, id_scopes, const_scopes, vars, let_consts);
            }
            Expr::RecordLit(fields) => {
                for (_, v) in fields {
                    visit_expr(v, depth, pos, id_scopes, const_scopes, vars, let_consts);
                }
            }
            Expr::EnumConstruct { payload, .. } => {
                if let Some(v) = payload {
                    visit_expr(v, depth, pos, id_scopes, const_scopes, vars, let_consts);
                }
            }
            Expr::If(cond, then_block, else_block) => {
                visit_expr(cond, depth, pos, id_scopes, const_scopes, vars, let_consts);
                *pos += 1;
                visit_block(then_block, depth, pos, id_scopes, const_scopes, vars, let_consts);
                visit_block(else_block, depth, pos, id_scopes, const_scopes, vars, let_consts);
            }
            Expr::Match(scrutinee, arms) => {
                visit_expr(scrutinee, depth, pos, id_scopes, const_scopes, vars, let_consts);
                *pos += 1;
                for arm in arms {
                    id_scopes.push(HashMap::new());
                    const_scopes.push(HashMap::new());
                    if let Some(binding) = &arm.binding {
                        id_scopes.last_mut().unwrap().insert(binding.clone(), None);
                        const_scopes.last_mut().unwrap().insert(binding.clone(), None);
                    }
                    visit_block(&arm.body, depth, pos, id_scopes, const_scopes, vars, let_consts);
                    id_scopes.pop();
                    const_scopes.pop();
                }
            }
            Expr::IntLit(_) | Expr::I64Lit(_) | Expr::F32Lit(_) | Expr::F64Lit(_) | Expr::BoolLit(_) | Expr::StringLit(_) => {}
            Expr::ParMap { var, start, end, body } => {
                visit_expr(start, depth, pos, id_scopes, const_scopes, vars, let_consts);
                visit_expr(end, depth, pos, id_scopes, const_scopes, vars, let_consts);
                *pos += 1;
                let loop_start_pos = *pos;
                id_scopes.push(HashMap::new());
                const_scopes.push(HashMap::new());
                id_scopes.last_mut().unwrap().insert(var.clone(), None);
                const_scopes.last_mut().unwrap().insert(var.clone(), None);
                visit_block(body, depth + 1, pos, id_scopes, const_scopes, vars, let_consts);
                id_scopes.pop();
                const_scopes.pop();
                let loop_end_pos = *pos;
                for v in vars.iter_mut() {
                    if v.def_pos < loop_start_pos
                        && v.last_use_pos >= loop_start_pos
                        && v.last_use_pos < loop_end_pos
                    {
                        v.last_use_pos = loop_end_pos;
                    }
                }
                *pos += 1;
            }
        }
    }

    fn visit_block(
        block: &Block,
        depth: u32,
        pos: &mut usize,
        id_scopes: &mut Vec<HashMap<String, Option<usize>>>,
        const_scopes: &mut Vec<HashMap<String, Option<ConstVal>>>,
        vars: &mut Vec<VarAnalysisEntry>,
        let_consts: &mut HashMap<usize, ConstVal>,
    ) {
        id_scopes.push(HashMap::new());
        const_scopes.push(HashMap::new());
        let w = loop_weight(depth);
        for stmt in block {
            match stmt {
                Stmt::Let { name, expr, mutable, .. } => {
                    let stmt_ptr = stmt as *const Stmt as usize;
                    if !mutable {
                        if let Some(c) = eval_const_expr(expr, const_scopes) {
                            let_consts.insert(stmt_ptr, c);
                            id_scopes.last_mut().unwrap().insert(name.clone(), None);
                            const_scopes.last_mut().unwrap().insert(name.clone(), Some(c));
                            *pos += 1;
                            continue;
                        }
                    }
                    visit_expr(expr, depth, pos, id_scopes, const_scopes, vars, let_consts);
                    *pos += 1;
                    let id = vars.len();
                    vars.push(VarAnalysisEntry {
                        def_pos: *pos,
                        last_use_pos: *pos,
                        weight: w,
                        is_param: None,
                        let_ptr: Some(stmt_ptr),
                    });
                    id_scopes.last_mut().unwrap().insert(name.clone(), Some(id));
                    const_scopes.last_mut().unwrap().insert(name.clone(), None);
                }
                Stmt::Assign { name, expr } => {
                    visit_expr(expr, depth, pos, id_scopes, const_scopes, vars, let_consts);
                    *pos += 1;
                    record_use(name, *pos, w, id_scopes, vars);
                }
                Stmt::Return(expr) | Stmt::ExprStmt(expr) | Stmt::FinalExpr(expr) => {
                    visit_expr(expr, depth, pos, id_scopes, const_scopes, vars, let_consts);
                    *pos += 1;
                }
                Stmt::IndexAssign { array, index, expr } => {
                    visit_expr(array, depth, pos, id_scopes, const_scopes, vars, let_consts);
                    visit_expr(index, depth, pos, id_scopes, const_scopes, vars, let_consts);
                    visit_expr(expr, depth, pos, id_scopes, const_scopes, vars, let_consts);
                    *pos += 1;
                }
                Stmt::While { cond, body } => {
                    // The preceding let ends at *pos. Give the loop header
                    // its own position so that a value defined immediately
                    // before the loop and read inside it stays live across
                    // the backedge, including a continue in a nested branch.
                    *pos += 1;
                    let loop_start_pos = *pos;
                    visit_expr(cond, depth + 1, pos, id_scopes, const_scopes, vars, let_consts);
                    *pos += 1;
                    visit_block(body, depth + 1, pos, id_scopes, const_scopes, vars, let_consts);
                    let loop_end_pos = *pos;
                    // Any variable defined before this loop and used inside it must remain live through loop_end_pos.
                    for v in vars.iter_mut() {
                        if v.def_pos < loop_start_pos && v.last_use_pos >= loop_start_pos && v.last_use_pos < loop_end_pos {
                            v.last_use_pos = loop_end_pos;
                        }
                    }
                    *pos += 1;
                }
                Stmt::Break | Stmt::Continue => {
                    *pos += 1;
                }
            }
        }
        id_scopes.pop();
        const_scopes.pop();
    }

    visit_block(&f.body, 0, &mut pos, &mut id_scopes, &mut const_scopes, &mut vars, &mut let_consts);

    let mut pool: Vec<Reg> = Vec::new();
    if can_use_tier2 {
        pool.extend_from_slice(TIER2_REGS);
    }
    pool.extend_from_slice(TIER1_REGS);

    let mut order: Vec<usize> = (0..vars.len()).collect();
    order.sort_by(|&a, &b| {
        vars[b].weight.cmp(&vars[a].weight)
            .then_with(|| vars[a].def_pos.cmp(&vars[b].def_pos))
    });

    let mut reg_intervals: HashMap<Reg, Vec<(usize, usize)>> = HashMap::new();
    let mut assigned: Vec<PlanLoc> = (0..vars.len()).map(PlanLoc::Slot).collect();
    let mut used_callee_saved_set: HashSet<Reg> = HashSet::new();
    let mut used_array_clobbered_set: HashSet<Reg> = HashSet::new();

    for id in order {
        let start = vars[id].def_pos;
        let end = vars[id].last_use_pos;
        // In functions with calls, saving/restoring a callee-saved register in prologue/epilogue
        // only pays off for loop-hot variables or the primary parameter.
        if !can_use_tier2 && !recursive_hot && vars[id].weight < 10 && vars[id].is_param != Some(0) {
            continue;
        }
        for &reg in &pool {
            let intervals = reg_intervals.entry(reg).or_default();
            let overlaps = intervals.iter().any(|&(s, e)| start <= e && s <= end);
            if !overlaps {
                intervals.push((start, end));
                assigned[id] = PlanLoc::Reg(reg);
                if TIER1_REGS.contains(&reg) {
                    used_callee_saved_set.insert(reg);
                }
                if matches!(reg, Reg::R8 | Reg::R9 | Reg::R10) {
                    used_array_clobbered_set.insert(reg);
                }
                break;
            }
        }
    }

    let mut param_locs = vec![PlanLoc::Slot(0); f.params.len()];
    let mut let_locs: HashMap<usize, PlanLoc> = HashMap::new();
    for (stmt_ptr, c) in let_consts {
        let_locs.insert(stmt_ptr, PlanLoc::Const(c));
    }
    for (id, v) in vars.iter().enumerate() {
        if let Some(pidx) = v.is_param {
            param_locs[pidx] = assigned[id].clone();
        }
        if let Some(lptr) = v.let_ptr {
            let_locs.insert(lptr, assigned[id].clone());
        }
    }

    let used_callee_saved = TIER1_REGS.iter().copied().filter(|r| used_callee_saved_set.contains(r)).collect();
    let used_array_clobbered = [Reg::R8, Reg::R9, Reg::R10].iter().copied().filter(|r| used_array_clobbered_set.contains(r)).collect();

    VarPlan {
        param_locs,
        let_locs,
        used_callee_saved,
        used_array_clobbered,
    }
}

#[test]
fn incoming_parameters_have_distinct_registers_even_if_unused() {
    let module = crate::compiler::parse(
        "fn plus(lo: i32, hi: i32, seed: i32, unused: i32, b: i32) -> i32 {
            let mut i = lo;
            let mut x = seed;
            while i < hi { x += b; i += 1; }
            x ^ i
        }",
    ).unwrap();
    let plan = analyze_function_vars(&module.functions[0], false);
    let mut incoming = HashSet::new();
    for loc in plan.param_locs {
        if let PlanLoc::Reg(reg) = loc {
            assert!(incoming.insert(reg), "duplicate parameter destination {reg:?}");
        }
    }
}

struct LoopContext {
    continue_target: Option<usize>,
    continue_patches: Vec<usize>,
    break_patches: Vec<usize>,
}

struct FunctionEmitter<'a> {
    f: &'a Function,
    signatures: &'a HashMap<String, Signature>,
    enums: &'a HashMap<String, EnumDecl>,
    buf: Vec<u8>,
    scopes: Vec<HashMap<String, VarInfo>>,
    next_slot: usize,
    var_slots: HashMap<usize, usize>,
    plan: VarPlan,
    call_patches: Vec<(usize, String)>,
    string_patches: Vec<(usize, String)>,
    frame_patch_pos: usize,
    saved_callee_slots: Vec<(Reg, usize)>,
    frameless: bool,
    heap_scoped: bool,
    heap_mark_slot: Option<usize>,
    loop_contexts: Vec<LoopContext>,
    temp_counter: usize,
    checked_bounds: HashSet<(String, CheckedIndex)>,
    unchecked_loop_bounds: Vec<(String, BceCandidate)>,
    proven_index_exprs: HashSet<usize>,
    inline_body: Option<&'a Expr>,
    inline_depth_remaining: usize,
    inline_free_slots: Vec<usize>,
    parameter_entry: usize,
}

fn inline_scalar_type(typ: &Type) -> bool {
    matches!(typ, Type::I32 | Type::I64 | Type::Bool)
}

fn simple_inline_block<'x>(block: &'x Block, fn_name: &str) -> Option<&'x Expr> {
    let expr = single_final_expr(block)?;
    simple_inline_expr(expr, fn_name).then_some(expr)
}

fn simple_inline_expr(expr: &Expr, fn_name: &str) -> bool {
    match expr {
        Expr::IntLit(_) | Expr::I64Lit(_) | Expr::F32Lit(_) | Expr::F64Lit(_) | Expr::BoolLit(_) | Expr::Var(_) => {
            true
        }
        Expr::Unary(_, inner) => simple_inline_expr(inner, fn_name),
        Expr::Binary(_, left, right) => simple_inline_expr(left, fn_name) && simple_inline_expr(right, fn_name),
        Expr::Call(name, args) => name == fn_name && args.iter().all(|arg| simple_inline_expr(arg, fn_name)),
        Expr::If(cond, then_block, else_block) => {
            simple_inline_expr(cond, fn_name)
                && simple_inline_block(then_block, fn_name).is_some()
                && simple_inline_block(else_block, fn_name).is_some()
        }
        _ => false,
    }
}

#[derive(Default)]
struct InlineRecursionStats {
    nodes: usize,
    non_tail_self_calls: usize,
}

fn scan_inline_expr(expr: &Expr, fn_name: &str, arity: usize, in_tail: bool, stats: &mut InlineRecursionStats) {
    stats.nodes += 1;
    match expr {
        Expr::IntLit(_) | Expr::I64Lit(_) | Expr::F32Lit(_) | Expr::F64Lit(_) | Expr::BoolLit(_) | Expr::Var(_) => {}
        Expr::Unary(_, inner) => scan_inline_expr(inner, fn_name, arity, false, stats),
        Expr::Binary(_, left, right) => {
            scan_inline_expr(left, fn_name, arity, false, stats);
            scan_inline_expr(right, fn_name, arity, false, stats);
        }
        Expr::Call(name, args) => {
            let is_tail_self = in_tail && name == fn_name && args.len() == arity;
            if name == fn_name && !is_tail_self {
                stats.non_tail_self_calls += 1;
            }
            for arg in args {
                scan_inline_expr(arg, fn_name, arity, false, stats);
            }
        }
        Expr::If(cond, then_block, else_block) => {
            scan_inline_expr(cond, fn_name, arity, false, stats);
            scan_inline_block(then_block, fn_name, arity, in_tail, stats);
            scan_inline_block(else_block, fn_name, arity, in_tail, stats);
        }
        _ => {}
    }
}

fn scan_inline_block(block: &Block, fn_name: &str, arity: usize, in_tail: bool, stats: &mut InlineRecursionStats) {
    for stmt in block {
        match stmt {
            Stmt::FinalExpr(expr) => scan_inline_expr(expr, fn_name, arity, in_tail, stats),
            Stmt::Return(expr) => scan_inline_expr(expr, fn_name, arity, true, stats),
            _ => {}
        }
    }
}

// Small expression-only scalar recurrences are profitable to inline one or two
// recursive levels in the direct backend. The conservative shape keeps argument
// substitution capture-free and avoids memory/control-flow constructs whose
// evaluation or heap lifetimes would be harder to preserve exactly.
fn recursive_inline_candidate<'x>(f: &'x Function) -> Option<(&'x Expr, usize)> {
    if f.name == "main"
        || !f.effects.is_empty()
        || !inline_scalar_type(&f.return_type)
        || f.params.iter().any(|param| !inline_scalar_type(&param.typ))
    {
        return None;
    }
    let body = single_final_expr(&f.body)?;
    if !simple_inline_expr(body, &f.name) {
        return None;
    }
    let mut stats = InlineRecursionStats::default();
    scan_inline_block(&f.body, &f.name, f.params.len(), true, &mut stats);
    if stats.non_tail_self_calls == 0 {
        return None;
    }
    let depth = if stats.nodes <= 30 && stats.non_tail_self_calls <= 3 {
        2
    } else if stats.nodes <= 45 && stats.non_tail_self_calls <= 4 {
        1
    } else {
        0
    };
    (depth > 0).then_some((body, depth))
}

#[derive(Clone)]
struct LinearRecursionShape {
    cond: Expr,
    base: Expr,
    first_step: Expr,
    second_step: Expr,
}

fn expr_contains_call(expr: &Expr, name: &str) -> bool {
    match expr {
        Expr::Unary(_, inner) => expr_contains_call(inner, name),
        Expr::Binary(_, left, right) => expr_contains_call(left, name) || expr_contains_call(right, name),
        Expr::Call(call_name, args) => call_name == name || args.iter().any(|arg| expr_contains_call(arg, name)),
        Expr::If(cond, then_block, else_block) => expr_contains_call(cond, name) || block_contains_call(then_block, name) || block_contains_call(else_block, name),
        Expr::ArrayLit(items) => items.iter().any(|item| expr_contains_call(item, name)),
        Expr::Index(target, index) => expr_contains_call(target, name) || expr_contains_call(index, name),
        Expr::TupleIndex(target, _) => expr_contains_call(target, name),
        Expr::RecordLit(fields) => fields.iter().any(|(_, value)| expr_contains_call(value, name)),
        Expr::Field(target, _) => expr_contains_call(target, name),
        Expr::EnumConstruct { payload, .. } => payload.as_ref().map(|value| expr_contains_call(value, name)).unwrap_or(false),
        Expr::Match(scrutinee, arms) => expr_contains_call(scrutinee, name) || arms.iter().any(|arm| block_contains_call(&arm.body, name)),
        Expr::Borrow { target, .. } => expr_contains_call(target, name),
        Expr::ParMap { start, end, body, .. } => {
            expr_contains_call(start, name) || expr_contains_call(end, name) || block_contains_call(body, name)
        }
        _ => false,
    }
}

fn block_contains_call(block: &Block, name: &str) -> bool {
    block.iter().any(|stmt| match stmt {
        Stmt::Let { expr, .. } | Stmt::Assign { expr, .. } | Stmt::Return(expr) | Stmt::ExprStmt(expr) | Stmt::FinalExpr(expr) => expr_contains_call(expr, name),
        Stmt::IndexAssign { array, index, expr } => expr_contains_call(array, name) || expr_contains_call(index, name) || expr_contains_call(expr, name),
        Stmt::While { cond, body } => expr_contains_call(cond, name) || block_contains_call(body, name),
        Stmt::Break | Stmt::Continue => false,
    })
}

fn single_final_expr(block: &Block) -> Option<&Expr> {
    if block.len() == 1 {
        if let Stmt::FinalExpr(expr) = &block[0] { return Some(expr); }
    }
    None
}

fn self_call_step<'x>(expr: &'x Expr, name: &str) -> Option<&'x Expr> {
    if let Expr::Call(call_name, args) = expr {
        if call_name == name && args.len() == 1 { return Some(&args[0]); }
    }
    None
}

fn linear_recursion_shape(f: &Function) -> Option<LinearRecursionShape> {
    if f.params.len() != 1 || f.params[0].typ != Type::I32 || f.return_type != Type::I32 || !f.effects.is_empty() { return None; }
    let body_expr = single_final_expr(&f.body)?;
    let Expr::If(cond, then_block, else_block) = body_expr else { return None; };
    let base = single_final_expr(then_block)?;
    let else_expr = single_final_expr(else_block)?;
    let Expr::Binary(op, left, right) = else_expr else { return None; };
    if op != "+" { return None; }
    let first_step = self_call_step(left, &f.name)?;
    let second_step = self_call_step(right, &f.name)?;
    if expr_contains_call(cond, &f.name)
        || expr_contains_call(base, &f.name)
        || expr_contains_call(first_step, &f.name)
        || expr_contains_call(second_step, &f.name)
    {
        return None;
    }
    if ![cond.as_ref(), base, first_step, second_step]
        .into_iter()
        .all(expr_is_frameless)
    {
        return None;
    }
    Some(LinearRecursionShape {
        cond: cond.as_ref().clone(),
        base: base.clone(),
        first_step: first_step.clone(),
        second_step: second_step.clone(),
    })
}

/// An operand is evaluated while temporaries are on the stack. Without a
/// frame pointer, a return inside it could not find the return address.
fn operand_is_frameless(expr: &Expr) -> bool {
    fn returns(block: &Block) -> bool {
        block.iter().any(|stmt| match stmt {
            Stmt::Return(_) => true,
            Stmt::Let { expr, .. } | Stmt::Assign { expr, .. } | Stmt::ExprStmt(expr) | Stmt::FinalExpr(expr) => {
                matches!(expr, Expr::If(_, yes, no) if returns(yes) || returns(no))
            }
            Stmt::While { body, .. } => returns(body),
            Stmt::IndexAssign { .. } | Stmt::Break | Stmt::Continue => false,
        })
    }
    expr_is_frameless(expr) && !matches!(expr, Expr::If(_, yes, no) if returns(yes) || returns(no))
}

fn expr_is_frameless(expr: &Expr) -> bool {
    match expr {
        Expr::Unary(_, inner) => operand_is_frameless(inner),
        Expr::Binary(_, left, right) => operand_is_frameless(left) && operand_is_frameless(right),
        Expr::Call(_, args) => args.len() <= ARG_REGS.len() && args.iter().all(operand_is_frameless),
        Expr::If(cond, then_block, else_block) => expr_is_frameless(cond) && block_is_frameless(then_block) && block_is_frameless(else_block),
        Expr::ArrayLit(items) => items.iter().all(operand_is_frameless),
        Expr::Index(target, index) => operand_is_frameless(target) && operand_is_frameless(index),
        Expr::TupleIndex(target, _) => expr_is_frameless(target),
        Expr::RecordLit(fields) => fields.iter().all(|(_, value)| operand_is_frameless(value)),
        Expr::Field(target, _) => expr_is_frameless(target),
        Expr::EnumConstruct { payload, .. } => payload.as_ref().map(|value| operand_is_frameless(value)).unwrap_or(true),
        Expr::Match(_, _) => false,
        Expr::ParMap { .. } => false,
        Expr::Borrow { target, .. } => expr_is_frameless(target),
        _ => true,
    }
}

fn block_is_frameless(block: &Block) -> bool {
    block.iter().all(|stmt| match stmt {
        Stmt::Let { .. } => false,
        Stmt::Assign { expr, .. } | Stmt::Return(expr) | Stmt::ExprStmt(expr) | Stmt::FinalExpr(expr) => expr_is_frameless(expr),
        Stmt::IndexAssign { array, index, expr } => expr_is_frameless(array) && expr_is_frameless(index) && expr_is_frameless(expr),
        Stmt::While { cond, body } => expr_is_frameless(cond) && block_is_frameless(body),
        Stmt::Break | Stmt::Continue => true,
    })
}

fn function_can_be_frameless(f: &Function) -> bool {
    f.params.len() <= 1 && block_is_frameless(&f.body)
}

fn native_match_accumulate_step<'x>(expr: &'x Expr, var: &str) -> Option<(AluOp, &'x Expr)> {
    let Expr::Binary(op, left, right) = expr else {
        return None;
    };
    let alu = match op.as_str() {
        "+" => AluOp::Add,
        "^" => AluOp::Xor,
        _ => return None,
    };
    if matches!(left.as_ref(), Expr::Var(name) if name == var)
        && !matches!(right.as_ref(), Expr::Var(name) if name == var)
    {
        return Some((alu, right));
    }
    if matches!(right.as_ref(), Expr::Var(name) if name == var)
        && !matches!(left.as_ref(), Expr::Var(name) if name == var)
    {
        return Some((alu, left));
    }
    None
}

impl<'a> FunctionEmitter<'a> {
    fn new(
        f: &'a Function,
        signatures: &'a HashMap<String, Signature>,
        enums: &'a HashMap<String, EnumDecl>,
        heap_scoped: bool,
    ) -> Self {
        let inline_candidate = if heap_scoped { None } else { recursive_inline_candidate(f) };
        let frameless = !heap_scoped && inline_candidate.is_none() && function_can_be_frameless(f);
        let plan = analyze_function_vars(f, frameless);
        Self {
            f,
            signatures,
            enums,
            buf: Vec::new(),
            scopes: vec![HashMap::new()],
            next_slot: 0,
            var_slots: HashMap::new(),
            plan,
            call_patches: Vec::new(),
            string_patches: Vec::new(),
            frame_patch_pos: 0,
            saved_callee_slots: Vec::new(),
            frameless,
            heap_scoped,
            heap_mark_slot: None,
            loop_contexts: Vec::new(),
            temp_counter: 0,
            checked_bounds: HashSet::new(),
            unchecked_loop_bounds: Vec::new(),
            proven_index_exprs: HashSet::new(),
            inline_body: inline_candidate.map(|(body, _)| body),
            inline_free_slots: Vec::new(),
            parameter_entry: 0,
            inline_depth_remaining: inline_candidate.map(|(_, depth)| depth).unwrap_or(0),
        }
    }

    fn emit(&mut self, data: &[u8]) { self.buf.extend_from_slice(data); }

    fn emit_rex(&mut self, w: bool, r: bool, x: bool, b: bool) {
        if w || r || x || b {
            self.buf.push(rex_byte(w, r, x, b));
        }
    }

    fn alloc_raw_slot(&mut self) -> usize {
        self.next_slot += 1;
        self.next_slot
    }

    fn slot_disp(slot: usize) -> i32 {
        -(slot as i32) * 8
    }

    fn resolve_plan_loc(&mut self, ploc: &PlanLoc) -> VarLoc {
        match *ploc {
            PlanLoc::Const(c) => VarLoc::Const(c),
            PlanLoc::Reg(r) => VarLoc::Reg(r),
            PlanLoc::Slot(var_id) => {
                if let Some(&slot) = self.var_slots.get(&var_id) {
                    VarLoc::Slot(slot)
                } else {
                    let slot = self.alloc_raw_slot();
                    self.var_slots.insert(var_id, slot);
                    VarLoc::Slot(slot)
                }
            }
        }
    }

    fn bind_var(&mut self, name: &str, loc: VarLoc, typ: Type, mutable: bool) {
        self.scopes.last_mut().unwrap().insert(name.to_string(), VarInfo { loc, mutable, typ });
    }

    fn lookup(&self, name: &str) -> Result<VarInfo> {
        for scope in self.scopes.iter().rev() {
            if let Some(info) = scope.get(name) {
                return Ok(VarInfo {
                    loc: info.loc,
                    mutable: info.mutable,
                    typ: crate::compiler::peel_borrow(&info.typ).clone(),
                });
            }
        }
        err(format!("internal native backend error: unbound variable {name}"))
    }

    fn eval_const(&self, expr: &Expr) -> Option<ConstVal> {
        match expr {
            Expr::IntLit(v) => Some(ConstVal::I32(*v)),
            Expr::I64Lit(v) => Some(ConstVal::I64(*v)),
            Expr::BoolLit(b) => Some(ConstVal::Bool(*b)),
            Expr::Var(name) => match self.lookup(name).ok()?.loc {
                VarLoc::Const(c) => Some(c),
                _ => None,
            },
            Expr::Call(name, args) if args.len() == 1 && (name == "i64" || name == "i32") => {
                let v = self.eval_const(&args[0])?;
                if name == "i64" {
                    match v {
                        ConstVal::I32(x) => Some(ConstVal::I64(x as i64)),
                        ConstVal::I64(x) => Some(ConstVal::I64(x)),
                        ConstVal::Bool(_) => None,
                    }
                } else {
                    match v {
                        ConstVal::I32(x) => Some(ConstVal::I32(x)),
                        ConstVal::I64(x) => Some(ConstVal::I32(x as i32)),
                        ConstVal::Bool(_) => None,
                    }
                }
            }
            Expr::Unary(op, inner) => {
                let v = self.eval_const(inner)?;
                match (op.as_str(), v) {
                    ("-", ConstVal::I32(x)) => Some(ConstVal::I32(x.wrapping_neg())),
                    ("-", ConstVal::I64(x)) => Some(ConstVal::I64(x.wrapping_neg())),
                    ("!", ConstVal::Bool(b)) => Some(ConstVal::Bool(!b)),
                    _ => None,
                }
            }
            Expr::Binary(op, left, right) => {
                let l = self.eval_const(left)?;
                let r = self.eval_const(right)?;
                match (l, r) {
                    (ConstVal::I32(a), ConstVal::I32(b)) => Some(match op.as_str() {
                        "+" => ConstVal::I32(a.wrapping_add(b)),
                        "-" => ConstVal::I32(a.wrapping_sub(b)),
                        "*" => ConstVal::I32(a.wrapping_mul(b)),
                        "&" => ConstVal::I32(a & b),
                        "|" => ConstVal::I32(a | b),
                        "^" => ConstVal::I32(a ^ b),
                        "<<" => ConstVal::I32(a.wrapping_shl(b as u32)),
                        ">>" => ConstVal::I32(a.wrapping_shr(b as u32)),
                        ">>>" => ConstVal::I32((a as u32).wrapping_shr(b as u32) as i32),
                        "==" => ConstVal::Bool(a == b),
                        "!=" => ConstVal::Bool(a != b),
                        "<" => ConstVal::Bool(a < b),
                        "<=" => ConstVal::Bool(a <= b),
                        ">" => ConstVal::Bool(a > b),
                        ">=" => ConstVal::Bool(a >= b),
                        _ => return None,
                    }),
                    (ConstVal::I64(a), ConstVal::I64(b)) => Some(match op.as_str() {
                        "+" => ConstVal::I64(a.wrapping_add(b)),
                        "-" => ConstVal::I64(a.wrapping_sub(b)),
                        "*" => ConstVal::I64(a.wrapping_mul(b)),
                        "&" => ConstVal::I64(a & b),
                        "|" => ConstVal::I64(a | b),
                        "^" => ConstVal::I64(a ^ b),
                        "<<" => ConstVal::I64(a.wrapping_shl(b as u32)),
                        ">>" => ConstVal::I64(a.wrapping_shr(b as u32)),
                        ">>>" => ConstVal::I64((a as u64).wrapping_shr(b as u32) as i64),
                        "==" => ConstVal::Bool(a == b),
                        "!=" => ConstVal::Bool(a != b),
                        "<" => ConstVal::Bool(a < b),
                        "<=" => ConstVal::Bool(a <= b),
                        ">" => ConstVal::Bool(a > b),
                        ">=" => ConstVal::Bool(a >= b),
                        _ => return None,
                    }),
                    (ConstVal::Bool(a), ConstVal::Bool(b)) => Some(match op.as_str() {
                        "&&" => ConstVal::Bool(a && b),
                        "||" => ConstVal::Bool(a || b),
                        "==" => ConstVal::Bool(a == b),
                        "!=" => ConstVal::Bool(a != b),
                        _ => return None,
                    }),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn const_masked_bits(value: ConstVal, width: u32) -> Option<u64> {
        let mask = if width == 64 { u64::MAX } else { (1u64 << width) - 1 };
        match value {
            ConstVal::I32(v) => Some((v as u32 as u64) & mask),
            ConstVal::I64(v) => Some((v as u64) & mask),
            ConstVal::Bool(_) => None,
        }
    }

    fn masked_shift_simplification<'x>(&self, left: &'x Expr, right: &'x Expr) -> Option<(&'x Expr, u8, bool)> {
        self.match_masked_shift(left, right)
            .or_else(|| self.match_masked_shift(right, left))
    }

    // `(x >> k) & mask` and `(x >>> k) & mask` are exactly `x >>> k`
    // when mask covers every low bit that remains after the shift. This also
    // holds for arithmetic `>>`: the sign-extension bits that distinguish it
    // from logical shift are precisely the bits removed by that mask.
    fn match_masked_shift<'x>(&self, shift_expr: &'x Expr, mask_expr: &Expr) -> Option<(&'x Expr, u8, bool)> {
        let Expr::Binary(op, value, amount_expr) = shift_expr else {
            return None;
        };
        if op != ">>" && op != ">>>" {
            return None;
        }
        let amount = self.eval_const(amount_expr)?;
        let mask = self.eval_const(mask_expr)?;
        let wide = self.infer_expr_type(value) == Type::I64;
        let width = if wide { 64 } else { 32 };
        let amount_bits = Self::const_masked_bits(amount, width)?;
        let amt = (amount_bits & (width as u64 - 1)) as u8;
        let expected = if amt == 0 {
            if width == 64 { u64::MAX } else { (1u64 << width) - 1 }
        } else {
            (1u64 << (width - amt as u32)) - 1
        };
        if Self::const_masked_bits(mask, width)? == expected {
            Some((value, amt, wide))
        } else {
            None
        }
    }

    // Emits `rax = rax * imm` using shift/add/sub strength reduction for
    // power-of-two-adjacent positive constants. Multiplication is exact modulo
    // the type width in Heme, so these bit-level identities hold for negative
    // inputs and overflowing products as well.
    fn emit_mul_imm_strength_reduced(&mut self, imm: i32, wide: bool) -> bool {
        if imm == 0 {
            self.mov_rax_imm(0);
            return true;
        }
        if imm == 1 {
            return true;
        }
        if imm == -1 {
            self.emit_neg_r(Reg::Rax, wide);
            return true;
        }
        if imm < 0 {
            return false;
        }
        let value = imm as u64;
        let width = if wide { 64 } else { 32 };
        let shift = move |emitter: &mut Self, amount: u8| {
            emitter.emit_shift_r_imm(ShiftOp::Shl, Reg::Rax, amount, wide);
        };
        if value.is_power_of_two() {
            let amount = value.trailing_zeros() as u8;
            if amount < width as u8 {
                shift(self, amount);
                return true;
            }
        }
        if value > 2 && (value - 1).is_power_of_two() {
            let amount = (value - 1).trailing_zeros() as u8;
            if amount < width as u8 {
                self.emit_mov_rr(Reg::Rdx, Reg::Rax, wide);
                shift(self, amount);
                self.emit_alu_rr(AluOp::Add, Reg::Rax, Reg::Rdx, wide);
                return true;
            }
        }
        if value > 1 && (value + 1).is_power_of_two() {
            let amount = (value + 1).trailing_zeros() as u8;
            if amount < width as u8 {
                self.emit_mov_rr(Reg::Rdx, Reg::Rax, wide);
                shift(self, amount);
                self.emit_alu_rr(AluOp::Sub, Reg::Rax, Reg::Rdx, wide);
                return true;
            }
        }
        false
    }

    fn emit_push_reg(&mut self, reg: Reg) {
        if reg.is_ext() {
            self.buf.push(0x41);
        }
        self.buf.push(0x50 + reg.low3());
    }

    fn emit_pop_reg(&mut self, reg: Reg) {
        if reg.is_ext() {
            self.buf.push(0x41);
        }
        self.buf.push(0x58 + reg.low3());
    }

    fn emit_mov_rr(&mut self, dst: Reg, src: Reg, wide: bool) {
        if dst == src && wide {
            return;
        }
        self.emit_rex(wide, src.is_ext(), false, dst.is_ext());
        self.buf.push(0x89);
        self.buf.push(modrm(3, src.low3(), dst.low3()));
    }

    fn emit_movsxd_rr(&mut self, dst: Reg, src: Reg) {
        self.emit_rex(true, dst.is_ext(), false, src.is_ext());
        self.buf.push(0x63);
        self.buf.push(modrm(3, dst.low3(), src.low3()));
    }

    fn emit_rbp_disp(&mut self, reg: Reg, disp: i32) {
        if (-128..=127).contains(&disp) {
            self.buf.push(modrm(1, reg.low3(), 5));
            self.buf.push(disp as u8);
        } else {
            self.buf.push(modrm(2, reg.low3(), 5));
            self.emit(&i32bytes(disp));
        }
    }

    fn emit_mov_r_rbp(&mut self, dst: Reg, disp: i32, wide: bool) {
        self.emit_rex(wide, dst.is_ext(), false, false);
        self.buf.push(0x8b);
        self.emit_rbp_disp(dst, disp);
    }

    fn emit_mem_modrm(&mut self, reg: Reg, base: Reg, disp: i32) {
        let mode = if disp == 0 && base.low3() != 5 {
            0
        } else if (-128..=127).contains(&disp) {
            1
        } else {
            2
        };
        self.buf.push(modrm(mode, reg.low3(), base.low3()));
        if base.low3() == 4 {
            self.buf.push(sib(0, 4, base.low3()));
        }
        match mode {
            1 => self.buf.push(disp as u8),
            2 => self.emit(&i32bytes(disp)),
            _ => {}
        }
    }

    fn emit_load_mem(&mut self, dst: Reg, base: Reg, disp: i32, wide: bool) {
        self.emit_rex(wide, dst.is_ext(), false, base.is_ext());
        self.buf.push(0x8b);
        self.emit_mem_modrm(dst, base, disp);
    }

    fn emit_store_mem(&mut self, base: Reg, disp: i32, src: Reg, wide: bool) {
        self.emit_rex(wide, src.is_ext(), false, base.is_ext());
        self.buf.push(0x89);
        self.emit_mem_modrm(src, base, disp);
    }

    fn emit_store_imm32_mem(&mut self, base: Reg, disp: i32, value: i32) {
        self.emit_rex(false, false, false, base.is_ext());
        self.buf.push(0xc7);
        self.emit_mem_modrm(Reg::Rax, base, disp);
        self.emit(&i32bytes(value));
    }

    fn emit_jcc32(&mut self, opcode: u8) -> usize {
        self.emit(b"\x0f");
        self.emit(&[opcode]);
        let patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        patch
    }

    fn emit_jmp32(&mut self) -> usize {
        self.emit(b"\xe9");
        let patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        patch
    }

    fn emit_syscall_once(&mut self, number: i32) {
        self.emit_mov_r_imm(Reg::Rax, number as i64, false);
        self.emit(b"\x0f\x05");
    }

    fn emit_movsxd_r_rbp(&mut self, dst: Reg, disp: i32) {
        self.emit_rex(true, dst.is_ext(), false, false);
        self.buf.push(0x63);
        self.emit_rbp_disp(dst, disp);
    }

    fn emit_mov_rbp_r(&mut self, disp: i32, src: Reg, wide: bool) {
        self.emit_rex(wide, src.is_ext(), false, false);
        self.buf.push(0x89);
        self.emit_rbp_disp(src, disp);
    }

    fn emit_mov_r_imm(&mut self, dst: Reg, value: i64, wide: bool) {
        if value == 0 {
            self.emit_rex(false, dst.is_ext(), false, dst.is_ext());
            self.buf.push(0x31);
            self.buf.push(modrm(3, dst.low3(), dst.low3()));
        } else if value > 0 && value <= i32::MAX as i64 {
            self.emit_rex(false, false, false, dst.is_ext());
            self.buf.push(0xb8 + dst.low3());
            self.emit(&i32bytes(value as i32));
        } else if !wide {
            self.emit_rex(false, false, false, dst.is_ext());
            self.buf.push(0xb8 + dst.low3());
            self.emit(&i32bytes(value as i32));
        } else if let Ok(v32) = i32::try_from(value) {
            self.emit_rex(true, false, false, dst.is_ext());
            self.buf.push(0xc7);
            self.buf.push(modrm(3, 0, dst.low3()));
            self.emit(&i32bytes(v32));
        } else {
            self.emit_rex(true, false, false, dst.is_ext());
            self.buf.push(0xb8 + dst.low3());
            self.emit(&value.to_le_bytes());
        }
    }

    fn emit_alu_rr(&mut self, op: AluOp, dst: Reg, src: Reg, wide: bool) {
        if op == AluOp::Imul {
            self.emit_rex(wide, dst.is_ext(), false, src.is_ext());
            self.buf.push(0x0f);
            self.buf.push(0xaf);
            self.buf.push(modrm(3, dst.low3(), src.low3()));
            return;
        }
        let opcode = match op {
            AluOp::Add => 0x01,
            AluOp::Or => 0x09,
            AluOp::And => 0x21,
            AluOp::Sub => 0x29,
            AluOp::Xor => 0x31,
            AluOp::Cmp => 0x39,
            AluOp::Imul => unreachable!(),
        };
        self.emit_rex(wide, src.is_ext(), false, dst.is_ext());
        self.buf.push(opcode);
        self.buf.push(modrm(3, src.low3(), dst.low3()));
    }

    fn emit_imul_r_imm(&mut self, dst: Reg, src: Reg, value: i32, wide: bool) {
        self.emit_rex(wide, dst.is_ext(), false, src.is_ext());
        self.buf.push(0x69);
        self.buf.push(modrm(3, dst.low3(), src.low3()));
        self.emit(&i32bytes(value));
    }

    fn emit_alu_r_rbp(&mut self, op: AluOp, dst: Reg, disp: i32, wide: bool) {
        if op == AluOp::Imul {
            self.emit_rex(wide, dst.is_ext(), false, false);
            self.buf.push(0x0f);
            self.buf.push(0xaf);
            self.emit_rbp_disp(dst, disp);
            return;
        }
        let opcode = match op {
            AluOp::Add => 0x03,
            AluOp::Or => 0x0b,
            AluOp::And => 0x23,
            AluOp::Sub => 0x2b,
            AluOp::Xor => 0x33,
            AluOp::Cmp => 0x3b,
            AluOp::Imul => unreachable!(),
        };
        self.emit_rex(wide, dst.is_ext(), false, false);
        self.buf.push(opcode);
        self.emit_rbp_disp(dst, disp);
    }

    fn emit_alu_r_imm(&mut self, op: AluOp, dst: Reg, imm: i32, wide: bool) {
        if op == AluOp::Imul {
            self.emit_rex(wide, dst.is_ext(), false, dst.is_ext());
            if (-128..=127).contains(&imm) {
                self.buf.push(0x6b);
                self.buf.push(modrm(3, dst.low3(), dst.low3()));
                self.buf.push(imm as u8);
            } else {
                self.buf.push(0x69);
                self.buf.push(modrm(3, dst.low3(), dst.low3()));
                self.emit(&i32bytes(imm));
            }
            return;
        }
        let ext = match op {
            AluOp::Add => 0,
            AluOp::Or => 1,
            AluOp::And => 4,
            AluOp::Sub => 5,
            AluOp::Xor => 6,
            AluOp::Cmp => 7,
            AluOp::Imul => unreachable!(),
        };
        self.emit_rex(wide, false, false, dst.is_ext());
        if (-128..=127).contains(&imm) {
            self.buf.push(0x83);
            self.buf.push(modrm(3, ext, dst.low3()));
            self.buf.push(imm as u8);
        } else {
            self.buf.push(0x81);
            self.buf.push(modrm(3, ext, dst.low3()));
            self.emit(&i32bytes(imm));
        }
    }

    fn emit_not_r(&mut self, dst: Reg, wide: bool) {
        self.emit_rex(wide, false, false, dst.is_ext());
        self.buf.push(0xf7);
        self.buf.push(modrm(3, 2, dst.low3()));
    }

    fn emit_neg_r(&mut self, dst: Reg, wide: bool) {
        self.emit_rex(wide, false, false, dst.is_ext());
        self.buf.push(0xf7);
        self.buf.push(modrm(3, 3, dst.low3()));
    }

    fn emit_shift_r_imm(&mut self, op: ShiftOp, dst: Reg, count: u8, wide: bool) {
        let masked = if wide { count & 63 } else { count & 31 };
        if masked == 0 {
            if !wide {
                // Ensure 32-bit zero-extension if needed (no-op for already normalized i32).
            }
            return;
        }
        let ext = match op {
            ShiftOp::Shl => 4,
            ShiftOp::Shr => 5,
            ShiftOp::Sar => 7,
        };
        self.emit_rex(wide, false, false, dst.is_ext());
        if masked == 1 {
            self.buf.push(0xd1);
            self.buf.push(modrm(3, ext, dst.low3()));
        } else {
            self.buf.push(0xc1);
            self.buf.push(modrm(3, ext, dst.low3()));
            self.buf.push(masked);
        }
    }

    fn emit_shift_r_cl(&mut self, op: ShiftOp, dst: Reg, wide: bool) {
        let ext = match op {
            ShiftOp::Shl => 4,
            ShiftOp::Shr => 5,
            ShiftOp::Sar => 7,
        };
        self.emit_rex(wide, false, false, dst.is_ext());
        self.buf.push(0xd3);
        self.buf.push(modrm(3, ext, dst.low3()));
    }

    fn emit_test_rr(&mut self, a: Reg, b: Reg, wide: bool) {
        self.emit_rex(wide, b.is_ext(), false, a.is_ext());
        self.buf.push(0x85);
        self.buf.push(modrm(3, b.low3(), a.low3()));
    }

    fn emit_mem_base_disp0(&mut self, opcode: u8, reg: Reg, base: Reg, wide: bool) {
        self.emit_rex(wide, reg.is_ext(), false, base.is_ext());
        self.buf.push(opcode);
        if base.low3() == 4 {
            self.buf.push(modrm(0, reg.low3(), 4));
            self.buf.push(0x24);
        } else if base.low3() == 5 {
            self.buf.push(modrm(1, reg.low3(), 5));
            self.buf.push(0x00);
        } else {
            self.buf.push(modrm(0, reg.low3(), base.low3()));
        }
    }

    fn emit_bounds_check_reg(&mut self, idx: Reg, base: Reg) {
        // Unsigned 32-bit compare catches both idx < 0 (>= 0x80000000) and idx >= len (len <= 0x7fffffff).
        self.emit_mem_base_disp0(0x3b, idx, base, false); // cmp idx32, [base]
        self.emit(b"\x72\x02"); // jb +2
        self.emit(b"\x0f\x0b"); // ud2
    }

    fn emit_sib_load(&mut self, dst: Reg, base: Reg, idx: Reg, elem_type: &Type, is_string: bool) {
        debug_assert!(idx != Reg::Rsp);
        if is_string {
            self.emit_rex(false, dst.is_ext(), idx.is_ext(), base.is_ext());
            self.buf.push(0x0f);
            self.buf.push(0xb6);
            self.buf.push(modrm(1, dst.low3(), 4));
            self.buf.push(sib(0, idx.low3(), base.low3()));
            self.buf.push(4);
        } else if type_width(elem_type) == 8 {
            self.emit_rex(true, dst.is_ext(), idx.is_ext(), base.is_ext());
            self.buf.push(0x8b);
            self.buf.push(modrm(1, dst.low3(), 4));
            self.buf.push(sib(3, idx.low3(), base.low3()));
            self.buf.push(4);
        } else if *elem_type == Type::I32 {
            self.emit_rex(true, dst.is_ext(), idx.is_ext(), base.is_ext());
            self.buf.push(0x63); // movsxd dst, dword [base+idx*4+4]
            self.buf.push(modrm(1, dst.low3(), 4));
            self.buf.push(sib(2, idx.low3(), base.low3()));
            self.buf.push(4);
        } else {
            let scale_bits = 2;
            self.emit_rex(false, dst.is_ext(), idx.is_ext(), base.is_ext());
            self.buf.push(0x8b);
            self.buf.push(modrm(1, dst.low3(), 4));
            self.buf.push(sib(scale_bits, idx.low3(), base.low3()));
            self.buf.push(4);
        }
    }

    fn emit_sib_store(&mut self, base: Reg, idx: Reg, src: Reg, elem_type: &Type) {
        debug_assert!(idx != Reg::Rsp);
        let wide = type_width(elem_type) == 8;
        let scale_bits = if wide { 3 } else { 2 };
        self.emit_rex(wide, src.is_ext(), idx.is_ext(), base.is_ext());
        self.buf.push(0x89);
        self.buf.push(modrm(1, src.low3(), 4));
        self.buf.push(sib(scale_bits, idx.low3(), base.low3()));
        self.buf.push(4);
    }

    fn emit_store_u64_indexed(&mut self, base: Reg, idx: Reg, src: Reg) {
        debug_assert!(idx != Reg::Rsp);
        self.emit_rex(true, src.is_ext(), idx.is_ext(), base.is_ext());
        self.buf.push(0x89);
        self.buf.push(modrm(1, src.low3(), 4));
        self.buf.push(sib(3, idx.low3(), base.low3()));
        self.buf.push(0);
    }

    fn emit_sib_store_imm32(&mut self, base: Reg, idx: Reg, imm: i32, elem_type: &Type) {
        debug_assert!(idx != Reg::Rsp);
        let wide = type_width(elem_type) == 8;
        let scale_bits = if wide { 3 } else { 2 };
        self.emit_rex(wide, false, idx.is_ext(), base.is_ext());
        self.buf.push(0xc7);
        self.buf.push(modrm(1, 0, 4));
        self.buf.push(sib(scale_bits, idx.low3(), base.low3()));
        self.buf.push(4);
        self.emit(&i32bytes(imm));
    }

    fn emit_store_zero_u64_indexed(&mut self, base: Reg, idx: Reg) {
        debug_assert!(idx != Reg::Rsp);
        self.emit_rex(true, false, idx.is_ext(), base.is_ext());
        self.buf.push(0xc7);
        self.buf.push(modrm(1, 0, 4));
        self.buf.push(sib(3, idx.low3(), base.low3()));
        self.buf.push(0);
        self.emit(&0u32.to_le_bytes());
    }

    fn load_var_to_reg(&mut self, info: &VarInfo, dst: Reg) {
        let wide = is_wide_type(&info.typ);
        match info.loc {
            VarLoc::Const(c) => self.emit_mov_r_imm(dst, c.as_i64(), wide),
            VarLoc::Reg(r) => self.emit_mov_rr(dst, r, wide),
            VarLoc::Slot(slot) => self.emit_mov_r_rbp(dst, Self::slot_disp(slot), true),
        }
    }

    fn store_reg_to_var(&mut self, info: &VarInfo, src: Reg) {
        let wide = is_wide_type(&info.typ);
        match info.loc {
            VarLoc::Const(_) => unreachable!("cannot assign to immutable const"),
            VarLoc::Reg(r) => self.emit_mov_rr(r, src, wide),
            VarLoc::Slot(slot) => self.emit_mov_rbp_r(Self::slot_disp(slot), src, true),
        }
    }

    fn load_slot(&mut self, slot: usize) {
        self.emit_mov_r_rbp(Reg::Rax, Self::slot_disp(slot), true);
    }

    fn store_slot(&mut self, slot: usize) {
        self.emit_mov_rbp_r(Self::slot_disp(slot), Reg::Rax, true);
    }

    fn load_typed_from_rax(&mut self, typ: &Type, offset: i32) {
        if type_width(typ) == 8 {
            self.emit(b"\x48\x8b\x80"); // mov rax,[rax+disp32]
        } else if *typ == Type::I32 {
            self.emit(b"\x48\x63\x80"); // movsxd rax,dword [rax+disp32]
        } else {
            self.emit(b"\x8b\x80"); // mov eax,[rax+disp32]
        }
        self.emit(&i32bytes(offset));
    }

    fn mov_rax_imm(&mut self, value: i32) {
        self.emit(b"\x48\xc7\xc0"); // mov rax,imm32 (sign-extended)
        self.emit(&i32bytes(value));
    }

    fn emit_heap_scope_prologue(&mut self) {
        let slot = self.alloc_raw_slot();
        self.heap_mark_slot = Some(slot);
        self.emit_mov_rbp_r(Self::slot_disp(slot), Reg::R15, true);
    }

    /// Reused zero-initialized arrays must clear any previously exposed
    /// bytes up to this address. Clobbers r10 and flags.
    fn emit_dirty_high_water(&mut self, end: Reg) {
        debug_assert!(end != Reg::R10);
        self.emit(b"\x4c\x8b\x14\x25"); // mov r10,[ABS dirty_highwater]
        self.emit(&(DIRECT_NATIVE_HEAP_HIGHWATER_ADDR as u32).to_le_bytes());
        self.emit_alu_rr(AluOp::Cmp, end, Reg::R10, true);
        let skip_store = self.emit_jcc32(0x86); // jbe: existing high-water is higher
        self.emit_rex(true, end.is_ext(), false, false);
        self.emit(&[0x89, 0x04 | (end.low3() << 3), 0x25]); // mov [ABS dirty_highwater],end
        self.emit(&(DIRECT_NATIVE_HEAP_HIGHWATER_ADDR as u32).to_le_bytes());
        let store_done = self.buf.len();
        self.patch_rel32(skip_store, store_done);
    }

    fn emit_heap_scope_epilogue(&mut self) {
        let slot = self.heap_mark_slot.expect("scoped functions emit a heap mark slot");
        self.emit_dirty_high_water(Reg::R15);
        self.emit_mov_r_rbp(Reg::R15, Self::slot_disp(slot), true);
    }

    fn emit_epilogue(&mut self) {
        if self.f.name == "main" && self.f.return_type == Type::Unit {
            self.emit(b"\x31\xc0"); // unit main exits successfully
        }
        if self.frameless {
            if self.f.params.first().is_some() {
                self.emit_pop_reg(Reg::R12);
            }
            self.emit(b"\xc3"); // ret
            return;
        }
        if self.heap_scoped {
            self.emit_heap_scope_epilogue();
        }
        for &(reg, slot) in &self.saved_callee_slots.clone() {
            self.emit_mov_r_rbp(reg, Self::slot_disp(slot), true);
        }
        self.emit(b"\xc9\xc3");
    }

    fn infer_block_type(&self, block: &Block) -> Type {
        match block.last() {
            Some(Stmt::FinalExpr(expr)) => self.infer_expr_type(expr),
            Some(Stmt::Return(_) | Stmt::Break | Stmt::Continue) => Type::Never,
            _ => Type::Unit,
        }
    }

    fn infer_block_type_with_locals(&mut self, block: &Block) -> Type {
        self.scopes.push(HashMap::new());
        let mut result = Type::Unit;
        for stmt in block {
            match stmt {
                Stmt::Let { name, typ, expr, mutable } => {
                    let t = typ.clone().unwrap_or_else(|| self.infer_expr_type(expr));
                    self.scopes.last_mut().unwrap().insert(
                        name.clone(),
                        VarInfo {
                            loc: VarLoc::Slot(0),
                            mutable: *mutable,
                            typ: t,
                        },
                    );
                }
                Stmt::FinalExpr(expr) => {
                    result = self.infer_expr_type(expr);
                }
                Stmt::Return(_) | Stmt::Break | Stmt::Continue => {
                    result = Type::Never;
                }
                _ => {}
            }
        }
        self.scopes.pop();
        result
    }

    fn infer_expr_type(&self, expr: &Expr) -> Type {
        match expr {
            Expr::IntLit(_) => Type::I32,
            Expr::I64Lit(_) => Type::I64,
            Expr::F32Lit(_) => Type::F32,
            Expr::F64Lit(_) => Type::F64,
            Expr::BoolLit(_) => Type::Bool,
            Expr::StringLit(_) => Type::Str,
            Expr::ArrayLit(items) => {
                let elem = items.first().map(|item| self.infer_expr_type(item)).unwrap_or(Type::I32);
                Type::Array(Box::new(elem), items.len())
            }
            Expr::Index(array, _) => {
                let array_type = self.infer_expr_type(array);
                if array_type == Type::Str { Type::I32 } else { array_element_type(&array_type).unwrap_or(Type::I32) }
            }
            Expr::RecordLit(fields) => {
                let mut typed = fields.iter().map(|(name, value)| (name.clone(), self.infer_expr_type(value))).collect::<Vec<_>>();
                typed.sort_by(|a, b| a.0.cmp(&b.0));
                Type::Record(typed)
            }
            Expr::Field(record, field) => {
                if let Type::Record(fields) = self.infer_expr_type(record) {
                    fields.iter().find(|(name, _)| name == field).map(|(_, typ)| typ.clone()).unwrap_or(Type::I32)
                } else {
                    Type::I32
                }
            }
            Expr::TupleIndex(tuple, field) => {
                if let Type::Tuple(items) = self.infer_expr_type(tuple) {
                    items.get(*field).cloned().unwrap_or(Type::I32)
                } else {
                    Type::I32
                }
            }
            Expr::Var(name) => self.lookup(name).map(|v| v.typ).unwrap_or(Type::I32),
            Expr::Borrow { target, .. } => self.infer_expr_type(target),
            Expr::Unary(op, inner) => if op == "!" { Type::Bool } else { self.infer_expr_type(inner) },
            Expr::Binary(op, left, _) => match op.as_str() {
                "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" | "<<" | ">>" | ">>>" => self.infer_expr_type(left),
                _ => Type::Bool,
            },
            Expr::Call(name, args) => if name == "tuple" {
                Type::Tuple(args.iter().map(|arg| self.infer_expr_type(arg)).collect())
            } else if matches!(name.as_str(), "len" | "i32" | "sys_errno" | "str_find" | "str_find_byte" | "str_count_byte") {
                Type::I32
            } else if name == "sys_is_err" || name == "sys_ptr_is_null" {
                Type::Bool
            } else if name == "array" {
                Type::MutSlice(Box::new(self.infer_expr_type(&args[1])))
            } else if let Some(typ) = crate::compiler::numeric_result(name).filter(|_| !self.signatures.contains_key(name)) {
                typ
            } else if name == "clock_monotonic_ns"
                || name == "sys_openat"
                || name == "sys_close"
                || name == "sys_write"
                || name == "sys_lseek"
                || name == "sys_fstat_size"
                || name == "sys_clock_gettime_ns"
                || name == "sys_openat_ptr"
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
                || name == "sys_atomic_add"
                || name == "sys_atomic_add_at"
                || name == "sys_write_ptr" || name == "sys_read_ptr"
                || name == "sys_ptr_read_i64"
                || name == "sys_munmap"
                || name == "sys_ptr_count_byte"
                || name == "sys_ptr_find_byte"
            {
                Type::I64
            } else if name == "sys_mmap_shared" || name == "sys_mmap_private" || name == "sys_mmap_file" || name == "sys_str_ptr" {
                Type::Ptr
            } else if name == "sys_exit" || name == "sys_sched_yield" || name == "sys_ptr_write_byte" || name == "sys_ptr_write_str" || name == "sys_ptr_write_str_range" || name == "sys_ptr_write_i64" {
                Type::Unit
            } else if name == "sys_envp_count" || name == "sys_ptr_read_byte" || name == "sys_parallelism" {
                Type::I32
            } else if name == "sys_read" || name == "sys_getdents64" || name == "sys_read_dir" || name == "sys_getrandom" {
                sys_bytes_result_type()
            } else if name == "sys_statx" || name == "sys_statx_ptr" {
                sys_statx_result_type()
            } else if name == "sys_pipe2" {
                sys_pipe_result_type()
            } else if name == "sys_wait4" {
                sys_wait_result_type()
            } else if name == "concat" || name == "byte_string" || name == "substring" || name == "bytepack" || name == "sys_envp" || name == "read_file_at" || name == "sys_memory_str" {
                Type::Str
            } else {
                self.signatures[name].result.clone()
            },
            Expr::EnumConstruct { enum_name, .. } => Type::Enum(enum_name.clone()),
            Expr::Match(_, arms) => arms.iter()
                .map(|arm| self.infer_block_type(&arm.body))
                .find(|typ| *typ != Type::Never)
                .unwrap_or(Type::Never),
            Expr::If(cond, then_block, else_block) => {
                let tt = self.infer_block_type(then_block);
                if crate::compiler::surface::is_block(cond, else_block) { return tt; }
                let et = self.infer_block_type(else_block);
                if tt == et { tt } else if tt == Type::Never { et } else { tt }
            }
            Expr::ParMap { body, .. } => {
                let elem = self.infer_block_type(body);
                Type::MutSlice(Box::new(elem))
            }
        }
    }

    fn cmp_rax_zero(&mut self) { self.emit_test_rr(Reg::Rax, Reg::Rax, false); }

    fn cmp_rax_imm(&mut self, value: i32) {
        self.emit_alu_r_imm(AluOp::Cmp, Reg::Rax, value, false);
    }

    fn lea_rax_r12_imm(&mut self, value: i32) {
        if (-128..=127).contains(&value) {
            self.emit(b"\x41\x8d\x44\x24"); // lea eax,[r12d+disp8]
            self.emit(&[value as u8]);
        } else {
            self.emit(b"\x41\x8d\x84\x24"); // lea eax,[r12d+disp32]
            self.emit(&i32bytes(value));
        }
    }

    fn direct_jcc(op: &str) -> Result<u8> {
        Ok(match op {
            "==" => 0x84, // je
            "!=" => 0x85, // jne
            "<" => 0x8c,  // jl
            "<=" => 0x8e, // jle
            ">" => 0x8f,  // jg
            ">=" => 0x8d, // jge
            _ => return err(format!("internal native backend error: cannot jump {op}")),
        })
    }

    fn encode_compare_operands(&mut self, left: &Expr, right: &Expr) -> Result<()> {
        let wide = is_wide_type(&self.infer_expr_type(left));
        if let Expr::Var(lname) = left {
            if let Ok(linfo) = self.lookup(lname) {
                if let VarLoc::Reg(lreg) = linfo.loc {
                    if let Some(rc) = self.eval_const(right) {
                        if let Some(imm) = rc.as_i32_exact() {
                            if imm == 0 {
                                self.emit_test_rr(lreg, lreg, wide);
                            } else {
                                self.emit_alu_r_imm(AluOp::Cmp, lreg, imm, wide);
                            }
                            return Ok(());
                        }
                    }
                    if let Expr::Var(rname) = right {
                        if let Ok(rinfo) = self.lookup(rname) {
                            match rinfo.loc {
                                VarLoc::Reg(rreg) => {
                                    self.emit_alu_rr(AluOp::Cmp, lreg, rreg, wide);
                                    return Ok(());
                                }
                                VarLoc::Slot(rslot) => {
                                    self.emit_alu_r_rbp(AluOp::Cmp, lreg, Self::slot_disp(rslot), wide);
                                    return Ok(());
                                }
                                VarLoc::Const(_) => {}
                            }
                        }
                    }
                    if expr_is_pure_no_assign(right) {
                        self.encode_expr(right)?;
                        self.emit_alu_rr(AluOp::Cmp, lreg, Reg::Rax, wide);
                        return Ok(());
                    }
                }
            }
        }
        if let Some(rc) = self.eval_const(right) {
            if let Some(imm) = rc.as_i32_exact() {
                self.encode_expr(left)?;
                if imm == 0 {
                    self.emit_test_rr(Reg::Rax, Reg::Rax, wide);
                } else {
                    self.emit_alu_r_imm(AluOp::Cmp, Reg::Rax, imm, wide);
                }
                return Ok(());
            }
        }
        if let Expr::Var(rname) = right {
            if let Ok(rinfo) = self.lookup(rname) {
                match rinfo.loc {
                    VarLoc::Reg(rreg) => {
                        self.encode_expr(left)?;
                        self.emit_alu_rr(AluOp::Cmp, Reg::Rax, rreg, wide);
                        return Ok(());
                    }
                    VarLoc::Slot(rslot) => {
                        self.encode_expr(left)?;
                        self.emit_alu_r_rbp(AluOp::Cmp, Reg::Rax, Self::slot_disp(rslot), wide);
                        return Ok(());
                    }
                    VarLoc::Const(_) => {}
                }
            }
        }
        self.encode_expr(left)?;
        self.emit_push_reg(Reg::Rax);
        self.encode_expr(right)?;
        self.emit_pop_reg(Reg::R11);
        self.emit_alu_rr(AluOp::Cmp, Reg::R11, Reg::Rax, wide);
        Ok(())
    }

    // Set flags for both forward and back edges. Signed integer compare
    // cannot be used for float bits (negative values, signed zero, NaNs).
    fn encode_condition(&mut self, cond: &Expr) -> Result<u8> {
        if let Expr::Binary(op, left, right) = cond {
            if matches!(op.as_str(), "==" | "!=" | "<" | "<=" | ">" | ">=") {
                let ty = self.infer_expr_type(left);
                match crate::compiler::peel_borrow(&ty) {
                    float @ (Type::F32 | Type::F64) if !matches!(op.as_str(), "==" | "!=") => {
                        self.encode_float_operands(left, right)?;
                        self.emit_float_compare(op, *float == Type::F64);
                        // Unordered sets CF and ZF. JA and JAE both exclude it.
                        return Ok(if matches!(op.as_str(), "<" | ">") {
                            0x87
                        } else {
                            0x83
                        });
                    }
                    // Float equality also needs the parity flag. Reuse the
                    // value-producing comparison for this and string equality.
                    Type::F32 | Type::F64 | Type::Str => {}
                    _ => {
                        self.encode_compare_operands(left, right)?;
                        return Self::direct_jcc(op);
                    }
                }
            }
        }
        self.encode_expr(cond)?;
        self.cmp_rax_zero();
        Ok(0x85) // jne
    }

    fn encode_false_jump(&mut self, cond: &Expr) -> Result<usize> {
        let opcode = self.encode_condition(cond)?;
        self.emit(&[0x0f, opcode ^ 1]); // low bit inverts an x86 condition
        let patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        Ok(patch)
    }

    fn encode_true_jump(&mut self, cond: &Expr, target: usize) -> Result<()> {
        let opcode = self.encode_condition(cond)?;
        self.emit(&[0x0f, opcode]);
        let rel = target as i32 - (self.buf.len() as i32 + 4);
        self.emit(&i32bytes(rel));
        Ok(())
    }

    fn compile(
        mut self,
        function_id: u32,
    ) -> Result<(Vec<u8>, Vec<(usize, String)>, Vec<(usize, String)>)> {
        if let Some(shape) = linear_recursion_shape(self.f) {
            self.compile_linearized_recursion(&shape, function_id)?;
            return Ok((self.buf, self.call_patches, self.string_patches));
        }
        if self.frameless {
            if let Some(param) = self.f.params.first() {
                self.emit_push_reg(Reg::R12);
                self.parameter_entry = self.buf.len();
                self.emit_mov_rr(Reg::R12, Reg::Rdi, is_wide_type(&param.typ));
                self.bind_var(&param.name, VarLoc::Reg(Reg::R12), param.typ.clone(), false);
            }
        } else {
            self.emit(b"\x55");
            self.emit(b"\x48\x89\xe5");
            self.emit(b"\x48\x81\xec");
            self.frame_patch_pos = self.buf.len();
            self.emit(b"\x00\x00\x00\x00");

            if self.heap_scoped {
                self.emit_heap_scope_prologue();
            }

            let callee_regs = self.plan.used_callee_saved.clone();
            for reg in callee_regs {
                let slot = self.alloc_raw_slot();
                self.saved_callee_slots.push((reg, slot));
                self.emit_mov_rbp_r(Self::slot_disp(slot), reg, true);
            }

            self.parameter_entry = self.buf.len();
            // Resolve parameter locations and move incoming ARG_REG_ENUMS cycle-safely.
            let mut resolved_params: Vec<(Reg, VarLoc, Type, String)> = Vec::new();
            let mut stack_params: Vec<(VarLoc, Type, String)> = Vec::new();
            for (index, param) in self.f.params.iter().enumerate() {
                if index < ARG_REG_ENUMS.len() {
                    let ploc = self.plan.param_locs[index].clone();
                    let loc = self.resolve_plan_loc(&ploc);
                    resolved_params.push((ARG_REG_ENUMS[index], loc, param.typ.clone(), param.name.clone()));
                } else {
                    let slot = self.alloc_raw_slot();
                    let incoming_disp = 16 + ((index - ARG_REG_ENUMS.len()) as i32) * 8;
                    self.emit_mov_r_rbp(Reg::Rax, incoming_disp, true);
                    self.emit_mov_rbp_r(Self::slot_disp(slot), Reg::Rax, true);
                    stack_params.push((VarLoc::Slot(slot), param.typ.clone(), param.name.clone()));
                }
            }
            // First store any stack-allocated params (never clobbers incoming arg regs).
            for (src_reg, loc, typ, _) in &resolved_params {
                if let VarLoc::Slot(slot) = *loc {
                    let wide = is_wide_type(typ);
                    if !wide {
                        self.emit_mov_rr(Reg::Rax, *src_reg, false);
                        self.emit_mov_rbp_r(Self::slot_disp(slot), Reg::Rax, true);
                    } else {
                        self.emit_mov_rbp_r(Self::slot_disp(slot), *src_reg, true);
                    }
                }
            }
            // Move register-allocated params safely: if any target is an incoming arg reg of another
            // param, push all reg-param sources and pop into their destinations.
            let reg_moves: Vec<(Reg, Reg, bool)> = resolved_params
                .iter()
                .filter_map(|(src, loc, typ, _)| match *loc {
                    VarLoc::Reg(dst) => Some((*src, dst, is_wide_type(typ))),
                    _ => None,
                })
                .collect();
            let has_conflict = reg_moves.iter().enumerate().any(|(i, &(_, dst, _))| {
                reg_moves[i + 1..].iter().any(|&(later_src, _, _)| later_src == dst)
            });
            if has_conflict {
                for &(src, _, _) in &reg_moves {
                    self.emit_push_reg(src);
                }
                for &(_, dst, wide) in reg_moves.iter().rev() {
                    self.emit_pop_reg(dst);
                    if !wide {
                        self.emit_mov_rr(dst, dst, false);
                    }
                }
            } else {
                for &(src, dst, wide) in &reg_moves {
                    self.emit_mov_rr(dst, src, wide);
                }
            }
            for (_, loc, typ, name) in resolved_params {
                self.bind_var(&name, loc, typ, false);
            }
            for (loc, typ, name) in stack_params {
                self.bind_var(&name, loc, typ, false);
            }
        }

        self.encode_tail_block(&self.f.body)?;
        self.emit_epilogue();
        if !self.frameless {
            let frame_size = ((self.next_slot * 8 + 15) / 16) * 16;
            self.buf[self.frame_patch_pos..self.frame_patch_pos + 4].copy_from_slice(&i32bytes(frame_size as i32));
        }
        Ok((self.buf, self.call_patches, self.string_patches))
    }

    fn compile_linearized_recursion(
        &mut self,
        shape: &LinearRecursionShape,
        function_id: u32,
    ) -> Result<()> {
        let param = self.f.params[0].clone();
        self.bind_var(&param.name, VarLoc::Reg(Reg::R12), param.typ, false);

        // Direct-mapped memo-cache probe for this pure scalar recurrence. The
        // bootstrap heap reserves 1024 16-byte entries at 0x500010 before the bump arena.
        self.emit(b"\x89\xf8"); // mov eax,edi
        self.emit(b"\x25"); // and eax,1023
        self.emit(&i32bytes(1023));
        self.emit(b"\xc1\xe0\x04"); // shl eax,4
        self.emit(b"\xba"); // mov edx,memo_base
        self.emit(&(0x500010u32).to_le_bytes());
        self.emit(b"\x48\x01\xc2"); // add rdx,rax
        // The table is shared by all recurrences. Zero is the unused tag.
        self.emit(b"\x81\x3a"); // cmp dword [rdx],function_id
        self.emit(&function_id.to_le_bytes());
        let function_miss = self.emit_jcc32(0x85);
        self.emit(b"\x39\x7a\x04"); // cmp [rdx+4],edi
        self.emit(b"\x0f\x85");
        let collision_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        self.emit(b"\x8b\x42\x08"); // mov eax,[rdx+8]
        self.emit(b"\xc3"); // ret

        let miss_target = self.buf.len();
        self.patch_rel32(function_miss, miss_target);
        self.patch_rel32(collision_patch, miss_target);
        self.emit(b"\x41\x54"); // push r12 (current value)
        self.emit(b"\x41\x55"); // push r13 (accumulator)
        self.emit(b"\x41\x56"); // push r14 (memo slot)
        self.emit(b"\x49\x89\xd6"); // mov r14,rdx
        // A nested miss may map to the same slot. Keep the original key
        // in this invocation's frame and publish only the completed tuple.
        self.emit_push_reg(Reg::Rdi);
        self.emit(b"\x49\x89\xfc"); // mov r12,rdi
        self.emit(b"\x45\x31\xed"); // xor r13d,r13d
        self.emit(b"\xe9");
        let initial_test_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");

        let loop_start = self.buf.len();
        self.encode_expr(&shape.first_step)?;
        self.emit(b"\x48\x89\xc7"); // mov rdi,rax
        self.emit(b"\xe8");
        self.call_patches.push((self.buf.len(), self.f.name.clone()));
        self.emit(b"\x00\x00\x00\x00");
        self.emit(b"\x41\x01\xc5"); // add r13d,eax
        self.encode_expr(&shape.second_step)?;
        self.emit(b"\x49\x89\xc4"); // mov r12,rax

        let test_target = self.buf.len();
        self.patch_rel32(initial_test_patch, test_target);
        let repeat_patch = self.encode_false_jump(&shape.cond)?;
        self.patch_rel32(repeat_patch, loop_start);
        self.encode_expr(&shape.base)?;
        self.emit(b"\x44\x01\xe8"); // add eax,r13d
        self.emit_pop_reg(Reg::Rcx);
        self.emit(b"\x41\x89\x4e\x04"); // mov [r14+4],ecx
        self.emit(b"\x41\x89\x46\x08"); // mov [r14+8],eax
        self.emit(b"\x41\xc7\x06"); // mov dword [r14],function_id
        self.emit(&function_id.to_le_bytes());
        self.emit(b"\x41\x5e"); // pop r14
        self.emit(b"\x41\x5d"); // pop r13
        self.emit(b"\x41\x5c"); // pop r12
        self.emit(b"\xc3"); // ret
        Ok(())
    }

    fn invalidate_checked_var(&mut self, name: &str) {
        self.checked_bounds.retain(|(arr, idx)| {
            if arr == name {
                return false;
            }
            match idx {
                CheckedIndex::Var(v) => v != name,
                CheckedIndex::AddVar(a, b) => a != name && b != name,
            }
        });
    }

    fn index_key(index: &Expr) -> Option<CheckedIndex> {
        match index {
            Expr::Var(v) => Some(CheckedIndex::Var(v.clone())),
            Expr::Binary(op, l, r) if op == "+" => {
                if let (Expr::Var(a), Expr::Var(b)) = (l.as_ref(), r.as_ref()) {
                    if a <= b {
                        Some(CheckedIndex::AddVar(a.clone(), b.clone()))
                    } else {
                        Some(CheckedIndex::AddVar(b.clone(), a.clone()))
                    }
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn is_bounds_unchecked(&self, array: &Expr, index: &Expr) -> bool {
        let Expr::Var(arr_name) = array else { return false; };
        let Some(key) = Self::index_key(index) else { return false; };
        if self.checked_bounds.contains(&(arr_name.clone(), key.clone())) {
            return true;
        }
        for (iv_name, cand) in &self.unchecked_loop_bounds {
            match (cand, &key) {
                (BceCandidate::Direct(a), CheckedIndex::Var(v)) if a == arr_name && v == iv_name => {
                    return true;
                }
                (BceCandidate::Offset(a, base), CheckedIndex::AddVar(x, y))
                    if a == arr_name && ((x == base && y == iv_name) || (x == iv_name && y == base)) =>
                {
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    fn record_checked_bound(&mut self, array: &Expr, index: &Expr) {
        if let Expr::Var(arr_name) = array {
            if let Some(key) = Self::index_key(index) {
                self.checked_bounds.insert((arr_name.clone(), key));
            }
        }
    }

    // The candidate has only immutable scalar parameters and no assignments.
    // Read all bindings from the caller before introducing any callee names.
    // Slots and nonvolatile registers can be reused directly, even when a
    // later argument contains another call. Evaluate the rest left-to-right.
    fn encode_inline_self_call(&mut self, args: &[Expr], body: &Expr) -> Result<()> {
        if args.len() != self.f.params.len() || self.inline_depth_remaining == 0 {
            return err("invalid recursive inline call shape");
        }
        self.inline_depth_remaining -= 1;
        let mut bindings = HashMap::with_capacity(args.len());
        let mut temporaries = Vec::new();
        for (arg, param) in args.iter().zip(self.f.params.iter()) {
            let stable = match arg {
                Expr::Var(name) => {
                    let info = self.lookup(name)?;
                    match info.loc {
                        VarLoc::Reg(r) if !TIER1_REGS.contains(&r) => None,
                        loc if !info.mutable => Some(loc),
                        _ => None,
                    }
                }
                Expr::IntLit(n) => Some(VarLoc::Const(ConstVal::I32(*n))),
                Expr::I64Lit(n) => Some(VarLoc::Const(ConstVal::I64(*n))),
                Expr::BoolLit(b) => Some(VarLoc::Const(ConstVal::Bool(*b))),
                _ => None,
            };
            let loc = if let Some(loc) = stable {
                loc
            } else {
                self.encode_expr(arg)?;
                let slot = self
                    .inline_free_slots
                    .pop()
                    .unwrap_or_else(|| self.alloc_raw_slot());
                self.store_slot(slot);
                temporaries.push(slot);
                VarLoc::Slot(slot)
            };
            bindings.insert(
                param.name.clone(),
                VarInfo {
                    loc,
                    mutable: false,
                    typ: param.typ.clone(),
                },
            );
        }
        self.scopes.push(bindings);
        let result = self.encode_expr(body);
        self.scopes.pop();
        self.inline_free_slots.extend(temporaries.into_iter().rev());
        self.inline_depth_remaining += 1;
        result
    }

    fn encode_call_arguments(&mut self, args: &[Expr]) -> Result<usize> {
        if args.len() <= ARG_REGS.len() {
            if args.len() == 1 {
                self.encode_expr(&args[0])?;
                self.emit(b"\x48\x89\xc7"); // mov rdi,rax
            } else {
                const CALL_REGS: &[Reg] = &[Reg::Rdi, Reg::Rsi, Reg::Rdx, Reg::Rcx, Reg::R8, Reg::R9];
                let tail_direct = args.len() >= 2 && args[1..].iter().all(|arg| match arg {
                    Expr::IntLit(_) | Expr::I64Lit(_) | Expr::F32Lit(_) | Expr::F64Lit(_) | Expr::BoolLit(_) => true,
                    Expr::Var(vname) => self.lookup(vname).map(|info| match info.loc {
                        VarLoc::Const(_) | VarLoc::Slot(_) => true,
                        VarLoc::Reg(r) => TIER1_REGS.contains(&r),
                    }).unwrap_or(false),
                    _ => false,
                });
                if tail_direct {
                    self.encode_expr(&args[0])?;
                    self.emit_mov_rr(CALL_REGS[0], Reg::Rax, true);
                    for (i, arg) in args[1..].iter().enumerate() {
                        let dst = CALL_REGS[i + 1];
                        match arg {
                            Expr::IntLit(v) => self.emit_mov_r_imm(dst, *v as i64, true),
                            Expr::I64Lit(v) => self.emit_mov_r_imm(dst, *v, true),
                            Expr::F32Lit(bits) => self.emit_mov_r_imm(dst, i64::from(*bits), false),
                            Expr::F64Lit(bits) => self.emit_mov_r_imm(dst, *bits as i64, true),
                            Expr::BoolLit(b) => self.emit_mov_r_imm(dst, if *b { 1 } else { 0 }, true),
                            Expr::Var(vname) => {
                                let info = self.lookup(vname)?;
                                self.load_var_to_reg(&info, dst);
                            }
                            _ => unreachable!(),
                        }
                    }
                } else if let Some((last, preceding)) = args.split_last() {
                    for arg in preceding {
                        self.encode_expr(arg)?;
                        self.emit_push_reg(Reg::Rax);
                    }
                    self.encode_expr(last)?;
                    self.emit_mov_rr(CALL_REGS[preceding.len()], Reg::Rax, true);
                    for reg in CALL_REGS[..preceding.len()].iter().rev() {
                        self.emit_pop_reg(*reg);
                    }
                }
            }
            return Ok(0);
        }

        let mut slots = Vec::new();
        for arg in args {
            self.encode_expr(arg)?;
            let slot = self.alloc_raw_slot();
            self.emit_mov_rbp_r(Self::slot_disp(slot), Reg::Rax, true);
            slots.push(slot);
        }
        for index in (ARG_REGS.len()..args.len()).rev() {
            self.emit_mov_r_rbp(Reg::Rax, Self::slot_disp(slots[index]), true);
            self.emit_push_reg(Reg::Rax);
        }
        for index in 0..ARG_REGS.len() {
            self.emit_mov_r_rbp(Reg::Rax, Self::slot_disp(slots[index]), true);
            self.emit_push_reg(Reg::Rax);
        }
        for reg in ARG_REGS.iter().rev() {
            self.emit(pop_reg(reg));
        }
        Ok((args.len() - ARG_REGS.len()) * 8)
    }


    // Self-calls in tail position reuse the saved registers and frame.
    // Enter just before the incoming parameter moves, so permutations
    // take the same cycle-safe path as the initial call.
    fn encode_tail_expr(&mut self, expr: &Expr) -> Result<bool> {
        if self.heap_scoped {
            return Ok(false);
        }
        if matches!(expr, Expr::Call(_, args) if args.len() > ARG_REGS.len()) {
            return Ok(false);
        }
        match expr {
            Expr::Call(name, args) if name == &self.f.name => {
                self.encode_call_arguments(args)?;
                self.emit_jmp_back32(self.parameter_entry);
                Ok(true)
            }
            Expr::If(cond, then_block, else_block) => {
                let else_patch = self.encode_false_jump(cond)?;
                self.checked_bounds.clear();
                self.encode_tail_block(then_block)?;
                self.emit(b"\xe9");
                let end_patch = self.buf.len();
                self.emit(b"\x00\x00\x00\x00");
                let else_target = self.buf.len() as i32;
                let rel_else = else_target - (else_patch as i32 + 4);
                self.buf[else_patch..else_patch + 4].copy_from_slice(&i32bytes(rel_else));
                self.checked_bounds.clear();
                self.encode_tail_block(else_block)?;
                let end_target = self.buf.len() as i32;
                let rel_end = end_target - (end_patch as i32 + 4);
                self.buf[end_patch..end_patch + 4].copy_from_slice(&i32bytes(rel_end));
                self.checked_bounds.clear();
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn encode_tail_block(&mut self, block: &Block) -> Result<()> {
        self.scopes.push(HashMap::new());
        let last = block.len().saturating_sub(1);
        for (index, stmt) in block.iter().enumerate() {
            if index == last {
                if let Stmt::FinalExpr(expr) = stmt {
                    if !self.encode_tail_expr(expr)? {
                        self.encode_expr(expr)?;
                    }
                    continue;
                }
            }
            self.encode_stmt(stmt)?;
        }
        self.scopes.pop();
        Ok(())
    }

    fn encode_block(&mut self, block: &Block) -> Result<()> {
        self.scopes.push(HashMap::new());
        for stmt in block {
            self.encode_stmt(stmt)?;
        }
        self.scopes.pop();
        Ok(())
    }

    fn encode_stmt(&mut self, stmt: &Stmt) -> Result<()> {
        match stmt {
            Stmt::Let { name, expr, mutable, .. } => {
                let typ = self.infer_expr_type(expr);
                let stmt_ptr = stmt as *const Stmt as usize;
                let ploc = self.plan.let_locs.get(&stmt_ptr).cloned();
                let loc = match ploc {
                    Some(pl) => self.resolve_plan_loc(&pl),
                    None => VarLoc::Slot(self.alloc_raw_slot()),
                };
                if !matches!(loc, VarLoc::Const(_)) {
                    let info = VarInfo { loc, mutable: *mutable, typ: typ.clone() };
                    let mut done = false;
                    if let Expr::Var(src_name) = expr {
                        if let Ok(src_info) = self.lookup(src_name) {
                            if let VarLoc::Reg(sreg) = src_info.loc {
                                self.store_reg_to_var(&info, sreg);
                                done = true;
                            }
                        }
                    }
                    if !done {
                        self.encode_expr(expr)?;
                        self.store_reg_to_var(&info, Reg::Rax);
                    }
                }
                self.invalidate_checked_var(name);
                self.bind_var(name, loc, typ, *mutable);
            }
            Stmt::Assign { name, expr } => {
                let info = self.lookup(name)?;
                // Fast in-place arithmetic for register-allocated i32/i64:
                // x = x op imm and x = x op y, where both operands are already
                // available without effects. This avoids a round trip through rax
                // in hot loop updates such as `m = m + p`.
                if let VarLoc::Reg(reg) = info.loc {
                    if matches!(info.typ, Type::I32 | Type::I64) {
                        let wide = is_wide_type(&info.typ);
                        if let Expr::Binary(op, l, r) = expr {
                            if let Expr::Var(lname) = l.as_ref() {
                                if lname == name {
                                    if matches!(op.as_str(), "+" | "-") {
                                        if let Some(rc) = self.eval_const(r) {
                                            if let Some(imm) = rc.as_i32_exact() {
                                                if imm != 0 {
                                                    let alu = if op == "+" { AluOp::Add } else { AluOp::Sub };
                                                    self.emit_alu_r_imm(alu, reg, imm, wide);
                                                }
                                                self.invalidate_checked_var(name);
                                                return Ok(());
                                            }
                                        }
                                    }
                                    let alu = match op.as_str() {
                                        "+" => Some(AluOp::Add),
                                        "-" => Some(AluOp::Sub),
                                        "*" => Some(AluOp::Imul),
                                        "&" => Some(AluOp::And),
                                        "|" => Some(AluOp::Or),
                                        "^" => Some(AluOp::Xor),
                                        _ => None,
                                    };
                                    if let Some(alu) = alu {
                                        if let Expr::Var(rname) = r.as_ref() {
                                            let rinfo = self.lookup(rname)?;
                                            match rinfo.loc {
                                                VarLoc::Reg(rreg) => {
                                                    self.emit_alu_rr(alu, reg, rreg, wide);
                                                    self.invalidate_checked_var(name);
                                                    return Ok(());
                                                }
                                                VarLoc::Slot(slot) => {
                                                    self.emit_alu_r_rbp(alu, reg, -(slot as i32 * 8), wide);
                                                    self.invalidate_checked_var(name);
                                                    return Ok(());
                                                }
                                                VarLoc::Const(_) => {}
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                let mut done = false;
                if let Expr::Var(src_name) = expr {
                    if let Ok(src_info) = self.lookup(src_name) {
                        if let VarLoc::Reg(sreg) = src_info.loc {
                            self.store_reg_to_var(&info, sreg);
                            done = true;
                        }
                    }
                }
                if !done {
                    self.encode_expr(expr)?;
                    self.store_reg_to_var(&info, Reg::Rax);
                }
                self.invalidate_checked_var(name);
            }
            Stmt::Return(expr) => {
                self.encode_expr(expr)?;
                self.emit_epilogue();
            }
            Stmt::ExprStmt(expr) => self.encode_expr(expr)?,
            Stmt::FinalExpr(expr) => self.encode_expr(expr)?,
            Stmt::IndexAssign { array, index, expr } => {
                let array_type = self.infer_expr_type(array);
                let element_type = array_element_type(&array_type).unwrap_or(Type::I32);
                let unchecked = self.is_bounds_unchecked(array, index);
                if let (Expr::Var(arr_name), true) = (array, expr_is_pure_no_assign(index) && expr_is_pure_no_assign(expr)) {
                    let arr_info = self.lookup(arr_name)?;
                    let imm = self.eval_const(expr).and_then(|value| value.as_i32_exact());
                    // Nested loads in either operand can use both scratch
                    // registers. Materialize the base only after evaluating
                    // the operands, keeping a computed index across the RHS.
                    let idx_reg = if let Expr::Var(idx_name) = index {
                        if imm.is_none() {
                            self.encode_expr(expr)?;
                        }
                        let idx_info = self.lookup(idx_name)?;
                        match idx_info.loc {
                            VarLoc::Reg(r) => r,
                            _ => {
                                self.load_var_to_reg(&idx_info, Reg::Rcx);
                                Reg::Rcx
                            }
                        }
                    } else {
                        self.encode_expr(index)?;
                        if imm.is_none() {
                            self.emit_push_reg(Reg::Rax);
                            self.encode_expr(expr)?;
                            self.emit_pop_reg(Reg::Rcx);
                        } else {
                            self.emit_mov_rr(Reg::Rcx, Reg::Rax, false);
                        }
                        Reg::Rcx
                    };
                    let base_reg = match arr_info.loc {
                        VarLoc::Reg(r) => r,
                        _ => {
                            self.load_var_to_reg(&arr_info, Reg::R11);
                            Reg::R11
                        }
                    };
                    if !unchecked {
                        self.emit_bounds_check_reg(idx_reg, base_reg);
                        self.record_checked_bound(array, index);
                    }
                    if let Some(imm) = imm {
                        self.emit_sib_store_imm32(base_reg, idx_reg, imm, &element_type);
                    } else {
                        self.emit_sib_store(base_reg, idx_reg, Reg::Rax, &element_type);
                    }
                } else {
                    self.encode_expr(array)?;
                    self.emit_push_reg(Reg::Rax); // push array
                    self.encode_expr(index)?;
                    self.emit_push_reg(Reg::Rax); // push index
                    self.encode_expr(expr)?;
                    self.emit_pop_reg(Reg::Rcx); // pop rcx (index)
                    self.emit_pop_reg(Reg::R11); // pop r11 (array)
                    if !unchecked {
                        self.emit_bounds_check_reg(Reg::Rcx, Reg::R11);
                        self.record_checked_bound(array, index);
                    }
                    self.emit_mov_rr(Reg::Rcx, Reg::Rcx, false);
                    self.emit_sib_store(Reg::R11, Reg::Rcx, Reg::Rax, &element_type);
                }
            }
            Stmt::While { cond, body } => {
                self.checked_bounds.clear();
                use crate::compiler::affine::{lower, Plan};
                let casts = !self.signatures.contains_key("i32") && !self.signatures.contains_key("i64");
                match lower(cond, body, casts, |name| self.lookup(name).ok().map(|info| info.typ)) {
                    Some(Plan::Complete(fast)) => {
                        self.encode_block(&fast)?;
                        self.checked_bounds.clear();
                        return Ok(());
                    }
                    // Keep unit multipliers on the existing SSE2 reduction path.
                    Some(Plan::Batches(batch)) if batch.factor != 1 => {
                        let (code, proven) = batch.unrolled();
                        let saved = std::mem::replace(&mut self.proven_index_exprs, proven);
                        let result = self.encode_block(&code);
                        self.proven_index_exprs = saved;
                        result?;
                        return self.encode_normal_while_loop(cond, body);
                    }
                    _ => {}
                }
                if self.try_emit_unrolled_affine_while(cond, body)? {
                    self.checked_bounds.clear();
                    return Ok(());
                }
                if self.try_emit_vector_while(cond, body)?
                    || self.try_emit_bce_versioned_while(cond, body)?
                {
                    self.checked_bounds.clear();
                    return Ok(());
                }
                self.encode_normal_while_loop(cond, body)?;
            }
            Stmt::Break => {
                if self.loop_contexts.is_empty() {
                    return err("internal native backend error: break outside loop");
                }
                self.emit(b"\xe9");
                let patch = self.buf.len();
                self.emit(b"\x00\x00\x00\x00");
                self.loop_contexts.last_mut().unwrap().break_patches.push(patch);
            }
            Stmt::Continue => {
                let Some(continue_target) = self.loop_contexts.last().map(|c| c.continue_target) else {
                    return err("internal native backend error: continue outside loop");
                };
                self.emit(b"\xe9");
                if let Some(target) = continue_target {
                    let back = target as i32 - (self.buf.len() as i32 + 4);
                    self.emit(&i32bytes(back));
                } else {
                    let patch = self.buf.len();
                    self.emit(b"\x00\x00\x00\x00");
                    self.loop_contexts.last_mut().unwrap().continue_patches.push(patch);
                }
            }
        }
        Ok(())
    }

    fn encode_normal_while_loop(&mut self, cond: &Expr, body: &Block) -> Result<()> {
        // Rotate simple while loops: initial check -> bottom-tested body.
        let exit_patch = self.encode_false_jump(cond)?;
        let body_start = self.buf.len();
        self.loop_contexts.push(LoopContext {
            continue_target: None,
            continue_patches: Vec::new(),
            break_patches: Vec::new(),
        });
        self.encode_block(body)?;
        let cond_start = self.buf.len();
        let ctx = self.loop_contexts.pop().unwrap();
        for patch in ctx.continue_patches {
            self.patch_rel32(patch, cond_start);
        }
        self.encode_true_jump(cond, body_start)?;
        let exit_target = self.buf.len();
        self.patch_rel32(exit_patch, exit_target);
        for patch in ctx.break_patches {
            self.patch_rel32(patch, exit_target);
        }
        self.checked_bounds.clear();
        Ok(())
    }

    fn native_expr_is_pure_scalar_no_trap(&self, expr: &Expr) -> bool {
        match expr {
            Expr::IntLit(_) | Expr::I64Lit(_) | Expr::F32Lit(_) | Expr::F64Lit(_) | Expr::BoolLit(_) => true,
            Expr::Var(name) => self
                .lookup(name)
                .map(|info| matches!(info.typ, Type::I32 | Type::I64 | Type::Bool))
                .unwrap_or(false),
            Expr::Unary(_, inner) => self.native_expr_is_pure_scalar_no_trap(inner),
            Expr::Binary(op, left, right) => {
                op != "/"
                    && op != "%"
                    && op != "&&"
                    && op != "||"
                    && self.native_expr_is_pure_scalar_no_trap(left)
                    && self.native_expr_is_pure_scalar_no_trap(right)
            }
            _ => false,
        }
    }

    // Exact affine-recurrence-aware unrolling for canonical scalar loops. The
    // accepted shape intentionally matches the WASM optimizer: straight-line
    // pure assignments, a final `i = i + 1`, and literal coefficients in
    // `x = x*A + C`. Each chunk computes eight independent wrapping-i32
    // recurrence values from the chunk base, breaking the loop-carried multiply
    // latency chain while leaving all other assignments in source order.
    fn try_emit_unrolled_affine_while(&mut self, cond: &Expr, body: &Block) -> Result<bool> {
        const UNROLL: usize = 8;

        if self.frameless || body.len() < 2 || body.len() > 12 {
            return Ok(false);
        }
        let Expr::Binary(op, left, right) = cond else {
            return Ok(false);
        };
        if op != "<" {
            return Ok(false);
        }
        let Expr::Var(counter) = left.as_ref() else {
            return Ok(false);
        };
        let counter_info = self.lookup(counter)?;
        if counter_info.typ != Type::I32 {
            return Ok(false);
        }

        enum Limit {
            Var(String, VarInfo),
            Const(i32),
        }
        let limit = match right.as_ref() {
            Expr::Var(limit_name) => {
                if limit_name == counter {
                    return Ok(false);
                }
                let info = self.lookup(limit_name)?;
                if info.typ != Type::I32 {
                    return Ok(false);
                }
                Limit::Var(limit_name.clone(), info)
            }
            Expr::IntLit(value) => Limit::Const(*value),
            _ => return Ok(false),
        };

        let Stmt::Assign { name: last_name, expr: last_expr } = &body[body.len() - 1] else {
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
            if name == counter || !self.native_expr_is_pure_scalar_no_trap(expr) {
                return Ok(false);
            }
            if let Limit::Var(limit_name, _) = &limit {
                if name == limit_name {
                    return Ok(false);
                }
            }
        }

        #[derive(Clone, Copy)]
        enum BaseLoc {
            Reg(Reg),
            Slot(usize),
        }

        struct Recurrence {
            stmt_index: usize,
            info: VarInfo,
            base: BaseLoc,
            coeffs: [(i32, i32); UNROLL],
        }

        struct Reduction<'x> {
            stmt_index: usize,
            name: String,
            info: VarInfo,
            op: AluOp,
            contribution: &'x Expr,
            accumulator: Option<Reg>,
            slots: Vec<usize>,
        }

        let mut recurrences = Vec::new();
        for (idx, stmt) in inner.iter().enumerate() {
            let Stmt::Assign { name, expr } = stmt else {
                continue;
            };
            let info = self.lookup(name)?;
            if info.typ != Type::I32 {
                continue;
            }
            let Some((a, b)) = match_affine_i32_step(expr, name) else {
                continue;
            };
            let used_before = inner[..idx].iter().any(|prev| {
                let Stmt::Assign { name: prev_name, expr: prev_expr } = prev else {
                    return true;
                };
                prev_name == name || wasm_expr_reads_var(prev_expr, name)
            });
            let written_after = inner[idx + 1..]
                .iter()
                .any(|next| matches!(next, Stmt::Assign { name: next_name, .. } if next_name == name));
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
            recurrences.push(Recurrence {
                stmt_index: idx,
                info,
                base: BaseLoc::Slot(usize::MAX),
                coeffs,
            });
        }
        if recurrences.is_empty() {
            return Ok(false);
        }

        let mut available_base_regs: Vec<Reg> = [Reg::Rbx, Reg::R12, Reg::R13, Reg::R14]
            .into_iter()
            .filter(|reg| !self.plan.used_callee_saved.contains(reg))
            .collect();
        let mut used_base_regs = Vec::new();
        for rec in &mut recurrences {
            if let Some(reg) = available_base_regs.pop() {
                rec.base = BaseLoc::Reg(reg);
                used_base_regs.push(reg);
            } else {
                rec.base = BaseLoc::Slot(self.alloc_raw_slot());
            }
        }

        // Reassociate simple wrapping-i32 `acc = acc + contribution` and
        // bitwise `acc = acc ^ contribution` reductions within each chunk.
        // Both operations are associative and commutative in Heme's exact
        // fixed-width semantics. This is only applied when the accumulator is
        // not otherwise read or written in the iteration, so delaying the
        // accumulator update to the end of the chunk is unobservable.
        let mut reduction_candidates = Vec::new();
        for (idx, stmt) in inner.iter().enumerate() {
            let Stmt::Assign { name, expr } = stmt else {
                continue;
            };
            let info = self.lookup(name)?;
            if info.typ != Type::I32 {
                continue;
            }
            if let Some((op, contribution)) = native_match_accumulate_step(expr, name) {
                reduction_candidates.push((idx, name.clone(), info, op, contribution));
            }
        }
        let candidate_names: HashSet<String> = reduction_candidates
            .iter()
            .map(|(_, name, _, _, _)| name.clone())
            .collect();
        let mut reductions: Vec<Reduction> = Vec::new();
        'candidates: for (idx, name, info, op, contribution) in reduction_candidates {
            if candidate_names
                .iter()
                .any(|candidate| wasm_expr_reads_var(contribution, candidate.as_str()))
            {
                continue;
            }
            for (other_idx, other_stmt) in inner.iter().enumerate() {
                if other_idx == idx {
                    continue;
                }
                let Stmt::Assign { name: other_name, expr: other_expr } = other_stmt else {
                    continue 'candidates;
                };
                if other_name == &name || wasm_expr_reads_var(other_expr, &name) {
                    continue 'candidates;
                }
            }
            let accumulator = if let Some(reg) = available_base_regs.pop() {
                used_base_regs.push(reg);
                Some(reg)
            } else {
                None
            };
            let slots = if accumulator.is_some() {
                Vec::new()
            } else {
                (0..UNROLL).map(|_| self.alloc_raw_slot()).collect()
            };
            reductions.push(Reduction {
                stmt_index: idx,
                name,
                info,
                op,
                contribution,
                accumulator,
                slots,
            });
        }

        let counter_read_in_inner = inner.iter().enumerate().any(|(idx, stmt)| {
            if recurrences.iter().any(|rec| rec.stmt_index == idx) {
                return false;
            }
            matches!(stmt, Stmt::Assign { expr, .. } if wasm_expr_reads_var(expr, counter))
        });

        let cur_slot = self.alloc_raw_slot();
        let limit_minus_slot = self.alloc_raw_slot();
        let cur_disp = Self::slot_disp(cur_slot);
        let limit_minus_disp = Self::slot_disp(limit_minus_slot);

        // These callee-saved registers are not assigned to variables by the
        // register plan. Preserve the caller's values across the optimized
        // loop, then use them as chunk-invariant recurrence bases and
        // reduction accumulators.
        for reg in &used_base_regs {
            self.emit_push_reg(*reg);
        }

        // Signed 64-bit loop control mirrors the WASM implementation. The
        // endpoints are exact sign extensions of i32 values, so `limit - 8`
        // cannot overflow here even when the i32 loop itself wraps.
        self.load_var_to_reg(&counter_info, Reg::Rax);
        self.emit_movsxd_rr(Reg::Rax, Reg::Rax);
        self.emit_mov_rbp_r(cur_disp, Reg::Rax, true);
        match &limit {
            Limit::Var(_, info) => self.load_var_to_reg(info, Reg::Rax),
            Limit::Const(value) => self.mov_rax_imm(*value),
        }
        self.emit_movsxd_rr(Reg::Rax, Reg::Rax);
        self.emit_mov_r_imm(Reg::Rdx, UNROLL as i64, true);
        self.emit_alu_rr(AluOp::Sub, Reg::Rax, Reg::Rdx, true);
        self.emit_mov_rbp_r(limit_minus_disp, Reg::Rax, true);

        self.emit_mov_r_rbp(Reg::Rax, cur_disp, true);
        self.emit_mov_r_rbp(Reg::Rdx, limit_minus_disp, true);
        self.emit_alu_rr(AluOp::Cmp, Reg::Rax, Reg::Rdx, true);
        let skip_unrolled_patch = self.emit_jcc32(0x8f); // jg: fewer than UNROLL signed iterations remain
        let unrolled_start = self.buf.len();

        for rec in &recurrences {
            self.load_var_to_reg(&rec.info, Reg::Rax);
            match rec.base {
                BaseLoc::Reg(reg) => self.emit_mov_rr(reg, Reg::Rax, false),
                BaseLoc::Slot(slot) => self.emit_mov_rbp_r(Self::slot_disp(slot), Reg::Rax, true),
            }
        }
        for red in &reductions {
            if let Some(reg) = red.accumulator {
                self.emit_mov_r_imm(reg, 0, false);
            }
        }

        for step in 0..UNROLL {
            if counter_read_in_inner {
                self.emit_mov_r_rbp(Reg::Rax, cur_disp, true);
                if step != 0 {
                    self.emit_alu_r_imm(AluOp::Add, Reg::Rax, step as i32, false);
                }
                self.store_reg_to_var(&counter_info, Reg::Rax);
            }
            for (idx, stmt) in inner.iter().enumerate() {
                if let Some(red) = reductions.iter().find(|red| red.stmt_index == idx) {
                    self.encode_expr(red.contribution)?;
                    if let Some(reg) = red.accumulator {
                        self.emit_alu_rr(red.op, reg, Reg::Rax, false);
                    } else {
                        self.emit_mov_rbp_r(Self::slot_disp(red.slots[step]), Reg::Rax, true);
                    }
                } else if let Some(rec) = recurrences.iter().find(|rec| rec.stmt_index == idx) {
                    let (ak, bk) = rec.coeffs[step];
                    if let VarLoc::Reg(target) = rec.info.loc {
                        match rec.base {
                            BaseLoc::Reg(reg) => self.emit_imul_r_imm(target, reg, ak, false),
                            BaseLoc::Slot(slot) => {
                                self.emit_mov_r_rbp(target, Self::slot_disp(slot), true);
                                self.emit_imul_r_imm(target, target, ak, false);
                            }
                        }
                        if bk != 0 {
                            self.emit_alu_r_imm(AluOp::Add, target, bk, false);
                        }
                    } else {
                        match rec.base {
                            BaseLoc::Reg(reg) => self.emit_imul_r_imm(Reg::Rax, reg, ak, false),
                            BaseLoc::Slot(slot) => {
                                self.emit_mov_r_rbp(Reg::Rax, Self::slot_disp(slot), true);
                                self.emit_imul_r_imm(Reg::Rax, Reg::Rax, ak, false);
                            }
                        }
                        if bk != 0 {
                            self.emit_alu_r_imm(AluOp::Add, Reg::Rax, bk, false);
                        }
                        self.store_reg_to_var(&rec.info, Reg::Rax);
                    }
                } else {
                    self.encode_stmt(stmt)?;
                }
            }
        }

        for red in &reductions {
            if let Some(reg) = red.accumulator {
                self.load_var_to_reg(&red.info, Reg::Rax);
                self.emit_alu_rr(red.op, Reg::Rax, reg, false);
            } else {
                self.emit_mov_r_rbp(Reg::Rax, Self::slot_disp(red.slots[0]), true);
                for slot in &red.slots[1..] {
                    self.emit_alu_r_rbp(red.op, Reg::Rax, Self::slot_disp(*slot), false);
                }
                self.load_var_to_reg(&red.info, Reg::Rdx);
                self.emit_alu_rr(red.op, Reg::Rax, Reg::Rdx, false);
            }
            self.store_reg_to_var(&red.info, Reg::Rax);
            self.invalidate_checked_var(&red.name);
        }

        self.emit_mov_r_rbp(Reg::Rax, cur_disp, true);
        self.emit_alu_r_imm(AluOp::Add, Reg::Rax, UNROLL as i32, true);
        self.emit_mov_rbp_r(cur_disp, Reg::Rax, true);
        self.emit_mov_r_rbp(Reg::Rdx, limit_minus_disp, true);
        self.emit_alu_rr(AluOp::Cmp, Reg::Rax, Reg::Rdx, true);
        self.emit(&[0x0f, 0x8e]); // jle unrolled_start
        let back = unrolled_start as i32 - (self.buf.len() as i32 + 4);
        self.emit(&i32bytes(back));

        let unrolled_done = self.buf.len();
        self.patch_rel32(skip_unrolled_patch, unrolled_done);
        for reg in used_base_regs.iter().rev() {
            self.emit_pop_reg(*reg);
        }
        self.emit_mov_r_rbp(Reg::Rax, cur_disp, true);
        self.store_reg_to_var(&counter_info, Reg::Rax);

        self.encode_normal_while_loop(cond, body)?;
        Ok(true)
    }

    fn try_emit_bce_versioned_while(&mut self, cond: &Expr, body: &Block) -> Result<bool> {
        if self.frameless || body.is_empty() {
            return Ok(false);
        }
        let Expr::Binary(op, left, right) = cond else {
            return Ok(false);
        };
        let inclusive = match op.as_str() {
            "<" => false,
            "<=" => true,
            _ => return Ok(false),
        };
        let Expr::Var(iv_name) = left.as_ref() else {
            return Ok(false);
        };
        let iv_info = self.lookup(iv_name)?;
        if iv_info.typ != Type::I32 {
            return Ok(false);
        }

        // Last statement must be `iv = iv + 1` (or `1 + iv`).
        let last_is_inc = matches!(
            body.last(),
            Some(Stmt::Assign { name, expr: Expr::Binary(op, l, r) })
                if name == iv_name
                    && op == "+"
                    && ((matches!(l.as_ref(), Expr::Var(v) if v == iv_name) && matches!(r.as_ref(), Expr::IntLit(1)))
                        || (matches!(l.as_ref(), Expr::IntLit(1)) && matches!(r.as_ref(), Expr::Var(v) if v == iv_name)))
        );
        if !last_is_inc {
            return Ok(false);
        }

        // Collect all variables assigned or shadowed anywhere in body (excluding the final iv = iv + 1).
        fn collect_modified_vars(block: &Block, skip_last: bool, out: &mut HashSet<String>) {
            let len = if skip_last { block.len().saturating_sub(1) } else { block.len() };
            for stmt in &block[..len] {
                match stmt {
                    Stmt::Let { name, expr, .. } => {
                        out.insert(name.clone());
                        collect_modified_in_expr(expr, out);
                    }
                    Stmt::Assign { name, expr } => {
                        out.insert(name.clone());
                        collect_modified_in_expr(expr, out);
                    }
                    Stmt::Return(e) | Stmt::ExprStmt(e) | Stmt::FinalExpr(e) => collect_modified_in_expr(e, out),
                    Stmt::IndexAssign { array, index, expr } => {
                        collect_modified_in_expr(array, out);
                        collect_modified_in_expr(index, out);
                        collect_modified_in_expr(expr, out);
                    }
                    Stmt::While { cond, body } => {
                        collect_modified_in_expr(cond, out);
                        collect_modified_vars(body, false, out);
                    }
                    Stmt::Break | Stmt::Continue => {}
                }
            }
        }
        fn collect_modified_in_expr(expr: &Expr, out: &mut HashSet<String>) {
            match expr {
                Expr::Unary(_, inner) | Expr::TupleIndex(inner, _) | Expr::Field(inner, _) | Expr::Borrow { target: inner, .. } => {
                    collect_modified_in_expr(inner, out);
                }
                Expr::Binary(_, l, r) | Expr::Index(l, r) => {
                    collect_modified_in_expr(l, out);
                    collect_modified_in_expr(r, out);
                }
                Expr::Call(_, args) | Expr::ArrayLit(args) => {
                    for a in args { collect_modified_in_expr(a, out); }
                }
                Expr::RecordLit(fs) => {
                    for (_, v) in fs { collect_modified_in_expr(v, out); }
                }
                Expr::EnumConstruct { payload, .. } => {
                    if let Some(v) = payload { collect_modified_in_expr(v, out); }
                }
                Expr::If(c, t, e) => {
                    collect_modified_in_expr(c, out);
                    collect_modified_vars(t, false, out);
                    collect_modified_vars(e, false, out);
                }
                Expr::Match(s, arms) => {
                    collect_modified_in_expr(s, out);
                    for a in arms {
                        if let Some(b) = &a.binding { out.insert(b.clone()); }
                        collect_modified_vars(&a.body, false, out);
                    }
                }
                _ => {}
            }
        }

        let mut modified = HashSet::new();
        collect_modified_vars(body, true, &mut modified);
        if modified.contains(iv_name) {
            return Ok(false);
        }

        // Check bound is loop-invariant i32.
        enum LoopBound {
            Var(String),
            Const(i32),
            LenOf(String),
        }
        let bound = match right.as_ref() {
            Expr::Var(bname) => {
                if bname == iv_name || modified.contains(bname) {
                    return Ok(false);
                }
                let binfo = self.lookup(bname)?;
                if binfo.typ != Type::I32 {
                    return Ok(false);
                }
                LoopBound::Var(bname.clone())
            }
            Expr::IntLit(v) => LoopBound::Const(*v),
            Expr::Call(cname, args) if cname == "len" && args.len() == 1 => {
                let Expr::Var(aname) = &args[0] else { return Ok(false); };
                if modified.contains(aname) {
                    return Ok(false);
                }
                LoopBound::LenOf(aname.clone())
            }
            _ => return Ok(false),
        };

        // Collect candidate array/string accesses in body indexed by iv or base + iv.
        fn collect_cands_expr(
            emitter: &FunctionEmitter,
            expr: &Expr,
            iv_name: &str,
            modified: &HashSet<String>,
            out: &mut Vec<BceCandidate>,
        ) {
            match expr {
                Expr::Index(arr, idx) => {
                    consider_access(emitter, arr, idx, iv_name, modified, out);
                    collect_cands_expr(emitter, arr, iv_name, modified, out);
                    collect_cands_expr(emitter, idx, iv_name, modified, out);
                }
                Expr::Unary(_, i) | Expr::TupleIndex(i, _) | Expr::Field(i, _) | Expr::Borrow { target: i, .. } => {
                    collect_cands_expr(emitter, i, iv_name, modified, out);
                }
                Expr::Binary(_, l, r) => {
                    collect_cands_expr(emitter, l, iv_name, modified, out);
                    collect_cands_expr(emitter, r, iv_name, modified, out);
                }
                Expr::Call(_, args) | Expr::ArrayLit(args) => {
                    for a in args { collect_cands_expr(emitter, a, iv_name, modified, out); }
                }
                Expr::RecordLit(fs) => {
                    for (_, v) in fs { collect_cands_expr(emitter, v, iv_name, modified, out); }
                }
                Expr::EnumConstruct { payload, .. } => {
                    if let Some(v) = payload { collect_cands_expr(emitter, v, iv_name, modified, out); }
                }
                Expr::If(c, t, e) => {
                    collect_cands_expr(emitter, c, iv_name, modified, out);
                    collect_cands_block(emitter, t, iv_name, modified, out);
                    collect_cands_block(emitter, e, iv_name, modified, out);
                }
                Expr::Match(s, arms) => {
                    collect_cands_expr(emitter, s, iv_name, modified, out);
                    for a in arms { collect_cands_block(emitter, &a.body, iv_name, modified, out); }
                }
                _ => {}
            }
        }
        fn consider_access(
            emitter: &FunctionEmitter,
            arr: &Expr,
            idx: &Expr,
            iv_name: &str,
            modified: &HashSet<String>,
            out: &mut Vec<BceCandidate>,
        ) {
            let Expr::Var(aname) = arr else { return; };
            if modified.contains(aname) {
                return;
            }
            if emitter.lookup(aname).is_err() {
                return;
            }
            match idx {
                Expr::Var(v) if v == iv_name => {
                    let cand = BceCandidate::Direct(aname.clone());
                    if !out.contains(&cand) {
                        out.push(cand);
                    }
                }
                Expr::Binary(op, l, r) if op == "+" => {
                    let base = match (l.as_ref(), r.as_ref()) {
                        (Expr::Var(b), Expr::Var(v)) if v == iv_name && b != iv_name => Some(b),
                        (Expr::Var(v), Expr::Var(b)) if v == iv_name && b != iv_name => Some(b),
                        _ => None,
                    };
                    if let Some(bname) = base {
                        if !modified.contains(bname) {
                            if let Ok(binfo) = emitter.lookup(bname) {
                                if binfo.typ == Type::I32 {
                                    let cand = BceCandidate::Offset(aname.clone(), bname.clone());
                                    if !out.contains(&cand) {
                                        out.push(cand);
                                    }
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        fn collect_cands_block(
            emitter: &FunctionEmitter,
            block: &Block,
            iv_name: &str,
            modified: &HashSet<String>,
            out: &mut Vec<BceCandidate>,
        ) {
            for stmt in block {
                match stmt {
                    Stmt::Let { expr, .. } | Stmt::Assign { expr, .. } | Stmt::Return(expr) | Stmt::ExprStmt(expr) | Stmt::FinalExpr(expr) => {
                        collect_cands_expr(emitter, expr, iv_name, modified, out);
                    }
                    Stmt::IndexAssign { array, index, expr } => {
                        consider_access(emitter, array, index, iv_name, modified, out);
                        collect_cands_expr(emitter, array, iv_name, modified, out);
                        collect_cands_expr(emitter, index, iv_name, modified, out);
                        collect_cands_expr(emitter, expr, iv_name, modified, out);
                    }
                    Stmt::While { cond, body } => {
                        collect_cands_expr(emitter, cond, iv_name, modified, out);
                        collect_cands_block(emitter, body, iv_name, modified, out);
                    }
                    Stmt::Break | Stmt::Continue => {}
                }
            }
        }

        let mut candidates = Vec::new();
        collect_cands_block(self, body, iv_name, &modified, &mut candidates);
        if candidates.is_empty() {
            return Ok(false);
        }

        // 1. Initial loop condition check: if false, skip both fast and slow loops.
        let initial_exit_patch = self.encode_false_jump(cond)?;

        // 2. Pre-check all candidates in 64-bit signed arithmetic:
        //    rcx = sign-extended iv_start
        //    rdx = sign-extended max_iv (bound for <=, bound - 1 for <)
        match iv_info.loc {
            VarLoc::Reg(r) => self.emit_movsxd_rr(Reg::Rcx, r),
            VarLoc::Slot(s) => self.emit_movsxd_r_rbp(Reg::Rcx, Self::slot_disp(s)),
            VarLoc::Const(c) => self.emit_mov_r_imm(Reg::Rcx, c.as_i64(), true),
        }
        match &bound {
            LoopBound::Var(bname) => {
                let binfo = self.lookup(bname)?;
                match binfo.loc {
                    VarLoc::Reg(r) => self.emit_movsxd_rr(Reg::Rdx, r),
                    VarLoc::Slot(s) => self.emit_movsxd_r_rbp(Reg::Rdx, Self::slot_disp(s)),
                    VarLoc::Const(c) => self.emit_mov_r_imm(Reg::Rdx, c.as_i64(), true),
                }
            }
            LoopBound::Const(v) => self.emit_mov_r_imm(Reg::Rdx, *v as i64, true),
            LoopBound::LenOf(aname) => {
                let ainfo = self.lookup(aname)?;
                let base_reg = match ainfo.loc {
                    VarLoc::Reg(r) => r,
                    _ => {
                        self.load_var_to_reg(&ainfo, Reg::R11);
                        Reg::R11
                    }
                };
                self.emit_mem_base_disp0(0x8b, Reg::Rdx, base_reg, false); // mov edx, [base] (zero-extended)
            }
        }
        let mut slow_patches: Vec<usize> = Vec::new();
        if inclusive {
            // Ensure max_iv < i32::MAX so iv = iv + 1 cannot wrap.
            self.emit_alu_r_imm(AluOp::Cmp, Reg::Rdx, i32::MAX, false);
            self.emit(b"\x0f\x8d"); // jge slow
            slow_patches.push(self.buf.len());
            self.emit(b"\x00\x00\x00\x00");
        } else {
            self.emit_alu_r_imm(AluOp::Sub, Reg::Rdx, 1, true); // max_iv = bound - 1
        }

        let mut checked_iv_nonneg = false;
        for cand in &candidates {
            match cand {
                BceCandidate::Direct(aname) => {
                    if !checked_iv_nonneg {
                        self.emit_test_rr(Reg::Rcx, Reg::Rcx, true);
                        self.emit(b"\x0f\x88"); // js slow
                        slow_patches.push(self.buf.len());
                        self.emit(b"\x00\x00\x00\x00");
                        checked_iv_nonneg = true;
                    }
                    let ainfo = self.lookup(aname)?;
                    let base_reg = match ainfo.loc {
                        VarLoc::Reg(r) => r,
                        _ => {
                            self.load_var_to_reg(&ainfo, Reg::R11);
                            Reg::R11
                        }
                    };
                    self.emit_mem_base_disp0(0x8b, Reg::Rax, base_reg, false); // mov eax, [arr]
                    self.emit_alu_rr(AluOp::Cmp, Reg::Rdx, Reg::Rax, true); // cmp max_iv, len
                    self.emit(b"\x0f\x8d"); // jge slow
                    slow_patches.push(self.buf.len());
                    self.emit(b"\x00\x00\x00\x00");
                }
                BceCandidate::Offset(aname, bname) => {
                    let binfo = self.lookup(bname)?;
                    match binfo.loc {
                        VarLoc::Reg(r) => self.emit_movsxd_rr(Reg::Rax, r),
                        VarLoc::Slot(s) => self.emit_movsxd_r_rbp(Reg::Rax, Self::slot_disp(s)),
                        VarLoc::Const(c) => self.emit_mov_r_imm(Reg::Rax, c.as_i64(), true),
                    }
                    self.emit_mov_rr(Reg::R11, Reg::Rax, true);
                    self.emit_alu_rr(AluOp::Add, Reg::R11, Reg::Rcx, true); // base + iv_start
                    self.emit_test_rr(Reg::R11, Reg::R11, true);
                    self.emit(b"\x0f\x88"); // js slow
                    slow_patches.push(self.buf.len());
                    self.emit(b"\x00\x00\x00\x00");

                    self.emit_alu_rr(AluOp::Add, Reg::Rax, Reg::Rdx, true); // base + max_iv
                    let ainfo = self.lookup(aname)?;
                    let base_reg = match ainfo.loc {
                        VarLoc::Reg(r) => r,
                        _ => {
                            self.load_var_to_reg(&ainfo, Reg::R11);
                            Reg::R11
                        }
                    };
                    self.emit_mem_base_disp0(0x8b, Reg::R11, base_reg, false); // mov r11d, [arr]
                    self.emit_alu_rr(AluOp::Cmp, Reg::Rax, Reg::R11, true); // cmp base+max_iv, len
                    self.emit(b"\x0f\x8d"); // jge slow
                    slow_patches.push(self.buf.len());
                    self.emit(b"\x00\x00\x00\x00");
                }
            }
        }

        // 3. Fast unchecked bottom-tested loop!
        let prev_len = self.unchecked_loop_bounds.len();
        for cand in &candidates {
            self.unchecked_loop_bounds.push((iv_name.clone(), cand.clone()));
        }
        let fast_body_start = self.buf.len();
        self.loop_contexts.push(LoopContext {
            continue_target: None,
            continue_patches: Vec::new(),
            break_patches: Vec::new(),
        });
        self.checked_bounds.clear();
        self.encode_block(body)?;
        self.unchecked_loop_bounds.truncate(prev_len);
        let fast_cond_start = self.buf.len();
        let fast_ctx = self.loop_contexts.pop().unwrap();
        for patch in fast_ctx.continue_patches {
            self.patch_rel32(patch, fast_cond_start);
        }
        self.encode_true_jump(cond, fast_body_start)?;
        self.emit(b"\xe9"); // jmp exit
        let fast_done_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");

        // 4. Slow checked fallback loop (exact original semantics if any pre-check failed).
        let slow_body_start = self.buf.len();
        for patch in slow_patches {
            self.patch_rel32(patch, slow_body_start);
        }
        self.loop_contexts.push(LoopContext {
            continue_target: None,
            continue_patches: Vec::new(),
            break_patches: Vec::new(),
        });
        self.checked_bounds.clear();
        self.encode_block(body)?;
        let slow_cond_start = self.buf.len();
        let slow_ctx = self.loop_contexts.pop().unwrap();
        for patch in slow_ctx.continue_patches {
            self.patch_rel32(patch, slow_cond_start);
        }
        self.encode_true_jump(cond, slow_body_start)?;

        let exit_target = self.buf.len();
        self.patch_rel32(initial_exit_patch, exit_target);
        self.patch_rel32(fast_done_patch, exit_target);
        for patch in fast_ctx.break_patches {
            self.patch_rel32(patch, exit_target);
        }
        for patch in slow_ctx.break_patches {
            self.patch_rel32(patch, exit_target);
        }
        Ok(true)
    }

    fn emit_print_console(&mut self) {
        self.emit_push_reg(Reg::R14);
        self.emit(b"\x49\x89\xc6"); // mov r14,rax (string object)
        self.emit(b"\x41\x54"); // push r12 (preserve cached first parameter)
        self.emit(b"\x45\x31\xe4"); // xor r12d,r12d (bytes written)
        let loop_start = self.buf.len();
        self.emit(b"\x48\xc7\xc7\x01\x00\x00\x00"); // mov rdi,1 (stdout)
        self.emit(b"\x4b\x8d\x74\x26\x04"); // lea rsi,[r14+r12+4]
        self.emit(b"\x41\x8b\x16"); // mov edx,[r14] (string length)
        self.emit(b"\x4c\x29\xe2"); // sub rdx,r12
        self.emit(b"\xb8\x01\x00\x00\x00"); // mov eax,1 (write)
        self.emit(b"\x0f\x05"); // syscall
        self.emit(b"\x48\x83\xf8\xfc"); // cmp rax,-4 (-EINTR)
        let eintr_back = loop_start as i32 - (self.buf.len() as i32 + 2);
        self.emit(b"\x74"); // je loop
        self.emit(&[eintr_back as u8]);
        self.emit(b"\x48\x85\xc0"); // test rax,rax
        self.emit(b"\x79\x02"); // jns +2
        self.emit(b"\x0f\x0b"); // ud2
        self.emit(b"\x48\x85\xc0"); // test rax,rax
        self.emit(b"\x74\x0b"); // jz done (+11)
        self.emit(b"\x49\x01\xc4"); // add r12,rax
        self.emit(b"\x41\x8b\x16"); // mov edx,[r14]
        self.emit(b"\x49\x39\xd4"); // cmp r12,rdx
        let back = loop_start as i32 - (self.buf.len() as i32 + 2);
        self.emit(b"\x72"); // jb loop
        self.emit(&[back as u8]);
        self.emit(b"\x41\x5c"); // pop r12
        self.emit_pop_reg(Reg::R14);
    }

    fn emit_read_file(&mut self) {
        self.emit_read_file_impl(false);
    }

    fn emit_read_file_at(&mut self) {
        self.emit_read_file_impl(true);
    }

    fn emit_read_file_impl(&mut self, at_dirfd: bool) {
        const MIN_CAPACITY: i32 = 1024 * 1024;
        if at_dirfd {
            self.emit_pop_reg(Reg::Rdx); // directory fd argument, before saving registers
        }
        self.emit_push_reg(Reg::Rbx);
        self.emit_push_reg(Reg::R13);
        self.emit_push_reg(Reg::R14);
        if at_dirfd {
            self.emit(b"\x48\x89\xc3"); // mov rbx,rax (path object)
            self.emit(b"\x49\x89\xd5"); // mov r13,rdx (dirfd until open completes)
        } else {
            self.emit(b"\x48\x89\xc3"); // mov rbx,rax (path object)
        }
        self.emit_path_trap_if_embedded_nul(Reg::Rbx);
        let open_loop = self.buf.len();
        if at_dirfd {
            self.emit(b"\x4c\x89\xef"); // mov rdi,r13 (dirfd)
        } else {
            self.emit(b"\x48\xc7\xc7\x9c\xff\xff\xff"); // mov rdi,-100 (AT_FDCWD)
        }
        self.emit(b"\x48\x8d\x73\x04"); // lea rsi,[rbx+4] (NUL-terminated path bytes)
        self.emit(b"\xba\x00\x00\x08\x00"); // mov edx,524288 (O_RDONLY|O_CLOEXEC)
        self.emit(b"\x45\x31\xd2"); // xor r10d,r10d
        self.emit(b"\xb8\x01\x01\x00\x00"); // mov eax,257 (openat)
        self.emit(b"\x0f\x05"); // syscall
        self.emit(b"\x48\x83\xf8\xfc"); // cmp rax,-4 (-EINTR)
        let open_back = open_loop as i32 - (self.buf.len() as i32 + 2);
        self.emit(b"\x74"); // je open_loop
        self.emit(&[open_back as u8]);
        self.emit(b"\x48\x85\xc0"); // test rax,rax
        self.emit(b"\x79\x02"); // jns +2
        self.emit(b"\x0f\x0b"); // ud2
        self.emit(b"\x49\x89\xc5"); // mov r13,rax (fd)

        // fstat(fd, rsp) gives regular files an exact size. Pseudo-files often
        // report size zero, so retain the historical 1 MiB minimum capacity.
        self.emit(b"\x48\x81\xec\xa0\x00\x00\x00"); // sub rsp,160
        self.emit(b"\x4c\x89\xef"); // mov rdi,r13
        self.emit(b"\x48\x89\xe6"); // mov rsi,rsp
        self.emit(b"\xb8\x05\x00\x00\x00"); // mov eax,5 (fstat)
        self.emit(b"\x0f\x05"); // syscall
        self.emit(b"\x48\x85\xc0"); // test rax,rax
        self.emit(b"\x79\x02"); // jns +2
        self.emit(b"\x0f\x0b"); // ud2
        self.emit(b"\x4c\x8b\x74\x24\x30"); // mov r14,[rsp+48] (st_size)
        self.emit(b"\x48\x81\xc4\xa0\x00\x00\x00"); // add rsp,160

        self.emit(b"\x4c\x89\xf0"); // mov rax,r14
        self.emit(b"\x48\xc7\xc2"); // mov rdx,MIN_CAPACITY
        self.emit(&i32bytes(MIN_CAPACITY));
        self.emit(b"\x48\x85\xc0"); // test rax,rax
        self.emit(b"\x79\x02\x0f\x0b"); // jns +2, otherwise trap
        self.emit(b"\x48\x0f\x44\xc2"); // cmove rax,rdx
        self.emit(b"\x49\x89\xc6"); // mov r14,rax (capacity)
        self.emit(b"\x4c\x89\xfb"); // mov rbx,r15 (output string)
        self.emit(b"\x48\x83\xc0\x05"); // add rax,5 (header + NUL)
        self.emit_reserve_rax();
        self.emit(b"\x41\x54"); // push r12 (preserve cached first parameter)
        self.emit(b"\x45\x31\xe4"); // xor r12d,r12d (bytes read)

        let loop_start = self.buf.len();
        self.emit(b"\x4c\x89\xef"); // mov rdi,r13 (fd)
        self.emit(b"\x4a\x8d\x74\x23\x04"); // lea rsi,[rbx+r12+4]
        self.emit(b"\x4c\x89\xf2"); // mov rdx,r14
        self.emit(b"\x4c\x29\xe2"); // sub rdx,r12
        self.emit(b"\x31\xc0"); // xor eax,eax (read)
        self.emit(b"\x0f\x05"); // syscall
        self.emit(b"\x48\x83\xf8\xfc"); // cmp rax,-4 (-EINTR)
        let read_eintr_back = loop_start as i32 - (self.buf.len() as i32 + 2);
        self.emit(b"\x74"); // je loop_start
        self.emit(&[read_eintr_back as u8]);
        self.emit(b"\x48\x85\xc0"); // test rax,rax
        self.emit(b"\x79\x02"); // jns +2
        self.emit(b"\x0f\x0b"); // ud2
        self.emit(b"\x48\x85\xc0"); // test rax,rax
        self.emit(b"\x74\x08"); // jz done (+8)
        self.emit(b"\x49\x01\xc4"); // add r12,rax
        self.emit(b"\x4d\x39\xf4"); // cmp r12,r14
        let back = loop_start as i32 - (self.buf.len() as i32 + 2);
        self.emit(b"\x72"); // jb loop
        self.emit(&[back as u8]);

        self.emit(b"\x4c\x89\xef"); // mov rdi,r13 (fd)
        self.emit(b"\xb8\x03\x00\x00\x00"); // mov eax,3 (close)
        self.emit(b"\x0f\x05"); // syscall
        self.emit(b"\x44\x89\x23"); // mov [rbx],r12d (string length)
        self.emit(b"\x4a\x8d\x44\x23\x04"); // lea rax,[rbx+r12+4]
        self.emit(b"\xc6\x00\x00"); // mov byte [rax],0
        self.emit(b"\x41\x5c"); // pop r12
        self.emit(b"\x48\x89\xd8"); // mov rax,rbx
        self.emit_pop_reg(Reg::R14);
        self.emit_pop_reg(Reg::R13);
        self.emit_pop_reg(Reg::Rbx);
    }

    fn emit_write_file(&mut self) {
        self.emit_push_reg(Reg::R13);
        self.emit_push_reg(Reg::R14);
        self.emit(b"\x49\x89\xc6"); // mov r14,rax (data object)
        self.emit_path_trap_if_embedded_nul(Reg::Rbx);
        let open_loop = self.buf.len();
        self.emit(b"\x48\xc7\xc7\x9c\xff\xff\xff"); // mov rdi,-100 (AT_FDCWD)
        self.emit(b"\x48\x8d\x73\x04"); // lea rsi,[rbx+4] (path bytes)
        self.emit(b"\xba\x41\x02\x08\x00"); // mov edx,524865 (O_WRONLY|O_CREAT|O_TRUNC|O_CLOEXEC)
        self.emit(b"\x41\xba\xed\x01\x00\x00"); // mov r10d,493 (0755)
        self.emit(b"\xb8\x01\x01\x00\x00"); // mov eax,257 (openat)
        self.emit(b"\x0f\x05"); // syscall
        self.emit(b"\x48\x83\xf8\xfc"); // cmp rax,-4 (-EINTR)
        let open_back = open_loop as i32 - (self.buf.len() as i32 + 2);
        self.emit(b"\x74"); // je open_loop
        self.emit(&[open_back as u8]);
        self.emit(b"\x48\x85\xc0"); // test rax,rax
        self.emit(b"\x79\x02"); // jns +2
        self.emit(b"\x0f\x0b"); // ud2
        self.emit(b"\x49\x89\xc5"); // mov r13,rax (fd)

        self.emit(b"\x41\x54"); // push r12 (preserve cached first parameter)
        self.emit(b"\x45\x31\xe4"); // xor r12d,r12d (bytes written)
        let loop_start = self.buf.len();
        self.emit(b"\x4c\x89\xef"); // mov rdi,r13
        self.emit(b"\x4b\x8d\x74\x26\x04"); // lea rsi,[r14+r12+4]
        self.emit(b"\x41\x8b\x16"); // mov edx,[r14] (data length)
        self.emit(b"\x4c\x29\xe2"); // sub rdx,r12
        self.emit(b"\xb8\x01\x00\x00\x00"); // mov eax,1 (write)
        self.emit(b"\x0f\x05"); // syscall
        self.emit(b"\x48\x83\xf8\xfc"); // cmp rax,-4 (-EINTR)
        let write_eintr_back = loop_start as i32 - (self.buf.len() as i32 + 2);
        self.emit(b"\x74"); // je loop_start
        self.emit(&[write_eintr_back as u8]);
        self.emit(b"\x48\x85\xc0"); // test rax,rax
        self.emit(b"\x79\x02"); // jns +2
        self.emit(b"\x0f\x0b"); // ud2
        self.emit(b"\x48\x85\xc0"); // test rax,rax
        self.emit(b"\x74\x0b"); // jz done (+11)
        self.emit(b"\x49\x01\xc4"); // add r12,rax
        self.emit(b"\x41\x8b\x16"); // mov edx,[r14]
        self.emit(b"\x49\x39\xd4"); // cmp r12,rdx
        let back = loop_start as i32 - (self.buf.len() as i32 + 2);
        self.emit(b"\x72"); // jb loop
        self.emit(&[back as u8]);
        self.emit(b"\x41\x5c"); // pop r12

        self.emit(b"\x4c\x89\xef"); // mov rdi,r13
        self.emit(b"\xb8\x03\x00\x00\x00"); // mov eax,3 (close)
        self.emit(b"\x0f\x05"); // syscall
        self.emit_pop_reg(Reg::R14);
        self.emit_pop_reg(Reg::R13);
    }

    fn emit_bump_alloc(&mut self, bytes: usize) {
        self.emit_mov_rr(Reg::Rax, Reg::R15, true);
        self.emit_reserve_fixed(bytes);
    }

    // Only cursor advances go through these helpers. No load or store may
    // use a newly reserved object until the end has passed both checks.
    fn emit_reserve_fixed(&mut self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        if bytes as u64 > DIRECT_NATIVE_HEAP_MEMSZ {
            self.emit(b"\x0f\x0b"); // cannot fit, even in an empty heap
            return;
        }
        self.emit_alu_r_imm(AluOp::Add, Reg::R15, bytes as i32, true);
        // Both operands fit in 31 bits. The fixed-size add cannot wrap.
        self.emit_heap_limit(Reg::R15);
    }

    fn emit_reserve_rax(&mut self) {
        self.emit_alu_rr(AluOp::Add, Reg::R15, Reg::Rax, true);
        self.emit_checked_heap_end(Reg::R15);
    }

    fn emit_checked_heap_end(&mut self, end: Reg) {
        self.emit(b"\x73\x02\x0f\x0b"); // jnc +2, trap on unsigned wrap
        self.emit_heap_limit(end);
    }

    fn emit_heap_limit(&mut self, end: Reg) {
        const { assert!(DIRECT_NATIVE_HEAP_END <= i32::MAX as u64) }
        self.emit_alu_r_imm(AluOp::Cmp, end, DIRECT_NATIVE_HEAP_END as i32, true);
        self.emit(b"\x76\x02\x0f\x0b"); // jbe +2, allow an exact fit
    }

    fn patch_rel32(&mut self, pos: usize, target: usize) {
        let rel = target as i32 - (pos as i32 + 4);
        self.buf[pos..pos + 4].copy_from_slice(&i32bytes(rel));
    }

    fn emit_string_eq(&mut self) {
        self.emit(b"\x8b\x0b"); // mov ecx,[rbx] (left length)
        self.emit(b"\x3b\x08"); // cmp ecx,[rax] (right length)
        self.emit(b"\x0f\x85");
        let length_ne_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        self.emit(b"\x31\xd2"); // xor edx,edx
        let loop_start = self.buf.len();
        self.emit(b"\x48\x39\xca"); // cmp rdx,rcx
        self.emit(b"\x0f\x83");
        let equal_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        self.emit(b"\x44\x8a\x44\x13\x04"); // mov r8b,[rbx+rdx+4]
        self.emit(b"\x44\x3a\x44\x10\x04"); // cmp r8b,[rax+rdx+4]
        self.emit(b"\x0f\x85");
        let byte_ne_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        self.emit(b"\x48\xff\xc2"); // inc rdx
        self.emit(b"\xe9");
        let back = loop_start as i32 - (self.buf.len() as i32 + 4);
        self.emit(&i32bytes(back));

        let equal_target = self.buf.len();
        self.patch_rel32(equal_patch, equal_target);
        self.mov_rax_imm(1);
        self.emit(b"\xe9");
        let end_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");

        let not_equal_target = self.buf.len();
        self.patch_rel32(length_ne_patch, not_equal_target);
        self.patch_rel32(byte_ne_patch, not_equal_target);
        self.emit(b"\x48\x31\xc0"); // xor rax,rax

        let end_target = self.buf.len();
        self.patch_rel32(end_patch, end_target);
    }

    fn emit_string_concat(&mut self) {
        self.emit(b"\x48\x89\xc6"); // mov rsi,rax (right string)
        self.emit(b"\x8b\x0b"); // mov ecx,[rbx] (left length)
        self.emit(b"\x8b\x16"); // mov edx,[rsi] (right length)
        self.emit(b"\x41\x89\xc8"); // mov r8d,ecx
        self.emit_alu_rr(AluOp::Add, Reg::R8, Reg::Rdx, true);
        self.emit_mov_rr(Reg::Rax, Reg::R8, true);
        self.emit_alu_r_imm(AluOp::Add, Reg::Rax, 5, true); // header + NUL
        self.emit(b"\x4d\x89\xf9"); // mov r9,r15
        self.emit_reserve_rax();
        self.emit(b"\x45\x89\x01"); // mov [r9],r8d
        self.emit(b"\x49\x8d\x7c\x09\x04"); // lea rdi,[r9+rcx+4] (right destination)

        self.emit(b"\x45\x31\xd2"); // xor r10d,r10d
        let left_loop = self.buf.len();
        self.emit(b"\x49\x39\xca"); // cmp r10,rcx
        self.emit(b"\x0f\x83");
        let left_done_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        self.emit(b"\x46\x8a\x5c\x13\x04"); // mov r11b,[rbx+r10+4]
        self.emit(b"\x47\x88\x5c\x11\x04"); // mov [r9+r10+4],r11b
        self.emit(b"\x49\x83\xc2\x01"); // add r10,1
        self.emit(b"\xe9");
        let left_back = left_loop as i32 - (self.buf.len() as i32 + 4);
        self.emit(&i32bytes(left_back));
        let left_done = self.buf.len();
        self.patch_rel32(left_done_patch, left_done);

        self.emit(b"\x45\x31\xd2"); // xor r10d,r10d
        let right_loop = self.buf.len();
        self.emit(b"\x49\x39\xd2"); // cmp r10,rdx
        self.emit(b"\x0f\x83");
        let right_done_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        self.emit(b"\x46\x8a\x5c\x16\x04"); // mov r11b,[rsi+r10+4]
        self.emit(b"\x46\x88\x1c\x17"); // mov [rdi+r10],r11b
        self.emit(b"\x49\x83\xc2\x01"); // add r10,1
        self.emit(b"\xe9");
        let right_back = right_loop as i32 - (self.buf.len() as i32 + 4);
        self.emit(&i32bytes(right_back));
        let right_done = self.buf.len();
        self.patch_rel32(right_done_patch, right_done);

        self.emit(b"\x4b\x8d\x44\x01\x04"); // lea rax,[r9+r8+4]
        self.emit(b"\xc6\x00\x00"); // mov byte [rax],0
        self.emit(b"\x4c\x89\xc8"); // mov rax,r9
    }

    fn emit_substring(&mut self) {
        self.emit(b"\x48\x85\xd2"); // test rdx,rdx (start)
        self.emit(b"\x79\x02"); // jns +2
        self.emit(b"\x0f\x0b"); // ud2
        self.emit(b"\x48\x85\xc0"); // test rax,rax (length)
        self.emit(b"\x79\x02"); // jns +2
        self.emit(b"\x0f\x0b"); // ud2
        self.emit(b"\x49\x89\xd0"); // mov r8,rdx
        self.emit(b"\x49\x01\xc0"); // add r8,rax (end)
        self.emit(b"\x8b\x0b"); // mov ecx,[rbx] (source length)
        self.emit(b"\x49\x39\xc8"); // cmp r8,rcx
        self.emit(b"\x76\x02"); // jbe +2
        self.emit(b"\x0f\x0b"); // ud2

        self.emit(b"\x41\x89\xc0"); // mov r8d,eax (substring length)
        self.emit_alu_r_imm(AluOp::Add, Reg::Rax, 5, true); // header + NUL
        self.emit(b"\x4d\x89\xf9"); // mov r9,r15
        self.emit_reserve_rax();
        self.emit(b"\x45\x89\x01"); // mov [r9],r8d
        self.emit(b"\x48\x8d\x74\x13\x04"); // lea rsi,[rbx+rdx+4]

        self.emit(b"\x45\x31\xd2"); // xor r10d,r10d
        let loop_start = self.buf.len();
        self.emit(b"\x4d\x39\xc2"); // cmp r10,r8
        self.emit(b"\x0f\x83");
        let done_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        self.emit(b"\x46\x8a\x1c\x16"); // mov r11b,[rsi+r10]
        self.emit(b"\x47\x88\x5c\x11\x04"); // mov [r9+r10+4],r11b
        self.emit(b"\x49\x83\xc2\x01"); // add r10,1
        self.emit(b"\xe9");
        let back = loop_start as i32 - (self.buf.len() as i32 + 4);
        self.emit(&i32bytes(back));
        let done = self.buf.len();
        self.patch_rel32(done_patch, done);

        self.emit(b"\x4b\x8d\x44\x01\x04"); // lea rax,[r9+r8+4]
        self.emit(b"\xc6\x00\x00"); // mov byte [rax],0
        self.emit(b"\x4c\x89\xc8"); // mov rax,r9
    }

    fn emit_arg_count(&mut self) {
        self.emit(b"\x8b\x04\x25"); // mov eax,[ABS argc]
        self.emit(&(0x500000u32).to_le_bytes());
    }

    fn emit_vdso_probe_clock_gettime(&mut self) {
        // Lazily probes auxv AT_SYSINFO_EHDR (33) once per process using a
        // 3-state atomic write-once protocol at [0x504018]:
        //   0 = unprobed, 1 = probing (in progress), 2 = ready (published).
        // Caches __vdso_clock_gettime at [0x504010] before releasing state = 2.
        // Fast path on x86-64 TSO is a single plain compare (zero lock overhead).
        // Preserves rbx, r12, r13, r14, rbp, r15.
        self.emit(b"\x83\x3c\x25"); // cmp dword [ABS 0x504018], 2 (TSO acquire load)
        self.emit(&(0x504018u32).to_le_bytes());
        self.emit(b"\x02");
        self.emit(b"\x0f\x84"); // je already_probed
        let already_probed_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");

        // Atomically claim probe ownership: 0 -> 1.
        self.emit(b"\x31\xc0"); // xor eax,eax
        self.emit(b"\xb9\x01\x00\x00\x00"); // mov ecx,1
        self.emit(b"\xf0\x0f\xb1\x0c\x25"); // lock cmpxchg dword [ABS 0x504018], ecx
        self.emit(&(0x504018u32).to_le_bytes());
        self.emit(b"\x0f\x85"); // jne already_probed (lost race: state is 1 or 2)
        let lost_race_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");

        self.emit_push_reg(Reg::Rbx);
        self.emit_push_reg(Reg::R12);
        self.emit_push_reg(Reg::R13);
        self.emit_push_reg(Reg::R14);

        // rbx = argv, rax = argc; if argv == 0 -> done
        self.emit(b"\x48\x8b\x1c\x25"); // mov rbx,[ABS 0x500008]
        self.emit(&(0x500008u32).to_le_bytes());
        self.emit(b"\x48\x85\xdb"); // test rbx,rbx
        self.emit(b"\x0f\x84"); // je probe_done
        let fail0 = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");

        self.emit(b"\x8b\x04\x25"); // mov eax,[ABS 0x500000]
        self.emit(&(0x500000u32).to_le_bytes());
        self.emit(b"\x48\x63\xc0"); // movsxd rax,eax
        self.emit(b"\x48\x8d\x5c\xc3\x08"); // lea rbx,[rbx+rax*8+8] (envp)

        // Skip envp until NULL
        let env_loop = self.buf.len();
        self.emit(b"\x48\x8b\x03"); // mov rax,[rbx]
        self.emit(b"\x48\x83\xc3\x08"); // add rbx,8
        self.emit(b"\x48\x85\xc0"); // test rax,rax
        let env_back = env_loop as i32 - (self.buf.len() as i32 + 2);
        self.emit(b"\x75"); // jne env_loop
        self.emit(&[env_back as u8]);

        // rbx now points to auxv; scan (type, val) pairs for AT_SYSINFO_EHDR (33)
        let aux_loop = self.buf.len();
        self.emit(b"\x48\x8b\x03"); // mov rax,[rbx]
        self.emit(b"\x48\x85\xc0"); // test rax,rax
        self.emit(b"\x0f\x84"); // je probe_done
        let fail1 = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        self.emit(b"\x48\x83\xf8\x21"); // cmp rax,33
        self.emit(b"\x74\x06"); // je found_ehdr (+6)
        self.emit(b"\x48\x83\xc3\x10"); // add rbx,16
        let aux_back = aux_loop as i32 - (self.buf.len() as i32 + 2);
        self.emit(b"\xeb"); // jmp aux_loop
        self.emit(&[aux_back as u8]);

        // found_ehdr: rbx = vdso_base
        self.emit(b"\x48\x8b\x5b\x08"); // mov rbx,[rbx+8]
        self.emit(b"\x48\x85\xdb"); // test rbx,rbx
        self.emit(b"\x0f\x84"); // je probe_done
        let fail2 = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        self.emit(b"\x81\x3b\x7f\x45\x4c\x46"); // cmp dword [rbx], 0x464c457f
        self.emit(b"\x0f\x85"); // jne probe_done
        let fail3 = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");

        // Parse program headers:
        // r12 = load_bias (init vdso_base), r13 = dyn_vaddr (init 0), r14 = bias_set (0)
        // rcx = phdr ptr (rbx + [rbx+32]), r8 = e_phentsize, r9 = e_phnum
        self.emit(b"\x49\x89\xdc"); // mov r12,rbx
        self.emit(b"\x45\x31\xed"); // xor r13d,r13d
        self.emit(b"\x45\x31\xf6"); // xor r14d,r14d
        self.emit(b"\x48\x8b\x4b\x20"); // mov rcx,[rbx+32] (e_phoff)
        self.emit(b"\x48\x01\xd9"); // add rcx,rbx
        self.emit(b"\x44\x0f\xb7\x43\x36"); // movzx r8d,word [rbx+54] (e_phentsize)
        self.emit(b"\x44\x0f\xb7\x4b\x38"); // movzx r9d,word [rbx+56] (e_phnum)

        let phdr_loop = self.buf.len();
        self.emit(b"\x4d\x85\xc9"); // test r9,r9
        self.emit(b"\x0f\x84"); // je phdr_done
        let phdr_done_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");

        self.emit(b"\x8b\x01"); // mov eax,[rcx] (p_type)
        self.emit(b"\x83\xf8\x01"); // cmp eax,1 (PT_LOAD)
        self.emit(b"\x0f\x85"); // jne check_dyn
        let check_dyn_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        self.emit(b"\x4d\x85\xf6"); // test r14,r14
        self.emit(b"\x0f\x85"); // jne phdr_next
        let pn1 = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        self.emit(b"\x48\x83\x79\x08\x00"); // cmp qword [rcx+8],0
        self.emit(b"\x0f\x85"); // jne phdr_next
        let pn2 = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        self.emit(b"\x49\x89\xdc"); // mov r12,rbx
        self.emit(b"\x4c\x2b\x61\x10"); // sub r12,[rcx+16]
        self.emit(b"\x41\xbe\x01\x00\x00\x00"); // mov r14d,1
        self.emit(b"\xe9"); // jmp phdr_next
        let pn3 = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");

        let check_dyn = self.buf.len();
        self.patch_rel32(check_dyn_patch, check_dyn);
        self.emit(b"\x83\xf8\x02"); // cmp eax,2 (PT_DYNAMIC)
        self.emit(b"\x0f\x85"); // jne phdr_next
        let pn4 = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        self.emit(b"\x4c\x8b\x69\x10"); // mov r13,[rcx+16] (p_vaddr)

        let phdr_next = self.buf.len();
        self.patch_rel32(pn1, phdr_next);
        self.patch_rel32(pn2, phdr_next);
        self.patch_rel32(pn3, phdr_next);
        self.patch_rel32(pn4, phdr_next);
        self.emit(b"\x4c\x01\xc1"); // add rcx,r8
        self.emit(b"\x49\xff\xc9"); // dec r9
        self.emit(b"\xe9"); // jmp phdr_loop
        let phdr_back = phdr_loop as i32 - (self.buf.len() as i32 + 4);
        self.emit(&i32bytes(phdr_back));

        let phdr_done = self.buf.len();
        self.patch_rel32(phdr_done_patch, phdr_done);
        self.emit(b"\x4d\x85\xed"); // test r13,r13
        self.emit(b"\x0f\x84"); // je probe_done
        let fail4 = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");

        // Walk PT_DYNAMIC at r12 + r13:
        // rbx = strtab, r14 = symtab, r8 = hashtab
        self.emit(b"\x4d\x01\xe5"); // add r13,r12 (dyn ptr)
        self.emit(b"\x31\xdb"); // xor ebx,ebx (strtab)
        self.emit(b"\x45\x31\xf6"); // xor r14d,r14d (symtab)
        self.emit(b"\x45\x31\xc0"); // xor r8d,r8d (hashtab)

        let dyn_loop = self.buf.len();
        self.emit(b"\x49\x8b\x45\x00"); // mov rax,[r13] (d_tag)
        self.emit(b"\x48\x85\xc0"); // test rax,rax
        self.emit(b"\x0f\x84"); // je dyn_done
        let dyn_done_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        self.emit(b"\x49\x8b\x55\x08"); // mov rdx,[r13+8] (d_val)
        self.emit(b"\x48\x83\xf8\x04"); // cmp rax,4 (DT_HASH)
        self.emit(b"\x4c\x0f\x44\xc2"); // cmove r8,rdx
        self.emit(b"\x48\x83\xf8\x05"); // cmp rax,5 (DT_STRTAB)
        self.emit(b"\x48\x0f\x44\xda"); // cmove rbx,rdx
        self.emit(b"\x48\x83\xf8\x06"); // cmp rax,6 (DT_SYMTAB)
        self.emit(b"\x4c\x0f\x44\xf2"); // cmove r14,rdx
        self.emit(b"\x49\x83\xc5\x10"); // add r13,16
        self.emit(b"\xe9"); // jmp dyn_loop
        let dyn_back = dyn_loop as i32 - (self.buf.len() as i32 + 4);
        self.emit(&i32bytes(dyn_back));

        let dyn_done = self.buf.len();
        self.patch_rel32(dyn_done_patch, dyn_done);
        self.emit(b"\x48\x85\xdb"); // test rbx,rbx
        self.emit(b"\x0f\x84"); // je probe_done
        let fail5 = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        self.emit(b"\x4d\x85\xf6"); // test r14,r14
        self.emit(b"\x0f\x84"); // je probe_done
        let fail6 = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        self.emit(b"\x4d\x85\xc0"); // test r8,r8
        self.emit(b"\x0f\x84"); // je probe_done
        let fail7 = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");

        // Adjust strtab/symtab/hashtab by load_bias (r12)
        self.emit(b"\x4c\x01\xe3"); // add rbx,r12 (strtab)
        self.emit(b"\x4d\x01\xe6"); // add r14,r12 (symtab)
        self.emit(b"\x4d\x01\xe0"); // add r8,r12 (hashtab)
        self.emit(b"\x41\x8b\x48\x04"); // mov ecx,[r8+4] (nchains)

        let sym_loop = self.buf.len();
        self.emit(b"\x85\xc9"); // test ecx,ecx
        self.emit(b"\x0f\x84"); // je probe_done
        let fail8 = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");

        self.emit(b"\x49\x8b\x46\x08"); // mov rax,[r14+8] (st_value)
        self.emit(b"\x48\x85\xc0"); // test rax,rax
        self.emit(b"\x0f\x84"); // je sym_next
        let sn1 = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");

        self.emit(b"\x41\x8b\x36"); // mov esi,[r14] (st_name)
        self.emit(b"\x48\x01\xde"); // add rsi,rbx (name ptr)

        // Compare against "__vdso_clock_gettime\0" (21 bytes)
        self.emit(b"\x48\xba"); // movabs rdx, "__vdso_c"
        self.emit(b"__vdso_c");
        self.emit(b"\x48\x39\x16"); // cmp [rsi],rdx
        self.emit(b"\x0f\x85"); // jne sym_next
        let sn2 = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");

        self.emit(b"\x48\xba"); // movabs rdx, "lock_get"
        self.emit(b"lock_get");
        self.emit(b"\x48\x39\x56\x08"); // cmp [rsi+8],rdx
        self.emit(b"\x0f\x85"); // jne sym_next
        let sn3 = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");

        self.emit(b"\x81\x7e\x10"); // cmp dword [rsi+16], "time"
        self.emit(b"time");
        self.emit(b"\x0f\x85"); // jne sym_next
        let sn4 = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");

        self.emit(b"\x80\x7e\x14\x00"); // cmp byte [rsi+20], 0
        self.emit(b"\x0f\x85"); // jne sym_next
        let sn5 = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");

        // Match! Store load_bias + st_value into [0x504010]
        self.emit(b"\x4c\x01\xe0"); // add rax,r12
        self.emit(b"\x48\x89\x04\x25"); // mov [ABS 0x504010], rax
        self.emit(&(0x504010u32).to_le_bytes());
        self.emit(b"\xe9"); // jmp probe_done
        let found_done = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");

        let sym_next = self.buf.len();
        self.patch_rel32(sn1, sym_next);
        self.patch_rel32(sn2, sym_next);
        self.patch_rel32(sn3, sym_next);
        self.patch_rel32(sn4, sym_next);
        self.patch_rel32(sn5, sym_next);
        self.emit(b"\x49\x83\xc6\x18"); // add r14,24 (sizeof(Elf64_Sym))
        self.emit(b"\xff\xc9"); // dec ecx
        self.emit(b"\xe9"); // jmp sym_loop
        let sym_back = sym_loop as i32 - (self.buf.len() as i32 + 4);
        self.emit(&i32bytes(sym_back));

        let probe_done = self.buf.len();
        for p in [fail0, fail1, fail2, fail3, fail4, fail5, fail6, fail7, fail8, found_done] {
            self.patch_rel32(p, probe_done);
        }
        // Release-publish state = 2 (x86-64 TSO orders [0x504010] store before this store)
        self.emit(b"\xc7\x04\x25"); // mov dword [ABS 0x504018], 2
        self.emit(&(0x504018u32).to_le_bytes());
        self.emit(&2u32.to_le_bytes());
        self.emit_pop_reg(Reg::R14);
        self.emit_pop_reg(Reg::R13);
        self.emit_pop_reg(Reg::R12);
        self.emit_pop_reg(Reg::Rbx);

        let already_probed = self.buf.len();
        self.patch_rel32(already_probed_patch, already_probed);
        self.patch_rel32(lost_race_patch, already_probed);
    }

    fn emit_sys_clock_gettime_ns(&mut self) {
        // Input: eax = clock_id (i32). Output: rax = ns (>=0) or -errno.
        self.emit_push_reg(Reg::Rbx);
        self.emit(b"\x89\xc3"); // mov ebx,eax (save clock_id across vDSO probe)
        self.emit_vdso_probe_clock_gettime();
        self.emit(b"\x48\x89\xe0"); // mov rax,rsp (save original rsp)
        self.emit(b"\x50"); // push orig_rsp
        self.emit(b"\x48\x83\xec\x20"); // sub rsp,32
        self.emit(b"\x48\x83\xe4\xf0"); // and rsp,-16 (16-byte align for vDSO SysV call)
        self.emit(b"\x48\x89\x44\x24\x10"); // mov [rsp+16],rax (save orig_rsp)

        // Only read [0x504010] once state == 2 (TSO acquire); concurrent callers
        // seeing state == 1 fall back cleanly to SYS_clock_gettime without racing.
        self.emit(b"\x83\x3c\x25"); // cmp dword [ABS 0x504018], 2
        self.emit(&(0x504018u32).to_le_bytes());
        self.emit(b"\x02");
        self.emit(b"\x0f\x85"); // jne use_syscall
        let not_ready_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");

        self.emit(b"\x48\x8b\x04\x25"); // mov rax,[ABS 0x504010] (vdso fn ptr)
        self.emit(&(0x504010u32).to_le_bytes());
        self.emit(b"\x48\x85\xc0"); // test rax,rax
        self.emit(b"\x0f\x84"); // je use_syscall
        let use_syscall_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");

        // Call vDSO __vdso_clock_gettime(edi = clock_id, rsi = &timespec)
        self.emit(b"\x89\xdf"); // mov edi,ebx
        self.emit(b"\x48\x89\xe6"); // mov rsi,rsp
        self.emit(b"\xff\xd0"); // call rax
        self.emit(b"\x48\x63\xc0"); // movsxd rax,eax
        self.emit(b"\xe9"); // jmp check_rc
        let check_rc_from_vdso = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");

        let use_syscall = self.buf.len();
        self.patch_rel32(not_ready_patch, use_syscall);
        self.patch_rel32(use_syscall_patch, use_syscall);
        self.emit(b"\x48\x63\xfb"); // movsxd rdi,ebx (clock_id)
        self.emit(b"\x48\x89\xe6"); // mov rsi,rsp
        self.emit(b"\xb8\xe4\x00\x00\x00"); // mov eax,228 (SYS_clock_gettime)
        self.emit(b"\x0f\x05"); // syscall

        let check_rc = self.buf.len();
        self.patch_rel32(check_rc_from_vdso, check_rc);
        self.emit(b"\x48\x3d\x01\xf0\xff\xff"); // cmp rax,-4095
        self.emit(b"\x73\x10"); // jae done_clock (+16)
        self.emit(b"\x48\x8b\x04\x24"); // mov rax,[rsp] (tv_sec, 4 bytes)
        self.emit(b"\x48\x69\xc0\x00\xca\x9a\x3b"); // imul rax,rax,1000000000 (7 bytes)
        self.emit(b"\x48\x03\x44\x24\x08"); // add rax,[rsp+8] (tv_nsec, 5 bytes) -> 4+7+5 = 16!

        self.emit(b"\x48\x8b\x64\x24\x10"); // mov rsp,[rsp+16] (restore orig_rsp)
        self.emit_pop_reg(Reg::Rbx);
    }

    fn emit_clock_monotonic_ns(&mut self) {
        self.emit(b"\xb8\x01\x00\x00\x00"); // mov eax,1 (CLOCK_MONOTONIC)
        self.emit_sys_clock_gettime_ns();
        self.emit(b"\x48\x3d\x01\xf0\xff\xff"); // cmp rax,-4095
        self.emit(b"\x72\x02"); // jb +2
        self.emit(b"\x0f\x0b"); // ud2
    }

    fn emit_sys_is_err(&mut self) {
        self.emit(b"\x48\x3d\x01\xf0\xff\xff"); // cmp rax,-4095
        self.emit(b"\x0f\x93\xc0"); // setae al
        self.emit(b"\x0f\xb6\xc0"); // movzx eax,al
    }

    fn emit_sys_errno(&mut self) {
        self.emit(b"\x31\xc9"); // xor ecx,ecx
        self.emit(b"\x89\xc2"); // mov edx,eax
        self.emit(b"\xf7\xda"); // neg edx
        self.emit(b"\x48\x3d\x01\xf0\xff\xff"); // cmp rax,-4095
        self.emit(b"\x0f\x43\xca"); // cmovae ecx,edx
        self.emit(b"\x89\xc8"); // mov eax,ecx
    }

    /// Scan the length-prefixed bytes of a Heme string and branch when a NUL
    /// occurs before the declared end. Linux path syscalls consume C strings;
    /// silently passing an embedded NUL would truncate the user-visible path.
    /// Input: path object register. Clobbers r11 and flags only.
    fn emit_path_embedded_nul_check(&mut self, path: Reg) -> usize {
        self.emit_push_reg(Reg::Rbx);
        self.emit_push_reg(Reg::Rcx);
        self.emit_mov_rr(Reg::Rbx, path, true);
        self.emit_load_mem(Reg::Rcx, Reg::Rbx, 0, false); // len, zero-extended
        self.emit_alu_rr(AluOp::Xor, Reg::R11, Reg::R11, false);

        let scan_loop = self.buf.len();
        self.emit_alu_rr(AluOp::Cmp, Reg::R11, Reg::Rcx, true);
        let valid_patch = self.emit_jcc32(0x83); // jae valid
        self.emit(b"\x42\x80\x7c\x1b\x04\x00"); // cmp byte [rbx+r11+4],0
        let embedded_patch = self.emit_jcc32(0x84); // je embedded
        self.emit_alu_r_imm(AluOp::Add, Reg::R11, 1, true);
        self.emit(b"\xe9");
        let scan_back = scan_loop as i32 - (self.buf.len() as i32 + 4);
        self.emit(&i32bytes(scan_back));

        let valid = self.buf.len();
        self.patch_rel32(valid_patch, valid);
        self.emit_alu_rr(AluOp::Xor, Reg::R11, Reg::R11, false);
        let restore_patch = self.emit_jmp32();

        let embedded = self.buf.len();
        self.patch_rel32(embedded_patch, embedded);
        self.emit_mov_r_imm(Reg::R11, 1, false);

        let restore = self.buf.len();
        self.patch_rel32(restore_patch, restore);
        self.emit_pop_reg(Reg::Rcx);
        self.emit_pop_reg(Reg::Rbx);
        self.emit_test_rr(Reg::R11, Reg::R11, false);
        self.emit_jcc32(0x85) // jne embedded-nul error path
    }

    fn emit_path_trap_if_embedded_nul(&mut self, path: Reg) {
        let invalid = self.emit_path_embedded_nul_check(path);
        let valid_patch = self.emit_jmp32();
        let invalid_target = self.buf.len();
        self.patch_rel32(invalid, invalid_target);
        self.emit(b"\x0f\x0b"); // ud2
        let valid = self.buf.len();
        self.patch_rel32(valid_patch, valid);
    }

    /// Trap before a caller-controlled syscall buffer allocation can run past
    /// the direct-native backend's fixed static heap reservation.
    /// Input: rax = allocation size. Leaves the end in r8, clobbers flags.
    fn emit_static_heap_allocation_guard(&mut self) {
        self.emit(b"\x4d\x89\xf8"); // mov r8,r15
        self.emit_alu_rr(AluOp::Add, Reg::R8, Reg::Rax, true);
        self.emit_checked_heap_end(Reg::R8);
    }

    fn emit_sys_openat(&mut self) {
        // Stack: [dirfd, path, flags]; rax = mode
        self.emit(b"\x41\x89\xc2"); // mov r10d,eax (mode)
        self.emit(b"\x5a"); // pop rdx (flags)
        self.emit(b"\x48\x63\xd2"); // movsxd rdx,edx
        self.emit(b"\x5e"); // pop rsi (path)
        self.emit(b"\x5f"); // pop rdi (dirfd)
        self.emit(b"\x48\x63\xff"); // movsxd rdi,edi
        let invalid_path = self.emit_path_embedded_nul_check(Reg::Rsi);
        self.emit(b"\x48\x83\xc6\x04"); // add rsi,4 (NUL-terminated bytes)
        let loop_start = self.buf.len();
        self.emit(b"\xb8\x01\x01\x00\x00"); // mov eax,257 (SYS_openat)
        self.emit(b"\x0f\x05"); // syscall
        self.emit(b"\x48\x83\xf8\xfc"); // cmp rax,-4 (-EINTR)
        let back = loop_start as i32 - (self.buf.len() as i32 + 2);
        self.emit(b"\x74"); // je loop_start
        self.emit(&[back as u8]);
        let done_patch = self.emit_jmp32();

        let invalid_target = self.buf.len();
        self.patch_rel32(invalid_path, invalid_target);
        self.emit_mov_r_imm(Reg::Rax, -22, true); // -EINVAL

        let done = self.buf.len();
        self.patch_rel32(done_patch, done);
    }

    fn emit_sys_openat_ptr(&mut self) {
        // Stack: [dirfd, pathptr, flags]; rax = mode. pathptr is already NUL-terminated data.
        self.emit(b"\x41\x89\xc2"); // mov r10d,eax (mode)
        self.emit(b"\x5a"); // pop rdx (flags)
        self.emit(b"\x48\x63\xd2"); // movsxd rdx,edx
        self.emit(b"\x5e"); // pop rsi (raw path pointer)
        self.emit(b"\x5f"); // pop rdi (dirfd)
        self.emit(b"\x48\x63\xff"); // movsxd rdi,edi
        let loop_start = self.buf.len();
        self.emit(b"\xb8\x01\x01\x00\x00"); // mov eax,257 (SYS_openat)
        self.emit(b"\x0f\x05"); // syscall
        self.emit(b"\x48\x83\xf8\xfc"); // cmp rax,-4 (-EINTR)
        let back = loop_start as i32 - (self.buf.len() as i32 + 2);
        self.emit(b"\x74"); // je loop_start
        self.emit(&[back as u8]);
    }

    fn emit_sys_close(&mut self) {
        self.emit(b"\x48\x63\xf8"); // movsxd rdi,eax
        self.emit(b"\xb8\x03\x00\x00\x00"); // mov eax,3 (SYS_close)
        self.emit(b"\x0f\x05"); // syscall
    }

    fn emit_sys_lseek(&mut self) {
        // Stack: [fd, offset]; rax = whence
        self.emit(b"\x48\x63\xd0"); // movsxd rdx,eax (whence)
        self.emit(b"\x5e"); // pop rsi (offset)
        self.emit(b"\x5f"); // pop rdi (fd)
        self.emit(b"\x48\x63\xff"); // movsxd rdi,edi
        self.emit(b"\xb8\x08\x00\x00\x00"); // mov eax,8 (SYS_lseek)
        self.emit(b"\x0f\x05"); // syscall
    }

    fn emit_sys_fstat_size(&mut self) {
        self.emit(b"\x48\x81\xec\xa0\x00\x00\x00"); // sub rsp,160
        self.emit(b"\x48\x63\xf8"); // movsxd rdi,eax
        self.emit(b"\x48\x89\xe6"); // mov rsi,rsp
        self.emit(b"\xb8\x05\x00\x00\x00"); // mov eax,5 (SYS_fstat)
        self.emit(b"\x0f\x05"); // syscall
        self.emit(b"\x48\x3d\x01\xf0\xff\xff"); // cmp rax,-4095
        self.emit(b"\x73\x05"); // jae done (+5)
        self.emit(b"\x48\x8b\x44\x24\x30"); // mov rax,[rsp+48] (st_size)
        self.emit(b"\x48\x81\xc4\xa0\x00\x00\x00"); // add rsp,160
    }

    fn emit_sys_openat2(&mut self) {
        // Stack: [dirfd, path, flags, mode]; rax = resolve.
        self.emit_mov_rr(Reg::R8, Reg::Rax, true); // resolve
        self.emit_pop_reg(Reg::Rcx); // mode
        self.emit_pop_reg(Reg::R9); // flags
        self.emit_pop_reg(Reg::Rsi); // path object
        self.emit_pop_reg(Reg::Rdi); // dirfd
        self.emit_movsxd_rr(Reg::Rdi, Reg::Rdi);
        let invalid_path = self.emit_path_embedded_nul_check(Reg::Rsi);
        self.emit_alu_r_imm(AluOp::Add, Reg::Rsi, 4, true);
        self.emit(b"\x48\x83\xec\x18"); // sub rsp,24
        self.emit_store_mem(Reg::Rsp, 0, Reg::R9, true); // open_how.flags
        self.emit_store_mem(Reg::Rsp, 8, Reg::Rcx, true); // open_how.mode
        self.emit_store_mem(Reg::Rsp, 16, Reg::R8, true); // open_how.resolve
        self.emit_mov_rr(Reg::Rdx, Reg::Rsp, true); // open_how pointer
        self.emit_mov_r_imm(Reg::R10, 24, false); // sizeof(struct open_how)
        let loop_start = self.buf.len();
        self.emit_syscall_once(437); // openat2
        self.emit(b"\x48\x83\xf8\xfc"); // cmp rax,-4 (-EINTR)
        let back = loop_start as i32 - (self.buf.len() as i32 + 2);
        self.emit(b"\x74");
        self.emit(&[back as u8]);
        self.emit(b"\x48\x83\xc4\x18"); // add rsp,24
        let done_patch = self.emit_jmp32();

        let invalid_target = self.buf.len();
        self.patch_rel32(invalid_path, invalid_target);
        self.emit_mov_r_imm(Reg::Rax, -22, true); // -EINVAL

        let done = self.buf.len();
        self.patch_rel32(done_patch, done);
    }

    fn emit_sys_openat2_ptr(&mut self) {
        // Stack: [dirfd, pathptr, flags, mode]; rax = resolve. pathptr is already NUL-terminated data.
        self.emit_mov_rr(Reg::R8, Reg::Rax, true); // resolve
        self.emit_pop_reg(Reg::Rcx); // mode
        self.emit_pop_reg(Reg::R9); // flags
        self.emit_pop_reg(Reg::Rsi); // raw path pointer
        self.emit_pop_reg(Reg::Rdi); // dirfd
        self.emit_movsxd_rr(Reg::Rdi, Reg::Rdi);
        self.emit(b"\x48\x83\xec\x18"); // sub rsp,24
        self.emit_store_mem(Reg::Rsp, 0, Reg::R9, true); // open_how.flags
        self.emit_store_mem(Reg::Rsp, 8, Reg::Rcx, true); // open_how.mode
        self.emit_store_mem(Reg::Rsp, 16, Reg::R8, true); // open_how.resolve
        self.emit_mov_rr(Reg::Rdx, Reg::Rsp, true); // open_how pointer
        self.emit_mov_r_imm(Reg::R10, 24, false); // sizeof(struct open_how)
        let loop_start = self.buf.len();
        self.emit_syscall_once(437); // openat2
        self.emit(b"\x48\x83\xf8\xfc"); // cmp rax,-4 (-EINTR)
        let back = loop_start as i32 - (self.buf.len() as i32 + 2);
        self.emit(b"\x74");
        self.emit(&[back as u8]);
        self.emit(b"\x48\x83\xc4\x18"); // add rsp,24
    }

    fn emit_sys_mkdirat(&mut self) {
        // Stack: [dirfd, path]; rax = mode.
        self.emit_mov_rr(Reg::Rdx, Reg::Rax, false);
        self.emit_pop_reg(Reg::Rsi);
        self.emit_pop_reg(Reg::Rdi);
        self.emit_movsxd_rr(Reg::Rdi, Reg::Rdi);
        let invalid_path = self.emit_path_embedded_nul_check(Reg::Rsi);
        self.emit_alu_r_imm(AluOp::Add, Reg::Rsi, 4, true);
        self.emit_syscall_once(258);
        let done_patch = self.emit_jmp32();

        let invalid_target = self.buf.len();
        self.patch_rel32(invalid_path, invalid_target);
        self.emit_mov_r_imm(Reg::Rax, -22, true); // -EINVAL

        let done = self.buf.len();
        self.patch_rel32(done_patch, done);
    }

    fn emit_sys_unlinkat(&mut self) {
        // Stack: [dirfd, path]; rax = flags.
        self.emit_movsxd_rr(Reg::Rdx, Reg::Rax);
        self.emit_pop_reg(Reg::Rsi);
        self.emit_pop_reg(Reg::Rdi);
        self.emit_movsxd_rr(Reg::Rdi, Reg::Rdi);
        let invalid_path = self.emit_path_embedded_nul_check(Reg::Rsi);
        self.emit_alu_r_imm(AluOp::Add, Reg::Rsi, 4, true);
        self.emit_syscall_once(263);
        let done_patch = self.emit_jmp32();

        let invalid_target = self.buf.len();
        self.patch_rel32(invalid_path, invalid_target);
        self.emit_mov_r_imm(Reg::Rax, -22, true); // -EINVAL

        let done = self.buf.len();
        self.patch_rel32(done_patch, done);
    }

    fn emit_sys_renameat2(&mut self) {
        // Stack: [olddirfd, oldpath, newdirfd, newpath]; rax = flags.
        self.emit_mov_rr(Reg::R8, Reg::Rax, false);
        self.emit_pop_reg(Reg::R10); // newpath object
        self.emit_pop_reg(Reg::Rdx); // newdirfd
        self.emit_movsxd_rr(Reg::Rdx, Reg::Rdx);
        self.emit_pop_reg(Reg::Rsi); // oldpath object
        self.emit_pop_reg(Reg::Rdi); // olddirfd
        self.emit_movsxd_rr(Reg::Rdi, Reg::Rdi);
        let invalid_newpath = self.emit_path_embedded_nul_check(Reg::R10);
        let invalid_oldpath = self.emit_path_embedded_nul_check(Reg::Rsi);
        self.emit_alu_r_imm(AluOp::Add, Reg::R10, 4, true);
        self.emit_alu_r_imm(AluOp::Add, Reg::Rsi, 4, true);
        self.emit_syscall_once(316);
        let done_patch = self.emit_jmp32();

        let invalid_target = self.buf.len();
        self.patch_rel32(invalid_newpath, invalid_target);
        self.patch_rel32(invalid_oldpath, invalid_target);
        self.emit_mov_r_imm(Reg::Rax, -22, true); // -EINVAL

        let done = self.buf.len();
        self.patch_rel32(done_patch, done);
    }

    fn emit_sys_ftruncate(&mut self) {
        // Stack: [fd]; rax = length.
        self.emit_mov_rr(Reg::Rsi, Reg::Rax, true);
        self.emit_pop_reg(Reg::Rdi);
        self.emit_movsxd_rr(Reg::Rdi, Reg::Rdi);
        self.emit_syscall_once(77);
    }

    fn emit_sys_fsync(&mut self) {
        self.emit_movsxd_rr(Reg::Rdi, Reg::Rax);
        self.emit_syscall_once(74);
    }


    fn emit_sys_pipe2(&mut self) {
        // Input: eax = flags. Returns { errno, read_fd, write_fd }; pipe2 is atomic,
        // so there is no partial-I/O or EINTR completion state to repair.
        self.emit_push_reg(Reg::Rbx);
        self.emit(b"\x48\x83\xec\x08"); // sub rsp,8 (int fd pair)
        self.emit_movsxd_rr(Reg::Rsi, Reg::Rax);
        self.emit_mov_rr(Reg::Rdi, Reg::Rsp, true);
        self.emit_syscall_once(293); // pipe2

        self.emit_mov_rr(Reg::Rbx, Reg::R15, true);
        self.emit_reserve_fixed(16);
        self.emit_store_imm32_mem(Reg::Rbx, 0, 3);
        self.emit_alu_r_imm(AluOp::Cmp, Reg::Rax, -4095, true);
        let err_patch = self.emit_jcc32(0x83); // jae error

        self.emit_store_imm32_mem(Reg::Rbx, 4, 0);
        self.emit_load_mem(Reg::Rcx, Reg::Rsp, 0, false);
        self.emit_store_mem(Reg::Rbx, 8, Reg::Rcx, false);
        self.emit_load_mem(Reg::Rcx, Reg::Rsp, 4, false);
        self.emit_store_mem(Reg::Rbx, 12, Reg::Rcx, false);
        let ok_done = self.emit_jmp32();

        let err_target = self.buf.len();
        self.patch_rel32(err_patch, err_target);
        self.emit_mov_rr(Reg::Rdx, Reg::Rax, false);
        self.emit_neg_r(Reg::Rdx, false);
        self.emit_store_mem(Reg::Rbx, 4, Reg::Rdx, false);
        self.emit_store_imm32_mem(Reg::Rbx, 8, 0);
        self.emit_store_imm32_mem(Reg::Rbx, 12, 0);

        let done = self.buf.len();
        self.patch_rel32(ok_done, done);
        self.emit_alu_r_imm(AluOp::Add, Reg::Rsp, 8, true);
        self.emit_mov_rr(Reg::Rax, Reg::Rbx, true);
        self.emit_pop_reg(Reg::Rbx);
    }

    fn emit_sys_dup(&mut self) {
        self.emit_movsxd_rr(Reg::Rdi, Reg::Rax);
        self.emit_syscall_once(32); // dup
    }

    fn emit_sys_dup3(&mut self) {
        // Stack: [oldfd, newfd]; rax = flags. dup3 atomically closes an
        // existing newfd before reusing it; exact ownership is caller-visible.
        self.emit_movsxd_rr(Reg::Rdx, Reg::Rax);
        self.emit_pop_reg(Reg::Rsi);
        self.emit_movsxd_rr(Reg::Rsi, Reg::Rsi);
        self.emit_pop_reg(Reg::Rdi);
        self.emit_movsxd_rr(Reg::Rdi, Reg::Rdi);
        self.emit_syscall_once(292); // dup3
    }

    fn emit_sys_fork(&mut self) {
        self.emit_syscall_once(57); // fork
    }


    fn emit_jcc_back32(&mut self, opcode: u8, target: usize) {
        self.emit(b"\x0f");
        self.emit(&[opcode]);
        let rel = target as i32 - (self.buf.len() as i32 + 4);
        self.emit(&i32bytes(rel));
    }

    fn emit_jmp_back32(&mut self, target: usize) {
        self.emit(b"\xe9");
        let rel = target as i32 - (self.buf.len() as i32 + 4);
        self.emit(&i32bytes(rel));
    }

    fn emit_str_find_byte(&mut self) {
        // Inputs: rax=start; stack top is byte, below it the Heme string.
        // Correct scalar direct-native implementation; LLVM carries SIMD.
        self.emit(b"\x89\xc1"); // mov ecx,eax (pos/start)
        self.emit_pop_reg(Reg::R11); // byte
        self.emit_pop_reg(Reg::R10); // string object
        self.emit(b"\x41\x8b\x12"); // mov edx,[r10] (len)
        self.emit(b"\x83\xea\x01"); // sub edx,1 (last valid index)
        self.emit(b"\x85\xc9"); // test ecx,ecx
        let negative = self.emit_jcc32(0x88); // js miss
        let loop_start = self.buf.len();
        self.emit(b"\x39\xd1"); // cmp ecx,edx
        let miss_patch = self.emit_jcc32(0x8f); // jg miss
        self.emit(b"\x49\x8d\x72\x04"); // lea rsi,[r10+4]
        self.emit(b"\x8a\x04\x0e"); // mov al,[rsi+rcx]
        self.emit(b"\x44\x38\xd8"); // cmp al,r11b
        let hit_patch = self.emit_jcc32(0x84); // je hit
        self.emit(b"\xff\xc1"); // inc ecx
        self.emit_jmp_back32(loop_start);
        let miss = self.buf.len();
        self.patch_rel32(negative, miss);
        self.patch_rel32(miss_patch, miss);
        self.emit(b"\xb8\xff\xff\xff\xff"); // mov eax,-1
        let done_patch = self.emit_jmp32();
        let hit = self.buf.len();
        self.patch_rel32(hit_patch, hit);
        self.emit(b"\x89\xc8"); // mov eax,ecx
        let done = self.buf.len();
        self.patch_rel32(done_patch, done);
    }

    fn emit_str_find(&mut self) {
        // Inputs: rax=start; stack top is needle object, below it haystack.
        // Naive exact substring search for direct native; LLVM uses AVX2.
        self.emit(b"\x89\xc1"); // mov ecx,eax (pos/start)
        self.emit_pop_reg(Reg::R11); // needle object
        self.emit_pop_reg(Reg::R10); // haystack object
        self.emit(b"\x41\x8b\x12"); // mov edx,[r10] (haystack len)
        self.emit(b"\x45\x8b\x0b"); // mov r9d,[r11] (needle len)
        self.emit(b"\x49\x8d\x72\x04"); // lea rsi,[r10+4]
        self.emit(b"\x49\x8d\x7b\x04"); // lea rdi,[r11+4]
        self.emit(b"\x45\x85\xc9"); // test r9d,r9d
        let nonempty_patch = self.emit_jcc32(0x85); // jne nonempty
        self.emit(b"\x39\xd1"); // cmp ecx,edx
        let empty_hit_patch = self.emit_jcc32(0x8e); // jle empty-hit
        self.emit(b"\xb8\xff\xff\xff\xff"); // mov eax,-1
        let empty_done_patch = self.emit_jmp32();
        let empty_hit = self.buf.len();
        self.patch_rel32(empty_hit_patch, empty_hit);
        self.emit(b"\x89\xc8"); // mov eax,ecx
        let empty_done2_patch = self.emit_jmp32();
        let nonempty = self.buf.len();
        self.patch_rel32(nonempty_patch, nonempty);
        self.emit(b"\x85\xc9"); // test ecx,ecx
        let startok_patch = self.emit_jcc32(0x89); // jns startok
        self.emit(b"\x31\xc9"); // xor ecx,ecx
        self.patch_rel32(startok_patch, self.buf.len());
        self.emit(b"\x44\x29\xca"); // sub edx,r9d (last valid start)
        self.emit(b"\x39\xd1"); // cmp ecx,edx
        let initial_miss_patch = self.emit_jcc32(0x8f); // jg miss
        let outer = self.buf.len();
        self.emit(b"\x39\xd1"); // cmp ecx,edx
        let miss_patch = self.emit_jcc32(0x8f); // jg miss
        self.emit(b"\x8a\x04\x0e"); // mov al,[rsi+rcx]
        self.emit(b"\x3a\x07"); // cmp al,[rdi]
        let next_patch = self.emit_jcc32(0x85); // jne next
        self.emit(b"\x45\x31\xc0"); // xor r8d,r8d
        let verify = self.buf.len();
        self.emit(b"\x41\xff\xc0"); // inc r8d
        self.emit(b"\x45\x39\xc8"); // cmp r8d,r9d
        let hit_patch = self.emit_jcc32(0x8d); // jge hit
        self.emit(b"\x89\xc8"); // mov eax,ecx
        self.emit(b"\x44\x01\xc0"); // add eax,r8d
        self.emit(b"\x44\x8a\x14\x06"); // mov r10b,[rsi+rax]
        self.emit(b"\x46\x3a\x14\x07"); // cmp r10b,[rdi+r8]
        self.emit_jcc_back32(0x84, verify); // je verify
        let next = self.buf.len();
        self.patch_rel32(next_patch, next);
        self.emit(b"\xff\xc1"); // inc ecx
        self.emit_jmp_back32(outer);
        let hit = self.buf.len();
        self.patch_rel32(hit_patch, hit);
        self.emit(b"\x89\xc8"); // mov eax,ecx
        let hit_done_patch = self.emit_jmp32();
        let miss = self.buf.len();
        self.patch_rel32(initial_miss_patch, miss);
        self.patch_rel32(miss_patch, miss);
        self.emit(b"\xb8\xff\xff\xff\xff"); // mov eax,-1
        let done = self.buf.len();
        self.patch_rel32(empty_done_patch, done);
        self.patch_rel32(empty_done2_patch, done);
        self.patch_rel32(hit_done_patch, done);
    }

    fn emit_str_count_byte(&mut self) {
        // Zero-extend both i32 endpoints. Negative ends exceed the header
        // length. Negative starts give a nonpositive i64 span, as do reversed
        // bounds. The common scanner skips all nonpositive spans.
        self.emit_mov_rr(Reg::Rdx, Reg::Rax, false); // end
        self.emit_pop_reg(Reg::Rcx); // start
        self.emit(b"\x89\xc9"); // mov ecx,ecx
        self.emit_pop_reg(Reg::Rax); // byte
        self.emit_pop_reg(Reg::R11); // string
        self.emit(b"\x41\x3b\x13"); // cmp edx,[r11]
        self.emit(b"\x0f\x47\xd1"); // cmova edx,ecx (empty if end > len)
        self.emit_alu_rr(AluOp::Sub, Reg::Rdx, Reg::Rcx, true);
        self.emit_alu_r_imm(AluOp::Add, Reg::R11, 4, true);
        self.emit_byte_scan(true);
    }

    fn emit_byte_scan(&mut self, count: bool) {
        // r11 = payload, rcx = offset, rdx = size, eax = byte.
        // SSE2 is part of baseline x86-64. Compare full vectors followed
        // by a scalar tail, without reading beyond caller-owned storage.
        self.emit_push_reg(Reg::R10);
        self.emit(b"\x3d\xff\x00\x00\x00"); // cmp eax,255
        let bad_byte = self.emit_jcc32(0x87); // ja
        self.emit_test_rr(Reg::Rcx, Reg::Rcx, true);
        let bad_start = self.emit_jcc32(0x88); // js
        self.emit_test_rr(Reg::Rdx, Reg::Rdx, true);
        let empty = self.emit_jcc32(0x8e); // jle
        self.emit_mov_rr(Reg::R10, Reg::Rcx, true);
        self.emit_alu_rr(AluOp::Add, Reg::R10, Reg::Rdx, true);
        let overflow = self.emit_jcc32(0x80); // jo
        self.emit_mov_rr(Reg::R10, Reg::Rax, false); // r10b = needle
        self.emit(b"\x69\xc0\x01\x01\x01\x01"); // imul eax,eax,0x01010101
        self.emit(b"\x66\x0f\x6e\xc8"); // movd xmm1,eax
        self.emit(b"\x66\x0f\x70\xc9\x00"); // pshufd xmm1,xmm1,0
        if count {
            self.emit(b"\x66\x0f\xef\xd2"); // pxor xmm2,xmm2 (zero)
            self.emit(b"\x66\x0f\xef\xdb"); // pxor xmm3,xmm3 (sum)
        }
        let check = self.buf.len();
        self.emit_alu_r_imm(AluOp::Cmp, Reg::Rdx, 16, true);
        let tail = self.emit_jcc32(0x82); // jb
        self.emit(b"\xf3\x41\x0f\x6f\x04\x0b"); // movdqu xmm0,[r11+rcx]
        self.emit(b"\x66\x0f\x74\xc1"); // pcmpeqb xmm0,xmm1
        let mut vector_hit = None;
        if count {
            self.emit(b"\x66\x0f\x6f\xe2"); // movdqa xmm4,xmm2
            self.emit(b"\x66\x0f\xf8\xe0"); // psubb xmm4,xmm0 (0 or 1 per byte)
            self.emit(b"\x66\x0f\xf6\xe2"); // psadbw xmm4,xmm2
            self.emit(b"\x66\x0f\xd4\xdc"); // paddq xmm3,xmm4
        } else {
            self.emit(b"\x66\x0f\xd7\xc0"); // pmovmskb eax,xmm0
            self.emit_test_rr(Reg::Rax, Reg::Rax, false);
            vector_hit = Some(self.emit_jcc32(0x85)); // jnz
        }
        self.emit_alu_r_imm(AluOp::Add, Reg::Rcx, 16, true);
        self.emit_alu_r_imm(AluOp::Sub, Reg::Rdx, 16, true);
        self.emit_jmp_back32(check);
        self.patch_rel32(tail, self.buf.len());
        if count {
            self.emit(b"\x66\x0f\x70\xc3\x4e"); // swap 64-bit halves
            self.emit(b"\x66\x0f\xd4\xd8"); // paddq xmm3,xmm0
            self.emit(b"\x66\x48\x0f\x7e\xd8"); // movq rax,xmm3
        }
        self.emit_test_rr(Reg::Rdx, Reg::Rdx, true);
        let no_tail = self.emit_jcc32(0x84);
        let scalar = self.buf.len();
        self.emit(b"\x45\x38\x14\x0b"); // cmp [r11+rcx],r10b
        let mut scalar_hit = None;
        if count {
            let skip = self.emit_jcc32(0x85);
            self.emit(b"\x48\xff\xc0"); // inc rax
            self.patch_rel32(skip, self.buf.len());
        } else {
            scalar_hit = Some(self.emit_jcc32(0x84));
        }
        self.emit(b"\x48\xff\xc1\x48\xff\xca"); // inc rcx / dec rdx
        self.emit_jcc_back32(0x85, scalar);
        let mut done = vec![];
        if count {
            self.patch_rel32(no_tail, self.buf.len());
            done.push(self.emit_jmp32());
        } else {
            self.patch_rel32(no_tail, self.buf.len());
        }
        for j in [bad_byte, bad_start, empty, overflow] {
            self.patch_rel32(j, self.buf.len());
        }
        if count {
            self.emit(b"\x31\xc0");
        } else {
            self.emit(b"\x48\xc7\xc0\xff\xff\xff\xff"); // miss = -1
            done.push(self.emit_jmp32());
            self.patch_rel32(vector_hit.unwrap(), self.buf.len());
            self.emit(b"\x0f\xbc\xc0"); // bsf eax,eax
            self.emit_alu_rr(AluOp::Add, Reg::Rcx, Reg::Rax, true);
            self.patch_rel32(scalar_hit.unwrap(), self.buf.len());
            self.emit_mov_rr(Reg::Rax, Reg::Rcx, true);
        }
        for j in done {
            self.patch_rel32(j, self.buf.len());
        }
        self.emit_pop_reg(Reg::R10);
    }

    fn emit_sys_ptr_read_byte(&mut self) {
        self.emit_pop_reg(Reg::Rdx); // address
        self.emit(b"\x48\x01\xd0"); // add rax,rdx
        self.emit(b"\x0f\xb6\x00"); // movzx eax,byte [rax]
    }

    fn emit_sys_ptr_read_i64(&mut self) {
        self.emit_pop_reg(Reg::Rdx); // address
        self.emit(b"\x48\x8b\x04\x02"); // mov rax,[rdx+rax]
    }

    fn emit_sys_ptr_write_i64(&mut self) {
        self.emit_pop_reg(Reg::Rdx); // offset
        self.emit_pop_reg(Reg::Rcx); // address
        self.emit(b"\x48\x89\x04\x11"); // mov [rcx+rdx],rax
        self.emit(b"\x31\xc0"); // xor eax,eax (unit)
    }

    fn emit_sys_ptr_write_byte(&mut self) {
        self.emit_pop_reg(Reg::Rdx); // offset
        self.emit_pop_reg(Reg::Rcx); // address
        self.emit(b"\x88\x04\x11"); // mov [rcx+rdx],al
        self.emit(b"\x31\xc0"); // xor eax,eax (unit)
    }

    fn emit_sys_ptr_write_str(&mut self) {
        self.emit_pop_reg(Reg::Rdx); // offset
        self.emit_pop_reg(Reg::Rcx); // address
        self.emit(b"\x48\x8d\x3c\x11"); // lea rdi,[rcx+rdx] (dst)
        self.emit(b"\x8b\x30"); // mov esi,[rax] (len)
        self.emit(b"\x48\x8d\x48\x04"); // lea rcx,[rax+4] (src)
        self.emit(b"\x45\x31\xc0"); // xor r8d,r8d
        let loop_start = self.buf.len();
        self.emit(b"\x41\x39\xf0"); // cmp r8d,esi
        let done_patch = self.emit_jcc32(0x8d); // jge done
        self.emit(b"\x46\x8a\x0c\x01"); // mov r9b,[rcx+r8]
        self.emit(b"\x46\x88\x0c\x07"); // mov [rdi+r8],r9b
        self.emit(b"\x41\xff\xc0"); // inc r8d
        self.emit_jmp_back32(loop_start);
        self.patch_rel32(done_patch, self.buf.len());
        self.emit(b"\x31\xc0"); // xor eax,eax (unit)
    }

    fn emit_sys_ptr_write_str_range(&mut self) {
        // stack: [address, offset, text, start]; rax=count.
        self.emit_pop_reg(Reg::R8); // start
        self.emit_pop_reg(Reg::R9); // text
        self.emit_pop_reg(Reg::Rdx); // offset
        self.emit_pop_reg(Reg::Rcx); // address
        self.emit(b"\x48\x8d\x3c\x11"); // lea rdi,[rcx+rdx] (dst)
        self.emit_alu_rr(AluOp::Add, Reg::R9, Reg::R8, true); // text + start
        self.emit_alu_r_imm(AluOp::Add, Reg::R9, 4, true); // string data
        self.emit_mov_rr(Reg::Rsi, Reg::R9, true);
        self.emit(b"\x48\x89\xc1"); // mov rcx,rax (count)
        self.emit(b"\xf3\xa4"); // rep movsb
        self.emit(b"\x31\xc0"); // xor eax,eax (unit)
    }

    fn emit_sys_io_ptr(&mut self, syscall: i32) {
        self.emit_pop_reg(Reg::R8); // offset
        self.emit_pop_reg(Reg::R9); // address
        self.emit_pop_reg(Reg::Rdi); // fd
        self.emit(b"\x4b\x8d\x34\x08"); // lea rsi,[r8+r9]
        self.emit(b"\x48\x89\xc2"); // mov rdx,rax (count)
        self.emit_syscall_once(syscall);
    }

    fn emit_sys_mmap_file(&mut self) {
        // stack: [fd, offset]; rax=bytes. mmap(NULL,bytes,RW,PRIVATE,fd,offset)
        self.emit_pop_reg(Reg::R9); // offset
        self.emit_pop_reg(Reg::R8); // fd
        self.emit_mov_rr(Reg::Rsi, Reg::Rax, true); // bytes
        self.emit(b"\x31\xff"); // xor edi,edi
        self.emit(b"\xba\x03\x00\x00\x00"); // mov edx,3 (PROT_READ|PROT_WRITE)
        self.emit(b"\x41\xba\x02\x00\x00\x00"); // mov r10d,2 (MAP_PRIVATE)
        self.emit_syscall_once(9);
        self.emit_map_result();
    }

    fn emit_sys_str_ptr(&mut self) {
        self.emit_pop_reg(Reg::Rdx); // text
        self.emit(b"\x48\x01\xd0"); // add rax,rdx
        self.emit(b"\x48\x83\xc0\x04"); // add rax,4
    }

    fn emit_sys_memory_str(&mut self) {
        self.emit_pop_reg(Reg::Rdx); // address
        self.emit(b"\x48\x01\xd0"); // add rax,rdx
    }

    fn emit_sys_mmap_flags(&mut self, flags: i32) {
        self.emit(b"\x48\x89\xc6"); // mov rsi,rax (bytes)
        self.emit(b"\x31\xff"); // xor edi,edi
        self.emit(b"\xba\x03\x00\x00\x00"); // mov edx,3
        self.emit(b"\x41\xba"); // mov r10d,flags
        self.emit(&i32bytes(flags));
        self.emit(b"\x41\xb8\xff\xff\xff\xff"); // mov r8d,-1
        self.emit(b"\x45\x31\xc9"); // xor r9d,r9d
        self.emit_syscall_once(9);
        self.emit_map_result();
    }

    fn emit_map_result(&mut self) {
        self.emit(b"\x48\x3d\x01\xf0\xff\xff"); // cmp rax,-4095
        let ok_patch = self.emit_jcc32(0x82); // jb ok
        self.emit(b"\x31\xc0"); // xor eax,eax
        self.patch_rel32(ok_patch, self.buf.len());
    }

    fn emit_sys_atomic_add(&mut self) {
        self.emit_pop_reg(Reg::Rdx); // address
        self.emit(b"\xf0\x48\x0f\xc1\x02"); // lock xadd [rdx],rax
    }

    fn emit_sys_atomic_add_at(&mut self) {
        self.emit_pop_reg(Reg::Rdx); // offset
        self.emit_pop_reg(Reg::Rcx); // address
        self.emit(b"\x48\x01\xd1"); // add rcx,rdx
        self.emit(b"\xf0\x48\x0f\xc1\x01"); // lock xadd [rcx],rax
    }

    fn emit_sys_parallelism(&mut self) {
        // Match the LLVM worker pool's sched_getaffinity mask, fallback and
        // upper bound. Read only the complete words returned by the kernel.
        // Counting with x &= x - 1 keeps the direct path usable without POPCNT.
        self.emit_alu_r_imm(AluOp::Sub, Reg::Rsp, 128, true);
        self.emit_mov_r_imm(Reg::Rdi, 0, false);
        self.emit_mov_r_imm(Reg::Rsi, 128, false);
        self.emit_mov_rr(Reg::Rdx, Reg::Rsp, true);
        self.emit_syscall_once(204);
        self.emit_mov_rr(Reg::Rsi, Reg::Rax, true);
        self.emit_mov_r_imm(Reg::Rax, 0, false);
        let next_word = self.buf.len();
        self.emit_alu_r_imm(AluOp::Cmp, Reg::Rsi, 8, true);
        let end_mask = self.emit_jcc32(0x8c); // jl (also covers -errno)
        self.emit_load_mem(Reg::Rcx, Reg::Rdx, 0, true);
        self.emit_alu_r_imm(AluOp::Add, Reg::Rdx, 8, true);
        self.emit_alu_r_imm(AluOp::Sub, Reg::Rsi, 8, true);
        self.emit_test_rr(Reg::Rcx, Reg::Rcx, true);
        self.emit_jcc_back32(0x84, next_word);
        let next_bit = self.buf.len();
        self.emit_alu_r_imm(AluOp::Add, Reg::Rax, 1, false);
        self.emit_alu_r_imm(AluOp::Cmp, Reg::Rax, 32, false);
        let capped = self.emit_jcc32(0x84);
        self.emit_mov_rr(Reg::Rdi, Reg::Rcx, true);
        self.emit_alu_r_imm(AluOp::Sub, Reg::Rdi, 1, true);
        self.emit_alu_rr(AluOp::And, Reg::Rcx, Reg::Rdi, true);
        self.emit_jcc_back32(0x85, next_bit);
        self.emit_jmp_back32(next_word);
        self.patch_rel32(end_mask, self.buf.len());
        self.cmp_rax_zero();
        let counted = self.emit_jcc32(0x85);
        self.emit_mov_r_imm(Reg::Rax, 1, false);
        self.patch_rel32(capped, self.buf.len());
        self.patch_rel32(counted, self.buf.len());
        self.emit_alu_r_imm(AluOp::Add, Reg::Rsp, 128, true);
    }

    fn emit_sys_exit(&mut self) {
        // rax = status; use exit_group so the whole forked worker image exits.
        self.emit_movsxd_rr(Reg::Rdi, Reg::Rax);
        self.emit(b"\xb8\xe7\x00\x00\x00"); // mov eax,231 (exit_group)
        self.emit(b"\x0f\x05"); // syscall
    }

    fn emit_sys_wait4(&mut self) {
        // Stack: [pid]; rax = options. The rusage argument is NULL in this
        // exact subset; the raw Linux wait status word is preserved unchanged.
        self.emit_pop_reg(Reg::Rdi);
        self.emit_movsxd_rr(Reg::Rdi, Reg::Rdi);
        self.emit_movsxd_rr(Reg::Rdx, Reg::Rax);
        self.emit_push_reg(Reg::Rbx);
        self.emit(b"\x48\x83\xec\x08"); // sub rsp,8 (status word storage)
        self.emit_mov_rr(Reg::Rsi, Reg::Rsp, true);
        self.emit_alu_rr(AluOp::Xor, Reg::R10, Reg::R10, false);
        self.emit_syscall_once(61); // wait4

        self.emit_mov_rr(Reg::Rbx, Reg::R15, true);
        self.emit_reserve_fixed(16);
        self.emit_store_imm32_mem(Reg::Rbx, 0, 3);
        self.emit_alu_r_imm(AluOp::Cmp, Reg::Rax, -4095, true);
        let err_patch = self.emit_jcc32(0x83); // jae error

        self.emit_store_imm32_mem(Reg::Rbx, 4, 0);
        self.emit_store_mem(Reg::Rbx, 8, Reg::Rax, false);
        self.emit_load_mem(Reg::Rcx, Reg::Rsp, 0, false);
        self.emit_store_mem(Reg::Rbx, 12, Reg::Rcx, false);
        let ok_done = self.emit_jmp32();

        let err_target = self.buf.len();
        self.patch_rel32(err_patch, err_target);
        self.emit_mov_rr(Reg::Rdx, Reg::Rax, false);
        self.emit_neg_r(Reg::Rdx, false);
        self.emit_store_mem(Reg::Rbx, 4, Reg::Rdx, false);
        self.emit_store_imm32_mem(Reg::Rbx, 8, 0);
        self.emit_store_imm32_mem(Reg::Rbx, 12, 0);

        let done = self.buf.len();
        self.patch_rel32(ok_done, done);
        self.emit_alu_r_imm(AluOp::Add, Reg::Rsp, 8, true);
        self.emit_mov_rr(Reg::Rax, Reg::Rbx, true);
        self.emit_pop_reg(Reg::Rbx);
    }

    fn emit_sys_execve(&mut self) {
        // Stack: [path, argv]; rax = envp. Heme strings already carry a trailing
        // NUL after their length-prefixed bytes; every declared byte range is
        // scanned first so Linux never silently truncates an embedded-NUL string.
        // Array elements are direct-native u32 heap object addresses. This routine
        // materializes the kernel's required NULL-terminated u64 pointer vectors.
        self.emit_load_mem(Reg::R8, Reg::Rsp, 0, true); // argv object
        self.emit_load_mem(Reg::R9, Reg::Rsp, 8, true); // path object
        self.emit_alu_r_imm(AluOp::Add, Reg::Rsp, 16, true);
        self.emit_push_reg(Reg::Rbx);
        self.emit_push_reg(Reg::R12);
        self.emit_push_reg(Reg::R13);
        self.emit_push_reg(Reg::R14);
        self.emit_mov_rr(Reg::R14, Reg::Rax, true); // envp object
        self.emit_mov_rr(Reg::R12, Reg::R9, true); // path object
        self.emit_mov_rr(Reg::R13, Reg::R8, true); // argv object

        let mut invalid_patches = Vec::new();
        invalid_patches.push(self.emit_path_embedded_nul_check(Reg::R12));
        self.emit_load_mem(Reg::R10, Reg::R13, 0, false); // argc, zero-extended
        self.emit_load_mem(Reg::R9, Reg::R14, 0, false); // envc, zero-extended

        self.emit_mov_rr(Reg::Rax, Reg::R10, true);
        self.emit_alu_rr(AluOp::Add, Reg::Rax, Reg::R9, true);
        self.emit_alu_r_imm(AluOp::Add, Reg::Rax, 2, true);
        self.emit_shift_r_imm(ShiftOp::Shl, Reg::Rax, 3, true);
        self.emit_mov_rr(Reg::Rbx, Reg::R15, true);
        self.emit_reserve_rax();

        // argv vector at rbx[0..argc], followed by NULL.
        self.emit_alu_rr(AluOp::Xor, Reg::R8, Reg::R8, false);
        let argv_loop = self.buf.len();
        self.emit_alu_rr(AluOp::Cmp, Reg::R8, Reg::R10, true);
        let argv_done_patch = self.emit_jcc32(0x83); // jae argv_done
        self.emit_sib_load(Reg::Rax, Reg::R13, Reg::R8, &Type::Str, false);
        self.emit_mov_rr(Reg::Rsi, Reg::Rax, true);
        invalid_patches.push(self.emit_path_embedded_nul_check(Reg::Rsi));
        self.emit_alu_r_imm(AluOp::Add, Reg::Rax, 4, true); // bytes after length prefix
        self.emit_store_u64_indexed(Reg::Rbx, Reg::R8, Reg::Rax);
        self.emit_alu_r_imm(AluOp::Add, Reg::R8, 1, true);
        self.emit(b"\xe9");
        let argv_back = argv_loop as i32 - (self.buf.len() as i32 + 4);
        self.emit(&i32bytes(argv_back));

        let argv_done = self.buf.len();
        self.patch_rel32(argv_done_patch, argv_done);
        self.emit_store_zero_u64_indexed(Reg::Rbx, Reg::R8);

        // rdi = envp vector base (argv vector base + (argc + 1) * 8).
        self.emit_mov_rr(Reg::Rdi, Reg::Rbx, true);
        self.emit_mov_rr(Reg::Rax, Reg::R8, true);
        self.emit_shift_r_imm(ShiftOp::Shl, Reg::Rax, 3, true);
        self.emit_alu_rr(AluOp::Add, Reg::Rdi, Reg::Rax, true);
        self.emit_alu_r_imm(AluOp::Add, Reg::Rdi, 8, true);

        self.emit_alu_rr(AluOp::Xor, Reg::R8, Reg::R8, false);
        let env_loop = self.buf.len();
        self.emit_alu_rr(AluOp::Cmp, Reg::R8, Reg::R9, true);
        let env_done_patch = self.emit_jcc32(0x83); // jae env_done
        self.emit_sib_load(Reg::Rax, Reg::R14, Reg::R8, &Type::Str, false);
        self.emit_mov_rr(Reg::Rsi, Reg::Rax, true);
        invalid_patches.push(self.emit_path_embedded_nul_check(Reg::Rsi));
        self.emit_alu_r_imm(AluOp::Add, Reg::Rax, 4, true);
        self.emit_store_u64_indexed(Reg::Rdi, Reg::R8, Reg::Rax);
        self.emit_alu_r_imm(AluOp::Add, Reg::R8, 1, true);
        self.emit(b"\xe9");
        let env_back = env_loop as i32 - (self.buf.len() as i32 + 4);
        self.emit(&i32bytes(env_back));

        let env_done = self.buf.len();
        self.patch_rel32(env_done_patch, env_done);
        self.emit_store_zero_u64_indexed(Reg::Rdi, Reg::R8);

        // execve(path + 4, argv vector, envp vector). Success does not return;
        // failure returns the exact raw negative errno in rax.
        self.emit_mov_rr(Reg::Rdx, Reg::Rdi, true);
        self.emit(b"\x49\x8d\x7c\x24\x04"); // lea rdi,[r12+4]
        self.emit_mov_rr(Reg::Rsi, Reg::Rbx, true);
        self.emit_syscall_once(59); // execve
        let syscall_done = self.emit_jmp32();

        let invalid_target = self.buf.len();
        for patch in invalid_patches {
            self.patch_rel32(patch, invalid_target);
        }
        self.emit_mov_r_imm(Reg::Rax, -22, true); // -EINVAL

        let done = self.buf.len();
        self.patch_rel32(syscall_done, done);
        self.emit_pop_reg(Reg::R14);
        self.emit_pop_reg(Reg::R13);
        self.emit_pop_reg(Reg::R12);
        self.emit_pop_reg(Reg::Rbx);
    }

    fn emit_sys_statx(&mut self) {
        self.emit_sys_statx_impl(false);
    }

    fn emit_sys_statx_ptr(&mut self) {
        self.emit_sys_statx_impl(true);
    }

    fn emit_sys_statx_impl(&mut self, raw_path: bool) {
        // Stack: [dirfd, path, flags]; rax = mask. Returns the typed stat record.
        let Type::Record(fields) = sys_statx_result_type() else { unreachable!() };
        let (offsets, total_bytes) = record_layout(&fields);
        let field_offset = |name: &str| {
            let index = fields.iter().position(|(field, _)| field == name).unwrap();
            offsets[index] as i32
        };
        self.emit_mov_rr(Reg::R10, Reg::Rax, false); // mask (zero-extended u32)
        self.emit_pop_reg(Reg::Rdx); // flags
        self.emit_movsxd_rr(Reg::Rdx, Reg::Rdx);
        self.emit_pop_reg(Reg::Rsi); // path object
        self.emit_pop_reg(Reg::Rdi); // dirfd
        self.emit_movsxd_rr(Reg::Rdi, Reg::Rdi);
        self.emit_push_reg(Reg::Rbx);
        self.emit_push_reg(Reg::R13);
        self.emit(b"\x41\x54"); // push r12
        self.emit(b"\x48\x81\xec\x00\x01\x00\x00"); // sub rsp,256
        let invalid_path = if raw_path { usize::MAX } else { self.emit_path_embedded_nul_check(Reg::Rsi) };
        if !raw_path {
            self.emit_alu_r_imm(AluOp::Add, Reg::Rsi, 4, true);
        }
        self.emit_mov_rr(Reg::R8, Reg::Rsp, true); // struct statx *
        self.emit_syscall_once(332);
        self.emit_mov_rr(Reg::R13, Reg::Rax, true); // raw syscall result
        let have_result_patch = self.emit_jmp32();

        if !raw_path {
            let invalid_path_target = self.buf.len();
            self.patch_rel32(invalid_path, invalid_path_target);
            self.emit_mov_r_imm(Reg::R13, -22, true); // -EINVAL
        }

        let have_result = self.buf.len();
        self.patch_rel32(have_result_patch, have_result);
        self.emit(b"\x4c\x89\xfb"); // mov rbx,r15
        self.emit_reserve_fixed(total_bytes as usize);
        self.emit_store_imm32_mem(Reg::Rbx, 0, fields.len() as i32);

        self.emit_alu_r_imm(AluOp::Cmp, Reg::R13, -4095, true);
        let err_patch = self.emit_jcc32(0x83); // jae error

        // Success: errno = 0 and copy the Linux x86-64 statx fields.
        self.emit_store_imm32_mem(Reg::Rbx, field_offset("errno"), 0);
        let copy_i32 = |this: &mut Self, source: i32, field: &str| {
            this.emit_load_mem(Reg::Rax, Reg::Rsp, source, false);
            this.emit_store_mem(Reg::Rbx, field_offset(field), Reg::Rax, false);
        };
        copy_i32(self, 136, "dev_major");
        copy_i32(self, 140, "dev_minor");
        copy_i32(self, 24, "gid");
        self.emit_load_mem(Reg::Rax, Reg::Rsp, 28, false); // stx_mode plus reserved padding
        self.emit_alu_r_imm(AluOp::And, Reg::Rax, 0xffff, false); // ABI exposes only the low 16 bits
        self.emit_store_mem(Reg::Rbx, field_offset("mode"), Reg::Rax, false);
        copy_i32(self, 16, "nlink");
        copy_i32(self, 20, "uid");
        self.emit_load_mem(Reg::Rax, Reg::Rsp, 48, true); // stx_blocks
        self.emit_store_mem(Reg::Rbx, field_offset("blocks"), Reg::Rax, true);
        self.emit_load_mem(Reg::Rax, Reg::Rsp, 32, true); // stx_ino
        self.emit_store_mem(Reg::Rbx, field_offset("ino"), Reg::Rax, true);
        self.emit_load_mem(Reg::Rax, Reg::Rsp, 40, true); // stx_size
        self.emit_store_mem(Reg::Rbx, field_offset("size"), Reg::Rax, true);
        self.emit_load_mem(Reg::Rax, Reg::Rsp, 112, true); // stx_mtime.tv_sec
        self.emit_mov_r_imm(Reg::Rdx, 1_000_000_000, true);
        self.emit_alu_rr(AluOp::Imul, Reg::Rax, Reg::Rdx, true);
        self.emit_load_mem(Reg::Rdx, Reg::Rsp, 120, false); // stx_mtime.tv_nsec (u32)
        self.emit_alu_rr(AluOp::Add, Reg::Rax, Reg::Rdx, true);
        self.emit_store_mem(Reg::Rbx, field_offset("mtime_ns"), Reg::Rax, true);
        let success_done = self.emit_jmp32();

        let error_target = self.buf.len();
        self.patch_rel32(err_patch, error_target);
        self.emit_mov_rr(Reg::Rdx, Reg::R13, false);
        self.emit_neg_r(Reg::Rdx, false); // positive errno
        self.emit_mov_r_imm(Reg::Rax, 0, false);
        for (name, typ) in &fields {
            if name == "errno" {
                continue;
            }
            self.emit_store_mem(Reg::Rbx, field_offset(name), Reg::Rax, *typ == Type::I64);
        }
        self.emit_store_mem(Reg::Rbx, field_offset("errno"), Reg::Rdx, false);

        let done = self.buf.len();
        self.patch_rel32(success_done, done);
        self.emit(b"\x48\x81\xc4\x00\x01\x00\x00"); // add rsp,256
        self.emit_mov_rr(Reg::Rax, Reg::Rbx, true);
        self.emit(b"\x41\x5c"); // pop r12
        self.emit_pop_reg(Reg::R13);
        self.emit_pop_reg(Reg::Rbx);
    }

    fn emit_sys_buffer_record(&mut self, kind: BufferSyscallKind) {
        // read and getdents64 take an fd from the stack. All take max_bytes in rax.
        let has_fd = kind != BufferSyscallKind::Getrandom;
        if has_fd {
            self.emit_pop_reg(Reg::Rdx);
        }
        self.emit_push_reg(Reg::Rbx);
        self.emit_push_reg(Reg::R13);
        self.emit_push_reg(Reg::R14);
        self.emit(b"\x41\x54"); // push r12
        if has_fd {
            self.emit_movsxd_rr(Reg::R13, Reg::Rdx);
        }
        self.emit_movsxd_rr(Reg::R14, Reg::Rax);

        self.emit(b"\x4c\x89\xfb"); // mov rbx,r15
        self.emit_reserve_fixed(16);
        self.emit_store_imm32_mem(Reg::Rbx, 0, 2);

        self.emit_test_rr(Reg::R14, Reg::R14, true);
        let check_zero_patch = self.emit_jcc32(0x89); // jns check_zero
        self.emit(b"\x4d\x89\xfc"); // mov r12,r15
        self.emit_reserve_fixed(8);
        self.emit_store_imm32_mem(Reg::R12, 0, 0);
        self.emit(b"\x41\xc6\x44\x24\x04\x00"); // mov byte [r12+4],0
        self.emit_store_mem(Reg::Rbx, 4, Reg::R12, true);
        self.emit_store_imm32_mem(Reg::Rbx, 12, 22);
        let inv_done = self.emit_jmp32();

        let check_zero = self.buf.len();
        self.patch_rel32(check_zero_patch, check_zero);
        let mut zero_done = None;
        // A zero-size getdents64 must reach the kernel to report EINVAL.
        if kind != BufferSyscallKind::Getdents64 {
            self.emit_test_rr(Reg::R14, Reg::R14, true);
            let alloc_buf_patch = self.emit_jcc32(0x85); // jne alloc_buf
            self.emit(b"\x4d\x89\xfc"); // mov r12,r15
            self.emit_reserve_fixed(8);
            self.emit_store_imm32_mem(Reg::R12, 0, 0);
            self.emit(b"\x41\xc6\x44\x24\x04\x00"); // mov byte [r12+4],0
            self.emit_store_mem(Reg::Rbx, 4, Reg::R12, true);
            self.emit_store_imm32_mem(Reg::Rbx, 12, 0);
            zero_done = Some((self.emit_jmp32(), alloc_buf_patch));
        }

        let alloc_buf = self.buf.len();
        if let Some((_, alloc_buf_patch)) = zero_done {
            self.patch_rel32(alloc_buf_patch, alloc_buf);
        }
        self.emit(b"\x4d\x89\xfc"); // mov r12,r15
        self.emit(b"\x49\x8d\x46\x0c"); // lea rax,[r14+12]
        self.emit(b"\x48\x83\xe0\xf8"); // and rax,-8
        // Check the entire writable span before entering the kernel. Nothing
        // allocates during the syscall or EINTR retries, so we can advance r15
        // by the final string size only after the result is known.
        self.emit_static_heap_allocation_guard();
        self.emit_dirty_high_water(Reg::R8);

        let loop_start = self.buf.len();
        if has_fd {
            self.emit_mov_rr(Reg::Rdi, Reg::R13, true);
            self.emit(b"\x49\x8d\x74\x24\x04"); // lea rsi,[r12+4]
            self.emit_mov_rr(Reg::Rdx, Reg::R14, true);
        } else {
            self.emit(b"\x49\x8d\x7c\x24\x04"); // lea rdi,[r12+4]
            self.emit_mov_rr(Reg::Rsi, Reg::R14, true);
            self.emit_mov_r_imm(Reg::Rdx, 0, false);
        }
        self.emit_syscall_once(match kind {
            BufferSyscallKind::Read => 0,
            BufferSyscallKind::Getdents64 => 217,
            BufferSyscallKind::Getrandom => 318,
        });
        self.emit(b"\x48\x83\xf8\xfc"); // cmp rax,-4 (-EINTR)
        let eintr_back = loop_start as i32 - (self.buf.len() as i32 + 2);
        self.emit(b"\x74");
        self.emit(&[eintr_back as u8]);

        self.emit(b"\x48\x3d\x01\xf0\xff\xff"); // cmp rax,-4095
        let err_patch = self.emit_jcc32(0x83); // jae err_path

        self.emit_store_mem(Reg::R12, 0, Reg::Rax, false); // string length
        self.emit(b"\x41\xc6\x44\x04\x04\x00"); // mov byte [r12+rax+4],0
        self.emit_store_mem(Reg::Rbx, 4, Reg::R12, true);
        self.emit_store_imm32_mem(Reg::Rbx, 12, 0);
        self.emit(b"\x48\x83\xc0\x0c"); // add rax,12 (length + NUL + alignment)
        self.emit(b"\x48\x83\xe0\xf8"); // and rax,-8
        self.emit_reserve_rax();
        let ok_done = self.emit_jmp32();

        let err_path = self.buf.len();
        self.patch_rel32(err_patch, err_path);
        self.emit_reserve_fixed(8); // empty string
        self.emit_store_imm32_mem(Reg::R12, 0, 0);
        self.emit(b"\x41\xc6\x44\x24\x04\x00"); // mov byte [r12+4],0
        self.emit_neg_r(Reg::Rax, false);
        self.emit_store_mem(Reg::Rbx, 4, Reg::R12, true);
        self.emit_store_mem(Reg::Rbx, 12, Reg::Rax, false);

        let done = self.buf.len();
        self.patch_rel32(inv_done, done);
        if let Some((zero_done_patch, _)) = zero_done {
            self.patch_rel32(zero_done_patch, done);
        }
        self.patch_rel32(ok_done, done);
        self.emit_mov_rr(Reg::Rax, Reg::Rbx, true);
        self.emit(b"\x41\x5c"); // pop r12
        self.emit_pop_reg(Reg::R14);
        self.emit_pop_reg(Reg::R13);
        self.emit_pop_reg(Reg::Rbx);
    }

    fn emit_sys_write(&mut self) {
        // Stack: [fd]; rax = data (str)
        self.emit(b"\x5a"); // pop rdx (fd)
        self.emit_push_reg(Reg::R13);
        self.emit_push_reg(Reg::R14);
        self.emit(b"\x41\x54"); // push r12
        self.emit(b"\x4c\x63\xea"); // movsxd r13,edx (fd)
        self.emit(b"\x49\x89\xc6"); // mov r14,rax (data str)
        self.emit(b"\x45\x31\xe4"); // xor r12d,r12d (bytes written)
        self.emit(b"\x41\x8b\x16"); // mov edx,[r14] (len)
        self.emit(b"\x48\x85\xd2"); // test rdx,rdx
        self.emit(b"\x0f\x84"); // je return_offset
        let empty_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");

        let loop_start = self.buf.len();
        self.emit(b"\x4c\x89\xef"); // mov rdi,r13
        self.emit(b"\x4b\x8d\x74\x26\x04"); // lea rsi,[r14+r12+4]
        self.emit(b"\x41\x8b\x16"); // mov edx,[r14]
        self.emit(b"\x4c\x29\xe2"); // sub rdx,r12
        self.emit(b"\xb8\x01\x00\x00\x00"); // mov eax,1 (SYS_write)
        self.emit(b"\x0f\x05"); // syscall
        self.emit(b"\x48\x83\xf8\xfc"); // cmp rax,-4 (-EINTR)
        let eintr_back = loop_start as i32 - (self.buf.len() as i32 + 2);
        self.emit(b"\x74"); // je loop_start
        self.emit(&[eintr_back as u8]);
        self.emit(b"\x48\x3d\x01\xf0\xff\xff"); // cmp rax,-4095
        self.emit(b"\x0f\x83"); // jae done (return -errno in rax)
        let err_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        self.emit(b"\x48\x85\xc0"); // test rax,rax
        self.emit(b"\x0f\x84"); // je return_offset
        let zero_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        self.emit(b"\x49\x01\xc4"); // add r12,rax
        self.emit(b"\x41\x8b\x16"); // mov edx,[r14]
        self.emit(b"\x49\x39\xd4"); // cmp r12,rdx
        let loop_back = loop_start as i32 - (self.buf.len() as i32 + 2);
        self.emit(b"\x72"); // jb loop_start
        self.emit(&[loop_back as u8]);

        let return_offset = self.buf.len();
        self.patch_rel32(empty_patch, return_offset);
        self.patch_rel32(zero_patch, return_offset);
        self.emit(b"\x4c\x89\xe0"); // mov rax,r12

        let done = self.buf.len();
        self.patch_rel32(err_patch, done);
        self.emit(b"\x41\x5c"); // pop r12
        self.emit_pop_reg(Reg::R14);
        self.emit_pop_reg(Reg::R13);
    }

    fn emit_envp_base_in_rdx(&mut self) {
        self.emit(b"\x8b\x04\x25"); // mov eax,[ABS argc]
        self.emit(&(0x500000u32).to_le_bytes());
        self.emit(b"\x89\xc2"); // mov edx,eax (zero-extended argc)
        self.emit(b"\x48\x8b\x04\x25"); // mov rax,[ABS argv]
        self.emit(&(0x500008u32).to_le_bytes());
        self.emit(b"\x48\x8d\x54\xd0\x08"); // lea rdx,[rax+rdx*8+8] (envp)
    }

    fn emit_scan_envp_count(&mut self) {
        // Input rdx = envp. Output r8d = count; rdx preserved at envp.
        self.emit_push_reg(Reg::R9);
        self.emit_mov_rr(Reg::R9, Reg::Rdx, true);
        self.emit(b"\x45\x31\xc0"); // xor r8d,r8d
        let loop_start = self.buf.len();
        self.emit(b"\x49\x83\x39\x00"); // cmp qword [r9],0
        let done_patch = self.emit_jcc32(0x84);
        self.emit_alu_r_imm(AluOp::Add, Reg::R9, 8, true);
        self.emit_alu_r_imm(AluOp::Add, Reg::R8, 1, false);
        self.emit(b"\xe9");
        let back = loop_start as i32 - (self.buf.len() as i32 + 4);
        self.emit(&i32bytes(back));
        let done = self.buf.len();
        self.patch_rel32(done_patch, done);
        self.emit_pop_reg(Reg::R9);
    }

    fn emit_copy_cstr_in_rax(&mut self) {
        // Copy the NUL-terminated byte string at rax into Heme's heap string representation.
        self.emit_push_reg(Reg::Rbx);
        self.emit_mov_rr(Reg::Rbx, Reg::Rax, true);
        self.emit(b"\x31\xc9"); // xor ecx,ecx
        let len_loop = self.buf.len();
        self.emit(b"\x80\x3c\x0b\x00"); // cmp byte [rbx+rcx],0
        let len_done_patch = self.emit_jcc32(0x84);
        self.emit_alu_r_imm(AluOp::Add, Reg::Rcx, 1, true);
        self.emit(b"\xe9");
        let len_back = len_loop as i32 - (self.buf.len() as i32 + 4);
        self.emit(&i32bytes(len_back));
        let len_done = self.buf.len();
        self.patch_rel32(len_done_patch, len_done);

        self.emit(b"\x41\x89\xc8"); // mov r8d,ecx
        self.emit(b"\x89\xc8"); // mov eax,ecx
        self.emit_alu_r_imm(AluOp::Add, Reg::Rax, 5, true);
        self.emit(b"\x4d\x89\xf9"); // mov r9,r15
        self.emit_reserve_rax();
        self.emit(b"\x45\x89\x01"); // mov [r9],r8d
        self.emit(b"\x49\x8d\x79\x04"); // lea rdi,[r9+4]
        self.emit(b"\x45\x31\xd2"); // xor r10d,r10d
        let copy_loop = self.buf.len();
        self.emit(b"\x4d\x39\xc2"); // cmp r10,r8
        let copy_done_patch = self.emit_jcc32(0x83); // jae copy_done
        self.emit(b"\x46\x8a\x1c\x13"); // mov r11b,[rbx+r10]
        self.emit(b"\x46\x88\x1c\x17"); // mov [rdi+r10],r11b
        self.emit(b"\x49\x83\xc2\x01"); // add r10,1
        self.emit(b"\xe9");
        let copy_back = copy_loop as i32 - (self.buf.len() as i32 + 4);
        self.emit(&i32bytes(copy_back));
        let copy_done = self.buf.len();
        self.patch_rel32(copy_done_patch, copy_done);
        self.emit(b"\x4b\x8d\x44\x01\x04"); // lea rax,[r9+r8+4]
        self.emit(b"\xc6\x00\x00"); // mov byte [rax],0
        self.emit(b"\x4c\x89\xc8"); // mov rax,r9
        self.emit_pop_reg(Reg::Rbx);
    }

    fn emit_sys_envp_count(&mut self) {
        self.emit_envp_base_in_rdx();
        self.emit_scan_envp_count();
        self.emit_mov_rr(Reg::Rax, Reg::R8, false);
    }

    fn emit_sys_envp(&mut self) {
        self.emit(b"\x89\xc1"); // mov ecx,eax (index)
        self.emit(b"\x85\xc9"); // test ecx,ecx
        self.emit(b"\x79\x02"); // jns +2
        self.emit(b"\x0f\x0b"); // ud2
        self.emit_envp_base_in_rdx();
        self.emit_scan_envp_count();
        self.emit_alu_rr(AluOp::Cmp, Reg::Rcx, Reg::R8, false); // cmp index,count
        self.emit(b"\x72\x02"); // jb valid (+2)
        self.emit(b"\x0f\x0b"); // ud2
        self.emit_movsxd_rr(Reg::Rcx, Reg::Rcx);
        self.emit(b"\x48\x8b\x04\xca"); // mov rax,[rdx+rcx*8]
        self.emit_copy_cstr_in_rax();
    }

    fn emit_sys_auxv(&mut self) {
        self.emit_mov_rr(Reg::R8, Reg::Rax, true); // key
        self.emit_envp_base_in_rdx();
        let env_loop = self.buf.len();
        self.emit(b"\x48\x83\x3a\x00"); // cmp qword [rdx],0
        let aux_patch = self.emit_jcc32(0x84);
        self.emit_alu_r_imm(AluOp::Add, Reg::Rdx, 8, true);
        self.emit(b"\xe9");
        let env_back = env_loop as i32 - (self.buf.len() as i32 + 4);
        self.emit(&i32bytes(env_back));

        let aux_start = self.buf.len();
        self.patch_rel32(aux_patch, aux_start);
        self.emit_alu_r_imm(AluOp::Add, Reg::Rdx, 8, true); // skip envp NULL to auxv
        let aux_loop = self.buf.len();
        self.emit_load_mem(Reg::Rax, Reg::Rdx, 0, true); // auxv key
        self.emit_alu_rr(AluOp::Cmp, Reg::Rax, Reg::R8, true);
        let found_patch = self.emit_jcc32(0x84);
        self.emit_test_rr(Reg::Rax, Reg::Rax, true);
        let missing_patch = self.emit_jcc32(0x84);
        self.emit_alu_r_imm(AluOp::Add, Reg::Rdx, 16, true);
        self.emit(b"\xe9");
        let aux_back = aux_loop as i32 - (self.buf.len() as i32 + 4);
        self.emit(&i32bytes(aux_back));

        let found = self.buf.len();
        self.patch_rel32(found_patch, found);
        self.emit_load_mem(Reg::Rax, Reg::Rdx, 8, true);
        let found_done = self.emit_jmp32();

        let missing = self.buf.len();
        self.patch_rel32(missing_patch, missing);
        self.emit_mov_r_imm(Reg::Rax, 0, false);

        let done = self.buf.len();
        self.patch_rel32(found_done, done);
    }

    fn emit_arg(&mut self) {
        self.emit(b"\x89\xc1"); // mov ecx,eax (index)
        self.emit(b"\x85\xc9"); // test ecx,ecx
        self.emit(b"\x79\x02"); // jns +2
        self.emit(b"\x0f\x0b"); // ud2
        self.emit(b"\x3b\x0c\x25"); // cmp ecx,[ABS argc]
        self.emit(&(0x500000u32).to_le_bytes());
        self.emit(b"\x72\x02"); // jb +2
        self.emit(b"\x0f\x0b"); // ud2
        self.emit_movsxd_rr(Reg::Rcx, Reg::Rcx);
        self.emit(b"\x48\x8b\x14\x25"); // mov rdx,[ABS argv]
        self.emit(&(0x500008u32).to_le_bytes());
        self.emit(b"\x48\x8b\x04\xca"); // mov rax,[rdx+rcx*8]
        self.emit_copy_cstr_in_rax();
    }

    fn emit_bytepack(&mut self) {
        self.emit_push_reg(Reg::Rbx);
        self.emit(b"\x48\x89\xc3"); // mov rbx,rax (source array)
        self.emit(b"\x8b\x0b"); // mov ecx,[rbx] (byte count)
        self.emit(b"\x41\x89\xc8"); // mov r8d,ecx
        self.emit(b"\x89\xc8"); // mov eax,ecx
        self.emit_alu_r_imm(AluOp::Add, Reg::Rax, 5, true); // header + NUL
        self.emit(b"\x4d\x89\xf9"); // mov r9,r15
        self.emit_reserve_rax();
        self.emit(b"\x45\x89\x01"); // mov [r9],r8d
        self.emit(b"\x49\x8d\x79\x04"); // lea rdi,[r9+4]
        self.emit(b"\x45\x31\xd2"); // xor r10d,r10d
        let loop_start = self.buf.len();
        self.emit(b"\x4d\x39\xc2"); // cmp r10,r8
        self.emit(b"\x0f\x83");
        let done_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        self.emit(b"\x46\x8b\x5c\x93\x04"); // mov r11d,[rbx+r10*4+4]
        self.emit(b"\x46\x88\x1c\x17"); // mov [rdi+r10],r11b
        self.emit(b"\x49\x83\xc2\x01"); // add r10,1
        self.emit(b"\xe9");
        let back = loop_start as i32 - (self.buf.len() as i32 + 4);
        self.emit(&i32bytes(back));
        let done = self.buf.len();
        self.patch_rel32(done_patch, done);
        self.emit(b"\x4b\x8d\x44\x01\x04"); // lea rax,[r9+r8+4]
        self.emit(b"\xc6\x00\x00"); // mov byte [rax],0
        self.emit(b"\x4c\x89\xc8"); // mov rax,r9
        self.emit_pop_reg(Reg::Rbx);
    }

    /// Zeroes the element bytes of a fresh dynamic-array allocation when they
    /// overlap memory that a scoped reset may previously have handed out.
    /// Input: r8 = allocation base, r15 = allocation end. Preserves rdi and
    /// leaves the eventual array result construction to the caller.
    fn emit_rezero_reused_array_memory(&mut self) {
        self.emit_push_reg(Reg::Rdi);
        self.emit(b"\x4c\x8b\x14\x25"); // mov r10,[ABS dirty_highwater]
        self.emit(&(DIRECT_NATIVE_HEAP_HIGHWATER_ADDR as u32).to_le_bytes());
        self.emit_alu_rr(AluOp::Cmp, Reg::R8, Reg::R10, true);
        let fresh_patch = self.emit_jcc32(0x83); // jae restore: allocation starts at/above dirty water

        self.emit_mov_rr(Reg::R9, Reg::R15, true);
        self.emit_alu_rr(AluOp::Cmp, Reg::R9, Reg::R10, true);
        let end_ready_patch = self.emit_jcc32(0x86); // jbe end_ready: whole allocation is below dirty water
        self.emit_mov_rr(Reg::R9, Reg::R10, true);
        let end_ready = self.buf.len();
        self.patch_rel32(end_ready_patch, end_ready);

        self.emit(b"\x49\x8d\x78\x04"); // lea rdi,[r8+4] (element bytes; header is explicit)
        self.emit_alu_rr(AluOp::Cmp, Reg::Rdi, Reg::R9, true);
        let empty_patch = self.emit_jcc32(0x83); // jae restore: no dirty element bytes
        self.emit_mov_rr(Reg::Rcx, Reg::R9, true);
        self.emit_alu_rr(AluOp::Sub, Reg::Rcx, Reg::Rdi, true);
        self.emit(b"\x31\xc0"); // xor eax,eax
        self.emit(b"\xf3\xaa"); // rep stosb

        let restore = self.buf.len();
        self.patch_rel32(fresh_patch, restore);
        self.patch_rel32(empty_patch, restore);
        self.emit_pop_reg(Reg::Rdi);
    }

    fn emit_dynamic_array_alloc(&mut self, element_type: &Type, zero_initialized: bool) {
        self.emit(b"\x85\xc9"); // test ecx,ecx
        self.emit(b"\x79\x02"); // jns +2
        self.emit(b"\x0f\x0b"); // ud2
        self.emit(b"\x89\xc9"); // mov ecx,ecx (zero-extend non-negative i32 length)
        self.emit(b"\x48\x89\xc8"); // mov rax,rcx
        self.emit(if type_width(element_type) == 8 { b"\x48\xc1\xe0\x03" } else { b"\x48\xc1\xe0\x02" }); // shl rax,log2(element width)
        self.emit(b"\x48\x83\xc0\x04"); // add rax,4
        self.emit(b"\x4d\x89\xf8"); // mov r8,r15
        self.emit_reserve_rax();
        self.emit(b"\x41\x89\x08"); // mov [r8],ecx
        if !zero_initialized {
            self.emit(b"\x4d\x8d\x48\x04"); // lea r9,[r8+4]
            self.emit(b"\x45\x31\xd2"); // xor r10d,r10d
            let loop_start = self.buf.len();
            self.emit(b"\x49\x39\xca"); // cmp r10,rcx
            self.emit(b"\x0f\x83");
            let done_patch = self.buf.len();
            self.emit(b"\x00\x00\x00\x00");
            if type_width(element_type) == 8 {
                self.emit(b"\x49\x89\x11"); // mov [r9],rdx
                self.emit(b"\x49\x83\xc1\x08"); // add r9,8
            } else {
                self.emit(b"\x41\x89\x11"); // mov [r9],edx
                self.emit(b"\x49\x83\xc1\x04"); // add r9,4
            }
            self.emit(b"\x49\x83\xc2\x01"); // add r10,1
            self.emit(b"\xe9");
            let back = loop_start as i32 - (self.buf.len() as i32 + 4);
            self.emit(&i32bytes(back));
            let done = self.buf.len() as i32;
            let rel = done - (done_patch as i32 + 4);
            self.buf[done_patch..done_patch + 4].copy_from_slice(&i32bytes(rel));
        }
        if zero_initialized {
            self.emit_rezero_reused_array_memory();
        }
        self.emit(b"\x4c\x89\xc0"); // mov rax,r8
    }

    fn expr_is_pure_no_assign(expr: &Expr) -> bool {
        match expr {
            Expr::IntLit(_) | Expr::I64Lit(_) | Expr::F32Lit(_) | Expr::F64Lit(_) | Expr::BoolLit(_) | Expr::StringLit(_) | Expr::Var(_) => true,
            Expr::Unary(_, inner) | Expr::Borrow { target: inner, .. } => Self::expr_is_pure_no_assign(inner),
            Expr::Binary(_, l, r) | Expr::Index(l, r) => {
                Self::expr_is_pure_no_assign(l) && Self::expr_is_pure_no_assign(r)
            }
            Expr::Field(inner, _) | Expr::TupleIndex(inner, _) => Self::expr_is_pure_no_assign(inner),
            Expr::Call(name, args) if matches!(name.as_str(), "len" | "i32" | "i64") => {
                args.iter().all(Self::expr_is_pure_no_assign)
            }
            _ => false,
        }
    }

    // Heme's internal calling convention passes binary64 bits in the same
    // register/stack slots as i64. Use baseline SSE2 only within an operation.
    fn encode_float_operands(&mut self, left: &Expr, right: &Expr) -> Result<()> {
        self.encode_expr(left)?;
        self.emit_push_reg(Reg::Rax);
        self.encode_expr(right)?;
        self.emit(b"\x66\x48\x0f\x6e\xc8"); // movq xmm1,rax (right)
        self.emit_pop_reg(Reg::Rax);
        self.emit(b"\x66\x48\x0f\x6e\xc0"); // movq xmm0,rax (left)
        Ok(())
    }

    fn emit_float_compare(&mut self, op: &str, double: bool) {
        // Flip < and <= so that all ordered tests exclude NaN.
        if double { self.buf.push(0x66); }
        self.emit(&[
            0x0f,
            0x2e,
            if matches!(op, "<" | "<=") { 0xc8 } else { 0xc1 },
        ]);
    }

    fn emit_float_binary(&mut self, op: &str, double: bool) -> Result<()> {
        let arithmetic = match op {
            "+" => Some(0x58),
            "-" => Some(0x5c),
            "*" => Some(0x59),
            "/" => Some(0x5e),
            _ => None,
        };
        if let Some(opcode) = arithmetic {
            self.emit(&[if double { 0xf2 } else { 0xf3 }, 0x0f, opcode, 0xc1]);
            if double {
                self.emit(b"\x66\x48\x0f\x7e\xc0"); // movq rax,xmm0
            } else {
                self.emit(b"\x66\x0f\x7e\xc0"); // movd eax,xmm0
            }
        } else {
            // UCOMISS/UCOMISD raise ZF, PF and CF together for unordered operands.
            self.emit_float_compare(op, double);
            match op {
                "==" => self.emit(b"\x0f\x94\xc0\x0f\x9b\xc1\x20\xc8"), // eq & ordered
                "!=" => self.emit(b"\x0f\x95\xc0\x0f\x9a\xc1\x08\xc8"), // ne | unordered
                ">" | "<" => self.emit(b"\x0f\x97\xc0"),                // seta al
                ">=" | "<=" => self.emit(b"\x0f\x93\xc0"),              // setae al
                _ => return err(format!("invalid native float operator {op}")),
            }
            self.emit(b"\x0f\xb6\xc0"); // movzx eax,al
        }
        Ok(())
    }

    fn emit_f64_to_int(&mut self, wide: bool) {
        self.emit(b"\x66\x48\x0f\x6e\xc0"); // movq xmm0,rax
        let max = if wide { i64::MAX } else { i32::MAX as i64 };
        let limit = if wide {
            0x43e0000000000000
        } else {
            0x41e0000000000000
        }; // 2^63 / 2^31
        self.emit_mov_r_imm(Reg::Rcx, limit, true);
        self.emit(b"\x66\x48\x0f\x6e\xc9\x66\x0f\x2e\xc1"); // ucomisd xmm0,xmm1
        let nan = self.emit_jcc32(0x8a);
        let high = self.emit_jcc32(0x83);
        // Clamp the low end before converting. Neither a CPU-specific
        // indefinite result nor the FP invalid-operation flag is needed.
        self.emit(b"\x48\x0f\xba\xf9\x3f"); // btc rcx,63
        self.emit(b"\x66\x48\x0f\x6e\xc9\xf2\x0f\x5f\xc1"); // movq / maxsd
        if wide {
            self.emit(b"\xf2\x48\x0f\x2c\xc0");
        } else {
            self.emit(b"\xf2\x0f\x2c\xc0\x48\x63\xc0");
        }
        let finish = self.emit_jmp32();
        self.patch_rel32(high, self.buf.len());
        self.emit_mov_r_imm(Reg::Rax, max, true);
        let saturated = self.emit_jmp32();
        self.patch_rel32(nan, self.buf.len());
        self.emit(b"\x31\xc0");
        self.patch_rel32(finish, self.buf.len());
        self.patch_rel32(saturated, self.buf.len());
    }

    // Input RAX / RCX, result in RAX. IDIV raises #DE for MIN/-1 as
    // well as zero, so handle every divisor of -1 with wrapping negation
    // or a zero remainder. Leave divide-by-zero to the processor.
    fn emit_signed_division(&mut self, wide: bool, remainder: bool) {
        self.emit_alu_r_imm(AluOp::Cmp, Reg::Rcx, -1, wide);
        self.emit(b"\x75\x00"); // jne idiv
        let guard_end = self.buf.len();
        if remainder {
            self.emit(b"\x31\xc0"); // xor eax,eax
        } else {
            self.emit_neg_r(Reg::Rax, wide);
        }
        self.emit(b"\xeb\x00"); // jmp done
        let idiv = self.buf.len();
        self.buf[guard_end - 1] = (idiv - guard_end) as u8;
        if wide {
            self.emit(b"\x48\x99\x48\xf7\xf9"); // cqo; idiv rcx
            if remainder {
                self.emit(b"\x48\x89\xd0");
            }
        } else {
            self.emit(b"\x99\xf7\xf9"); // cdq; idiv ecx
            if remainder {
                self.emit(b"\x89\xd0");
            }
        }
        self.buf[idiv - 1] = (self.buf.len() - idiv) as u8;
    }

    fn encode_expr(&mut self, expr: &Expr) -> Result<()> {
        match expr {
            Expr::IntLit(value) => self.mov_rax_imm(*value),
            Expr::I64Lit(value) => self.emit_mov_r_imm(Reg::Rax, *value, true),
            Expr::F32Lit(bits) => self.emit_mov_r_imm(Reg::Rax, i64::from(*bits), false),
            Expr::F64Lit(bits) => self.emit_mov_r_imm(Reg::Rax, *bits as i64, true),
            Expr::BoolLit(value) => self.mov_rax_imm(if *value { 1 } else { 0 }),
            Expr::StringLit(value) => {
                self.emit(b"\xb8"); // mov eax,imm32 (zero-extended string address)
                let patch = self.buf.len();
                self.emit(b"\x00\x00\x00\x00");
                self.string_patches.push((patch, value.clone()));
            }
            Expr::ArrayLit(items) => {
                let element_type = items.first().map(|item| self.infer_expr_type(item)).unwrap_or(Type::I32);
                let width = type_width(&element_type) as usize;
                let bytes = 4 + items.len() * width;
                self.emit_bump_alloc(bytes);
                self.emit(b"\x50"); // push base
                self.emit(b"\x4c\x8b\x1c\x24"); // mov r11,[rsp]
                self.emit(b"\x41\xc7\x03"); // mov dword [r11],len
                self.emit(&i32bytes(items.len() as i32));
                for (index, item) in items.iter().enumerate() {
                    self.encode_expr(item)?;
                    self.emit(b"\x4c\x8b\x1c\x24"); // mov r11,[rsp]
                    if width == 8 {
                        self.emit(b"\x49\x89\x83"); // mov [r11+disp32],rax
                    } else {
                        self.emit(b"\x41\x89\x83"); // mov [r11+disp32],eax
                    }
                    self.emit(&i32bytes((4 + index * width) as i32));
                }
                self.emit(b"\x58"); // pop rax (base)
            }
            Expr::Index(array, index) => {
                let array_type = self.infer_expr_type(array);
                let target_is_string = array_type == Type::Str;
                let element_type = if target_is_string { Type::I32 } else { array_element_type(&array_type).unwrap_or(Type::I32) };
                if let Expr::Var(aname) = array.as_ref() {
                    let ainfo = self.lookup(aname)?;
                    let unchecked = self.proven_index_exprs.contains(&(expr as *const Expr as usize))
                        || self.is_bounds_unchecked(array, index);
                    if let Expr::Var(iname) = index.as_ref() {
                        let iinfo = self.lookup(iname)?;
                        if let VarLoc::Reg(ireg) = iinfo.loc {
                            let base_reg = match ainfo.loc {
                                VarLoc::Reg(areg) => areg,
                                _ => {
                                    self.load_var_to_reg(&ainfo, Reg::R11);
                                    Reg::R11
                                }
                            };
                            if !unchecked {
                                self.emit_bounds_check_reg(ireg, base_reg);
                            }
                            self.emit_sib_load(Reg::Rax, base_reg, ireg, &element_type, target_is_string);
                            self.record_checked_bound(array, index);
                            return Ok(());
                        }
                    }
                    self.encode_expr(index)?;
                    let base_reg = match ainfo.loc {
                        VarLoc::Reg(areg) => areg,
                        _ => {
                            self.load_var_to_reg(&ainfo, Reg::R11);
                            Reg::R11
                        }
                    };
                    if !unchecked {
                        self.emit_bounds_check_reg(Reg::Rax, base_reg);
                    }
                    self.emit_sib_load(Reg::Rax, base_reg, Reg::Rax, &element_type, target_is_string);
                    self.record_checked_bound(array, index);
                    return Ok(());
                }
                self.encode_expr(array)?;
                self.emit_push_reg(Reg::Rax);
                self.encode_expr(index)?;
                self.emit_pop_reg(Reg::R11);
                self.emit_bounds_check_reg(Reg::Rax, Reg::R11);
                self.emit_sib_load(Reg::Rax, Reg::R11, Reg::Rax, &element_type, target_is_string);
            }
            Expr::RecordLit(fields) => {
                let mut typed = fields.iter()
                    .map(|(name, value)| (name.clone(), self.infer_expr_type(value)))
                    .collect::<Vec<_>>();
                typed.sort_by(|a, b| a.0.cmp(&b.0));
                let (offsets, total_bytes) = record_layout(&typed);
                self.emit_bump_alloc(total_bytes as usize);
                self.emit(b"\x50"); // push record base
                self.emit(b"\x4c\x8b\x1c\x24"); // mov r11,[rsp]
                self.emit(b"\x41\xc7\x03"); // mov dword [r11],field_count
                self.emit(&i32bytes(fields.len() as i32));
                for (name, value) in fields {
                    let index = typed.iter().position(|(field_name, _)| field_name == name).unwrap();
                    let (_, typ) = &typed[index];
                    self.encode_expr(value)?;
                    self.emit(b"\x4c\x8b\x1c\x24"); // mov r11,[rsp]
                    if type_width(typ) == 8 {
                        self.emit(b"\x49\x89\x83"); // mov [r11+disp32],rax
                    } else {
                        self.emit(b"\x41\x89\x83"); // mov [r11+disp32],eax
                    }
                    self.emit(&i32bytes(offsets[index] as i32));
                }
                self.emit(b"\x58"); // pop rax (record base)
            }
            Expr::Field(record, field) => {
                let record_type = self.infer_expr_type(record);
                let Type::Record(fields) = record_type else {
                    return err("internal native backend error: field access on non-record");
                };
                let index = fields.iter().position(|(name, _)| name == field).unwrap();
                let (offsets, _) = record_layout(&fields);
                self.encode_expr(record)?;
                let offset = offsets[index] as i32;
                let field_type = &fields[index].1;
                if type_width(field_type) == 8 {
                    self.emit(b"\x48\x8b\x80"); // mov rax,[rax+disp32]
                    self.emit(&i32bytes(offset));
                } else if *field_type == Type::I32 {
                    self.emit(b"\x48\x63\x80"); // movsxd rax,dword [rax+disp32]
                    self.emit(&i32bytes(offset));
                } else {
                    self.emit(b"\x8b\x80"); // mov eax,[rax+disp32]
                    self.emit(&i32bytes(offset));
                }
            }
            Expr::TupleIndex(tuple, field) => {
                let tuple_type = self.infer_expr_type(tuple);
                let Type::Tuple(items) = tuple_type else {
                    return err("internal native backend error: field access on non-tuple");
                };
                let (offsets, _) = tuple_layout(&items);
                self.encode_expr(tuple)?;
                let offset = offsets[*field] as i32;
                let field_type = &items[*field];
                if type_width(field_type) == 8 {
                    self.emit(b"\x48\x8b\x80"); // mov rax,[rax+disp32]
                    self.emit(&i32bytes(offset));
                } else if *field_type == Type::I32 {
                    self.emit(b"\x48\x63\x80"); // movsxd rax,dword [rax+disp32]
                    self.emit(&i32bytes(offset));
                } else {
                    self.emit(b"\x8b\x80"); // mov eax,[rax+disp32]
                    self.emit(&i32bytes(offset));
                }
            }
            Expr::Var(name) => {
                let info = self.lookup(name)?;
                self.load_var_to_reg(&info, Reg::Rax);
            }
            Expr::Unary(op, inner) => {
                if let Some(cv) = self.eval_const(expr) {
                    match cv {
                        ConstVal::I32(v) => self.mov_rax_imm(v),
                        ConstVal::I64(v) => self.emit_mov_r_imm(Reg::Rax, v, true),
                        ConstVal::Bool(b) => self.mov_rax_imm(if b { 1 } else { 0 }),
                    }
                    return Ok(());
                }
                self.encode_expr(inner)?;
                match op.as_str() {
                    "-" => {
                        let ty = self.infer_expr_type(inner);
                        if *crate::compiler::peel_borrow(&ty) == Type::F32 {
                            self.emit(b"\x0f\xba\xf8\x1f"); // btc eax,31
                            return Ok(());
                        }
                        if *crate::compiler::peel_borrow(&ty) == Type::F64 {
                            self.emit(b"\x48\x0f\xba\xf8\x3f"); // btc rax,63
                            return Ok(());
                        }
                        let wide = ty == Type::I64;
                        self.emit_neg_r(Reg::Rax, wide);
                    }
                    "!" => {
                        self.cmp_rax_zero();
                        self.emit(b"\x0f\x94\xc0\x48\x0f\xb6\xc0");
                    }
                    _ => return err(format!("internal native backend error: unknown unary {op}")),
                }
            }
            Expr::Binary(op, left, right) => {
                if let Some(cv) = self.eval_const(expr) {
                    match cv {
                        ConstVal::I32(v) => self.mov_rax_imm(v),
                        ConstVal::I64(v) => self.emit_mov_r_imm(Reg::Rax, v, true),
                        ConstVal::Bool(b) => self.mov_rax_imm(if b { 1 } else { 0 }),
                    }
                    return Ok(());
                }
                if op == "&&" || op == "||" {
                    self.encode_expr(left)?;
                    self.cmp_rax_zero();
                    self.emit(if op == "&&" { b"\x0f\x84" } else { b"\x0f\x85" });
                    let shortcut_patch = self.buf.len();
                    self.emit(b"\x00\x00\x00\x00");
                    self.checked_bounds.clear();
                    self.encode_expr(right)?;
                    self.cmp_rax_zero();
                    self.emit(b"\x0f\x95\xc0\x48\x0f\xb6\xc0"); // setne al; movzx rax,al
                    self.emit(b"\xe9");
                    let end_patch = self.buf.len();
                    self.emit(b"\x00\x00\x00\x00");
                    let shortcut_target = self.buf.len() as i32;
                    let rel_shortcut = shortcut_target - (shortcut_patch as i32 + 4);
                    self.buf[shortcut_patch..shortcut_patch + 4].copy_from_slice(&i32bytes(rel_shortcut));
                    if op == "&&" {
                        self.emit(b"\x31\xc0"); // xor eax,eax
                    } else {
                        self.mov_rax_imm(1);
                    }
                    let end_target = self.buf.len() as i32;
                    let rel_end = end_target - (end_patch as i32 + 4);
                    self.buf[end_patch..end_patch + 4].copy_from_slice(&i32bytes(rel_end));
                    self.checked_bounds.clear();
                    return Ok(());
                }
                if matches!(op.as_str(), "==" | "!=")
                    && self.infer_expr_type(left) == Type::Str
                    && self.infer_expr_type(right) == Type::Str
                {
                    self.encode_expr(left)?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(right)?;
                    self.emit_pop_reg(Reg::R11);
                    self.emit_push_reg(Reg::Rbx);
                    self.emit_push_reg(Reg::R8);
                    self.emit_mov_rr(Reg::Rbx, Reg::R11, true);
                    self.emit_string_eq();
                    self.emit_pop_reg(Reg::R8);
                    self.emit_pop_reg(Reg::Rbx);
                    if op == "!=" {
                        self.emit(b"\x48\x83\xf0\x01"); // xor rax,1
                    }
                    return Ok(());
                }

                let operand_type = self.infer_expr_type(left);
                let operand = crate::compiler::peel_borrow(&operand_type);
                if matches!(operand, Type::F32 | Type::F64) {
                    self.encode_float_operands(left, right)?;
                    return self.emit_float_binary(op, *operand == Type::F64);
                }
                let wide = operand_type == Type::I64;

                // Direct bitwise NOT lowering: `x ^ -1` or `-1 ^ x` -> `not eax`/`not rax`.
                if op == "^" {
                    let r_is_neg1 = matches!(
                        self.eval_const(right),
                        Some(ConstVal::I32(-1)) | Some(ConstVal::I64(-1))
                    );
                    if r_is_neg1 {
                        self.encode_expr(left)?;
                        self.emit_not_r(Reg::Rax, wide);
                        return Ok(());
                    }
                    let l_is_neg1 = matches!(
                        self.eval_const(left),
                        Some(ConstVal::I32(-1)) | Some(ConstVal::I64(-1))
                    );
                    if l_is_neg1 {
                        self.encode_expr(right)?;
                        self.emit_not_r(Reg::Rax, wide);
                        return Ok(());
                    }
                }

                if op == "&" {
                    if let Some((value, amt, shift_wide)) = self.masked_shift_simplification(left, right) {
                        self.encode_expr(value)?;
                        if amt != 0 {
                            self.emit_shift_r_imm(ShiftOp::Shr, Reg::Rax, amt, shift_wide);
                        }
                        return Ok(());
                    }

                    let and_width = if wide { 64 } else { 32 };
                    let all_bits = if wide { u64::MAX } else { (1u64 << 32) - 1 };
                    let right_bits = self.eval_const(right).and_then(|value| Self::const_masked_bits(value, and_width));
                    if right_bits == Some(all_bits) {
                        self.encode_expr(left)?;
                        return Ok(());
                    }
                    if right_bits == Some(0) {
                        // Preserve strict evaluation: indexing and arithmetic
                        // subexpressions may trap even though the final result is zero.
                        self.encode_expr(left)?;
                        self.mov_rax_imm(0);
                        return Ok(());
                    }
                    let left_bits = self.eval_const(left).and_then(|value| Self::const_masked_bits(value, and_width));
                    if left_bits == Some(all_bits) {
                        self.encode_expr(right)?;
                        return Ok(());
                    }
                    if left_bits == Some(0) {
                        self.encode_expr(right)?;
                        self.mov_rax_imm(0);
                        return Ok(());
                    }
                }

                // Immediate shift counts: `x << k`, `x >> k`, `x >>> k` -> `shl/sar/shr rax, imm8`.
                if let Some(shift_op) = match op.as_str() {
                    "<<" => Some(ShiftOp::Shl),
                    ">>" => Some(ShiftOp::Sar),
                    ">>>" => Some(ShiftOp::Shr),
                    _ => None,
                } {
                    if let Some(rc) = self.eval_const(right) {
                        let raw = match rc {
                            ConstVal::I32(v) => v as i64,
                            ConstVal::I64(v) => v,
                            ConstVal::Bool(_) => 0,
                        };
                        let amt = if wide { (raw as u64 & 63) as u8 } else { (raw as u32 & 31) as u8 };
                        self.encode_expr(left)?;
                        if amt != 0 {
                            self.emit_shift_r_imm(shift_op, Reg::Rax, amt, wide);
                        }
                        return Ok(());
                    }
                    if let Expr::Var(rname) = right.as_ref() {
                        let rinfo = self.lookup(rname)?;
                        self.encode_expr(left)?;
                        self.load_var_to_reg(&rinfo, Reg::Rcx);
                        self.emit_shift_r_cl(shift_op, Reg::Rax, wide);
                        return Ok(());
                    }
                }

                // Constant RHS (fits in imm32) for ALU, multiply, and comparisons.
                if let Some(rc) = self.eval_const(right) {
                    let imm32_opt: Option<i32> = match rc {
                        ConstVal::I32(v) => Some(v),
                        ConstVal::I64(v) => i32::try_from(v).ok(),
                        ConstVal::Bool(b) => Some(if b { 1 } else { 0 }),
                    };
                    if let Some(imm) = imm32_opt {
                        if let Expr::Var(name) = left.as_ref() {
                            if !wide && matches!(op.as_str(), "+" | "-") {
                                if let Ok(info) = self.lookup(name) {
                                    if info.loc == VarLoc::Reg(Reg::R12) {
                                        let disp = if op == "+" { imm } else { imm.wrapping_neg() };
                                        self.lea_rax_r12_imm(disp);
                                        return Ok(());
                                    }
                                }
                            }
                        }
                        match op.as_str() {
                            "+" => {
                                self.encode_expr(left)?;
                                self.emit_alu_r_imm(AluOp::Add, Reg::Rax, imm, wide);
                                return Ok(());
                            }
                            "-" => {
                                self.encode_expr(left)?;
                                self.emit_alu_r_imm(AluOp::Sub, Reg::Rax, imm, wide);
                                return Ok(());
                            }
                            "&" => {
                                self.encode_expr(left)?;
                                self.emit_alu_r_imm(AluOp::And, Reg::Rax, imm, wide);
                                return Ok(());
                            }
                            "|" => {
                                self.encode_expr(left)?;
                                self.emit_alu_r_imm(AluOp::Or, Reg::Rax, imm, wide);
                                return Ok(());
                            }
                            "^" => {
                                self.encode_expr(left)?;
                                self.emit_alu_r_imm(AluOp::Xor, Reg::Rax, imm, wide);
                                return Ok(());
                            }
                            "*" => {
                                self.encode_expr(left)?;
                                if !self.emit_mul_imm_strength_reduced(imm, wide) {
                                    self.emit_alu_r_imm(AluOp::Imul, Reg::Rax, imm, wide);
                                }
                                return Ok(());
                            }
                            "==" | "!=" | "<" | "<=" | ">" | ">=" => {
                                self.encode_expr(left)?;
                                self.emit_alu_r_imm(AluOp::Cmp, Reg::Rax, imm, wide);
                                self.emit(&[0x0f, setcc(op), 0xc0]);
                                self.emit(b"\x48\x0f\xb6\xc0");
                                return Ok(());
                            }
                            _ => {}
                        }
                    }
                }

                // Constant LHS (fits in imm32) for commutative ALU/multiply/comparisons.
                if let Some(lc) = self.eval_const(left) {
                    let imm32_opt: Option<i32> = match lc {
                        ConstVal::I32(v) => Some(v),
                        ConstVal::I64(v) => i32::try_from(v).ok(),
                        ConstVal::Bool(b) => Some(if b { 1 } else { 0 }),
                    };
                    if let Some(imm) = imm32_opt {
                        match op.as_str() {
                            "+" => {
                                self.encode_expr(right)?;
                                self.emit_alu_r_imm(AluOp::Add, Reg::Rax, imm, wide);
                                return Ok(());
                            }
                            "&" => {
                                self.encode_expr(right)?;
                                self.emit_alu_r_imm(AluOp::And, Reg::Rax, imm, wide);
                                return Ok(());
                            }
                            "|" => {
                                self.encode_expr(right)?;
                                self.emit_alu_r_imm(AluOp::Or, Reg::Rax, imm, wide);
                                return Ok(());
                            }
                            "^" => {
                                self.encode_expr(right)?;
                                self.emit_alu_r_imm(AluOp::Xor, Reg::Rax, imm, wide);
                                return Ok(());
                            }
                            "*" => {
                                self.encode_expr(right)?;
                                if !self.emit_mul_imm_strength_reduced(imm, wide) {
                                    self.emit_alu_r_imm(AluOp::Imul, Reg::Rax, imm, wide);
                                }
                                return Ok(());
                            }
                            "==" | "!=" | "<" | "<=" | ">" | ">=" => {
                                let swapped = match op.as_str() {
                                    "<" => ">",
                                    "<=" => ">=",
                                    ">" => "<",
                                    ">=" => "<=",
                                    other => other,
                                };
                                self.encode_expr(right)?;
                                self.emit_alu_r_imm(AluOp::Cmp, Reg::Rax, imm, wide);
                                self.emit(&[0x0f, setcc(swapped), 0xc0]);
                                self.emit(b"\x48\x0f\xb6\xc0");
                                return Ok(());
                            }
                            _ => {}
                        }
                    }
                }

                // Keep a completed left operand in R11 while loading a simple
                // register-indexed array/string element. R11 is never assigned to
                // user variables, and this direct index lowering does not use it,
                // so this avoids a store-forwarding round trip through the stack
                // without changing strict left-to-right evaluation.
                if op == "+" && !matches!(left.as_ref(), Expr::Var(_)) {
                    if let Expr::Index(array, index) = right.as_ref() {
                        if let (Expr::Var(aname), Expr::Var(iname)) = (array.as_ref(), index.as_ref()) {
                            let ainfo = self.lookup(aname)?;
                            let iinfo = self.lookup(iname)?;
                            if matches!(ainfo.loc, VarLoc::Reg(_)) && matches!(iinfo.loc, VarLoc::Reg(_)) {
                                self.encode_expr(left)?;
                                self.emit_mov_rr(Reg::R11, Reg::Rax, true);
                                self.encode_expr(right)?;
                                self.emit_alu_rr(AluOp::Add, Reg::Rax, Reg::R11, wide);
                                return Ok(());
                            }
                        }
                    }
                }

                // Direct register or stack-slot RHS without stack push/pop.
                if let Expr::Var(rname) = right.as_ref() {
                    let rinfo = self.lookup(rname)?;
                    let alu_op = match op.as_str() {
                        "+" => Some(AluOp::Add),
                        "-" => Some(AluOp::Sub),
                        "&" => Some(AluOp::And),
                        "|" => Some(AluOp::Or),
                        "^" => Some(AluOp::Xor),
                        _ => None,
                    };
                    if let Some(aop) = alu_op {
                        self.encode_expr(left)?;
                        match rinfo.loc {
                            VarLoc::Reg(rreg) => self.emit_alu_rr(aop, Reg::Rax, rreg, wide),
                            VarLoc::Slot(rslot) => self.emit_alu_r_rbp(aop, Reg::Rax, -(rslot as i32 * 8), wide),
                            VarLoc::Const(_) => {
                                self.load_var_to_reg(&rinfo, Reg::R11);
                                self.emit_alu_rr(aop, Reg::Rax, Reg::R11, wide);
                            }
                        }
                        return Ok(());
                    }
                    if op == "*" {
                        self.encode_expr(left)?;
                        match rinfo.loc {
                            VarLoc::Reg(rreg) => self.emit_alu_rr(AluOp::Imul, Reg::Rax, rreg, wide),
                            VarLoc::Slot(rslot) => self.emit_alu_r_rbp(AluOp::Imul, Reg::Rax, -(rslot as i32 * 8), wide),
                            VarLoc::Const(_) => {
                                self.load_var_to_reg(&rinfo, Reg::R11);
                                self.emit_alu_rr(AluOp::Imul, Reg::Rax, Reg::R11, wide);
                            }
                        }
                        return Ok(());
                    }
                    if matches!(op.as_str(), "/" | "%") {
                        self.encode_expr(left)?;
                        self.load_var_to_reg(&rinfo, Reg::Rcx);
                        self.emit_signed_division(wide, op == "%");
                        return Ok(());
                    }
                    if matches!(op.as_str(), "==" | "!=" | "<" | "<=" | ">" | ">=") {
                        self.encode_expr(left)?;
                        match rinfo.loc {
                            VarLoc::Reg(rreg) => self.emit_alu_rr(AluOp::Cmp, Reg::Rax, rreg, wide),
                            VarLoc::Slot(rslot) => self.emit_alu_r_rbp(AluOp::Cmp, Reg::Rax, -(rslot as i32 * 8), wide),
                            VarLoc::Const(_) => {
                                self.load_var_to_reg(&rinfo, Reg::R11);
                                self.emit_alu_rr(AluOp::Cmp, Reg::Rax, Reg::R11, wide);
                            }
                        }
                        self.emit(&[0x0f, setcc(op), 0xc0]);
                        self.emit(b"\x48\x0f\xb6\xc0");
                        return Ok(());
                    }
                }

                // Commutative pure-RHS swap: `var op complex_expr` -> evaluate `complex_expr`, then `op var`.
                if let Expr::Var(lname) = left.as_ref() {
                    if matches!(op.as_str(), "+" | "*" | "&" | "|" | "^")
                        && Self::expr_is_pure_no_assign(right)
                    {
                        let linfo = self.lookup(lname)?;
                        self.encode_expr(right)?;
                        let aop = match op.as_str() {
                            "+" => AluOp::Add,
                            "*" => AluOp::Imul,
                            "&" => AluOp::And,
                            "|" => AluOp::Or,
                            _ => AluOp::Xor,
                        };
                        match linfo.loc {
                            VarLoc::Reg(lreg) => self.emit_alu_rr(aop, Reg::Rax, lreg, wide),
                            VarLoc::Slot(lslot) => self.emit_alu_r_rbp(aop, Reg::Rax, -(lslot as i32 * 8), wide),
                            VarLoc::Const(_) => {
                                self.load_var_to_reg(&linfo, Reg::R11);
                                self.emit_alu_rr(aop, Reg::Rax, Reg::R11, wide);
                            }
                        }
                        return Ok(());
                    }
                }

                // General fallback using R11 (never clobbers RBX).
                self.encode_expr(left)?;
                self.emit_push_reg(Reg::Rax);
                self.encode_expr(right)?;
                self.emit_pop_reg(Reg::R11);
                match op.as_str() {
                    "+" => self.emit_alu_rr(AluOp::Add, Reg::Rax, Reg::R11, wide),
                    "-" => {
                        self.emit_alu_rr(AluOp::Sub, Reg::R11, Reg::Rax, wide);
                        if wide {
                            self.emit_mov_rr(Reg::Rax, Reg::R11, true);
                        } else {
                            self.emit_movsxd_rr(Reg::Rax, Reg::R11);
                        }
                    }
                    "*" => self.emit_alu_rr(AluOp::Imul, Reg::Rax, Reg::R11, wide),
                    "&" => self.emit_alu_rr(AluOp::And, Reg::Rax, Reg::R11, wide),
                    "|" => self.emit_alu_rr(AluOp::Or, Reg::Rax, Reg::R11, wide),
                    "^" => self.emit_alu_rr(AluOp::Xor, Reg::Rax, Reg::R11, wide),
                    "<<" | ">>" | ">>>" => {
                        self.emit_mov_rr(Reg::Rcx, Reg::Rax, true);
                        self.emit_mov_rr(Reg::Rax, Reg::R11, wide);
                        let sop = match op.as_str() {
                            "<<" => ShiftOp::Shl,
                            ">>" => ShiftOp::Sar,
                            _ => ShiftOp::Shr,
                        };
                        self.emit_shift_r_cl(sop, Reg::Rax, wide);
                    }
                    "/" | "%" => {
                        self.emit_mov_rr(Reg::Rcx, Reg::Rax, true);
                        self.emit_mov_rr(Reg::Rax, Reg::R11, wide);
                        self.emit_signed_division(wide, op == "%");
                    }
                    "==" | "!=" | "<" | "<=" | ">" | ">=" => {
                        self.emit_alu_rr(AluOp::Cmp, Reg::R11, Reg::Rax, wide);
                        self.emit(&[0x0f, setcc(op), 0xc0]);
                        self.emit(b"\x48\x0f\xb6\xc0");
                    }
                    "&&" => self.emit_alu_rr(AluOp::And, Reg::Rax, Reg::R11, true),
                    "||" => self.emit_alu_rr(AluOp::Or, Reg::Rax, Reg::R11, true),
                    _ => return err(format!("internal native backend error: unknown binary {op}")),
                }
            }
            Expr::Call(name, args) => {
                if name == "tuple" {
                    let types = args.iter().map(|arg| self.infer_expr_type(arg)).collect::<Vec<_>>();
                    let (offsets, total_bytes) = tuple_layout(&types);
                    self.emit_bump_alloc(total_bytes as usize);
                    self.emit(b"\x50"); // push tuple base
                    self.emit(b"\x4c\x8b\x1c\x24"); // mov r11,[rsp]
                    self.emit(b"\x41\xc7\x03"); // mov dword [r11],field_count
                    self.emit(&i32bytes(args.len() as i32));
                    for ((arg, typ), offset) in args.iter().zip(&types).zip(&offsets) {
                        self.encode_expr(arg)?;
                        self.emit(b"\x4c\x8b\x1c\x24"); // mov r11,[rsp]
                        if type_width(typ) == 8 {
                            self.emit(b"\x49\x89\x83"); // mov [r11+disp32],rax
                        } else {
                            self.emit(b"\x41\x89\x83"); // mov [r11+disp32],eax
                        }
                        self.emit(&i32bytes(*offset as i32));
                    }
                    self.emit(b"\x58"); // pop rax (tuple base)
                    return Ok(());
                }
                if crate::compiler::numeric_result(name).is_some() && !self.signatures.contains_key(name)
                {
                    let ty = self.infer_expr_type(&args[0]);
                    let from = crate::compiler::peel_borrow(&ty);
                    self.encode_expr(&args[0])?;
                    match name.as_str() {
                        "f64_bits" | "f64_from_bits" | "f32_from_bits" => return Ok(()),
                        "f32_bits" => {
                            self.emit(b"\x48\x63\xc0"); // sign-extend the i32 result
                            return Ok(());
                        }
                        "f32" | "f32_sqrt" => {
                            if name == "f32_sqrt" {
                                self.emit(b"\x66\x0f\x6e\xc0\xf3\x0f\x51\xc0"); // movd / sqrtss
                            } else if *from == Type::F64 {
                                self.emit(b"\x66\x48\x0f\x6e\xc0\xf2\x0f\x5a\xc0"); // cvtsd2ss
                            } else if *from == Type::I64 {
                                self.emit(b"\xf3\x48\x0f\x2a\xc0"); // cvtsi2ss xmm0,rax
                            } else {
                                self.emit(b"\xf3\x0f\x2a\xc0"); // cvtsi2ss xmm0,eax
                            }
                            self.emit(b"\x66\x0f\x7e\xc0"); // movd eax,xmm0
                            return Ok(());
                        }
                        "f64" | "f64_sqrt" => {
                            if name == "f64_sqrt" {
                                self.emit(b"\x66\x48\x0f\x6e\xc0\xf2\x0f\x51\xc0"); // movq / sqrtsd
                            } else if *from == Type::F32 {
                                self.emit(b"\x66\x0f\x6e\xc0\xf3\x0f\x5a\xc0"); // cvtss2sd
                            } else if *from == Type::I64 {
                                self.emit(b"\xf2\x48\x0f\x2a\xc0"); // cvtsi2sd xmm0,rax
                            } else {
                                self.emit(b"\xf2\x0f\x2a\xc0"); // cvtsi2sd xmm0,eax
                            }
                            self.emit(b"\x66\x48\x0f\x7e\xc0"); // movq rax,xmm0
                            return Ok(());
                        }
                        _ if matches!(from, Type::F32 | Type::F64) => {
                            if *from == Type::F32 {
                                // Widen exactly before using the common saturation path.
                                self.emit(b"\x66\x0f\x6e\xc0\xf3\x0f\x5a\xc0\x66\x48\x0f\x7e\xc0");
                            }
                            self.emit_f64_to_int(name == "i64");
                            return Ok(());
                        }
                        _ => {}
                    }
                    self.emit(b"\x48\x63\xc0"); // movsxd rax,eax: sign-extend the low 32 bits
                    return Ok(());
                }
                if name == "substring" {
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[2])?;
                    self.emit_pop_reg(Reg::Rdx);
                    self.emit_pop_reg(Reg::R11);
                    self.emit_push_reg(Reg::Rbx);
                    self.emit_mov_rr(Reg::Rbx, Reg::R11, true);
                    self.emit_substring();
                    self.emit_pop_reg(Reg::Rbx);
                    return Ok(());
                }
                if name == "byte_string" {
                    self.encode_expr(&args[0])?;
                    self.emit(b"\x48\x89\xc2"); // mov rdx,rax (byte value)
                    self.emit_bump_alloc(6);
                    self.emit(b"\xc7\x00\x01\x00\x00\x00"); // mov dword [rax],1
                    self.emit(b"\x88\x50\x04"); // mov [rax+4],dl
                    self.emit(b"\xc6\x40\x05\x00"); // mov byte [rax+5],0
                    return Ok(());
                }
                if name == "arg_count" {
                    if !args.is_empty() {
                        return err("native arg_count expects no arguments");
                    }
                    self.emit_arg_count();
                    return Ok(());
                }
                if name == "arg" {
                    if args.len() != 1 {
                        return err("native arg expects one index argument");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_arg();
                    return Ok(());
                }
                if name == "clock_monotonic_ns" {
                    if !args.is_empty() {
                        return err("native clock_monotonic_ns expects no arguments");
                    }
                    self.emit_clock_monotonic_ns();
                    return Ok(());
                }
                if name == "sys_is_err" {
                    if args.len() != 1 {
                        return err("native sys_is_err expects one i64 argument");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_sys_is_err();
                    return Ok(());
                }
                if name == "sys_errno" {
                    if args.len() != 1 {
                        return err("native sys_errno expects one i64 argument");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_sys_errno();
                    return Ok(());
                }
                if name == "sys_openat" {
                    if args.len() != 4 {
                        return err("native sys_openat expects 4 arguments");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[2])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[3])?;
                    self.emit_sys_openat();
                    return Ok(());
                }
                if name == "sys_close" {
                    if args.len() != 1 {
                        return err("native sys_close expects 1 argument");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_sys_close();
                    return Ok(());
                }
                if name == "sys_read" {
                    if args.len() != 2 {
                        return err("native sys_read expects 2 arguments");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_sys_buffer_record(BufferSyscallKind::Read);
                    return Ok(());
                }
                if name == "sys_write" {
                    if args.len() != 2 {
                        return err("native sys_write expects 2 arguments");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_sys_write();
                    return Ok(());
                }
                if name == "sys_lseek" {
                    if args.len() != 3 {
                        return err("native sys_lseek expects 3 arguments");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[2])?;
                    self.emit_sys_lseek();
                    return Ok(());
                }
                if name == "sys_fstat_size" {
                    if args.len() != 1 {
                        return err("native sys_fstat_size expects 1 argument");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_sys_fstat_size();
                    return Ok(());
                }
                if name == "sys_clock_gettime_ns" {
                    if args.len() != 1 {
                        return err("native sys_clock_gettime_ns expects 1 argument");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_sys_clock_gettime_ns();
                    return Ok(());
                }
                if name == "sys_statx" {
                    if args.len() != 4 {
                        return err("native sys_statx expects 4 arguments");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[2])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[3])?;
                    self.emit_sys_statx();
                    return Ok(());
                }
                if name == "sys_openat_ptr" {
                    if args.len() != 4 { return err("native sys_openat_ptr expects 4 arguments"); }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[2])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[3])?;
                    self.emit_sys_openat_ptr();
                    return Ok(());
                }
                if name == "sys_statx_ptr" {
                    if args.len() != 4 { return err("native sys_statx_ptr expects 4 arguments"); }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[2])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[3])?;
                    self.emit_sys_statx_ptr();
                    return Ok(());
                }
                if name == "sys_openat2_ptr" {
                    if args.len() != 5 { return err("native sys_openat2_ptr expects 5 arguments"); }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[2])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[3])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[4])?;
                    self.emit_sys_openat2_ptr();
                    return Ok(());
                }
                if name == "sys_openat2" {
                    if args.len() != 5 {
                        return err("native sys_openat2 expects 5 arguments");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[2])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[3])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[4])?;
                    self.emit_sys_openat2();
                    return Ok(());
                }
                if name == "sys_mkdirat" {
                    if args.len() != 3 {
                        return err("native sys_mkdirat expects 3 arguments");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[2])?;
                    self.emit_sys_mkdirat();
                    return Ok(());
                }
                if name == "sys_unlinkat" {
                    if args.len() != 3 {
                        return err("native sys_unlinkat expects 3 arguments");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[2])?;
                    self.emit_sys_unlinkat();
                    return Ok(());
                }
                if name == "sys_renameat2" {
                    if args.len() != 5 {
                        return err("native sys_renameat2 expects 5 arguments");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[2])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[3])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[4])?;
                    self.emit_sys_renameat2();
                    return Ok(());
                }
                if name == "sys_getdents64" || name == "sys_read_dir" {
                    if args.len() != if name == "sys_read_dir" { 3 } else { 2 } {
                        return err(format!("native {name}: wrong argument count"));
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    if name == "sys_read_dir" {
                        // Linux has no bulk metadata in getdents64. Evaluate
                        // the hint in order even though it has no native flag.
                        self.emit_push_reg(Reg::Rax);
                        self.encode_expr(&args[2])?;
                        self.emit_pop_reg(Reg::Rax);
                    }
                    self.emit_sys_buffer_record(BufferSyscallKind::Getdents64);
                    return Ok(());
                }
                if name == "sys_ftruncate" {
                    if args.len() != 2 {
                        return err("native sys_ftruncate expects 2 arguments");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_sys_ftruncate();
                    return Ok(());
                }
                if name == "sys_fsync" {
                    if args.len() != 1 {
                        return err("native sys_fsync expects 1 argument");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_sys_fsync();
                    return Ok(());
                }
                if name == "sys_pipe2" {
                    if args.len() != 1 {
                        return err("native sys_pipe2 expects 1 argument");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_sys_pipe2();
                    return Ok(());
                }
                if name == "sys_dup" {
                    if args.len() != 1 {
                        return err("native sys_dup expects 1 argument");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_sys_dup();
                    return Ok(());
                }
                if name == "sys_dup3" {
                    if args.len() != 3 {
                        return err("native sys_dup3 expects 3 arguments");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[2])?;
                    self.emit_sys_dup3();
                    return Ok(());
                }
                if name == "sys_parallelism" {
                    if !args.is_empty() {
                        return err("native sys_parallelism expects no arguments");
                    }
                    self.emit_sys_parallelism();
                    return Ok(());
                }
                if name == "sys_sched_yield" {
                    if !args.is_empty() { return err("native sys_sched_yield expects no arguments"); }
                    self.emit_syscall_once(24);
                    self.emit(b"\x31\xc0"); // xor eax,eax (unit)
                    return Ok(());
                }
                if name == "sys_exit" {
                    if args.len() != 1 {
                        return err("native sys_exit expects 1 argument");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_sys_exit();
                    return Ok(());
                }
                if name == "sys_fork" {
                    if !args.is_empty() {
                        return err("native sys_fork expects no arguments");
                    }
                    self.emit_sys_fork();
                    return Ok(());
                }
                if name == "sys_execve" {
                    if args.len() != 3 {
                        return err("native sys_execve expects 3 arguments");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[2])?;
                    self.emit_sys_execve();
                    return Ok(());
                }
                if name == "sys_wait4" {
                    if args.len() != 2 {
                        return err("native sys_wait4 expects 2 arguments");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_sys_wait4();
                    return Ok(());
                }
                if name == "sys_getrandom" {
                    if args.len() != 1 {
                        return err("native sys_getrandom expects 1 argument");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_sys_buffer_record(BufferSyscallKind::Getrandom);
                    return Ok(());
                }
                if name == "sys_envp_count" {
                    if !args.is_empty() {
                        return err("native sys_envp_count expects no arguments");
                    }
                    self.emit_sys_envp_count();
                    return Ok(());
                }
                if name == "sys_envp" {
                    if args.len() != 1 {
                        return err("native sys_envp expects 1 argument");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_sys_envp();
                    return Ok(());
                }
                if name == "sys_auxv" {
                    if args.len() != 1 {
                        return err("native sys_auxv expects 1 argument");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_sys_auxv();
                    return Ok(());
                }
                if name == "bytepack" {
                    self.encode_expr(&args[0])?;
                    self.emit_bytepack();
                    return Ok(());
                }
                if name == "concat" {
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_pop_reg(Reg::R11);
                    self.emit_push_reg(Reg::Rbx);
                    self.emit_mov_rr(Reg::Rbx, Reg::R11, true);
                    self.emit_string_concat();
                    self.emit_pop_reg(Reg::Rbx);
                    return Ok(());
                }
                if name == "array" {
                    let element_type = self.infer_expr_type(&args[1]);
                    let zero_initial = matches!(
                        &args[1],
                        Expr::IntLit(0) | Expr::I64Lit(0) | Expr::BoolLit(false)
                    );
                    self.encode_expr(&args[0])?;
                    if zero_initial {
                        self.emit(b"\x48\x89\xc1"); // mov rcx,rax (length)
                    } else {
                        self.emit(b"\x50"); // push length
                        self.encode_expr(&args[1])?;
                        self.emit(b"\x59"); // pop rcx (length)
                        self.emit(b"\x48\x89\xc2"); // mov rdx,rax (initial element)
                    }
                    let save_regs = self.plan.used_array_clobbered.clone();
                    for &r in &save_regs {
                        self.emit_push_reg(r);
                    }
                    self.emit_dynamic_array_alloc(&element_type, zero_initial);
                    for &r in save_regs.iter().rev() {
                        self.emit_pop_reg(r);
                    }
                    return Ok(());
                }
                if name == "len" {
                    if let Expr::Var(vname) = &args[0] {
                        if let Ok(info) = self.lookup(vname) {
                            if let VarLoc::Reg(r) = info.loc {
                                self.emit_mem_base_disp0(0x8b, Reg::Rax, r, false);
                                return Ok(());
                            }
                        }
                    }
                    self.encode_expr(&args[0])?;
                    self.emit(b"\x8b\x00"); // mov eax,[rax] (array length header)
                    return Ok(());
                }
                if name == "str_find_byte" {
                    if args.len() != 3 { return err("native str_find_byte expects 3 arguments"); }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[2])?;
                    self.emit_str_find_byte();
                    return Ok(());
                }
                if name == "str_find" {
                    if args.len() != 3 { return err("native str_find expects 3 arguments"); }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[2])?;
                    self.emit_str_find();
                    return Ok(());
                }
                if name == "read_file_at" {
                    if args.len() != 2 { return err("native read_file_at expects 2 arguments"); }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_read_file_at();
                    return Ok(());
                }
                if name == "sys_ptr_is_null" {
                    if args.len() != 1 {
                        return err("native sys_ptr_is_null expects one argument");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_test_rr(Reg::Rax, Reg::Rax, true);
                    self.emit(b"\x0f\x94\xc0\x0f\xb6\xc0"); // sete al / movzx eax,al
                    return Ok(());
                }
                if name == "sys_munmap" {
                    if args.len() != 2 {
                        return err("native sys_munmap expects 2 arguments");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_mov_rr(Reg::Rsi, Reg::Rax, true);
                    self.emit_pop_reg(Reg::Rdi);
                    self.emit_syscall_once(11);
                    return Ok(());
                }
                if name == "sys_mmap_file" {
                    if args.len() != 3 { return err("native sys_mmap_file expects 3 arguments"); }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[2])?;
                    self.emit_sys_mmap_file();
                    return Ok(());
                }
                if name == "sys_str_ptr" {
                    if args.len() != 2 { return err("native sys_str_ptr expects 2 arguments"); }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_sys_str_ptr();
                    return Ok(());
                }
                if name == "sys_memory_str" {
                    if args.len() != 2 { return err("native sys_memory_str expects 2 arguments"); }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_sys_memory_str();
                    return Ok(());
                }
                if name == "sys_mmap_shared" || name == "sys_mmap_private" {
                    if args.len() != 1 { return err("native sys_mmap expects 1 argument"); }
                    self.encode_expr(&args[0])?;
                    self.emit_sys_mmap_flags(if name == "sys_mmap_shared" { 33 } else { 34 });
                    return Ok(());
                }
                if name == "sys_atomic_add" {
                    if args.len() != 2 { return err("native sys_atomic_add expects 2 arguments"); }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_sys_atomic_add();
                    return Ok(());
                }
                if name == "sys_atomic_add_at" {
                    if args.len() != 3 { return err("native sys_atomic_add_at expects 3 arguments"); }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[2])?;
                    self.emit_sys_atomic_add_at();
                    return Ok(());
                }
                if matches!(name.as_str(), "sys_ptr_count_byte" | "sys_ptr_find_byte" | "str_count_byte") {
                    if args.len() != 4 {
                        return err(format!("native {name} expects 4 arguments"));
                    }
                    for arg in &args[..3] {
                        self.encode_expr(arg)?;
                        self.emit_push_reg(Reg::Rax);
                    }
                    self.encode_expr(&args[3])?;
                    if name == "str_count_byte" {
                        self.emit_str_count_byte();
                    } else {
                        self.emit_pop_reg(Reg::Rdx); // remaining bytes
                        self.emit_pop_reg(Reg::Rcx); // current offset
                        self.emit_pop_reg(Reg::R11); // address
                        self.emit_byte_scan(name == "sys_ptr_count_byte");
                    }
                    return Ok(());
                }
                if name == "sys_ptr_read_byte" {
                    if args.len() != 2 { return err("native sys_ptr_read_byte expects 2 arguments"); }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_sys_ptr_read_byte();
                    return Ok(());
                }
                if name == "sys_ptr_read_i64" {
                    if args.len() != 2 { return err("native sys_ptr_read_i64 expects 2 arguments"); }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_sys_ptr_read_i64();
                    return Ok(());
                }
                if name == "sys_ptr_write_i64" {
                    if args.len() != 3 { return err("native sys_ptr_write_i64 expects 3 arguments"); }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[2])?;
                    self.emit_sys_ptr_write_i64();
                    return Ok(());
                }
                if name == "sys_ptr_write_byte" {
                    if args.len() != 3 { return err("native sys_ptr_write_byte expects 3 arguments"); }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[2])?;
                    self.emit_sys_ptr_write_byte();
                    return Ok(());
                }
                if name == "sys_ptr_write_str_range" {
                    if args.len() != 5 { return err("native sys_ptr_write_str_range expects 5 arguments"); }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[2])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[3])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[4])?;
                    self.emit_sys_ptr_write_str_range();
                    return Ok(());
                }
                if name == "sys_ptr_write_str" {
                    if args.len() != 3 { return err("native sys_ptr_write_str expects 3 arguments"); }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[2])?;
                    self.emit_sys_ptr_write_str();
                    return Ok(());
                }
                if name == "sys_write_ptr" || name == "sys_read_ptr" {
                    if args.len() != 4 {
                        return err(format!("native {name} expects 4 arguments"));
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[2])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[3])?;
                    self.emit_sys_io_ptr(i32::from(name == "sys_write_ptr"));
                    return Ok(());
                }
                if name == "read_file" {
                    self.encode_expr(&args[0])?;
                    self.emit_read_file();
                    return Ok(());
                }
                if name == "write_file" {
                    self.encode_expr(&args[0])?;
                    self.emit_push_reg(Reg::Rax);
                    self.encode_expr(&args[1])?;
                    self.emit_pop_reg(Reg::R11);
                    self.emit_push_reg(Reg::Rbx);
                    self.emit_mov_rr(Reg::Rbx, Reg::R11, true);
                    self.emit_write_file();
                    self.emit_pop_reg(Reg::Rbx);
                    return Ok(());
                }
                if name == "print" {
                    if args.len() != 1 {
                        return err("print expects exactly one string argument");
                    }
                    self.encode_expr(&args[0])?;
                    self.emit_print_console();
                    return Ok(());
                }
                if name == &self.f.name && self.inline_depth_remaining > 0 {
                    if let Some(body) = self.inline_body {
                        return self.encode_inline_self_call(args, body);
                    }
                }
                let stack_cleanup = self.encode_call_arguments(args)?;
                self.emit(b"\xe8");
                self.call_patches.push((self.buf.len(), name.clone()));
                self.emit(b"\x00\x00\x00\x00");
                if stack_cleanup != 0 {
                    self.emit_alu_r_imm(AluOp::Add, Reg::Rsp, stack_cleanup as i32, true);
                }
            }
            Expr::EnumConstruct { enum_name, variant, payload } => {
                let declaration = self.enums.get(enum_name).expect("typechecked enum").clone();
                let variant_index = declaration.variants.iter().position(|item| item.name == *variant).unwrap();
                let payload_type = declaration.variants[variant_index].payload.clone();
                let total_bytes = 4 + payload_type
                    .as_ref()
                    .map(|typ| type_width(typ))
                    .unwrap_or(0) as usize;
                self.emit_bump_alloc(total_bytes);
                self.emit(b"\x50"); // push enum base
                self.emit(b"\x4c\x8b\x1c\x24"); // mov r11,[rsp]
                self.emit(b"\x41\xc7\x03"); // mov dword [r11],tag
                self.emit(&i32bytes(variant_index as i32));
                if let (Some(typ), Some(value)) = (payload_type, payload) {
                    self.encode_expr(value)?;
                    self.emit(b"\x4c\x8b\x1c\x24"); // mov r11,[rsp]
                    if type_width(&typ) == 8 {
                        self.emit(b"\x49\x89\x43\x04"); // mov [r11+4],rax
                    } else {
                        self.emit(b"\x41\x89\x43\x04"); // mov [r11+4],eax
                    }
                }
                self.emit(b"\x58"); // pop rax (enum base)
            }
            Expr::Match(scrutinee, arms) => {
                let enum_name = match self.infer_expr_type(scrutinee) {
                    Type::Enum(name) => name,
                    _ => return err("internal native backend error: match scrutinee is not an enum"),
                };
                let declaration = self.enums.get(&enum_name).expect("typechecked enum").clone();
                self.encode_expr(scrutinee)?;
                self.temp_counter += 1;
                let temp_name = format!("$heme_match_{}", self.temp_counter);
                let temp_slot = self.alloc_raw_slot();
                self.bind_var(&temp_name, VarLoc::Slot(temp_slot), Type::Enum(enum_name.clone()), false);
                self.store_slot(temp_slot);
                let mut end_patches = Vec::new();
                for arm in arms {
                    if arm.variant == crate::compiler::surface::WILDCARD {
                        self.checked_bounds.clear();
                        self.encode_block(&arm.body)?;
                        self.emit(b"\xe9");
                        end_patches.push(self.buf.len());
                        self.emit(b"\x00\x00\x00\x00");
                        continue;
                    }
                    let tag = declaration.variants.iter().position(|item| item.name == arm.variant).unwrap();
                    let variant = declaration.variants[tag].clone();
                    self.load_slot(temp_slot);
                    self.emit(b"\x8b\x00"); // mov eax,[rax] (tag)
                    self.cmp_rax_imm(tag as i32);
                    self.emit(b"\x0f\x85"); // jne next arm
                    let next_patch = self.buf.len();
                    self.emit(b"\x00\x00\x00\x00");
                    self.checked_bounds.clear();
                    self.scopes.push(HashMap::new());
                    if let (Some(payload_type), Some(binding)) = (&variant.payload, &arm.binding) {
                        let binding_slot = self.alloc_raw_slot();
                        self.bind_var(binding, VarLoc::Slot(binding_slot), payload_type.clone(), false);
                        self.load_slot(temp_slot);
                        self.load_typed_from_rax(payload_type, 4);
                        self.store_slot(binding_slot);
                    }
                    self.encode_block(&arm.body)?;
                    self.scopes.pop();
                    self.emit(b"\xe9");
                    end_patches.push(self.buf.len());
                    self.emit(b"\x00\x00\x00\x00");
                    let next = self.buf.len();
                    self.patch_rel32(next_patch, next);
                }
                self.emit(b"\x0f\x0b"); // ud2; type checking proves this is unreachable
                let end = self.buf.len();
                for patch in end_patches { self.patch_rel32(patch, end); }
                self.checked_bounds.clear();
            }
            Expr::If(cond, then_block, else_block) => {
                let else_patch = self.encode_false_jump(cond)?;
                self.checked_bounds.clear();
                self.encode_block(then_block)?;
                self.emit(b"\xe9");
                let end_patch = self.buf.len();
                self.emit(b"\x00\x00\x00\x00");
                let else_target = self.buf.len() as i32;
                let rel_else = else_target - (else_patch as i32 + 4);
                self.buf[else_patch..else_patch + 4].copy_from_slice(&i32bytes(rel_else));
                self.checked_bounds.clear();
                self.encode_block(else_block)?;
                let end_target = self.buf.len() as i32;
                let rel_end = end_target - (end_patch as i32 + 4);
                self.buf[end_patch..end_patch + 4].copy_from_slice(&i32bytes(rel_end));
                self.checked_bounds.clear();
            }
            Expr::Borrow { target, .. } => {
                self.encode_expr(target)?;
            }
            Expr::ParMap { var, start, end, body } => {
                let start_slot = self.alloc_raw_slot();
                let len_slot = self.alloc_raw_slot();
                let out_slot = self.alloc_raw_slot();
                let idx_slot = self.alloc_raw_slot();
                let var_slot = self.alloc_raw_slot();

                // Only the body sees the new binder. Both bounds may read
                // an identically named local in the enclosing scope.
                self.encode_expr(start)?;
                self.store_slot(start_slot);
                self.encode_expr(end)?;
                self.scopes.push(HashMap::new());
                self.bind_var(var, VarLoc::Slot(var_slot), Type::I32, false);
                let element_type = self.infer_block_type_with_locals(body);
                self.emit(b"\x48\x89\xc2"); // mov rdx, rax (end)
                self.load_slot(start_slot); // rax = start
                // if edx <= eax { ecx = 0 } else { ecx = edx - eax }
                self.emit(b"\x39\xc2"); // cmp edx, eax
                self.emit(b"\x7e\x06"); // jle +6 (zero)
                self.emit(b"\x29\xc2"); // sub edx, eax
                self.emit(b"\x89\xd1"); // mov ecx, edx
                self.emit(b"\xeb\x02"); // jmp +2 (done)
                self.emit(b"\x31\xc9"); // xor ecx, ecx
                self.emit(b"\x48\x89\xc8"); // mov rax, rcx
                self.store_slot(len_slot);

                // allocate out array of length rcx
                self.emit_dynamic_array_alloc(&element_type, true);
                self.store_slot(out_slot);

                // Direct ELF executes each task inline. Save the end of the
                // output once and restore it after each scalar element.
                let scratch = crate::compiler::worker_needs_scratch(body, &element_type, |name| {
                    self.signatures.get(name).is_some_and(|s| crate::compiler::type_is_pointer(&s.result))
                }).then(|| {
                    let slot = self.alloc_raw_slot();
                    self.emit_mov_rbp_r(Self::slot_disp(slot), Reg::R15, true);
                    slot
                });

                // idx = 0
                self.emit(b"\x31\xc0"); // xor eax, eax
                self.store_slot(idx_slot);

                let loop_start = self.buf.len();
                self.load_slot(idx_slot);
                self.emit(b"\x48\x89\xc1"); // mov rcx, rax (idx)
                self.load_slot(len_slot); // rax = len
                self.emit(b"\x39\xc1"); // cmp ecx, eax
                self.emit(b"\x0f\x8d"); // jge loop_end
                let end_patch = self.buf.len();
                self.emit(b"\x00\x00\x00\x00");

                // var = start + idx
                self.load_slot(start_slot);
                self.emit(b"\x01\xc8"); // add eax, ecx
                self.emit(b"\x48\x63\xc0"); // movsxd rax, eax
                self.store_slot(var_slot);

                // evaluate body -> rax
                self.checked_bounds.clear();
                self.encode_block(body)?;
                self.checked_bounds.clear();

                // store body result into out[idx]
                self.emit(b"\x50"); // push rax (value)
                self.load_slot(idx_slot);
                self.emit(b"\x48\x89\xc1"); // mov rcx, rax (idx)
                self.load_slot(out_slot);
                self.emit(b"\x48\x89\xc2"); // mov rdx, rax (out)
                self.emit(b"\x58"); // pop rax (value)
                self.emit(if type_width(&element_type) == 8 { b"\x48\xc1\xe1\x03" } else { b"\x48\xc1\xe1\x02" }); // shl rcx, 2|3
                self.emit(b"\x48\x01\xd1"); // add rcx, rdx
                if type_width(&element_type) == 8 {
                    self.emit(b"\x48\x89\x41\x04"); // mov [rcx+4], rax
                } else {
                    self.emit(b"\x89\x41\x04"); // mov [rcx+4], eax
                }

                if let Some(slot) = scratch {
                    self.emit_dirty_high_water(Reg::R15);
                    self.emit_mov_r_rbp(Reg::R15, Self::slot_disp(slot), true);
                }

                // idx = idx + 1
                self.load_slot(idx_slot);
                self.emit(b"\x48\xff\xc0"); // inc rax
                self.store_slot(idx_slot);

                // jmp loop_start
                self.emit(b"\xe9");
                let back = loop_start as i32 - (self.buf.len() as i32 + 4);
                self.emit(&i32bytes(back));

                let exit_target = self.buf.len() as i32;
                let rel = exit_target - (end_patch as i32 + 4);
                self.buf[end_patch..end_patch + 4].copy_from_slice(&i32bytes(rel));

                self.load_slot(out_slot);
                self.scopes.pop();
            }
        }
        Ok(())
    }
}

const ELF_PAGE_SIZE: u64 = 0x1000;
const PT_LOAD: u32 = 1;
const PT_GNU_STACK: u32 = 0x6474_e551;
const PF_X: u32 = 1;
const PF_W: u32 = 2;
const PF_R: u32 = 4;
const DIRECT_NATIVE_HEAP_BASE: u64 = 0x500000;
const DIRECT_NATIVE_HEAP_SIZE: u64 = 1024 * 1024 * 1024;
const DIRECT_NATIVE_HEAP_METADATA_BYTES: u64 = 16 + 65536;
// First free qword after the 1024-entry linear-recursion memo cache
// (0x500010..0x504010) and the two vDSO cache words at 0x504010/0x504018.
const DIRECT_NATIVE_HEAP_HIGHWATER_ADDR: u64 = DIRECT_NATIVE_HEAP_BASE + 0x4020;
const DIRECT_NATIVE_HEAP_MEMSZ: u64 = align_up_const(
    DIRECT_NATIVE_HEAP_SIZE + DIRECT_NATIVE_HEAP_METADATA_BYTES + ELF_PAGE_SIZE,
    ELF_PAGE_SIZE,
);
const DIRECT_NATIVE_HEAP_END: u64 = DIRECT_NATIVE_HEAP_BASE + DIRECT_NATIVE_HEAP_MEMSZ;

const fn align_up_const(value: u64, align: u64) -> u64 {
    (value + align - 1) & !(align - 1)
}

fn align_up(value: u64, align: u64) -> u64 {
    debug_assert!(align.is_power_of_two());
    align_up_const(value, align)
}

fn push_phdr(
    out: &mut Vec<u8>,
    p_type: u32,
    p_flags: u32,
    p_offset: u64,
    p_vaddr: u64,
    p_filesz: u64,
    p_memsz: u64,
    p_align: u64,
) {
    out.extend(p_type.to_le_bytes());
    out.extend(p_flags.to_le_bytes());
    out.extend(p_offset.to_le_bytes());
    out.extend(p_vaddr.to_le_bytes());
    out.extend(p_vaddr.to_le_bytes());
    out.extend(p_filesz.to_le_bytes());
    out.extend(p_memsz.to_le_bytes());
    out.extend(p_align.to_le_bytes());
}

fn push_shdr(
    out: &mut Vec<u8>,
    sh_name: u32,
    sh_type: u32,
    sh_flags: u64,
    sh_addr: u64,
    sh_offset: u64,
    sh_size: u64,
    sh_link: u32,
    sh_info: u32,
    sh_addralign: u64,
    sh_entsize: u64,
) {
    out.extend(sh_name.to_le_bytes());
    out.extend(sh_type.to_le_bytes());
    out.extend(sh_flags.to_le_bytes());
    out.extend(sh_addr.to_le_bytes());
    out.extend(sh_offset.to_le_bytes());
    out.extend(sh_size.to_le_bytes());
    out.extend(sh_link.to_le_bytes());
    out.extend(sh_info.to_le_bytes());
    out.extend(sh_addralign.to_le_bytes());
    out.extend(sh_entsize.to_le_bytes());
}

pub fn compile_native_elf(source_module: &ModuleAst) -> Result<Vec<u8>> {
    let (bytes, _) = compile_native_elf_with_metadata(source_module, None)?;
    Ok(bytes)
}

pub fn compile_native_elf_with_embedded_metadata(
    source_module: &ModuleAst,
    source_path: Option<&str>,
) -> Result<Vec<u8>> {
    let (mut out, mut embedded_meta) = compile_native_elf_with_metadata(source_module, source_path)?;
    embedded_meta.artifact_digest = None;
    let meta_bytes = serialize_embedded_metadata(&embedded_meta);

    while out.len() % 8 != 0 {
        out.push(0);
    }
    let meta_offset = out.len() as u64;
    out.extend_from_slice(&meta_bytes);

    let shstrtab_offset = out.len() as u64;
    let shstrtab: &[u8] = b"\0.shstrtab\0.heme.artifact\0";
    out.extend_from_slice(shstrtab);

    while out.len() % 8 != 0 {
        out.push(0);
    }
    let shoff = out.len() as u64;
    push_shdr(&mut out, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    push_shdr(&mut out, 1, 3, 0, 0, shstrtab_offset, shstrtab.len() as u64, 0, 0, 1, 0);
    push_shdr(&mut out, 11, 1, 0, 0, meta_offset, meta_bytes.len() as u64, 0, 0, 1, 0);

    out[40..48].copy_from_slice(&shoff.to_le_bytes());
    out[58..60].copy_from_slice(&64u16.to_le_bytes());
    out[60..62].copy_from_slice(&3u16.to_le_bytes());
    out[62..64].copy_from_slice(&1u16.to_le_bytes());

    Ok(out)
}

pub fn compile_native_elf_with_metadata(
    source_module: &ModuleAst,
    source_path: Option<&str>,
) -> Result<(Vec<u8>, EmbeddedArtifactMetadata)> {
    if !source_module.foreigns.is_empty() {
        return err("direct native backend does not yet support foreign function declarations; use the llvm backend");
    }
    let linked = crate::compiler::buffers::link(source_module);
    let folded_module = remove_unreachable_functions(&fold_constant_calls(&linked));
    let module = &folded_module;
    let Some(main) = module.functions.iter().find(|f| f.name == "main") else {
        return err("native executable requires a main function");
    };
    if !main.params.is_empty() {
        return err(
            "native executable requires main to take no parameters; use arg_count() and arg(i) with args",
        );
    }

    let sigs = signatures(module);
    // The direct-native backend has no general memoization wrapper. Its only
    // memoized representation is the specialized linear-recursion cache, whose
    // fast-hit paths contain raw `ret` instructions that cannot run scoped
    // epilogues; exclude those functions rather than weakening reset safety.
    let native_memoized: HashSet<String> = module
        .functions
        .iter()
        .filter(|function| linear_recursion_shape(function).is_some())
        .map(|function| function.name.clone())
        .collect();
    let heap_scoped = heap_scoped_functions(module, &native_memoized);
    let mut bodies = Vec::new();
    let mut patches = Vec::new();
    let enums = enum_map(module);
    for (index, f) in module.functions.iter().enumerate() {
        let emitter = FunctionEmitter::new(f, &sigs, &enums, heap_scoped.contains(&f.name));
        let id = u32::try_from(index + 1).map_err(|_| CompileError("too many functions".into()))?;
        let (body, fn_patches, string_patches) = emitter.compile(id)?;
        patches.push((f.name.clone(), fn_patches, string_patches));
        bodies.push((f.name.clone(), body));
    }

    let entry_len = 43usize;

    // Machine-artifact slot layout v1: functions are emitted in final lowered
    // module order immediately after `_start`. Each function occupies a fixed-capacity
    // slot whose size is deterministic from its used byte length:
    //   max(16, align_up(used_bytes + 8, 16))
    // This guarantees 8..=23 bytes of 0xCC slack in every slot while bounding
    // padding overhead below 24 bytes per function. Slots are contiguous and
    // never reordered, so equal-length patches preserve every range boundary.
    let capacities: Vec<usize> = bodies
        .iter()
        .map(|(_, body)| {
            canonical_slot_capacity(body.len() as u64)
                .expect("in-memory function body length must fit the canonical slot formula") as usize
        })
        .collect();

    let mut offsets = HashMap::new();
    let mut cursor = entry_len;
    for ((name, _), capacity) in bodies.iter().zip(capacities.iter()) {
        offsets.insert(name.clone(), cursor);
        cursor += capacity;
    }

    let mut image = Vec::new();
    image.extend_from_slice(b"\x41\xbf\x00\x00\x00\x00"); // mov r15,heap_data_base_imm32
    image.extend_from_slice(b"\x8b\x04\x24"); // mov eax,[rsp] (argc)
    image.extend_from_slice(b"\x41\x89\x87\xf0\xff\xfe\xff"); // mov [r15-65552],eax (argc metadata)
    image.extend_from_slice(b"\x48\x8d\x44\x24\x08"); // lea rax,[rsp+8] (argv)
    image.extend_from_slice(b"\x49\x89\x87\xf8\xff\xfe\xff"); // mov [r15-65544],rax (argv metadata)
    image.extend_from_slice(b"\xe8\x00\x00\x00\x00");
    image.extend_from_slice(b"\x48\x89\xc7");
    image.extend_from_slice(b"\xb8\xe7\x00\x00\x00"); // mov eax,231 (SYS_exit_group)
    image.extend_from_slice(b"\x0f\x05");
    let entry_heap_patch_pos = 2usize;
    let entry_patch_pos = 29usize;

    let mut starts = HashMap::new();
    for ((name, body), capacity) in bodies.iter().zip(capacities.iter()) {
        let start = image.len();
        debug_assert_eq!(start, offsets[name]);
        starts.insert(name.clone(), start);
        image.extend_from_slice(body);
        image.resize(image.len() + (capacity - body.len()), 0xcc);
    }

    fn patch_at(image: &mut [u8], pos: usize, target: usize) {
        let rel = target as i32 - (pos as i32 + 4);
        image[pos..pos + 4].copy_from_slice(&i32bytes(rel));
    }

    patch_at(&mut image, entry_patch_pos, offsets["main"]);
    for (fn_name, fn_patches, _) in &patches {
        let base = starts[fn_name];
        for (patch_pos, target_name) in fn_patches {
            patch_at(&mut image, base + patch_pos, offsets[target_name]);
        }
    }

    let mut rodata = Vec::new();
    let mut string_offsets = HashMap::new();
    for value in collect_string_literals(module) {
        while rodata.len() % 4 != 0 { rodata.push(0); }
        string_offsets.insert(value.clone(), rodata.len());
        rodata.extend((value.len() as u32).to_le_bytes());
        rodata.extend(value.as_bytes());
        rodata.push(0);
    }

    let elf_header_size = 64usize;
    let phdr_size = 56usize;
    let has_rodata = !rodata.is_empty();
    let phnum = if has_rodata { 4usize } else { 3usize };
    let code_offset = elf_header_size + phnum * phdr_size;
    let base_vaddr = 0x400000u64;
    let text_filesz = (code_offset + image.len()) as u64;
    let rodata_offset = align_up(text_filesz, ELF_PAGE_SIZE);
    let rodata_vaddr = base_vaddr + rodata_offset;

    if has_rodata {
        for (fn_name, _, fn_string_patches) in &patches {
            let base = starts[fn_name];
            for (patch_pos, value) in fn_string_patches {
                let address = rodata_vaddr + string_offsets[value] as u64;
                let pos = base + patch_pos;
                image[pos..pos + 4].copy_from_slice(&(address as u32).to_le_bytes());
            }
        }
    }

    let heap_base = DIRECT_NATIVE_HEAP_BASE;
    let heap_memsz = DIRECT_NATIVE_HEAP_MEMSZ;
    let image_end_vaddr = if has_rodata {
        align_up(rodata_vaddr + rodata.len() as u64, ELF_PAGE_SIZE)
    } else {
        align_up(base_vaddr + text_filesz, ELF_PAGE_SIZE)
    };
    if image_end_vaddr > heap_base {
        return err(format!(
            "native executable image end 0x{image_end_vaddr:x} exceeds static heap base 0x{heap_base:x}"
        ));
    }
    image[entry_heap_patch_pos..entry_heap_patch_pos + 4]
        .copy_from_slice(&((heap_base + DIRECT_NATIVE_HEAP_METADATA_BYTES) as u32).to_le_bytes());

    let mut ident = b"\x7fELF".to_vec();
    ident.extend([2, 1, 1, 0]);
    ident.extend([0; 8]);

    let mut ehdr = Vec::new();
    ehdr.extend(ident);
    ehdr.extend(2u16.to_le_bytes());
    ehdr.extend(0x3eu16.to_le_bytes());
    ehdr.extend(1u32.to_le_bytes());
    ehdr.extend((base_vaddr + code_offset as u64).to_le_bytes());
    ehdr.extend((elf_header_size as u64).to_le_bytes());
    ehdr.extend(0u64.to_le_bytes());
    ehdr.extend(0u32.to_le_bytes());
    ehdr.extend((elf_header_size as u16).to_le_bytes());
    ehdr.extend((phdr_size as u16).to_le_bytes());
    ehdr.extend((phnum as u16).to_le_bytes());
    ehdr.extend(0u16.to_le_bytes());
    ehdr.extend(0u16.to_le_bytes());
    ehdr.extend(0u16.to_le_bytes());

    let mut out = ehdr;
    push_phdr(&mut out, PT_LOAD, PF_R | PF_X, 0, base_vaddr, text_filesz, text_filesz, ELF_PAGE_SIZE);
    if has_rodata {
        let rodata_len = rodata.len() as u64;
        push_phdr(&mut out, PT_LOAD, PF_R, rodata_offset, rodata_vaddr, rodata_len, rodata_len, ELF_PAGE_SIZE);
    }
    push_phdr(&mut out, PT_LOAD, PF_R | PF_W, 0, heap_base, 0, heap_memsz, ELF_PAGE_SIZE);
    push_phdr(&mut out, PT_GNU_STACK, PF_R | PF_W, 0, 0, 0, 0, 0x10);
    out.extend(image);
    if has_rodata {
        out.resize(rodata_offset as usize, 0);
        out.extend(rodata);
    }

    let mut fn_metas = Vec::with_capacity(bodies.len());
    for ((f, (name, body)), capacity) in module
        .functions
        .iter()
        .zip(bodies.iter())
        .zip(capacities.iter())
    {
        let start = starts[name];
        let file_offset = (code_offset + start) as u64;
        fn_metas.push(EmbeddedFunctionMeta {
            range_id: format!("fn:{name}"),
            name: name.clone(),
            file_offset,
            vaddr: base_vaddr + file_offset,
            image_relative_va: file_offset,
            used_bytes: body.len() as u64,
            capacity_bytes: Some(*capacity as u64),
            def_hash: sha256_prefixed(canonical_function(f).as_bytes()),
            effects: f.effects.clone(),
            param_count: f.params.len(),
            return_type: f.return_type.canonical_name(),
            source_start: f.start,
            source_end: f.end,
        });
    }
    let embedded_meta = EmbeddedArtifactMetadata {
        schema: EMBEDDED_META_SCHEMA.to_string(),
        artifact_digest: Some(sha256_prefixed(&out)),
        target: "linux-x86_64".to_string(),
        backend: "direct-native".to_string(),
        abi: "heme-sysv-r15-v1".to_string(),
        provenance: "compiled".to_string(),
        profile_hint: "P2-candidate".to_string(),
        source_path: source_path.map(str::to_string),
        module_digest: Some(sha256_prefixed(
            crate::compiler::canonical_module(source_module).as_bytes(),
        )),
        base_vaddr,
        envelope: EmbeddedEnvelopeMeta {
            file_offset: 0,
            code_offset: code_offset as u64,
            entry_offset: code_offset as u64,
            entry_length: entry_len as u64,
        },
        slotted: true,
        functions: fn_metas,
    };

    Ok((out, embedded_meta))
}

fn create_unique_temp_synced(
    base: &Path,
    bytes: &[u8],
    executable: bool,
) -> Result<std::path::PathBuf> {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let temp_path = base.with_extension(format!("tmp-{pid}-{seq}"));
        match fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp_path)
        {
            Ok(mut file) => {
                if let Err(e) = file.write_all(bytes) {
                    let _ = fs::remove_file(&temp_path);
                    return Err(CompileError(format!(
                        "failed to write {}: {e}",
                        temp_path.display()
                    )));
                }
                if executable {
                    let mode_res = file.metadata().and_then(|meta| {
                        let mut perms = meta.permissions();
                        perms.set_mode(perms.mode() | 0o111);
                        file.set_permissions(perms)
                    });
                    if let Err(e) = mode_res {
                        let _ = fs::remove_file(&temp_path);
                        return Err(CompileError(e.to_string()));
                    }
                }
                if let Err(e) = file.sync_all() {
                    let _ = fs::remove_file(&temp_path);
                    return Err(CompileError(format!(
                        "failed to sync {}: {e}",
                        temp_path.display()
                    )));
                }
                return Ok(temp_path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(CompileError(format!(
                    "failed to write {}: {e}",
                    temp_path.display()
                )));
            }
        }
    }
    Err(CompileError(format!(
        "failed to create unique staging file for {}",
        base.display()
    )))
}

fn write_executable_bytes(bytes: &[u8], output: &Path) -> Result<()> {
    let temp_output = create_unique_temp_synced(output, bytes, true)?;
    if let Err(e) = fs::rename(&temp_output, output) {
        let _ = fs::remove_file(&temp_output);
        return Err(CompileError(format!("failed to install {}: {e}", output.display())));
    }
    Ok(())
}

pub fn write_native_executable(module: &ModuleAst, output: &Path) -> Result<()> {
    let bytes = compile_native_elf(module)?;
    write_executable_bytes(&bytes, output)
}

pub fn write_native_executable_with_manifest(
    module: &ModuleAst,
    output: &Path,
    source_path: Option<&str>,
) -> Result<()> {
    let (bytes, meta) = compile_native_elf_with_metadata(module, source_path)?;
    let sidecar = sidecar_manifest_path(output);
    let meta_bytes = serialize_embedded_metadata(&meta);
    let temp_sidecar = create_unique_temp_synced(&sidecar, &meta_bytes, false)?;
    let temp_output = match create_unique_temp_synced(output, &bytes, true) {
        Ok(path) => path,
        Err(err) => {
            let _ = fs::remove_file(&temp_sidecar);
            return Err(err);
        }
    };
    if let Err(e) = fs::rename(&temp_sidecar, &sidecar) {
        let _ = fs::remove_file(&temp_sidecar);
        let _ = fs::remove_file(&temp_output);
        return Err(CompileError(format!("failed to install {}: {e}", sidecar.display())));
    }
    if let Err(e) = fs::rename(&temp_output, output) {
        let _ = fs::remove_file(&temp_output);
        return Err(CompileError(format!("failed to install {}: {e}", output.display())));
    }
    Ok(())
}
