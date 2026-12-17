//! Source coordinates for a single parse and typecheck. They never enter
//! canonical hashes, optimized ASTs, or the artifact format.
use super::{
    CompileError, Expr, ModuleAst, Stmt, json_quote, load_module_mapped, typecheck_with_context,
};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};

type Position = (usize, usize);

// Block vectors own their statement storage throughout checking. Use addresses
// as ephemeral identities only, never dereference them. Moving a Vec does not
// move its elements. The one parser transformation that rebuilds a block
// (lower_for) explicitly transfers the entries to its new allocation.
pub(super) fn stmt_id(stmt: &Stmt) -> usize {
    std::ptr::from_ref(stmt).addr()
}

#[derive(Default)]
pub(super) struct FileLocations {
    pub(super) functions: HashMap<String, Position>,
    statements: HashMap<usize, Position>,
}

fn lowered_loop(stmt: &Stmt) -> Option<(&[Stmt], &[Stmt])> {
    let Stmt::ExprStmt(Expr::If(_, scope, _)) = stmt else {
        return None;
    };
    let [.., Stmt::Let { name, .. }, Stmt::While { body, .. }] = scope.as_slice() else {
        return None;
    };
    (name == super::FOR_LIMIT).then_some((scope, body))
}

impl FileLocations {
    pub(super) fn record(&mut self, body: &[Stmt], positions: Vec<Position>) {
        debug_assert_eq!(body.len(), positions.len());
        for (stmt, pos) in body.iter().zip(positions) {
            self.statements.insert(stmt_id(stmt), pos);
            if let Some((scope, iteration)) = lowered_loop(stmt) {
                for generated in scope.iter().chain(&iteration[..2]) {
                    self.statements.insert(stmt_id(generated), pos);
                }
            }
        }
    }

    pub(super) fn take_starts(&mut self, body: &[Stmt]) -> Vec<Position> {
        body.iter()
            .map(|s| {
                self.statements
                    .remove(&stmt_id(s))
                    .expect("parsed statement")
            })
            .collect()
    }

    pub(super) fn record_for_body(&mut self, stmt: &Stmt, positions: Vec<Position>) {
        let (_, iteration) = lowered_loop(stmt).expect("lowered for loop");
        self.record(&iteration[2..], positions);
    }
}

#[derive(Default)]
pub(super) struct SourceMap {
    pub(super) current: PathBuf,
    pub(super) imports_only: bool,
    digest: Sha256,
    sources: Vec<PathBuf>,
    origins: Vec<(PathBuf, Position)>,
    statements: HashMap<usize, Position>,
}

impl SourceMap {
    pub(super) fn fingerprint(&mut self, tag: u8, bytes: &[u8]) {
        self.digest.update([tag]);
        self.digest.update((bytes.len() as u64).to_le_bytes());
        self.digest.update(bytes);
    }

    pub(super) fn finish_file(
        &mut self,
        path: &Path,
        module: &ModuleAst,
        locations: FileLocations,
    ) {
        if super::sources::builtin(path).is_none() {
            self.sources.push(path.into());
        }
        for f in &module.functions {
            self.origins
                .push((path.into(), locations.functions[&f.name]));
        }
        self.statements.extend(locations.statements);
    }
}

#[derive(Debug)]
pub struct Diagnostic {
    pub file: PathBuf,
    pub position: Option<Position>,
    pub phase: &'static str,
    pub function: Option<String>,
    pub message: String,
}

