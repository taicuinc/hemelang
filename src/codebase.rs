use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};

use crate::compiler::{canonical_function, parse, CompileError, Expr, Function, ModuleAst, Stmt};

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
    let args = f.params.iter().map(|p| p.typ.as_str()).collect::<Vec<_>>().join(",");
    let mut out = format!("({args})->{}", f.return_type.as_str());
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
            conflicts.push(name.clone());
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
