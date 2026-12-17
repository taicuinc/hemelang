//! Vector lowering of a wrapping i32 polynomial over bytes or i32 elements.
use super::{FunctionCompiler, Result};
use crate::compiler::{Block, Expr, Stmt, Type, affine::Batch};

impl FunctionCompiler<'_> {
    // The existing eight-step unroll is cheap for small, constant-coefficient
    // recurrences. Use it below 64 iterations, then switch to binary powering.
    pub(super) fn compile_affine_jump(
        &mut self,
        cond: &Expr,
        body: &Block,
        fast: &Block,
    ) -> Result<()> {
        if let [Stmt::Assign { name, expr }, _] = body.as_slice()
            && super::match_affine_i32_step(expr, name).is_some()
            && let Expr::Binary(_, start, stop) = cond
            && !matches!(&**stop, Expr::Call(..))
        {
            let i = self.compile_expr(start)?.0;
            let limit = self.compile_expr(stop)?.0;
            let count = self.fresh_temp();
            let small = self.fresh_temp();
            let short = self.fresh_label("affine.short");
            let long = self.fresh_label("affine.long");
            let end = self.fresh_label("affine.end");
            self.emit(format!("{count} = sub i32 {limit}, {i}"));
            self.emit(format!("{small} = icmp ult i32 {count}, 64"));
            self.emit(format!("br i1 {small}, label %{short}, label %{long}"));
            self.emit_label(&short);
            self.compile_while_loop(cond, body, true)?;
            self.emit(format!("br label %{end}"));
            self.emit_label(&long);
            self.compile_block(fast)?;
            self.emit(format!("br label %{end}"));
            self.emit_label(&end);
        } else {
            self.compile_block(fast)?;
        }
        Ok(())
    }

    /// Keep 32 independent states across groups. The initial accumulator goes
    /// in the last lane, whose final weight is one. Reduce only once, before
    /// the ordinary loop handles the tail. See Affine.seed and lanes_correct.
    pub(super) fn compile_affine_groups(&mut self, batch: &Batch<'_>) -> Result<()> {
        let pre = self.fresh_label("affine.pre");
        let body = self.fresh_label("affine.body");
        let finish = self.fresh_label("affine.reduce");
        let tail = self.fresh_label("affine.tail");

        let guard = self.compile_expr(&batch.guard())?.0;
        self.emit(format!("br i1 {guard}, label %{pre}, label %{tail}"));
        self.emit_label(&pre);
        let counter = self.lookup(batch.counter)?.ptr;
        let acc = self.lookup(batch.acc)?.ptr;
        let (array, ty) = self.compile_expr(&Expr::Var(batch.array.into()))?;
        let limit = self.compile_expr(batch.limit)?.0;
        let start = self.fresh_temp();
        let last = self.fresh_temp();
        let full = self.fresh_temp();
        let x = self.fresh_temp();
        let seed = self.fresh_temp();
        self.emit(format!("{start} = load i32, i32* {counter}"));
        self.emit(format!("{last} = sub nsw i32 {limit}, 32"));
        self.emit(format!("{full} = icmp sle i32 {start}, {last}"));
        self.emit(format!("{x} = load i32, i32* {acc}"));
        self.emit(format!(
            "{seed} = insertelement <32 x i32> zeroinitializer, i32 {x}, i32 31"
        ));
        self.emit(format!("br i1 {full}, label %{body}, label %{tail}"));

        self.emit_label(&body);
        let i = self.fresh_temp();
        let lanes = self.fresh_temp();
        let next = self.fresh_temp();
        let updated = self.fresh_temp();
        self.emit(format!(
            "{i} = phi i32 [ {start}, %{pre} ], [ {next}, %{body} ]"
        ));
        self.emit(format!(
            "{lanes} = phi <32 x i32> [ {seed}, %{pre} ], [ {updated}, %{body} ]"
        ));

        // The guard and the loop test prove 0 <= i <= limit - 32 and
        // limit <= len(array). Neither load reads the next group or padding.
        let wide = self.compile_proven_index(&i);
        let values = self.fresh_temp();
        if ty == Type::Str {
            let data = self.fresh_temp();
            let ptr = self.fresh_temp();
            let group = self.fresh_temp();
            let bytes = self.fresh_temp();
            self.emit(format!(
                "{data} = getelementptr inbounds i8, i8* {array}, i64 4"
            ));
            self.emit(format!(
                "{ptr} = getelementptr inbounds i8, i8* {data}, i64 {wide}"
            ));
            self.emit(format!("{group} = bitcast i8* {ptr} to <32 x i8>*"));
            self.emit(format!(
                "{bytes} = load <32 x i8>, <32 x i8>* {group}, align 1"
            ));
            self.emit(format!("{values} = zext <32 x i8> {bytes} to <32 x i32>"));
        } else {
            let ptr = self.compile_array_element_ptr(&array, &wide, "i32");
            let group = self.fresh_temp();
            self.emit(format!("{group} = bitcast i32* {ptr} to <32 x i32>*"));
            self.emit(format!(
                "{values} = load <32 x i32>, <32 x i32>* {group}, align 4"
            ));
        }
        let scale = batch.factor.wrapping_pow(32);
        let scale = vec![format!("i32 {scale}"); 32].join(", ");
        let product = self.fresh_temp();
        let more = self.fresh_temp();
        self.emit(format!("{product} = mul <32 x i32> {lanes}, <{scale}>"));
        self.emit(format!("{updated} = add <32 x i32> {product}, {values}"));
        self.emit(format!("{next} = add nsw i32 {i}, 32"));
        self.emit(format!("{more} = icmp sle i32 {next}, {last}"));
        self.emit(format!("br i1 {more}, label %{body}, label %{finish}"));

        self.emit_label(&finish);
        let weights = (0..32)
            .rev()
            .map(|k| format!("i32 {}", batch.factor.wrapping_pow(k)))
            .collect::<Vec<_>>()
            .join(", ");
        let weighted = self.fresh_temp();
        let result = self.fresh_temp();
        self.emit(format!(
            "{weighted} = mul <32 x i32> {updated}, <{weights}>"
        ));
        self.emit(format!(
            "{result} = call i32 @llvm.vector.reduce.add.v32i32(<32 x i32> {weighted})"
        ));
        self.emit(format!("store i32 {result}, i32* {acc}"));
        self.emit(format!("store i32 {next}, i32* {counter}"));
        self.emit(format!("br label %{tail}"));
        self.emit_label(&tail);
        Ok(())
    }
}
