use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use heme::artifact::observe_elf_file;
use heme::compiler::{compile_wasm, load_module, parse, typecheck, WasmTarget};
use heme::component::compile_component_with_target;
use heme::llvm::{compile_llvm_ir, write_llvm_executable_with_objects};
use heme::native::compile_native_elf;

fn temp_path(prefix: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("heme-ffi-{prefix}-{}-{ts}-{seq}", std::process::id()))
}

fn clang_available() -> bool {
    Command::new("clang").arg("--version").output().is_ok()
}

fn build_fixture_archive() -> Option<PathBuf> {
    if !clang_available() {
        return None;
    }
    let root = temp_path("fixture");
    fs::create_dir_all(&root).unwrap();
    let c_path = root.join("fixture.c");
    let object = root.join("fixture.o");
    let archive = root.join("libfixture.a");
    fs::write(&c_path, r#"
int heme_add(int a, int b) { return a + b; }
long long heme_strlen64(const char *s) {
  long long n = 0;
  while (s[n]) n++;
  return n;
}
static int cell = 9;
void *heme_cell_ptr(void) { return &cell; }
int heme_read_cell(void *p) { return *(int *)p; }
"#).unwrap();
    let compiled = Command::new("clang")
        .arg("-O2")
        .arg("-ffreestanding")
        .arg("-fno-builtin")
        .arg("-c")
        .arg(&c_path)
        .arg("-o")
        .arg(&object)
        .status()
        .unwrap();
    assert!(compiled.success());
    let archived = Command::new("ar")
        .arg("rcs")
        .arg(&archive)
        .arg(&object)
        .status()
        .unwrap();
    assert!(archived.success());
    Some(archive)
}

fn exec_output_retry(cmd: &mut Command) -> std::process::Output {
    for attempt in 0..50 {
        match cmd.output() {
            Err(e) if e.raw_os_error() == Some(26) && attempt < 49 => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            res => return res.expect("exec should succeed"),
        }
    }
    unreachable!()
}

#[test]
fn llvm_foreign_calls_scalar_string_and_pointer_archive() {
    let Some(archive) = build_fixture_archive() else { return };
    let source = r#"
foreign "C" fn heme_add(a: i32, b: i32) -> i32;
foreign "C" fn heme_strlen64(text: str) -> i64;
foreign "C" fn heme_cell_ptr() -> ptr;
foreign "C" fn heme_read_cell(p: ptr) -> i32;

fn main() -> i32 with ffi {
  let sum = heme_add(20, 22);
  let len = i32(heme_strlen64("abcd"));
  let cell = heme_cell_ptr();
  sum + len - heme_read_cell(cell)
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let ir = compile_llvm_ir(&module).unwrap();
    assert!(ir.contains("declare i32 @heme_add(i32, i32)"));
    assert!(ir.contains("declare i64 @heme_strlen64(i8*)"));
    assert!(ir.contains("declare i8* @heme_cell_ptr()"));
    assert!(ir.contains("@heme_rt_foreign_cstring"));

    let binary = temp_path("positive");
    write_llvm_executable_with_objects(&module, &binary, &[archive]).unwrap();
    let output = exec_output_retry(&mut Command::new(&binary));
    assert_eq!(output.status.code(), Some(37));
    let observation = observe_elf_file(&binary, None).unwrap();
    assert!(observation.ok, "linked FFI output must remain a static non-dynamic ELF: {:?}", observation.diagnostics);
    let _ = fs::remove_file(&binary);
    let _ = fs::remove_file(binary.with_extension("ll"));
}

#[test]
fn foreign_strings_reject_embedded_nul_at_runtime() {
    let Some(archive) = build_fixture_archive() else { return };
    let source = r#"
foreign "C" fn heme_strlen64(text: str) -> i64;
fn main() -> i32 with ffi {
  i32(heme_strlen64("ab\0cd"))
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let binary = temp_path("nul");
    write_llvm_executable_with_objects(&module, &binary, &[archive]).unwrap();
    let output = exec_output_retry(&mut Command::new(&binary));
    assert!(!output.status.success(), "embedded NUL must trap before the foreign call");
    let _ = fs::remove_file(&binary);
    let _ = fs::remove_file(binary.with_extension("ll"));
}

#[test]
fn foreign_calls_require_ffi_effect() {
    let source = r#"
foreign "C" fn heme_add(a: i32, b: i32) -> i32;
fn main() -> i32 { heme_add(1, 2) }
"#;
    let module = parse(source).unwrap();
    let error = typecheck(&module).unwrap_err().to_string();
    assert!(error.contains("requires effect ffi"), "unexpected error: {error}");
}

#[test]
fn ffi_effect_is_required_through_heme_wrappers() {
    let source = r#"
foreign "C" fn heme_add(a: i32, b: i32) -> i32;
fn wrapper() -> i32 with ffi { heme_add(1, 2) }
fn main() -> i32 { wrapper() }
"#;
    let module = parse(source).unwrap();
    let error = typecheck(&module).unwrap_err().to_string();
    assert!(error.contains("call to wrapper requires effect ffi"), "unexpected error: {error}");
}

#[test]
fn foreign_signature_rejects_unsupported_types() {
    let bad_param = r#"
foreign "C" fn heme_bad(x: bool) -> i32;
fn main() -> i32 with ffi { 0 }
"#;
    let module = parse(bad_param).unwrap();
    let error = typecheck(&module).unwrap_err().to_string();
    assert!(error.contains("unsupported type bool"), "unexpected error: {error}");

    let bad_return = r#"
foreign "C" fn heme_bad() -> str;
fn main() -> i32 with ffi { 0 }
"#;
    let module = parse(bad_return).unwrap();
    let error = typecheck(&module).unwrap_err().to_string();
    assert!(error.contains("unsupported C ABI return type str"), "unexpected error: {error}");
}

#[test]
fn foreign_declarations_survive_imports() {
    let root = temp_path("imports");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("lib.heme"), r#"
foreign "C" fn heme_add(a: i32, b: i32) -> i32;
"#).unwrap();
    let main_path = root.join("main.heme");
    fs::write(&main_path, r#"
import "lib";
fn main() -> i32 with ffi { heme_add(20, 22) }
"#).unwrap();
    let module = load_module(&main_path).unwrap();
    assert_eq!(module.foreigns.len(), 1);
    typecheck(&module).unwrap();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn foreign_declarations_have_clear_unsupported_backend_errors() {
    let source = r#"
foreign "C" fn heme_add(a: i32, b: i32) -> i32;
fn main() -> i32 with ffi { heme_add(1, 2) }
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let wasm_error = compile_wasm(&module).unwrap_err().to_string();
    assert!(wasm_error.contains("wasm backend does not yet support foreign function declarations"));
    let native_error = compile_native_elf(&module).unwrap_err().to_string();
    assert!(native_error.contains("direct native backend does not yet support foreign function declarations"));
    let component_error = compile_component_with_target(&module, WasmTarget::Wasm32).unwrap_err().to_string();
    assert!(component_error.contains("wasm backend does not yet support foreign function declarations"));
}
