use std::fs;
use std::path::PathBuf;
use std::process::Command;

use heme::codebase::{connect, ingest_source, merge_sources};
use heme::compiler::{compile_source_wasm, parse, typecheck};
use heme::native::write_native_executable;

fn temp_path(name: &str) -> PathBuf {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("heme-test-{}-{nonce}-{name}", std::process::id()))
}

#[test]
fn wasm_backend_emits_valid_module_header() {
    let source = r#"
fn fib(n: i32) -> i32 {
  if n < 2 { n } else { fib(n - 1) + fib(n - 2) }
}
fn main() -> i32 { fib(10) }
"#;
    let wasm = compile_source_wasm(source).unwrap();
    assert_eq!(&wasm[..8], b"\0asm\x01\0\0\0");
    assert!(wasm.len() < 200);
}

#[test]
fn native_backend_executes_static_elf() {
    let source = r#"
fn fib(n: i32) -> i32 {
  if n < 2 { n } else { fib(n - 1) + fib(n - 2) }
}
fn main() -> i32 { fib(10) }
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let path = temp_path("fib-native");
    write_native_executable(&module, &path).unwrap();
    let status = Command::new(&path).status().unwrap();
    let _ = fs::remove_file(&path);
    assert_eq!(status.code(), Some(55));
}

#[test]
fn effect_annotations_are_enforced_across_calls() {
    let rejected = r#"
fn io_action() -> i32 with io { 1 }
fn main() -> i32 { io_action() }
"#;
    let module = parse(rejected).unwrap();
    let error = typecheck(&module).unwrap_err().to_string();
    assert!(error.contains("requires effect io"));

    let accepted = r#"
fn io_action() -> i32 with io { 1 }
fn main() -> i32 with io { io_action() }
"#;
    let module = parse(accepted).unwrap();
    typecheck(&module).unwrap();
}

#[test]
fn native_backend_executes_bitwise_and_shift_operators() {
    let source = r#"
fn main() -> i32 {
  ((5 & 3) + (1 << 4)) - (8 >> 2)
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let path = temp_path("bits-native");
    write_native_executable(&module, &path).unwrap();
    let status = Command::new(&path).status().unwrap();
    let _ = fs::remove_file(&path);
    assert_eq!(status.code(), Some(15));
}

#[test]
fn native_backend_short_circuits_boolean_operators() {
    let source = r#"
fn main() -> i32 {
  let a = false && (1 / 0 == 0);
  let b = true || (1 / 0 == 0);
  if b { 7 } else { 9 }
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let path = temp_path("short-circuit-native");
    write_native_executable(&module, &path).unwrap();
    let status = Command::new(&path).status().unwrap();
    let _ = fs::remove_file(&path);
    assert_eq!(status.code(), Some(7));
}

#[test]
fn semantic_merge_combines_independent_additions() {
    let base = "fn main() -> i32 { 1 }\n";
    let ours = "fn main() -> i32 { 1 }\n\nfn ours() -> i32 { 2 }\n";
    let theirs = "fn main() -> i32 { 1 }\n\nfn theirs() -> i32 { 3 }\n";
    let (merged, conflicts) = merge_sources(base, ours, theirs).unwrap();
    assert!(conflicts.is_empty());
    assert!(merged.contains("fn ours()"));
    assert!(merged.contains("fn theirs()"));
}

#[test]
fn semantic_merge_combines_independent_statement_edits() {
    let base = "fn combined() -> i32 { let x = 1; let y = 10; x + y }\nfn main() -> i32 { combined() }\n";
    let ours = "fn combined() -> i32 { let x = 2; let y = 10; x + y }\nfn main() -> i32 { combined() }\n";
    let theirs = "fn combined() -> i32 { let x = 1; let y = 20; x + y }\nfn main() -> i32 { combined() }\n";
    let (merged, conflicts) = merge_sources(base, ours, theirs).unwrap();
    assert!(conflicts.is_empty());
    assert!(merged.contains("let x = 2;"));
    assert!(merged.contains("let y = 20;"));
    let module = parse(&merged).unwrap();
    typecheck(&module).unwrap();
}

#[test]
fn sqlite_codebase_ingests_content_addressed_definitions() {
    let db = temp_path("codebase.db");
    let conn = connect(&db).unwrap();
    let source_path = PathBuf::from("test.heme");
    let source = "fn main() -> i32 { 42 }\n";
    let hashes = ingest_source(&conn, &source_path, source).unwrap();
    assert_eq!(hashes.len(), 1);
    let name: String = conn.query_row(
        "SELECT name FROM defs WHERE hash=?1",
        [hashes[0].clone()],
        |row| row.get(0),
    ).unwrap();
    let _ = fs::remove_file(&db);
    assert_eq!(name, "main");
}
