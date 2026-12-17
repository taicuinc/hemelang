//! Vectorize independent unit-stride float stores inside a versioned loop.
//! Every access must already be covered by the preheader range proof. Check
//! for shared backing storage when offsets differ, otherwise one iteration
//! might depend on a value just written by another. No FP reassociation or
//! contraction is allowed. The original loop executes the tail or fallback.
use super::{FunctionCompiler, Result, array_element_type, llvm_type};
use crate::compiler::{Expr, Stmt, Type, canonical_expr};

struct Lanes {
    width: usize,
    scalar: &'static str,
    vector: String,
    align: usize,
}

impl Lanes {
    fn new(ty: &Type) -> Option<Self> {
        let align = match ty {
            Type::F32 => 4,
            Type::F64 => 8,
            _ => return None,
        };
        // One cache line per batch lets LLVM schedule independent loads and
        // arithmetic across four NEON or SSE registers, or two AVX registers.
        let width = 64 / align;
        let scalar = llvm_type(ty).ok()?;
        Some(Self {
            width,
            scalar,
            vector: format!("<{width} x {scalar}>"),
            align,
        })
    }
}

fn instruction(op: &str) -> Option<&'static str> {
    match op {
        "+" => Some("fadd"),
        "-" => Some("fsub"),
        "*" => Some("fmul"),
        "/" => Some("fdiv"),
        _ => None,
    }
}

