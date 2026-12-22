use std::collections::HashSet;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};

use crate::compiler::{
    CompileError, EnumDecl, Expr, Function, Stmt, Type, canonical_enum, canonical_expr, canonical_function, parse,
};

mod merge;
pub use merge::{merge_json, merge_sources};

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
    if module.has_generics() {
        return Err(CompileError(format!(
            "codebase ingestion does not yet support laws, proof claims or generics in {}",
            source_name.display()
        )));
    }
    let mut hashes = Vec::new();
    for constant in &module.constants {
        let text = &source[constant.start..constant.end];
        let signature = constant.typ.canonical_name();
        let sem = sha256_text(&format!("const:{}:{}:{signature}:{}", constant.public, constant.name, canonical_expr(&constant.value)));
        let hash = sha256_text(&format!("{text}\n{sem}"));
        conn.execute(
            "INSERT OR IGNORE INTO defs(hash,name,kind,source,semantic_hash,effect_hash,type_signature,created_at) VALUES (?,?,?,?,?,?,?,?)",
            params![hash, constant.name, "const", text, sem, effect_hash(&[]), signature, now()],
        ).map_err(|e| CompileError(format!("failed to ingest {}: {e}", source_name.display())))?;
        hashes.push(hash);
    }
    for alias in &module.aliases {
        let text = &source[alias.start..alias.end];
        let signature = alias.typ.canonical_name();
        let sem = sha256_text(&format!("type:{}:{}:{signature}", alias.public, alias.name));
        let hash = sha256_text(&format!("{text}\n{sem}"));
        conn.execute(
            "INSERT OR IGNORE INTO defs(hash,name,kind,source,semantic_hash,effect_hash,type_signature,created_at) VALUES (?,?,?,?,?,?,?,?)",
            params![hash, alias.name, "type", text, sem, effect_hash(&[]), signature, now()],
        ).map_err(|e| CompileError(format!("failed to ingest {}: {e}", source_name.display())))?;
        hashes.push(hash);
    }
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

pub fn record_merge(conn: &Connection, base: &str, ours: &str, theirs: &str, result: &str, conflicts: &[String]) -> Result<()> {
    let conflicts_json = format!("[{}]", conflicts.iter().map(|c| format!("\"{}\"", c.replace('\\', "\\\\").replace('"', "\\\""))).collect::<Vec<_>>().join(","));
    conn.execute(
        "INSERT INTO merge_log(base_semantic_hash,ours_semantic_hash,theirs_semantic_hash,result_semantic_hash,conflicts_json,created_at) VALUES (?,?,?,?,?,?)",
        params![sha256_text(base), sha256_text(ours), sha256_text(theirs), sha256_text(result), conflicts_json, now()],
    ).map_err(|e| CompileError(e.to_string()))?;
    Ok(())
}
