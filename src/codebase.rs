use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};

use crate::compiler::{canonical_function, canonical_stmt, parse, CompileError, Expr, Function, ModuleAst, Stmt};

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
  type_signature TEXT NOT NULL,
  created_at REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS defs_name_idx ON defs(name);
CREATE TABLE IF NOT EXISTS def_refs(
  def_hash TEXT NOT NULL,
  ref_name TEXT NOT NULL,
  PRIMARY KEY(def_hash, ref_name)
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

pub fn connect(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| CompileError(format!("failed to create {}: {e}", parent.display())))?;
    }
    let conn = Connection::open(path).map_err(|e| CompileError(format!("failed to open {}: {e}", path.display())))?;
    conn.execute_batch(SCHEMA).map_err(|e| CompileError(format!("failed to initialize schema: {e}")))?;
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
            Expr::EnumConstruct { payload, .. } => if let Some(payload) = payload { walk_expr(payload, names); },
            Expr::Match(scrutinee, arms) => {
                walk_expr(scrutinee, names);
                for arm in arms { walk_block(&arm.body, names); }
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

pub fn ingest_source(conn: &Connection, source_name: &Path, source: &str) -> Result<Vec<String>> {
    let module = parse(source)?;
    let mut hashes = Vec::new();
    for f in &module.functions {
        let sem = semantic_hash(f);
        let fn_source = &source[f.start..f.end];
        let content_hash = sha256_text(&(fn_source.to_string() + "\n" + &sem));
        conn.execute(
            "INSERT OR IGNORE INTO defs(hash,name,kind,source,semantic_hash,type_signature,created_at) VALUES (?,?,?,?,?,?,?)",
            params![content_hash, f.name, "fn", fn_source, sem, type_signature(f), now()],
        ).map_err(|e| CompileError(format!("failed to ingest {}: {e}", source_name.display())))?;
        for called in called_functions(f) {
            conn.execute(
                "INSERT OR IGNORE INTO def_refs(def_hash,ref_name) VALUES (?,?)",
                params![content_hash, called],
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

fn same_signature(base: &Function, candidate: &Function) -> bool {
    base.name == candidate.name
        && base.params.len() == candidate.params.len()
        && base.params.iter().zip(&candidate.params).all(|(a, b)| a.name == b.name && a.typ == b.typ)
        && base.return_type == candidate.return_type
        && base.effects == candidate.effects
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
            Stmt::While { cond: bc, body: bb },
            Stmt::While { cond: oc, body: ob },
            Stmt::While { cond: tc, body: tb },
        ) if crate::compiler::canonical_expr(bc) == crate::compiler::canonical_expr(oc)
            && crate::compiler::canonical_expr(bc) == crate::compiler::canonical_expr(tc) =>
        {
            merge_block(bb, ob, tb).map(|body| Stmt::While { cond: oc.clone(), body })
        }
        _ => None,
    }
}

fn merge_block(base: &[Stmt], ours: &[Stmt], theirs: &[Stmt]) -> Option<Vec<Stmt>> {
    if base.len() != ours.len() || base.len() != theirs.len() {
        return None;
    }
    let mut out = Vec::new();
    for ((b, o), t) in base.iter().zip(ours).zip(theirs) {
        out.push(merge_statement(b, o, t)?);
    }
    Some(out)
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
    let base_map = function_map(&base);
    let ours_map = function_map(&ours);
    let theirs_map = function_map(&theirs);

    let mut names = HashSet::new();
    names.extend(base_map.keys().cloned());
    names.extend(ours_map.keys().cloned());
    names.extend(theirs_map.keys().cloned());
    let mut names = names.into_iter().collect::<Vec<_>>();
    names.sort();

    let mut pieces = Vec::new();
    let mut conflicts = Vec::new();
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
