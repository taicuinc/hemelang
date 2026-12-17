//! SSE2 lowering for unit-stride i32 loops. A candidate has exactly one
//! array, one index and at most one other assignment. It can neither call
//! code nor change a bound, observe a different iteration's store, or trap
//! except at its (guarded) array access. All arithmetic wraps modulo 2^32.
use super::*;

enum Lanes {
    Index,
    Load(String),
    Broadcast(VarInfo),
}

struct VectorLoop {
    index: VarInfo,
    array: VarInfo,
    // None uses the length of the very same array.
    end: Option<VarInfo>,
    input: Lanes,
    steps: Vec<(AluOp, VarInfo)>,
    // A missing reduction writes each lane to the array in place.
    reduction: Option<(AluOp, VarInfo)>,
}

fn operation(op: &str) -> Option<AluOp> {
    Some(match op {
        "+" => AluOp::Add,
        "-" => AluOp::Sub,
        "&" => AluOp::And,
        "|" => AluOp::Or,
        "^" => AluOp::Xor,
        _ => return None,
    })
}

fn named(expr: &Expr, var: &str) -> bool {
    matches!(expr, Expr::Var(name) if name == var)
}

impl FunctionEmitter<'_> {
    fn vector_candidate(&self, cond: &Expr, body: &[Stmt]) -> Option<VectorLoop> {
        use crate::compiler::{FOR_INDEX, FOR_ITEMS};
        // In a lowered for loop the user observes the saved index (or the
        // element at that index), while the hidden counter advances first.
        // Only the compiler can introduce these dotted identifiers.
        let (work, iv, increment, binder, collection) = match body {
            [work, Stmt::Assign { name, expr }] => (work, name, expr, name, false),
            [
                Stmt::Let {
                    name,
                    expr,
                    mutable: false,
                    ..
                },
                Stmt::Assign {
                    name: iv,
                    expr: step,
                },
                work,
            ] if iv == FOR_INDEX => {
                let collection = match expr {
                    Expr::Var(v) if v == iv => false,
                    Expr::Index(xs, i) if named(xs, FOR_ITEMS) && named(i, iv) => true,
                    _ => return None,
                };
                (work, iv, step, name, collection)
            }
            _ => return None,
        };
        let Expr::Binary(cmp, lhs, limit) = cond else {
            return None;
        };
        if cmp != "<" || !named(lhs, iv) || !match_increment_by_one(increment, iv) {
            return None;
        }
        let index = self.lookup(iv).ok()?;
        if index.typ != Type::I32 || !index.mutable {
            return None;
        }

        let (mut value, destination, accumulator) = match work {
            Stmt::IndexAssign {
                array: Expr::Var(name),
                index,
                expr,
            } if !collection && named(index, binder) => (expr, Some(name), None),
            Stmt::Assign {
                name,
                expr: Expr::Binary(op, l, r),
            } if name != iv => {
                let op = operation(op)?;
                let arg = if named(l, name) {
                    r
                } else if op != AluOp::Sub && named(r, name) {
                    l
                } else {
                    return None;
                };
                (arg.as_ref(), None, Some((op, name)))
            }
            _ => return None,
        };
        let invariant = |e: &Expr| match e {
            Expr::IntLit(n) => Some(VarInfo {
                typ: Type::I32,
                loc: VarLoc::Const(ConstVal::I32(*n)),
                mutable: false,
            }),
            Expr::Var(v) if v != iv && v != binder && !accumulator.is_some_and(|(_, a)| v == a) => {
                self.lookup(v).ok().filter(|x| x.typ == Type::I32)
            }
            _ => None,
        };
        // XMM4..6 hold invariant operands; XMM7 is the working vector.
        let mut steps = Vec::new();
        while let Expr::Binary(op, l, r) = value {
            if steps.len() == 3 {
                return None;
            }
            let op = operation(op)?;
            if let Some(rhs) = invariant(r) {
                steps.push((op, rhs));
                value = l;
            } else if op != AluOp::Sub {
                steps.push((op, invariant(l)?));
                value = r;
            } else {
                return None;
            }
        }
        steps.reverse();
        let input = match value {
            Expr::Index(xs, subscript) if !collection && named(subscript, binder) => {
                let Expr::Var(name) = xs.as_ref() else {
                    return None;
                };
                if destination.is_some_and(|dest| dest != name) {
                    return None;
                }
                Lanes::Load(name.clone())
            }
            e if named(e, binder) && collection => Lanes::Load(FOR_ITEMS.into()),
            e if named(e, binder) => Lanes::Index,
            e => Lanes::Broadcast(invariant(e)?),
        };
        let array_name = match &input {
            Lanes::Load(name) => name,
            _ => destination?,
        };
        let array = self.lookup(array_name).ok()?;
        if array_element_type(&array.typ) != Some(Type::I32) {
            return None;
        }
        let end = match limit.as_ref() {
            Expr::Call(name, args)
                if name == "len" && args.len() == 1 && named(&args[0], array_name) =>
            {
                None
            }
            expr => Some(invariant(expr)?),
        };
        let reduction = if let Some((op, acc)) = accumulator {
            Some((
                op,
                self.lookup(acc)
                    .ok()
                    .filter(|x| x.typ == Type::I32 && x.mutable)?,
            ))
        } else {
            None
        };
        Some(VectorLoop {
            index,
            array,
            end,
            input,
            steps,
            reduction,
        })
    }

    // All vector registers used here are in XMM0..7. Legacy SSE2 works on
    // every x86-64 target supported by the direct backend.
    fn xmm_rr(&mut self, opcode: u8, dst: u8, src: u8) {
        self.emit(&[0x66, 0x0f, opcode, modrm(3, dst, src)]);
    }

    fn xmm_splat(&mut self, dst: u8, src: Reg) {
        debug_assert!(!src.is_ext());
        self.xmm_rr(0x6e, dst, src.low3()); // movd
        self.xmm_rr(0x70, dst, dst); // pshufd
        self.emit(&[0]);
    }

    fn xmm_op(&mut self, op: AluOp, dst: u8, src: u8) {
        let opcode = match op {
            AluOp::Add => 0xfe, // paddd
            AluOp::Sub => 0xfa, // psubd
            AluOp::Or => 0xeb,
            AluOp::And => 0xdb,
            AluOp::Xor => 0xef,
            _ => unreachable!(),
        };
        self.xmm_rr(opcode, dst, src);
    }

    fn vector_stride(&mut self, stride: i32, start: usize) {
        self.emit_alu_r_imm(AluOp::Add, Reg::Rcx, stride, false);
        self.emit_alu_rr(AluOp::Cmp, Reg::Rcx, Reg::Rdx, false);
        self.emit_jcc_back32(0x8c, start);
    }

    fn vector_reduce(&mut self, steps: &[(AluOp, VarInfo)], op: AluOp, acc: &VarInfo) {
        // a - x - y = a - (x + y) modulo 2^32. All other folds use
        // the original associative operation, including the scalar seed.
        let combine = if op == AluOp::Sub { AluOp::Add } else { op };
        for dst in 0..4 {
            // pcmpeqd for the AND identity (-1), pxor for the rest (0).
            self.xmm_rr(if combine == AluOp::And { 0x76 } else { 0xef }, dst, dst);
        }
        let start = self.buf.len();
        for dst in 0..4 {
            // movdqu xmm7, [r11 + rcx*4 + 4 + 16*dst]
            self.emit(&[0xf3, 0x41, 0x0f, 0x6f, 0x7c, 0x8b, 4 + 16 * dst]);
            for (i, (map, _)) in steps.iter().enumerate() {
                self.xmm_op(*map, 7, 4 + i as u8);
            }
            self.xmm_op(combine, dst, 7);
        }
        self.vector_stride(16, start);
        self.xmm_op(combine, 0, 1);
        self.xmm_op(combine, 2, 3);
        self.xmm_op(combine, 0, 2);
        for shuffle in [0x4e, 0xb1] {
            self.xmm_rr(0x70, 1, 0); // pshufd
            self.emit(&[shuffle]);
            self.xmm_op(combine, 0, 1);
        }
        self.xmm_rr(0x7e, 0, Reg::Rax.low3()); // movd eax, xmm0
        self.load_var_to_reg(acc, Reg::Rdx);
        self.emit_alu_rr(op, Reg::Rdx, Reg::Rax, false);
        self.store_reg_to_var(acc, Reg::Rdx);
    }

    fn vector_map(&mut self, input: &Lanes, steps: &[(AluOp, VarInfo)]) {
        match input {
            Lanes::Index => {
                self.xmm_splat(0, Reg::Rcx);
                // Construct [0,1,2,3] without a constant pool.
                self.emit_mov_r_imm(Reg::Rax, 1 << 32, true);
                self.emit(b"\x66\x48\x0f\x6e\xc8"); // movq xmm1, rax
                self.emit_mov_r_imm(Reg::Rax, (3 << 32) | 2, true);
                self.emit(b"\x66\x48\x0f\x6e\xd0"); // movq xmm2, rax
                self.xmm_rr(0x6c, 1, 2); // punpcklqdq
                self.xmm_op(AluOp::Add, 0, 1);
                self.emit_mov_r_imm(Reg::Rax, 4, false);
                self.xmm_splat(1, Reg::Rax);
            }
            Lanes::Broadcast(value) => {
                self.load_var_to_reg(value, Reg::Rax);
                self.xmm_splat(0, Reg::Rax);
            }
            Lanes::Load(_) => {}
        }
        let start = self.buf.len();
        if matches!(input, Lanes::Load(_)) {
            self.emit(b"\xf3\x41\x0f\x6f\x7c\x8b\x04"); // movdqu xmm7, [r11+rcx*4+4]
        } else {
            self.xmm_rr(0x6f, 7, 0); // movdqa xmm7, xmm0
        }
        for (i, (map, _)) in steps.iter().enumerate() {
            self.xmm_op(*map, 7, 4 + i as u8);
        }
        self.emit(b"\xf3\x41\x0f\x7f\x7c\x8b\x04"); // movdqu [r11+rcx*4+4], xmm7
        if matches!(input, Lanes::Index) {
            self.xmm_op(AluOp::Add, 0, 1);
        }
        self.vector_stride(4, start);
    }

    pub(super) fn try_emit_vector_while(&mut self, cond: &Expr, body: &Block) -> Result<bool> {
        if self.frameless {
            return Ok(false);
        }
        let Some(plan) = self.vector_candidate(cond, body) else {
            return Ok(false);
        };
        // The allocator reserves RCX, RDX, R11 and RAX for scratch work.
        // Never speculate an access past an invalid subscript. The original
        // scalar loop handles *all* such inputs, including partial writes.
        self.load_var_to_reg(&plan.index, Reg::Rcx);
        self.load_var_to_reg(&plan.array, Reg::R11);
        let mut slow = Vec::new();
        if let Some(limit) = &plan.end {
            self.load_var_to_reg(limit, Reg::Rdx);
        } else {
            self.emit_mem_base_disp0(0x8b, Reg::Rdx, Reg::R11, false);
        }
        self.emit_alu_rr(AluOp::Cmp, Reg::Rcx, Reg::Rdx, false);
        let done = self.emit_jcc32(0x8d); // jge, including zero-trip negative ranges
        self.emit_test_rr(Reg::Rcx, Reg::Rcx, false);
        slow.push(self.emit_jcc32(0x88)); // js
        if plan.end.is_some() {
            self.emit_mem_base_disp0(0x3b, Reg::Rdx, Reg::R11, false);
            slow.push(self.emit_jcc32(0x87)); // ja
        }
        // 0 <= i < limit <= len. Round the remaining count down to a
        // multiple of the stride, avoiding i + stride overflow near INT_MAX.
        let stride = if plan.reduction.is_some() { 16 } else { 4 };
        self.emit_alu_rr(AluOp::Sub, Reg::Rdx, Reg::Rcx, false);
        self.emit_alu_r_imm(AluOp::And, Reg::Rdx, -stride, false);
        slow.push(self.emit_jcc32(0x84)); // jz
        self.emit_alu_rr(AluOp::Add, Reg::Rdx, Reg::Rcx, false);
        self.emit_mov_rr(Reg::Rcx, Reg::Rcx, false); // zero-extend for addressing
        for (i, (_, value)) in plan.steps.iter().enumerate() {
            self.load_var_to_reg(value, Reg::Rax);
            self.xmm_splat(4 + i as u8, Reg::Rax);
        }
        if let Some((op, acc)) = &plan.reduction {
            self.vector_reduce(&plan.steps, *op, acc);
        } else {
            self.vector_map(&plan.input, &plan.steps);
        }
        self.store_reg_to_var(&plan.index, Reg::Rcx);

        for patch in slow {
            self.patch_rel32(patch, self.buf.len());
        }
        self.encode_normal_while_loop(cond, body)?;
        self.patch_rel32(done, self.buf.len());
        Ok(true)
    }
}
