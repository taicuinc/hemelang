use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::artifact::{
    serialize_embedded_metadata, sha256_prefixed, sidecar_manifest_path, EmbeddedArtifactMetadata,
    EmbeddedEnvelopeMeta, EmbeddedFunctionMeta, EMBEDDED_META_SCHEMA,
};
use crate::compiler::{array_element_type, canonical_function, collect_string_literals, enum_map, fold_constant_calls, remove_unreachable_functions, record_layout, signatures, tuple_layout, type_width, Block, CompileError, EnumDecl, Expr, Function, ModuleAst, Signature, Stmt, Type};

type Result<T> = std::result::Result<T, CompileError>;

const ARG_REGS: &[&str] = &["rdi", "rsi", "rdx", "rcx", "r8", "r9"];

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

fn mov_rax_from(reg: &str) -> &'static [u8] {
    match reg {
        "rdi" => b"\x48\x89\xf8",
        "rsi" => b"\x48\x89\xf0",
        "rdx" => b"\x48\x89\xd0",
        "rcx" => b"\x48\x89\xc8",
        "r8" => b"\x4c\x89\xc0",
        "r9" => b"\x4c\x89\xc8",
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

struct FunctionEmitter<'a> {
    f: &'a Function,
    signatures: &'a HashMap<String, Signature>,
    enums: &'a HashMap<String, EnumDecl>,
    buf: Vec<u8>,
    scopes: Vec<HashMap<String, (usize, bool, Type)>>,
    next_slot: usize,
    call_patches: Vec<(usize, String)>,
    string_patches: Vec<(usize, String)>,
    frame_patch_pos: usize,
    saved_r12_slot: Option<usize>,
    frameless: bool,
    loop_contexts: Vec<(usize, Vec<usize>)>,
    temp_counter: usize,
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
    if !expr_is_frameless(cond) || !expr_is_frameless(base) || !expr_is_frameless(first_step) || !expr_is_frameless(second_step) {
        return None;
    }
    Some(LinearRecursionShape {
        cond: cond.as_ref().clone(),
        base: base.clone(),
        first_step: first_step.clone(),
        second_step: second_step.clone(),
    })
}