impl Diagnostic {
    /// Stable categories for clients. The prose is for humans and may change.
    pub fn code_and_help(&self) -> (&'static str, &'static str) {
        match self.phase {
            "lex" => (
                "H0001",
                "Check the character or literal at this byte position.",
            ),
            "parse" if self.message.contains("nesting exceeds") => (
                "H0004",
                "Reduce the nesting with intermediate bindings or smaller functions.",
            ),
            "parse" => (
                "H0002",
                "Check the token at the indicated position and the preceding delimiter.",
            ),
            "load" => (
                "H0003",
                "Check the source path and imports. File imports resolve relative to their importer.",
            ),
            "policy" => (
                "H0200",
                "Remove unnecessary effects or use an explicitly authorized capability.",
            ),
            "ownership" => super::ownership::advice(&self.message),
            "gpu" => (
                "H0600",
                "Choose a pure i32 or f32 function with an i32 index and scalar or read-only array inputs.",
            ),
            "package" => (
                "H0300",
                "Inspect the package manifest and dependency changes before refreshing the lock.",
            ),
            _ if self.message.contains("async") || self.message.contains("await") =>
                ("H0500", "Await each named task exactly once in its block before leaving or performing effects. Keep shared arrays read-only until then."),
            _ if self.message.contains("borrow") => (
                "H0101",
                "End the conflicting borrow in a smaller block or pass a shared reference.",
            ),
            _ if self.message.contains("requires effect") => (
                "H0102",
                "Remove the effectful call or declare the required effect on its callers.",
            ),
            _ => (
                "H0100",
                "Check argument, binding and return types. Numeric conversions must be explicit.",
            ),
        }
    }

    fn load(file: PathBuf, error: CompileError) -> Self {
        let message = error.0;
        let phase = if message.starts_with("lex error") {
            "lex"
        } else if message.starts_with("parse error") {
            "parse"
        } else {
            "load"
        };
        // The lexer and parser also expose the legacy CompileError string API.
        let position = message
            .strip_prefix(phase)
            .and_then(|s| s.strip_prefix(" error at "))
            .and_then(|s| {
                let mut parts = s.split(':');
                Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
            });
        Self {
            file,
            position,
            phase,
            function: None,
            message,
        }
    }

    pub fn to_json(&self) -> String {
        let (code, help) = self.code_and_help();
        let (line, column) = self
            .position
            .map_or(("null".into(), "null".into()), |(line, col)| {
                (line.to_string(), col.to_string())
            });
        format!(
            r#"{{"severity":"error","phase":"{}","file":{},"line":{line},"column":{column},"function":{},"message":{},"code":"{code}","help":{}}}"#,
            self.phase,
            json_quote(&self.file.to_string_lossy()),
            self.function
                .as_deref()
                .map_or_else(|| "null".into(), json_quote),
            json_quote(&self.message),
            json_quote(help)
        )
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.file.display())?;
        if let Some((line, col)) = self.position {
            write!(f, ":{line}:{col}")?;
        }
        write!(f, ": {}", self.message)
    }
}

pub struct CheckedFile {
    pub module: ModuleAst,
    pub source_digest: [u8; 32],
    /// All source files in the import graph, including type-only modules.
    pub sources: Vec<PathBuf>,
    origins: Vec<(PathBuf, Position)>,
    statements: HashMap<usize, Position>,
    entry: PathBuf,
}

impl CheckedFile {
    pub fn function_origin(&self, index: usize) -> (&Path, Position) {
        let (path, position) = &self.origins[index];
        (path, *position)
    }

    /// Apply constraints to the exact checked AST that will be emitted.
    pub fn enforce(&self, policy: &super::ownership::Policy) -> Result<(), Diagnostic> {
        policy.check(&self.module).map_err(|issue| {
            let (file, position) = issue
                .function
                .and_then(|i| self.origins.get(i))
                .map(|(file, start)| {
                    (
                        file.clone(),
                        Some(
                            issue
                                .statement
                                .and_then(|id| self.statements.get(&id).copied())
                                .unwrap_or(*start),
                        ),
                    )
                })
                .unwrap_or_else(|| (self.entry.clone(), None));
            Diagnostic {
                file,
                position,
                phase: issue.phase,
                function: issue
                    .function
                    .map(|i| self.module.functions[i].name.clone()),
                message: issue.message,
            }
        })
    }

