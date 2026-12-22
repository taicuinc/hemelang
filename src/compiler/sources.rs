//! Standard imports are part of the compiler binary. Projects pass immutable
//! snapshots whose import edges were resolved and checked before type checking.
//! A missing snapshot edge never falls back to the filesystem.
use super::{CompileError, Parser, Result, err};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

macro_rules! modules {
    ($($name:literal),* $(,)?) => {
        pub const STANDARD: &[(&str, &str)] = &[
            $(($name, include_str!(concat!("../../lib/", $name, ".heme"))),)*
        ];
    };
}

modules!(
    "adler32", "crc32", "decimal", "float32", "gpu", "image", "integer", "io", "math", "matrix",
    "number", "numbers", "option", "png", "png_stream", "text", "vector"
);

pub fn standard(name: &str) -> Option<&'static str> {
    STANDARD.iter().find(|(n, _)| *n == name).map(|(_, s)| *s)
}

pub fn imports(text: &str) -> Result<Vec<String>> {
    Parser::new_prefix(text, true)?.parse_imports()
}

pub fn builtin(path: &Path) -> Option<&str> {
    path.to_str()?.strip_prefix("std:")
}

#[derive(Default)]
pub struct Snapshot {
    pub files: BTreeMap<PathBuf, String>,
    pub edges: BTreeMap<(PathBuf, String), PathBuf>,
}

pub(super) fn resolve(key: &Path, import: &str, snapshot: Option<&Snapshot>) -> Result<PathBuf> {
    if let Some(name) = import
        .strip_prefix("std:")
        .or_else(|| builtin(key).map(|_| import))
    {
        if standard(name).is_none() {
            return err(format!("unknown standard module std:{name}"));
        }
        return Ok(format!("std:{name}").into());
    }
    if let Some(sources) = snapshot {
        return sources
            .edges
            .get(&(key.into(), import.into()))
            .cloned()
            .ok_or_else(|| {
                CompileError(format!("unresolved import {import:?} in {}", key.display()))
            });
    }
    if import.starts_with("pkg:") {
        return err(format!(
            "import {import:?} requires a project with heme.json"
        ));
    }
    let mut path = key.parent().unwrap_or(Path::new(".")).join(import);
    if path.extension().is_none() {
        path.set_extension("heme");
    }
    Ok(path)
}
