//! Pure three-way merge shared by the desktop CLI and the offline Wasm worker.
//! No file access or database connection is needed to preview a merge.
use crate::compiler::{
    CompileError, EnumDecl, Expr, Function, ModuleAst, Stmt, canonical_enum, canonical_expr,
    canonical_function, canonical_stmt, json_quote, parse,
};
use std::collections::{BTreeSet, HashMap, HashSet};
type Result<T> = std::result::Result<T, CompileError>;

// Parsing alone permits duplicate names. Reject those before indexing, since
// collecting a map directly would silently discard the first definition.
fn definitions<'a, T>(
    side: &str,
    kind: &str,
    items: &'a [T],
    name_of: impl Fn(&T) -> &str,
) -> Result<HashMap<&'a str, &'a T>> {
    let mut out = HashMap::with_capacity(items.len());
    for item in items {
        let name = name_of(item);
        if out.insert(name, item).is_some() {
            return Err(CompileError(format!("{side}: duplicate {kind} {name}")));
        }
    }
    Ok(out)
}

fn merge_imports(base: &ModuleAst, ours: &ModuleAst, theirs: &ModuleAst) -> Vec<String> {
    let base_imports = base.imports.iter().cloned().collect::<HashSet<_>>();
    let ours_imports = ours.imports.iter().cloned().collect::<HashSet<_>>();
    let theirs_imports = theirs.imports.iter().cloned().collect::<HashSet<_>>();
    let mut names = HashSet::new();
    names.extend(base_imports.iter().cloned());
    names.extend(ours_imports.iter().cloned());
    names.extend(theirs_imports.iter().cloned());
    let mut names = names.into_iter().collect::<Vec<_>>();
    names.sort();
    names
        .into_iter()
        .filter(|name| {
            let in_base = base_imports.contains(name);
            let in_ours = ours_imports.contains(name);
            let in_theirs = theirs_imports.contains(name);
            if in_ours == in_theirs {
                in_ours
            } else if in_base == in_theirs {
                in_ours
            } else {
                in_theirs
            }
        })
        .collect()
}