    pub fn to_json(&self, symbols: bool) -> String {
        use std::fmt::Write;
        let mut out = format!(
            r#"{{"ok":true,"functions":{},"diagnostics":[]"#,
            self.module.functions.len()
        );
        if symbols {
            out.push_str(",\"symbols\":[");
            for (i, (f, (file, (line, col)))) in
                self.module.functions.iter().zip(&self.origins).enumerate()
            {
                if i != 0 {
                    out.push(',');
                }
                let params = f
                    .params
                    .iter()
                    .map(|p| {
                        format!(
                            r#"{{"name":{},"type":{}}}"#,
                            json_quote(&p.name),
                            json_quote(&p.typ.canonical_name())
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                let effects = f
                    .effects
                    .iter()
                    .map(|e| json_quote(e))
                    .collect::<Vec<_>>()
                    .join(",");
                write!(out, r#"{{"name":{},"file":{},"line":{line},"column":{col},"params":[{params}],"result":{},"effects":[{effects}]}}"#,
                    json_quote(&f.name), json_quote(&file.to_string_lossy()),
                    json_quote(&f.return_type.canonical_name())).unwrap();
            }
            out.push(']');
        }
        out.push('}');
        out
    }
}

/// Hash every import edge (including duplicate imports) and all source bytes
/// using the same traversal as a full check. This does not validate a program.
/// Only an exact match to an earlier checked build may skip compilation.
pub fn source_digest(path: &Path) -> super::Result<[u8; 32]> {
    let mut map = SourceMap {
        imports_only: true,
        ..SourceMap::default()
    };
    load_module_mapped(path, Some(&mut map))?;
    Ok(map.digest.finalize().into())
}

pub fn check_file(path: &Path) -> Result<CheckedFile, Diagnostic> {
    let mut map = SourceMap::default();
    let module = load_module_mapped(path, Some(&mut map))
        .map_err(|e| Diagnostic::load(map.current.clone(), e))?;
    finish_check(path, module, map)
}

pub fn check_snapshot(
    path: &Path,
    snapshot: &super::sources::Snapshot,
) -> Result<CheckedFile, Diagnostic> {
    let mut map = SourceMap::default();
    let module = super::load_module_from(path, Some(&mut map), Some(snapshot))
        .map_err(|e| Diagnostic::load(map.current.clone(), e))?;
    finish_check(path, module, map)
}

/// Check a single in-memory buffer without opening any files. The name is a
/// diagnostic label. Imports require check_file and a real base directory.
pub fn check_source(name: &Path, source: &str) -> Result<CheckedFile, Diagnostic> {
    let load = |e| Diagnostic::load(name.into(), e);
    let mut parser = super::Parser::new(source).map_err(load)?;
    if parser.at("import") {
        if super::sources::imports(source)
            .map_err(load)?
            .iter()
            .all(|i| i.starts_with("std:"))
        {
            let mut snapshot = super::sources::Snapshot::default();
            snapshot.files.insert(name.into(), source.into());
            return check_snapshot(name, &snapshot);
        }
        let token = parser.peek(0);
        return Err(Diagnostic {
            file: name.into(),
            position: Some((token.line, token.col)),
            phase: "load",
            function: None,
            message: "This check accepts a single file. Save the source and use heme check <path> to resolve imports.".into(),
        });
    }
    parser.locations = Some(FileLocations::default());
    let module = parser.parse_module().map_err(load)?;
    let mut map = SourceMap::default();
    // Distinguish a virtual label from a canonical path in a disk fingerprint.
    map.fingerprint(2, name.as_os_str().as_encoded_bytes());
    map.fingerprint(1, source.as_bytes());
    map.finish_file(name, &module, parser.locations.unwrap());
    finish_check(name, module, map)
}

fn finish_check(path: &Path, module: ModuleAst, map: SourceMap) -> Result<CheckedFile, Diagnostic> {
    let diagnostic = |index: Option<usize>, stmt: Option<usize>, e: CompileError| {
        let (file, position) = index.map_or_else(
            || (path.to_path_buf(), None),
            |i| {
                let (file, start) = &map.origins[i];
                (
                    file.clone(),
                    Some(
                        stmt.and_then(|id| map.statements.get(&id).copied())
                            .unwrap_or(*start),
                    ),
                )
            },
        );
        Diagnostic {
            file,
            position,
            phase: "type",
            function: index.map(|i| module.functions[i].name.clone()),
            message: e.0,
        }
    };
    typecheck_with_context(&module, diagnostic)?;
    Ok(CheckedFile {
        module,
        source_digest: map.digest.finalize().into(),
        sources: map.sources,
        origins: map.origins,
        statements: map.statements,
        entry: path.into(),
    })
}