impl FunctionCompiler<'_> {
    fn vectorizable<'e>(
        &self,
        e: &'e Expr,
        ty: &Type,
        reads: &mut Vec<(&'e Expr, &'e Expr)>,
    ) -> bool {
        match e {
            Expr::Var(name) => self.lookup(name).is_ok_and(|b| b.typ == *ty),
            Expr::F32Lit(_) | Expr::F64Lit(_) => true,
            Expr::Unary(op, value) => op == "-" && self.vectorizable(value, ty, reads),
            Expr::Binary(op, left, right) => {
                instruction(op).is_some()
                    && self.vectorizable(left, ty, reads)
                    && self.vectorizable(right, ty, reads)
            }
            Expr::Index(array, index)
                if self
                    .proven_index_exprs
                    .contains(&std::ptr::from_ref(e).addr()) =>
            {
                reads.push((array, index));
                true
            }
            _ => false,
        }
    }

    fn vector_address(&mut self, base: &str, offset: &str, lanes: &Lanes) -> String {
        let p = self.fresh_temp();
        let cast = self.fresh_temp();
        let t = lanes.scalar;
        self.emit(format!(
            "{p} = getelementptr inbounds {t}, {t}* {base}, i64 {offset}"
        ));
        self.emit(format!("{cast} = bitcast {t}* {p} to {}*", lanes.vector));
        cast
    }

    fn vector_start(&mut self, array: &Expr, index: &Expr, lanes: &Lanes) -> Result<String> {
        let a = self.compile_expr(array)?.0;
        let i = self.compile_expr(index)?.0;
        let wide = self.fresh_temp();
        self.emit(format!("{wide} = zext i32 {i} to i64"));
        Ok(self.compile_array_element_ptr(&a, &wide, lanes.scalar))
    }

    fn float_vector(
        &mut self,
        e: &Expr,
        offset: &str,
        inputs: &mut std::slice::Iter<'_, String>,
        lanes: &Lanes,
    ) -> Result<String> {
        let value = self.fresh_temp();
        let v = &lanes.vector;
        match e {
            Expr::Index(..) => {
                let ptr = self.vector_address(inputs.next().unwrap(), offset, lanes);
                self.emit(format!(
                    "{value} = load {v}, {v}* {ptr}, align {}",
                    lanes.align
                ));
            }
            Expr::Binary(op, a, b) => {
                let left = self.float_vector(a, offset, inputs, lanes)?;
                let right = self.float_vector(b, offset, inputs, lanes)?;
                self.emit(format!(
                    "{value} = {} {v} {left}, {right}",
                    instruction(op).unwrap()
                ));
            }
            Expr::Unary(_, x) => {
                let inner = self.float_vector(x, offset, inputs, lanes)?;
                self.emit(format!("{value} = fneg {v} {inner}"));
            }
            _ => {
                let x = self.compile_expr(e)?.0;
                let first = self.fresh_temp();
                self.emit(format!(
                    "{first} = insertelement {v} poison, {} {x}, i32 0",
                    lanes.scalar
                ));
                self.emit(format!(
                    "{value} = shufflevector {v} {first}, {v} poison, <{} x i32> zeroinitializer",
                    lanes.width
                ));
            }
        }
        Ok(value)
    }

    pub(super) fn float_prefix(
        &mut self,
        cond: &Expr,
        body: &[Stmt],
        lo: &str,
        end: &str,
        counter: &str,
    ) -> Result<()> {
        let [
            store @ Stmt::IndexAssign { array, index, expr },
            Stmt::Assign { name, .. },
        ] = body
        else {
            return Ok(());
        };
        // Requiring the exact strict comparison excludes extra early-exit
        // conjuncts and an inclusive i32::MAX bound with a wrapping counter.
        if !matches!(cond,Expr::Binary(op,iv,_) if op=="<" && matches!(&**iv,Expr::Var(n) if n==name))
            || !self
                .proven_index_stmts
                .contains(&std::ptr::from_ref(store).addr())
        {
            return Ok(());
        }
        let Some(ty) = array_element_type(&self.infer_expr(array)?) else {
            return Ok(());
        };
        let Some(lanes) = Lanes::new(&ty) else {
            return Ok(());
        };
        let mut reads = vec![];
        if !self.vectorizable(expr, &ty, &mut reads) || reads.is_empty() {
            return Ok(());
        }
        let width = lanes.width;
        let pre = self.fresh_label("simd.pre");
        let body_label = self.fresh_label("simd.body");
        let done = self.fresh_label("simd.done");
        let tail = self.fresh_label("simd.tail");
        let count = self.fresh_temp();
        let mut safe = self.fresh_temp();
        self.emit(format!("{count} = sub i64 {end}, {lo}"));
        self.emit(format!("{safe} = icmp sge i64 {count}, {width}"));
        let target = self.compile_expr(array)?.0;
        let key = canonical_expr(index);
        for (src, at) in &reads {
            // Reads at the exact destination index have no cross-lane
            // dependency, even through an alias.
            if canonical_expr(at) == key {
                continue;
            }
            let input = self.compile_expr(src)?.0;
            let distinct = self.fresh_temp();
            let all = self.fresh_temp();
            self.emit(format!("{distinct} = icmp ne i8* {input}, {target}"));
            self.emit(format!("{all} = and i1 {safe}, {distinct}"));
            safe = all;
        }
        self.emit(format!("br i1 {safe}, label %{pre}, label %{tail}"));
        self.emit_label(&pre);
        let dest = self.vector_start(array, index, &lanes)?;
        let mut bases = Vec::with_capacity(reads.len());
        for (src, at) in reads {
            bases.push(self.vector_start(src, at, &lanes)?);
        }
        // Simd.equivalent uses this exact partition. LLVM folds both
        // operations into a mask for these power-of-two widths.
        let groups = self.fresh_temp();
        let full = self.fresh_temp();
        self.emit(format!("{groups} = udiv i64 {count}, {width}"));
        self.emit(format!("{full} = mul nuw nsw i64 {groups}, {width}"));
        self.emit(format!("br label %{body_label}"));
        self.emit_label(&body_label);
        let offset = self.fresh_temp();
        let next = self.fresh_temp();
        self.emit(format!(
            "{offset} = phi i64 [ 0, %{pre} ], [ {next}, %{body_label} ]"
        ));
        let data = self.float_vector(expr, &offset, &mut bases.iter(), &lanes)?;
        let out = self.vector_address(&dest, &offset, &lanes);
        let v = &lanes.vector;
        self.emit(format!(
            "store {v} {data}, {v}* {out}, align {}",
            lanes.align
        ));
        self.emit(format!("{next} = add nuw nsw i64 {offset}, {width}"));
        let more = self.fresh_temp();
        self.emit(format!("{more} = icmp ult i64 {next}, {full}"));
        self.emit(format!("br i1 {more}, label %{body_label}, label %{done}"));
        self.emit_label(&done);
        let advanced = self.fresh_temp();
        let iv = self.fresh_temp();
        self.emit(format!("{advanced} = add nsw i64 {lo}, {full}"));
        self.emit(format!("{iv} = trunc i64 {advanced} to i32"));
        self.emit(format!("store i32 {iv}, i32* {counter}"));
        self.emit(format!("br label %{tail}"));
        self.emit_label(&tail);
        Ok(())
    }
}
