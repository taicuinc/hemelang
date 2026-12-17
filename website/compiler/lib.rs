//! A small, single-file WebAssembly interface to the bootstrap compiler.
//! Each playground run receives a fresh instance inside a dedicated worker.
#[allow(dead_code)]
#[path = "../../src/compiler.rs"]
mod compiler;
#[path = "../../src/codebase/merge.rs"]
mod semantic;

use compiler::diagnostics::{Diagnostic, check_source};
use compiler::{Type, compile_wasm, host_imports_used};
use std::cell::RefCell;
use std::path::Path;

thread_local! {
    static BUFFER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

const MAX_SOURCE: usize = 32 * 1024;

#[unsafe(no_mangle)]
pub extern "C" fn input(len: usize) -> *mut u8 {
    if len > MAX_SOURCE {
        return std::ptr::null_mut();
    }
    BUFFER.with_borrow_mut(|bytes| {
        bytes.resize(len, 0);
        bytes.as_mut_ptr()
    })
}

// Receive three adjacent UTF-8 byte strings. Byte lengths let the source
// contain any character, including a literal NUL or a multi-byte identifier.
#[unsafe(no_mangle)]
pub extern "C" fn preview_merge(base_len: usize, ours_len: usize) {
    use compiler::CompileError;
    BUFFER.with_borrow_mut(|bytes| {
        let result = (|| {
            let source = std::str::from_utf8(bytes)
                .map_err(|_| CompileError("Expected UTF-8 source.".into()))?;
            let (base, tail) = source
                .split_at_checked(base_len)
                .ok_or_else(|| CompileError("Invalid base source length.".into()))?;
            let (ours, theirs) = tail
                .split_at_checked(ours_len)
                .ok_or_else(|| CompileError("Invalid branch source length.".into()))?;
            semantic::merge_sources(base, ours, theirs)
        })();
        *bytes = semantic::merge_json(&result).into_bytes();
    })
}

// The worker reads JSON for diagnostics and checks. For a run it receives
// unmodified Wasm plus a tag to distinguish a bool from the i32 ABI.
#[repr(u32)]
pub enum Output {
    Error = 0,
    Module = 1,
    BoolModule = 2,
    Symbols = 3,
}

fn build(bytes: &[u8], check_only: bool) -> Result<(Vec<u8>, Output), Diagnostic> {
    let name = Path::new("playground.heme");
    let error = |message| Diagnostic {
        file: name.into(),
        position: None,
        phase: "playground",
        function: None,
        message,
    };
    let source = std::str::from_utf8(bytes).map_err(|_| error("Expected UTF-8 source.".into()))?;
    let checked = check_source(name, source)?;
    if check_only {
        return Ok((checked.to_json(true).into_bytes(), Output::Symbols));
    }
    let ast = checked.module;
    let main = ast
        .functions
        .iter()
        .find(|f| f.name == "main")
        .ok_or_else(|| error("Add a main function to run this program.".into()))?;
    if !main.params.is_empty()
        || !matches!(
            main.return_type,
            Type::I32 | Type::I64 | Type::F32 | Type::F64 | Type::Bool | Type::Unit
        )
    {
        return Err(error(
            "main takes no parameters and returns i32, i64, f32, f64, bool or unit.".into(),
        ));
    }
    if let Some(f) = host_imports_used(&ast).iter().find(|f| f.name != "print") {
        return Err(error(format!(
            "{} is unavailable in the browser. The playground provides only console output.",
            f.name
        )));
    }
    let tag = if main.return_type == Type::Bool {
        Output::BoolModule
    } else {
        Output::Module
    };
    Ok((compile_wasm(&ast).map_err(|e| error(e.to_string()))?, tag))
}

#[unsafe(no_mangle)]
pub extern "C" fn compile(check_only: bool) -> Output {
    BUFFER.with_borrow_mut(|bytes| match build(bytes, check_only) {
        Ok((result, tag)) => {
            *bytes = result;
            tag
        }
        Err(diagnostic) => {
            *bytes = diagnostic.to_json().into_bytes();
            Output::Error
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn result_ptr() -> *const u8 {
    BUFFER.with_borrow(|bytes| bytes.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn result_len() -> usize {
    BUFFER.with_borrow(|bytes| bytes.len())
}