// Rust's Debug escapes for controls such as ESC aren't valid Heme escapes.
fn quote_literal(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn pretty_expr(expr: &Expr) -> String {
    if let Some(name) = crate::compiler::tasks::joined(expr) {
        return format!("await {name}");
    }
    match expr {
        // High-bit patterns are single tokens, including the signed minima.
        // Decimal negatives would become a unary expression when re-parsed.
        Expr::IntLit(v) if *v < 0 => format!("0x{v:08x}"),
        Expr::I64Lit(v) if *v < 0 => format!("0x{v:016x}i64"),
        Expr::IntLit(v) => v.to_string(),
        Expr::I64Lit(v) => format!("{v}i64"),
        Expr::F32Lit(bits) => format!("{:?}f32", f32::from_bits(*bits)),
        Expr::F64Lit(bits) => format!("{:?}", f64::from_bits(*bits)),
        Expr::BoolLit(v) => v.to_string(),
        Expr::StringLit(v) => quote_literal(v),
        Expr::Var(name) => name.clone(),
        Expr::Unary(op, inner) => format!("({op}{})", pretty_expr(inner)),
        Expr::Binary(op, left, right) => {
            format!("({} {op} {})", pretty_expr(left), pretty_expr(right))
        }
        Expr::Call(name, args) => format!(
            "{}({})",
            name,
            args.iter().map(pretty_expr).collect::<Vec<_>>().join(", ")
        ),
        Expr::If(cond, then_block, else_block) => format!(
            "if {} {{ {} }} else {{ {} }}",
            pretty_expr(cond),
            pretty_block(then_block),
            pretty_block(else_block)
        ),
        Expr::ArrayLit(items) => format!(
            "[{}]",
            items.iter().map(pretty_expr).collect::<Vec<_>>().join(", ")
        ),
        Expr::Index(array, index) => format!("{}[{}]", pretty_expr(array), pretty_expr(index)),
        Expr::TupleIndex(tuple, field) => format!("{}.{field}", pretty_expr(tuple)),
        Expr::RecordLit(fields) => format!(
            "{{ {} }}",
            fields
                .iter()
                .map(|(name, value)| format!("{name}: {}", pretty_expr(value)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Expr::Field(record, field) => format!("{}.{field}", pretty_expr(record)),
        Expr::EnumConstruct {
            enum_name,
            variant,
            payload,
        } => {
            if let Some(payload) = payload {
                format!("{enum_name}::{variant}({})", pretty_expr(payload))
            } else {
                format!("{enum_name}::{variant}")
            }
        }
        Expr::Match(scrutinee, arms) => format!(
            "match {} {{ {} }}",
            pretty_expr(scrutinee),
            arms.iter()
                .map(|arm| format!(
                    "{}::{}{} => {{ {} }}",
                    arm.enum_name,
                    arm.variant,
                    arm.binding
                        .as_ref()
                        .map(|name| format!("({name})"))
                        .unwrap_or_default(),
                    pretty_block(&arm.body)
                ))
                .collect::<Vec<_>>()
                .join(" ")
        ),
        Expr::Borrow { target, mutable } => {
            if *mutable {
                format!("(&mut {})", pretty_expr(target))
            } else {
                format!("(&{})", pretty_expr(target))
            }
        }
        Expr::ParMap {
            var,
            start,
            end,
            body,
        } => {
            if var.starts_with(crate::compiler::tasks::TASK) {
                return format!("async {{ {} }}", pretty_block(body));
            }
            if var == crate::compiler::tasks::GROUP
                && let Expr::IntLit(n) = **end {
                fn leaves(body: &[Stmt], n: i32, out: &mut Vec<String>) {
                    if n > 1 && let [Stmt::FinalExpr(Expr::If(_, left, right))] = body {
                        leaves(left,n / 2,out);
                        leaves(right,n - n / 2,out);
                    } else {
                        out.push(format!("async {{ {} }}", pretty_block(body)));
                    }
                }
                let mut jobs = Vec::new();
                leaves(body,n,&mut jobs);
                return format!("await [{}]",jobs.join(", "));
            }
            format!(
                "par_map {var} in {}..{} {{ {} }}",
                pretty_expr(start),
                pretty_expr(end),
                pretty_block(body)
            )
        }
    }
}

// A semantic merge sometimes has to print a function from its lowered AST.
// Reconstitute for loops so internal identifiers never escape into source.
fn pretty_for(scope: &[Stmt]) -> Option<String> {
    use crate::compiler::{FOR_INDEX, FOR_ITEMS, FOR_LIMIT};
    let [
        prefix @ ..,
        Stmt::Let {
            name: counter,
            expr: first,
            ..
        },
        Stmt::Let {
            name: limit,
            expr: end,
            ..
        },
        Stmt::While { body, .. },
    ] = scope
    else {
        return None;
    };
    if counter != FOR_INDEX || limit != FOR_LIMIT {
        return None;
    }
    let [
        Stmt::Let { name, .. },
        Stmt::Assign { name: step, .. },
        rest @ ..,
    ] = body.as_slice()
    else {
        return None;
    };
    if step != FOR_INDEX {
        return None;
    }
    let source = match prefix {
        [] => format!("{}..{}", pretty_expr(first), pretty_expr(end)),
        [Stmt::Let { name, expr, .. }] if name == FOR_ITEMS => pretty_expr(expr),
        _ => return None,
    };
    Some(format!(
        "for {name} in {source} {{ {} }}",
        pretty_block(rest)
    ))
}

fn pretty_stmt(stmt: &Stmt) -> String {
    if let Stmt::ExprStmt(Expr::If(_, scope, _)) = stmt {
        if let Some(source) = pretty_for(scope) {
            return source;
        }
    }
    match stmt {
        Stmt::Let {
            name,
            typ,
            expr,
            mutable,
        } => {
            let mut out = String::from("let ");
            if *mutable {
                out.push_str("mut ");
            }
            out.push_str(name.strip_prefix(crate::compiler::tasks::TASK).unwrap_or(name));
            if let Some(typ) = typ {
                out.push_str(": ");
                out.push_str(&typ.canonical_name());
            }
            out.push_str(" = ");
            out.push_str(&pretty_expr(expr));
            out.push(';');
            out
        }
        Stmt::Assign { name, expr } => format!("{name} = {};", pretty_expr(expr)),
        Stmt::Return(expr) => format!("return {};", pretty_expr(expr)),
        Stmt::ExprStmt(expr) => format!("{};", pretty_expr(expr)),
        Stmt::FinalExpr(expr) => pretty_expr(expr),
        Stmt::While { cond, body } => {
            format!("while {} {{ {} }}", pretty_expr(cond), pretty_block(body))
        }
        Stmt::IndexAssign { array, index, expr } => format!(
            "{}[{}] = {};",
            pretty_expr(array),
            pretty_expr(index),
            pretty_expr(expr)
        ),
        Stmt::Break => "break;".into(),
        Stmt::Continue => "continue;".into(),
    }
}

fn pretty_block(block: &[Stmt]) -> String {
    block.iter().map(pretty_stmt).collect::<Vec<_>>().join(" ")
}

fn pretty_function(f: &Function) -> String {
    let params = f
        .params
        .iter()
        .map(|p| format!("{}: {}", p.name, p.typ.canonical_name()))
        .collect::<Vec<_>>()
        .join(", ");
    let effects = if f.effects.is_empty() {
        String::new()
    } else {
        format!(" with {}", f.effects.join(", "))
    };
    format!(
        "fn {}({}) -> {}{} {{ {} }}",
        f.name,
        params,
        f.return_type.canonical_name(),
        effects,
        pretty_block(&f.body)
    )
}

fn pretty_enum(declaration: &EnumDecl) -> String {
    let variants = declaration
        .variants
        .iter()
        .map(|variant| {
            if let Some(payload) = &variant.payload {
                format!("{}({})", variant.name, payload.canonical_name())
            } else {
                variant.name.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("enum {} {{ {} }}", declaration.name, variants)
}

fn variants_match(
    base: &crate::compiler::VariantDecl,
    candidate: &crate::compiler::VariantDecl,
) -> bool {
    base.name == candidate.name && base.payload == candidate.payload
}

fn merge_enum_declaration(base: &EnumDecl, ours: &EnumDecl, theirs: &EnumDecl) -> Option<EnumDecl> {
    if ours.variants.len() < base.variants.len() || theirs.variants.len() < base.variants.len() {
        return None;
    }
    for index in 0..base.variants.len() {
        if !variants_match(&base.variants[index], &ours.variants[index])
            || !variants_match(&base.variants[index], &theirs.variants[index])
        {
            return None;
        }
    }
    let mut merged = base.clone();
    for addition in ours.variants[base.variants.len()..]
        .iter()
        .chain(theirs.variants[base.variants.len()..].iter())
    {
        if let Some(existing) = merged
            .variants
            .iter()
            .find(|variant| variant.name == addition.name)
        {
            if !variants_match(existing, addition) {
                return None;
            }
        } else {
            merged.variants.push(addition.clone());
        }
    }
    Some(merged)
}

fn same_signature(base: &Function, candidate: &Function) -> bool {
    base.name == candidate.name
        && base.params.len() == candidate.params.len()
        && base
            .params
            .iter()
            .zip(&candidate.params)
            .all(|(a, b)| a.name == b.name && a.typ == b.typ)
        && base.return_type == candidate.return_type
        && base.effects == candidate.effects
}

fn merge_expr(base: &Expr, ours: &Expr, theirs: &Expr) -> Option<Expr> {
    let bh = canonical_expr(base);
    let oh = canonical_expr(ours);
    let th = canonical_expr(theirs);
    if oh == th {
        return Some(ours.clone());
    }
    if bh == oh {
        return Some(theirs.clone());
    }
    if bh == th {
        return Some(ours.clone());
    }
    match (base, ours, theirs) {
        (Expr::Unary(bop, b), Expr::Unary(oop, o), Expr::Unary(top, t))
            if bop == oop && bop == top =>
        {
            merge_expr(b, o, t).map(|inner| Expr::Unary(oop.clone(), Box::new(inner)))
        }
        (
            Expr::Borrow {
                target: b,
                mutable: bm,
            },
            Expr::Borrow {
                target: o,
                mutable: om,
            },
            Expr::Borrow {
                target: t,
                mutable: tm,
            },
        ) if bm == om && bm == tm => merge_expr(b, o, t).map(|target| Expr::Borrow {
            target: Box::new(target),
            mutable: *om,
        }),
        (Expr::Binary(bop, bl, br), Expr::Binary(oop, ol, or), Expr::Binary(top, tl, tr))
            if bop == oop && bop == top =>
        {
            let left = merge_expr(bl, ol, tl)?;
            let right = merge_expr(br, or, tr)?;
            Some(Expr::Binary(oop.clone(), Box::new(left), Box::new(right)))
        }
        (Expr::Call(bname, bargs), Expr::Call(oname, oargs), Expr::Call(tname, targs))
            if bname == oname
                && bname == tname
                && bargs.len() == oargs.len()
                && bargs.len() == targs.len() =>
        {
            let mut args = Vec::new();
            for ((b, o), t) in bargs.iter().zip(oargs).zip(targs) {
                args.push(merge_expr(b, o, t)?);
            }
            Some(Expr::Call(oname.clone(), args))
        }
        (Expr::If(bc, bt, be), Expr::If(oc, ot, oe), Expr::If(tc, tt, te)) => {
            let cond = merge_expr(bc, oc, tc)?;
            let then_block = merge_block(bt, ot, tt)?;
            let else_block = merge_block(be, oe, te)?;
            Some(Expr::If(Box::new(cond), then_block, else_block))
        }
        (
            Expr::ParMap {
                var: bv,
                start: bs,
                end: be,
                body: bb,
            },
            Expr::ParMap {
                var: ov,
                start: os,
                end: oe,
                body: ob,
            },
            Expr::ParMap {
                var: tv,
                start: ts,
                end: te,
                body: tb,
            },
        ) if bv == ov && bv == tv => {
            let start = merge_expr(bs, os, ts)?;
            let end = merge_expr(be, oe, te)?;
            let body = merge_block(bb, ob, tb)?;
            Some(Expr::ParMap {
                var: ov.clone(),
                start: Box::new(start),
                end: Box::new(end),
                body,
            })
        }
        (Expr::ArrayLit(bitems), Expr::ArrayLit(oitems), Expr::ArrayLit(titems))
            if bitems.len() == oitems.len() && bitems.len() == titems.len() =>
        {
            let mut items = Vec::new();
            for ((b, o), t) in bitems.iter().zip(oitems).zip(titems) {
                items.push(merge_expr(b, o, t)?);
            }
            Some(Expr::ArrayLit(items))
        }
        (Expr::Index(barray, bindex), Expr::Index(oarray, oindex), Expr::Index(tarray, tindex)) => {
            let array = merge_expr(barray, oarray, tarray)?;
            let index = merge_expr(bindex, oindex, tindex)?;
            Some(Expr::Index(Box::new(array), Box::new(index)))
        }
        (
            Expr::TupleIndex(btuple, bfield),
            Expr::TupleIndex(otuple, ofield),
            Expr::TupleIndex(ttuple, tfield),
        ) if bfield == ofield && bfield == tfield => merge_expr(btuple, otuple, ttuple)
            .map(|tuple| Expr::TupleIndex(Box::new(tuple), *ofield)),
        (
            Expr::Field(brecord, bfield),
            Expr::Field(orecord, ofield),
            Expr::Field(trecord, tfield),
        ) if bfield == ofield && bfield == tfield => merge_expr(brecord, orecord, trecord)
            .map(|record| Expr::Field(Box::new(record), ofield.clone())),
        (Expr::RecordLit(bfields), Expr::RecordLit(ofields), Expr::RecordLit(tfields))
            if bfields.len() == ofields.len() && bfields.len() == tfields.len() =>
        {
            let mut fields = Vec::new();
            for ((b, o), t) in bfields.iter().zip(ofields).zip(tfields) {
                if b.0 != o.0 || b.0 != t.0 {
                    return None;
                }
                fields.push((o.0.clone(), merge_expr(&b.1, &o.1, &t.1)?));
            }
            Some(Expr::RecordLit(fields))
        }
        (
            Expr::EnumConstruct {
                enum_name: benum,
                variant: bvariant,
                payload: bpayload,
            },
            Expr::EnumConstruct {
                enum_name: oenum,
                variant: ovariant,
                payload: opayload,
            },
            Expr::EnumConstruct {
                enum_name: tenum,
                variant: tvariant,
                payload: tpayload,
            },
        ) if benum == oenum && benum == tenum && bvariant == ovariant && bvariant == tvariant => {
            let payload = match (bpayload, opayload, tpayload) {
                (Some(b), Some(o), Some(t)) => Some(Box::new(merge_expr(b, o, t)?)),
                (None, None, None) => None,
                _ => return None,
            };
            Some(Expr::EnumConstruct {
                enum_name: oenum.clone(),
                variant: ovariant.clone(),
                payload,
            })
        }
        _ => None,
    }
}

fn merge_statement(base: &Stmt, ours: &Stmt, theirs: &Stmt) -> Option<Stmt> {
    let bh = canonical_stmt(base);
    let oh = canonical_stmt(ours);
    let th = canonical_stmt(theirs);
    if oh == th {
        return Some(ours.clone());
    }
    if bh == oh {
        return Some(theirs.clone());
    }
    if bh == th {
        return Some(ours.clone());
    }
    match (base, ours, theirs) {
        (
            Stmt::Let {
                name: bn,
                typ: bt,
                expr: be,
                mutable: bm,
            },
            Stmt::Let {
                name: on,
                typ: ot,
                expr: oe,
                mutable: om,
            },
            Stmt::Let {
                name: tn,
                typ: tt,
                expr: te,
                mutable: tm,
            },
        ) if bn == on && bn == tn && bt == ot && bt == tt && bm == om && bm == tm => {
            merge_expr(be, oe, te).map(|expr| Stmt::Let {
                name: on.clone(),
                typ: ot.clone(),
                expr,
                mutable: *om,
            })
        }
        (
            Stmt::Assign { name: bn, expr: be },
            Stmt::Assign { name: on, expr: oe },
            Stmt::Assign { name: tn, expr: te },
        ) if bn == on && bn == tn => merge_expr(be, oe, te).map(|expr| Stmt::Assign {
            name: on.clone(),
            expr,
        }),
        (Stmt::Return(be), Stmt::Return(oe), Stmt::Return(te)) => {
            merge_expr(be, oe, te).map(Stmt::Return)
        }
        (Stmt::ExprStmt(be), Stmt::ExprStmt(oe), Stmt::ExprStmt(te)) => {
            merge_expr(be, oe, te).map(Stmt::ExprStmt)
        }
        (Stmt::FinalExpr(be), Stmt::FinalExpr(oe), Stmt::FinalExpr(te)) => {
            merge_expr(be, oe, te).map(Stmt::FinalExpr)
        }
        (
            Stmt::While { cond: bc, body: bb },
            Stmt::While { cond: oc, body: ob },
            Stmt::While { cond: tc, body: tb },
        ) => {
            let cond = merge_expr(bc, oc, tc)?;
            let body = merge_block(bb, ob, tb)?;
            Some(Stmt::While { cond, body })
        }
        _ => None,
    }
}

fn statements_equal(left: &Stmt, right: &Stmt) -> bool {
    canonical_stmt(left) == canonical_stmt(right)
}

fn pure_insertion_merge(base: &[Stmt], ours: &[Stmt], theirs: &[Stmt]) -> Option<Vec<Stmt>> {
    fn base_positions(base: &[Stmt], branch: &[Stmt]) -> Option<Vec<usize>> {
        let mut positions = Vec::new();
        let mut cursor = 0usize;
        for base_stmt in base {
            let mut found = None;
            while cursor < branch.len() {
                if statements_equal(base_stmt, &branch[cursor]) {
                    found = Some(cursor);
                    cursor += 1;
                    break;
                }
                cursor += 1;
            }
            positions.push(found?);
        }
        Some(positions)
    }

    let ours_positions = base_positions(base, ours)?;
    let theirs_positions = base_positions(base, theirs)?;
    let mut out = Vec::new();

    for gap in 0..=base.len() {
        let ours_start = if gap == 0 {
            0
        } else {
            ours_positions[gap - 1] + 1
        };
        let ours_end = if gap == base.len() {
            ours.len()
        } else {
            ours_positions[gap]
        };
        let theirs_start = if gap == 0 {
            0
        } else {
            theirs_positions[gap - 1] + 1
        };
        let theirs_end = if gap == base.len() {
            theirs.len()
        } else {
            theirs_positions[gap]
        };
        let ours_inserted = &ours[ours_start..ours_end];
        let theirs_inserted = &theirs[theirs_start..theirs_end];

        if ours_inserted.is_empty() {
            out.extend_from_slice(theirs_inserted);
        } else if theirs_inserted.is_empty() {
            out.extend_from_slice(ours_inserted);
        } else if ours_inserted.len() == theirs_inserted.len()
            && ours_inserted
                .iter()
                .zip(theirs_inserted)
                .all(|(left, right)| statements_equal(left, right))
        {
            out.extend_from_slice(ours_inserted);
        } else {
            return None;
        }

        if gap < base.len() {
            out.push(base[gap].clone());
        }
    }
    Some(out)
}

fn canonical_stmt_slice(block: &[Stmt]) -> String {
    format!(
        "[{}]",
        block
            .iter()
            .map(canonical_stmt)
            .collect::<Vec<_>>()
            .join(",")
    )
}

fn merge_block(base: &[Stmt], ours: &[Stmt], theirs: &[Stmt]) -> Option<Vec<Stmt>> {
    if canonical_stmt_slice(ours) == canonical_stmt_slice(theirs) {
        return Some(ours.to_vec());
    }
    if canonical_stmt_slice(base) == canonical_stmt_slice(ours) {
        return Some(theirs.to_vec());
    }
    if canonical_stmt_slice(base) == canonical_stmt_slice(theirs) {
        return Some(ours.to_vec());
    }
    if base.len() == ours.len() && base.len() == theirs.len() {
        let mut out = Vec::new();
        for ((b, o), t) in base.iter().zip(ours).zip(theirs) {
            out.push(merge_statement(b, o, t)?);
        }
        return Some(out);
    }
    pure_insertion_merge(base, ours, theirs)
}

fn merge_function_body(base: &Function, ours: &Function, theirs: &Function) -> Option<Function> {
    if !same_signature(base, ours) || !same_signature(base, theirs) {
        return None;
    }
    let mut merged = ours.clone();
    merged.body = merge_block(&base.body, &ours.body, &theirs.body)?;
    Some(merged)
}

pub fn merge_sources(
    base_source: &str,
    ours_source: &str,
    theirs_source: &str,
) -> Result<(String, Vec<String>)> {
    let parse_input =
        |side: &str, src: &str| parse(src).map_err(|e| CompileError(format!("{side}: {e}")));
    let base = parse_input("base", base_source)?;
    let ours = parse_input("ours", ours_source)?;
    let theirs = parse_input("theirs", theirs_source)?;
    if !base.foreigns.is_empty() || !ours.foreigns.is_empty() || !theirs.foreigns.is_empty() {
        return Err(CompileError(
            "semantic merge does not yet support modules containing foreign declarations"
                .to_string(),
        ));
    }
    let base_map = definitions("base", "function", &base.functions, |f| &f.name)?;
    let ours_map = definitions("ours", "function", &ours.functions, |f| &f.name)?;
    let theirs_map = definitions("theirs", "function", &theirs.functions, |f| &f.name)?;
    let base_enums = definitions("base", "enum", &base.enums, |e| &e.name)?;
    let ours_enums = definitions("ours", "enum", &ours.enums, |e| &e.name)?;
    let theirs_enums = definitions("theirs", "enum", &theirs.enums, |e| &e.name)?;

    let mut pieces = Vec::new();
    for import in merge_imports(&base, &ours, &theirs) {
        pieces.push(format!("import {};", quote_literal(&import)));
    }

    let mut conflicts = Vec::new();
    let ba = definitions("base", "type alias", &base.aliases, |a| &a.name)?;
    let oa = definitions("ours", "type alias", &ours.aliases, |a| &a.name)?;
    let ta = definitions("theirs", "type alias", &theirs.aliases, |a| &a.name)?;
    let names = ba
        .keys()
        .chain(oa.keys())
        .chain(ta.keys())
        .copied()
        .collect::<BTreeSet<_>>();
    for name in names {
        let [b, o, t] = [&ba, &oa, &ta].map(|map| map.get(name).map(|a| (a.public, &a.typ)));
        let winner = if o == t || b == t {
            o
        } else if b == o {
            t
        } else {
            conflicts.push(name.to_owned());
            None
        };
        if let Some((public, typ)) = winner {
            let visibility = if public { "pub " } else { "" };
            pieces.push(format!(
                "{visibility}type {name} = {};",
                typ.canonical_name()
            ));
        }
    }

    let enum_names = base_enums
        .keys()
        .chain(ours_enums.keys())
        .chain(theirs_enums.keys())
        .copied()
        .collect::<BTreeSet<_>>();
    for name in enum_names {
        let [b, o, t] = [&base_enums, &ours_enums, &theirs_enums].map(|map| map.get(name).copied());
        let bh = b.map(canonical_enum);
        let oh = o.map(canonical_enum);
        let th = t.map(canonical_enum);
        let winner: Option<(&EnumDecl, &str)> = if oh == th {
            o.map(|declaration| (declaration, ours_source))
                .or_else(|| t.map(|declaration| (declaration, theirs_source)))
        } else if bh == oh {
            t.map(|declaration| (declaration, theirs_source))
        } else if bh == th {
            o.map(|declaration| (declaration, ours_source))
        } else {
            match (b, o, t) {
                (Some(base_enum), Some(ours_enum), Some(theirs_enum)) => {
                    if let Some(merged_enum) =
                        merge_enum_declaration(base_enum, ours_enum, theirs_enum)
                    {
                        pieces.push(pretty_enum(&merged_enum));
                    } else {
                        conflicts.push(format!("enum {name}"));
                    }
                }
                _ => conflicts.push(format!("enum {name}")),
            }
            None
        };
        if let Some((declaration, src)) = winner {
            pieces.push(src[declaration.start..declaration.end].trim().to_string());
        }
    }

    let names = base_map
        .keys()
        .chain(ours_map.keys())
        .chain(theirs_map.keys())
        .copied()
        .collect::<BTreeSet<_>>();

    for name in names {
        let [b, o, t] = [&base_map, &ours_map, &theirs_map].map(|map| map.get(name).copied());
        let bh = b.map(canonical_function);
        let oh = o.map(canonical_function);
        let th = t.map(canonical_function);
        let winner: Option<(&Function, &str)> = if oh == th {
            o.map(|f| (f, ours_source))
                .or_else(|| t.map(|f| (f, theirs_source)))
        } else if bh == oh {
            t.map(|f| (f, theirs_source))
        } else if bh == th {
            o.map(|f| (f, ours_source))
        } else {
            match (b, o, t) {
                (Some(base_fn), Some(ours_fn), Some(theirs_fn)) => {
                    if let Some(merged_fn) = merge_function_body(base_fn, ours_fn, theirs_fn) {
                        pieces.push(pretty_function(&merged_fn));
                    } else {
                        conflicts.push(name.to_owned());
                    }
                }
                _ => conflicts.push(name.to_owned()),
            }
            None
        };
        if let Some((f, src)) = winner {
            pieces.push(src[f.start..f.end].trim().to_string());
        }
    }
    let merged = if pieces.is_empty() {
        String::new()
    } else {
        pieces.join("\n\n") + "\n"
    };
    Ok((merged, conflicts))
}

/// Serialize a preview without exposing incomplete source on a conflict.
/// The command-line tool and browser consume this exact response.
pub fn merge_json(result: &Result<(String, Vec<String>)>) -> String {
    let (ok, source, conflicts, error) = match result {
        Ok((src, conflicts)) if conflicts.is_empty() => {
            (true, json_quote(src), String::new(), "null".to_owned())
        }
        Ok((_, conflicts)) => (
            false,
            "null".to_owned(),
            conflicts
                .iter()
                .map(|name| json_quote(name))
                .collect::<Vec<_>>()
                .join(","),
            "null".to_owned(),
        ),
        Err(err) => (false, "null".to_owned(), String::new(), json_quote(&err.0)),
    };
    format!(r#"{{"ok":{ok},"source":{source},"conflicts":[{conflicts}],"error":{error}}}"#)
}
