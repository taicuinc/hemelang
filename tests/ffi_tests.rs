use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use heme::artifact::observe_elf_file;
use heme::codebase::{connect, ingest_source, merge_sources};
use heme::compiler::{canonical_module, compile_wasm, load_module, parse, typecheck, WasmTarget};
use heme::component::compile_component_with_target;
use heme::llvm::{
    LlvmTarget, compile_llvm_ir, compile_llvm_ir_for_target, write_llvm_executable_with_objects,
};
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
    heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_ok()
}

fn build_fixture_archive() -> PathBuf {
    assert!(
        clang_available(),
        "FFI execution tests require clang in PATH; install clang rather than treating these tests as skipped"
    );
    let root = temp_path("fixture");
    fs::create_dir_all(&root).unwrap();
    let c_path = root.join("fixture.c");
    let object = root.join("fixture.o");
    let archive = root.join("libfixture.a");
    fs::write(&c_path, r#"
int heme_add(int a, int b) { return a + b; }
float heme_echo_float(float x) { return x; }
float heme_mixed_float(float a, double b, int c, float d, float e, float f,
                       float g, float h, float i, float j) {
    return a + b + c + d + e + f + g + h + i + j;
}
double heme_echo_double(double x) { return x; }
double heme_sum_double(int bias, double a, double b, double c, double d,
                      long long n, double e, double f, double g, double h, double i) {
    return bias + a + b + c + d + n + e + f + g + h + i;
}
long long heme_strlen64(const char *s) {
  long long n = 0;
  while (s[n]) n++;
  return n;
}
static int cell = 9;
void *heme_cell_ptr(void) { return &cell; }
int heme_read_cell(void *p) { return *(int *)p; }
int heme_neg8sum(int a, int b, int c, int d, int e, int f, int g, int h) {
  return -a - b - c - d - e - f - g - h;
}
void heme_unit(void) {}
void *memcpy(void *dst, const void *src, unsigned long n);
void *memset(void *dst, int value, unsigned long n);
void *memmove(void *dst, const void *src, unsigned long n);
int heme_memory_probe(void) {
  static char dst[6];
  void *copyret = memcpy(dst, "abc", 4);
  void *setret = memset(dst + 3, 'd', 2);
  void *moveret = memmove(dst + 1, dst, 4);
  return copyret == dst && setret == dst + 3 && moveret == dst + 1
    && dst[0] == 'a' && dst[1] == 'a' && dst[2] == 'b' && dst[3] == 'c' && dst[4] == 'd' && dst[5] == 0 ? 38 : 1;
}
"#).unwrap();
    let mut clang = heme::llvm::toolchain_command("clang");
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    clang.args(["-arch", "x86_64"]);
    let compiled = clang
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
    let archived = heme::llvm::toolchain_command("ar")
        .arg("rcs")
        .arg(&archive)
        .arg(&object)
        .status()
        .unwrap();
    assert!(archived.success());
    archive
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

fn cleanup_binary(binary: &PathBuf) {
    let _ = fs::remove_file(binary);
    let _ = fs::remove_file(binary.with_extension("ll"));
}

#[test]
fn llvm_foreign_calls_scalar_string_and_pointer_archive() {
    let archive = build_fixture_archive();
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
    if cfg!(target_os = "macos") {
        assert_eq!(&fs::read(&binary).unwrap()[..4], b"\xcf\xfa\xed\xfe");
    } else {
        let observation = observe_elf_file(&binary, None).unwrap();
        assert!(
            observation.ok,
            "linked FFI output must remain a static non-dynamic ELF: {:?}",
            observation.diagnostics
        );
    }
    cleanup_binary(&binary);
}

#[test]
fn c_floats_round_trip_and_stack_arguments_use_the_host_abi() {
    let archive = build_fixture_archive();
    let source = r#"
foreign "C" fn heme_echo_double(x: f64) -> f64;
foreign "C" fn heme_echo_float(x: f32) -> f32;
foreign "C" fn heme_mixed_float(a: f32, b: f64, c: i32, d: f32, e: f32, f: f32,
                               g: f32, h: f32, i: f32, j: f32) -> f32;
foreign "C" fn heme_sum_double(bias: i32, a: f64, b: f64, c: f64, d: f64,
                            n: i64, e: f64, f: f64, g: f64, h: f64, i: f64) -> f64;
fn main() -> i32 with ffi {
  if f64_bits(heme_echo_double(-0.0)) != f64_bits(-0.0) { return 1; }
  if heme_echo_double(5e-324) != 5e-324 { return 2; }
  let n = heme_sum_double(-5, 1.5, 2.5, 3.0, 4.0, 1i64, 5.0, 6.0, 7.0, 8.0, 9.0);
  if n != 42.0 { return 3; }
  if f32_bits(heme_echo_float(-0f32)) != 0x80000000 { return 4; }
  if f32_bits(heme_echo_float(1.4e-45f32)) != 1 { return 5; }
  let x = heme_mixed_float(1.5f32, 2.5, -4, 3f32, 4f32, 5f32, 6f32, 7f32, 8f32, 9f32);
  if x != 42f32 { return 6; }
  i32(n)
}"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    assert!(
        compile_llvm_ir(&module)
            .unwrap()
            .contains("declare double @heme_echo_double(double)")
    );
    assert!(compile_llvm_ir(&module).unwrap().contains("declare float @heme_echo_float(float)"));
    let binary = temp_path("floats");
    write_llvm_executable_with_objects(&module, &binary, &[archive]).unwrap();
    let output = exec_output_retry(&mut Command::new(&binary));
    assert_eq!(output.status.code(), Some(42));
    cleanup_binary(&binary);
}

#[test]
fn foreign_strings_reject_embedded_nul_at_runtime() {
    let archive = build_fixture_archive();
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
    cleanup_binary(&binary);
}

#[test]
fn foreign_high_arity_signed_args_and_unit_return_execute() {
    let archive = build_fixture_archive();
    let source = r#"
foreign "C" fn heme_neg8sum(a: i32, b: i32, c: i32, d: i32, e: i32, f: i32, g: i32, h: i32) -> i32;
foreign "C" fn heme_unit() -> unit;
fn main() -> i32 with ffi {
  heme_unit();
  heme_neg8sum(-1, -2, -3, -4, -5, -6, -7, -8)
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let binary = temp_path("arity-unit");
    write_llvm_executable_with_objects(&module, &binary, &[archive]).unwrap();
    let output = exec_output_retry(&mut Command::new(&binary));
    assert_eq!(output.status.code(), Some(36));
    cleanup_binary(&binary);
}

#[test]
fn foreign_unit_returns_preserve_void_abi_in_returns_and_bindings() {
    let archive = build_fixture_archive();
    let source = r#"
foreign "C" fn heme_unit() -> unit;
fn wrapper() -> unit with ffi {
  return heme_unit();
}
fn main() -> i32 with ffi {
  wrapper();
  42
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let ir = compile_llvm_ir(&module).unwrap();
    assert!(!ir.contains("ret void void"), "unit return must not use a void value: {ir}");
    let binary = temp_path("unit-return");
    write_llvm_executable_with_objects(&module, &binary, std::slice::from_ref(&archive)).unwrap();
    let output = exec_output_retry(&mut Command::new(&binary));
    assert_eq!(output.status.code(), Some(42));
    cleanup_binary(&binary);

    let stored = r#"
foreign "C" fn heme_unit() -> unit;
fn consume(u: unit, n: i32) -> i32 { let v = u; n }
fn main() -> i32 with ffi {
  let x = heme_unit();
  consume(x, 42)
}
"#;
    let module = parse(stored).unwrap();
    typecheck(&module).unwrap();
    let ir = compile_llvm_ir(&module).unwrap();
    // Scope this to the caller. The Linux worker runtime legitimately stores
    // a function pointer whose LLVM type starts with "void (".
    let main = ir
        .split_once("@heme_user_main() nounwind {")
        .unwrap()
        .1
        .split_once("\n}")
        .unwrap()
        .0;
    assert!(main.contains("call void @heme_unit()"), "{main}");
    assert!(main.contains("store i32 0, i32*"), "{main}");
    assert!(main.contains("call i32 @heme_consume(i32 "), "{main}");
    assert!(
        !main.contains("store void") && !main.contains("alloca void"),
        "{main}"
    );
    let bin = temp_path("unit-binding");
    write_llvm_executable_with_objects(&module, &bin, &[archive]).unwrap();
    assert_eq!(
        exec_output_retry(&mut Command::new(&bin)).status.code(),
        Some(42)
    );
    cleanup_binary(&bin);
}

#[test]
fn foreign_calls_disable_sound_heap_scoping_conservatively() {
    let source = r#"
foreign "C" fn heme_add(a: i32, b: i32) -> i32;
fn foreign_alloc() -> i32 with ffi {
  let values = array(8, 0);
  heme_add(values[0], 1)
}
fn pure_alloc() -> i32 {
  let values = array(8, 0);
  values[0]
}
fn main() -> i32 with ffi { foreign_alloc() + pure_alloc() }
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let ir = compile_llvm_ir(&module).unwrap();
    assert!(!ir.contains("heme.scoped.foreign_alloc"), "foreign-calling allocation must not be heap-scoped");
    assert!(ir.contains("heme.scoped.pure_alloc"), "pure allocation should remain heap-scoped");
}

#[test]
fn foreign_objects_use_runtime_memory_functions_without_redefining_them() {
    let archive = build_fixture_archive();
    let source = r#"
foreign "C" fn heme_memory_probe() -> i32;
fn main() -> i32 with ffi { heme_memory_probe() }
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let linux = compile_llvm_ir_for_target(&module, LlvmTarget::LinuxX86_64).unwrap();
    let darwin = compile_llvm_ir_for_target(&module, LlvmTarget::MacOsArm64).unwrap();
    for symbol in ["memcpy", "memset", "memmove"] {
        let definition = format!("define i8* @{symbol}");
        assert!(
            linux.contains(&definition),
            "freestanding Linux must provide {symbol}"
        );
        assert!(
            !darwin.contains(&definition),
            "macOS must use libSystem's {symbol}"
        );
    }
    let binary = temp_path("memcpy-contract");
    write_llvm_executable_with_objects(&module, &binary, &[archive]).unwrap();
    let output = exec_output_retry(&mut Command::new(&binary));
    assert_eq!(output.status.code(), Some(38));
    cleanup_binary(&binary);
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
fn foreign_declarations_cannot_capture_intrinsic_names_or_bypass_ffi() {
    let capture_source = r#"
foreign "C" fn i32(x: i64) -> i32;
fn main() -> i32 { i32(7i64) }
"#;
    let module = parse(capture_source).unwrap();
    let error = typecheck(&module).unwrap_err().to_string();
    assert!(error.contains("may not capture intrinsic function names"), "unexpected error: {error}");

    for name in ["i64", "len", "array", "concat", "substring", "byte_string", "bytepack", "print", "sys_openat"] {
        let source = format!("foreign \"C\" fn {name}() -> i32;\nfn main() -> i32 with ffi {{ 0 }}\n");
        let module = parse(&source).unwrap();
        let error = typecheck(&module).unwrap_err().to_string();
        assert!(error.contains("may not capture intrinsic function names"), "{name}: unexpected error: {error}");
    }
    assert!(parse("foreign \"C\" fn tuple() -> i32;\n").is_err(), "keyword intrinsics must not even parse as foreign names");
}

#[test]
fn canonical_module_identity_includes_foreign_signatures() {
    let base = parse("foreign \"C\" fn heme_add(a: i32, b: i32) -> i32;\nfn main() -> i32 with ffi { heme_add(1, 2) }\n").unwrap();
    let changed_param = parse("foreign \"C\" fn heme_add(a: i64, b: i32) -> i32;\nfn main() -> i32 with ffi { heme_add(1i64, 2) }\n").unwrap();
    let changed_return = parse("foreign \"C\" fn heme_add(a: i32, b: i32) -> i64;\nfn main() -> i32 with ffi { i32(heme_add(1, 2)) }\n").unwrap();
    let canonical = canonical_module(&base);
    assert!(canonical.contains("\"foreigns\""), "foreigns must be represented: {canonical}");
    assert!(canonical.contains("\"abi\":\"C\""), "foreign ABI must be represented: {canonical}");
    assert_ne!(canonical, canonical_module(&changed_param));
    assert_ne!(canonical, canonical_module(&changed_return));
}

#[test]
fn codebase_ingestion_and_semantic_merge_reject_foreign_declarations() {
    let foreign_source = "foreign \"C\" fn heme_add(a: i32, b: i32) -> i32;\nfn main() -> i32 with ffi { heme_add(1, 2) }\n";
    let db = temp_path("foreign-codebase.db");
    let conn = connect(&db).unwrap();
    let error = ingest_source(&conn, &PathBuf::from("foreign.heme"), foreign_source)
        .unwrap_err()
        .to_string();
    assert!(error.contains("does not yet support foreign declarations"), "unexpected error: {error}");
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM defs", [], |row| row.get(0)).unwrap();
    assert_eq!(count, 0, "rejected foreign modules must not be partially ingested");
    let _ = fs::remove_file(&db);

    let error = merge_sources("", foreign_source, "").unwrap_err().to_string();
    assert!(error.contains("does not yet support modules containing foreign declarations"), "unexpected error: {error}");
}

#[test]
fn llvm_rejects_foreign_generated_symbol_collisions_before_linking() {
    let cases = [
        ("heme_helper", "fn helper() -> i32 { 1 }\n", "collides with generated symbol"),
        ("heme_user_main", "", "reserved runtime/generated symbol"),
        ("heme_tls", "", "reserved runtime/generated symbol"),
        ("heme_envp", "", "reserved runtime/generated symbol"),
        ("heme_rt_malloc", "", "reserved runtime/generated symbol"),
        ("memcpy", "", "reserved runtime/generated symbol"),
        ("memset", "", "reserved runtime/generated symbol"),
        ("memmove", "", "reserved runtime/generated symbol"),
        ("abort", "", "reserved runtime/generated symbol"),
    ];
    for (foreign_name, helper, expected) in cases {
        let source = format!(
            "foreign \"C\" fn {foreign_name}() -> ptr;\n{helper}fn main() -> i32 with ffi {{ 0 }}\n"
        );
        let module = parse(&source).unwrap();
        typecheck(&module).unwrap();
        let error = compile_llvm_ir(&module).unwrap_err().to_string();
        assert!(error.contains(expected), "{foreign_name}: unexpected error: {error}");
    }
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
