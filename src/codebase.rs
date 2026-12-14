use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};

use crate::compiler::{canonical_enum, canonical_expr, canonical_function, canonical_stmt, parse, CompileError, EnumDecl, Expr, Function, ModuleAst, Stmt, Type};

type Result<T> = std::result::Result<T, CompileError>;

pub fn sha256_text(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64()
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS schema_version(version INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS defs(
  hash TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  kind TEXT NOT NULL,
  source TEXT NOT NULL,
  semantic_hash TEXT NOT NULL,
  effect_hash TEXT NOT NULL DEFAULT '',
  type_signature TEXT NOT NULL,
  created_at REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS defs_name_idx ON defs(name);
CREATE TABLE IF NOT EXISTS def_refs(
  def_hash TEXT NOT NULL,
  ref_name TEXT NOT NULL,
  edge_kind TEXT NOT NULL DEFAULT 'value',
  PRIMARY KEY(def_hash, ref_name, edge_kind)
);
CREATE TABLE IF NOT EXISTS worktrees(
  name TEXT PRIMARY KEY,
  parent TEXT,
  created_at REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS merge_log(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  base_semantic_hash TEXT NOT NULL,
  ours_semantic_hash TEXT NOT NULL,
  theirs_semantic_hash TEXT NOT NULL,
  result_semantic_hash TEXT NOT NULL,
  conflicts_json TEXT NOT NULL,
  created_at REAL NOT NULL
);
"#;

fn ensure_column(conn: &Connection, table: &str, column: &str, definition: &str) -> Result<()> {
    let query = format!("PRAGMA table_info({table})");
    let mut stmt = conn.prepare(&query).map_err(|e| CompileError(e.to_string()))?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(1)).map_err(|e| CompileError(e.to_string()))?;
    let mut found = false;
    for row in rows {
        if row.map_err(|e| CompileError(e.to_string()))? == column {
            found = true;
        }
    }
    if !found {
        conn.execute(&format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"), [])
            .map_err(|e| CompileError(format!("failed to migrate {table}.{column}: {e}")))?;
    }
    Ok(())
}

pub fn connect(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| CompileError(format!("failed to create {}: {e}", parent.display())))?;
    }
    let conn = Connection::open(path).map_err(|e| CompileError(format!("failed to open {}: {e}", path.display())))?;
    conn.execute_batch(SCHEMA).map_err(|e| CompileError(format!("failed to initialize schema: {e}")))?;
    ensure_column(&conn, "defs", "effect_hash", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(&conn, "def_refs", "edge_kind", "TEXT NOT NULL DEFAULT 'value'")?;
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM schema_version", [], |row| row.get(0))
        .map_err(|e| CompileError(e.to_string()))?;
    if count == 0 {
        conn.execute("INSERT INTO schema_version(version) VALUES (1)", [])
            .map_err(|e| CompileError(e.to_string()))?;
    }
    Ok(conn)
}

pub fn type_signature(f: &Function) -> String {
    let args = f.params.iter().map(|p| p.typ.canonical_name()).collect::<Vec<_>>().join(",");
    let mut out = format!("({args})->{}", f.return_type.canonical_name());
    if !f.effects.is_empty() {
        out.push_str(" with ");
        out.push_str(&f.effects.join(","));
    }
    out
}

fn semantic_hash(f: &Function) -> String { sha256_text(&canonical_function(f)) }

fn semantic_enum_hash(declaration: &EnumDecl) -> String { sha256_text(&canonical_enum(declaration)) }

fn effect_hash(effects: &[String]) -> String { sha256_text(&effects.join(",")) }

fn referenced_type_names(typ: &Type, names: &mut HashSet<String>) {
    match typ {
        Type::Enum(name) => { names.insert(name.clone()); }
        Type::Tuple(items) => for item in items { referenced_type_names(item, names); },
        Type::Array(elem, _) | Type::Slice(elem) | Type::MutSlice(elem) => referenced_type_names(elem, names),
        Type::Record(fields) => for (_, item) in fields { referenced_type_names(item, names); },
        Type::Borrow { elem, .. } => referenced_type_names(elem, names),
        _ => {}
    }
}

fn called_functions(f: &Function) -> HashSet<String> {
    fn walk_expr(expr: &Expr, names: &mut HashSet<String>) {
        match expr {
            Expr::Call(name, args) => {
                names.insert(name.clone());
                for arg in args { walk_expr(arg, names); }
            }
            Expr::Binary(_, left, right) => {
                walk_expr(left, names);
                walk_expr(right, names);
            }
            Expr::Unary(_, inner) => walk_expr(inner, names),
            Expr::Borrow { target, .. } => walk_expr(target, names),
            Expr::If(cond, then_block, else_block) => {
                walk_expr(cond, names);
                walk_block(then_block, names);
                walk_block(else_block, names);
            }
            Expr::ArrayLit(items) => for item in items { walk_expr(item, names); },
            Expr::Index(array, index) => {
                walk_expr(array, names);
                walk_expr(index, names);
            }
            Expr::TupleIndex(tuple, _) | Expr::Field(tuple, _) => walk_expr(tuple, names),
            Expr::RecordLit(fields) => for (_, value) in fields { walk_expr(value, names); },
            Expr::EnumConstruct { payload, .. } => {
                if let Some(payload) = payload { walk_expr(payload, names); }
            },
            Expr::Match(scrutinee, arms) => {
                walk_expr(scrutinee, names);
                for arm in arms { walk_block(&arm.body, names); }
            }
            Expr::ParMap { start, end, body, .. } => {
                walk_expr(start, names);
                walk_expr(end, names);
                walk_block(body, names);
            }
            _ => {}
        }
    }
    fn walk_stmt(stmt: &Stmt, names: &mut HashSet<String>) {
        match stmt {
            Stmt::Let { expr, .. } | Stmt::Assign { expr, .. } | Stmt::Return(expr) |
            Stmt::ExprStmt(expr) | Stmt::FinalExpr(expr) => walk_expr(expr, names),
            Stmt::While { cond, body } => {
                walk_expr(cond, names);
                walk_block(body, names);
            }
            Stmt::IndexAssign { array, index, expr } => {
                walk_expr(array, names);
                walk_expr(index, names);
                walk_expr(expr, names);
            }
            Stmt::Break | Stmt::Continue => {}
        }
    }
    fn walk_block(block: &[Stmt], names: &mut HashSet<String>) {
        for stmt in block { walk_stmt(stmt, names); }
    }
    let mut names = HashSet::new();
    walk_block(&f.body, &mut names);
    names.remove(&f.name);
    names
}

fn type_dependencies(f: &Function) -> HashSet<String> {
    fn walk_expr(expr: &Expr, names: &mut HashSet<String>) {
        match expr {
            Expr::Call(_, args) => for arg in args { walk_expr(arg, names); },
            Expr::Binary(_, left, right) => {
                walk_expr(left, names);
                walk_expr(right, names);
            }
            Expr::Unary(_, inner) => walk_expr(inner, names),
            Expr::Borrow { target, .. } => walk_expr(target, names),
            Expr::If(cond, then_block, else_block) => {
                walk_expr(cond, names);
                walk_block(then_block, names);
                walk_block(else_block, names);
            }
            Expr::ArrayLit(items) => for item in items { walk_expr(item, names); },
            Expr::Index(array, index) => {
                walk_expr(array, names);
                walk_expr(index, names);
            }
            Expr::TupleIndex(tuple, _) | Expr::Field(tuple, _) => walk_expr(tuple, names),
            Expr::RecordLit(fields) => for (_, value) in fields { walk_expr(value, names); },
            Expr::EnumConstruct { enum_name, payload, .. } => {
                names.insert(enum_name.clone());
                if let Some(payload) = payload { walk_expr(payload, names); }
            }
            Expr::Match(scrutinee, arms) => {
                walk_expr(scrutinee, names);
                for arm in arms {
                    names.insert(arm.enum_name.clone());
                    walk_block(&arm.body, names);
                }
            }
            Expr::ParMap { start, end, body, .. } => {
                walk_expr(start, names);
                walk_expr(end, names);
                walk_block(body, names);
            }
            _ => {}
        }
    }
    fn walk_stmt(stmt: &Stmt, names: &mut HashSet<String>) {
        match stmt {
            Stmt::Let { typ, expr, .. } => {
                if let Some(typ) = typ { referenced_type_names(typ, names); }
                walk_expr(expr, names);
            }
            Stmt::Assign { expr, .. } | Stmt::Return(expr) | Stmt::ExprStmt(expr) | Stmt::FinalExpr(expr) => walk_expr(expr, names),
            Stmt::While { cond, body } => {
                walk_expr(cond, names);
                walk_block(body, names);
            }
            Stmt::IndexAssign { array, index, expr } => {
                walk_expr(array, names);
                walk_expr(index, names);
                walk_expr(expr, names);
            }
            Stmt::Break | Stmt::Continue => {}
        }
    }
    fn walk_block(block: &[Stmt], names: &mut HashSet<String>) {
        for stmt in block { walk_stmt(stmt, names); }
    }
    let mut names = HashSet::new();
    walk_block(&f.body, &mut names);
    for param in &f.params { referenced_type_names(&param.typ, &mut names); }
    referenced_type_names(&f.return_type, &mut names);
    names
}

pub fn ingest_source(conn: &Connection, source_name: &Path, source: &str) -> Result<Vec<String>> {
    let module = parse(source)?;
    if !module.foreigns.is_empty() {
        return Err(CompileError(format!(
            "codebase ingestion does not yet support foreign declarations in {}",
            source_name.display()
        )));
    }
    let mut hashes = Vec::new();
    for declaration in &module.enums {
        let sem = semantic_enum_hash(declaration);
        let enum_source = &source[declaration.start..declaration.end];
        let content_hash = sha256_text(&(enum_source.to_string() + "\n" + &sem));
        conn.execute(
            "INSERT OR IGNORE INTO defs(hash,name,kind,source,semantic_hash,effect_hash,type_signature,created_at) VALUES (?,?,?,?,?,?,?,?)",
            params![content_hash, declaration.name, "enum", enum_source, sem, effect_hash(&[]), canonical_enum(declaration), now()],
        ).map_err(|e| CompileError(format!("failed to ingest {}: {e}", source_name.display())))?;
        let mut type_refs = HashSet::new();
        for variant in &declaration.variants {
            if let Some(payload) = &variant.payload { referenced_type_names(payload, &mut type_refs); }
        }
        type_refs.remove(&declaration.name);
        for referenced in type_refs {
            conn.execute(
                "INSERT OR IGNORE INTO def_refs(def_hash,ref_name,edge_kind) VALUES (?,?,?)",
                params![content_hash, referenced, "type"],
            ).map_err(|e| CompileError(e.to_string()))?;
        }
        hashes.push(content_hash);
    }
    for f in &module.functions {
        let sem = semantic_hash(f);
        let fn_source = &source[f.start..f.end];
        let content_hash = sha256_text(&(fn_source.to_string() + "\n" + &sem));
        conn.execute(
            "INSERT OR IGNORE INTO defs(hash,name,kind,source,semantic_hash,effect_hash,type_signature,created_at) VALUES (?,?,?,?,?,?,?,?)",
            params![content_hash, f.name, "fn", fn_source, sem, effect_hash(&f.effects), type_signature(f), now()],
        ).map_err(|e| CompileError(format!("failed to ingest {}: {e}", source_name.display())))?;
        for called in called_functions(f) {
            conn.execute(
                "INSERT OR IGNORE INTO def_refs(def_hash,ref_name,edge_kind) VALUES (?,?,?)",
                params![content_hash, called, "value"],
            ).map_err(|e| CompileError(e.to_string()))?;
        }
        for referenced in type_dependencies(f) {
            conn.execute(
                "INSERT OR IGNORE INTO def_refs(def_hash,ref_name,edge_kind) VALUES (?,?,?)",
                params![content_hash, referenced, "type"],
            ).map_err(|e| CompileError(e.to_string()))?;
        }
        for effect in &f.effects {
            conn.execute(
                "INSERT OR IGNORE INTO def_refs(def_hash,ref_name,edge_kind) VALUES (?,?,?)",
                params![content_hash, effect, "effect"],
            ).map_err(|e| CompileError(e.to_string()))?;
        }
        hashes.push(content_hash);
    }
    Ok(hashes)
}

pub fn create_worktree(conn: &Connection, name: &str, parent: Option<&str>) -> Result<()> {
    conn.execute(
        "INSERT INTO worktrees(name,parent,created_at) VALUES (?,?,?)",
        params![name, parent, now()],
    ).map_err(|e| CompileError(format!("failed to create worktree: {e}")))?;
    Ok(())
}

pub fn list_worktrees(conn: &Connection) -> Result<Vec<(String, Option<String>, f64)>> {
    let mut stmt = conn.prepare("SELECT name,parent,created_at FROM worktrees ORDER BY created_at")
        .map_err(|e| CompileError(e.to_string()))?;
    let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .map_err(|e| CompileError(e.to_string()))?;
    let mut out = Vec::new();
    for row in rows { out.push(row.map_err(|e| CompileError(e.to_string()))?); }
    Ok(out)
}

fn function_map(module: &ModuleAst) -> HashMap<String, Function> {
    module.functions.iter().cloned().map(|f| (f.name.clone(), f)).collect()
}

fn enum_map(module: &ModuleAst) -> HashMap<String, EnumDecl> {
    module.enums.iter().cloned().map(|declaration| (declaration.name.clone(), declaration)).collect()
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
    names.into_iter().filter(|name| {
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
    }).collect()
}

fn pretty_expr(expr: &Expr) -> String {
    match expr {
        Expr::IntLit(v) => v.to_string(),
        Expr::I64Lit(v) => format!("{v}i64"),
        Expr::BoolLit(v) => v.to_string(),
        Expr::StringLit(v) => format!("{v:?}"),
        Expr::Var(name) => name.clone(),
        Expr::Unary(op, inner) => format!("({op}{})", pretty_expr(inner)),
        Expr::Binary(op, left, right) => format!("({} {op} {})", pretty_expr(left), pretty_expr(right)),
        Expr::Call(name, args) => format!("{}({})", name, args.iter().map(pretty_expr).collect::<Vec<_>>().join(", ")),
        Expr::If(cond, then_block, else_block) => format!(
            "if {} {{ {} }} else {{ {} }}",
            pretty_expr(cond), pretty_block(then_block), pretty_block(else_block)
        ),
        Expr::ArrayLit(items) => format!("[{}]", items.iter().map(pretty_expr).collect::<Vec<_>>().join(", ")),
        Expr::Index(array, index) => format!("{}[{}]", pretty_expr(array), pretty_expr(index)),
        Expr::TupleIndex(tuple, field) => format!("{}.{field}", pretty_expr(tuple)),
        Expr::RecordLit(fields) => format!("{{ {} }}", fields.iter().map(|(name, value)| format!("{name}: {}", pretty_expr(value))).collect::<Vec<_>>().join(", ")),
        Expr::Field(record, field) => format!("{}.{field}", pretty_expr(record)),
        Expr::EnumConstruct { enum_name, variant, payload } => {
            if let Some(payload) = payload {
                format!("{enum_name}::{variant}({})", pretty_expr(payload))
            } else {
                format!("{enum_name}::{variant}")
            }
        }
        Expr::Match(scrutinee, arms) => format!(
            "match {} {{ {} }}",
            pretty_expr(scrutinee),
            arms.iter().map(|arm| format!(
                "{}::{}{} => {{ {} }}",
                arm.enum_name,
                arm.variant,
                arm.binding.as_ref().map(|name| format!("({name})")).unwrap_or_default(),
                pretty_block(&arm.body)
            )).collect::<Vec<_>>().join(" ")
        ),
        Expr::Borrow { target, mutable } => {
            if *mutable {
                format!("(&mut {})", pretty_expr(target))
            } else {
                format!("(&{})", pretty_expr(target))
            }
        }
        Expr::ParMap { var, start, end, body } => {
            format!(
                "par_map {var} in {}..{} {{ {} }}",
                pretty_expr(start),
                pretty_expr(end),
                pretty_block(body)
            )
        }
    }
}

fn pretty_stmt(stmt: &Stmt) -> String {
    match stmt {
        Stmt::Let { name, typ, expr, mutable } => {
            let mut out = String::from("let ");
            if *mutable { out.push_str("mut "); }
            out.push_str(name);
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
        Stmt::While { cond, body } => format!("while {} {{ {} }}", pretty_expr(cond), pretty_block(body)),
        Stmt::IndexAssign { array, index, expr } => format!("{}[{}] = {};", pretty_expr(array), pretty_expr(index), pretty_expr(expr)),
        Stmt::Break => "break;".into(),
        Stmt::Continue => "continue;".into(),
    }
}

fn pretty_block(block: &[Stmt]) -> String {
    block.iter().map(pretty_stmt).collect::<Vec<_>>().join(" ")
}

fn pretty_function(f: &Function) -> String {
    let params = f.params.iter().map(|p| format!("{}: {}", p.name, p.typ.canonical_name())).collect::<Vec<_>>().join(", ");
    let effects = if f.effects.is_empty() { String::new() } else { format!(" with {}", f.effects.join(", ")) };
    format!("fn {}({}) -> {}{} {{ {} }}", f.name, params, f.return_type.canonical_name(), effects, pretty_block(&f.body))
}

fn pretty_enum(declaration: &EnumDecl) -> String {
    let variants = declaration.variants.iter().map(|variant| {
        if let Some(payload) = &variant.payload {
            format!("{}({})", variant.name, payload.canonical_name())
        } else {
            variant.name.clone()
        }
    }).collect::<Vec<_>>().join(", ");
    format!("enum {} {{ {} }}", declaration.name, variants)
}

fn variants_match(base: &crate::compiler::VariantDecl, candidate: &crate::compiler::VariantDecl) -> bool {
    base.name == candidate.name && base.payload == candidate.payload
}

fn merge_enum_declaration(base: &EnumDecl, ours: &EnumDecl, theirs: &EnumDecl) -> Option<EnumDecl> {
    if ours.variants.len() < base.variants.len() || theirs.variants.len() < base.variants.len() {
        return None;
    }
    for index in 0..base.variants.len() {
        if !variants_match(&base.variants[index], &ours.variants[index]) || !variants_match(&base.variants[index], &theirs.variants[index]) {
            return None;
        }
    }
    let mut merged = base.clone();
    for addition in ours.variants[base.variants.len()..].iter().chain(theirs.variants[base.variants.len()..].iter()) {
        if let Some(existing) = merged.variants.iter().find(|variant| variant.name == addition.name) {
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
        && base.params.iter().zip(&candidate.params).all(|(a, b)| a.name == b.name && a.typ == b.typ)
        && base.return_type == candidate.return_type
        && base.effects == candidate.effects
}

fn merge_expr(base: &Expr, ours: &Expr, theirs: &Expr) -> Option<Expr> {
    let bh = canonical_expr(base);
    let oh = canonical_expr(ours);
    let th = canonical_expr(theirs);
    if oh == th { return Some(ours.clone()); }
    if bh == oh { return Some(theirs.clone()); }
    if bh == th { return Some(ours.clone()); }
    match (base, ours, theirs) {
        (Expr::Unary(bop, b), Expr::Unary(oop, o), Expr::Unary(top, t)) if bop == oop && bop == top => {
            merge_expr(b, o, t).map(|inner| Expr::Unary(oop.clone(), Box::new(inner)))
        }
        (Expr::Borrow { target: b, mutable: bm }, Expr::Borrow { target: o, mutable: om }, Expr::Borrow { target: t, mutable: tm })
            if bm == om && bm == tm =>
        {
            merge_expr(b, o, t).map(|target| Expr::Borrow { target: Box::new(target), mutable: *om })
        }
        (Expr::Binary(bop, bl, br), Expr::Binary(oop, ol, or), Expr::Binary(top, tl, tr)) if bop == oop && bop == top => {
            let left = merge_expr(bl, ol, tl)?;
            let right = merge_expr(br, or, tr)?;
            Some(Expr::Binary(oop.clone(), Box::new(left), Box::new(right)))
        }
        (Expr::Call(bname, bargs), Expr::Call(oname, oargs), Expr::Call(tname, targs))
            if bname == oname && bname == tname && bargs.len() == oargs.len() && bargs.len() == targs.len() =>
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
            Expr::ParMap { var: bv, start: bs, end: be, body: bb },
            Expr::ParMap { var: ov, start: os, end: oe, body: ob },
            Expr::ParMap { var: tv, start: ts, end: te, body: tb },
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
        (Expr::TupleIndex(btuple, bfield), Expr::TupleIndex(otuple, ofield), Expr::TupleIndex(ttuple, tfield)) if bfield == ofield && bfield == tfield => {
            merge_expr(btuple, otuple, ttuple).map(|tuple| Expr::TupleIndex(Box::new(tuple), *ofield))
        }
        (Expr::Field(brecord, bfield), Expr::Field(orecord, ofield), Expr::Field(trecord, tfield)) if bfield == ofield && bfield == tfield => {
            merge_expr(brecord, orecord, trecord).map(|record| Expr::Field(Box::new(record), ofield.clone()))
        }
        (Expr::RecordLit(bfields), Expr::RecordLit(ofields), Expr::RecordLit(tfields))
            if bfields.len() == ofields.len() && bfields.len() == tfields.len() =>
        {
            let mut fields = Vec::new();
            for ((b, o), t) in bfields.iter().zip(ofields).zip(tfields) {
                if b.0 != o.0 || b.0 != t.0 { return None; }
                fields.push((o.0.clone(), merge_expr(&b.1, &o.1, &t.1)?));
            }
            Some(Expr::RecordLit(fields))
        }
        (
            Expr::EnumConstruct { enum_name: benum, variant: bvariant, payload: bpayload },
            Expr::EnumConstruct { enum_name: oenum, variant: ovariant, payload: opayload },
            Expr::EnumConstruct { enum_name: tenum, variant: tvariant, payload: tpayload },
        ) if benum == oenum && benum == tenum && bvariant == ovariant && bvariant == tvariant => {
            let payload = match (bpayload, opayload, tpayload) {
                (Some(b), Some(o), Some(t)) => Some(Box::new(merge_expr(b, o, t)?)),
                (None, None, None) => None,
                _ => return None,
            };
            Some(Expr::EnumConstruct { enum_name: oenum.clone(), variant: ovariant.clone(), payload })
        }
        _ => None,
    }
}

fn merge_statement(base: &Stmt, ours: &Stmt, theirs: &Stmt) -> Option<Stmt> {
    let bh = canonical_stmt(base);
    let oh = canonical_stmt(ours);
    let th = canonical_stmt(theirs);
    if oh == th { return Some(ours.clone()); }
    if bh == oh { return Some(theirs.clone()); }
    if bh == th { return Some(ours.clone()); }
    match (base, ours, theirs) {
        (
            Stmt::Let { name: bn, typ: bt, expr: be, mutable: bm },
            Stmt::Let { name: on, typ: ot, expr: oe, mutable: om },
            Stmt::Let { name: tn, typ: tt, expr: te, mutable: tm },
        ) if bn == on && bn == tn && bt == ot && bt == tt && bm == om && bm == tm => {
            merge_expr(be, oe, te).map(|expr| Stmt::Let { name: on.clone(), typ: ot.clone(), expr, mutable: *om })
        }
        (Stmt::Assign { name: bn, expr: be }, Stmt::Assign { name: on, expr: oe }, Stmt::Assign { name: tn, expr: te })
            if bn == on && bn == tn =>
        {
            merge_expr(be, oe, te).map(|expr| Stmt::Assign { name: on.clone(), expr })
        }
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
        let ours_start = if gap == 0 { 0 } else { ours_positions[gap - 1] + 1 };
        let ours_end = if gap == base.len() { ours.len() } else { ours_positions[gap] };
        let theirs_start = if gap == 0 { 0 } else { theirs_positions[gap - 1] + 1 };
        let theirs_end = if gap == base.len() { theirs.len() } else { theirs_positions[gap] };
        let ours_inserted = &ours[ours_start..ours_end];
        let theirs_inserted = &theirs[theirs_start..theirs_end];

        if ours_inserted.is_empty() {
            out.extend_from_slice(theirs_inserted);
        } else if theirs_inserted.is_empty() {
            out.extend_from_slice(ours_inserted);
        } else if ours_inserted.len() == theirs_inserted.len()
            && ours_inserted.iter().zip(theirs_inserted).all(|(left, right)| statements_equal(left, right))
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
    format!("[{}]", block.iter().map(canonical_stmt).collect::<Vec<_>>().join(","))
}

fn merge_block(base: &[Stmt], ours: &[Stmt], theirs: &[Stmt]) -> Option<Vec<Stmt>> {
    if canonical_stmt_slice(ours) == canonical_stmt_slice(theirs) { return Some(ours.to_vec()); }
    if canonical_stmt_slice(base) == canonical_stmt_slice(ours) { return Some(theirs.to_vec()); }
    if canonical_stmt_slice(base) == canonical_stmt_slice(theirs) { return Some(ours.to_vec()); }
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

pub fn merge_sources(base_source: &str, ours_source: &str, theirs_source: &str) -> Result<(String, Vec<String>)> {
    let base = parse(base_source)?;
    let ours = parse(ours_source)?;
    let theirs = parse(theirs_source)?;
    if !base.foreigns.is_empty() || !ours.foreigns.is_empty() || !theirs.foreigns.is_empty() {
        return Err(CompileError(
            "semantic merge does not yet support modules containing foreign declarations".to_string(),
        ));
    }
    let base_map = function_map(&base);
    let ours_map = function_map(&ours);
    let theirs_map = function_map(&theirs);
    let base_enums = enum_map(&base);
    let ours_enums = enum_map(&ours);
    let theirs_enums = enum_map(&theirs);

    let mut pieces = Vec::new();
    for import in merge_imports(&base, &ours, &theirs) {
        pieces.push(format!("import \"{import}\";"));
    }

    let mut enum_names = HashSet::new();
    enum_names.extend(base_enums.keys().cloned());
    enum_names.extend(ours_enums.keys().cloned());
    enum_names.extend(theirs_enums.keys().cloned());
    let mut enum_names = enum_names.into_iter().collect::<Vec<_>>();
    enum_names.sort();
    let mut conflicts = Vec::new();
    for name in enum_names {
        let b = base_enums.get(&name);
        let o = ours_enums.get(&name);
        let t = theirs_enums.get(&name);
        let bh = b.map(semantic_enum_hash);
        let oh = o.map(semantic_enum_hash);
        let th = t.map(semantic_enum_hash);
        let winner: Option<(&EnumDecl, &str)> = if oh == th {
            o.map(|declaration| (declaration, ours_source)).or_else(|| t.map(|declaration| (declaration, theirs_source)))
        } else if bh == oh {
            t.map(|declaration| (declaration, theirs_source))
        } else if bh == th {
            o.map(|declaration| (declaration, ours_source))
        } else {
            match (b, o, t) {
                (Some(base_enum), Some(ours_enum), Some(theirs_enum)) => {
                    if let Some(merged_enum) = merge_enum_declaration(base_enum, ours_enum, theirs_enum) {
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

    let mut names = HashSet::new();
    names.extend(base_map.keys().cloned());
    names.extend(ours_map.keys().cloned());
    names.extend(theirs_map.keys().cloned());
    let mut names = names.into_iter().collect::<Vec<_>>();
    names.sort();

    for name in names {
        let b = base_map.get(&name);
        let o = ours_map.get(&name);
        let t = theirs_map.get(&name);
        let bh = b.map(semantic_hash);
        let oh = o.map(semantic_hash);
        let th = t.map(semantic_hash);
        let winner: Option<(&Function, &str)> = if oh == th {
            o.map(|f| (f, ours_source)).or_else(|| t.map(|f| (f, theirs_source)))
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
                        conflicts.push(name.clone());
                    }
                }
                _ => conflicts.push(name.clone()),
            }
            None
        };
        if let Some((f, src)) = winner {
            pieces.push(src[f.start..f.end].trim().to_string());
        }
    }
    let merged = if pieces.is_empty() { String::new() } else { pieces.join("\n\n") + "\n" };
    Ok((merged, conflicts))
}

pub fn record_merge(conn: &Connection, base: &str, ours: &str, theirs: &str, result: &str, conflicts: &[String]) -> Result<()> {
    let conflicts_json = format!("[{}]", conflicts.iter().map(|c| format!("\"{}\"", c.replace('\\', "\\\\").replace('"', "\\\""))).collect::<Vec<_>>().join(","));
    conn.execute(
        "INSERT INTO merge_log(base_semantic_hash,ours_semantic_hash,theirs_semantic_hash,result_semantic_hash,conflicts_json,created_at) VALUES (?,?,?,?,?,?)",
        params![sha256_text(base), sha256_text(ours), sha256_text(theirs), sha256_text(result), conflicts_json, now()],
    ).map_err(|e| CompileError(e.to_string()))?;
    Ok(())
}