fn expr_is_frameless(expr: &Expr) -> bool {
    match expr {
        Expr::Unary(_, inner) => expr_is_frameless(inner),
        Expr::Binary(_, left, right) => expr_is_frameless(left) && expr_is_frameless(right),
        Expr::Call(_, args) => args.iter().all(expr_is_frameless),
        Expr::If(cond, then_block, else_block) => expr_is_frameless(cond) && block_is_frameless(then_block) && block_is_frameless(else_block),
        Expr::ArrayLit(items) => items.iter().all(expr_is_frameless),
        Expr::Index(target, index) => expr_is_frameless(target) && expr_is_frameless(index),
        Expr::TupleIndex(target, _) => expr_is_frameless(target),
        Expr::RecordLit(fields) => fields.iter().all(|(_, value)| expr_is_frameless(value)),
        Expr::Field(target, _) => expr_is_frameless(target),
        Expr::EnumConstruct { payload, .. } => payload.as_ref().map(|value| expr_is_frameless(value)).unwrap_or(true),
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

impl<'a> FunctionEmitter<'a> {
    fn new(f: &'a Function, signatures: &'a HashMap<String, Signature>, enums: &'a HashMap<String, EnumDecl>) -> Self {
        Self {
            f,
            signatures,
            enums,
            buf: Vec::new(),
            scopes: vec![HashMap::new()],
            next_slot: 0,
            call_patches: Vec::new(),
            string_patches: Vec::new(),
            frame_patch_pos: 0,
            saved_r12_slot: None,
            frameless: function_can_be_frameless(f),
            loop_contexts: Vec::new(),
            temp_counter: 0,
        }
    }

    fn emit(&mut self, data: &[u8]) { self.buf.extend_from_slice(data); }

    fn allocate(&mut self, name: &str, typ: Type, mutable: bool) -> usize {
        self.next_slot += 1;
        self.scopes.last_mut().unwrap().insert(name.to_string(), (self.next_slot, mutable, typ));
        self.next_slot
    }

    fn lookup(&self, name: &str) -> Result<(usize, bool, Type)> {
        for scope in self.scopes.iter().rev() {
            if let Some((slot, mutable, typ)) = scope.get(name) {
                return Ok((*slot, *mutable, crate::compiler::peel_borrow(typ).clone()));
            }
        }
        err(format!("internal native backend error: unbound variable {name}"))
    }

    fn load_slot(&mut self, slot: usize) {
        self.emit(b"\x48\x8b\x85");
        self.emit(&i32bytes(-(slot as i32) * 8));
    }

    fn store_slot(&mut self, slot: usize) {
        self.emit(b"\x48\x89\x85");
        self.emit(&i32bytes(-(slot as i32) * 8));
    }

    fn load_typed_from_rax(&mut self, typ: &Type, offset: i32) {
        if *typ == Type::I64 {
            self.emit(b"\x48\x8b\x80"); // mov rax,[rax+disp32]
        } else if *typ == Type::I32 {
            self.emit(b"\x48\x63\x80"); // movsxd rax,dword [rax+disp32]
        } else {
            self.emit(b"\x8b\x80"); // mov eax,[rax+disp32]
        }
        self.emit(&i32bytes(offset));
    }

    fn mov_rax_imm(&mut self, value: i32) {
        self.emit(b"\x48\xc7\xc0");
        self.emit(&i32bytes(value));
    }

    fn is_cached_param(&self, name: &str) -> bool {
        if self.f.params.first().map(|p| p.name.as_str()) != Some(name) {
            return false;
        }
        for (index, scope) in self.scopes.iter().enumerate().rev() {
            if scope.contains_key(name) {
                return index == 0;
            }
        }
        false
    }

    fn emit_epilogue(&mut self) {
        if self.frameless {
            if self.f.params.first().is_some() {
                self.emit(b"\x41\x5c"); // pop r12
            }
            self.emit(b"\xc3"); // ret
            return;
        }
        if let Some(slot) = self.saved_r12_slot {
            self.emit(b"\x4c\x8b\xa5"); // mov r12,[rbp-disp32]
            self.emit(&i32bytes(-(slot as i32) * 8));
        }
        self.emit(b"\xc9\xc3");
    }

    fn infer_block_type(&self, block: &Block) -> Type {
        for stmt in block.iter().rev() {
            return match stmt {
                Stmt::FinalExpr(expr) => self.infer_expr_type(expr),
                Stmt::Return(_) | Stmt::Break | Stmt::Continue => Type::Never,
                _ => Type::Unit,
            };
        }
        Type::Unit
    }

    fn infer_block_type_with_locals(&mut self, block: &Block) -> Type {
        self.scopes.push(HashMap::new());
        let mut result = Type::Unit;
        for stmt in block {
            match stmt {
                Stmt::Let { name, typ, expr, mutable } => {
                    let t = typ.clone().unwrap_or_else(|| self.infer_expr_type(expr));
                    self.scopes.last_mut().unwrap().insert(name.clone(), (0, *mutable, t));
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
            Expr::Var(name) => self.lookup(name).map(|v| v.2).unwrap_or(Type::I32),
            Expr::Borrow { target, .. } => self.infer_expr_type(target),
            Expr::Unary(op, inner) => if op == "!" { Type::Bool } else { self.infer_expr_type(inner) },
            Expr::Binary(op, left, _) => match op.as_str() {
                "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" | "<<" | ">>" | ">>>" => self.infer_expr_type(left),
                _ => Type::Bool,
            },
            Expr::Call(name, args) => if name == "tuple" {
                Type::Tuple(args.iter().map(|arg| self.infer_expr_type(arg)).collect())
            } else if name == "len" || name == "i32" {
                Type::I32
            } else if name == "array" {
                Type::MutSlice(Box::new(self.infer_expr_type(&args[1])))
            } else if name == "i64" {
                Type::I64
            } else if name == "concat" || name == "byte_string" || name == "substring" || name == "bytepack" {
                Type::Str
            } else {
                self.signatures[name].result.clone()
            },
            Expr::EnumConstruct { enum_name, .. } => Type::Enum(enum_name.clone()),
            Expr::Match(_, arms) => arms.iter()
                .map(|arm| self.infer_block_type(&arm.body))
                .find(|typ| *typ != Type::Never)
                .unwrap_or(Type::Never),
            Expr::If(_, then_block, else_block) => {
                let tt = self.infer_block_type(then_block);
                let et = self.infer_block_type(else_block);
                if tt == et { tt } else if tt == Type::Never { et } else { tt }
            }
            Expr::ParMap { body, .. } => {
                let elem = self.infer_block_type(body);
                Type::MutSlice(Box::new(elem))
            }
        }
    }

    fn cmp_rax_zero(&mut self) { self.emit(b"\x48\x83\xf8\x00"); }

    fn cmp_rax_imm(&mut self, value: i32) {
        if (-128..=127).contains(&value) {
            self.emit(b"\x83\xf8"); // cmp eax,imm8
            self.emit(&[value as u8]);
        } else {
            self.emit(b"\x3d"); // cmp eax,imm32
            self.emit(&i32bytes(value));
        }
    }

    fn add_rax_imm(&mut self, value: i32) {
        if (-128..=127).contains(&value) {
            self.emit(b"\x83\xc0"); // add eax,imm8
            self.emit(&[value as u8]);
        } else {
            self.emit(b"\x05"); // add eax,imm32
            self.emit(&i32bytes(value));
        }
    }

    fn sub_rax_imm(&mut self, value: i32) {
        if (-128..=127).contains(&value) {
            self.emit(b"\x83\xe8"); // sub eax,imm8
            self.emit(&[value as u8]);
        } else {
            self.emit(b"\x2d"); // sub eax,imm32
            self.emit(&i32bytes(value));
        }
    }

    fn lea_rax_r12_imm(&mut self, value: i32) {
        if (-128..=127).contains(&value) {
            self.emit(b"\x49\x8d\x44\x24"); // lea rax,[r12+disp8]
            self.emit(&[value as u8]);
        } else {
            self.emit(b"\x49\x8d\x84\x24"); // lea rax,[r12+disp32]
            self.emit(&i32bytes(value));
        }
    }

    fn imul_rax_imm(&mut self, value: i32) {
        self.emit(b"\x69\xc0"); // imul eax,eax,imm32
        self.emit(&i32bytes(value));
    }

    fn inverse_jcc(op: &str) -> Result<u8> {
        Ok(match op {
            "==" => 0x85, // jne
            "!=" => 0x84, // je
            "<" => 0x8d,  // jge
            "<=" => 0x8f, // jg
            ">" => 0x8e,  // jle
            ">=" => 0x8c, // jl
            _ => return err(format!("internal native backend error: cannot invert {op}")),
        })
    }

    fn encode_compare_operands(&mut self, left: &Expr, right: &Expr) -> Result<()> {
        if let (Expr::Var(name), Expr::IntLit(value)) = (left, right) {
            if self.is_cached_param(name) {
                if (-128..=127).contains(value) {
                    self.emit(b"\x41\x83\xfc"); // cmp r12d,imm8
                    self.emit(&[*value as u8]);
                } else {
                    self.emit(b"\x41\x81\xfc"); // cmp r12d,imm32
                    self.emit(&i32bytes(*value));
                }
                return Ok(());
            }
        }
        if let Expr::IntLit(value) = right {
            self.encode_expr(left)?;
            self.cmp_rax_imm(*value);
            return Ok(());
        }
        self.encode_expr(left)?;
        self.emit(b"\x50");
        self.encode_expr(right)?;
        self.emit(b"\x5b");
        self.emit(b"\x48\x39\xc3");
        Ok(())
    }

    fn encode_false_jump(&mut self, cond: &Expr) -> Result<usize> {
        if let Expr::Binary(op, left, right) = cond {
            let string_equality = matches!(op.as_str(), "==" | "!=")
                && self.infer_expr_type(left) == Type::Str
                && self.infer_expr_type(right) == Type::Str;
            if matches!(op.as_str(), "==" | "!=" | "<" | "<=" | ">" | ">=") && !string_equality {
                self.encode_compare_operands(left, right)?;
                self.emit(&[0x0f, Self::inverse_jcc(op)?]);
                let patch = self.buf.len();
                self.emit(b"\x00\x00\x00\x00");
                return Ok(patch);
            }
        }
        self.encode_expr(cond)?;
        self.cmp_rax_zero();
        self.emit(b"\x0f\x84");
        let patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        Ok(patch)
    }

    fn compile(mut self) -> Result<(Vec<u8>, Vec<(usize, String)>, Vec<(usize, String)>)> {
        if let Some(shape) = linear_recursion_shape(self.f) {
            self.compile_linearized_recursion(&shape)?;
            return Ok((self.buf, self.call_patches, self.string_patches));
        }
        if self.frameless {
            if self.f.params.first().is_some() {
                self.emit(b"\x41\x54"); // push r12
                self.emit(b"\x49\x89\xfc"); // mov r12,rdi
            }
        } else {
            self.emit(b"\x55");
            self.emit(b"\x48\x89\xe5");
            self.emit(b"\x48\x81\xec");
            self.frame_patch_pos = self.buf.len();
            self.emit(b"\x00\x00\x00\x00");
        }

        if self.f.params.len() > ARG_REGS.len() {
            return err("native bootstrap backend supports at most six integer arguments");
        }
        if !self.frameless && self.f.params.first().is_some() {
            let slot = self.allocate("$heme_saved_r12", Type::I32, false);
            self.saved_r12_slot = Some(slot);
            self.emit(b"\x4c\x89\xa5"); // mov [rbp-disp32],r12
            self.emit(&i32bytes(-(slot as i32) * 8));
        }
        for (index, (param, reg)) in self.f.params.iter().zip(ARG_REGS.iter()).enumerate() {
            let slot = self.allocate(&param.name, param.typ.clone(), false);
            if index == 0 {
                if !self.frameless {
                    self.emit(b"\x49\x89\xfc"); // mov r12,rdi
                }
            } else {
                self.emit(mov_rax_from(reg));
                self.store_slot(slot);
            }
        }

        self.encode_block(&self.f.body)?;
        self.emit_epilogue();
        if !self.frameless {
            let frame_size = ((self.next_slot * 8 + 15) / 16) * 16;
            self.buf[self.frame_patch_pos..self.frame_patch_pos + 4].copy_from_slice(&i32bytes(frame_size as i32));
        }
        Ok((self.buf, self.call_patches, self.string_patches))
    }

    fn compile_linearized_recursion(&mut self, shape: &LinearRecursionShape) -> Result<()> {
        let param = self.f.params[0].clone();
        self.allocate(&param.name, param.typ, false);

        // Direct-mapped memo-cache probe for this pure scalar recurrence. The
        // bootstrap heap reserves 1024 16-byte entries at 0x500010 before the bump arena.
        self.emit(b"\x89\xf8"); // mov eax,edi
        self.emit(b"\x25"); // and eax,1023
        self.emit(&i32bytes(1023));
        self.emit(b"\xc1\xe0\x04"); // shl eax,4
        self.emit(b"\xba"); // mov edx,memo_base
        self.emit(&(0x500010u32).to_le_bytes());
        self.emit(b"\x48\x01\xc2"); // add rdx,rax
        self.emit(b"\x83\x3a\x00"); // cmp dword [rdx],0
        self.emit(b"\x0f\x84");
        let empty_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        self.emit(b"\x39\x7a\x04"); // cmp [rdx+4],edi
        self.emit(b"\x0f\x85");
        let collision_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        self.emit(b"\x8b\x42\x08"); // mov eax,[rdx+8]
        self.emit(b"\xc3"); // ret

        let miss_target = self.buf.len();
        self.patch_rel32(empty_patch, miss_target);
        self.patch_rel32(collision_patch, miss_target);
        self.emit(b"\x41\x54"); // push r12 (current value)
        self.emit(b"\x41\x55"); // push r13 (accumulator)
        self.emit(b"\x41\x56"); // push r14 (memo slot)
        self.emit(b"\x49\x89\xd6"); // mov r14,rdx
        self.emit(b"\x41\xc7\x06\x00\x00\x00\x00"); // mov dword [r14],0
        self.emit(b"\x41\x89\x7e\x04"); // mov [r14+4],edi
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
        self.emit(b"\x41\x89\x46\x08"); // mov [r14+8],eax
        self.emit(b"\x41\xc7\x06\x01\x00\x00\x00"); // mov dword [r14],1
        self.emit(b"\x41\x5e"); // pop r14
        self.emit(b"\x41\x5d"); // pop r13
        self.emit(b"\x41\x5c"); // pop r12
        self.emit(b"\xc3"); // ret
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
                self.encode_expr(expr)?;
                let slot = self.allocate(name, typ, *mutable);
                self.store_slot(slot);
            }
            Stmt::Assign { name, expr } => {
                let (slot, _, _) = self.lookup(name)?;
                self.encode_expr(expr)?;
                self.store_slot(slot);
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
                self.encode_expr(array)?;
                self.emit(b"\x50"); // push array
                self.encode_expr(index)?;
                self.emit(b"\x50"); // push index
                self.encode_expr(expr)?;
                self.emit(b"\x59"); // pop rcx (index)
                self.emit(b"\x5b"); // pop rbx (array)
                self.emit_array_bounds_check_rcx();
                self.emit(if type_width(&element_type) == 8 { b"\x48\xc1\xe1\x03" } else { b"\x48\xc1\xe1\x02" }); // shl rcx,log2(element width)
                self.emit(b"\x48\x01\xd9"); // add rcx,rbx
                if element_type == Type::I64 {
                    self.emit(b"\x48\x89\x41\x04"); // mov [rcx+4],rax
                } else {
                    self.emit(b"\x89\x41\x04"); // mov [rcx+4],eax
                }
            }
            Stmt::While { cond, body } => {
                if self.try_emit_arithmetic_progression_while(cond, body)? {
                    return Ok(());
                }
                let loop_start = self.buf.len();
                let exit_patch = self.encode_false_jump(cond)?;
                self.loop_contexts.push((loop_start, Vec::new()));
                self.encode_block(body)?;
                self.emit(b"\xe9");
                let back = loop_start as i32 - (self.buf.len() as i32 + 4);
                self.emit(&i32bytes(back));
                let exit_target = self.buf.len() as i32;
                let rel = exit_target - (exit_patch as i32 + 4);
                self.buf[exit_patch..exit_patch + 4].copy_from_slice(&i32bytes(rel));
                let (_, break_patches) = self.loop_contexts.pop().unwrap();
                for patch in break_patches {
                    let rel = exit_target - (patch as i32 + 4);
                    self.buf[patch..patch + 4].copy_from_slice(&i32bytes(rel));
                }
            }
            Stmt::Break => {
                if self.loop_contexts.is_empty() {
                    return err("internal native backend error: break outside loop");
                }
                self.emit(b"\xe9");
                let patch = self.buf.len();
                self.emit(b"\x00\x00\x00\x00");
                self.loop_contexts.last_mut().unwrap().1.push(patch);
            }
            Stmt::Continue => {
                let Some((loop_start, _)) = self.loop_contexts.last() else {
                    return err("internal native backend error: continue outside loop");
                };
                let loop_start = *loop_start;
                self.emit(b"\xe9");
                let back = loop_start as i32 - (self.buf.len() as i32 + 4);
                self.emit(&i32bytes(back));
            }
        }
        Ok(())
    }

    fn try_emit_arithmetic_progression_while(&mut self, cond: &Expr, body: &Block) -> Result<bool> {
        if self.frameless || body.len() != 2 {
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
        let (i_slot, _, i_type) = self.lookup(counter)?;
        if i_type != Type::I32 {
            return Ok(false);
        }
        enum Limit {
            Slot(String, usize),
            Const(i32),
        }
        let limit = match right.as_ref() {
            Expr::Var(limit_name) => {
                if limit_name == counter {
                    return Ok(false);
                }
                let (slot, _, typ) = self.lookup(limit_name)?;
                if typ != Type::I32 {
                    return Ok(false);
                }
                Limit::Slot(limit_name.clone(), slot)
            }
            Expr::IntLit(value) => Limit::Const(*value),
            _ => return Ok(false),
        };

        let Stmt::Assign {
            name: acc_name,
            expr: acc_expr,
        } = &body[0]
        else {
            return Ok(false);
        };
        let Stmt::Assign {
            name: inc_name,
            expr: inc_expr,
        } = &body[1]
        else {
            return Ok(false);
        };
        if inc_name != counter || acc_name == counter {
            return Ok(false);
        }
        if let Limit::Slot(limit_name, _) = &limit {
            if acc_name == limit_name {
                return Ok(false);
            }
        }
        let (acc_slot, _, acc_type) = self.lookup(acc_name)?;
        if acc_type != Type::I32 {
            return Ok(false);
        }

        let acc_matches = matches!(
            acc_expr,
            Expr::Binary(op, lhs, rhs)
                if op == "+"
                    && ((matches!(lhs.as_ref(), Expr::Var(a) if a == acc_name)
                        && matches!(rhs.as_ref(), Expr::Var(b) if b == counter))
                        || (matches!(lhs.as_ref(), Expr::Var(b) if b == counter)
                            && matches!(rhs.as_ref(), Expr::Var(a) if a == acc_name)))
        );
        let inc_matches = matches!(
            inc_expr,
            Expr::Binary(op, lhs, rhs)
                if op == "+"
                    && ((matches!(lhs.as_ref(), Expr::Var(a) if a == counter)
                        && matches!(rhs.as_ref(), Expr::IntLit(1)))
                        || (matches!(lhs.as_ref(), Expr::IntLit(1))
                            && matches!(rhs.as_ref(), Expr::Var(a) if a == counter)))
        );
        if !acc_matches || !inc_matches {
            return Ok(false);
        }

        // Exact wrapping i32 closed-form sum for i..limit:
        // count = limit - i; sum = count * i + count * (count - 1) / 2 (mod 2^32)
        self.load_slot(i_slot);
        self.emit(b"\x48\x63\xc8"); // movsxd rcx,eax (i)
        match &limit {
            Limit::Slot(name, slot) => {
                if self.is_cached_param(name) {
                    self.emit(b"\x4c\x89\xe0"); // mov rax,r12 (cached first parameter)
                } else {
                    self.load_slot(*slot);
                }
            }
            Limit::Const(value) => self.mov_rax_imm(*value),
        }
        self.emit(b"\x48\x63\xd0"); // movsxd rdx,eax (limit)
        self.emit(b"\x48\x39\xd1"); // cmp rcx,rdx
        self.emit(b"\x0f\x8d"); // jge done
        let done_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");

        self.emit(b"\x49\x89\xd0"); // mov r8,rdx
        self.emit(b"\x49\x29\xc8"); // sub r8,rcx (count = limit - i)
        self.emit(b"\x4d\x89\xc1"); // mov r9,r8
        self.emit(b"\x4c\x0f\xaf\xc9"); // imul r9,rcx (count * i)
        self.emit(b"\x4d\x8d\x50\xff"); // lea r10,[r8-1] (count - 1)
        self.emit(b"\x41\xf6\xc0\x01"); // test r8b,1
        self.emit(b"\x75\x05"); // jnz odd (+5 bytes)
        self.emit(b"\x49\xd1\xe8"); // shr r8,1
        self.emit(b"\xeb\x03"); // jmp mul (+3 bytes)
        self.emit(b"\x49\xd1\xea"); // shr r10,1
        self.emit(b"\x4d\x0f\xaf\xd0"); // imul r10,r8 (count*(count-1)/2 mod 2^32)
        self.emit(b"\x4d\x01\xd1"); // add r9,r10 (sum mod 2^32)

        self.load_slot(acc_slot);
        self.emit(b"\x44\x01\xc8"); // add eax,r9d (zero-extends to rax, matching scalar i32 add)
        self.store_slot(acc_slot);

        self.emit(b"\x48\x89\xd0"); // mov rax,rdx (i = limit)
        self.store_slot(i_slot);

        let done_target = self.buf.len();
        self.patch_rel32(done_patch, done_target);
        Ok(true)
    }

    fn emit_print_console(&mut self) {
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
    }

    fn emit_read_file(&mut self) {
        const MIN_CAPACITY: i32 = 1024 * 1024;
        self.emit(b"\x48\x89\xc3"); // mov rbx,rax (path object)
        self.emit(b"\x48\xc7\xc7\x9c\xff\xff\xff"); // mov rdi,-100 (AT_FDCWD)
        self.emit(b"\x48\x8d\x73\x04"); // lea rsi,[rbx+4] (NUL-terminated path bytes)
        self.emit(b"\x31\xd2"); // xor edx,edx (O_RDONLY)
        self.emit(b"\x45\x31\xd2"); // xor r10d,r10d
        self.emit(b"\xb8\x01\x01\x00\x00"); // mov eax,257 (openat)
        self.emit(b"\x0f\x05"); // syscall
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
        self.emit(b"\x48\x39\xd0"); // cmp rax,rdx
        self.emit(b"\x48\x0f\x42\xc2"); // cmovb rax,rdx
        self.emit(b"\x49\x89\xc6"); // mov r14,rax (capacity)
        self.emit(b"\x4c\x89\xfb"); // mov rbx,r15 (output string)
        self.emit(b"\x48\x83\xc0\x05"); // add rax,5 (header + NUL)
        self.emit(b"\x49\x01\xc7"); // add r15,rax
        self.emit(b"\x41\x54"); // push r12 (preserve cached first parameter)
        self.emit(b"\x45\x31\xe4"); // xor r12d,r12d (bytes read)

        let loop_start = self.buf.len();
        self.emit(b"\x4c\x89\xef"); // mov rdi,r13 (fd)
        self.emit(b"\x4a\x8d\x74\x23\x04"); // lea rsi,[rbx+r12+4]
        self.emit(b"\x4c\x89\xf2"); // mov rdx,r14
        self.emit(b"\x4c\x29\xe2"); // sub rdx,r12
        self.emit(b"\x31\xc0"); // xor eax,eax (read)
        self.emit(b"\x0f\x05"); // syscall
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
    }

    fn emit_write_file(&mut self) {
        self.emit(b"\x49\x89\xc6"); // mov r14,rax (data object)
        self.emit(b"\x48\xc7\xc7\x9c\xff\xff\xff"); // mov rdi,-100 (AT_FDCWD)
        self.emit(b"\x48\x8d\x73\x04"); // lea rsi,[rbx+4] (path bytes)
        self.emit(b"\xba\x41\x02\x00\x00"); // mov edx,577 (O_WRONLY|O_CREAT|O_TRUNC)
        self.emit(b"\x41\xba\xed\x01\x00\x00"); // mov r10d,493 (0755)
        self.emit(b"\xb8\x01\x01\x00\x00"); // mov eax,257 (openat)
        self.emit(b"\x0f\x05"); // syscall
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
    }

    fn emit_array_bounds_check_rax(&mut self) {
        self.emit(b"\x48\x85\xc0"); // test rax,rax
        self.emit(b"\x79\x02"); // jns +2
        self.emit(b"\x0f\x0b"); // ud2
        self.emit(b"\x3b\x03"); // cmp eax,[rbx]
        self.emit(b"\x72\x02"); // jb +2
        self.emit(b"\x0f\x0b"); // ud2
    }

    fn emit_array_bounds_check_rcx(&mut self) {
        self.emit(b"\x48\x85\xc9"); // test rcx,rcx
        self.emit(b"\x79\x02"); // jns +2
        self.emit(b"\x0f\x0b"); // ud2
        self.emit(b"\x3b\x0b"); // cmp ecx,[rbx]
        self.emit(b"\x72\x02"); // jb +2
        self.emit(b"\x0f\x0b"); // ud2
    }

    fn emit_bump_alloc(&mut self, bytes: usize) {
        self.emit(b"\x4c\x89\xf8"); // mov rax,r15
        if bytes > 0 {
            if bytes <= 127 {
                self.emit(b"\x49\x83\xc7"); // add r15,imm8
                self.emit(&[bytes as u8]);
            } else {
                self.emit(b"\x49\x81\xc7"); // add r15,imm32
                self.emit(&i32bytes(bytes as i32));
            }
        }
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
        self.emit(b"\x41\x01\xd0"); // add r8d,edx (total length)
        self.emit(b"\x44\x89\xc0"); // mov eax,r8d
        self.emit(b"\x83\xc0\x05"); // add eax,5 (header + NUL)
        self.emit(b"\x4d\x89\xf9"); // mov r9,r15
        self.emit(b"\x49\x01\xc7"); // add r15,rax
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
        self.emit(b"\x83\xc0\x05"); // add eax,5 (header + NUL)
        self.emit(b"\x4d\x89\xf9"); // mov r9,r15
        self.emit(b"\x49\x01\xc7"); // add r15,rax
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

    fn emit_arg(&mut self) {
        self.emit(b"\x89\xc1"); // mov ecx,eax (index)
        self.emit(b"\x85\xc9"); // test ecx,ecx
        self.emit(b"\x79\x02"); // jns +2
        self.emit(b"\x0f\x0b"); // ud2
        self.emit(b"\x3b\x0c\x25"); // cmp ecx,[ABS argc]
        self.emit(&(0x500000u32).to_le_bytes());
        self.emit(b"\x72\x02"); // jb +2
        self.emit(b"\x0f\x0b"); // ud2
        self.emit(b"\x48\x63\xc9"); // movsxd rcx,ecx
        self.emit(b"\x48\x8b\x14\x25"); // mov rdx,[ABS argv]
        self.emit(&(0x500008u32).to_le_bytes());
        self.emit(b"\x48\x8b\x04\xca"); // mov rax,[rdx+rcx*8]
        self.emit(b"\x48\x89\xc3"); // mov rbx,rax (source bytes)
        self.emit(b"\x31\xc9"); // xor ecx,ecx
        let len_loop = self.buf.len();
        self.emit(b"\x80\x3c\x0b\x00"); // cmp byte [rbx+rcx],0
        self.emit(b"\x0f\x84");
        let len_done_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
        self.emit(b"\x48\x83\xc1\x01"); // add rcx,1
        self.emit(b"\xe9");
        let len_back = len_loop as i32 - (self.buf.len() as i32 + 4);
        self.emit(&i32bytes(len_back));
        let len_done = self.buf.len();
        self.patch_rel32(len_done_patch, len_done);

        self.emit(b"\x41\x89\xc8"); // mov r8d,ecx
        self.emit(b"\x89\xc8"); // mov eax,ecx
        self.emit(b"\x83\xc0\x05"); // add eax,5
        self.emit(b"\x4d\x89\xf9"); // mov r9,r15
        self.emit(b"\x49\x01\xc7"); // add r15,rax
        self.emit(b"\x45\x89\x01"); // mov [r9],r8d
        self.emit(b"\x49\x8d\x79\x04"); // lea rdi,[r9+4]
        self.emit(b"\x45\x31\xd2"); // xor r10d,r10d
        let copy_loop = self.buf.len();
        self.emit(b"\x4d\x39\xc2"); // cmp r10,r8
        self.emit(b"\x0f\x83");
        let copy_done_patch = self.buf.len();
        self.emit(b"\x00\x00\x00\x00");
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
    }

    fn emit_bytepack(&mut self) {
        self.emit(b"\x48\x89\xc3"); // mov rbx,rax (source array)
        self.emit(b"\x8b\x0b"); // mov ecx,[rbx] (byte count)
        self.emit(b"\x41\x89\xc8"); // mov r8d,ecx
        self.emit(b"\x89\xc8"); // mov eax,ecx
        self.emit(b"\x83\xc0\x05"); // add eax,5 (header + NUL)
        self.emit(b"\x4d\x89\xf9"); // mov r9,r15
        self.emit(b"\x49\x01\xc7"); // add r15,rax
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
        self.emit(b"\x49\x01\xc7"); // add r15,rax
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
        self.emit(b"\x4c\x89\xc0"); // mov rax,r8
    }

    fn encode_expr(&mut self, expr: &Expr) -> Result<()> {
        match expr {
            Expr::IntLit(value) => self.mov_rax_imm(*value),
            Expr::I64Lit(value) => {
                self.emit(b"\x48\xb8"); // mov rax,imm64
                self.emit(&value.to_le_bytes());
            }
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
                self.emit(b"\x48\x8b\x1c\x24"); // mov rbx,[rsp]
                self.emit(b"\xc7\x03"); // mov dword [rbx],len
                self.emit(&i32bytes(items.len() as i32));
                for (index, item) in items.iter().enumerate() {
                    self.encode_expr(item)?;
                    self.emit(b"\x48\x8b\x1c\x24"); // mov rbx,[rsp]
                    if element_type == Type::I64 {
                        self.emit(b"\x48\x89\x83"); // mov [rbx+disp32],rax
                    } else {
                        self.emit(b"\x89\x83"); // mov [rbx+disp32],eax
                    }
                    self.emit(&i32bytes((4 + index * width) as i32));
                }
                self.emit(b"\x58"); // pop rax (base)
            }
            Expr::Index(array, index) => {
                let array_type = self.infer_expr_type(array);
                let target_is_string = array_type == Type::Str;
                let element_type = if target_is_string { Type::I32 } else { array_element_type(&array_type).unwrap_or(Type::I32) };
                self.encode_expr(array)?;
                self.emit(b"\x50"); // push array
                self.encode_expr(index)?;
                self.emit(b"\x5b"); // pop rbx (array)
                self.emit_array_bounds_check_rax();
                if !target_is_string {
                    self.emit(if type_width(&element_type) == 8 { b"\x48\xc1\xe0\x03" } else { b"\x48\xc1\xe0\x02" }); // shl rax,log2(element width)
                }
                self.emit(b"\x48\x01\xd8"); // add rax,rbx
                if target_is_string {
                    self.emit(b"\x0f\xb6\x40\x04"); // movzx eax,byte [rax+4]
                } else {
                    self.load_typed_from_rax(&element_type, 4);
                }
            }
            Expr::RecordLit(fields) => {
                let mut typed = fields.iter()
                    .map(|(name, value)| (name.clone(), self.infer_expr_type(value)))
                    .collect::<Vec<_>>();
                typed.sort_by(|a, b| a.0.cmp(&b.0));
                let (offsets, total_bytes) = record_layout(&typed);
                self.emit_bump_alloc(total_bytes as usize);
                self.emit(b"\x50"); // push record base
                self.emit(b"\x48\x8b\x1c\x24"); // mov rbx,[rsp]
                self.emit(b"\xc7\x03"); // mov dword [rbx],field_count
                self.emit(&i32bytes(fields.len() as i32));
                for (name, value) in fields {
                    let index = typed.iter().position(|(field_name, _)| field_name == name).unwrap();
                    let (_, typ) = &typed[index];
                    self.encode_expr(value)?;
                    self.emit(b"\x48\x8b\x1c\x24"); // mov rbx,[rsp]
                    if *typ == Type::I64 {
                        self.emit(b"\x48\x89\x83"); // mov [rbx+disp32],rax
                    } else {
                        self.emit(b"\x89\x83"); // mov [rbx+disp32],eax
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
                if *field_type == Type::I64 {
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
                if *field_type == Type::I64 {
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
                if self.is_cached_param(name) {
                    self.emit(b"\x4c\x89\xe0"); // mov rax,r12
                } else {
                    let (slot, _, _) = self.lookup(name)?;
                    self.load_slot(slot);
                }
            }
            Expr::Unary(op, inner) => {
                self.encode_expr(inner)?;
                match op.as_str() {
                    "-" => {
                        if self.infer_expr_type(inner) == Type::I64 {
                            self.emit(b"\x48\xf7\xd8"); // neg rax
                        } else {
                            self.emit(b"\xf7\xd8"); // neg eax
                        }
                    }
                    "!" => {
                        self.cmp_rax_zero();
                        self.emit(b"\x0f\x94\xc0\x48\x0f\xb6\xc0");
                    }
                    _ => return err(format!("internal native backend error: unknown unary {op}")),
                }
            }
            Expr::Binary(op, left, right) => {
                if op == "&&" || op == "||" {
                    self.encode_expr(left)?;
                    self.cmp_rax_zero();
                    self.emit(if op == "&&" { b"\x0f\x84" } else { b"\x0f\x85" });
                    let shortcut_patch = self.buf.len();
                    self.emit(b"\x00\x00\x00\x00");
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
                        self.emit(b"\x48\x31\xc0"); // xor rax,rax
                    } else {
                        self.mov_rax_imm(1);
                    }
                    let end_target = self.buf.len() as i32;
                    let rel_end = end_target - (end_patch as i32 + 4);
                    self.buf[end_patch..end_patch + 4].copy_from_slice(&i32bytes(rel_end));
                    return Ok(());
                }
                if matches!(op.as_str(), "==" | "!=")
                    && self.infer_expr_type(left) == Type::Str
                    && self.infer_expr_type(right) == Type::Str
                {
                    self.encode_expr(left)?;
                    self.emit(b"\x50"); // push left string pointer
                    self.encode_expr(right)?;
                    self.emit(b"\x5b"); // pop rbx (left); rax is right
                    self.emit_string_eq();
                    if op == "!=" {
                        self.emit(b"\x48\x83\xf0\x01"); // xor rax,1
                    }
                    return Ok(());
                }
                if let Expr::IntLit(value) = right.as_ref() {
                    if let Expr::Var(name) = left.as_ref() {
                        if self.is_cached_param(name) && matches!(op.as_str(), "+" | "-") {
                            let displacement = if op == "+" { *value } else { value.wrapping_neg() };
                            self.lea_rax_r12_imm(displacement);
                            return Ok(());
                        }
                    }
                    match op.as_str() {
                        "+" => {
                            self.encode_expr(left)?;
                            self.add_rax_imm(*value);
                            return Ok(());
                        }
                        "-" => {
                            self.encode_expr(left)?;
                            self.sub_rax_imm(*value);
                            return Ok(());
                        }
                        "*" => {
                            self.encode_expr(left)?;
                            self.imul_rax_imm(*value);
                            return Ok(());
                        }
                        "==" | "!=" | "<" | "<=" | ">" | ">=" => {
                            self.encode_expr(left)?;
                            self.cmp_rax_imm(*value);
                            self.emit(&[0x0f, setcc(op), 0xc0]);
                            self.emit(b"\x48\x0f\xb6\xc0");
                            return Ok(());
                        }
                        _ => {}
                    }
                }
                let operand_type = self.infer_expr_type(left);
                let wide = operand_type == Type::I64;
                self.encode_expr(left)?;
                self.emit(b"\x50");
                self.encode_expr(right)?;
                self.emit(b"\x5b");
                match op.as_str() {
                    "+" => {
                        self.emit(if wide { b"\x48\x01\xd8" } else { b"\x01\xd8" }); // add rax/eax,rbx/ebx
                    }
                    "-" => {
                        if wide {
                            self.emit(b"\x48\x29\xc3\x48\x89\xd8"); // sub rbx,rax; mov rax,rbx
                        } else {
                            self.emit(b"\x29\xc3\x89\xd8\x48\x63\xc0"); // sub ebx,eax; mov eax,ebx; movsxd rax,eax
                        }
                    }
                    "*" => {
                        self.emit(if wide { b"\x48\x0f\xaf\xc3" } else { b"\x0f\xaf\xc3" }); // imul rax/eax,rbx/ebx
                    }
                    "&" => {
                        self.emit(if wide { b"\x48\x21\xd8" } else { b"\x21\xd8" });
                    }
                    "|" => {
                        self.emit(if wide { b"\x48\x09\xd8" } else { b"\x09\xd8" });
                    }
                    "^" => {
                        self.emit(if wide { b"\x48\x31\xd8" } else { b"\x31\xd8" });
                    }
                    "<<" | ">>" | ">>>" => {
                        self.emit(b"\x48\x89\xc1"); // mov rcx,rax (shift count)
                        if wide {
                            self.emit(b"\x48\x89\xd8"); // mov rax,rbx (value)
                            self.emit(match op.as_str() {
                                "<<" => b"\x48\xd3\xe0",
                                ">>" => b"\x48\xd3\xf8",
                                _ => b"\x48\xd3\xe8",
                            });
                        } else {
                            self.emit(b"\x89\xd8"); // mov eax,ebx
                            self.emit(match op.as_str() {
                                "<<" => b"\xd3\xe0",
                                ">>" => b"\xd3\xf8",
                                _ => b"\xd3\xe8",
                            });
                        }
                    }
                    "/" | "%" => {
                        self.emit(b"\x48\x89\xc1"); // mov rcx,rax (divisor)
                        if wide {
                            self.emit(b"\x48\x89\xd8"); // mov rax,rbx
                            self.emit(b"\x48\x99"); // cqo
                            self.emit(b"\x48\xf7\xf9"); // idiv rcx
                            if op == "%" { self.emit(b"\x48\x89\xd0"); }
                        } else {
                            self.emit(b"\x89\xd8"); // mov eax,ebx
                            self.emit(b"\x99"); // cdq
                            self.emit(b"\xf7\xf9"); // idiv ecx
                            if op == "%" { self.emit(b"\x89\xd0"); } // mov eax,edx
                        }
                    }
                    "==" | "!=" | "<" | "<=" | ">" | ">=" => {
                        self.emit(if wide { b"\x48\x39\xc3" } else { b"\x39\xc3" }); // cmp rbx/ebx,rax/eax
                        self.emit(&[0x0f, setcc(op), 0xc0]);
                        self.emit(b"\x48\x0f\xb6\xc0");
                    }
                    "&&" => self.emit(b"\x48\x21\xd8"),
                    "||" => self.emit(b"\x48\x09\xd8"),
                    _ => return err(format!("internal native backend error: unknown binary {op}")),
                }
            }
            Expr::Call(name, args) => {
                if name == "tuple" {
                    let types = args.iter().map(|arg| self.infer_expr_type(arg)).collect::<Vec<_>>();
                    let (offsets, total_bytes) = tuple_layout(&types);
                    self.emit_bump_alloc(total_bytes as usize);
                    self.emit(b"\x50"); // push tuple base
                    self.emit(b"\x48\x8b\x1c\x24"); // mov rbx,[rsp]
                    self.emit(b"\xc7\x03"); // mov dword [rbx],field_count
                    self.emit(&i32bytes(args.len() as i32));
                    for ((arg, typ), offset) in args.iter().zip(&types).zip(&offsets) {
                        self.encode_expr(arg)?;
                        self.emit(b"\x48\x8b\x1c\x24"); // mov rbx,[rsp]
                        if *typ == Type::I64 {
                            self.emit(b"\x48\x89\x83"); // mov [rbx+disp32],rax
                        } else {
                            self.emit(b"\x89\x83"); // mov [rbx+disp32],eax
                        }
                        self.emit(&i32bytes(*offset as i32));
                    }
                    self.emit(b"\x58"); // pop rax (tuple base)
                    return Ok(());
                }
                if name == "i64" || name == "i32" {
                    self.encode_expr(&args[0])?;
                    self.emit(b"\x48\x63\xc0"); // movsxd rax,eax: sign-extend the low 32 bits
                    return Ok(());
                }
                if name == "substring" {
                    self.encode_expr(&args[0])?;
                    self.emit(b"\x50"); // push source string
                    self.encode_expr(&args[1])?;
                    self.emit(b"\x50"); // push start
                    self.encode_expr(&args[2])?;
                    self.emit(b"\x5a"); // pop rdx (start)
                    self.emit(b"\x5b"); // pop rbx (source); rax is length
                    self.emit_substring();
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
                if name == "bytepack" {
                    self.encode_expr(&args[0])?;
                    self.emit_bytepack();
                    return Ok(());
                }
                if name == "concat" {
                    self.encode_expr(&args[0])?;
                    self.emit(b"\x50"); // push left string pointer
                    self.encode_expr(&args[1])?;
                    self.emit(b"\x5b"); // pop rbx (left); rax is right
                    self.emit_string_concat();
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
                    self.emit_dynamic_array_alloc(&element_type, zero_initial);
                    return Ok(());
                }
                if name == "len" {
                    self.encode_expr(&args[0])?;
                    self.emit(b"\x8b\x00"); // mov eax,[rax] (array length header)
                    return Ok(());
                }
                if name == "read_file" {
                    self.encode_expr(&args[0])?;
                    self.emit_read_file();
                    return Ok(());
                }
                if name == "write_file" {
                    self.encode_expr(&args[0])?;
                    self.emit(b"\x50"); // push path
                    self.encode_expr(&args[1])?;
                    self.emit(b"\x5b"); // pop rbx (path); rax is data
                    self.emit_write_file();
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
                if args.len() > ARG_REGS.len() {
                    return err("native bootstrap backend supports at most six integer arguments");
                }
                if args.len() == 1 {
                    self.encode_expr(&args[0])?;
                    self.emit(b"\x48\x89\xc7"); // mov rdi,rax
                } else {
                    for arg in args {
                        self.encode_expr(arg)?;
                        self.emit(b"\x50");
                    }
                    for reg in ARG_REGS[..args.len()].iter().rev() {
                        self.emit(pop_reg(reg));
                    }
                }
                self.emit(b"\xe8");
                self.call_patches.push((self.buf.len(), name.clone()));
                self.emit(b"\x00\x00\x00\x00");
            }
            Expr::EnumConstruct { enum_name, variant, payload } => {
                let declaration = self.enums.get(enum_name).expect("typechecked enum").clone();
                let variant_index = declaration.variants.iter().position(|item| item.name == *variant).unwrap();
                let payload_type = declaration.variants[variant_index].payload.clone();
                let total_bytes = 4 + payload_type.as_ref().map(|typ| crate::compiler::type_width(typ)).unwrap_or(0) as usize;
                self.emit_bump_alloc(total_bytes);
                self.emit(b"\x50"); // push enum base
                self.emit(b"\x48\x8b\x1c\x24"); // mov rbx,[rsp]
                self.emit(b"\xc7\x03"); // mov dword [rbx],tag
                self.emit(&i32bytes(variant_index as i32));
                if let (Some(typ), Some(value)) = (payload_type, payload) {
                    self.encode_expr(value)?;
                    self.emit(b"\x48\x8b\x1c\x24"); // mov rbx,[rsp]
                    if typ == Type::I64 {
                        self.emit(b"\x48\x89\x43\x04"); // mov [rbx+4],rax
                    } else {
                        self.emit(b"\x89\x43\x04"); // mov [rbx+4],eax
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
                let temp_slot = self.allocate(&temp_name, Type::Enum(enum_name.clone()), false);
                self.store_slot(temp_slot);
                let mut end_patches = Vec::new();
                for arm in arms {
                    let tag = declaration.variants.iter().position(|item| item.name == arm.variant).unwrap();
                    let variant = declaration.variants[tag].clone();
                    self.load_slot(temp_slot);
                    self.emit(b"\x8b\x00"); // mov eax,[rax] (tag)
                    self.cmp_rax_imm(tag as i32);
                    self.emit(b"\x0f\x85"); // jne next arm
                    let next_patch = self.buf.len();
                    self.emit(b"\x00\x00\x00\x00");
                    self.scopes.push(HashMap::new());
                    if let (Some(payload_type), Some(binding)) = (&variant.payload, &arm.binding) {
                        let binding_slot = self.allocate(binding, payload_type.clone(), false);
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
            }
            Expr::If(cond, then_block, else_block) => {
                let else_patch = self.encode_false_jump(cond)?;
                self.encode_block(then_block)?;
                self.emit(b"\xe9");
                let end_patch = self.buf.len();
                self.emit(b"\x00\x00\x00\x00");
                let else_target = self.buf.len() as i32;
                let rel_else = else_target - (else_patch as i32 + 4);
                self.buf[else_patch..else_patch + 4].copy_from_slice(&i32bytes(rel_else));
                self.encode_block(else_block)?;
                let end_target = self.buf.len() as i32;
                let rel_end = end_target - (end_patch as i32 + 4);
                self.buf[end_patch..end_patch + 4].copy_from_slice(&i32bytes(rel_end));
            }
            Expr::Borrow { target, .. } => {
                self.encode_expr(target)?;
            }
            Expr::ParMap { var, start, end, body } => {
                self.scopes.push(HashMap::new());
                let start_slot = self.allocate("__par_start", Type::I32, true);
                let len_slot = self.allocate("__par_len", Type::I32, true);
                let out_slot = self.allocate("__par_out", Type::I32, true);
                let idx_slot = self.allocate("__par_idx", Type::I32, true);
                let var_slot = self.allocate(var, Type::I32, false);

                let element_type = self.infer_block_type_with_locals(body);

                self.encode_expr(start)?;
                self.store_slot(start_slot);
                self.encode_expr(end)?;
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
                self.encode_block(body)?;

                // store body result into out[idx]
                self.emit(b"\x50"); // push rax (value)
                self.load_slot(idx_slot);
                self.emit(b"\x48\x89\xc1"); // mov rcx, rax (idx)
                self.load_slot(out_slot);
                self.emit(b"\x48\x89\xc3"); // mov rbx, rax (out)
                self.emit(b"\x58"); // pop rax (value)
                self.emit(if type_width(&element_type) == 8 { b"\x48\xc1\xe1\x03" } else { b"\x48\xc1\xe1\x02" }); // shl rcx, 2|3
                self.emit(b"\x48\x01\xd9"); // add rcx, rbx
                if type_width(&element_type) == 8 {
                    self.emit(b"\x48\x89\x41\x04"); // mov [rcx+4], rax
                } else {
                    self.emit(b"\x89\x41\x04"); // mov [rcx+4], eax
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

fn align_up(value: u64, align: u64) -> u64 {
    debug_assert!(align.is_power_of_two());
    (value + align - 1) & !(align - 1)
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
    let folded_module = remove_unreachable_functions(&fold_constant_calls(source_module));
    let module = &folded_module;
    if !module.functions.iter().any(|f| f.name == "main") {
        return err("native executable requires a main function");
    }

    let sigs = signatures(module);
    let mut bodies = Vec::new();
    let mut patches = Vec::new();
    for f in &module.functions {
        let enums = enum_map(module);
        let emitter = FunctionEmitter::new(f, &sigs, &enums);
        let (body, fn_patches, string_patches) = emitter.compile()?;
        patches.push((f.name.clone(), fn_patches, string_patches));
        bodies.push((f.name.clone(), body));
    }

    let entry_len = 43usize;
    let mut offsets = HashMap::new();
    let mut cursor = entry_len;
    for (name, body) in &bodies {
        offsets.insert(name.clone(), cursor);
        cursor += body.len();
    }

    let mut image = Vec::new();
    image.extend_from_slice(b"\x41\xbf\x00\x00\x00\x00"); // mov r15,heap_data_base_imm32
    image.extend_from_slice(b"\x8b\x04\x24"); // mov eax,[rsp] (argc)
    image.extend_from_slice(b"\x41\x89\x87\xf0\xff\xfe\xff"); // mov [r15-65552],eax (argc metadata)
    image.extend_from_slice(b"\x48\x8d\x44\x24\x08"); // lea rax,[rsp+8] (argv)
    image.extend_from_slice(b"\x49\x89\x87\xf8\xff\xfe\xff"); // mov [r15-65544],rax (argv metadata)
    image.extend_from_slice(b"\xe8\x00\x00\x00\x00");
    image.extend_from_slice(b"\x48\x89\xc7");
    image.extend_from_slice(b"\xb8\x3c\x00\x00\x00");
    image.extend_from_slice(b"\x0f\x05");
    let entry_heap_patch_pos = 2usize;
    let entry_patch_pos = 29usize;

    let mut starts = HashMap::new();
    for (name, body) in &bodies {
        starts.insert(name.clone(), image.len());
        image.extend_from_slice(body);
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

    let heap_size = 1024 * 1024 * 1024u64;
    let heap_base = 0x500000u64;
    let heap_memsz = align_up(heap_size + 16 + 65536 + ELF_PAGE_SIZE, ELF_PAGE_SIZE);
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
        .copy_from_slice(&((heap_base + 16 + 65536) as u32).to_le_bytes());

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
    for (f, (name, body)) in module.functions.iter().zip(bodies.iter()) {
        let start = starts[name];
        let file_offset = (code_offset + start) as u64;
        fn_metas.push(EmbeddedFunctionMeta {
            range_id: format!("fn:{name}"),
            name: name.clone(),
            file_offset,
            vaddr: base_vaddr + file_offset,
            image_relative_va: file_offset,
            used_bytes: body.len() as u64,
            capacity_bytes: None,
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
        base_vaddr,
        envelope: EmbeddedEnvelopeMeta {
            file_offset: 0,
            code_offset: code_offset as u64,
            entry_offset: code_offset as u64,
            entry_length: entry_len as u64,
        },
        slotted: false,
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
