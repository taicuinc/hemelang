use std::fs;
use std::path::PathBuf;
use std::process::{Command, ExitStatus, Output};

use heme::codebase::{connect, ingest_source, merge_sources};
use heme::llvm::{compile_llvm_ir, write_llvm_executable};
use heme::compiler::{canonical_module, compile_source_wasm, compile_wasm, lex, load_module, parse, typecheck};
use heme::native::{compile_native_elf, compile_native_elf_with_metadata, write_native_executable};

// Language and self-hosting tests need a runnable program. Keep the
// direct-ELF compilation check on Darwin and use LLVM to run the fixture.
// Tests of ELF execution itself stay on Linux.
fn write_host_fixture(
    module: &heme::compiler::ModuleAst,
    path: &std::path::Path,
) -> heme::llvm::Result<()> {
    if cfg!(target_os = "macos") {
        assert!(compile_native_elf(module)?.starts_with(b"\x7fELF"));
        let result = write_llvm_executable(module, path);
        let _ = fs::remove_file(path.with_extension("ll"));
        result
    } else {
        write_native_executable(module, path)
    }
}

fn run_executable(path: &PathBuf) -> ExitStatus {
    run_executable_with_args(path, &[])
}

fn run_executable_output(path: &PathBuf) -> Output {
    for attempt in 0..50 {
        match Command::new(path).output() {
            Err(error) if error.raw_os_error() == Some(26) && attempt < 49 => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            result => return result.unwrap(),
        }
    }
    unreachable!()
}

fn temp_path(name: &str) -> PathBuf {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("heme-test-{}-{nonce}-{name}", std::process::id()))
}


#[test]
fn llvm_backend_emits_scalar_control_flow_ir() {
    let module = parse(r#"
fn fib(n: i32) -> i32 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }
fn main() -> i32 { fib(10) }
"#).unwrap();
    typecheck(&module).unwrap();
    let ir = compile_llvm_ir(&module).unwrap();
    assert!(ir.contains("define internal i32 @heme_fib"));
    assert!(ir.contains("@heme_memo_fib"));
    assert!(ir.contains("define internal i32 @heme_impl_fib"));
    assert!(ir.contains("icmp slt i32"));
    assert!(ir.contains("call i32 @heme_fib"));
    let linux =
        heme::llvm::compile_llvm_ir_for_target(&module, heme::llvm::LlvmTarget::LinuxX86_64)
            .unwrap();
    assert!(linux.contains("define void @heme_start"));
    if cfg!(target_os = "macos") {
        assert!(ir.contains("define i32 @main("));
    } else {
        assert_eq!(ir, linux);
    }
}



#[test]
fn llvm_backend_executes_memoized_recursive_fib() {
    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let module = parse(r#"
fn fib(n: i32) -> i32 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }
fn main() -> i32 { fib(10) }
"#).unwrap();
    typecheck(&module).unwrap();
    let path = temp_path("llvm-memo-fib");
    write_llvm_executable(&module, &path).unwrap();
    let status = run_executable(&path);
    assert_eq!(status.code(), Some(55));
    let _ = fs::remove_file(&path);
    let _ = fs::remove_file(path.with_extension("ll"));
}


#[test]
fn llvm_backend_executes_scalar_arrays_and_slices() {
    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let module = parse(r#"
fn sumwide(xs: [i64]) -> i64 {
  let mut i = 0;
  let mut acc = 0i64;
  while i < len(xs) {
    acc = acc + xs[i];
    i = i + 1;
  }
  acc
}

fn main() -> i32 {
  let mut wide = array(3, 2i64);
  wide[1] = 20i64;
  let booleans = [true, false, true];
  let first = if booleans[0] { 1 } else { 0 };
  let third = if booleans[2] { 1 } else { 0 };
  i32(sumwide(wide)) + first + third + len(booleans)
}
"#).unwrap();
    typecheck(&module).unwrap();
    let path = temp_path("llvm-scalar-arrays");
    write_llvm_executable(&module, &path).unwrap();
    let status = run_executable(&path);
    assert_eq!(status.code(), Some(29));
    let _ = fs::remove_file(&path);
    let _ = fs::remove_file(path.with_extension("ll"));
}


#[test]
fn llvm_backend_executes_records_tuples_and_composite_arrays() {
    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let module = parse(r#"
fn pair(x: i32) -> (i32, i64, str) { tuple(x, 40i64, "hi") }
fn main() -> i32 {
  let p: (i32, i64, str) = pair(5);
  let record = { len: 3, wide: 30i64, kind: 7, tag: "id", start: 20 };
  let records = [{ v: 2 }, { v: 5 }];
  let pairs = [tuple(3, 4i64), tuple(5, 6i64)];
  record.kind + i32(record.wide) + len(record.tag) + records[1].v + pairs[0].0 + i32(p.1)
}
"#).unwrap();
    typecheck(&module).unwrap();
    let path = temp_path("llvm-composites");
    write_llvm_executable(&module, &path).unwrap();
    let status = run_executable(&path);
    assert_eq!(status.code(), Some(87));
    let _ = fs::remove_file(&path);
    let _ = fs::remove_file(path.with_extension("ll"));
}


#[test]
fn llvm_backend_executes_recursive_enums_and_matches() {
    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let module = parse(r#"
enum Tree {
  Leaf(i32),
  Node({ left: Tree, right: Tree })
}

fn sum_tree(t: Tree) -> i32 {
  match t {
    Tree::Leaf(x) => { x }
    Tree::Node(n) => { sum_tree(n.left) + sum_tree(n.right) }
  }
}

fn main() -> i32 {
  sum_tree(Tree::Node({ right: Tree::Leaf(10), left: Tree::Leaf(20) }))
}
"#).unwrap();
    typecheck(&module).unwrap();
    let path = temp_path("llvm-recursive-enums");
    write_llvm_executable(&module, &path).unwrap();
    let status = run_executable(&path);
    assert_eq!(status.code(), Some(30));
    let _ = fs::remove_file(&path);
    let _ = fs::remove_file(path.with_extension("ll"));
}

#[test]
fn llvm_backend_executes_args_strings_and_console_output() {
    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let module = parse(r#"
fn main() -> i32 with console, args {
  print(concat("ok\n", ""));
  if arg_count() < 2 { 1 } else { len(arg(1)) + arg(1)[0] - 48 }
}
"#).unwrap();
    typecheck(&module).unwrap();
    let path = temp_path("llvm-args-strings");
    write_llvm_executable(&module, &path).unwrap();
    let mut attempt = 0;
    let output = loop {
        match Command::new(&path).arg("5").output() {
            Ok(output) => break output,
            Err(error) if error.raw_os_error() == Some(26) && attempt < 50 => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(error) => panic!("failed to run LLVM executable: {error}"),
        }
    };
    assert_eq!(output.status.code(), Some(6));
    assert_eq!(output.stdout, b"ok
");
    let _ = fs::remove_file(&path);
    let _ = fs::remove_file(path.with_extension("ll"));
}


#[test]
fn llvm_backend_executes_file_and_byte_builtins() {
    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let module = parse(r#"
fn main() -> i32 with console, fs {
  let packed = bytepack([72, 101, 109, 101, 0]);
  write_file("data.bin", packed);
  print(byte_string(65));
  let reread = read_file("data.bin");
  len(reread) + reread[0] - 67
}
"#).unwrap();
    typecheck(&module).unwrap();
    let path = temp_path("llvm-file-bytes");
    write_llvm_executable(&module, &path).unwrap();
    let workdir = temp_path("llvm-file-bytes-cwd");
    fs::create_dir_all(&workdir).unwrap();
    let mut attempt = 0;
    let output = loop {
        match Command::new(&path).current_dir(&workdir).output() {
            Ok(output) => break output,
            Err(error) if error.raw_os_error() == Some(26) && attempt < 50 => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(error) => panic!("failed to run LLVM file executable: {error}"),
        }
    };
    assert_eq!(output.status.code(), Some(10));
    assert_eq!(output.stdout, b"A");
    assert_eq!(fs::read(workdir.join("data.bin")).unwrap(), b"Heme\0");
    let _ = fs::remove_dir_all(&workdir);
    let _ = fs::remove_file(&path);
    let _ = fs::remove_file(path.with_extension("ll"));
}


#[test]
fn llvm_backend_preserves_short_circuit_function_results() {
    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let module = parse(r#"
fn is_alpha(c: i32) -> bool {
  (c >= 65 && c <= 90) || (c >= 97 && c <= 122) || c == 95
}
fn main() -> i32 {
  let a = if is_alpha(102) { 1 } else { 0 };
  let s = "f";
  let b = if is_alpha(s[0]) { 1 } else { 0 };
  a * 10 + b
}
"#).unwrap();
    typecheck(&module).unwrap();
    let path = temp_path("llvm-shortcircuit");
    write_llvm_executable(&module, &path).unwrap();
    let status = run_executable(&path);
    assert_eq!(status.code(), Some(11));
    let _ = fs::remove_file(&path);
    let _ = fs::remove_file(path.with_extension("ll"));
}

#[test]
fn llvm_file_errors_trap_instead_of_silent_empty_results() {
    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let module = parse("fn main() -> i32 with fs { len(read_file(\"/definitely/missing/heme-file\")) }\n").unwrap();
    typecheck(&module).unwrap();
    let path = temp_path("llvm-missing-file");
    write_llvm_executable(&module, &path).unwrap();
    let status = run_executable(&path);
    let _ = fs::remove_file(&path);
    let _ = fs::remove_file(path.with_extension("ll"));
    assert_eq!(status.code(), Some(134));
}

#[test]
fn native_and_llvm_print_complete_large_strings() {
    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let module = parse(r#"
fn main() -> i32 with console {
  let mut s = "";
  let mut i = 0;
  while i < 100 {
    s = concat(s, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    i = i + 1;
  }
  print(s);
  len(s)
}
"#).unwrap();
    typecheck(&module).unwrap();

    let native = temp_path("large-print-native");
    write_native_executable(&module, &native).unwrap();
    if cfg!(target_os = "linux") {
        let native_output = Command::new(&native).output().unwrap();
        assert_eq!(native_output.status.code(), Some(10_000 % 256));
        assert_eq!(native_output.stdout, vec![b'a'; 10_000]);
    }
    let _ = fs::remove_file(&native);

    let llvm = temp_path("large-print-llvm");
    write_llvm_executable(&module, &llvm).unwrap();
    let llvm_output = Command::new(&llvm).output().unwrap();
    assert_eq!(llvm_output.status.code(), Some(10_000 % 256));
    assert_eq!(llvm_output.stdout, vec![b'a'; 10_000]);
    let _ = fs::remove_file(&llvm);
    let _ = fs::remove_file(llvm.with_extension("ll"));
}

#[test]
fn llvm_read_and_write_file_handle_large_regular_files() {
    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let input = temp_path("llvm-large-read-input");
    let output = temp_path("llvm-large-write-output");
    fs::write(&input, vec![b'a'; 1_500_037]).unwrap();
    let source = format!(
        "fn main() -> i32 with fs {{ let data = read_file(\"{}\"); write_file(\"{}\", data); len(read_file(\"{}\")) }}\n",
        input.display(), output.display(), output.display()
    );
    let module = parse(&source).unwrap();
    typecheck(&module).unwrap();
    let path = temp_path("llvm-large-file");
    write_llvm_executable(&module, &path).unwrap();
    let status = run_executable(&path);
    let written_len = fs::metadata(&output).map(|meta| meta.len()).unwrap_or(0);
    let _ = fs::remove_file(&input);
    let _ = fs::remove_file(&output);
    let _ = fs::remove_file(&path);
    let _ = fs::remove_file(path.with_extension("ll"));
    assert_eq!(written_len, 1_500_037);
    assert_eq!(status.code(), Some((1_500_037usize % 256) as i32));
}

#[test]
fn llvm_backend_compiles_selfhosted_wasm_driver() {
    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let module = load_module(&PathBuf::from("selfhost/wasm_driver.heme")).unwrap();
    typecheck(&module).unwrap();
    let stage = temp_path("llvm-wasm-driver");
    write_llvm_executable(&module, &stage).unwrap();
    let input = temp_path("llvm-wasm-input.heme");
    let output = temp_path("llvm-wasm-output.wasm");
    fs::write(&input, "fn main() -> i32 { 42 }
").unwrap();
    let status = Command::new(&stage).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    let wasm = fs::read(&output).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    assert_eq!(wasm.len(), 354);
    let _ = fs::remove_file(&input);
    let _ = fs::remove_file(&output);
    let _ = fs::remove_file(&stage);
    let _ = fs::remove_file(stage.with_extension("ll"));
}


fn run_executable_with_args(path: &std::path::Path, args: &[&std::ffi::OsStr]) -> ExitStatus {
    for attempt in 0..50 {
        match Command::new(path).args(args).status() {
            Err(error) if error.raw_os_error() == Some(26) && attempt < 49 => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            result => return result.unwrap(),
        }
    }
    unreachable!()
}

// Keep the Heme-written ELF compiler exercised on every host. On Darwin
// also compile the same input with the Heme-written LLVM driver, then run
// that Mach-O in the same assertions that execute the ELF on Linux.
fn compile_selfhosted_fixture(
    driver: &PathBuf,
    input: impl AsRef<std::path::Path>,
    output: &PathBuf,
) -> Output {
    let input = input.as_ref();
    let elf = run_command_output(driver, &[input.to_str().unwrap(), output.to_str().unwrap()]);
    if elf.status.success() {
        let bytes = fs::read(output).unwrap();
        assert!(
            bytes.starts_with(b"\x7fELF\x02\x01"),
            "expected 64-bit little-endian ELF"
        );
        assert_eq!(&bytes[18..20], &62u16.to_le_bytes(), "expected x86-64");
        #[cfg(target_os = "macos")]
        {
            let ir = temp_path("selfhost-fixture.ll");
            let llvm = Command::new(env!("CARGO_BIN_EXE_heme"))
                .args(["run", "selfhost/llvm_driver.heme", "--"])
                .arg(input)
                .arg(&ir)
                .args(["--target", host_llvm_target()])
                .output()
                .unwrap();
            assert!(llvm.status.success(), "{}: {llvm:?}", input.display());
            compile_selfhosted_host(&ir, output);
            fs::remove_file(ir).unwrap();
            assert_host_executable(output);
        }
    }
    elf
}

fn assert_host_executable(path: &std::path::Path) {
    if cfg!(target_os = "macos") {
        assert!(
            fs::read(path).unwrap().starts_with(b"\xcf\xfa\xed\xfe"),
            "expected Mach-O"
        );
    } else {
        assert_static_nolibc_elf(path);
    }
}

fn host_llvm_target() -> &'static str {
    match heme::llvm::LlvmTarget::host() {
        heme::llvm::LlvmTarget::MacOsArm64 => "macos-arm64",
        heme::llvm::LlvmTarget::MacOsX86_64 => "macos-x86_64",
        heme::llvm::LlvmTarget::LinuxX86_64 => "linux-x86_64",
        heme::llvm::LlvmTarget::LinuxX86_64Libc => "linux-x86_64-libc",
    }
}

fn compile_selfhosted_host(ir: &std::path::Path, binary: &std::path::Path) {
    if cfg!(target_os = "macos") {
        let arch = if cfg!(target_arch = "x86_64") {
            "x86_64"
        } else {
            "arm64"
        };
        let status = heme::llvm::toolchain_command("clang")
            .args(["-arch", arch, "-O3", "-Wno-override-module"])
            .arg(ir)
            .arg("-o")
            .arg(binary)
            .status()
            .unwrap();
        assert!(status.success());
    } else {
        compile_selfhosted_llvm_nolibc(ir, binary);
    }
}

fn compile_selfhosted_llvm_nolibc(ir: &std::path::Path, binary: &std::path::Path) {
    let status = heme::llvm::toolchain_command("clang")
        .arg("-O3")
        .arg("-nostdlib")
        .arg("-static")
        .arg("-Wl,-z,noseparate-code")
        .arg(ir)
        .arg("-o")
        .arg(binary)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
}

fn assert_static_nolibc_elf(binary: &std::path::Path) {
    let Ok(phdrs) = Command::new("readelf").arg("-lW").arg(binary).output() else {
        return;
    };
    assert!(phdrs.status.success(), "readelf -lW failed");
    let phdr_text = String::from_utf8_lossy(&phdrs.stdout);
    assert!(
        !phdr_text.contains("INTERP"),
        "expected static ELF without PT_INTERP:\n{phdr_text}"
    );
    assert!(
        !phdr_text.contains("DYNAMIC"),
        "expected static ELF without PT_DYNAMIC:\n{phdr_text}"
    );

    let dyn_out = Command::new("readelf").arg("-dW").arg(binary).output().unwrap();
    assert!(dyn_out.status.success(), "readelf -dW failed");
    let dyn_text = String::from_utf8_lossy(&dyn_out.stdout);
    assert!(
        !dyn_text.contains("(NEEDED)"),
        "expected no shared library dependencies:\n{dyn_text}"
    );
    assert!(
        !dyn_text.contains("libc.so"),
        "expected no libc dependency:\n{dyn_text}"
    );

    let syms_out = Command::new("readelf").arg("-sW").arg(binary).output().unwrap();
    assert!(syms_out.status.success(), "readelf -sW failed");
    let syms_text = String::from_utf8_lossy(&syms_out.stdout);
    for line in syms_text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 8 && cols[6] == "UND" {
            panic!("unexpected undefined symbol in static no-libc binary: {line}");
        }
    }
}

#[test]
fn self_hosted_llvm_backend_emits_scalar_control_flow() {
    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let module = load_module(&PathBuf::from("selfhost/llvm_driver.heme")).unwrap();
    typecheck(&module).unwrap();
    let stage = temp_path("selfhost-llvm-driver");
    write_llvm_executable(&module, &stage).unwrap();

    for (source, expected) in [
        ("fn fib(n: i32) -> i32 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }
fn main() -> i32 { fib(10) }
", 55),
        ("fn main() -> i32 { let mut i = 0; while i < 5 { i = i + 1; if i == 3 { break; } else { 0 }; } i }
", 3),
        ("fn alpha(c: i32) -> bool { (c >= 65 && c <= 90) || (c >= 97 && c <= 122) || c == 95 }
fn main() -> i32 { if alpha(102) { 42 } else { 1 } }
", 42),
        ("fn big(n: i64) -> i64 { n * 3i64 + 7i64 }
fn main() -> i32 { i32(big(20i64) - 7i64) }
", 60),
        ("fn main() -> i32 with console { let s = substring(\"abcdef\", 2, 3); let eq = if s == \"cde\" { 10 } else { 1 }; print(s); eq + len(s) + s[0] }
", 112),
        ("fn main() -> i32 { let xs = [4, 5, 6]; let mut ys = array(3, 7); ys[1] = 20; xs[0] + xs[1] + xs[2] + ys[0] + ys[1] + ys[2] + len(xs) }
", 52),
        ("fn token(kind: i32, start: i32, len: i32) -> { kind: i32, start: i32, len: i32, wide: i64, tag: str } { { len: len, wide: 30i64, kind: kind, tag: \"id\", start: start } }
fn main() -> i32 { let t: { tag: str, start: i32, kind: i32, len: i32, wide: i64 } = token(7, 20, 3); let p = tuple(5, 20i64, true); t.kind + i32(t.wide) + len(t.tag) + t.start + t.len + p.0 + i32(p.1) + (if p.2 { 1 } else { 0 }) }
", 88),
        ("enum Maybe { None, Some(i32) }
fn main() -> i32 { let x = Maybe::Some(41); match x { Maybe::Some(v) => { v + 1 } Maybe::None => { 7 } } }
", 42),
        ("enum Tree { Leaf(i32), Node({ left: Tree, right: Tree }) }
fn size(tree: Tree) -> i32 { match tree { Tree::Leaf(value) => { value } Tree::Node(node) => { size(node.left) + size(node.right) } } }
fn main() -> i32 { let leaf = Tree::Leaf(15); let mut trees = array(2, leaf); trees[1] = Tree::Node({ left: leaf, right: Tree::Leaf(9) }); size(trees[0]) + size(trees[1]) }
", 39),
        ("fn main() -> i32 { let packed = bytepack([72, 101, 109, 101, 0]); len(packed) + packed[0] - 67 }
", 10),
        ("fn say() -> unit with console { print(\"x\") }
fn main() -> i32 with console { say(); 42 }
", 42),
    ] {
        let input = temp_path("selfhost-llvm-input.heme");
        let ir = temp_path("selfhost-llvm-output.ll");
        let binary = temp_path("selfhost-llvm-output-bin");
        fs::write(&input, source).unwrap();
        let status = Command::new(&stage).arg(&input).arg(&ir).args(["--target", host_llvm_target()]).status().unwrap();
        assert_eq!(status.code(), Some(0));
        let ir_text = fs::read_to_string(&ir).unwrap();
        assert!(ir_text.contains("target triple"));
        compile_selfhosted_host(&ir, &binary);
        assert_host_executable(&binary);
        assert_eq!(run_executable(&binary).code(), Some(expected));
        let _ = fs::remove_file(&input);
        let _ = fs::remove_file(&ir);
        let _ = fs::remove_file(&binary);
    }

    let io_input = temp_path("selfhost-llvm-io-input");
    let io_copy = temp_path("selfhost-llvm-io-copy");
    fs::write(&io_input, "abc\n").unwrap();
    let io_source = format!("fn main() -> i32 with args, fs, console {{ let text = read_file(arg(1)); print(text); write_file(\"{}\", text); len(text) }}\n", io_copy.display());
    let input = temp_path("selfhost-llvm-io.heme");
    let ir = temp_path("selfhost-llvm-io.ll");
    let binary = temp_path("selfhost-llvm-io-bin");
    fs::write(&input, io_source).unwrap();
    assert_eq!(
        Command::new(&stage)
            .arg(&input)
            .arg(&ir)
            .args(["--target", host_llvm_target()])
            .status()
            .unwrap()
            .code(),
        Some(0)
    );
    compile_selfhosted_host(&ir, &binary);
    assert_host_executable(&binary);
    let output = Command::new(&binary).arg(&io_input).output().unwrap();
    assert_eq!(output.status.code(), Some(4));
    assert_eq!(output.stdout, b"abc\n");
    assert_eq!(fs::read(&io_copy).unwrap(), b"abc\n");
    let _ = fs::remove_file(&io_input);
    let _ = fs::remove_file(&io_copy);
    let _ = fs::remove_file(&input);
    let _ = fs::remove_file(&ir);
    let _ = fs::remove_file(&binary);

    for (input, expected) in [
        ("selfhost/lexer_test.heme", 47),
        ("selfhost/parser_test.heme", 16),
        ("selfhost/typecheck_test.heme", 0),
    ] {
        let ir = temp_path("selfhost-llvm-compiler-scale.ll");
        let binary = temp_path("selfhost-llvm-compiler-scale-bin");
        assert_eq!(
            Command::new(&stage)
                .arg(input)
                .arg(&ir)
                .args(["--target", host_llvm_target()])
                .status()
                .unwrap()
                .code(),
            Some(0)
        );
        compile_selfhosted_host(&ir, &binary);
        assert_host_executable(&binary);
        assert_eq!(run_executable(&binary).code(), Some(expected));
        let _ = fs::remove_file(&ir);
        let _ = fs::remove_file(&binary);
    }

    let simple_input = temp_path("selfhost-llvm-simple.heme");
    fs::write(&simple_input, "fn main() -> i32 { 42 }\n").unwrap();

    let wasm_ir = temp_path("selfhost-llvm-wasm-driver.ll");
    let wasm_stage = temp_path("selfhost-llvm-wasm-driver-bin");
    let wasm_output = temp_path("selfhost-llvm-simple.wasm");
    assert_eq!(
        Command::new(&stage)
            .arg("selfhost/wasm_driver.heme")
            .arg(&wasm_ir)
            .args(["--target", host_llvm_target()])
            .status()
            .unwrap()
            .code(),
        Some(0)
    );
    compile_selfhosted_host(&wasm_ir, &wasm_stage);
    assert_host_executable(&wasm_stage);
    assert_eq!(Command::new(&wasm_stage).arg(&simple_input).arg(&wasm_output).status().unwrap().code(), Some(0));
    let wasm = fs::read(&wasm_output).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    assert_eq!(wasm.len(), 354);

    let native_ir = temp_path("selfhost-llvm-native-driver.ll");
    let native_stage = temp_path("selfhost-llvm-native-driver-bin");
    let native_output = temp_path("selfhost-llvm-simple-native");
    assert_eq!(
        Command::new(&stage)
            .arg("selfhost/compiler_driver.heme")
            .arg(&native_ir)
            .args(["--target", host_llvm_target()])
            .status()
            .unwrap()
            .code(),
        Some(0)
    );
    compile_selfhosted_host(&native_ir, &native_stage);
    assert_host_executable(&native_stage);
    assert_eq!(
        compile_selfhosted_fixture(&native_stage, &simple_input, &native_output)
            .status
            .code(),
        Some(0)
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(&native_output).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&native_output, permissions).unwrap();
    }
    assert_eq!(run_executable(&native_output).code(), Some(42));

    for path in [simple_input, wasm_ir, wasm_stage, wasm_output, native_ir, native_stage, native_output] {
        let _ = fs::remove_file(path);
    }

    let _ = fs::remove_file(&stage);
    let _ = fs::remove_file(stage.with_extension("ll"));
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "executes the self-hosted Linux toolchain"
)]
fn self_hosted_llvm_backend_uses_nolibc_mmap_allocator() {
    let module = load_module(&PathBuf::from("selfhost/llvm_driver.heme")).unwrap();
    typecheck(&module).unwrap();
    let stage = temp_path("selfhost-llvm-driver-native");
    write_native_executable(&module, &stage).unwrap();

    let ir = temp_path("selfhost-llvm-variants.ll");
    let status = Command::new(&stage)
        .arg("examples/variants.heme")
        .arg(&ir)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    let ir_text = fs::read_to_string(&ir).unwrap();
    assert!(ir_text.contains("define internal i64 @heme_rt_syscall("));
    assert!(ir_text.contains("define internal i8* @heme_rt_malloc("));
    assert!(ir_text.contains("call i8* @heme_rt_malloc("));
    assert!(!ir_text.contains("declare i8* @malloc"));
    assert!(!ir_text.contains("@malloc("));

    let _ = fs::remove_file(&ir);
    let _ = fs::remove_file(&stage);
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "executes the self-hosted Linux toolchain"
)]
fn self_hosted_llvm_backend_emits_nolibc_syscall_runtime_and_preserves_fixed_point() {
    let llvm_driver = load_module(&PathBuf::from("selfhost/llvm_driver.heme")).unwrap();
    typecheck(&llvm_driver).unwrap();
    let stage1 = temp_path("selfhost-llvm-nolibc-stage1");
    write_native_executable(&llvm_driver, &stage1).unwrap();
    assert_static_nolibc_elf(&stage1);

    let compiler_driver = load_module(&PathBuf::from("selfhost/compiler_driver.heme")).unwrap();
    typecheck(&compiler_driver).unwrap();
    let native_driver = temp_path("selfhost-native-driver-for-llvm");
    write_native_executable(&compiler_driver, &native_driver).unwrap();
    let stage2 = temp_path("selfhost-llvm-nolibc-stage2");
    let status = run_executable_with_args(
        &native_driver,
        &[
            std::ffi::OsStr::new("selfhost/llvm_driver.heme"),
            stage2.as_os_str(),
        ],
    );
    assert_eq!(status.code(), Some(0));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(&stage2).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&stage2, permissions).unwrap();
    }
    assert_static_nolibc_elf(&stage2);

    let ir1 = temp_path("selfhost-llvm-nolibc-stage1.ll");
    let ir2 = temp_path("selfhost-llvm-nolibc-stage2.ll");
    assert_eq!(
        run_executable_with_args(
            &stage1,
            &[
                std::ffi::OsStr::new("examples/variants.heme"),
                ir1.as_os_str(),
            ],
        )
        .code(),
        Some(0)
    );
    assert_eq!(
        run_executable_with_args(
            &stage2,
            &[
                std::ffi::OsStr::new("examples/variants.heme"),
                ir2.as_os_str(),
            ],
        )
        .code(),
        Some(0)
    );

    let ir1_text = fs::read_to_string(&ir1).unwrap();
    let ir2_text = fs::read_to_string(&ir2).unwrap();
    assert_eq!(ir1_text, ir2_text, "stage-1 and stage-2 emitted IR must match byte-for-byte");

    for line in ir1_text.lines() {
        assert!(
            !line.starts_with("declare "),
            "unexpected external declaration in no-libc IR: {line}"
        );
    }
    for forbidden in [
        "@malloc(",
        "call i32 @memcmp(",
        "call i64 @strlen(",
        "@write(",
        "@fopen(",
        "@fclose(",
        "@fseek(",
        "@ftell(",
        "@fread(",
        "@fwrite(",
        "@llvm.trap(",
        "define i32 @main(",
    ] {
        assert!(
            !ir1_text.contains(forbidden),
            "emitted IR must not reference libc/CRT symbol `{forbidden}`"
        );
    }
    for required in [
        "module asm \".globl _start\\0A_start:",
        "define void @heme_start(i64 %argc64, i8** %argv)",
        "define internal i32 @heme_user_main()",
        "define internal i64 @heme_rt_syscall(",
        "define internal void @heme_rt_abort()",
        "define internal i8* @heme_rt_malloc(",
        "attributes #0 = { noinline nobuiltin }",
        "define i8* @memcpy(",
        "define i8* @memset(",
        "define i8* @memmove(",
        "define i64 @strlen(",
        "define i32 @memcmp(",
        "define internal void @heme_rt_memcpy(",
        "define internal i64 @heme_rt_strlen(",
        "%byte = load volatile i8, i8* %ptr",
        "define internal i32 @heme_rt_memcmp(",
        "call i64 @heme_rt_syscall(i64 231,",
        "call i64 @heme_rt_syscall(i64 9,",
        "call i64 @heme_rt_syscall(i64 257,",
        "call i64 @heme_rt_syscall(i64 8,",
        "call i64 @heme_rt_syscall(i64 0,",
        "call i64 @heme_rt_syscall(i64 1,",
        "call i64 @heme_rt_syscall(i64 3,",
    ] {
        assert!(
            ir1_text.contains(required),
            "expected no-libc runtime symbol/syscall `{required}` in emitted IR"
        );
    }

    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_ok()
    {
        let bin = temp_path("selfhost-llvm-nolibc-variants-bin");
        compile_selfhosted_llvm_nolibc(&ir1, &bin);
        assert_static_nolibc_elf(&bin);
        assert_eq!(run_executable(&bin).code(), Some(30));
        let _ = fs::remove_file(&bin);
    }

    // User functions whose names match runtime helpers must not collide with runtime symbols.
    let collide_src = temp_path("selfhost-llvm-collide.heme");
    let collide_ir = temp_path("selfhost-llvm-collide.ll");
    fs::write(
        &collide_src,
        "fn user_main() -> i32 { 10 }\nfn start() -> i32 { 20 }\nfn rt_abort() -> i32 { 3 }\nfn rt_strlen() -> i32 { 4 }\nfn main() -> i32 { user_main() + start() + rt_abort() + rt_strlen() }\n",
    )
    .unwrap();
    assert_eq!(
        run_executable_with_args(&stage1, &[collide_src.as_os_str(), collide_ir.as_os_str()]).code(),
        Some(0)
    );
    let collide_text = fs::read_to_string(&collide_ir).unwrap();
    for expected_fn in [
        "define internal i32 @heme_fn_user_main()",
        "define internal i32 @heme_fn_start()",
        "define internal i32 @heme_fn_rt_abort()",
        "define internal i32 @heme_fn_rt_strlen()",
        "define internal i32 @heme_user_main()",
        "define void @heme_start(",
    ] {
        assert!(
            collide_text.contains(expected_fn),
            "expected `{expected_fn}` in emitted IR"
        );
    }

    // Non-empty module without main must fail rather than emit IR without _start.
    let no_main_src = temp_path("selfhost-llvm-no-main.heme");
    let no_main_ir = temp_path("selfhost-llvm-no-main.ll");
    fs::write(&no_main_src, "fn helper() -> i32 { 1 }\n").unwrap();
    assert_ne!(
        run_executable_with_args(&stage1, &[no_main_src.as_os_str(), no_main_ir.as_os_str()]).code(),
        Some(0)
    );

    // Non-i32/non-unit main must fail rather than emit a mismatched call from @heme_start.
    let str_main_src = temp_path("selfhost-llvm-str-main.heme");
    let str_main_ir = temp_path("selfhost-llvm-str-main.ll");
    fs::write(&str_main_src, "fn main() -> str { \"hi\" }\n").unwrap();
    assert_ne!(
        run_executable_with_args(&stage1, &[str_main_src.as_os_str(), str_main_ir.as_os_str()]).code(),
        Some(0)
    );

    for path in [
        stage1,
        native_driver,
        stage2,
        ir1,
        ir2,
        collide_src,
        collide_ir,
        no_main_src,
        no_main_ir,
        str_main_src,
        str_main_ir,
    ] {
        let _ = fs::remove_file(path);
    }
}

fn assert_all_allocas_in_entry_blocks(ir_text: &str, label: &str) {
    let mut in_entry = false;
    let mut entry_allocas = 0usize;
    let mut current_fn = "";
    for (lineno, line) in ir_text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("define ") {
            current_fn = trimmed;
            in_entry = false;
        } else if trimmed == "entry:" {
            in_entry = true;
        } else if trimmed.ends_with(':') && !trimmed.starts_with(';') {
            in_entry = false;
        } else if trimmed.starts_with('%') && trimmed.contains("= alloca ") {
            assert!(
                in_entry,
                "{label}: non-entry alloca at line {} in `{current_fn}`: `{trimmed}`",
                lineno + 1
            );
            entry_allocas += 1;
        }
    }
    assert!(
        entry_allocas > 0,
        "{label}: expected entry-block allocas in emitted IR"
    );
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "executes the self-hosted Linux toolchain"
)]
fn self_hosted_llvm_backend_hoists_allocas_and_reaches_compiler_scale_fixed_point() {
    let llvm_driver = load_module(&PathBuf::from("selfhost/llvm_driver.heme")).unwrap();
    typecheck(&llvm_driver).unwrap();
    let stage1 = temp_path("selfhost-llvm-alloca-stage1");
    write_native_executable(&llvm_driver, &stage1).unwrap();

    let tc_ir = temp_path("selfhost-llvm-alloca-tc.ll");
    let driver_ir = temp_path("selfhost-llvm-alloca-driver.ll");
    assert_eq!(
        run_executable_with_args(
            &stage1,
            &[
                std::ffi::OsStr::new("selfhost/typecheck_test.heme"),
                tc_ir.as_os_str(),
            ],
        )
        .code(),
        Some(0)
    );
    assert_eq!(
        run_executable_with_args(
            &stage1,
            &[
                std::ffi::OsStr::new("selfhost/llvm_driver.heme"),
                driver_ir.as_os_str(),
            ],
        )
        .code(),
        Some(0)
    );

    let tc_ir_text = fs::read_to_string(&tc_ir).unwrap();
    let driver_ir_text = fs::read_to_string(&driver_ir).unwrap();
    assert_all_allocas_in_entry_blocks(&tc_ir_text, "selfhost/typecheck_test.heme");
    assert_all_allocas_in_entry_blocks(&driver_ir_text, "selfhost/llvm_driver.heme");
    assert!(
        driver_ir_text.contains("\"={rdi},={rsi},={rcx},{rdi},{rsi},{rcx},~{memory},~{flags}\""),
        "@memcpy inline asm must declare rdi/rsi/rcx outputs so %dst is preserved"
    );
    assert!(
        driver_ir_text.contains("\"={rdi},={rcx},{rdi},{eax},{rcx},~{memory},~{flags}\""),
        "@memset inline asm must declare rdi/rcx outputs so %dst is preserved"
    );

    let mut cleanup = vec![stage1.clone(), tc_ir.clone(), driver_ir.clone()];

    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_ok()
    {
        // Compile selfhost/llvm_driver.heme at -O0: non-entry allocas inside loops (e.g. sb_finish)
        // previously overflowed the 8 MiB stack with SIGSEGV on compiler-scale inputs.
        let stage2_o0 = temp_path("selfhost-llvm-alloca-stage2-o0");
        let status = heme::llvm::toolchain_command("clang")
            .args([
                "-O0",
                "-nostdlib",
                "-static",
                "-Wl,-z,noseparate-code",
                "-Wno-override-module",
            ])
            .arg(&driver_ir)
            .arg("-o")
            .arg(&stage2_o0)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(0));
        assert_static_nolibc_elf(&stage2_o0);
        cleanup.push(stage2_o0.clone());

        let tc_ir_from_o0 = temp_path("selfhost-llvm-alloca-tc-from-o0.ll");
        let driver_ir_from_o0 = temp_path("selfhost-llvm-alloca-driver-from-o0.ll");
        cleanup.push(tc_ir_from_o0.clone());
        cleanup.push(driver_ir_from_o0.clone());

        assert_eq!(
            run_executable_with_args(
                &stage2_o0,
                &[
                    std::ffi::OsStr::new("selfhost/typecheck_test.heme"),
                    tc_ir_from_o0.as_os_str(),
                ],
            )
            .code(),
            Some(0)
        );
        assert_eq!(
            fs::read_to_string(&tc_ir_from_o0).unwrap(),
            tc_ir_text,
            "self-hosted LLVM -O0 stage-2 IR for typecheck_test.heme must match stage-1 byte-for-byte"
        );

        assert_eq!(
            run_executable_with_args(
                &stage2_o0,
                &[
                    std::ffi::OsStr::new("selfhost/llvm_driver.heme"),
                    driver_ir_from_o0.as_os_str(),
                ],
            )
            .code(),
            Some(0)
        );
        assert_eq!(
            fs::read_to_string(&driver_ir_from_o0).unwrap(),
            driver_ir_text,
            "self-hosted LLVM -O0 stage-2 IR for llvm_driver.heme must match stage-1 byte-for-byte"
        );

        // Tight 600k-iteration loop exercising let, if, &&, and match allocas at -O0.
        let loop_src = temp_path("selfhost-llvm-loop-alloca.heme");
        let loop_ir = temp_path("selfhost-llvm-loop-alloca.ll");
        let loop_bin = temp_path("selfhost-llvm-loop-alloca-bin");
        cleanup.push(loop_src.clone());
        cleanup.push(loop_ir.clone());
        cleanup.push(loop_bin.clone());
        fs::write(
            &loop_src,
            "enum Step { Zero, Add(i32) }\nfn main() -> i32 {\n  let mut i = 0;\n  let mut acc = 0;\n  let step = Step::Add(1);\n  while i < 600000 {\n    let inc = if i >= 0 && i < 600000 {\n      match step {\n        Step::Zero => { 0 }\n        Step::Add(v) => { v }\n      }\n    } else {\n      0\n    };\n    acc = (acc + inc) % 97;\n    i = i + 1;\n  }\n  acc\n}\n",
        )
        .unwrap();
        assert_eq!(
            run_executable_with_args(&stage2_o0, &[loop_src.as_os_str(), loop_ir.as_os_str()])
                .code(),
            Some(0)
        );
        assert_all_allocas_in_entry_blocks(
            &fs::read_to_string(&loop_ir).unwrap(),
            "loop-alloca-stress",
        );
        let loop_clang = heme::llvm::toolchain_command("clang")
            .args([
                "-O0",
                "-nostdlib",
                "-static",
                "-Wl,-z,noseparate-code",
                "-Wno-override-module",
            ])
            .arg(&loop_ir)
            .arg("-o")
            .arg(&loop_bin)
            .status()
            .unwrap();
        assert_eq!(loop_clang.code(), Some(0));
        assert_eq!(run_executable(&loop_bin).code(), Some(600000 % 97));
    }

    for path in cleanup {
        let _ = fs::remove_file(path);
    }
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
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    assert!(wasm.len() < 200);
}

#[test]
fn modules_import_relative_files_once() {
    let dir = temp_path("module-dir");
    fs::create_dir_all(dir.join("lib")).unwrap();
    fs::write(dir.join("lib/math.heme"), r#"
fn square(x: i32) -> i32 { x * x }
"#).unwrap();
    fs::write(dir.join("main.heme"), r#"
import "lib/math";
import "lib/math.heme";

fn main() -> i32 { square(4) + 5 }
"#).unwrap();

    let module = load_module(&dir.join("main.heme")).unwrap();
    assert_eq!(module.functions.len(), 2);
    typecheck(&module).unwrap();
    let native = temp_path("module-native");
    write_host_fixture(&module, &native).unwrap();
    let status = run_executable(&native);
    let _ = fs::remove_file(&native);
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(status.code(), Some(21));
}

#[test]
fn circular_imports_are_rejected() {
    let dir = temp_path("cycle-dir");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("a.heme"), "import \"b\";\nfn a() -> i32 { 1 }\n").unwrap();
    fs::write(dir.join("b.heme"), "import \"a\";\nfn b() -> i32 { 2 }\n").unwrap();
    let error = load_module(&dir.join("a.heme")).unwrap_err().to_string();
    let _ = fs::remove_dir_all(&dir);
    assert!(error.contains("circular import"));
}

struct Elf64Phdr {
    p_type: u32,
    p_flags: u32,
    p_offset: u64,
    p_vaddr: u64,
    p_filesz: u64,
    p_memsz: u64,
    p_align: u64,
}

fn parse_elf64_phdrs(elf: &[u8]) -> (u64, Vec<Elf64Phdr>) {
    assert_eq!(&elf[0..4], b"\x7fELF");
    assert_eq!(elf[4], 2, "expected ELF64");
    let e_entry = u64::from_le_bytes(elf[24..32].try_into().unwrap());
    let e_phoff = u64::from_le_bytes(elf[32..40].try_into().unwrap()) as usize;
    let e_phentsize = u16::from_le_bytes(elf[54..56].try_into().unwrap()) as usize;
    let e_phnum = u16::from_le_bytes(elf[56..58].try_into().unwrap()) as usize;
    assert_eq!(e_phentsize, 56);
    let mut phdrs = Vec::with_capacity(e_phnum);
    for i in 0..e_phnum {
        let base = e_phoff + i * e_phentsize;
        phdrs.push(Elf64Phdr {
            p_type: u32::from_le_bytes(elf[base..base + 4].try_into().unwrap()),
            p_flags: u32::from_le_bytes(elf[base + 4..base + 8].try_into().unwrap()),
            p_offset: u64::from_le_bytes(elf[base + 8..base + 16].try_into().unwrap()),
            p_vaddr: u64::from_le_bytes(elf[base + 16..base + 24].try_into().unwrap()),
            p_filesz: u64::from_le_bytes(elf[base + 32..base + 40].try_into().unwrap()),
            p_memsz: u64::from_le_bytes(elf[base + 40..base + 48].try_into().unwrap()),
            p_align: u64::from_le_bytes(elf[base + 48..base + 56].try_into().unwrap()),
        });
    }
    (e_entry, phdrs)
}

#[test]
fn native_backend_reserves_compiler_scale_heap_virtual_memory() {
    let module = parse("fn main() -> i32 { 42 }\n").unwrap();
    typecheck(&module).unwrap();
    let elf = compile_native_elf(&module).unwrap();
    let (_, phdrs) = parse_elf64_phdrs(&elf);
    assert!(phdrs.iter().all(|p| (p.p_flags & 3) != 3), "no segment may be both writable and executable");
    let rw_load = phdrs
        .iter()
        .find(|p| p.p_type == 1 && p.p_flags == 6)
        .expect("expected RW PT_LOAD heap segment");
    assert_eq!(rw_load.p_filesz, 0, "heap segment should be zero-filled");
    assert!(rw_load.p_memsz >= 1024 * 1024 * 1024);
}

#[test]
fn native_backend_emits_hardened_non_rwx_elf_segments() {
    const PT_LOAD: u32 = 1;
    const PT_GNU_STACK: u32 = 0x6474_e551;
    const PF_X: u32 = 1;
    const PF_W: u32 = 2;
    const PF_R: u32 = 4;

    let rodata_source = r#"
fn main() -> i32 with console, args, fs {
  let msg = concat("heme-rodata-", arg(1));
  let mut xs = array(2, 10);
  xs[1] = 32;
  print(msg);
  print("\n");
  print(read_file("/proc/self/maps"));
  xs[0] + xs[1]
}
"#;
    let rodata_module = parse(rodata_source).unwrap();
    typecheck(&rodata_module).unwrap();
    let rodata_elf = compile_native_elf(&rodata_module).unwrap();
    let (e_entry, phdrs) = parse_elf64_phdrs(&rodata_elf);

    let loads: Vec<&Elf64Phdr> = phdrs.iter().filter(|p| p.p_type == PT_LOAD).collect();
    assert_eq!(loads.len(), 3, "expected RX, R, and RW PT_LOAD segments");
    assert_eq!(loads[0].p_flags, PF_R | PF_X);
    assert_eq!(loads[1].p_flags, PF_R);
    assert_eq!(loads[2].p_flags, PF_R | PF_W);

    for p in &phdrs {
        assert_ne!(p.p_flags & (PF_W | PF_X), PF_W | PF_X, "W^X violated");
    }
    let gnu_stack = phdrs.iter().find(|p| p.p_type == PT_GNU_STACK).expect("expected PT_GNU_STACK");
    assert_eq!(gnu_stack.p_flags, PF_R | PF_W);

    assert!(e_entry >= loads[0].p_vaddr && e_entry < loads[0].p_vaddr + loads[0].p_memsz);
    let mut prev_end_page = 0u64;
    for load in &loads {
        assert_eq!(load.p_align, 0x1000);
        assert_eq!(load.p_offset % load.p_align, load.p_vaddr % load.p_align);
        assert!(load.p_vaddr >= prev_end_page, "PT_LOAD segments must not overlap pages");
        prev_end_page = (load.p_vaddr + load.p_memsz + 0xfff) & !0xfff;
    }
    assert_eq!(loads[2].p_filesz, 0);
    assert!(loads[2].p_memsz >= 1024 * 1024 * 1024);

    let rodata_slice = &rodata_elf[loads[1].p_offset as usize..(loads[1].p_offset + loads[1].p_filesz) as usize];
    assert!(
        rodata_slice.windows(b"heme-rodata-".len()).any(|w| w == b"heme-rodata-"),
        "expected string literal in read-only PT_LOAD segment"
    );

    let rodata_path = temp_path("hardened-rodata");
    write_native_executable(&rodata_module, &rodata_path).unwrap();

    if let Ok(readelf) = Command::new("readelf").arg("-lW").arg(&rodata_path).output() {
        assert!(readelf.status.success());
        let text = String::from_utf8_lossy(&readelf.stdout);
        assert!(!text.contains("RWE"), "readelf reported RWX segment:\n{text}");
        let load_lines: Vec<&str> = text.lines().filter(|l| l.trim_start().starts_with("LOAD")).collect();
        assert_eq!(load_lines.len(), 3, "unexpected readelf LOAD lines:\n{text}");
        assert!(load_lines[0].contains(" R E "), "expected RX text segment:\n{text}");
        assert!(load_lines[1].contains(" R   "), "expected R rodata segment:\n{text}");
        assert!(load_lines[2].contains(" RW  "), "expected RW heap segment:\n{text}");
        assert!(
            text.lines().any(|l| l.trim_start().starts_with("GNU_STACK") && l.contains(" RW ")),
            "expected non-executable GNU_STACK:\n{text}"
        );
    }

    if cfg!(target_os = "linux") {
        let exec_out = Command::new(&rodata_path).arg("ok").output().unwrap();
        assert_eq!(exec_out.status.code(), Some(42));
        let stdout = String::from_utf8_lossy(&exec_out.stdout);
        assert!(
            stdout.starts_with("heme-rodata-ok\n"),
            "unexpected stdout: {stdout}"
        );
        assert!(
            stdout.contains("00400000-") && stdout.contains(" r-xp "),
            "expected r-xp text VMA:\n{stdout}"
        );
        assert!(
            stdout.contains(" r--p "),
            "expected r--p rodata VMA:\n{stdout}"
        );
        assert!(
            stdout.contains("00500000-") && stdout.contains(" rw-p "),
            "expected rw-p heap VMA:\n{stdout}"
        );
        assert!(
            !stdout.contains("rwxp"),
            "process had an rwxp VMA:\n{stdout}"
        );
    }
    let _ = fs::remove_file(&rodata_path);

    let pure_module = parse("fn main() -> i32 { 40 + 2 }\n").unwrap();
    typecheck(&pure_module).unwrap();
    let pure_elf = compile_native_elf(&pure_module).unwrap();
    let (_, pure_phdrs) = parse_elf64_phdrs(&pure_elf);
    let pure_loads: Vec<&Elf64Phdr> = pure_phdrs.iter().filter(|p| p.p_type == PT_LOAD).collect();
    assert_eq!(pure_loads.len(), 2, "program without strings should omit empty rodata segment");
    assert_eq!(pure_loads[0].p_flags, PF_R | PF_X);
    assert_eq!(pure_loads[1].p_flags, PF_R | PF_W);

    let pure_path = temp_path("hardened-pure");
    write_native_executable(&pure_module, &pure_path).unwrap();
    if cfg!(target_os = "linux") {
        assert_eq!(run_executable(&pure_path).code(), Some(42));
    }
    let _ = fs::remove_file(&pure_path);
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "executes the direct x86-64 Linux backend"
)]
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
    let status = run_executable(&path);
    let _ = fs::remove_file(&path);
    assert_eq!(status.code(), Some(55));
}

#[test]
fn effect_annotations_are_enforced_across_calls() {
    let rejected = r#"
fn io_action() -> i32 with console { 1 }
fn main() -> i32 { io_action() }
"#;
    let module = parse(rejected).unwrap();
    let error = typecheck(&module).unwrap_err().to_string();
    assert!(error.contains("requires effect console"));

    let accepted = r#"
fn io_action() -> i32 with console { 1 }
fn main() -> i32 with console { io_action() }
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
    write_host_fixture(&module, &path).unwrap();
    let status = run_executable(&path);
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
    write_host_fixture(&module, &path).unwrap();
    let status = run_executable(&path);
    let _ = fs::remove_file(&path);
    assert_eq!(status.code(), Some(7));
}

#[test]
fn native_backend_executes_break_and_continue() {
    let source = r#"
fn main() -> i32 {
  let mut i = 0;
  let mut acc = 0;
  while i < 10 {
    i = i + 1;
    if i == 3 { continue; } else { 0 };
    if i == 8 { break; } else { 0 };
    acc = acc + i;
  }
  acc
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let wasm = compile_source_wasm(source).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let path = temp_path("loop-control-native");
    write_host_fixture(&module, &path).unwrap();
    let status = run_executable(&path);
    let _ = fs::remove_file(&path);
    assert_eq!(status.code(), Some(25));

    let invalid = parse("fn main() -> i32 { break; }\n").unwrap();
    assert!(typecheck(&invalid).unwrap_err().to_string().contains("outside a loop"));
}

#[test]
fn native_read_file_reads_regular_files_larger_than_one_mib() {
    let input = temp_path("large-read-input");
    fs::write(&input, vec![b'a'; 1_500_037]).unwrap();
    let output = temp_path("large-write-output");
    let source = format!(
        "fn main() -> i32 with fs {{ let data = read_file(\"{}\"); write_file(\"{}\", data); len(read_file(\"{}\")) }}\n",
        input.display(), output.display(), output.display()
    );
    let module = parse(&source).unwrap();
    typecheck(&module).unwrap();
    let path = temp_path("large-read-native");
    write_host_fixture(&module, &path).unwrap();
    let status = run_executable(&path);
    let written_len = fs::metadata(&output).map(|meta| meta.len()).unwrap_or(0);
    let _ = fs::remove_file(&input);
    let _ = fs::remove_file(&output);
    let _ = fs::remove_file(&path);
    assert_eq!(written_len, 1_500_037);
    assert_eq!(status.code(), Some((1_500_037usize % 256) as i32));
}

#[test]
fn console_print_is_effectful_and_executes_natively() {
    let rejected_source = r#"
fn main() -> i32 {
  print("hello\n");
  0
}
"#;
    let rejected = parse(rejected_source).unwrap();
    assert!(typecheck(&rejected).unwrap_err().to_string().contains("requires effect console"));

    let source = r#"
fn main() -> i32 with console {
  print("hello from heme\n");
  7
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let wasm = compile_source_wasm(source).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let path = temp_path("print-native");
    write_host_fixture(&module, &path).unwrap();
    let output = run_executable_output(&path);
    let _ = fs::remove_file(&path);
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(output.stdout, b"hello from heme\n");
}

#[test]
fn arrays_execute_natively_and_validate_for_wasm() {
    let source = r#"
fn total(xs: [i32; 3]) -> i32 {
  len(xs) + xs[0] + xs[1] + xs[2]
}
fn main() -> i32 {
  let mut a: [i32; 3] = [1, 2, 3];
  a[1] = 7;
  total(a)
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let wasm = compile_source_wasm(source).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let path = temp_path("arrays-native");
    write_host_fixture(&module, &path).unwrap();
    let status = run_executable(&path);
    let _ = fs::remove_file(&path);
    assert_eq!(status.code(), Some(14));

    let immutable = parse("fn main() -> i32 { let a = [1]; a[0] = 2; 0 }\n").unwrap();
    assert!(typecheck(&immutable).unwrap_err().to_string().contains("immutable array"));
}

#[test]
fn strings_have_length_and_byte_indexing() {
    let source = r#"
fn main() -> i32 {
  let s = "abc";
  len(s) + s[0] + s[1]
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let wasm = compile_source_wasm(source).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let path = temp_path("string-index-native");
    write_host_fixture(&module, &path).unwrap();
    let status = run_executable(&path);
    let _ = fs::remove_file(&path);
    assert_eq!(status.code(), Some(198));

    let print_source = "fn main() -> i32 with console { print(\"a\\0b\"); 0 }\n";
    let print_module = parse(print_source).unwrap();
    typecheck(&print_module).unwrap();
    let print_path = temp_path("print-nul-native");
    write_host_fixture(&print_module, &print_path).unwrap();
    let output = run_executable_output(&print_path);
    let _ = fs::remove_file(&print_path);
    assert_eq!(output.stdout, b"a\0b");

    let equality_source = r#"
fn main() -> i32 {
  (if "abc" == "abd" { 1 } else { 0 }) +
  (if "abc" != "abd" { 2 } else { 0 }) +
  (if "abc" == "abc" { 4 } else { 0 })
}
"#;
    let equality_module = parse(equality_source).unwrap();
    typecheck(&equality_module).unwrap();
    let equality_wasm = compile_source_wasm(equality_source).unwrap();
    wasmparser::Validator::new().validate_all(&equality_wasm).unwrap();
    let equality_path = temp_path("string-equality-native");
    write_host_fixture(&equality_module, &equality_path).unwrap();
    let equality_status = run_executable(&equality_path);
    let _ = fs::remove_file(&equality_path);
    assert_eq!(equality_status.code(), Some(6));

    let array_equality = parse("fn main() -> i32 { if [1] == [1] { 1 } else { 0 } }\n").unwrap();
    assert!(typecheck(&array_equality).unwrap_err().to_string().contains("equality is not implemented"));
}

#[test]
fn concat_builds_dynamic_strings_with_correct_equality() {
    let source = r#"
fn main() -> i32 with console {
  let s = concat("hello, ", "heme\n");
  print(s);
  len(s) + s[0] + s[11]
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let wasm = compile_source_wasm(source).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let path = temp_path("concat-native");
    write_host_fixture(&module, &path).unwrap();
    let output = run_executable_output(&path);
    let _ = fs::remove_file(&path);
    assert_eq!(output.status.code(), Some(126));
    assert_eq!(output.stdout, b"hello, heme\n");

    let equality_source = r#"
fn main() -> i32 {
  if concat("ab", "c") == "abc" { 7 } else { 9 }
}
"#;
    let equality_module = parse(equality_source).unwrap();
    typecheck(&equality_module).unwrap();
    let equality_path = temp_path("concat-equality-native");
    write_host_fixture(&equality_module, &equality_path).unwrap();
    let status = run_executable(&equality_path);
    let _ = fs::remove_file(&equality_path);
    assert_eq!(status.code(), Some(7));
}

#[test]
fn native_i32_arithmetic_wraps_and_array_loads_sign_extend() {
    let source = r#"
fn main() -> i32 {
  let wrapped = 2147483647 + 1;
  let xs = [0 - 1];
  (if wrapped < 0 { 1 } else { 0 }) + (if xs[0] < 0 { 6 } else { 0 })
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    wasmparser::Validator::new().validate_all(&compile_source_wasm(source).unwrap()).unwrap();
    let path = temp_path("i32-wrap-native");
    write_host_fixture(&module, &path).unwrap();
    let status = run_executable(&path);
    let _ = fs::remove_file(&path);
    assert_eq!(status.code(), Some(7));
}

#[test]
fn heterogeneous_nested_tuple_fields_execute_natively() {
    let source = r#"
fn pair(x: i32) -> (i32, i64, str) {
  tuple(x, 40i64, "hi")
}

fn main() -> i32 {
  let p: (i32, i64, str) = pair(5);
  let nested: ((i32, i64, str), i32) = tuple(p, 2);
  nested.0.0 + i32(nested.0.1) + len(nested.0.2) + nested.1
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let wasm = compile_source_wasm(source).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let path = temp_path("tuple-native");
    write_host_fixture(&module, &path).unwrap();
    let status = run_executable(&path);
    let _ = fs::remove_file(&path);
    assert_eq!(status.code(), Some(49));
}

#[test]
fn structural_records_normalize_field_order_and_execute() {
    let source = r#"
fn token(kind: i32, start: i32, len: i32) -> { kind: i32, start: i32, len: i32, wide: i64, tag: str } {
  { len: len, wide: 30i64, kind: kind, tag: "id", start: start }
}

fn main() -> i32 {
  let t: { tag: str, start: i32, kind: i32, len: i32, wide: i64 } = token(7, 20, 3);
  let pair: ({ tag: str, start: i32, kind: i32, len: i32, wide: i64 }, i32) = tuple(t, 4);
  pair.0.kind + i32(pair.0.wide) + len(pair.0.tag) + pair.0.start + pair.0.len + pair.1
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let wasm = compile_source_wasm(source).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let path = temp_path("record-native");
    write_host_fixture(&module, &path).unwrap();
    let status = run_executable(&path);
    let _ = fs::remove_file(&path);
    assert_eq!(status.code(), Some(66));
}

#[test]
fn recursive_enums_and_exhaustive_match_execute_natively() {
    let source = r#"
enum Tree {
  Leaf(i32),
  Node({ left: Tree, right: Tree })
}

fn sum_tree(t: Tree) -> i32 {
  match t {
    Tree::Leaf(x) => { x }
    Tree::Node(n) => { sum_tree(n.left) + sum_tree(n.right) }
  }
}

fn main() -> i32 {
  sum_tree(Tree::Node({ right: Tree::Node({ right: Tree::Leaf(7), left: Tree::Leaf(3) }), left: Tree::Leaf(20) }))
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let wasm = compile_source_wasm(source).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let path = temp_path("enum-native");
    write_host_fixture(&module, &path).unwrap();
    let status = run_executable(&path);
    let _ = fs::remove_file(&path);
    assert_eq!(status.code(), Some(30));

    let missing = parse(r#"
enum Tree { Leaf(i32), Node({ left: Tree, right: Tree }) }
fn main() -> i32 {
  match Tree::Leaf(1) {
    Tree::Leaf(x) => { x }
  }
}
"#).unwrap();
    assert!(typecheck(&missing).unwrap_err().to_string().contains("non-exhaustive match"));
}

#[test]
fn i64_values_compile_to_native_and_valid_wasm() {
    let source = r#"
fn big(n: i64) -> i64 {
  n * 3i64 + 7i64
}

fn main() -> i32 {
  let x: i64 = big(20i64);
  let truncated = i32(4294967301i64);
  if x > 60i64 { i32(x - 7i64) - truncated + 5 } else { 1 }
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let wasm = compile_source_wasm(source).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let path = temp_path("i64-native");
    write_host_fixture(&module, &path).unwrap();
    let status = run_executable(&path);
    let _ = fs::remove_file(&path);
    assert_eq!(status.code(), Some(60));
}

#[test]
fn substring_copies_bounded_string_slices() {
    let source = r#"
fn main() -> i32 with console {
  let s = substring("hello world", 6, 5);
  print(concat(s, "\n"));
  len(s) + s[0] + s[4]
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let wasm = compile_source_wasm(source).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let path = temp_path("substring-native");
    write_host_fixture(&module, &path).unwrap();
    let output = run_executable_output(&path);
    let _ = fs::remove_file(&path);
    assert_eq!(output.status.code(), Some(224));
    assert_eq!(output.stdout, b"world\n");
}

#[test]
fn byte_strings_enable_integer_formatting_in_heme() {
    let source = r#"
fn int_to_string(n: i32) -> str {
  if n < 0 {
    concat("-", int_to_string(0 - n))
  } else {
    if n < 10 {
      byte_string(48 + n)
    } else {
      concat(int_to_string(n / 10), byte_string(48 + (n % 10)))
    }
  }
}
fn main() -> i32 with console {
  print(concat(int_to_string(12345), "\n"));
  len(int_to_string(0 - 678))
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let wasm = compile_source_wasm(source).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let path = temp_path("int-to-string-native");
    write_host_fixture(&module, &path).unwrap();
    let output = run_executable_output(&path);
    let _ = fs::remove_file(&path);
    assert_eq!(output.status.code(), Some(4));
    assert_eq!(output.stdout, b"12345\n");
}

#[test]
fn allocated_slices_support_dynamic_lengths_and_mutation() {
    let source = r#"
fn sum(xs: [i32]) -> i32 {
  let mut i = 0;
  let mut acc = 0;
  while i < len(xs) {
    acc = acc + xs[i];
    i = i + 1;
  }
  acc
}
fn main() -> i32 {
  let mut xs = array(4, 2);
  xs[3] = 5;
  sum(xs) + len(xs)
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let wasm = compile_source_wasm(source).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let path = temp_path("allocated-slices-native");
    write_host_fixture(&module, &path).unwrap();
    let status = run_executable(&path);
    let _ = fs::remove_file(&path);
    assert_eq!(status.code(), Some(15));

    let negative = parse("fn main() -> i32 { let xs = array(0 - 1, 0); len(xs) }\n").unwrap();
    typecheck(&negative).unwrap();
}

#[test]
fn slices_accept_any_fixed_array_and_support_len_indexing() {
    let source = r#"
fn sum(xs: [i32]) -> i32 {
  let mut i = 0;
  let mut acc = 0;
  while i < len(xs) {
    acc = acc + xs[i];
    i = i + 1;
  }
  acc
}
fn main() -> i32 {
  let a = [1, 2, 3];
  let b = [4, 5, 6, 7];
  sum(a) + sum(b)
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let wasm = compile_source_wasm(source).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let path = temp_path("slices-native");
    write_host_fixture(&module, &path).unwrap();
    let status = run_executable(&path);
    let _ = fs::remove_file(&path);
    assert_eq!(status.code(), Some(28));

    let mutate_slice = parse("fn bad(xs: [i32]) -> i32 { let mut ys = xs; ys[0] = 9; 0 }\nfn main() -> i32 { bad([1]) }\n").unwrap();
    assert!(typecheck(&mutate_slice).unwrap_err().to_string().contains("mutable array memory"));
}

#[test]
fn read_file_requires_fs_effect_and_reads_native_files() {
    let input = temp_path("read-file-input.txt");
    let contents = "heme compiler input\nwith exactly forty chars\n";
    fs::write(&input, contents).unwrap();
    let source = format!(r#"
fn main() -> i32 with fs {{
  len(read_file("{}"))
}}
"#, input.display());
    let module = parse(&source).unwrap();
    typecheck(&module).unwrap();
    let wasm = compile_source_wasm(&source).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let path = temp_path("read-file-native");
    write_host_fixture(&module, &path).unwrap();
    let status = run_executable(&path);
    let _ = fs::remove_file(&path);
    let _ = fs::remove_file(&input);
    assert_eq!(status.code(), Some(contents.len() as i32));

    let output = temp_path("write-file-output.bin");
    let write_source = format!(r#"
fn main() -> i32 with fs {{
  write_file("{}", "abc123");
  len(read_file("{}"))
}}
"#, output.display(), output.display());
    let write_module = parse(&write_source).unwrap();
    typecheck(&write_module).unwrap();
    let wasm = compile_source_wasm(&write_source).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let write_exe = temp_path("write-file-native");
    write_host_fixture(&write_module, &write_exe).unwrap();
    let status = run_executable(&write_exe);
    assert_eq!(fs::read_to_string(&output).unwrap(), "abc123");
    let _ = fs::remove_file(&output);
    let _ = fs::remove_file(&write_exe);
    assert_eq!(status.code(), Some(6));

    let missing_effect = parse("fn main() -> i32 { len(read_file(\"x\")) }\n").unwrap();
    assert!(typecheck(&missing_effect).unwrap_err().to_string().contains("requires effect fs"));
}

#[test]
fn homogeneous_arrays_support_records_enums_and_i64_elements() {
    let source = r#"
enum Tree {
  Leaf(i32),
  Node({ left: Tree, right: Tree })
}

fn tag(t: Tree) -> i32 {
  match t {
    Tree::Leaf(x) => { x }
    Tree::Node(n) => { tag(n.left) + tag(n.right) }
  }
}

fn first_tree(xs: [Tree]) -> Tree {
  xs[0]
}

fn main() -> i32 {
  let mut trees = array(2, Tree::Leaf(0));
  trees[0] = Tree::Leaf(20);
  trees[1] = Tree::Node({ left: Tree::Leaf(3), right: Tree::Leaf(4) });
  let records = [{ v: 2 }, { v: 5 }];
  let mut wide = array(2, 0i64);
  wide[0] = 2i64;
  wide[1] = 3i64;
  tag(first_tree(trees)) + tag(trees[1]) + records[0].v + records[1].v + i32(wide[0] + wide[1])
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let wasm = compile_source_wasm(source).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let path = temp_path("typed-arrays-native");
    write_host_fixture(&module, &path).unwrap();
    let status = run_executable(&path);
    let _ = fs::remove_file(&path);
    assert_eq!(status.code(), Some(39));
}

#[test]
fn self_hosted_lexer_lexes_fibonacci_fixture() {
    let module = load_module(&PathBuf::from("selfhost/lexer_test.heme")).unwrap();
    typecheck(&module).unwrap();
    let wasm = compile_wasm(&module).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let path = temp_path("selfhost-lexer-native");
    write_host_fixture(&module, &path).unwrap();
    let status = run_executable(&path);
    let _ = fs::remove_file(&path);
    let expected = lex(&fs::read_to_string("examples/fib.heme").unwrap())
        .unwrap()
        .len() as i32;
    assert_eq!(status.code(), Some(expected));
}

#[test]
fn self_hosted_parser_builds_fibonacci_ast() {
    let module = load_module(&PathBuf::from("selfhost/parser_test.heme")).unwrap();
    typecheck(&module).unwrap();
    let wasm = compile_wasm(&module).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let path = temp_path("selfhost-parser-native");
    write_host_fixture(&module, &path).unwrap();
    let status = run_executable(&path);
    let _ = fs::remove_file(&path);
    assert_eq!(status.code(), Some(16));
}

#[test]
fn self_hosted_parser_parses_examples_and_itself() {
    let module = load_module(&PathBuf::from("selfhost/parser_examples_test.heme")).unwrap();
    typecheck(&module).unwrap();
    let wasm = compile_wasm(&module).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let path = temp_path("selfhost-parser-examples-native");
    write_host_fixture(&module, &path).unwrap();
    let output = run_executable_output(&path);
    let _ = fs::remove_file(&path);
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout.matches("OK ").count(), 18);
    assert!(stdout.contains("OK selfhost/parser.heme"));
}

#[test]
fn self_hosted_typechecker_accepts_examples_and_rejects_errors() {
    let module = load_module(&PathBuf::from("selfhost/typecheck_test.heme")).unwrap();
    typecheck(&module).unwrap();
    let wasm = compile_wasm(&module).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let path = temp_path("selfhost-typecheck-native");
    write_host_fixture(&module, &path).unwrap();
    let output = run_executable_output(&path);
    let _ = fs::remove_file(&path);
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("OK selfhost/typecheck.heme"));

    let negative = load_module(&PathBuf::from("selfhost/typecheck_negative_test.heme")).unwrap();
    typecheck(&negative).unwrap();
    let negative_path = temp_path("selfhost-typecheck-negative-native");
    write_host_fixture(&negative, &negative_path).unwrap();
    let output = run_executable_output(&negative_path);
    let _ = fs::remove_file(&negative_path);
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout.matches("EXPECTED ").count(), 15);
    assert!(stdout.contains("sys_parallelism requires effect process"));
    assert!(stdout.contains("sys_parallelism expects no arguments"));
    assert!(stdout.contains("print requires effect console"));
    assert!(stdout.contains("non-exhaustive match"));
    assert!(stdout.contains("foreign declarations are not yet supported by the self-hosted parser"));
    assert!(stdout.contains("ptr is not yet supported by the self-hosted parser"));
    assert!(stdout.contains("ffi effects are not yet supported by the self-hosted typechecker"));
}


#[test]
fn bytepack_packs_binary_output_and_args_read_process_arguments() {
    let output = temp_path("bytepack-output.bin");
    let source = format!(r#"
fn main() -> i32 with fs {{
  let packed = bytepack([72, 0, 255]);
  write_file("{}", packed);
  let reread = read_file("{}");
  len(reread) + reread[0] + reread[1] + reread[2] - 255
}}
"#, output.display(), output.display());
    let module = parse(&source).unwrap();
    typecheck(&module).unwrap();
    let wasm = compile_wasm(&module).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let path = temp_path("bytepack-native");
    write_host_fixture(&module, &path).unwrap();
    let status = run_executable(&path);
    assert_eq!(fs::read(&output).unwrap(), vec![72, 0, 255]);
    let _ = fs::remove_file(&output);
    let _ = fs::remove_file(&path);
    assert_eq!(status.code(), Some(75));

    let args_module = parse("fn main() -> i32 with args { arg_count() + len(arg(1)) + arg(1)[0] }
").unwrap();
    typecheck(&args_module).unwrap();
    let wasm = compile_wasm(&args_module).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let args_path = temp_path("args-native");
    write_host_fixture(&args_module, &args_path).unwrap();
    let output = Command::new(&args_path)
        .arg("A")
        .output()
        .or_else(|_| Command::new(&args_path).arg("A").output())
        .unwrap();
    let _ = fs::remove_file(&args_path);
    assert_eq!(output.status.code(), Some(68));

    let missing_effect = parse("fn main() -> i32 { arg_count() }
").unwrap();
    assert!(typecheck(&missing_effect).unwrap_err().to_string().contains("requires effect args"));
}



#[test]
fn constant_folding_preserves_dynamic_recursion_and_trees_shakes_static_calls() {
    let static_module = parse("fn fib(n: i32) -> i32 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }
fn main() -> i32 { fib(10) }
").unwrap();
    typecheck(&static_module).unwrap();
    let static_path = temp_path("folded-fib-native");
    write_host_fixture(&static_module, &static_path).unwrap();
    assert_eq!(run_executable(&static_path).code(), Some(55));
    assert_eq!(compile_native_elf(&static_module).unwrap().len(), 291);
    let _ = fs::remove_file(&static_path);

    let dynamic_module = parse(r#"
fn fib(n: i32) -> i32 {
  if n < 2 { n } else { fib(n - 1) + fib(n - 2) }
}
fn parse_i32(s: str) -> i32 {
  let mut i = 0;
  let mut out = 0;
  while i < len(s) {
    out = out * 10 + s[i] - 48;
    i = i + 1;
  }
  out
}
fn main() -> i32 with args {
  if arg_count() < 2 { 1 } else { fib(parse_i32(arg(1))) }
}
"#).unwrap();
    typecheck(&dynamic_module).unwrap();
    let dynamic_path = temp_path("dynamic-fib-native");
    write_host_fixture(&dynamic_module, &dynamic_path).unwrap();
    for (input, expected) in [("0", 0), ("1", 1), ("10", 55)] {
        let mut attempt = 0;
        let output = loop {
            match Command::new(&dynamic_path).arg(input).output() {
                Ok(output) => break output,
                Err(error) if error.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 20 => {
                    attempt += 1;
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                Err(error) => panic!("failed to run dynamic fib executable: {error}"),
            }
        };
        assert_eq!(output.status.code(), Some(expected));
    }
    let _ = fs::remove_file(&dynamic_path);
}


#[test]
fn self_hosted_wasm_backend_emits_valid_integer_main() {
    let module = load_module(&PathBuf::from("selfhost/wasm_driver.heme")).unwrap();
    typecheck(&module).unwrap();
    let stage = temp_path("heme-wasm-stage");
    write_host_fixture(&module, &stage).unwrap();

    let input = temp_path("wasm-input.heme");
    let output = temp_path("wasm-output.wasm");
    fs::write(&input, "fn main() -> i32 { 42 }\n").unwrap();
    let status = Command::new(&stage).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    let wasm = fs::read(&output).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    assert_eq!(wasm.len(), 354);
    let control_flow = r#"
        enum Action { Add, Skip, Stop }
        fn main() -> i32 {
            let mut i = 0;
            let mut sum = 0;
            while i < 6 {
                i += 1;
                let step = if i == 2 { Action::Skip } else if i == 4 { Action::Stop } else { Action::Add };
                match step {
                    Action::Skip => { if true { continue; } }
                    Action::Add => { sum += i; }
                    Action::Stop => { if i > 0 { break; } }
                }
                sum += 10;
            }
            sum
        }
    "#;
    fs::write(&input, control_flow).unwrap();
    assert!(run_with_args(&stage, &input, &output).success());
    let control = fs::read(&output).unwrap();
    wasmparser::Validator::new().validate_all(&control).unwrap();
    assert_eq!(run_wasm_main(&control), WasmRun::Value(24));
    assert_eq!(
        run_wasm_main(&compile_source_wasm(control_flow).unwrap()),
        WasmRun::Value(24)
    );



    fs::write(&input, "fn main() -> i32 { let mut x = 40; x = x + 2; if x == 42 { x } else { 1 } }\n").unwrap();
    let status = Command::new(&stage).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&output).unwrap()).unwrap();

    fs::write(&input, "fn fib(n: i32) -> i32 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }\nfn main() -> i32 { fib(10) }\n").unwrap();
    let status = Command::new(&stage).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&output).unwrap()).unwrap();

    fs::write(&input, "fn fib(n: i64) -> i64 { if n < 2i64 { n } else { fib(n - 1i64) + fib(n - 2i64) } }\nfn main() -> i64 { let mut x = fib(10i64); x = x + 1i64; x }\n").unwrap();
    let status = Command::new(&stage).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&output).unwrap()).unwrap();

    fs::write(&input, "fn big(n: i64) -> i64 { n + 1i64 }\nfn main() -> i32 { i32(big(41i64)) }\n").unwrap();
    let status = Command::new(&stage).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&output).unwrap()).unwrap();

    fs::write(&input, "fn main() -> i32 with console { print(\"hi\"); 42 }\n").unwrap();
    let status = Command::new(&stage).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&output).unwrap()).unwrap();

    fs::write(&input, "fn main() -> i32 { let x = 1; let a = if x < 2 { 10 } else { 0 }; a }\n").unwrap();
    let status = Command::new(&stage).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&output).unwrap()).unwrap();

    fs::write(&input, "enum Option { Some(i32), None }\nfn main() -> i32 { let x = match Option::Some(4) { Option::Some(v) => { v } Option::None => { 0 } }; x }\n").unwrap();
    let status = Command::new(&stage).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&output).unwrap()).unwrap();

    fs::write(&input, "enum E { A(i64), B }\nfn main() -> i32 { let x = match E::A(41i64) { E::A(v) => { v + 1i64 } E::B => { 0i64 } }; i32(x) }\n").unwrap();
    let status = Command::new(&stage).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&output).unwrap()).unwrap();

    fs::write(&input, "fn main() -> i32 { len(concat(\"he\", \"llo\")) + substring(\"hello\", 1, 3)[0] }\n").unwrap();
    let status = Command::new(&stage).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&output).unwrap()).unwrap();

    fs::write(&input, "fn sum(xs: [i32]) -> i32 { let mut i = 0; let mut acc = 0; while i < len(xs) { acc = acc + xs[i]; i = i + 1; } acc }\nfn main() -> i32 { let mut xs = array(4, 2); xs[3] = 5; sum(xs) + len(xs) }\n").unwrap();
    let status = Command::new(&stage).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&output).unwrap()).unwrap();

    fs::write(&input, "fn main() -> i32 { let mut i = 0; let mut acc = 0; while i < 10 { i = i + 1; if i == 3 { continue; } else { 0 }; if i == 8 { break; } else { 0 }; acc = acc + i; } acc }\n").unwrap();
    let status = Command::new(&stage).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&output).unwrap()).unwrap();

    fs::write(&input, "fn main() -> i32 { if concat(\"he\", \"llo\") == \"hello\" { 42 } else { 1 } }\n").unwrap();
    let status = Command::new(&stage).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&output).unwrap()).unwrap();

    fs::write(&input, "fn main() -> i32 with fs { len(read_file(\"examples/fib.heme\")) }\n").unwrap();
    let status = Command::new(&stage).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&output).unwrap()).unwrap();

    fs::write(&input, "fn pair(x: i32) -> (i32, i64, str) { tuple(x, 40i64, \"hi\") }\nfn main() -> i32 { let p: (i32, i64, str) = pair(5); let nested: ((i32, i64, str), i32) = tuple(p, 2); nested.0.0 + i32(nested.0.1) + len(nested.0.2) + nested.1 }\n").unwrap();
    let status = Command::new(&stage).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&output).unwrap()).unwrap();

    fs::write(&input, "fn token(kind: i32, start: i32, len: i32) -> { kind: i32, start: i32, len: i32, wide: i64, tag: str } { { len: len, wide: 30i64, kind: kind, tag: \"id\", start: start } }\nfn main() -> i32 { let t: { tag: str, start: i32, kind: i32, len: i32, wide: i64 } = token(7, 20, 3); t.kind + i32(t.wide) + len(t.tag) + t.start + t.len }\n").unwrap();
    let status = Command::new(&stage).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&output).unwrap()).unwrap();

    fs::write(&input, "enum Tree { Leaf(i32), Node({ left: Tree, right: Tree }) }\nfn sum_tree(t: Tree) -> i32 { match t { Tree::Leaf(x) => { x } Tree::Node(n) => { sum_tree(n.left) + sum_tree(n.right) } } }\nfn main() -> i32 { sum_tree(Tree::Node({ right: Tree::Node({ right: Tree::Leaf(7), left: Tree::Leaf(3) }), left: Tree::Leaf(20) })) }\n").unwrap();
    let status = Command::new(&stage).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&output).unwrap()).unwrap();

    fs::write(&input, "fn main() -> i32 { if 1 == 1 { let x = 40; x + 2 } else { 1 } }\n").unwrap();
    let status = Command::new(&stage).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&output).unwrap()).unwrap();

    fs::write(&input, "fn digit(n: i32) -> str { byte_string(48 + n) }\nfn main() -> i32 { len(bytepack([65, 66, 0])) + digit(7)[0] }\n").unwrap();
    let status = Command::new(&stage).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&output).unwrap()).unwrap();

    let status = Command::new(&stage).arg("selfhost/lexer_test.heme").arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&output).unwrap()).unwrap();

    let status = Command::new(&stage).arg("selfhost/typecheck_test.heme").arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&output).unwrap()).unwrap();

    let status = Command::new(&stage).arg("selfhost/compiler_driver.heme").arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&output).unwrap()).unwrap();

    let status = Command::new(&stage).arg("selfhost/wasm_driver.heme").arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&output).unwrap()).unwrap();

    let _ = fs::remove_file(stage);
    let _ = fs::remove_file(input);
    let _ = fs::remove_file(output);
}

#[test]
fn self_hosted_wasm_backend_validates_deeply_nested_concat() {
    let wasm_module = load_module(&PathBuf::from("selfhost/wasm_driver.heme")).unwrap();
    typecheck(&wasm_module).unwrap();
    let wasm_stage = temp_path("heme-wasm-nested-concat-stage");
    write_host_fixture(&wasm_module, &wasm_stage).unwrap();

    let native_module = load_module(&PathBuf::from("selfhost/compiler_driver.heme")).unwrap();
    typecheck(&native_module).unwrap();
    let native_stage = temp_path("heme-native-nested-concat-stage");
    write_host_fixture(&native_module, &native_stage).unwrap();

    let input = temp_path("nested-concat-input.heme");
    let wasm_output = temp_path("nested-concat-output.wasm");
    let native_output = temp_path("nested-concat-output-bin");

    // 12-deep left-nested concat (previously failed with `unknown local` past depth 7)
    let left_nested = "fn main() -> i32 {\n  let s = concat(concat(concat(concat(concat(concat(concat(concat(concat(concat(concat(concat(\"a\", \"b\"), \"c\"), \"d\"), \"e\"), \"f\"), \"g\"), \"h\"), \"i\"), \"j\"), \"k\"), \"l\"), \"m\");\n  if s == \"abcdefghijklm\" { len(s) } else { 1 }\n}\n";
    // 10-deep nested concat with no `let` bindings at all
    let no_lets = "fn main() -> i32 {\n  len(concat(concat(concat(concat(concat(concat(concat(concat(concat(concat(\"0\", \"1\"), \"2\"), \"3\"), \"4\"), \"5\"), \"6\"), \"7\"), \"8\"), \"9\"), \"a\"))\n}\n";
    // 10-deep right-nested concat with surrounding user i32/i64/str locals to ensure scratch slots never collide with user locals
    let right_nested_with_locals = "fn main() -> i32 {\n  let keep_i32 = 17;\n  let keep_i64 = 25i64;\n  let prefix = \"p\";\n  let joined = concat(prefix, concat(\"1\", concat(\"2\", concat(\"3\", concat(\"4\", concat(\"5\", concat(\"6\", concat(\"7\", concat(\"8\", concat(\"9\", \"0\"))))))))));\n  if joined == \"p1234567890\" { keep_i32 + i32(keep_i64) + len(joined) } else { 1 }\n}\n";
    // Mixed composite nesting > 8 deep (concat + substring + byte_string + string equality)
    let mixed_nested = "fn main() -> i32 {\n  let ok = concat(concat(concat(concat(concat(concat(concat(concat(substring(\"xxab\", 2, 2), byte_string(99)), \"d\"), \"e\"), \"f\"), \"g\"), \"h\"), \"i\"), \"j\") == \"abcdefghij\";\n  if ok { 42 } else { 1 }\n}\n";
    // 16-deep nested concat inside a parameterized helper with branch-local `let`
    let deep_param_helper = "fn join16(a: str, b: str) -> str {\n  if len(a) > 0 {\n    let tag = \"!\";\n    concat(concat(concat(concat(concat(concat(concat(concat(concat(concat(concat(concat(concat(concat(concat(concat(a, b), \"0\"), \"1\"), \"2\"), \"3\"), \"4\"), \"5\"), \"6\"), \"7\"), \"8\"), \"9\"), \"a\"), \"b\"), \"c\"), \"d\"), tag)\n  } else {\n    b\n  }\n}\nfn main() -> i32 {\n  let out = join16(\"x\", \"y\");\n  if out == \"xy0123456789abcd!\" { len(out) } else { 1 }\n}\n";

    for (source, expected_exit) in [
        (left_nested, 13),
        (no_lets, 11),
        (right_nested_with_locals, 53),
        (mixed_nested, 42),
        (deep_param_helper, 17),
    ] {
        fs::write(&input, source).unwrap();

        let status = Command::new(&wasm_stage).arg(&input).arg(&wasm_output).status().unwrap();
        assert_eq!(status.code(), Some(0));
        let wasm = fs::read(&wasm_output).unwrap();
        wasmparser::Validator::new().validate_all(&wasm).unwrap();

        let status = compile_selfhosted_fixture(&native_stage, &input, &native_output).status;
        assert_eq!(status.code(), Some(0));
        assert_eq!(run_executable(&native_output).code(), Some(expected_exit));
    }

    // Verify self-hosted native-compiled wasm_driver matches Rust-compiled wasm_driver byte-for-byte
    let wasm_stage_selfhosted = temp_path("heme-wasm-nested-concat-selfhosted");
    let status = compile_selfhosted_fixture(
        &native_stage,
        "selfhost/wasm_driver.heme",
        &wasm_stage_selfhosted,
    )
    .status;
    assert_eq!(status.code(), Some(0));

    let wasm_output_selfhosted = temp_path("nested-concat-output-selfhosted.wasm");
    let status = Command::new(&wasm_stage).arg("selfhost/wasm_driver.heme").arg(&wasm_output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    let status = Command::new(&wasm_stage_selfhosted).arg("selfhost/wasm_driver.heme").arg(&wasm_output_selfhosted).status().unwrap();
    assert_eq!(status.code(), Some(0));
    let compiler_wasm_1 = fs::read(&wasm_output).unwrap();
    let compiler_wasm_2 = fs::read(&wasm_output_selfhosted).unwrap();
    wasmparser::Validator::new().validate_all(&compiler_wasm_1).unwrap();
    assert_eq!(compiler_wasm_1, compiler_wasm_2);

    fs::write(&input, deep_param_helper).unwrap();
    let status = Command::new(&wasm_stage).arg(&input).arg(&wasm_output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    let status = Command::new(&wasm_stage_selfhosted).arg(&input).arg(&wasm_output_selfhosted).status().unwrap();
    assert_eq!(status.code(), Some(0));
    let deep_wasm_1 = fs::read(&wasm_output).unwrap();
    let deep_wasm_2 = fs::read(&wasm_output_selfhosted).unwrap();
    wasmparser::Validator::new().validate_all(&deep_wasm_1).unwrap();
    assert_eq!(deep_wasm_1, deep_wasm_2);

    let _ = fs::remove_file(&wasm_stage);
    let _ = fs::remove_file(&wasm_stage_selfhosted);
    let _ = fs::remove_file(&native_stage);
    let _ = fs::remove_file(&input);
    let _ = fs::remove_file(&wasm_output);
    let _ = fs::remove_file(&wasm_output_selfhosted);
    let _ = fs::remove_file(&native_output);
}

fn inspect_wasm_memory_and_growth(wasm: &[u8]) -> (u64, Option<u64>, bool, bool, bool) {
    wasmparser::Validator::new().validate_all(wasm).unwrap();
    let mut initial = None;
    let mut maximum = None;
    let mut has_memory_size = false;
    let mut has_memory_grow = false;
    let mut has_oom_trap = false;
    for payload in wasmparser::Parser::new(0).parse_all(wasm) {
        match payload.unwrap() {
            wasmparser::Payload::MemorySection(reader) => {
                for mem in reader {
                    let mem = mem.unwrap();
                    initial = Some(mem.initial);
                    maximum = mem.maximum;
                }
            }
            wasmparser::Payload::CodeSectionEntry(body) => {
                let ops: Vec<_> = body
                    .get_operators_reader()
                    .unwrap()
                    .into_iter()
                    .map(|op| op.unwrap())
                    .collect();
                for window in ops.windows(5) {
                    if matches!(window[0], wasmparser::Operator::MemoryGrow { .. })
                        && matches!(window[1], wasmparser::Operator::I32Const { value: -1 })
                        && matches!(window[2], wasmparser::Operator::I32Eq)
                        && matches!(window[3], wasmparser::Operator::If { .. })
                        && matches!(window[4], wasmparser::Operator::Unreachable)
                    {
                        has_oom_trap = true;
                    }
                }
                for op in &ops {
                    if matches!(op, wasmparser::Operator::MemorySize { .. }) {
                        has_memory_size = true;
                    }
                    if matches!(op, wasmparser::Operator::MemoryGrow { .. }) {
                        has_memory_grow = true;
                    }
                }
            }
            _ => {}
        }
    }
    (initial.expect("missing WASM memory section"), maximum, has_memory_size, has_memory_grow, has_oom_trap)
}

#[test]
fn wasm_backends_grow_linear_memory_past_two_mib_and_trap_on_oom() {
    let wasm_module = load_module(&PathBuf::from("selfhost/wasm_driver.heme")).unwrap();
    typecheck(&wasm_module).unwrap();
    let wasm_stage = temp_path("heme-wasm-grow-stage");
    write_host_fixture(&wasm_module, &wasm_stage).unwrap();

    let native_module = load_module(&PathBuf::from("selfhost/compiler_driver.heme")).unwrap();
    typecheck(&native_module).unwrap();
    let native_stage = temp_path("heme-native-grow-stage");
    write_host_fixture(&native_module, &native_stage).unwrap();

    let input = temp_path("wasm-grow-input.heme");
    let wasm_output = temp_path("wasm-grow-output.wasm");
    let native_output = temp_path("wasm-grow-output-bin");

    // 4 MiB i32 array (65 pages > old 32-page / 2 MiB fixed cap)
    let large_i32_array = "fn main() -> i32 {\n  let mut xs = array(1048576, 3);\n  xs[0] = 10;\n  xs[1048575] = 29;\n  xs[0] + xs[524288] + xs[1048575]\n}\n";
    // 4 MiB i64 array (65 pages > old 32-page / 2 MiB fixed cap)
    let large_i64_array = "fn main() -> i32 {\n  let mut xs = array(524288, 7i64);\n  xs[524287] = 35i64;\n  i32(xs[0] + xs[524287])\n}\n";
    // 4 MiB runtime string via doubling concat (~8 MiB total bump allocations > old 2 MiB cap)
    let large_string = "fn main() -> i32 {\n  let mut s = \"abcdefgh\";\n  let mut i = 0;\n  while i < 19 {\n    s = concat(s, s);\n    i = i + 1;\n  }\n  if len(s) == 4194304 && s[0] == 97 && s[4194303] == 104 { 42 } else { 1 }\n}\n";

    for source in [large_i32_array, large_i64_array, large_string] {
        let rust_wasm = compile_source_wasm(source).unwrap();
        let (init, max, has_size, has_grow, has_oom_trap) = inspect_wasm_memory_and_growth(&rust_wasm);
        assert_eq!(init, 1);
        assert_eq!(max, None);
        assert!(has_size && has_grow && has_oom_trap);

        fs::write(&input, source).unwrap();
        let status = Command::new(&wasm_stage).arg(&input).arg(&wasm_output).status().unwrap();
        assert_eq!(status.code(), Some(0));
        let selfhost_wasm = fs::read(&wasm_output).unwrap();
        let (init, max, has_size, has_grow, has_oom_trap) = inspect_wasm_memory_and_growth(&selfhost_wasm);
        assert_eq!(init, 1);
        assert_eq!(max, None);
        assert!(has_size && has_grow && has_oom_trap);

        let status = compile_selfhosted_fixture(&native_stage, &input, &native_output).status;
        assert_eq!(status.code(), Some(0));
        assert_eq!(run_executable(&native_output).code(), Some(42));
    }

    // Compiler-scale WASM fixed point with updated bump allocator
    let wasm_stage_selfhosted = temp_path("heme-wasm-grow-selfhosted");
    let status = compile_selfhosted_fixture(
        &native_stage,
        "selfhost/wasm_driver.heme",
        &wasm_stage_selfhosted,
    )
    .status;
    assert_eq!(status.code(), Some(0));

    let wasm_output_selfhosted = temp_path("wasm-grow-compiler-selfhosted.wasm");
    let status = Command::new(&wasm_stage).arg("selfhost/wasm_driver.heme").arg(&wasm_output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    let status = Command::new(&wasm_stage_selfhosted).arg("selfhost/wasm_driver.heme").arg(&wasm_output_selfhosted).status().unwrap();
    assert_eq!(status.code(), Some(0));
    let compiler_wasm_1 = fs::read(&wasm_output).unwrap();
    let compiler_wasm_2 = fs::read(&wasm_output_selfhosted).unwrap();
    assert_eq!(compiler_wasm_1, compiler_wasm_2);
    let (_init, max, has_size, has_grow, has_oom_trap) = inspect_wasm_memory_and_growth(&compiler_wasm_1);
    assert_eq!(max, None);
    assert!(has_size && has_grow && has_oom_trap);

    let _ = fs::remove_file(&wasm_stage);
    let _ = fs::remove_file(&wasm_stage_selfhosted);
    let _ = fs::remove_file(&native_stage);
    let _ = fs::remove_file(&input);
    let _ = fs::remove_file(&wasm_output);
    let _ = fs::remove_file(&wasm_output_selfhosted);
    let _ = fs::remove_file(&native_output);
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "executes the self-hosted Linux toolchain"
)]
fn self_hosted_backend_compiles_integer_literal_programs() {
    let module = load_module(&PathBuf::from("selfhost/compiler_driver.heme")).unwrap();
    typecheck(&module).unwrap();
    let wasm = compile_wasm(&module).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let stage1 = temp_path("heme-stage1");
    write_native_executable(&module, &stage1).unwrap();

    let input = temp_path("integer-input.heme");
    let output = temp_path("integer-output");
    fs::write(&input, "fn main() -> i32 { 42 }
").unwrap();
    let status = Command::new(&stage1).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    let emitted = run_executable(&output);
    assert_eq!(emitted.code(), Some(42));
    assert_eq!(fs::metadata(&output).unwrap().len(), 291);

    for (source, expected) in [
        ("fn main() -> i32 { 40 + 2 }\n", 42),
        ("fn main() -> i32 { let mut x = 40; x = x + 2; x }\n", 42),
        ("fn add3(a: i32, b: i32, c: i32) -> i32 { a + b + c }\nfn main() -> i32 { add3(10, 20, 12) }\n", 42),
        ("fn fib(n: i32) -> i32 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }\nfn main() -> i32 { fib(10) }\n", 55),
        ("fn sum_to(n: i32) -> i32 { let mut i = 0; let mut out = 0; while i < n { out = out + i; i = i + 1; } out }\nfn main() -> i32 { sum_to(10) + 3 }\n", 48),
        ("fn main() -> i32 with console { let s = \"abc\"; print(s); s[1] }\n", 98),
        ("fn main() -> i32 with console { let s = concat(\"ab\", \"c\"); print(s); s[1] }\n", 98),
        ("fn main() -> i32 with console { let s = substring(\"abcdef\", 2, 3); print(s); s[0] }\n", 99),
        ("fn main() -> i32 with console { let s = byte_string(65); print(s); s[0] }\n", 65),
        ("fn main() -> i32 { if concat(\"a\", \"b\") == \"ab\" { 7 } else { 1 } }\n", 7),
        ("fn main() -> i32 { if \"left\" != \"right\" { 8 } else { 1 } }\n", 8),
        ("fn main() -> i32 { let xs = [4, 5, 6]; xs[0] + xs[1] + xs[2] }\n", 15),
        ("fn main() -> i32 { let mut xs = array(3, 7); xs[1] = 9; xs[0] + xs[1] + xs[2] }\n", 23),
        ("fn main() -> i32 { let r = { a: 4, b: 6 }; r.a + r.b }\n", 10),
        ("fn main() -> i32 { let p = tuple(4, \"hi\"); p.0 + len(p.1) }\n", 6),
        ("fn pick(r: { value: str }) -> i32 { if r.value == \"a\" { 7 } else { 1 } }\nfn main() -> i32 { pick({ value: \"a\" }) }\n", 7),
        ("fn main() -> i32 { let p = tuple(1, \"a\"); if p.1 == \"a\" { 7 } else { 1 } }\n", 7),
        ("enum Maybe { None, Some(i32) }\nfn main() -> i32 { let x = Maybe::Some(41); match x { Maybe::Some(v) => { v + 1 } Maybe::None => { 0 } } }\n", 42),
        ("enum Maybe { None, Some(i32) }\nfn main() -> i32 { let x = Maybe::None; match x { Maybe::Some(v) => { v + 1 } Maybe::None => { 7 } } }\n", 7),
        ("enum E { A(str), B }\nfn main() -> i32 { let x = E::A(\"a\"); match x { E::A(s) => { if s == \"a\" { 7 } else { 1 } } E::B => { 2 } } }\n", 7),
        ("fn side() -> i32 { 1 / 0 }\nfn main() -> i32 { if false && side() == 0 { 1 } else { if true || side() == 0 { 9 } else { 2 } } }\n", 9),
        ("fn main() -> i32 with fs { write_file(\"/tmp/heme-stage1-bytes\", bytepack([65, 66, 67])); 0 }\n", 0),
    ] {
        fs::write(&input, source).unwrap();
        let status = Command::new(&stage1).arg(&input).arg(&output).status().unwrap();
        assert_eq!(status.code(), Some(0));
        assert_eq!(run_executable(&output).code(), Some(expected));
    }

    fs::write("/tmp/heme-stage1-input", "abcdef\n").unwrap();
    fs::write(&input, "fn main() -> i32 with args, fs { if arg_count() < 2 { 1 } else { let text = read_file(arg(1)); write_file(\"/tmp/heme-stage1-copy\", text); len(text) } }\n").unwrap();
    let status = Command::new(&stage1).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    let primitive_output = Command::new(&output).arg("/tmp/heme-stage1-input").output().unwrap();
    assert_eq!(primitive_output.status.code(), Some(7));
    assert_eq!(fs::read("/tmp/heme-stage1-copy").unwrap(), b"abcdef\n");

    fs::write("/tmp/heme-stage1-input", vec![b'a'; 1_500_037]).unwrap();
    let primitive_output = Command::new(&output).arg("/tmp/heme-stage1-input").output().unwrap();
    assert_eq!(primitive_output.status.code(), Some((1_500_037usize % 256) as i32));
    assert_eq!(fs::metadata("/tmp/heme-stage1-copy").unwrap().len(), 1_500_037);

    fs::write(&input, "fn main() -> i32 with console { let mut s = \"\"; let mut i = 0; while i < 100 { s = concat(s, \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"); i = i + 1; } print(s); len(s) }\n").unwrap();
    let status = Command::new(&stage1).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    let print_output = Command::new(&output).output().unwrap();
    assert_eq!(print_output.status.code(), Some(10_000 % 256));
    assert_eq!(print_output.stdout, vec![b'a'; 10_000]);

    fs::write(&input, fs::read_to_string("examples/variants.heme").unwrap()).unwrap();
    let status = Command::new(&stage1).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    assert_eq!(run_executable(&output).code(), Some(30));
    assert_eq!(fs::read("/tmp/heme-stage1-bytes").unwrap(), b"ABC");

    fs::write(&input, "fn main() -> i32 { let x = 4294967297i64; let y = (x >> 32i64) + (x % 4294967296i64); i32(y) }\n").unwrap();
    let status = Command::new(&stage1).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    assert_eq!(run_executable(&output).code(), Some(2));

    fs::write(&input, "fn biginc(n: i64) -> i64 { n + 1i64 }\nfn fib64(n: i64) -> i64 { if n < 2i64 { n } else { fib64(n - 1i64) + fib64(n - 2i64) } }\nfn main() -> i32 { i32(biginc(4294967296i64) >> 32i64) + i32(fib64(30i64) % 256i64) }\n").unwrap();
    let status = Command::new(&stage1).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    assert_eq!(run_executable(&output).code(), Some(41));

    fs::write(&input, "fn inc(n: i32) -> i32 { n + 1 }\nfn double(n: i32) -> i32 { n + n }\nfn fib(n: i32) -> i32 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }\nfn main() -> i32 { inc(5) * 100 + double(5) + fib(30) % 256 }\n").unwrap();
    let status = Command::new(&stage1).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    assert_eq!(run_executable(&output).code(), Some((610 + 832040 % 256) % 256));

    let stage2 = temp_path("heme-stage2");
    let status = Command::new(&stage1)
        .arg("selfhost/compiler_driver.heme")
        .arg(&stage2)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    let stage3 = temp_path("heme-stage3");
    let status = Command::new(&stage2)
        .arg("selfhost/compiler_driver.heme")
        .arg(&stage3)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    assert_eq!(fs::read(&stage2).unwrap(), fs::read(&stage3).unwrap());

    fs::write(&input, "fn main() -> i32 { 42 }\n").unwrap();
    let status = Command::new(&stage3).arg(&input).arg(&output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    assert_eq!(run_executable(&output).code(), Some(42));

    let _ = fs::remove_file(&stage2);
    let _ = fs::remove_file(&stage3);
    let _ = fs::remove_file(&stage1);
    let _ = fs::remove_file(&input);
    let _ = fs::remove_file(&output);
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "executes the self-hosted Linux toolchain"
)]
fn self_hosted_native_backend_emits_wx_elf_segments_and_fixed_point() {
    const PT_LOAD: u32 = 1;
    const PT_GNU_STACK: u32 = 0x6474_e551;
    const PF_X: u32 = 1;
    const PF_W: u32 = 2;
    const PF_R: u32 = 4;

    fn assert_wx_elf_layout(elf: &[u8], expect_rodata: bool, expected_rodata_needle: Option<&[u8]>) {
        let (e_entry, phdrs) = parse_elf64_phdrs(elf);
        for p in &phdrs {
            assert_ne!(
                p.p_flags & (PF_W | PF_X),
                PF_W | PF_X,
                "W^X violated: p_type=0x{:x} p_flags=0x{:x}",
                p.p_type,
                p.p_flags
            );
        }
        let gnu_stack = phdrs
            .iter()
            .find(|p| p.p_type == PT_GNU_STACK)
            .expect("expected PT_GNU_STACK program header");
        assert_eq!(gnu_stack.p_flags, PF_R | PF_W, "PT_GNU_STACK must be non-executable RW");

        let loads: Vec<&Elf64Phdr> = phdrs.iter().filter(|p| p.p_type == PT_LOAD).collect();
        if expect_rodata {
            assert_eq!(loads.len(), 3, "expected RX text, R rodata, and RW data/heap PT_LOAD segments");
            assert_eq!(loads[0].p_flags, PF_R | PF_X);
            assert_eq!(loads[1].p_flags, PF_R);
            assert_eq!(loads[2].p_flags, PF_R | PF_W);
            assert_eq!(loads[1].p_vaddr, 0x00e0_0000);
            assert!(loads[1].p_filesz > 0 && loads[1].p_filesz == loads[1].p_memsz);
            if let Some(needle) = expected_rodata_needle {
                let start = loads[1].p_offset as usize;
                let end = (loads[1].p_offset + loads[1].p_filesz) as usize;
                assert!(
                    elf[start..end].windows(needle.len()).any(|w| w == needle),
                    "expected string literal in R rodata PT_LOAD segment"
                );
            }
        } else {
            assert_eq!(loads.len(), 2, "program without strings should omit empty rodata segment");
            assert_eq!(loads[0].p_flags, PF_R | PF_X);
            assert_eq!(loads[1].p_flags, PF_R | PF_W);
        }

        let text_load = loads[0];
        let rw_load = loads[loads.len() - 1];
        assert_eq!(text_load.p_offset, 0);
        assert_eq!(text_load.p_vaddr, 0x0040_0000);
        assert_eq!(text_load.p_filesz, text_load.p_memsz);
        assert!(
            e_entry >= text_load.p_vaddr && e_entry < text_load.p_vaddr + text_load.p_memsz,
            "entry point 0x{e_entry:x} outside RX text segment"
        );
        assert_eq!(rw_load.p_vaddr, 0x0100_0000, "runtime data/heap base must remain 0x01000000");
        assert_eq!(rw_load.p_filesz, 0, "RW data/heap segment must be zero-filled");
        assert!(rw_load.p_memsz >= 1024 * 1024 * 1024, "RW data/heap segment must reserve >= 1 GiB");

        let mut prev_end_page = 0u64;
        for load in &loads {
            assert_eq!(load.p_align, 0x1000);
            assert_eq!(load.p_offset % load.p_align, load.p_vaddr % load.p_align);
            assert!(load.p_vaddr >= prev_end_page, "PT_LOAD segments must not overlap pages");
            prev_end_page = (load.p_vaddr + load.p_memsz + 0xfff) & !0xfff;
        }
    }

    let driver = load_module(&PathBuf::from("selfhost/compiler_driver.heme")).unwrap();
    typecheck(&driver).unwrap();
    let stage1 = temp_path("selfhost-wx-stage1");
    write_native_executable(&driver, &stage1).unwrap();

    let stage2 = temp_path("selfhost-wx-stage2");
    assert_eq!(
        run_executable_with_args(
            &stage1,
            &[
                std::ffi::OsStr::new("selfhost/compiler_driver.heme"),
                stage2.as_os_str(),
            ],
        )
        .code(),
        Some(0)
    );
    let stage3 = temp_path("selfhost-wx-stage3");
    assert_eq!(
        run_executable_with_args(
            &stage2,
            &[
                std::ffi::OsStr::new("selfhost/compiler_driver.heme"),
                stage3.as_os_str(),
            ],
        )
        .code(),
        Some(0)
    );

    let stage2_bytes = fs::read(&stage2).unwrap();
    let stage3_bytes = fs::read(&stage3).unwrap();
    assert_eq!(stage2_bytes, stage3_bytes, "W^X stage2 and stage3 must be byte-identical");
    assert_wx_elf_layout(&stage2_bytes, true, Some(b"usage: heme-stage1"));

    if let Ok(readelf) = Command::new("readelf").arg("-lW").arg(&stage2).output() {
        assert!(readelf.status.success());
        let text = String::from_utf8_lossy(&readelf.stdout);
        assert!(!text.contains("RWE"), "readelf reported RWX segment in stage2:\n{text}");
        let load_lines: Vec<&str> = text.lines().filter(|l| l.trim_start().starts_with("LOAD")).collect();
        assert_eq!(load_lines.len(), 3, "unexpected readelf LOAD lines for stage2:\n{text}");
        assert!(load_lines[0].contains(" R E "), "expected RX text segment:\n{text}");
        assert!(load_lines[1].contains(" R   "), "expected R rodata segment:\n{text}");
        assert!(load_lines[2].contains(" RW  "), "expected RW data/heap segment:\n{text}");
        assert!(
            text.lines().any(|l| l.trim_start().starts_with("GNU_STACK") && l.contains(" RW ")),
            "expected non-executable GNU_STACK in stage2:\n{text}"
        );
    }

    let io_src = temp_path("selfhost-wx-io.heme");
    let io_bin = temp_path("selfhost-wx-io-bin");
    let io_file = temp_path("selfhost-wx-io-out.txt");
    let io_program = format!(
        r#"
enum Boxed {{
  Empty,
  Pair({{ tag: str, total: i32 }})
}}

fn fib(n: i32) -> i32 {{
  if n < 2 {{ n }} else {{ fib(n - 1) + fib(n - 2) }}
}}

fn main() -> i32 with console, args, fs {{
  let mut xs = array(3, 10);
  xs[2] = fib(7);
  let b = Boxed::Pair({{ tag: concat("selfhost-rodata-", arg(1)), total: xs[0] + xs[1] + xs[2] }});
  let out_msg = match b {{
    Boxed::Empty => {{ "empty" }}
    Boxed::Pair(p) => {{ p.tag }}
  }};
  let score = match b {{
    Boxed::Empty => {{ 0 }}
    Boxed::Pair(p) => {{ p.total }}
  }};
  write_file("{}", out_msg);
  print(read_file("{}"));
  print("\n");
  print(read_file("/proc/self/maps"));
  score
}}
"#,
        io_file.display(),
        io_file.display()
    );
    fs::write(&io_src, io_program).unwrap();
    assert_eq!(
        run_executable_with_args(&stage3, &[io_src.as_os_str(), io_bin.as_os_str()]).code(),
        Some(0)
    );
    let io_bytes = fs::read(&io_bin).unwrap();
    assert_wx_elf_layout(&io_bytes, true, Some(b"selfhost-rodata-"));

    let io_exec = Command::new(&io_bin).arg("wx-ok").output().unwrap();
    assert_eq!(io_exec.status.code(), Some(33));
    let io_stdout = String::from_utf8_lossy(&io_exec.stdout);
    assert!(io_stdout.starts_with("selfhost-rodata-wx-ok\n"), "unexpected stdout: {io_stdout}");
    assert!(io_stdout.contains("00400000-") && io_stdout.contains(" r-xp "), "expected r-xp text VMA:\n{io_stdout}");
    assert!(io_stdout.contains("00e00000-") && io_stdout.contains(" r--p "), "expected r--p rodata VMA:\n{io_stdout}");
    assert!(io_stdout.contains("01000000-") && io_stdout.contains(" rw-p "), "expected rw-p data/heap VMA:\n{io_stdout}");
    assert!(!io_stdout.contains("rwxp"), "process had an rwxp VMA:\n{io_stdout}");

    let pure_src = temp_path("selfhost-wx-pure.heme");
    let pure_bin = temp_path("selfhost-wx-pure-bin");
    fs::write(
        &pure_src,
        "fn fib(n: i32) -> i32 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }\nfn main() -> i32 { fib(10) }\n",
    )
    .unwrap();
    assert_eq!(
        run_executable_with_args(&stage3, &[pure_src.as_os_str(), pure_bin.as_os_str()]).code(),
        Some(0)
    );
    let pure_bytes = fs::read(&pure_bin).unwrap();
    assert_wx_elf_layout(&pure_bytes, false, None);
    assert_eq!(run_executable(&pure_bin).code(), Some(55));

    let _ = fs::remove_file(&stage1);
    let _ = fs::remove_file(&stage2);
    let _ = fs::remove_file(&stage3);
    let _ = fs::remove_file(&io_src);
    let _ = fs::remove_file(&io_bin);
    let _ = fs::remove_file(&io_file);
    let _ = fs::remove_file(&pure_src);
    let _ = fs::remove_file(&pure_bin);
}

#[test]
fn self_hosted_tir_skeleton_interns_types_and_matches_layout_goldens() {
    fn assert_tir_output(output: &Output) {
        let stdout = String::from_utf8(output.stdout.clone()).unwrap();
        assert_eq!(output.status.code(), Some(0), "{stdout}");
        assert_eq!(stdout.matches("OK ").count(), 15, "{stdout}");
        assert!(!stdout.contains("FAIL "), "{stdout}");
    }

    let module = load_module(&PathBuf::from("selfhost/tir_test.heme")).unwrap();
    typecheck(&module).unwrap();
    let wasm = compile_wasm(&module).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let bootstrap_binary = temp_path("selfhost-tir-native");
    write_host_fixture(&module, &bootstrap_binary).unwrap();
    assert_tir_output(&run_executable_output(&bootstrap_binary));
    let _ = fs::remove_file(&bootstrap_binary);

    let driver = load_module(&PathBuf::from("selfhost/compiler_driver.heme")).unwrap();
    let stage1 = temp_path("selfhost-tir-stage1");
    write_host_fixture(&driver, &stage1).unwrap();
    let stage1_binary = temp_path("selfhost-tir-stage1-output");
    let status =
        compile_selfhosted_fixture(&stage1, "selfhost/tir_test.heme", &stage1_binary).status;
    assert_eq!(status.code(), Some(0));
    assert_tir_output(&run_executable_output(&stage1_binary));
    let _ = fs::remove_file(&stage1);
    let _ = fs::remove_file(&stage1_binary);

    let wasm_driver = load_module(&PathBuf::from("selfhost/wasm_driver.heme")).unwrap();
    let wasm_stage = temp_path("selfhost-tir-wasm-stage");
    write_host_fixture(&wasm_driver, &wasm_stage).unwrap();
    let wasm_output = temp_path("selfhost-tir-output.wasm");
    let status = Command::new(&wasm_stage).arg("selfhost/tir_test.heme").arg(&wasm_output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&wasm_output).unwrap()).unwrap();
    let _ = fs::remove_file(&wasm_stage);
    let _ = fs::remove_file(&wasm_output);

    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let llvm_driver = load_module(&PathBuf::from("selfhost/llvm_driver.heme")).unwrap();
    let llvm_stage = temp_path("selfhost-tir-llvm-stage");
    write_host_fixture(&llvm_driver, &llvm_stage).unwrap();
    let ir = temp_path("selfhost-tir.ll");
    let llvm_binary = temp_path("selfhost-tir-llvm-bin");
    assert_eq!(
        Command::new(&llvm_stage)
            .arg("selfhost/tir_test.heme")
            .arg(&ir)
            .args(["--target", host_llvm_target()])
            .status()
            .unwrap()
            .code(),
        Some(0)
    );
    compile_selfhosted_host(&ir, &llvm_binary);
    assert_host_executable(&llvm_binary);
    assert_tir_output(&run_executable_output(&llvm_binary));
    let _ = fs::remove_file(&llvm_stage);
    let _ = fs::remove_file(&ir);
    let _ = fs::remove_file(&llvm_binary);
}

#[test]
fn self_hosted_elaborator_lowers_examples_and_selfhost_sources_to_tir() {
    fn assert_elab_output(output: &Output) {
        let stdout = String::from_utf8(output.stdout.clone()).unwrap();
        assert_eq!(output.status.code(), Some(0), "{stdout}");
        assert!(!stdout.contains("FAIL "), "{stdout}");
        assert_eq!(stdout.matches("ELAB examples/").count(), 24, "{stdout}");
        assert_eq!(stdout.matches("SAME selfhost/testdata/").count(), 7, "{stdout}");
        assert_eq!(stdout.matches("OK golden ").count(), 6, "{stdout}");
    }

    let module = load_module(&PathBuf::from("selfhost/elab_test.heme")).unwrap();
    typecheck(&module).unwrap();
    let wasm = compile_wasm(&module).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let binary = temp_path("selfhost-elab-native");
    write_host_fixture(&module, &binary).unwrap();
    assert_elab_output(&run_executable_output(&binary));

    let mut sources: Vec<PathBuf> = fs::read_dir("selfhost")
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "heme"))
        .collect();
    sources.sort();
    assert!(sources.len() >= 18);
    for source in &sources {
        let output = Command::new(&binary).arg(source).output().unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert_eq!(output.status.code(), Some(0), "{}: {stdout}", source.display());
        assert!(stdout.starts_with(&format!("ELAB {}", source.display())), "{stdout}");
    }
    let _ = fs::remove_file(&binary);

    let driver = load_module(&PathBuf::from("selfhost/compiler_driver.heme")).unwrap();
    let stage1 = temp_path("selfhost-elab-stage1");
    write_host_fixture(&driver, &stage1).unwrap();
    let stage1_binary = temp_path("selfhost-elab-stage1-output");
    let status =
        compile_selfhosted_fixture(&stage1, "selfhost/elab_test.heme", &stage1_binary).status;
    assert_eq!(status.code(), Some(0));
    assert_elab_output(&run_executable_output(&stage1_binary));
    let _ = fs::remove_file(&stage1);
    let _ = fs::remove_file(&stage1_binary);

    let wasm_driver = load_module(&PathBuf::from("selfhost/wasm_driver.heme")).unwrap();
    let wasm_stage = temp_path("selfhost-elab-wasm-stage");
    write_host_fixture(&wasm_driver, &wasm_stage).unwrap();
    let wasm_output = temp_path("selfhost-elab-output.wasm");
    let status = Command::new(&wasm_stage).arg("selfhost/elab_test.heme").arg(&wasm_output).status().unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&wasm_output).unwrap()).unwrap();
    let _ = fs::remove_file(&wasm_stage);
    let _ = fs::remove_file(&wasm_output);
}

#[derive(Debug, PartialEq)]
enum WasmRun {
    Value(i64),
    Trap,
}

fn run_wasm_main(wasm: &[u8]) -> WasmRun {
    use wasmi::{Engine, Linker, Module, Store, Val};
    let engine = Engine::default();
    let module = Module::new(&engine, wasm).unwrap();
    let mut store = Store::new(&engine, ());
    let mut linker = Linker::<()>::new(&engine);
    linker.func_wrap("env", "print", |_: i32| {}).unwrap();
    linker.func_wrap("env", "read_file", |_: i32| -> i32 { 0 }).unwrap();
    linker.func_wrap("env", "write_file", |_: i32, _: i32| {}).unwrap();
    linker.func_wrap("env", "arg_count", || -> i32 { 0 }).unwrap();
    linker.func_wrap("env", "arg", |_: i32| -> i32 { 0 }).unwrap();
    linker.func_wrap("env", "clock_monotonic_ns", || -> i64 { 1_000_000_000 }).unwrap();
    let instance = linker.instantiate_and_start(&mut store, &module).unwrap();
    let main = instance.get_func(&store, "main").unwrap();
    let result_ty = main.ty(&store).results()[0];
    let mut results = [Val::default(result_ty)];
    match main.call(&mut store, &[], &mut results) {
        Ok(()) => match results[0] {
            Val::I32(v) => WasmRun::Value(v as i64),
            Val::I64(v) => WasmRun::Value(v),
            ref other => panic!("unexpected main result {other:?}"),
        },
        Err(_) => WasmRun::Trap,
    }
}

fn run_with_args(path: &PathBuf, input: &PathBuf, output: &PathBuf) -> ExitStatus {
    for attempt in 0..50 {
        match Command::new(path).arg(input).arg(output).status() {
            Err(error) if error.raw_os_error() == Some(26) && attempt < 49 => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            result => return result.unwrap(),
        }
    }
    unreachable!()
}

fn wasm_import_count(wasm: &[u8]) -> u32 {
    let mut count = 0;
    for payload in wasmparser::Parser::new(0).parse_all(wasm) {
        if let wasmparser::Payload::ImportSection(reader) = payload.unwrap() {
            count += reader.count();
        }
    }
    count
}

fn wasm_memories(wasm: &[u8]) -> Vec<wasmparser::MemoryType> {
    let mut memories = Vec::new();
    for payload in wasmparser::Parser::new(0).parse_all(wasm) {
        if let wasmparser::Payload::MemorySection(reader) = payload.unwrap() {
            memories.extend(reader.into_iter().map(Result::unwrap));
        }
    }
    memories
}

#[test]
fn tir_wasm_backend_matches_existing_wasm_backend_on_scalar_programs() {
    let tir_driver = load_module(&PathBuf::from("selfhost/wasm_tir_driver.heme")).unwrap();
    typecheck(&tir_driver).unwrap();
    let tir_stage = temp_path("tir-wasm-stage");
    write_host_fixture(&tir_driver, &tir_stage).unwrap();
    let old_stage = temp_path("tir-wasm-old-stage");
    write_host_fixture(
        &load_module(&PathBuf::from("selfhost/wasm_driver.heme")).unwrap(),
        &old_stage,
    )
    .unwrap();

    let mut programs: Vec<PathBuf> = ["fib", "loop-control", "iterative", "integers", "bitwise", "imports"]
        .iter()
        .map(|name| PathBuf::from(format!("examples/{name}.heme")))
        .collect();
    let mut fixtures: Vec<PathBuf> = fs::read_dir("selfhost/testdata/tir-wasm")
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "heme"))
        .collect();
    fixtures.sort();
    assert!(fixtures.len() >= 7);
    programs.extend(fixtures);

    let tir_out = temp_path("tir-wasm-new.wasm");
    let old_out = temp_path("tir-wasm-old.wasm");
    let native = temp_path("tir-wasm-native");
    let mut traps = 0;
    for program in &programs {
        let name = program.display();
        let output = Command::new(&tir_stage).arg(program).arg(&tir_out).output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{name}: {}", String::from_utf8_lossy(&output.stdout));
        let tir = fs::read(&tir_out).unwrap();
        wasmparser::Validator::new().validate_all(&tir).unwrap_or_else(|e| panic!("{name}: TIR-WASM invalid: {e}"));
        assert_eq!(wasm_import_count(&tir), 0, "{name}");

        let module = load_module(program).unwrap();
        let bootstrap = compile_wasm(&module).unwrap();
        wasmparser::Validator::new().validate_all(&bootstrap).unwrap_or_else(|e| panic!("{name}: bootstrap WASM invalid: {e}"));
        let expected = run_wasm_main(&bootstrap);
        assert_eq!(run_wasm_main(&tir), expected, "{name}: TIR-WASM vs bootstrap WASM");

        let output = Command::new(&old_stage).arg(program).arg(&old_out).output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{name}: {}", String::from_utf8_lossy(&output.stdout));
        let old = fs::read(&old_out).unwrap();
        wasmparser::Validator::new().validate_all(&old).unwrap();
        assert_eq!(
            run_wasm_main(&old),
            expected,
            "{name}: self-hosted WASM vs bootstrap WASM"
        );
        assert_eq!(
            wasm_memories(&tir),
            wasm_memories(&old),
            "{name}: linear memory limits"
        );

        println!("{name}: {expected:?}");
        write_host_fixture(&module, &native).unwrap();
        let status = run_executable(&native);
        match expected {
            WasmRun::Value(v) => assert_eq!(status.code(), Some((v & 255) as i32), "{name}: native"),
            WasmRun::Trap => {
                traps += 1;
                assert_eq!(
                    status.code(),
                    if cfg!(target_os = "macos") {
                        Some(134)
                    } else {
                        None
                    },
                    "{name}: native"
                );
            }
        }
    }
    assert_eq!(traps, 1);

    let input = temp_path("tir-wasm-input.heme");
    // Unit values bind no WebAssembly operand but still evaluate their initializer.
    fs::write(
        &input,
        "fn touch(x: i32) -> unit { let y = x; }\nfn twice(u: unit, x: i32) -> i32 { let v = u; x * 2 }\nfn main() -> i32 { let u = touch(3); twice(u, 21) }\n",
    )
    .unwrap();
    let status = Command::new(&tir_stage).arg(&input).arg(&tir_out).status().unwrap();
    assert_eq!(status.code(), Some(0));
    let tir = fs::read(&tir_out).unwrap();
    wasmparser::Validator::new().validate_all(&tir).unwrap();
    assert_eq!(run_wasm_main(&tir), WasmRun::Value(42));
    let unit_module = load_module(&input).unwrap();
    assert_eq!(
        run_wasm_main(&compile_wasm(&unit_module).unwrap()),
        WasmRun::Value(42)
    );
    let legacy = Command::new(&old_stage)
        .arg(&input)
        .arg(&old_out)
        .output()
        .unwrap();
    assert!(legacy.status.success(), "{legacy:?}");
    assert_eq!(
        run_wasm_main(&fs::read(&old_out).unwrap()),
        WasmRun::Value(42)
    );
    write_host_fixture(&unit_module, &native).unwrap();
    assert_eq!(run_executable(&native).code(), Some(42));

    fs::write(&input, "fn main() -> i32 { let r = { v: 2 }; r.v }\n").unwrap();
    let status = Command::new(&tir_stage).arg(&input).arg(&tir_out).status().unwrap();
    assert_eq!(status.code(), Some(0));
    let tir = fs::read(&tir_out).unwrap();
    wasmparser::Validator::new().validate_all(&tir).unwrap();
    assert_eq!(run_wasm_main(&tir), WasmRun::Value(2));
    fs::write(&input, "fn main() -> i32 { true }\n").unwrap();
    let output = Command::new(&tir_stage).arg(&input).arg(&tir_out).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stdout).contains("error: "));

    let wasm = compile_wasm(&tir_driver).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let status = Command::new(&old_stage).arg("selfhost/wasm_tir_driver.heme").arg(&old_out).status().unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&old_out).unwrap()).unwrap();

    // The Heme-written compiler builds a TIR-WASM driver that emits the same bytes.
    let stage1 = temp_path("tir-wasm-stage1");
    write_host_fixture(
        &load_module(&PathBuf::from("selfhost/compiler_driver.heme")).unwrap(),
        &stage1,
    )
    .unwrap();
    let stage1_tir = temp_path("tir-wasm-stage1-driver");
    let status =
        compile_selfhosted_fixture(&stage1, "selfhost/wasm_tir_driver.heme", &stage1_tir).status;
    assert_eq!(status.code(), Some(0));

    // `const`/`comptime` are expanded only by the self-hosted frontend, so these are
    // checked against the self-hosted AST WASM backend and heme-stage1 native.
    let comptime_expected = [("const-fold.heme", 594)];
    let mut comptime: Vec<PathBuf> = fs::read_dir("selfhost/testdata/tir-wasm/comptime")
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "heme"))
        .collect();
    comptime.sort();
    assert_eq!(comptime.len(), comptime_expected.len());
    for (program, (file, value)) in comptime.iter().zip(comptime_expected) {
        let name = program.display();
        assert_eq!(program.file_name().unwrap().to_string_lossy(), file);
        let output = Command::new(&tir_stage).arg(program).arg(&tir_out).output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{name}: {}", String::from_utf8_lossy(&output.stdout));
        let tir = fs::read(&tir_out).unwrap();
        wasmparser::Validator::new().validate_all(&tir).unwrap_or_else(|e| panic!("{name}: TIR-WASM invalid: {e}"));
        assert_eq!(run_wasm_main(&tir), WasmRun::Value(value), "{name}: TIR-WASM");
        let status = Command::new(&old_stage).arg(program).arg(&old_out).status().unwrap();
        assert_eq!(status.code(), Some(0), "{name}: self-hosted WASM");
        let old = fs::read(&old_out).unwrap();
        wasmparser::Validator::new().validate_all(&old).unwrap();
        assert_eq!(run_wasm_main(&old), WasmRun::Value(value), "{name}: self-hosted WASM");
        assert_eq!(wasm_memories(&tir), wasm_memories(&old), "{name}: linear memory limits");
        let status = compile_selfhosted_fixture(&stage1, program, &native).status;
        assert_eq!(status.code(), Some(0), "{name}: heme-stage1");
        assert_eq!(run_executable(&native).code(), Some((value & 255) as i32), "{name}: heme-stage1 native");
        println!("{name}: Value({value})");
    }
    programs.extend(comptime);
    for program in &programs {
        let status = Command::new(&tir_stage).arg(program).arg(&tir_out).status().unwrap();
        assert_eq!(status.code(), Some(0));
        let status = run_with_args(&stage1_tir, program, &old_out);
        assert_eq!(status.code(), Some(0));
        assert_eq!(fs::read(&tir_out).unwrap(), fs::read(&old_out).unwrap(), "{}: stage1 TIR-WASM bytes", program.display());
    }

    for path in [&tir_stage, &old_stage, &tir_out, &old_out, &native, &input, &stage1, &stage1_tir] {
        let _ = fs::remove_file(path);
    }
}

#[test]
fn tir_wasm_backend_matches_existing_backends_on_string_and_array_programs() {
    let tir_driver = load_module(&PathBuf::from("selfhost/wasm_tir_driver.heme")).unwrap();
    let tir_stage = temp_path("tir-wasm-data-stage");
    write_host_fixture(&tir_driver, &tir_stage).unwrap();
    let old_stage = temp_path("tir-wasm-data-old-stage");
    write_host_fixture(
        &load_module(&PathBuf::from("selfhost/wasm_driver.heme")).unwrap(),
        &old_stage,
    )
    .unwrap();

    let examples = [
        "allocated-array",
        "args",
        "arrays",
        "effects-preview",
        "hello",
        "i64-array-init",
        "int-to-string",
        "returned-array-index",
        "slices",
        "strings",
        "substring",
    ];
    let mut programs: Vec<PathBuf> = examples.iter().map(|name| PathBuf::from(format!("examples/{name}.heme"))).collect();
    for dir in ["selfhost/testdata/tir-wasm-data", "selfhost/testdata/tir-wasm-data/traps"] {
        let mut fixtures: Vec<PathBuf> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "heme"))
            .collect();
        fixtures.sort();
        programs.extend(fixtures);
    }
    assert_eq!(programs.len(), examples.len() + 3 + 5);

    let tir_out = temp_path("tir-wasm-data-new.wasm");
    let old_out = temp_path("tir-wasm-data-old.wasm");
    let native = temp_path("tir-wasm-data-native");
    let mut traps = Vec::new();
    let mut old_mismatches = Vec::new();
    for program in &programs {
        let name = program.display();
        let file = program.file_name().unwrap().to_string_lossy().into_owned();
        let output = Command::new(&tir_stage).arg(program).arg(&tir_out).output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{name}: {}", String::from_utf8_lossy(&output.stdout));
        let tir = fs::read(&tir_out).unwrap();
        wasmparser::Validator::new().validate_all(&tir).unwrap_or_else(|e| panic!("{name}: TIR-WASM invalid: {e}"));

        let module = load_module(program).unwrap();
        let bootstrap = compile_wasm(&module).unwrap();
        wasmparser::Validator::new().validate_all(&bootstrap).unwrap_or_else(|e| panic!("{name}: bootstrap WASM invalid: {e}"));
        let expected = run_wasm_main(&bootstrap);
        assert_eq!(run_wasm_main(&tir), expected, "{name}: TIR-WASM vs bootstrap WASM");

        let status = Command::new(&old_stage).arg(program).arg(&old_out).status().unwrap();
        assert_eq!(status.code(), Some(0), "{name}: self-hosted WASM");
        let old = fs::read(&old_out).unwrap();
        wasmparser::Validator::new().validate_all(&old).unwrap();
        let old_run = run_wasm_main(&old);
        if old_run != expected {
            old_mismatches.push(format!("{file}: {old_run:?}"));
        }
        assert_eq!(wasm_memories(&tir), wasm_memories(&old), "{name}: linear memory limits");
        // Host imports are the full existing set, emitted only when a host intrinsic is used.
        let imports = wasm_import_count(&tir);
        assert_eq!(imports, if wasm_import_count(&bootstrap) > 0 { 5 } else { 0 }, "{name}: host imports");

        println!("{name}: {expected:?}");
        write_host_fixture(&module, &native).unwrap();
        let status = run_executable(&native);
        match expected {
            WasmRun::Value(v) => assert_eq!(status.code(), Some((v & 255) as i32), "{name}: native"),
            WasmRun::Trap => {
                traps.push(file);
                assert_eq!(
                    status.code(),
                    if cfg!(target_os = "macos") {
                        Some(134)
                    } else {
                        None
                    },
                    "{name}: native"
                );
            }
        }
    }
    traps.sort();
    assert_eq!(
        traps,
        ["array-negative-len.heme", "index-oob.heme", "store-negative.heme", "string-index-oob.heme", "substring-oob.heme"]
    );
    // Known self-hosted AST WASM bugs (bootstrap WASM, native and TIR-WASM agree):
    // nested `xs[i][j]` reads/stores miss the inner array, and substring has no bounds check.
    assert_eq!(old_mismatches, ["alias.heme: Value(1163)", "wide.heme: Value(6206)", "substring-oob.heme: Value(2)"]);

    // File effects run against stub host functions here, so these are checked
    // for validity and the host import set only.
    for name in ["bytepack", "file-effects"] {
        let program = PathBuf::from(format!("examples/{name}.heme"));
        let status = Command::new(&tir_stage).arg(&program).arg(&tir_out).status().unwrap();
        assert_eq!(status.code(), Some(0), "{name}");
        let tir = fs::read(&tir_out).unwrap();
        wasmparser::Validator::new().validate_all(&tir).unwrap();
        assert_eq!(wasm_import_count(&tir), 5, "{name}");
        programs.push(program);
    }

    // W3: tuples, records, enums, `match`, and arrays of records now compile and run.
    let input = temp_path("tir-wasm-data-input.heme");
    let w3_cases = [
        ("fn main() -> i32 { let r = { v: 2 }; r.v }\n", 2),
        ("fn main() -> i32 { let xs = [{ v: 2 }]; len(xs) }\n", 1),
        ("enum E { A, B }\nfn main() -> i32 { match E::A { E::A => { 1 } E::B => { 2 } } }\n", 1),
    ];
    for (source, expected) in w3_cases {
        fs::write(&input, source).unwrap();
        let status = Command::new(&tir_stage).arg(&input).arg(&tir_out).status().unwrap();
        assert_eq!(status.code(), Some(0), "{source}");
        let tir = fs::read(&tir_out).unwrap();
        wasmparser::Validator::new().validate_all(&tir).unwrap();
        assert_eq!(run_wasm_main(&tir), WasmRun::Value(expected), "{source}");
    }
    // A module whose only memory operation is a store through a slice parameter.
    fs::write(&input, "fn set(xs: [mut i32]) -> unit { let mut ys = xs; ys[0] = 1; }\nfn main() -> i32 { 3 }\n").unwrap();
    let status = Command::new(&tir_stage).arg(&input).arg(&tir_out).status().unwrap();
    assert_eq!(status.code(), Some(0));
    let tir = fs::read(&tir_out).unwrap();
    wasmparser::Validator::new().validate_all(&tir).unwrap();
    assert_eq!(run_wasm_main(&tir), WasmRun::Value(3));
    let typed_arrays = PathBuf::from("examples/typed-arrays.heme");
    let status = Command::new(&tir_stage).arg(&typed_arrays).arg(&tir_out).status().unwrap();
    assert_eq!(status.code(), Some(0));
    let tir = fs::read(&tir_out).unwrap();
    wasmparser::Validator::new().validate_all(&tir).unwrap();
    let boot = compile_wasm(&load_module(&typed_arrays).unwrap()).unwrap();
    assert_eq!(run_wasm_main(&tir), run_wasm_main(&boot));
    programs.push(typed_arrays);

    // The Heme-written compiler builds a TIR-WASM driver that emits the same bytes.
    let stage1 = temp_path("tir-wasm-data-stage1");
    write_host_fixture(
        &load_module(&PathBuf::from("selfhost/compiler_driver.heme")).unwrap(),
        &stage1,
    )
    .unwrap();
    let stage1_tir = temp_path("tir-wasm-data-stage1-driver");
    let status =
        compile_selfhosted_fixture(&stage1, "selfhost/wasm_tir_driver.heme", &stage1_tir).status;
    assert_eq!(status.code(), Some(0));
    for program in &programs {
        let status = Command::new(&tir_stage).arg(program).arg(&tir_out).status().unwrap();
        assert_eq!(status.code(), Some(0));
        let status = run_with_args(&stage1_tir, program, &old_out);
        assert_eq!(status.code(), Some(0));
        assert_eq!(fs::read(&tir_out).unwrap(), fs::read(&old_out).unwrap(), "{}: stage1 TIR-WASM bytes", program.display());
    }

    for path in [&tir_stage, &old_stage, &tir_out, &old_out, &native, &input, &stage1, &stage1_tir] {
        let _ = fs::remove_file(path);
    }
}

struct WasmHostState {
    args: Vec<String>,
    files: std::collections::HashMap<String, String>,
    printed: Vec<String>,
    clock_ns: i64,
    host_cursor: usize,
}

fn read_heme_str_from_memory(mem: &[u8], ptr: i32) -> String {
    let base = ptr as usize;
    let len = u32::from_le_bytes(mem[base..base + 4].try_into().unwrap()) as usize;
    String::from_utf8(mem[base + 4..base + 4 + len].to_vec()).unwrap()
}

fn write_heme_str_to_memory(caller: &mut wasmi::Caller<'_, WasmHostState>, text: &str) -> i32 {
    let mem = caller.get_export("memory").unwrap().into_memory().unwrap();
    let bytes = text.as_bytes();
    let needed = (4 + bytes.len() + 1 + 7) & !7;
    if caller.data().host_cursor == 0 {
        let old_pages = mem.grow(&mut *caller, 1).unwrap() as usize;
        caller.data_mut().host_cursor = old_pages * 65536;
    }
    let cur = caller.data().host_cursor;
    let end = cur + needed;
    let current_bytes = mem.size(&*caller) as usize * 65536;
    if end > current_bytes {
        let extra_pages = ((end - current_bytes) + 65535) / 65536;
        mem.grow(&mut *caller, extra_pages as u64).unwrap();
    }
    caller.data_mut().host_cursor = end;
    let data = mem.data_mut(caller);
    data[cur..cur + 4].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
    data[cur + 4..cur + 4 + bytes.len()].copy_from_slice(bytes);
    data[cur + 4 + bytes.len()] = 0;
    cur as i32
}

fn run_wasm_with_host(
    wasm: &[u8],
    args: &[&str],
    initial_files: &[(&str, &str)],
    clock_ns: i64,
) -> (WasmRun, Vec<String>, std::collections::HashMap<String, String>) {
    use wasmi::{Caller, Engine, Linker, Module, Store, Val};
    let engine = Engine::default();
    let module = Module::new(&engine, wasm).unwrap();
    let state = WasmHostState {
        args: args.iter().map(|s| s.to_string()).collect(),
        files: initial_files.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        printed: Vec::new(),
        clock_ns,
        host_cursor: 0,
    };
    let mut store = Store::new(&engine, state);
    let mut linker = Linker::<WasmHostState>::new(&engine);
    linker
        .func_wrap("env", "print", |mut caller: Caller<'_, WasmHostState>, ptr: i32| {
            let mem = caller.get_export("memory").unwrap().into_memory().unwrap();
            let text = read_heme_str_from_memory(mem.data(&caller), ptr);
            caller.data_mut().printed.push(text);
        })
        .unwrap();
    linker
        .func_wrap("env", "read_file", |mut caller: Caller<'_, WasmHostState>, path_ptr: i32| -> i32 {
            let mem = caller.get_export("memory").unwrap().into_memory().unwrap();
            let path = read_heme_str_from_memory(mem.data(&caller), path_ptr);
            let content = caller.data().files.get(&path).cloned().unwrap_or_default();
            write_heme_str_to_memory(&mut caller, &content)
        })
        .unwrap();
    linker
        .func_wrap("env", "write_file", |mut caller: Caller<'_, WasmHostState>, path_ptr: i32, body_ptr: i32| {
            let mem = caller.get_export("memory").unwrap().into_memory().unwrap();
            let data = mem.data(&caller);
            let path = read_heme_str_from_memory(data, path_ptr);
            let body = read_heme_str_from_memory(data, body_ptr);
            caller.data_mut().files.insert(path, body);
        })
        .unwrap();
    linker
        .func_wrap("env", "arg_count", |caller: Caller<'_, WasmHostState>| -> i32 {
            caller.data().args.len() as i32
        })
        .unwrap();
    linker
        .func_wrap("env", "arg", |mut caller: Caller<'_, WasmHostState>, index: i32| -> i32 {
            let text = caller.data().args.get(index as usize).cloned().unwrap_or_default();
            write_heme_str_to_memory(&mut caller, &text)
        })
        .unwrap();
    linker
        .func_wrap("env", "clock_monotonic_ns", |caller: Caller<'_, WasmHostState>| -> i64 {
            caller.data().clock_ns
        })
        .unwrap();
    let instance = linker.instantiate_and_start(&mut store, &module).unwrap();
    let main = instance.get_func(&store, "main").unwrap();
    let result_ty = main.ty(&store).results()[0];
    let mut results = [Val::default(result_ty)];
    let run = match main.call(&mut store, &[], &mut results) {
        Ok(()) => match results[0] {
            Val::I32(v) => WasmRun::Value(v as i64),
            Val::I64(v) => WasmRun::Value(v),
            ref other => panic!("unexpected main result {other:?}"),
        },
        Err(_) => WasmRun::Trap,
    };
    let final_state = store.into_data();
    (run, final_state.printed, final_state.files)
}

#[test]
fn tir_wasm_w3_composites_enums_match_and_clock_parity() {
    let tir_driver = load_module(&PathBuf::from("selfhost/wasm_tir_driver.heme")).unwrap();
    typecheck(&tir_driver).unwrap();
    let tir_stage = temp_path("tir-wasm-w3-stage");
    write_host_fixture(&tir_driver, &tir_stage).unwrap();
    let tir_out = temp_path("tir-wasm-w3.wasm");
    let input = temp_path("tir-wasm-w3-input.heme");

    for name in ["tuples", "records", "variants", "typed-arrays"] {
        let program = PathBuf::from(format!("examples/{name}.heme"));
        let status = Command::new(&tir_stage).arg(&program).arg(&tir_out).status().unwrap();
        assert_eq!(status.code(), Some(0), "{name}");
        let tir = fs::read(&tir_out).unwrap();
        wasmparser::Validator::new().validate_all(&tir).unwrap_or_else(|e| panic!("{name}: {e}"));
        let boot = compile_wasm(&load_module(&program).unwrap()).unwrap();
        wasmparser::Validator::new().validate_all(&boot).unwrap();
        assert_eq!(run_wasm_main(&tir), run_wasm_main(&boot), "{name}: TIR-WASM vs bootstrap WASM");
    }

    let cases: &[(&str, &str, i64)] = &[
        (
            "recursive-enum-tree",
            "enum Tree { Leaf(i32), Node({ left: Tree, right: Tree }) }\n\
             fn sum(t: Tree) -> i32 {\n\
               match t {\n\
                 Tree::Leaf(v) => { v }\n\
                 Tree::Node(n) => { sum(n.left) + sum(n.right) }\n\
               }\n\
             }\n\
             fn main() -> i32 { sum(Tree::Node({ left: Tree::Leaf(10), right: Tree::Node({ left: Tree::Leaf(20), right: Tree::Leaf(12) }) })) }\n",
            42,
        ),
        (
            "nested-record-tuple-enum",
            "enum Val { Empty, Pair((i64, { a: i32, b: i64 })) }\n\
             fn eval(v: Val) -> i64 {\n\
               match v {\n\
                 Val::Empty => { i64(0) }\n\
                 Val::Pair(p) => { p.0 + i64(p.1.a) + p.1.b }\n\
               }\n\
             }\n\
             fn main() -> i64 { eval(Val::Pair(tuple(i64(100), { b: i64(20), a: 3 }))) }\n",
            123,
        ),
        (
            "record-source-eval-order",
            "fn bump(xs: [mut i32], v: i32) -> i32 { let mut a = xs; a[0] = a[0] * 10 + v; a[0] }\n\
             fn main() -> i32 { let log = array(1, 0); let r = { z: bump(log, 1), a: bump(log, 2) }; r.z * 100 + r.a }\n",
            112,
        ),
        (
            "diverging-match-in-loop",
            "enum Step { Keep(i32), Stop }\n\
             fn main() -> i32 {\n\
               let mut total = 0;\n\
               let mut i = 0;\n\
               while i < 5 {\n\
                 let s = if i == 3 { Step::Stop } else { Step::Keep(i + 10) };\n\
                 let add = match s { Step::Keep(n) => { n } Step::Stop => { break; } };\n\
                 total = total + add;\n\
                 i = i + 1;\n\
               }\n\
               total\n\
             }\n",
            33,
        ),
        (
            "clock-monotonic-ns",
            "fn main() -> i64 with clock { clock_monotonic_ns() }\n",
            1_000_000_000,
        ),
    ];

    for (label, source, expected) in cases {
        fs::write(&input, source).unwrap();
        let status = Command::new(&tir_stage).arg(&input).arg(&tir_out).status().unwrap();
        assert_eq!(status.code(), Some(0), "{label}");
        let tir = fs::read(&tir_out).unwrap();
        wasmparser::Validator::new().validate_all(&tir).unwrap_or_else(|e| panic!("{label}: {e}"));
        let boot = compile_source_wasm(source).unwrap();
        wasmparser::Validator::new().validate_all(&boot).unwrap();
        assert_eq!(run_wasm_main(&boot), WasmRun::Value(*expected), "{label}: bootstrap");
        assert_eq!(run_wasm_main(&tir), WasmRun::Value(*expected), "{label}: TIR-WASM");
    }

    for path in [&tir_stage, &tir_out, &input] {
        let _ = fs::remove_file(path);
    }
}

#[test]
fn wasm32_real_host_syscalls_execute_end_to_end() {
    let source = "fn main() -> i64 with console, fs, args, clock {\n\
      let n = arg_count();\n\
      let src_path = arg(0);\n\
      let dst_path = arg(1);\n\
      let body = read_file(src_path);\n\
      let out = concat(body, \":ok\");\n\
      write_file(dst_path, out);\n\
      print(out);\n\
      clock_monotonic_ns() + i64(n) + i64(len(out))\n\
    }\n";

    let boot = compile_source_wasm(source).unwrap();
    wasmparser::Validator::new().validate_all(&boot).unwrap();

    let tir_driver = load_module(&PathBuf::from("selfhost/wasm_tir_driver.heme")).unwrap();
    let tir_stage = temp_path("tir-wasm-host-stage");
    let input = temp_path("tir-wasm-host-input.heme");
    let tir_out = temp_path("tir-wasm-host.wasm");
    write_host_fixture(&tir_driver, &tir_stage).unwrap();
    fs::write(&input, source).unwrap();
    let status = Command::new(&tir_stage).arg(&input).arg(&tir_out).status().unwrap();
    assert_eq!(status.code(), Some(0));
    let tir = fs::read(&tir_out).unwrap();
    wasmparser::Validator::new().validate_all(&tir).unwrap();
    assert_eq!(wasm_import_count(&tir), 6);

    for (label, wasm) in [("bootstrap", &boot), ("tir-wasm", &tir)] {
        let (run, printed, files) = run_wasm_with_host(
            wasm,
            &["in.txt", "out.txt"],
            &[("in.txt", "heme")],
            5_000_000_000,
        );
        assert_eq!(run, WasmRun::Value(5_000_000_000 + 2 + 7), "{label}: return value");
        assert_eq!(printed, vec!["heme:ok".to_string()], "{label}: console output");
        assert_eq!(files.get("out.txt").map(String::as_str), Some("heme:ok"), "{label}: written file");
    }

    for path in [&tir_stage, &input, &tir_out] {
        let _ = fs::remove_file(path);
    }
}

fn validate_wasm64(wasm: &[u8]) {
    let mut validator = wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::WASM3);
    validator.validate_all(wasm).unwrap_or_else(|e| panic!("invalid wasm64 module: {e}"));
    let mut saw_memory64 = false;
    for payload in wasmparser::Parser::new(0).parse_all(wasm) {
        if let wasmparser::Payload::MemorySection(reader) = payload.unwrap() {
            for mem in reader {
                if mem.unwrap().memory64 {
                    saw_memory64 = true;
                }
            }
        }
    }
    assert!(saw_memory64, "expected wasm64 module to declare a memory64 memory");
}

fn run_wasm64_with_host(
    wasm: &[u8],
    args: &[&str],
    initial_files: &[(&str, &str)],
    clock_ns: i64,
) -> (WasmRun, Vec<String>, std::collections::HashMap<String, String>) {
    use wasmi::{Caller, Config, Engine, Linker, Module, Store, Val};
    let mut config = Config::default();
    config.wasm_memory64(true);
    let engine = Engine::new(&config);
    let module = Module::new(&engine, wasm).unwrap();
    let state = WasmHostState {
        args: args.iter().map(|s| s.to_string()).collect(),
        files: initial_files.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        printed: Vec::new(),
        clock_ns,
        host_cursor: 0,
    };
    let mut store = Store::new(&engine, state);
    let mut linker = Linker::<WasmHostState>::new(&engine);
    linker
        .func_wrap("env", "print", |mut caller: Caller<'_, WasmHostState>, ptr: i64| {
            let mem = caller.get_export("memory").unwrap().into_memory().unwrap();
            let text = read_heme_str_from_memory(mem.data(&caller), ptr as i32);
            caller.data_mut().printed.push(text);
        })
        .unwrap();
    linker
        .func_wrap("env", "read_file", |mut caller: Caller<'_, WasmHostState>, path_ptr: i64| -> i64 {
            let mem = caller.get_export("memory").unwrap().into_memory().unwrap();
            let path = read_heme_str_from_memory(mem.data(&caller), path_ptr as i32);
            let content = caller.data().files.get(&path).cloned().unwrap_or_default();
            write_heme_str_to_memory(&mut caller, &content) as u32 as i64
        })
        .unwrap();
    linker
        .func_wrap("env", "write_file", |mut caller: Caller<'_, WasmHostState>, path_ptr: i64, body_ptr: i64| {
            let mem = caller.get_export("memory").unwrap().into_memory().unwrap();
            let data = mem.data(&caller);
            let path = read_heme_str_from_memory(data, path_ptr as i32);
            let body = read_heme_str_from_memory(data, body_ptr as i32);
            caller.data_mut().files.insert(path, body);
        })
        .unwrap();
    linker
        .func_wrap("env", "arg_count", |caller: Caller<'_, WasmHostState>| -> i32 {
            caller.data().args.len() as i32
        })
        .unwrap();
    linker
        .func_wrap("env", "arg", |mut caller: Caller<'_, WasmHostState>, index: i32| -> i64 {
            let text = caller.data().args.get(index as usize).cloned().unwrap_or_default();
            write_heme_str_to_memory(&mut caller, &text) as u32 as i64
        })
        .unwrap();
    linker
        .func_wrap("env", "clock_monotonic_ns", |caller: Caller<'_, WasmHostState>| -> i64 {
            caller.data().clock_ns
        })
        .unwrap();
    let instance = linker.instantiate_and_start(&mut store, &module).unwrap();
    let main = instance.get_func(&store, "main").unwrap();
    let result_ty = main.ty(&store).results()[0];
    let mut results = [Val::default(result_ty)];
    let run = match main.call(&mut store, &[], &mut results) {
        Ok(()) => match results[0] {
            Val::I32(v) => WasmRun::Value(v as i64),
            Val::I64(v) => WasmRun::Value(v),
            ref other => panic!("unexpected main result {other:?}"),
        },
        Err(_) => WasmRun::Trap,
    };
    let final_state = store.into_data();
    (run, final_state.printed, final_state.files)
}

#[test]
fn wasm64_bootstrap_and_tir_wasm_full_feature_parity() {
    use heme::compiler::{compile_wasm_with_target, WasmTarget};

    let tir_driver = load_module(&PathBuf::from("selfhost/wasm_tir_driver.heme")).unwrap();
    typecheck(&tir_driver).unwrap();
    let tir_stage = temp_path("tir-wasm64-stage");
    write_host_fixture(&tir_driver, &tir_stage).unwrap();
    let tir_out = temp_path("tir-wasm64.wasm");
    let input = temp_path("tir-wasm64-input.heme");

    for name in ["fib", "integers", "strings", "substring", "tuples", "records", "variants", "typed-arrays"] {
        let program = PathBuf::from(format!("examples/{name}.heme"));
        let module = load_module(&program).unwrap();
        let boot32 = compile_wasm(&module).unwrap();
        let boot64 = compile_wasm_with_target(&module, WasmTarget::Wasm64).unwrap();
        validate_wasm64(&boot64);

        let status = Command::new(&tir_stage).arg(&program).arg(&tir_out).arg("--wasm64").status().unwrap();
        assert_eq!(status.code(), Some(0), "{name}: tir-wasm64 compile");
        let tir64 = fs::read(&tir_out).unwrap();
        validate_wasm64(&tir64);

        let expected = run_wasm_main(&boot32);
        let (run_boot64, _, _) = run_wasm64_with_host(&boot64, &[], &[], 1_000_000_000);
        let (run_tir64, _, _) = run_wasm64_with_host(&tir64, &[], &[], 1_000_000_000);
        assert_eq!(run_boot64, expected, "{name}: bootstrap wasm64 vs wasm32");
        assert_eq!(run_tir64, expected, "{name}: tir-wasm64 vs wasm32");
    }

    let cases: &[(&str, &str, WasmRun)] = &[
        (
            "strings-and-bytepack",
            "fn main() -> i32 {\n\
               let a = concat(\"he\", \"me\");\n\
               let b = substring(a, 1, 2);\n\
               let c = byte_string(65);\n\
               let d = bytepack([65, 66, 67]);\n\
               if a == \"heme\" && b == \"em\" && c == \"A\" && d == \"ABC\" { len(a) * 10 + d[1] } else { 0 }\n\
             }\n",
            WasmRun::Value(106),
        ),
        (
            "recursive-enum-tree",
            "enum Tree { Leaf(i32), Node({ left: Tree, right: Tree }) }\n\
             fn sum(t: Tree) -> i32 {\n\
               match t {\n\
                 Tree::Leaf(v) => { v }\n\
                 Tree::Node(n) => { sum(n.left) + sum(n.right) }\n\
               }\n\
             }\n\
             fn main() -> i32 { sum(Tree::Node({ left: Tree::Leaf(10), right: Tree::Node({ left: Tree::Leaf(20), right: Tree::Leaf(12) }) })) }\n",
            WasmRun::Value(42),
        ),
        (
            "nested-record-tuple-enum",
            "enum Val { Empty, Pair((i64, { a: i32, b: i64 })) }\n\
             fn eval(v: Val) -> i64 {\n\
               match v {\n\
                 Val::Empty => { i64(0) }\n\
                 Val::Pair(p) => { p.0 + i64(p.1.a) + p.1.b }\n\
               }\n\
             }\n\
             fn main() -> i64 { eval(Val::Pair(tuple(i64(100), { b: i64(20), a: 3 }))) }\n",
            WasmRun::Value(123),
        ),
        (
            "array-aliasing-and-grow",
            "fn main() -> i32 {\n\
               let mut xs = array(20000, 1);\n\
               let mut ys = xs;\n\
               ys[19999] = 7;\n\
               xs[0] + xs[19999]\n\
             }\n",
            WasmRun::Value(8),
        ),
        (
            "negative-index-traps",
            "fn main() -> i32 { let xs = [1, 2, 3]; xs[0 - 1] }\n",
            WasmRun::Trap,
        ),
        (
            "oob-index-traps",
            "fn main() -> i32 { let xs = [1, 2, 3]; xs[3] }\n",
            WasmRun::Trap,
        ),
    ];

    for (label, source, expected) in cases {
        let module = parse(source).unwrap();
        typecheck(&module).unwrap();
        let boot64 = compile_wasm_with_target(&module, WasmTarget::Wasm64).unwrap();
        validate_wasm64(&boot64);

        fs::write(&input, source).unwrap();
        let status = Command::new(&tir_stage).arg(&input).arg(&tir_out).arg("--wasm64").status().unwrap();
        assert_eq!(status.code(), Some(0), "{label}: tir-wasm64 compile");
        let tir64 = fs::read(&tir_out).unwrap();
        validate_wasm64(&tir64);

        let (run_boot64, _, _) = run_wasm64_with_host(&boot64, &[], &[], 1_000_000_000);
        let (run_tir64, _, _) = run_wasm64_with_host(&tir64, &[], &[], 1_000_000_000);
        assert_eq!(run_boot64, *expected, "{label}: bootstrap wasm64");
        assert_eq!(run_tir64, *expected, "{label}: tir-wasm64");
    }

    // Bootstrap wasm64 sequential lowering for `par_map` (including pointer-typed record elements).
    let par_map_src = "fn main() -> i32 {\n\
      let rs = par_map i in 1..4 { { a: i, b: i * i } };\n\
      rs[0].a + rs[0].b + rs[1].a + rs[1].b + rs[2].a + rs[2].b\n\
    }\n";
    let par_map_mod = parse(par_map_src).unwrap();
    typecheck(&par_map_mod).unwrap();
    let par_map_w64 = compile_wasm_with_target(&par_map_mod, WasmTarget::Wasm64).unwrap();
    validate_wasm64(&par_map_w64);
    let (par_run, _, _) = run_wasm64_with_host(&par_map_w64, &[], &[], 1_000_000_000);
    assert_eq!(par_run, WasmRun::Value(20), "bootstrap wasm64 par_map");

    for path in [&tir_stage, &tir_out, &input] {
        let _ = fs::remove_file(path);
    }
}

fn compile_tir_fixture_with_retry(driver: &PathBuf, input: &PathBuf, output: &PathBuf, wasm64: bool) {
    let mut attempt = 0;
    loop {
        let mut command = Command::new(driver);
        command.arg(input).arg(output);
        if wasm64 {
            command.arg("--wasm64");
        }
        match command.output() {
            Ok(result) => {
                assert_eq!(
                    result.status.code(),
                    Some(0),
                    "{}: TIR{} compile failed: {}",
                    input.display(),
                    if wasm64 { "-wasm64" } else { "-wasm32" },
                    String::from_utf8_lossy(&result.stdout)
                );
                return;
            }
            Err(error) if error.raw_os_error() == Some(26) && attempt < 49 => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(error) => panic!("failed to run TIR driver: {error}"),
        }
    }
}

fn run_wasmtime_sparse_main(engine: &wasmtime::Engine, wasm: &[u8]) -> Result<(i64, usize), ()> {
    use wasmtime::{Instance, Module, Store, Val};

    let module = Module::new(engine, wasm).unwrap();
    let mut store = Store::new(engine, ());
    let instance = Instance::new(&mut store, &module, &[]).unwrap();
    let main = instance.get_func(&mut store, "main").unwrap();
    let memory = instance.get_memory(&mut store, "memory").unwrap();
    let result_ty = main.ty(&store).results().next().unwrap();
    let mut results = [Val::default_for_ty(&result_ty).unwrap()];
    match main.call(&mut store, &[], &mut results) {
        Ok(()) => {
            let value = if let Some(v) = results[0].i32() {
                v as i64
            } else {
                results[0].unwrap_i64()
            };
            Ok((value, memory.data_size(&store)))
        }
        Err(_) => Err(()),
    }
}

#[test]
fn tir_wasm64_large_memory_sparse_regressions() {
    let tir_driver = load_module(&PathBuf::from("selfhost/wasm_tir_driver.heme")).unwrap();
    typecheck(&tir_driver).unwrap();
    let tir_stage = temp_path("tir-wasm64-bigmem-stage");
    write_host_fixture(&tir_driver, &tir_stage).unwrap();

    let mut config = wasmtime::Config::new();
    config.wasm_memory64(true);
    // Keep the engine's virtual-memory growth reservation small. The fixtures
    // grow memory once and then touch only boundary pages, so a passing run
    // exercises sparse >4 GiB addressing without multi-GiB host RSS.
    config.memory_reservation_for_growth(1 << 20);
    let engine = wasmtime::Engine::new(&config).unwrap();

    let fixture_dir = PathBuf::from("selfhost/testdata/tir-wasm64");
    let wasm32_out = temp_path("tir-wasm64-bigmem-w32.wasm");
    let wasm64_out = temp_path("tir-wasm64-bigmem-w64.wasm");
    let compile_pair = |fixture: &str| {
        let input = fixture_dir.join(fixture);
        compile_tir_fixture_with_retry(&tir_stage, &input, &wasm32_out, false);
        compile_tir_fixture_with_retry(&tir_stage, &input, &wasm64_out, true);
        let wasm32 = fs::read(&wasm32_out).unwrap();
        let wasm64 = fs::read(&wasm64_out).unwrap();
        wasmparser::Validator::new().validate_all(&wasm32).unwrap();
        validate_wasm64(&wasm64);
        (wasm32, wasm64)
    };

    let (smoke32, smoke64) = compile_pair("alloc-smoke.heme");
    assert_eq!(run_wasmtime_sparse_main(&engine, &smoke32).unwrap().0, 80, "alloc smoke wasm32");
    assert_eq!(run_wasmtime_sparse_main(&engine, &smoke64).unwrap().0, 80, "alloc smoke wasm64");

    for (fixture, expected) in [("bigmem-i32.heme", 10), ("bigmem-i64.heme", 11)] {
        let (wasm32, wasm64) = compile_pair(fixture);
        assert!(run_wasmtime_sparse_main(&engine, &wasm32).is_err(), "{fixture}: wasm32 byte-size guard must trap");
        let (value, memory_len) = run_wasmtime_sparse_main(&engine, &wasm64).unwrap_or_else(|_| panic!("{fixture}: wasm64 sparse run trapped"));
        assert_eq!(value, expected, "{fixture}: sparse boundary value");
        assert!(memory_len > 4 * 1024 * 1024 * 1024, "{fixture}: memory length {memory_len} did not cross 4 GiB");
    }

    for fixture in ["bigmem-oob.heme", "negative-array-len.heme"] {
        let (wasm32, wasm64) = compile_pair(fixture);
        assert!(run_wasmtime_sparse_main(&engine, &wasm32).is_err(), "{fixture}: wasm32 must trap");
        assert!(run_wasmtime_sparse_main(&engine, &wasm64).is_err(), "{fixture}: wasm64 must trap");
    }

    for path in [&tir_stage, &wasm32_out, &wasm64_out] {
        let _ = fs::remove_file(path);
    }
}

#[test]
fn wasm64_real_host_syscalls_and_cli_target() {
    use heme::compiler::{compile_wasm_with_target, WasmTarget};

    let source = "fn main() -> i64 with console, fs, args, clock {\n\
      let n = arg_count();\n\
      let src_path = arg(0);\n\
      let dst_path = arg(1);\n\
      let body = read_file(src_path);\n\
      let out = concat(body, \":w64\");\n\
      write_file(dst_path, out);\n\
      print(out);\n\
      clock_monotonic_ns() + i64(n) + i64(len(out))\n\
    }\n";

    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let boot64 = compile_wasm_with_target(&module, WasmTarget::Wasm64).unwrap();
    validate_wasm64(&boot64);

    let tir_driver = load_module(&PathBuf::from("selfhost/wasm_tir_driver.heme")).unwrap();
    let tir_stage = temp_path("tir-wasm64-host-stage");
    let input = temp_path("tir-wasm64-host-input.heme");
    let tir_out = temp_path("tir-wasm64-host.wasm");
    let cli_out = temp_path("cli-wasm64-host.wasm");
    write_host_fixture(&tir_driver, &tir_stage).unwrap();
    fs::write(&input, source).unwrap();

    let status = Command::new(&tir_stage).arg(&input).arg(&tir_out).arg("--wasm64").status().unwrap();
    assert_eq!(status.code(), Some(0));
    let tir64 = fs::read(&tir_out).unwrap();
    validate_wasm64(&tir64);
    assert_eq!(wasm_import_count(&tir64), 6);

    let cli_status = Command::new(env!("CARGO_BIN_EXE_heme"))
        .args(["compile", input.to_str().unwrap(), "-o", cli_out.to_str().unwrap(), "--target", "wasm64"])
        .status()
        .unwrap();
    assert_eq!(cli_status.code(), Some(0));
    let cli64 = fs::read(&cli_out).unwrap();
    validate_wasm64(&cli64);
    assert_eq!(cli64, boot64);

    for (label, wasm) in [("bootstrap-wasm64", &boot64), ("tir-wasm64", &tir64)] {
        let (run, printed, files) = run_wasm64_with_host(
            wasm,
            &["in.txt", "out.txt"],
            &[("in.txt", "heme")],
            9_000_000_000,
        );
        assert_eq!(run, WasmRun::Value(9_000_000_000 + 2 + 8), "{label}: return value");
        assert_eq!(printed, vec!["heme:w64".to_string()], "{label}: console output");
        assert_eq!(files.get("out.txt").map(String::as_str), Some("heme:w64"), "{label}: written file");
    }

    for path in [&tir_stage, &input, &tir_out, &cli_out] {
        let _ = fs::remove_file(path);
    }
}

#[test]
fn wasm32_par_map_sequential_semantics() {
    let cases: &[(&str, &str, i64)] = &[
        (
            "par-map-i32-captured",
            "fn main() -> i32 {\n\
               let scale = 3;\n\
               let xs = par_map i in 1..6 { i * scale + 1 };\n\
               let mut sum = 0;\n\
               let mut j = 0;\n\
               while j < len(xs) { sum = sum + xs[j]; j = j + 1; }\n\
               sum\n\
             }\n",
            50,
        ),
        (
            "par-map-i64-and-empty",
            "fn main() -> i64 {\n\
               let empty = par_map i in 5..2 { i64(i) };\n\
               let xs = par_map i in 0..4 { i64(i) * i64(10) };\n\
               i64(len(empty)) + xs[0] + xs[1] + xs[2] + xs[3]\n\
             }\n",
            60,
        ),
        (
            "par-map-composite-records",
            "fn main() -> i32 {\n\
               let rs = par_map i in 1..4 { { a: i, b: i * i } };\n\
               rs[0].a + rs[0].b + rs[1].a + rs[1].b + rs[2].a + rs[2].b\n\
             }\n",
            20,
        ),
    ];

    for (label, source, expected) in cases {
        let wasm = compile_source_wasm(source).unwrap();
        wasmparser::Validator::new().validate_all(&wasm).unwrap_or_else(|e| panic!("{label}: {e}"));
        assert_eq!(run_wasm_main(&wasm), WasmRun::Value(*expected), "{label}");
    }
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
fn semantic_merge_combines_independent_expression_edits() {
    let base = "fn combined() -> i32 { 1 + 2 }\nfn main() -> i32 { combined() }\n";
    let ours = "fn combined() -> i32 { 3 + 2 }\nfn main() -> i32 { combined() }\n";
    let theirs = "fn combined() -> i32 { 1 + 4 }\nfn main() -> i32 { combined() }\n";
    let (merged, conflicts) = merge_sources(base, ours, theirs).unwrap();
    assert!(conflicts.is_empty());
    assert!(merged.contains("((3) + (4))") || merged.contains("(3 + 4)"));
    let module = parse(&merged).unwrap();
    typecheck(&module).unwrap();
}

#[test]
fn semantic_merge_combines_disjoint_statement_insertions() {
    let base = "fn combined() -> i32 { let x = 1; let y = 2; x + y }\nfn main() -> i32 { combined() }\n";
    let ours = "fn combined() -> i32 { let x = 1; let ox = 3; let y = 2; x + y }\nfn main() -> i32 { combined() }\n";
    let theirs = "fn combined() -> i32 { let x = 1; let y = 2; let ty = 4; x + y }\nfn main() -> i32 { combined() }\n";
    let (merged, conflicts) = merge_sources(base, ours, theirs).unwrap();
    assert!(conflicts.is_empty());
    assert!(merged.contains("let ox = 3;"));
    assert!(merged.contains("let ty = 4;"));
    let module = parse(&merged).unwrap();
    typecheck(&module).unwrap();

    let ours_same_gap = "fn combined() -> i32 { let x = 1; let ox = 3; let y = 2; x + y }\nfn main() -> i32 { combined() }\n";
    let theirs_same_gap = "fn combined() -> i32 { let x = 1; let ty = 4; let y = 2; x + y }\nfn main() -> i32 { combined() }\n";
    let (_, conflicts) = merge_sources(base, ours_same_gap, theirs_same_gap).unwrap();
    assert_eq!(conflicts, vec!["combined".to_string()]);
}

#[test]
fn semantic_merge_preserves_imports_and_combines_enum_additions() {
    let base = "import \"lexer\";\n\nenum Maybe { None, Some(i32) }\nfn main() -> i32 { 1 }\n";
    let ours = "import \"lexer\";\nimport \"parser\";\n\nenum Maybe { None, Some(i32), ours(i64) }\nenum OursOnly { A }\nfn main() -> i32 { 1 }\n";
    let theirs = "import \"lexer\";\n\nenum Maybe { None, Some(i32), Boxed(bool) }\nenum TheirsOnly { B }\nfn main() -> i32 { 1 }\n";
    let (merged, conflicts) = merge_sources(base, ours, theirs).unwrap();
    assert!(conflicts.is_empty());
    assert!(merged.contains("import \"lexer\";"));
    assert!(merged.contains("import \"parser\";"));
    assert!(merged.contains("enum Maybe { None, Some(i32), ours(i64), Boxed(bool) }"));
    assert!(merged.contains("enum OursOnly { A }"));
    assert!(merged.contains("enum TheirsOnly { B }"));
    parse(&merged).unwrap();
}

#[test]
fn sqlite_codebase_ingests_enums_as_content_addressed_definitions() {
    let db = temp_path("enum-codebase.db");
    let conn = connect(&db).unwrap();
    let source_path = PathBuf::from("test.heme");
    let source = "enum Maybe { None, Some(i32) }\nfn main() -> i32 { let x = Maybe::None; 42 }\n";
    let hashes = ingest_source(&conn, &source_path, source).unwrap();
    let kind: String = conn.query_row("SELECT kind FROM defs WHERE hash=?1", [hashes[0].clone()], |row| row.get(0)).unwrap();
    let name: String = conn.query_row("SELECT name FROM defs WHERE hash=?1", [hashes[0].clone()], |row| row.get(0)).unwrap();
    let refs: i64 = conn.query_row("SELECT COUNT(*) FROM def_refs WHERE def_hash=?1 AND ref_name='Maybe' AND edge_kind='type'", [hashes[1].clone()], |row| row.get(0)).unwrap();
    let _ = fs::remove_file(&db);
    assert_eq!(kind, "enum");
    assert_eq!(name, "Maybe");
    assert_eq!(refs, 1);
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
fn unknown_effects_are_rejected_in_both_typecheckers() {
    let module = parse("fn main() -> i32 with network { 42 }\n").unwrap();
    let error = typecheck(&module).unwrap_err().to_string();
    assert!(error.contains("unknown effect"));
}

#[test]
fn canonical_effect_rows_normalize_order_and_duplicates() {
    let db = temp_path("canonical-effects.db");
    let conn = connect(&db).unwrap();
    let source_path = PathBuf::from("test.heme");
    let first = ingest_source(&conn, &source_path, "fn main() -> i32 with fs, console { 42 }\n").unwrap();
    let second = ingest_source(&conn, &source_path, "fn main() -> i32 with console, fs, console { 42 }\n").unwrap();
    let first_semantic: String = conn.query_row("SELECT semantic_hash FROM defs WHERE hash=?1", [first[0].clone()], |row| row.get(0)).unwrap();
    let second_semantic: String = conn.query_row("SELECT semantic_hash FROM defs WHERE hash=?1", [second[0].clone()], |row| row.get(0)).unwrap();
    let first_effect_hash: String = conn.query_row("SELECT effect_hash FROM defs WHERE hash=?1", [first[0].clone()], |row| row.get(0)).unwrap();
    let second_effect_hash: String = conn.query_row("SELECT effect_hash FROM defs WHERE hash=?1", [second[0].clone()], |row| row.get(0)).unwrap();
    let effect_edges: i64 = conn.query_row("SELECT COUNT(*) FROM def_refs WHERE def_hash=?1 AND edge_kind='effect'", [first[0].clone()], |row| row.get(0)).unwrap();
    let _ = fs::remove_file(&db);
    assert_eq!(first_semantic, second_semantic);
    assert_eq!(first_effect_hash, second_effect_hash);
    assert_eq!(effect_edges, 2);
    let module = parse("fn main() -> i32 with fs, console, fs { 42 }\n").unwrap();
    assert_eq!(module.functions[0].effects, vec!["console".to_string(), "fs".to_string()]);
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

#[test]
fn borrows_allow_multiple_shared_borrows_and_lexical_release() {
    let module = parse(r#"
fn sum_pair(a: &[i32; 3], b: &[i32]) -> i32 {
    a[0] + b[2]
}
fn main() -> i32 {
    let mut xs = [10, 20, 30];
    let first = if true {
        let r1 = &xs;
        let r2 = &xs;
        sum_pair(r1, r2)
    } else {
        0
    };
    xs[0] = 2;
    let m = &mut xs;
    m[2] = first;
    m[0] + m[2]
}
"#).unwrap();
    typecheck(&module).unwrap();
}

#[test]
fn borrows_allow_mutable_borrow_mutation_and_coercions() {
    let module = parse(r#"
fn bump_first(xs: &mut [mut i32], delta: i32) -> i32 {
    xs[0] = xs[0] + delta;
    xs[0]
}
fn read_first(xs: &[i32]) -> i32 {
    xs[0]
}
fn main() -> i32 {
    let mut fixed = [10, 20, 30];
    let mut dynamic = array(2, 5);
    let a = bump_first(&mut fixed, 7);
    let b = bump_first(&mut dynamic, 3);
    let c = read_first(&fixed);
    let d = read_first(&mut dynamic);
    a + b + c + d
}
"#).unwrap();
    typecheck(&module).unwrap();
}

#[test]
fn borrows_allow_disjoint_record_and_tuple_fields() {
    let module = parse(r#"
fn add_refs(a: &mut i32, b: &mut i32) -> i32 {
    a + b
}
fn main() -> i32 {
    let mut rec = { left: 10, right: 12 };
    let rl = &mut rec.left;
    let rr = &mut rec.right;
    let sum_rec = rl + rr;
    let mut pair = tuple(8, 12);
    let sum_pair = add_refs(&mut pair.0, &mut pair.1);
    sum_rec + sum_pair
}
"#).unwrap();
    typecheck(&module).unwrap();
}

#[test]
fn borrows_allow_sequential_mut_borrows_in_calls_and_loops() {
    let module = parse(r#"
fn inc(xs: &mut [i32; 2]) -> i32 {
    xs[0] = xs[0] + 1;
    xs[0]
}
fn main() -> i32 {
    let mut xs = [0, 1];
    let mut i = 0;
    while i < 5 {
        let _v = inc(&mut xs);
        i = i + 1;
    }
    let _x = inc(&mut xs);
    inc(&mut xs)
}
"#).unwrap();
    typecheck(&module).unwrap();

    let slice_copy_from_temp_borrow = parse(r#"
fn main() -> i32 {
    let mut xs = [10, 20];
    let fresh: [i32] = [(&xs)[0], 2];
    xs[0] = 30;
    fresh[0] + xs[0]
}
"#).unwrap();
    typecheck(&slice_copy_from_temp_borrow).unwrap();
}

#[test]
fn borrows_reject_double_mutable_borrow_in_scope_and_calls() {
    let in_scope = parse(r#"
fn main() -> i32 {
    let mut xs = [1, 2, 3];
    let r1 = &mut xs;
    let r2 = &mut xs;
    r1[0] + r2[0]
}
"#).unwrap();
    let err1 = typecheck(&in_scope).unwrap_err().to_string();
    assert!(err1.contains("cannot mutably borrow xs more than once"), "{err1}");

    let in_call = parse(r#"
fn both(a: &mut [i32; 3], b: &mut [i32; 3]) -> i32 { a[0] + b[0] }
fn main() -> i32 {
    let mut xs = [1, 2, 3];
    both(&mut xs, &mut xs)
}
"#).unwrap();
    let err2 = typecheck(&in_call).unwrap_err().to_string();
    assert!(err2.contains("cannot mutably borrow xs more than once"), "{err2}");

    let aliased_param = parse(r#"
fn both(a: &mut [i32; 3], b: &mut [i32; 3]) -> i32 { a[0] + b[0] }
fn main() -> i32 {
    let mut xs = [1, 2, 3];
    let r = &mut xs;
    both(r, r)
}
"#).unwrap();
    let err3 = typecheck(&aliased_param).unwrap_err().to_string();
    assert!(err3.contains("while r is mutably borrowed"), "{err3}");
}

#[test]
fn borrows_reject_shared_and_mutable_overlap() {
    let shared_then_mut = parse(r#"
fn main() -> i32 {
    let mut xs = [1, 2, 3];
    let r = &xs;
    let m = &mut xs;
    r[0] + m[0]
}
"#).unwrap();
    let err1 = typecheck(&shared_then_mut).unwrap_err().to_string();
    assert!(err1.contains("cannot mutably borrow xs while xs is already borrowed"), "{err1}");

    let mut_then_shared = parse(r#"
fn main() -> i32 {
    let mut xs = [1, 2, 3];
    let m = &mut xs;
    let r = &xs;
    m[0] + r[0]
}
"#).unwrap();
    let err2 = typecheck(&mut_then_shared).unwrap_err().to_string();
    assert!(err2.contains("cannot immutably borrow xs while xs is mutably borrowed"), "{err2}");

    let call_slice_and_mut = parse(r#"
fn mix(a: [i32], b: &mut [i32; 3]) -> i32 { a[0] + b[0] }
fn main() -> i32 {
    let mut xs = [1, 2, 3];
    mix(xs, &mut xs)
}
"#).unwrap();
    let err3 = typecheck(&call_slice_and_mut).unwrap_err().to_string();
    assert!(err3.contains("cannot mutably borrow xs while xs is already borrowed"), "{err3}");
}

#[test]
fn borrows_reject_owner_access_while_borrowed() {
    let read_while_mut = parse(r#"
fn main() -> i32 {
    let mut xs = [1, 2, 3];
    let m = &mut xs;
    let v = xs[0];
    m[0] + v
}
"#).unwrap();
    let err1 = typecheck(&read_while_mut).unwrap_err().to_string();
    assert!(err1.contains("cannot read xs[_] while xs is mutably borrowed"), "{err1}");

    let mutate_while_shared = parse(r#"
fn main() -> i32 {
    let mut xs = [1, 2, 3];
    let r = &xs;
    xs[0] = 9;
    r[0]
}
"#).unwrap();
    let err2 = typecheck(&mutate_while_shared).unwrap_err().to_string();
    assert!(err2.contains("cannot mutate xs[_] while xs is borrowed"), "{err2}");

    let assign_local_while_borrowed = parse(r#"
fn main() -> i32 {
    let mut x = 1;
    let r = &x;
    x = 2;
    r
}
"#).unwrap();
    let err3 = typecheck(&assign_local_while_borrowed).unwrap_err().to_string();
    assert!(err3.contains("cannot mutate x while x is borrowed"), "{err3}");
}

#[test]
fn borrows_reject_mutating_immutable_place_or_borrow() {
    let mut_borrow_immut_var = parse(r#"
fn main() -> i32 {
    let x = 1;
    let r = &mut x;
    r
}
"#).unwrap();
    let err1 = typecheck(&mut_borrow_immut_var).unwrap_err().to_string();
    assert!(err1.contains("cannot mutably borrow immutable variable x"), "{err1}");

    let write_through_shared = parse(r#"
fn bad(xs: &[i32; 3]) -> i32 {
    xs[0] = 1;
    xs[0]
}
fn main() -> i32 {
    let xs = [0, 0, 0];
    bad(&xs)
}
"#).unwrap();
    let err2 = typecheck(&write_through_shared).unwrap_err().to_string();
    assert!(err2.contains("cannot mutate elements through immutable borrow"), "{err2}");

    let upgrade_shared_borrow = parse(r#"
fn main() -> i32 {
    let mut xs = [1, 2, 3];
    let r = &xs;
    let m = &mut r;
    m[0]
}
"#).unwrap();
    let err3 = typecheck(&upgrade_shared_borrow).unwrap_err().to_string();
    assert!(err3.contains("cannot mutably borrow through immutable borrow r"), "{err3}");

    let write_projected_shared = parse(r#"
fn bad(r: &{ items: [i32; 3] }) -> i32 {
    r.items[0] = 9;
    r.items[0]
}
fn main() -> i32 {
    let rec = { items: [1, 2, 3] };
    bad(&rec)
}
"#).unwrap();
    let err4 = typecheck(&write_projected_shared).unwrap_err().to_string();
    assert!(err4.contains("immutable borrow r"), "{err4}");
}

#[test]
fn borrows_reject_conservative_array_index_aliasing_and_overlapping_fields() {
    let array_indices = parse(r#"
fn main() -> i32 {
    let mut xs = [1, 2, 3];
    let a = &mut xs[0];
    let b = &mut xs[1];
    a + b
}
"#).unwrap();
    let err1 = typecheck(&array_indices).unwrap_err().to_string();
    assert!(err1.contains("cannot mutably borrow xs[_] more than once"), "{err1}");

    let parent_and_field = parse(r#"
fn main() -> i32 {
    let mut rec = { left: 1, right: 2 };
    let whole = &mut rec;
    let part = &mut rec.left;
    whole.right + part
}
"#).unwrap();
    let err2 = typecheck(&parent_and_field).unwrap_err().to_string();
    assert!(err2.contains("cannot mutably borrow rec.left more than once"), "{err2}");

    let same_field = parse(r#"
fn main() -> i32 {
    let mut rec = { left: 1, right: 2 };
    let a = &mut rec.left;
    let b = &mut rec.left;
    a + b
}
"#).unwrap();
    let err3 = typecheck(&same_field).unwrap_err().to_string();
    assert!(err3.contains("cannot mutably borrow rec.left more than once"), "{err3}");
}

#[test]
fn borrows_reject_second_class_escapes() {
    let return_borrow = parse("fn bad(x: &i32) -> &i32 { x }\nfn main() -> i32 { 0 }\n").unwrap();
    let err1 = typecheck(&return_borrow).unwrap_err().to_string();
    assert!(err1.contains("second-class borrow"), "{err1}");

    let record_borrow = parse(r#"
fn main() -> i32 {
    let x = 1;
    let rec = { r: &x };
    rec.r
}
"#).unwrap();
    let err2 = typecheck(&record_borrow).unwrap_err().to_string();
    assert!(err2.contains("second-class borrow cannot be stored in record field"), "{err2}");

    let array_borrow = parse(r#"
fn main() -> i32 {
    let x = 1;
    let xs = [&x];
    xs[0]
}
"#).unwrap();
    let err3 = typecheck(&array_borrow).unwrap_err().to_string();
    assert!(err3.contains("second-class borrow cannot be stored in an array"), "{err3}");

    let tuple_borrow = parse(r#"
fn main() -> i32 {
    let x = 1;
    let pair = tuple(&x, 2);
    pair.0
}
"#).unwrap();
    let err4 = typecheck(&tuple_borrow).unwrap_err().to_string();
    assert!(err4.contains("second-class borrow cannot be stored in a tuple"), "{err4}");

    let if_escape = parse(r#"
fn main() -> i32 {
    let a = [1, 2];
    let b = [3, 4];
    let r = if true { &a } else { &b };
    r[0]
}
"#).unwrap();
    let err5 = typecheck(&if_escape).unwrap_err().to_string();
    assert!(err5.contains("second-class borrow cannot escape an if expression"), "{err5}");

    let nested_borrow = parse("fn bad(x: & &i32) -> i32 { x }\nfn main() -> i32 { 0 }\n").unwrap();
    let err6 = typecheck(&nested_borrow).unwrap_err().to_string();
    assert!(err6.contains("nested borrow"), "{err6}");

    let mut_borrow_binding = parse(r#"
fn main() -> i32 {
    let x = 1;
    let mut r = &x;
    r
}
"#).unwrap();
    let err7 = typecheck(&mut_borrow_binding).unwrap_err().to_string();
    assert!(err7.contains("borrow binding r cannot be declared mutable"), "{err7}");

    let escape_as_slice = parse(r#"
fn leak(xs: &[i32; 3]) -> [i32] { xs }
fn main() -> i32 {
    let mut xs = [1, 2, 3];
    let s = leak(&xs);
    xs[0] = 9;
    s[0]
}
"#).unwrap();
    assert!(typecheck(&escape_as_slice).is_err());

    let explicit_borrow_to_slice = parse(r#"
fn main() -> i32 {
    let mut xs = [1, 2, 3];
    let view: [i32] = &xs;
    xs[0] = 9;
    view[0]
}
"#).unwrap();
    assert!(typecheck(&explicit_borrow_to_slice).is_err());

    let projected_inline_borrow_slice = parse(r#"
fn main() -> i32 {
    let mut rec = { items: [1, 2, 3] };
    let view: [i32] = (&rec).items;
    rec.items[0] = 9;
    view[0]
}
"#).unwrap();
    let err8 = typecheck(&projected_inline_borrow_slice).unwrap_err().to_string();
    assert!(err8.contains("cannot mutate rec.items[_] while rec.items is borrowed"), "{err8}");

    let nested_borrow_expr = parse(r#"
fn main() -> i32 {
    let x = 1;
    let r = & &x;
    r
}
"#).unwrap();
    assert!(typecheck(&nested_borrow_expr).is_err());

    let inline_mut_borrow_usage = parse(r#"
fn first(xs: [i32]) -> i32 { xs[0] }
fn main() -> i32 {
    let mut xs = [1, 2];
    (&mut xs)[0] = 9;
    let mut rec = { items: [3, 4] };
    first((&mut rec).items) + xs[0]
}
"#).unwrap();
    typecheck(&inline_mut_borrow_usage).unwrap();

    let inline_shared_borrow_write = parse(r#"
fn main() -> i32 {
    let mut rec = { items: [1, 2] };
    (&rec).items[0] = 9;
    rec.items[0]
}
"#).unwrap();
    let err9 = typecheck(&inline_shared_borrow_write).unwrap_err().to_string();
    assert!(err9.contains("cannot mutate elements through immutable borrow"), "{err9}");

    let inline_mut_borrow_reassigned_in_value = parse(r#"
fn main() -> i32 {
    let mut xs = [1, 2];
    (&mut xs)[0] = if true { xs = [3, 4]; 9 } else { 0 };
    xs[0]
}
"#).unwrap();
    let err10 = typecheck(&inline_mut_borrow_reassigned_in_value).unwrap_err().to_string();
    assert!(err10.contains("cannot mutate xs while xs is borrowed"), "{err10}");
}

#[test]
fn borrows_execute_natively_validate_wasm_and_execute_llvm() {
    let source = r#"
fn add_into(xs: &mut [mut i32], idx: i32, delta: i32) -> i32 {
    xs[idx] = xs[idx] + delta;
    xs[idx]
}
fn sum_slice(xs: &[i32]) -> i32 {
    let mut i = 0;
    let mut total = 0;
    while i < len(xs) {
        total = total + xs[i];
        i = i + 1;
    }
    total
}
fn read_record(r: &{ left: i32, right: i32 }) -> i32 {
    r.left + r.right
}
fn main() -> i32 {
    let mut xs = [10, 12, 5];
    let _a = add_into(&mut xs, 0, 5);
    let _b = add_into(&mut xs, 2, 3);
    let rec = { left: 4, right: 3 };
    let rec_sum = read_record(&rec);
    sum_slice(&xs) + rec_sum
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();

    // WASM validation smoke test
    let wasm = compile_wasm(&module).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();

    // Native x86-64 execution smoke test
    let native_path = temp_path("borrows-native");
    write_native_executable(&module, &native_path).unwrap();
    if cfg!(target_os = "linux") {
        let native_status = run_executable(&native_path);
        assert_eq!(native_status.code(), Some(42));
    }
    let _ = fs::remove_file(&native_path);

    // LLVM IR emission smoke test (and native execution when clang is installed)
    let llvm_ir = compile_llvm_ir(&module).unwrap();
    assert!(llvm_ir.contains("define internal i32 @heme_add_into(i8*"));
    assert!(llvm_ir.contains("define internal i32 @heme_sum_slice(i8*"));
    assert!(llvm_ir.contains("define internal i32 @heme_read_record(i8*"));
    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_ok()
    {
        let llvm_path = temp_path("borrows-llvm");
        write_llvm_executable(&module, &llvm_path).unwrap();
        let llvm_status = run_executable(&llvm_path);
        let _ = fs::remove_file(&llvm_path);
        let _ = fs::remove_file(llvm_path.with_extension("ll"));
        assert_eq!(llvm_status.code(), Some(42));
    }
}

#[test]
fn native_borrows_preserve_frames_and_do_not_memoize_borrowed_arrays() {
    let source = r#"
fn read_with_local_index(xs: &[i32; 2]) -> i32 {
    let r = &xs[if true { let idx = 1; idx } else { 0 }];
    r
}
fn rec_read(xs: &[i32; 2]) -> i32 {
    if xs[0] < 100 { xs[0] } else { rec_read(xs) + rec_read(xs) }
}
fn main() -> i32 {
    let mut xs = [10, 12];
    let first = rec_read(&xs);
    xs[0] = 20;
    let second = rec_read(&xs);
    let third = read_with_local_index(&xs);
    first + second + third
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let native_path = temp_path("borrows-native-frame-memo");
    write_host_fixture(&module, &native_path).unwrap();
    let status = run_executable(&native_path);
    let _ = fs::remove_file(&native_path);
    assert_eq!(status.code(), Some(42));
}

#[test]
fn self_hosted_pipeline_and_canonical_parity() {
    let canonical_mod = load_module(&PathBuf::from("selfhost/canonical_test.heme")).unwrap();
    typecheck(&canonical_mod).unwrap();

    // 1. Run selfhost/canonical_test.heme compiled by the Rust bootstrap native backend.
    let bootstrap_bin = temp_path("canonical-test-bootstrap");
    write_host_fixture(&canonical_mod, &bootstrap_bin).unwrap();
    let bootstrap_out = run_executable_output(&bootstrap_bin);
    assert_eq!(bootstrap_out.status.code(), Some(0), "stdout: {}", String::from_utf8_lossy(&bootstrap_out.stdout));
    assert!(String::from_utf8_lossy(&bootstrap_out.stdout).contains("OK canonical_test"));

    // 2. Compile and run selfhost/canonical_test.heme through the unified self-hosted native driver.
    let native_driver = load_module(&PathBuf::from("selfhost/compiler_driver.heme")).unwrap();
    typecheck(&native_driver).unwrap();
    let stage1 = temp_path("canonical-stage1");
    write_host_fixture(&native_driver, &stage1).unwrap();
    let selfhost_bin = temp_path("canonical-test-selfhost");
    let status =
        compile_selfhosted_fixture(&stage1, "selfhost/canonical_test.heme", &selfhost_bin).status;
    assert_eq!(status.code(), Some(0));
    let selfhost_out = run_executable_output(&selfhost_bin);
    assert_eq!(selfhost_out.status.code(), Some(0), "stdout: {}", String::from_utf8_lossy(&selfhost_out.stdout));
    assert!(String::from_utf8_lossy(&selfhost_out.stdout).contains("OK canonical_test"));

    // 3. Compile selfhost/canonical_test.heme through the unified self-hosted WASM driver.
    let wasm_driver = load_module(&PathBuf::from("selfhost/wasm_driver.heme")).unwrap();
    typecheck(&wasm_driver).unwrap();
    let wasm_stage = temp_path("canonical-wasm-stage");
    write_host_fixture(&wasm_driver, &wasm_stage).unwrap();
    let wasm_out = temp_path("canonical-test.wasm");
    let status = Command::new(&wasm_stage)
        .arg("selfhost/canonical_test.heme")
        .arg(&wasm_out)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    wasmparser::Validator::new().validate_all(&fs::read(&wasm_out).unwrap()).unwrap();

    // 4. Compile examples/fib.heme through the unified self-hosted LLVM driver.
    let llvm_driver = load_module(&PathBuf::from("selfhost/llvm_driver.heme")).unwrap();
    typecheck(&llvm_driver).unwrap();
    let llvm_stage = temp_path("canonical-llvm-stage");
    write_host_fixture(&llvm_driver, &llvm_stage).unwrap();
    let llvm_out = temp_path("canonical-fib.ll");
    let status = Command::new(&llvm_stage)
        .arg("examples/fib.heme")
        .arg(&llvm_out)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    let llvm_ir = fs::read_to_string(&llvm_out).unwrap();
    assert!(llvm_ir.contains("target triple"));
    assert!(llvm_ir.contains("define void @heme_start("));
    assert!(llvm_ir.contains("define internal i32 @heme_user_main()"));

    // 5. Assert byte-for-byte parity between selfhost/canonical.heme and Rust's canonical_module + codebase semantic_hash.
    let fixture_source = "\
enum Maybe { None, Some(i32) }
fn helper(xs: [mut i32], r: { b: str, a: i64 }, p: (i32, bool)) -> i32 with fs, console, fs {
  let mut buf = array(4, 0);
  for k in 0..len(buf) { buf[k] = k; }
  for v in buf { if v == 3 { break; } }
  let mut i: i32 = 0;
  let mut acc = 0;
  while i < len(xs) && i < len(buf) {
    if i == 1 { continue; } else { };
    if i == 3 { break; } else { };
    buf[i] = xs[i] + 1;
    acc = acc + buf[i];
    i = i + 1;
  }
  let rec = { z: \"hi\\n\\\"there\\\"\", a: r.a + 1i64 };
  let picked = match Maybe::Some(acc) {
    Maybe::Some(v) => { v + p.0 }
    Maybe::None => { -1 }
  };
  if !p.1 { return 0; } else { };
  picked + len(rec.z)
}
fn main() -> i32 { 42 }
";
    let fixture_path = temp_path("canonical-parity-fixture.heme");
    fs::write(&fixture_path, fixture_source).unwrap();

    let rust_module = parse(fixture_source).unwrap();
    typecheck(&rust_module).unwrap();
    let expected_json = canonical_module(&rust_module);

    let db = temp_path("canonical-parity.db");
    let conn = connect(&db).unwrap();
    let hashes = ingest_source(&conn, &fixture_path, fixture_source).unwrap();
    let expected_enum_hash: String = conn
        .query_row(
            "SELECT semantic_hash FROM defs WHERE hash=?1",
            [hashes[0].clone()],
            |row| row.get(0),
        )
        .unwrap();
    let expected_helper_hash: String = conn
        .query_row(
            "SELECT semantic_hash FROM defs WHERE hash=?1",
            [hashes[1].clone()],
            |row| row.get(0),
        )
        .unwrap();

    let parity_driver_src = "\
import \"pipeline\";
import \"canonical\";
fn main() -> i32 with args, fs, console {
  match compile_frontend_file(arg(1)) {
    FrontendResult::FrontendError(message) => {
      print(concat(\"ERR:\", message));
      1
    }
    FrontendResult::FrontendOk(module) => {
      let enums = module_enums(module);
      let funcs = module_functions(module);
      print(concat(canonical_module(module), concat(\"\\n\", concat(semantic_hash_enum(enums[0]), concat(\"\\n\", semantic_hash_function(funcs[0]))))));
      0
    }
  }
}
";
    let parity_driver_path = PathBuf::from("selfhost").join(format!(
        "_canonical_parity_driver_{}.heme",
        std::process::id()
    ));
    fs::write(&parity_driver_path, parity_driver_src).unwrap();
    let parity_bin = temp_path("canonical-parity-bin");
    let parity_mod = load_module(&parity_driver_path).unwrap();
    let _ = fs::remove_file(&parity_driver_path);
    typecheck(&parity_mod).unwrap();
    write_host_fixture(&parity_mod, &parity_bin).unwrap();

    let parity_out = Command::new(&parity_bin).arg(&fixture_path).output().unwrap();
    assert_eq!(parity_out.status.code(), Some(0));
    let stdout = String::from_utf8(parity_out.stdout).unwrap();
    let mut lines = stdout.lines();
    let actual_json = lines.next().unwrap();
    let actual_enum_hash = lines.next().unwrap();
    let actual_helper_hash = lines.next().unwrap();
    assert_eq!(actual_json, expected_json);
    assert_eq!(actual_enum_hash, expected_enum_hash);
    assert_eq!(actual_helper_hash, expected_helper_hash);

    let _ = fs::remove_file(&bootstrap_bin);
    let _ = fs::remove_file(&stage1);
    let _ = fs::remove_file(&selfhost_bin);
    let _ = fs::remove_file(&wasm_stage);
    let _ = fs::remove_file(&wasm_out);
    let _ = fs::remove_file(&llvm_stage);
    let _ = fs::remove_file(&llvm_out);
    let _ = fs::remove_file(&fixture_path);
    let _ = fs::remove_file(&db);
    let _ = fs::remove_file(&parity_bin);
}

#[test]
fn zero_initialized_dynamic_arrays_preserve_semantics_in_native_and_llvm() {
    let source = "\
fn main() -> i32 {
  let a = array(64, 0);
  let b = array(16, 0i64);
  let c = array(16, false);
  let d = array(8, 7);
  let e = array(4, true);
  let mut i = 0;
  let mut bad = 0;
  while i < 64 {
    if a[i] != 0 { bad = bad + 1; } else { bad = bad; };
    i = i + 1;
  }
  let mut j = 0;
  while j < 16 {
    if b[j] != 0i64 { bad = bad + 10; } else { bad = bad; };
    if c[j] { bad = bad + 20; } else { bad = bad; };
    j = j + 1;
  }
  let mut k = 0;
  while k < 8 {
    if d[k] != 7 { bad = bad + 30; } else { bad = bad; };
    k = k + 1;
  }
  if !e[0] || !e[3] { bad = bad + 40; } else { bad = bad; };
  bad
}
";
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();

    let native_bin = temp_path("zero-init-array-native");
    write_native_executable(&module, &native_bin).unwrap();
    if cfg!(target_os = "linux") {
        let native_status = run_executable(&native_bin);
        assert_eq!(native_status.code(), Some(0));
    }
    let _ = fs::remove_file(&native_bin);

    let ir = compile_llvm_ir(&module).unwrap();
    assert!(!ir.contains("array.init.cond0"), "zero-literal arrays should skip init loop");
    if heme::llvm::toolchain_command("clang").arg("--version").output().is_ok() {
        let llvm_bin = temp_path("zero-init-array-llvm");
        write_llvm_executable(&module, &llvm_bin).unwrap();
        let llvm_status = run_executable(&llvm_bin);
        assert_eq!(llvm_status.code(), Some(0));
        let _ = fs::remove_file(&llvm_bin);
        let _ = fs::remove_file(llvm_bin.with_extension("ll"));
    }

    // Negative length (including zero-extended wrapping i32) must still trap on both backends.
    let neg_source = "fn main() -> i32 { let n = 2147483647 + 1; let a = array(n, 0); 0 }";
    let neg_mod = parse(neg_source).unwrap();
    typecheck(&neg_mod).unwrap();

    let neg_native = temp_path("zero-init-neg-native");
    write_native_executable(&neg_mod, &neg_native).unwrap();
    if cfg!(target_os = "linux") {
        let neg_native_status = run_executable(&neg_native);
        assert!(!neg_native_status.success());
    }
    let _ = fs::remove_file(&neg_native);

    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_ok()
    {
        let neg_llvm = temp_path("zero-init-neg-llvm");
        write_llvm_executable(&neg_mod, &neg_llvm).unwrap();
        let neg_llvm_status = run_executable(&neg_llvm);
        assert!(!neg_llvm_status.success());
        let _ = fs::remove_file(&neg_llvm);
        let _ = fs::remove_file(neg_llvm.with_extension("ll"));
    }
}

#[test]
fn llvm_affine_recurrence_unrolling_preserves_wrapping_semantics() {
    let source = "\
fn parse_i32(s: str) -> i32 {
  let n = len(s);
  let mut i = 0;
  let mut neg = false;
  if n > 0 && s[0] == 45 {
    neg = true;
    i = 1;
  } else {
    neg = false;
  };
  let mut acc = 0;
  while i < n {
    acc = acc * 10 + (s[i] - 48);
    i = i + 1;
  }
  if neg { 0 - acc } else { acc }
}

fn mix_general(start: i32, limit: i32) -> i32 {
  let mut i = start;
  let mut x = 17;
  let mut y = -23;
  let mut acc = 0;
  while i < limit {
    x = x * 1103515245 + 12345;
    y = y * -7 - 11;
    acc = acc ^ (x + y + i);
    i = i + 1;
  }
  (acc + i) & 127
}

fn main() -> i32 with args {
  let start = parse_i32(arg(1));
  let limit = parse_i32(arg(2));
  mix_general(start, limit)
}
";
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let ir = compile_llvm_ir(&module).unwrap();
    assert!(ir.contains("while.unroll.body"));

    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let llvm_bin = temp_path("affine-unroll-llvm");
    write_llvm_executable(&module, &llvm_bin).unwrap();

    let reference = |start: i32, limit: i32| -> i32 {
        let mut i = start;
        let mut x: i32 = 17;
        let mut y: i32 = -23;
        let mut acc: i32 = 0;
        while i < limit {
            x = x.wrapping_mul(1103515245).wrapping_add(12345);
            y = y.wrapping_mul(-7).wrapping_sub(11);
            acc ^= x.wrapping_add(y).wrapping_add(i);
            i = i.wrapping_add(1);
        }
        acc.wrapping_add(i) & 127
    };

    let cases = [
        (0, 0),
        (5, 2),
        (0, 1),
        (0, 2),
        (0, 3),
        (0, 7),
        (0, 8),
        (0, 9),
        (0, 15),
        (0, 16),
        (0, 17),
        (-5, 6),
        (-20, -3),
        (0, 100),
    ];
    for (start, limit) in cases {
        let start_arg = start.to_string();
        let limit_arg = limit.to_string();
        let status = run_executable_with_args(
            &llvm_bin,
            &[std::ffi::OsStr::new(&start_arg), std::ffi::OsStr::new(&limit_arg)],
        );
        assert_eq!(
            status.code(),
            Some(reference(start, limit)),
            "mismatch for start={start}, limit={limit}"
        );
    }
    let _ = fs::remove_file(&llvm_bin);
    let _ = fs::remove_file(llvm_bin.with_extension("ll"));

    // Affine loop with short-circuit boolean op must fall back cleanly to valid IR.
    let sc_source = "\
fn main() -> i32 {
  let mut i = 0;
  let mut x = 3;
  let mut flag = false;
  while i < 12 {
    x = x * 5 + 1;
    flag = flag || (x == 16);
    i = i + 1;
  }
  if flag { 1 } else { 0 }
}
";
    let sc_mod = parse(sc_source).unwrap();
    typecheck(&sc_mod).unwrap();
    let sc_bin = temp_path("affine-shortcircuit-llvm");
    write_llvm_executable(&sc_mod, &sc_bin).unwrap();
    let sc_status = run_executable(&sc_bin);
    assert_eq!(sc_status.code(), Some(1));
    let _ = fs::remove_file(&sc_bin);
    let _ = fs::remove_file(sc_bin.with_extension("ll"));
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "executes the direct x86-64 Linux backend"
)]
fn native_arithmetic_progression_reduction_preserves_wrapping_semantics() {
    let source = "\
fn parse_i32(s: str) -> i32 {
  let n = len(s);
  let mut i = 0;
  let mut neg = false;
  if n > 0 && s[0] == 45 {
    neg = true;
    i = 1;
  } else {
    neg = false;
  };
  let mut acc = 0;
  while i < n {
    acc = acc * 10 + (s[i] - 48);
    i = i + 1;
  }
  if neg { 0 - acc } else { acc }
}

fn sum_to_param(n: i32) -> i32 {
  let mut i = 0;
  let mut acc = 0;
  while i < n {
    acc = acc + i;
    i = i + 1;
  }
  acc & 127
}

fn sum_range(start: i32, limit: i32) -> i32 {
  let mut i = start;
  let mut acc = 13;
  while i < limit {
    acc = acc + i;
    i = i + 1;
  }
  let p = sum_to_param(limit);
  (acc + i + p) & 127
}

fn main() -> i32 with args {
  let start = parse_i32(arg(1));
  let limit = parse_i32(arg(2));
  sum_range(start, limit)
}
";
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let native_bin = temp_path("arith-prog-native");
    write_native_executable(&module, &native_bin).unwrap();

    let reference = |start: i32, limit: i32| -> i32 {
        let mut i = start;
        let mut acc: i32 = 13;
        while i < limit {
            acc = acc.wrapping_add(i);
            i = i.wrapping_add(1);
        }
        let mut pi = 0;
        let mut pacc: i32 = 0;
        while pi < limit {
            pacc = pacc.wrapping_add(pi);
            pi = pi.wrapping_add(1);
        }
        acc.wrapping_add(i).wrapping_add(pacc & 127) & 127
    };

    let cases = [
        (0, 0),
        (5, 2),
        (0, 1),
        (0, 100),
        (0, 101),
        (-10, 15),
        (-25, -4),
        (0, 100_000),
        (0, 20_000_000),
    ];
    for (start, limit) in cases {
        let start_arg = start.to_string();
        let limit_arg = limit.to_string();
        let status = run_executable_with_args(
            &native_bin,
            &[std::ffi::OsStr::new(&start_arg), std::ffi::OsStr::new(&limit_arg)],
        );
        assert_eq!(
            status.code(),
            Some(reference(start, limit)),
            "mismatch for start={start}, limit={limit}"
        );
    }
    let _ = fs::remove_file(&native_bin);

    // Negative reduced sum must compare equal to a scalar-added negative i32.
    let neg_sum_source = "\
fn main() -> i32 {
  let mut i = -10;
  let mut acc = 0;
  while i < 0 {
    acc = acc + i;
    i = i + 1;
  }
  let z = 0;
  let expected = z + (-55);
  if acc == expected { 1 } else { 0 }
}
";
    let neg_sum_mod = parse(neg_sum_source).unwrap();
    typecheck(&neg_sum_mod).unwrap();
    let neg_sum_bin = temp_path("arith-prog-neg-cmp-native");
    write_native_executable(&neg_sum_mod, &neg_sum_bin).unwrap();
    let neg_sum_status = run_executable(&neg_sum_bin);
    assert_eq!(neg_sum_status.code(), Some(1));
    let _ = fs::remove_file(&neg_sum_bin);
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "executes the direct x86-64 Linux backend"
)]
fn native_affine_recurrence_unrolling_preserves_wrapping_semantics() {
    let source = "\
fn parse_i32(s: str) -> i32 {
  let n = len(s);
  let mut i = 0;
  let mut neg = false;
  if n > 0 && s[0] == 45 {
    neg = true;
    i = 1;
  } else {
    neg = false;
  };
  let mut acc = 0;
  while i < n {
    acc = acc * 10 + (s[i] - 48);
    i = i + 1;
  }
  if neg { 0 - acc } else { acc }
}

fn mix_general(start: i32, limit: i32) -> i32 {
  let mut i = start;
  let mut x = 17;
  let mut y = -23;
  let mut acc = 0;
  while i < limit {
    x = x * 1103515245 + 12345;
    y = y * -7 - 11;
    acc = acc ^ (x + y + i);
    i = i + 1;
  }
  (acc + i) & 127
}

fn main() -> i32 with args {
  let start = parse_i32(arg(1));
  let limit = parse_i32(arg(2));
  mix_general(start, limit)
}
";
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let native_bin = temp_path("native-affine-unroll");
    write_native_executable(&module, &native_bin).unwrap();

    let bytes = fs::read(&native_bin).unwrap();
    let mut ak = 1103515245i32;
    let mut bk = 12345i32;
    for _ in 1..8 {
        ak = ak.wrapping_mul(1103515245);
        bk = bk.wrapping_mul(1103515245).wrapping_add(12345);
    }
    assert!(
        bytes.windows(4).any(|window| window == ak.to_le_bytes()),
        "composed direct-native affine coefficient missing"
    );

    let reference = |start: i32, limit: i32| -> i32 {
        let mut i = start;
        let mut x: i32 = 17;
        let mut y: i32 = -23;
        let mut acc: i32 = 0;
        while i < limit {
            x = x.wrapping_mul(1103515245).wrapping_add(12345);
            y = y.wrapping_mul(-7).wrapping_sub(11);
            acc ^= x.wrapping_add(y).wrapping_add(i);
            i = i.wrapping_add(1);
        }
        acc.wrapping_add(i) & 127
    };

    for (start, limit) in [
        (0, 0),
        (5, 2),
        (0, 1),
        (0, 2),
        (0, 3),
        (0, 7),
        (0, 8),
        (0, 9),
        (0, 15),
        (0, 16),
        (0, 17),
        (-5, 6),
        (-20, -3),
        (0, 100),
    ] {
        let start_arg = start.to_string();
        let limit_arg = limit.to_string();
        let status = run_executable_with_args(
            &native_bin,
            &[std::ffi::OsStr::new(&start_arg), std::ffi::OsStr::new(&limit_arg)],
        );
        assert_eq!(
            status.code(),
            Some(reference(start, limit)),
            "mismatch for start={start}, limit={limit}"
        );
    }
    let _ = fs::remove_file(&native_bin);
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "executes the direct x86-64 Linux backend"
)]
fn native_masked_shift_and_bitwise_identities_preserve_semantics() {
    let source = "\
fn main() -> i32 {
  let mut x = -123456789;
  let mut y = 2023406814;
  let a = (x >> 16) & 65535;
  let b = (x >>> 16) & 65535;
  let c = (x >> 31) & 1;
  let d = (x >> 0) & -1;
  let e = (y >> 8) & 16777215;
  let f = (x >> 48) & 65535;
  let g = x & -1;
  let z = x & 0;
  if a == 63652 && b == a && c == 1 && d == x && e == 7903932 && f == a && g == x && z == 0 { 1 } else { 0 }
}
";
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let native_bin = temp_path("native-masked-shift-identities");
    write_native_executable(&module, &native_bin).unwrap();
    let status = run_executable(&native_bin);
    assert_eq!(status.code(), Some(1));
    let _ = fs::remove_file(&native_bin);
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "executes the direct x86-64 Linux backend"
)]
fn native_array_operand_addition_avoiding_stack_preserves_semantics() {
    let source = r#"
fn main() -> i32 {
  let mut xs = array(8, 0);
  let mut i = 0;
  while i < 8 {
    xs[i] = i * 7 + 1;
    i = i + 1;
  }
  let mut acc = 1;
  i = 0;
  while i < 8 {
    acc = acc * 31 + xs[i];
    i = i + 1;
  }
  acc & 127
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let native_bin = temp_path("native-array-add-r11");
    write_native_executable(&module, &native_bin).unwrap();
    let mut acc = 1i32;
    for i in 0..8i32 {
        acc = acc.wrapping_mul(31).wrapping_add(i.wrapping_mul(7).wrapping_add(1));
    }
    assert_eq!(run_executable(&native_bin).code(), Some(acc & 127));
    let _ = fs::remove_file(&native_bin);

    let trap_source = r#"
fn main() -> i32 {
  let xs = array(1, 1);
  let mut i = 0;
  let mut acc = 1;
  while i < 2 {
    acc = acc * 31 + xs[i];
    i = i + 1;
  }
  acc
}
"#;
    let module = parse(trap_source).unwrap();
    typecheck(&module).unwrap();
    let native_bin = temp_path("native-array-add-r11-trap");
    write_native_executable(&module, &native_bin).unwrap();
    let status = run_executable(&native_bin);
    let _ = fs::remove_file(&native_bin);
    assert_eq!(status.code(), None, "expected bounds trap (signal), got {status:?}");
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "executes the direct x86-64 Linux backend"
)]
fn native_proper_tail_calls_preserve_multi_param_semantics() {
    let source = r#"
fn down(x: i32, y: i32, z: i32) -> i32 {
  if x <= 0 {
    y + z
  } else {
    down(x - 1, z + 1, y + 2)
  }
}

fn nontail(x: i32) -> i32 {
  if x <= 0 { 0 } else { 1 + nontail(x - 1) }
}

fn main() -> i32 {
  let mut depth = 5000;
  (down(depth, 3, 5) + nontail(97)) & 127
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let native_bin = temp_path("native-proper-tail-calls");
    write_native_executable(&module, &native_bin).unwrap();

    let mut x = 5000i32;
    let mut y = 3i32;
    let mut z = 5i32;
    while x > 0 {
        let next_y = z.wrapping_add(1);
        z = y.wrapping_add(2);
        y = next_y;
        x -= 1;
    }
    let expected = y.wrapping_add(z).wrapping_add(97) & 127;
    assert_eq!(run_executable(&native_bin).code(), Some(expected));
    let _ = fs::remove_file(&native_bin);
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "executes the direct x86-64 Linux backend"
)]
fn native_recursive_inlining_preserves_unary_and_nested_call_semantics() {
    let source = r#"
fn incdeep(n: i32) -> i32 {
  if n <= 0 { 0 } else { 1 + incdeep(n - 1) }
}

fn tak(x: i32, y: i32, z: i32) -> i32 {
  if y < x {
    tak(tak(x - 1, y, z), tak(y - 1, z, x), tak(z - 1, x, y))
  } else {
    z
  }
}

fn main() -> i32 {
  let mut depth = 137;
  (incdeep(depth) + tak(9, 6, 3)) & 127
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let native_bin = temp_path("native-recursive-inline-oracle");
    write_native_executable(&module, &native_bin).unwrap();

    fn tak_ref(x: i32, y: i32, z: i32) -> i32 {
        if y < x {
            tak_ref(
                tak_ref(x - 1, y, z),
                tak_ref(y - 1, z, x),
                tak_ref(z - 1, x, y),
            )
        } else {
            z
        }
    }
    assert_eq!(run_executable(&native_bin).code(), Some((137 + tak_ref(9, 6, 3)) & 127));
    let _ = fs::remove_file(&native_bin);
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "executes the direct x86-64 Linux backend"
)]
fn native_recursive_multi_param_register_allocation_preserves_semantics() {
    let source = r#"
fn branchy(x: i32, y: i32, z: i32) -> i32 {
  if x <= 0 {
    y + z
  } else {
    branchy(x - 1, y + 1, z) + branchy(x - 2, z, y)
  }
}

fn main() -> i32 {
  branchy(7, 3, 5) & 127
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let native_bin = temp_path("native-recursive-multi-param-regalloc");
    write_native_executable(&module, &native_bin).unwrap();

    fn reference(x: i32, y: i32, z: i32) -> i32 {
        if x <= 0 {
            y.wrapping_add(z)
        } else {
            reference(x - 1, y.wrapping_add(1), z).wrapping_add(reference(x - 2, z, y))
        }
    }
    assert_eq!(run_executable(&native_bin).code(), Some(reference(7, 3, 5) & 127));
    let _ = fs::remove_file(&native_bin);
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "executes the direct x86-64 Linux backend"
)]
fn native_immediate_indexed_stores_preserve_semantics_and_bounds() {
    let source = r#"
fn main() -> i32 {
  let mut xs = array(4, 0);
  let mut ys = array(2, 0i64);
  xs[0] = -17;
  xs[1] = 31;
  xs[2] = 123456;
  ys[0] = -17i64;
  ys[1] = 123456789i64;
  (xs[0] + xs[1] + xs[2] + i32(ys[0] + ys[1])) & 127
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let native_bin = temp_path("native-immediate-indexed-stores");
    write_native_executable(&module, &native_bin).unwrap();
    let expected = (-17i32).wrapping_add(31).wrapping_add(123456).wrapping_add((-17i64).wrapping_add(123456789) as i32) & 127;
    assert_eq!(run_executable(&native_bin).code(), Some(expected));
    let _ = fs::remove_file(&native_bin);

    let trap_source = r#"
fn main() -> i32 {
  let mut xs = array(1, 0);
  xs[2] = 0;
  0
}
"#;
    let module = parse(trap_source).unwrap();
    typecheck(&module).unwrap();
    let native_bin = temp_path("native-immediate-indexed-store-trap");
    write_native_executable(&module, &native_bin).unwrap();
    let status = run_executable(&native_bin);
    let _ = fs::remove_file(&native_bin);
    assert_eq!(status.code(), None, "expected bounds trap (signal), got {status:?}");
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "executes the direct x86-64 Linux backend"
)]
fn native_inplace_variable_arithmetic_preserves_wrapping_semantics() {
    let source = "\
fn parse_i32(s: str) -> i32 {
  let n = len(s);
  let mut i = 0;
  let mut neg = false;
  if n > 0 && s[0] == 45 { neg = true; i = 1; } else { neg = false; };
  let mut acc = 0;
  while i < n { acc = acc * 10 + (s[i] - 48); i = i + 1; }
  if neg { 0 - acc } else { acc }
}

fn calc(a: i32, b: i32, n: i32) -> i32 {
  let mut x = a;
  let mut x64 = i64(a) + 1099511627776i64;
  let y64 = i64(b) - 1099511627776i64;
  let mut i = 0;
  while i < n {
    x = x + b;
    x = x * b;
    x = x ^ b;
    x = x - b;
    x = x | b;
    x64 = x64 + y64;
    x64 = x64 * y64;
    x64 = x64 ^ y64;
    x64 = x64 - y64;
    x64 = x64 | y64;
    i = i + 1;
  }
  (x ^ i32(x64)) & 127
}

fn main() -> i32 with args {
  calc(parse_i32(arg(1)), parse_i32(arg(2)), parse_i32(arg(3)))
}
";
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let native_bin = temp_path("native-inplace-variable-arithmetic");
    write_native_executable(&module, &native_bin).unwrap();

    let reference = |a: i32, b: i32, n: i32| -> i32 {
        let mut x = a;
        let mut x64 = (a as i64).wrapping_add(1099511627776);
        let y64 = (b as i64).wrapping_sub(1099511627776);
        for _ in 0..n.max(0) {
            x = x.wrapping_add(b);
            x = x.wrapping_mul(b);
            x ^= b;
            x = x.wrapping_sub(b);
            x |= b;
            x64 = x64.wrapping_add(y64);
            x64 = x64.wrapping_mul(y64);
            x64 ^= y64;
            x64 = x64.wrapping_sub(y64);
            x64 |= y64;
        }
        (x ^ (x64 as i32)) & 127
    };
    for (a, b, n) in [(0, 1, 0), (3, 5, 4), (-123456789, 65537, 5), (i32::MAX, -17, 3), (i32::MIN + 1, 31, 2)] {
        let aa = a.to_string();
        let bb = b.to_string();
        let nn = n.to_string();
        let status = run_executable_with_args(
            &native_bin,
            &[std::ffi::OsStr::new(&aa), std::ffi::OsStr::new(&bb), std::ffi::OsStr::new(&nn)],
        );
        assert_eq!(status.code(), Some(reference(a, b, n)), "a={a} b={b} n={n}");
    }
    let _ = fs::remove_file(&native_bin);
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "executes the direct x86-64 Linux backend"
)]
fn native_bitwise_zero_identity_preserves_strict_evaluation() {
    for (idx, source) in [
        r#"
fn main() -> i32 {
  let a = array(1, 1);
  a[2] & 0
}
"#,
        r#"
fn main() -> i32 {
  let a = array(1, 1);
  0 & a[2]
}
"#,
    ]
    .iter()
    .enumerate()
    {
        let module = parse(source).unwrap();
        typecheck(&module).unwrap();
        let native_bin = temp_path(&format!("native-bitzero-strict-{idx}"));
        write_native_executable(&module, &native_bin).unwrap();
        let status = run_executable(&native_bin);
        let _ = fs::remove_file(&native_bin);
        assert_eq!(status.code(), None, "expected bounds trap (signal) for case {idx}, got {status:?}");
    }
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "executes the direct x86-64 Linux backend"
)]
fn native_multiply_strength_reduction_preserves_wrapping_semantics() {
    let source = "\
fn parse_i32(s: str) -> i32 {
  let n = len(s);
  let mut i = 0;
  let mut neg = false;
  if n > 0 && s[0] == 45 {
    neg = true;
    i = 1;
  } else {
    neg = false;
  };
  let mut acc = 0;
  while i < n {
    acc = acc * 10 + (s[i] - 48);
    i = i + 1;
  }
  if neg { 0 - acc } else { acc }
}

fn multipliers(x: i32) -> i32 {
  (x * 0) ^ (x * 1) ^ (x * -1) ^ (x * 2) ^ (x * 3) ^ (x * 5) ^ (x * 7) ^ (x * 9) ^ (x * 15) ^ (x * 17) ^ (x * 31) ^ (x * 33) ^ (x * 63) ^ (x * 65) ^ (x * 127)
}

fn main() -> i32 with args {
  multipliers(parse_i32(arg(1))) & 127
}
";
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let native_bin = temp_path("native-multiply-strength");
    write_native_executable(&module, &native_bin).unwrap();

    let reference = |x: i32| -> i32 {
        let mut out = 0i32;
        for multiplier in [0, 1, -1, 2, 3, 5, 7, 9, 15, 17, 31, 33, 63, 65, 127] {
            out ^= x.wrapping_mul(multiplier);
        }
        out & 127
    };
    for value in [0, 1, -1, 7, -123456789, i32::MAX, i32::MIN + 1] {
        let arg = value.to_string();
        let status = run_executable_with_args(&native_bin, &[std::ffi::OsStr::new(&arg)]);
        assert_eq!(status.code(), Some(reference(value)), "x={value}");
    }
    let _ = fs::remove_file(&native_bin);
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "executes the self-hosted Linux toolchain"
)]
fn self_hosted_native_memoization_handles_nested_and_colliding_calls() {
    let module = load_module(&PathBuf::from("selfhost/compiler_driver.heme")).unwrap();
    typecheck(&module).unwrap();
    let stage1 = temp_path("heme-memo-stage1");
    write_native_executable(&module, &stage1).unwrap();

    let stage2 = temp_path("heme-memo-stage2");
    assert_eq!(
        run_executable_with_args(
            &stage1,
            &[
                std::ffi::OsStr::new("selfhost/compiler_driver.heme"),
                stage2.as_os_str(),
            ],
        )
        .code(),
        Some(0)
    );

    let input = temp_path("memo-nested-input.heme");
    let output = temp_path("memo-nested-output");

    let cases = [
        (
            "nested_same_arg_i32",
            "fn g(x: i32) -> i32 { x + 10 }\n\
             fn f(x: i32) -> i32 { g(x) + 1 }\n\
             fn main() -> i32 {\n\
               let a = f(5);\n\
               let b = g(5);\n\
               let c = f(5);\n\
               if a == 16 && b == 15 && c == 16 { 42 } else { b }\n\
             }\n",
            42,
        ),
        (
            "nested_three_level_same_arg_i32",
            "fn h(x: i32) -> i32 { x * 2 }\n\
             fn g(x: i32) -> i32 { h(x) + 3 }\n\
             fn f(x: i32) -> i32 { g(x) + 5 }\n\
             fn main() -> i32 {\n\
               let a = f(7);\n\
               let b = h(7);\n\
               let c = g(7);\n\
               let d = f(7);\n\
               if a == 22 && b == 14 && c == 17 && d == 22 { 42 } else { 1 }\n\
             }\n",
            42,
        ),
        (
            "same_function_slot_collision_mod_1024",
            "fn f(x: i32) -> i32 {\n\
               if x < 1024 { x + 1 } else { f(x - 1024) + 10 }\n\
             }\n\
             fn main() -> i32 {\n\
               let a = f(1029);\n\
               let b = f(5);\n\
               let c = f(1029);\n\
               if a == 16 && b == 6 && c == 16 { 42 } else { b }\n\
             }\n",
            42,
        ),
        (
            "cross_function_pigeonhole_slot_collision",
            "fn g(y: i32) -> i32 { y * 3 + 1 }\n\
             fn f(x: i32) -> i32 {\n\
               let mut acc = 0;\n\
               let mut i = 0;\n\
               while i < 1024 {\n\
                 acc = acc + g(i);\n\
                 i = i + 1;\n\
               }\n\
               acc + x\n\
             }\n\
             fn main() -> i32 {\n\
               let a = f(7);\n\
               let mut ok = 1;\n\
               let mut i = 0;\n\
               while i < 1024 {\n\
                 if g(i) != i * 3 + 1 { ok = 0; } else { };\n\
                 i = i + 1;\n\
               }\n\
               if ok == 1 && a == f(7) { 42 } else { 1 }\n\
             }\n",
            42,
        ),
        (
            "nested_same_arg_and_colliding_i64",
            "fn g64(x: i64) -> i64 { x + 100i64 }\n\
             fn f64(x: i64) -> i64 { g64(x) + 1i64 }\n\
             fn step64(x: i64) -> i64 {\n\
               if x < 1024i64 { x + 2i64 } else { step64(x - 1024i64) + 10i64 }\n\
             }\n\
             fn main() -> i32 {\n\
               let key = 4294967301i64;\n\
               let a = f64(key);\n\
               let b = g64(key);\n\
               let c = step64(1029i64);\n\
               let d = step64(5i64);\n\
               if a == 4294967402i64 && b == 4294967401i64 && c == 17i64 && d == 7i64 { 42 } else { 1 }\n\
             }\n",
            42,
        ),
        (
            "nested_same_arg_bool",
            "fn gb(x: bool) -> bool { !x }\n\
             fn fb(x: bool) -> bool { !gb(x) }\n\
             fn main() -> i32 {\n\
               let a = fb(true);\n\
               let b = gb(true);\n\
               let c = fb(false);\n\
               let d = gb(false);\n\
               if a && !b && !c && d { 42 } else { 1 }\n\
             }\n",
            42,
        ),
        (
            "nested_wrapping_i32",
            "fn gw(x: i32) -> i32 { x + 1 }\n\
             fn fw(x: i32) -> i32 { gw(x) + 1 }\n\
             fn main() -> i32 {\n\
               let a = fw(2147483647);\n\
               let b = gw(2147483647);\n\
               if a == -2147483647 && b == -2147483648 { 42 } else { 1 }\n\
             }\n",
            42,
        ),
        (
            "nested_memoized_recursive_fib",
            "fn fib(n: i32) -> i32 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }\n\
             fn fib_plus(n: i32) -> i32 { fib(n) + 1 }\n\
             fn main() -> i32 {\n\
               let a = fib_plus(40);\n\
               let b = fib(40);\n\
               if a == 102334156 && b == 102334155 { 42 } else { 1 }\n\
             }\n",
            42,
        ),
    ];

    for (compiler_name, compiler) in [("stage1", &stage1), ("stage2", &stage2)] {
        for (name, source, expected) in cases {
            fs::write(&input, source).unwrap();
            let status = run_executable_with_args(compiler, &[input.as_os_str(), output.as_os_str()]);
            assert_eq!(status.code(), Some(0), "{compiler_name} failed to compile {name}");
            let actual = run_executable(&output).code();
            assert_eq!(actual, Some(expected), "{compiler_name} miscompiled {name}");
        }
    }

    let _ = fs::remove_file(&stage1);
    let _ = fs::remove_file(&stage2);
    let _ = fs::remove_file(&input);
    let _ = fs::remove_file(&output);
}

fn run_command_output(path: &PathBuf, args: &[&str]) -> Output {
    for attempt in 0..50 {
        match Command::new(path).args(args).output() {
            Err(error) if error.raw_os_error() == Some(26) && attempt < 49 => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            result => return result.unwrap(),
        }
    }
    unreachable!()
}

#[test]
fn self_hosted_spans_and_origin_table_diagnostics() {
    let span_mod = load_module(&PathBuf::from("selfhost/span_test.heme")).unwrap();
    typecheck(&span_mod).unwrap();

    // 1. Run selfhost/span_test.heme compiled by the Rust bootstrap native backend.
    let bootstrap_bin = temp_path("span-test-bootstrap");
    write_host_fixture(&span_mod, &bootstrap_bin).unwrap();
    let bootstrap_out = run_executable_output(&bootstrap_bin);
    assert_eq!(
        bootstrap_out.status.code(),
        Some(0),
        "stdout: {}",
        String::from_utf8_lossy(&bootstrap_out.stdout)
    );
    assert!(String::from_utf8_lossy(&bootstrap_out.stdout).contains("OK span_test"));

    // 2. Compile and run selfhost/span_test.heme through the self-hosted native compiler driver.
    let native_driver = load_module(&PathBuf::from("selfhost/compiler_driver.heme")).unwrap();
    typecheck(&native_driver).unwrap();
    let stage1 = temp_path("span-stage1");
    write_host_fixture(&native_driver, &stage1).unwrap();
    let selfhost_bin = temp_path("span-test-selfhost");
    let compile_out = compile_selfhosted_fixture(&stage1, "selfhost/span_test.heme", &selfhost_bin);
    assert_eq!(
        compile_out.status.code(),
        Some(0),
        "stdout: {}",
        String::from_utf8_lossy(&compile_out.stdout)
    );
    let selfhost_out = run_executable_output(&selfhost_bin);
    assert_eq!(
        selfhost_out.status.code(),
        Some(0),
        "stdout: {}",
        String::from_utf8_lossy(&selfhost_out.stdout)
    );
    assert!(String::from_utf8_lossy(&selfhost_out.stdout).contains("OK span_test"));

    // 3. Verify the self-hosted native driver reports file:line:col on a broken input file.
    let broken_path = temp_path("broken-diag.heme");
    let broken_out_bin = temp_path("broken-diag-out");
    fs::write(
        &broken_path,
        "fn main() -> i32 {\n  let bad: i32 = true;\n  bad\n}\n",
    )
    .unwrap();
    let broken_out = run_command_output(
        &stage1,
        &[broken_path.to_str().unwrap(), broken_out_bin.to_str().unwrap()],
    );
    assert_ne!(broken_out.status.code(), Some(0));
    let broken_stdout = String::from_utf8_lossy(&broken_out.stdout);
    let expected_loc = format!("{}:2:3:", broken_path.display());
    assert!(
        broken_stdout.contains(&expected_loc),
        "expected '{}' in diagnostic output, got: {}",
        expected_loc,
        broken_stdout
    );
    assert!(broken_stdout.contains("let initializer type mismatch"));

    // 4. Validate selfhost/span_test.heme compiled through the self-hosted WASM driver.
    let wasm_driver = load_module(&PathBuf::from("selfhost/wasm_driver.heme")).unwrap();
    typecheck(&wasm_driver).unwrap();
    let wasm_stage = temp_path("span-wasm-stage");
    write_host_fixture(&wasm_driver, &wasm_stage).unwrap();
    let wasm_out = temp_path("span-test.wasm");
    let wasm_compile = run_command_output(
        &wasm_stage,
        &["selfhost/span_test.heme", wasm_out.to_str().unwrap()],
    );
    assert_eq!(
        wasm_compile.status.code(),
        Some(0),
        "stdout: {}",
        String::from_utf8_lossy(&wasm_compile.stdout)
    );
    wasmparser::Validator::new()
        .validate_all(&fs::read(&wasm_out).unwrap())
        .unwrap();

    let _ = fs::remove_file(&bootstrap_bin);
    let _ = fs::remove_file(&stage1);
    let _ = fs::remove_file(&selfhost_bin);
    let _ = fs::remove_file(&broken_path);
    let _ = fs::remove_file(&broken_out_bin);
    let _ = fs::remove_file(&wasm_stage);
    let _ = fs::remove_file(&wasm_out);
}

#[test]
fn self_hosted_comptime_and_module_const() {
    // 1. Run selfhost/comptime_test.heme via Rust bootstrap native executable.
    let comptime_test = load_module(&PathBuf::from("selfhost/comptime_test.heme")).unwrap();
    typecheck(&comptime_test).unwrap();
    let bootstrap_bin = temp_path("comptime-test-bootstrap");
    write_host_fixture(&comptime_test, &bootstrap_bin).unwrap();
    let boot_out = run_command_output(&bootstrap_bin, &[]);
    assert_eq!(
        boot_out.status.code(),
        Some(0),
        "stdout: {}",
        String::from_utf8_lossy(&boot_out.stdout)
    );

    // 2. Compile and run selfhost/comptime_test.heme via self-hosted native compiler.
    let driver = load_module(&PathBuf::from("selfhost/compiler_driver.heme")).unwrap();
    typecheck(&driver).unwrap();
    let stage1 = temp_path("comptime-driver-stage1");
    write_host_fixture(&driver, &stage1).unwrap();
    let selfhost_bin = temp_path("comptime-test-selfhost");
    let compile_out =
        compile_selfhosted_fixture(&stage1, "selfhost/comptime_test.heme", &selfhost_bin);
    assert_eq!(
        compile_out.status.code(),
        Some(0),
        "stdout: {}",
        String::from_utf8_lossy(&compile_out.stdout)
    );
    let selfhost_out = run_command_output(&selfhost_bin, &[]);
    assert_eq!(
        selfhost_out.status.code(),
        Some(0),
        "stdout: {}",
        String::from_utf8_lossy(&selfhost_out.stdout)
    );

    // 3. End-to-end comptime + const program compiled through native, WASM, and LLVM self-hosted drivers.
    let e2e_path = temp_path("comptime-e2e.heme");
    let e2e_src = r#"enum Tag { Zero, Val(i32) }

fn sum_to(n: i32) -> i32 {
  let mut s = 0;
  let mut i = 1;
  while i <= n {
    s = s + i;
    i = i + 1;
  }
  s
}

const MAX32: i32 = 2147483647;
const WRAPPED_OK: bool = comptime { (MAX32 + 1) - 1 == MAX32 };
const SQUARES: [i32; 4] = comptime {
  let mut a = array(4, 0);
  let mut i = 0;
  while i < 4 {
    a[i] = i * i;
    i = i + 1;
  }
  a
};
const LABEL: str = comptime { concat("he", "me") };
const CFG: { bonus: i32, tag: Tag } = comptime { { bonus: sum_to(5), tag: Tag::Val(7) } };

fn main() -> i32 {
  let base = comptime { sum_to(6) };
  let tval = match CFG.tag {
    Tag::Zero => { 0 }
    Tag::Val(n) => { n }
  };
  let wrap = if WRAPPED_OK { 1 } else { 0 };
  base + SQUARES[3] + len(LABEL) + CFG.bonus + tval + wrap
}
"#;
    // Expected: sum_to(6)=21 + SQUARES[3]=9 + len("heme")=4 + sum_to(5)=15 + tval=7 + wrap=1 = 57
    fs::write(&e2e_path, e2e_src).unwrap();

    // 3a. Self-hosted native backend -> execute -> expect exit code 57.
    let e2e_bin = temp_path("comptime-e2e-bin");
    let e2e_native = compile_selfhosted_fixture(&stage1, &e2e_path, &e2e_bin);
    assert_eq!(
        e2e_native.status.code(),
        Some(0),
        "native compile stdout: {}",
        String::from_utf8_lossy(&e2e_native.stdout)
    );
    assert_eq!(run_executable(&e2e_bin).code(), Some(57));

    // 3b. Self-hosted WASM backend -> validate with wasmparser.
    let wasm_driver = load_module(&PathBuf::from("selfhost/wasm_driver.heme")).unwrap();
    typecheck(&wasm_driver).unwrap();
    let wasm_stage = temp_path("comptime-wasm-stage");
    write_host_fixture(&wasm_driver, &wasm_stage).unwrap();
    let e2e_wasm = temp_path("comptime-e2e.wasm");
    let wasm_compile = run_command_output(
        &wasm_stage,
        &[e2e_path.to_str().unwrap(), e2e_wasm.to_str().unwrap()],
    );
    assert_eq!(
        wasm_compile.status.code(),
        Some(0),
        "wasm compile stdout: {}",
        String::from_utf8_lossy(&wasm_compile.stdout)
    );
    wasmparser::Validator::new()
        .validate_all(&fs::read(&e2e_wasm).unwrap())
        .unwrap();

    // 3c. Self-hosted LLVM IR backend -> verify IR emitted cleanly with lowered constants.
    let llvm_driver = load_module(&PathBuf::from("selfhost/llvm_driver.heme")).unwrap();
    typecheck(&llvm_driver).unwrap();
    let llvm_stage = temp_path("comptime-llvm-stage");
    write_host_fixture(&llvm_driver, &llvm_stage).unwrap();
    let e2e_ll = temp_path("comptime-e2e.ll");
    let llvm_compile = run_command_output(
        &llvm_stage,
        &[e2e_path.to_str().unwrap(), e2e_ll.to_str().unwrap()],
    );
    assert_eq!(
        llvm_compile.status.code(),
        Some(0),
        "llvm compile stdout: {}",
        String::from_utf8_lossy(&llvm_compile.stdout)
    );
    let ir_text = fs::read_to_string(&e2e_ll).unwrap();
    assert!(ir_text.contains("define void @heme_start("));
    assert!(ir_text.contains("define internal i32 @heme_user_main()"));

    let _ = fs::remove_file(&bootstrap_bin);
    let _ = fs::remove_file(&stage1);
    let _ = fs::remove_file(&selfhost_bin);
    let _ = fs::remove_file(&e2e_path);
    let _ = fs::remove_file(&e2e_bin);
    let _ = fs::remove_file(&wasm_stage);
    let _ = fs::remove_file(&e2e_wasm);
    let _ = fs::remove_file(&llvm_stage);
    let _ = fs::remove_file(&e2e_ll);
}

#[test]
fn self_hosted_comptime_array_aliasing_parity_and_rejection() {
    let driver = load_module(&PathBuf::from("selfhost/compiler_driver.heme")).unwrap();
    typecheck(&driver).unwrap();
    let stage1 = temp_path("comptime-alias-driver-stage1");
    write_host_fixture(&driver, &stage1).unwrap();

    // 1. Exact repro: runtime and comptime must both exit 7.
    let repro_rt_src = r#"fn main() -> i32 {
  let mut a = array(1, 0);
  let mut b = a;
  b[0] = 7;
  a[0]
}
"#;
    let repro_ct_src = r#"fn main() -> i32 {
  comptime {
    let mut a = array(1, 0);
    let mut b = a;
    b[0] = 7;
    a[0]
  }
}
"#;
    let repro_rt_path = temp_path("alias-repro-rt.heme");
    let repro_ct_path = temp_path("alias-repro-ct.heme");
    let repro_rt_bin = temp_path("alias-repro-rt-bin");
    let repro_ct_bin = temp_path("alias-repro-ct-bin");
    fs::write(&repro_rt_path, repro_rt_src).unwrap();
    fs::write(&repro_ct_path, repro_ct_src).unwrap();

    let out_rt = compile_selfhosted_fixture(&stage1, &repro_rt_path, &repro_rt_bin);
    assert_eq!(
        out_rt.status.code(),
        Some(0),
        "rt compile: {}",
        String::from_utf8_lossy(&out_rt.stdout)
    );
    let out_ct = compile_selfhosted_fixture(&stage1, &repro_ct_path, &repro_ct_bin);
    assert_eq!(
        out_ct.status.code(),
        Some(0),
        "ct compile: {}",
        String::from_utf8_lossy(&out_ct.stdout)
    );
    assert_eq!(run_executable(&repro_rt_bin).code(), Some(7));
    assert_eq!(run_executable(&repro_ct_bin).code(), Some(7));

    // 2. Runtime/comptime parity for helper-call aliasing, record alias, array(2, a) alias,
    //    and returning a non-shared mutated array after internal aliasing.
    let parity_body = r#"  let mut a = array(2, 0);
  let mut b = a;
  write0(b, 10);
  let r = { xs: a };
  r.xs[1] = 5;
  let mut c = array(1, 0);
  let mut dup = array(2, c);
  dup[0][0] = 7;
  a[0] + a[1] + dup[1][0]"#;
    let parity_rt_src = format!(
        "fn write0(xs: [mut i32], v: i32) -> i32 {{\n  let mut m = xs;\n  m[0] = v;\n  0\n}}\nfn compute_sum() -> i32 {{\n{parity_body}\n}}\nfn main() -> i32 {{\n  let sum = compute_sum();\n  let mut p = array(2, 0);\n  let mut q = p;\n  q[0] = 3;\n  q[1] = 4;\n  sum + p[0] + p[1]\n}}\n"
    );
    let parity_ct_src = format!(
        "fn write0(xs: [mut i32], v: i32) -> i32 {{\n  let mut m = xs;\n  m[0] = v;\n  0\n}}\nfn main() -> i32 {{\n  let sum = comptime {{\n{parity_body}\n  }};\n  let p = comptime {{\n    let mut a = array(2, 0);\n    let mut q = a;\n    q[0] = 3;\n    q[1] = 4;\n    a\n  }};\n  sum + p[0] + p[1]\n}}\n"
    );
    let parity_rt_path = temp_path("alias-parity-rt.heme");
    let parity_ct_path = temp_path("alias-parity-ct.heme");
    let parity_rt_bin = temp_path("alias-parity-rt-bin");
    let parity_ct_bin = temp_path("alias-parity-ct-bin");
    fs::write(&parity_rt_path, &parity_rt_src).unwrap();
    fs::write(&parity_ct_path, &parity_ct_src).unwrap();

    let p_rt_out = compile_selfhosted_fixture(&stage1, &parity_rt_path, &parity_rt_bin);
    assert_eq!(
        p_rt_out.status.code(),
        Some(0),
        "parity rt compile: {}",
        String::from_utf8_lossy(&p_rt_out.stdout)
    );
    let p_ct_out = compile_selfhosted_fixture(&stage1, &parity_ct_path, &parity_ct_bin);
    assert_eq!(
        p_ct_out.status.code(),
        Some(0),
        "parity ct compile: {}",
        String::from_utf8_lossy(&p_ct_out.stdout)
    );
    let rt_code = run_executable(&parity_rt_bin).code();
    let ct_code = run_executable(&parity_ct_bin).code();
    assert_eq!(rt_code, Some(29));
    assert_eq!(ct_code, rt_code);

    // 3. Conservative rejection: returning shared mutable arrays from comptime must fail cleanly.
    let shared_path = temp_path("alias-shared-reject.heme");
    let shared_bin = temp_path("alias-shared-reject-bin");
    fs::write(
        &shared_path,
        r#"fn main() -> i32 {
  let pair = comptime {
    let mut a = array(1, 0);
    [a, a]
  };
  pair[0][0]
}
"#,
    )
    .unwrap();
    let shared_out = run_command_output(
        &stage1,
        &[shared_path.to_str().unwrap(), shared_bin.to_str().unwrap()],
    );
    assert_ne!(shared_out.status.code(), Some(0));
    let shared_msg = format!(
        "{}{}",
        String::from_utf8_lossy(&shared_out.stdout),
        String::from_utf8_lossy(&shared_out.stderr)
    );
    assert!(
        shared_msg.contains("shared mutable array"),
        "unexpected diagnostic: {}",
        shared_msg
    );

    let _ = fs::remove_file(&stage1);
    let _ = fs::remove_file(&repro_rt_path);
    let _ = fs::remove_file(&repro_ct_path);
    let _ = fs::remove_file(&repro_rt_bin);
    let _ = fs::remove_file(&repro_ct_bin);
    let _ = fs::remove_file(&parity_rt_path);
    let _ = fs::remove_file(&parity_ct_path);
    let _ = fs::remove_file(&parity_rt_bin);
    let _ = fs::remove_file(&parity_ct_bin);
    let _ = fs::remove_file(&shared_path);
    let _ = fs::remove_file(&shared_bin);
}

#[test]
fn llvm_tail_recursion_elimination_preserves_arg_order_and_deep_stack() {
    let source = "\
fn sum_tail(n: i32, acc: i32) -> i32 {
  if n <= 0 {
    acc
  } else {
    sum_tail(n - 1, acc + n)
  }
}

fn gcd_swap(a: i32, b: i32) -> i32 {
  if b == 0 {
    a
  } else {
    gcd_swap(b, a % b)
  }
}

fn find_tail(n: i32, target: i32) -> i32 {
  let mut k = 0;
  while k < 2 {
    if n == target {
      return n;
    } else {
      k = k + 1;
    };
  }
  if n <= 0 {
    0
  } else {
    find_tail(n - 1, target)
  }
}

fn len(x: i32) -> i32 {
  if x == 0 {
    len(\"abc\")
  } else {
    x
  }
}

fn main() -> i32 {
  let s = sum_tail(200000, 0);
  let g = gcd_swap(1071, 462);
  let f = find_tail(100, 37);
  if g != 21 {
    return 1;
  } else {
    0
  };
  if f != 37 {
    return 2;
  } else {
    0
  };
  s & 127
}
";
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let ir = compile_llvm_ir(&module).unwrap();
    assert!(ir.contains("tail.loop"), "expected tail-recursion loop label in IR");
    assert!(
        !ir.contains("heme.inline1.sum_tail"),
        "pure tail-recursive function should not emit recursive inline helpers"
    );
    assert!(
        !ir.contains("call i32 @heme_gcd_swap(") || ir.matches("call i32 @heme_gcd_swap(").count() == 1,
        "gcd_swap should only be called from main, not recursively"
    );

    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_ok()
    {
        let bin = temp_path("llvm-tre-test");
        write_llvm_executable(&module, &bin).unwrap();
        let status = run_executable(&bin);
        let mut expected: i32 = 0;
        for n in 1..=200_000i32 {
            expected = expected.wrapping_add(n);
        }
        assert_eq!(status.code(), Some(expected & 127));
        let _ = fs::remove_file(&bin);
        let _ = fs::remove_file(bin.with_extension("ll"));
    }
}

#[test]
fn llvm_bounded_recursive_inlining_preserves_multi_arg_and_side_effects() {
    let source = "\
fn ack(m: i32, n: i32) -> i32 {
  if m == 0 {
    n + 1
  } else {
    if n == 0 {
      ack(m - 1, 1)
    } else {
      ack(m - 1, ack(m, n - 1))
    }
  }
}

fn comb(n: i32, k: i32) -> i32 {
  if k == 0 || k == n {
    1
  } else {
    comb(n - 1, k - 1) + comb(n - 1, k)
  }
}

fn comb_inline1() -> i32 {
  7
}

fn record_order(n: i32, log: [mut i32], idx: [mut i32]) -> i32 {
  if n <= 0 {
    0
  } else {
    let mut log_m = log;
    let mut idx_m = idx;
    let pos = idx_m[0];
    log_m[pos] = n;
    idx_m[0] = pos + 1;
    record_order(n - 1, log_m, idx_m) + record_order(n - 2, log_m, idx_m)
  }
}

fn main() -> i32 {
  let a = ack(3, 4);
  let c = comb(8, 3);
  if a != 125 {
    return 1;
  } else {
    0
  };
  if c != 56 || comb_inline1() != 7 {
    return 2;
  } else {
    0
  };
  let mut log = array(16, 0);
  let mut idx = array(1, 0);
  let _ = record_order(3, log, idx);
  if idx[0] != 4 || log[0] != 3 || log[1] != 2 || log[2] != 1 || log[3] != 1 {
    return 3;
  } else {
    0
  };
  0
}
";
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let ir = compile_llvm_ir(&module).unwrap();
    assert!(
        ir.contains("@heme.inline1.ack") && ir.contains("@heme.inline2.ack"),
        "expected bounded 2-level recursive inline helpers for ack"
    );
    assert!(
        ir.contains("alwaysinline nounwind"),
        "expected alwaysinline nounwind on recursive inline helpers"
    );

    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_ok()
    {
        let bin = temp_path("llvm-rec-inline-test");
        write_llvm_executable(&module, &bin).unwrap();
        let status = run_executable(&bin);
        assert_eq!(status.code(), Some(0));
        let _ = fs::remove_file(&bin);
        let _ = fs::remove_file(bin.with_extension("ll"));
    }
}

#[test]
fn logical_right_shift_lexing_parsing_precedence_formatting_and_typechecking() {
    // Lexing: >>> is a single token, distinct from >> and >; >>>> lexes as >>> followed by >.
    let tokens = lex("a >>> b >> c > d >>>> e").unwrap();
    let kinds: Vec<&str> = tokens.iter().map(|t| t.kind).collect();
    assert_eq!(
        kinds,
        vec!["ident", ">>>", "ident", ">>", "ident", ">", "ident", ">>>", ">", "ident", "eof"]
    );

    // Multibyte UTF-8 immediately after punctuation must not panic on 3-byte operator lookahead.
    let utf8_tokens = lex("f(\"é\")").unwrap();
    let utf8_kinds: Vec<&str> = utf8_tokens.iter().map(|t| t.kind).collect();
    assert_eq!(utf8_kinds, vec!["ident", "(", "string", ")", "eof"]);

    // Precedence and left-associativity:
    // - additive (+, -) binds tighter than >>>
    // - >>>, >>, << are left-associative at the same precedence level
    // - >>> binds tighter than comparisons (<, <=, >, >=) and bitwise &
    let prec_src = r#"
fn prec(a: i32, b: i32, c: i32) -> bool {
  let x = a + 1 >>> b - 1;
  let y = a >>> b >>> c;
  let z = a >> 1 >>> 2;
  (a >>> 1 < 0) && ((x & 7) == (y ^ z))
}
fn main() -> i32 { if prec(-1, 2, 1) { 1 } else { 0 } }
"#;
    let prec_mod = parse(prec_src).unwrap();
    typecheck(&prec_mod).unwrap();
    let prec_canon = canonical_module(&prec_mod);
    // a + 1 >>> b - 1 parses as (a + 1) >>> (b - 1)
    assert!(
        prec_canon.contains(r#"["binary",">>>",["binary","+",["var","a"],["int",1]],["binary","-",["var","b"],["int",1]]]"#),
        "unexpected additive/shift precedence: {prec_canon}"
    );
    // a >>> b >>> c parses as (a >>> b) >>> c
    assert!(
        prec_canon.contains(r#"["binary",">>>",["binary",">>>",["var","a"],["var","b"]],["var","c"]]"#),
        "unexpected >>> associativity: {prec_canon}"
    );
    // a >> 1 >>> 2 parses as (a >> 1) >>> 2
    assert!(
        prec_canon.contains(r#"["binary",">>>",["binary",">>",["var","a"],["int",1]],["int",2]]"#),
        "unexpected >> / >>> associativity: {prec_canon}"
    );
    // a >>> 1 < 0 parses as (a >>> 1) < 0
    assert!(
        prec_canon.contains(r#"["binary","<",["binary",">>>",["var","a"],["int",1]],["int",0]]"#),
        "unexpected shift/comparison precedence: {prec_canon}"
    );

    // Formatting / pretty-printing round-trip via semantic merge preserves >>> distinct from >>.
    let base = "fn f(x: i32) -> i32 { x >>> 1 }\nfn main() -> i32 { f(-2) }\n";
    let ours = "fn f(x: i32) -> i32 { x >>> 2 }\nfn main() -> i32 { f(-2) }\n";
    let theirs = "fn f(x: i32) -> i32 { x >>> 1 }\nfn g(x: i32) -> i32 { x >> 1 }\nfn main() -> i32 { f(-2) + g(-2) }\n";
    let (merged, conflicts) = merge_sources(base, ours, theirs).unwrap();
    assert!(conflicts.is_empty(), "unexpected merge conflicts: {conflicts:?}");
    assert!(merged.contains(">>>"), "formatted merge lost >>>: {merged}");
    assert!(merged.contains(">>"), "formatted merge lost >>: {merged}");
    let reparsed = parse(&merged).unwrap();
    typecheck(&reparsed).unwrap();

    // Typechecker rejects mismatched operands (i32 >>> i64, bool >>> i32).
    let bad_mixed = parse("fn main() -> i32 { -1 >>> 1i64 }\n").unwrap();
    assert!(typecheck(&bad_mixed).is_err());
    let bad_bool = parse("fn main() -> i32 { true >>> 1 }\n").unwrap();
    assert!(typecheck(&bad_bool).is_err());
}

#[test]
fn logical_right_shift_canonical_hashing_matches_between_bootstrap_and_selfhost() {
    let ushr_src = "fn shift_u(x: i32, y: i64) -> i32 { (x >>> 1) + i32(y >>> 1i64) }\nfn main() -> i32 { shift_u(-1, -1i64) }\n";
    let ashr_src = "fn shift_u(x: i32, y: i64) -> i32 { (x >> 1) + i32(y >> 1i64) }\nfn main() -> i32 { shift_u(-1, -1i64) }\n";

    let ushr_mod = parse(ushr_src).unwrap();
    let ashr_mod = parse(ashr_src).unwrap();
    typecheck(&ushr_mod).unwrap();
    typecheck(&ashr_mod).unwrap();

    let rust_ushr_canon = canonical_module(&ushr_mod);
    let rust_ashr_canon = canonical_module(&ashr_mod);
    assert_ne!(rust_ushr_canon, rust_ashr_canon);
    assert!(rust_ushr_canon.contains(r#"["binary",">>>""#));

    let cwd = std::env::current_dir().unwrap();
    let pipeline_imp = cwd.join("selfhost/pipeline");
    let canonical_imp = cwd.join("selfhost/canonical");
    // Verify self-hosted canonical.heme produces identical canonical JSON and distinct SHA-256 hash.
    let probe_src = format!(
        r#"import {pipeline_imp:?};
import {canonical_imp:?};
fn main() -> i32 with console {{
  let a = {ushr_lit};
  let b = {ashr_lit};
  let ca = match compile_frontend_source(a) {{
    FrontendResult::FrontendError(m) => {{ concat("ERR:", m) }}
    FrontendResult::FrontendOk(m) => {{ canonical_module(m) }}
  }};
  let ha = match compile_frontend_source(a) {{
    FrontendResult::FrontendError(m) => {{ concat("ERR:", m) }}
    FrontendResult::FrontendOk(m) => {{ semantic_hash_module(m) }}
  }};
  let hb = match compile_frontend_source(b) {{
    FrontendResult::FrontendError(m) => {{ concat("ERR:", m) }}
    FrontendResult::FrontendOk(m) => {{ semantic_hash_module(m) }}
  }};
  print(ca);
  if ha == hb {{ 1 }} else {{ 0 }}
}}
"#,
        ushr_lit = format!("{ushr_src:?}"),
        ashr_lit = format!("{ashr_src:?}"),
    );
    let probe_path = temp_path("ushr-canon-probe.heme");
    let probe_bin = temp_path("ushr-canon-probe-bin");
    fs::write(&probe_path, probe_src).unwrap();
    let probe_mod = load_module(&probe_path).unwrap();
    typecheck(&probe_mod).unwrap();
    write_host_fixture(&probe_mod, &probe_bin).unwrap();
    let out = run_executable_output(&probe_bin);
    let _ = fs::remove_file(&probe_path);
    let _ = fs::remove_file(&probe_bin);
    assert_eq!(out.status.code(), Some(0), "hash collision between >> and >>>");
    let selfhost_canon = String::from_utf8_lossy(&out.stdout);
    assert_eq!(selfhost_canon, rust_ushr_canon);
}

#[test]
fn logical_right_shift_executes_identically_across_all_bootstrap_and_selfhost_backends() {
    // Runtime + constant-folding program proving sign bits are zero-filled and shift counts
    // are masked mod 32 (i32) and mod 64 (i64).
    let runtime_source = r#"
fn ushr32(x: i32, s: i32) -> i32 { x >>> s }
fn ashr32(x: i32, s: i32) -> i32 { x >> s }
fn ushr64(x: i64, s: i64) -> i64 { x >>> s }
fn ashr64(x: i64, s: i64) -> i64 { x >> s }

fn bit_ok(cond: bool, bit: i32) -> i32 { if cond { 1 << bit } else { 0 } }

fn main() -> i32 {
  let neg1 = 0 - 1;
  let i32_min = 0 - 2147483647 - 1;
  let neg1_64: i64 = 0i64 - 1i64;
  let i64_min: i64 = 0i64 - 9223372036854775807i64 - 1i64;
  let mut score = 0;

  # i32 runtime: zero-fill sign bit vs arithmetic sign-extension
  score = score + bit_ok(ushr32(neg1, 1) == 2147483647 && ashr32(neg1, 1) == neg1, 0);
  score = score + bit_ok(ushr32(i32_min, 1) == 1073741824 && ushr32(i32_min, 31) == 1 && ashr32(i32_min, 31) == neg1, 1);
  # i32 runtime: shift-count masking mod 32 (0, 32, 33, -1)
  score = score + bit_ok(ushr32(neg1, 0) == neg1 && ushr32(neg1, 32) == neg1 && ushr32(neg1, 33) == 2147483647 && ushr32(i32_min, neg1) == 1, 2);

  # i64 runtime: zero-fill sign bit vs arithmetic sign-extension
  score = score + bit_ok(ushr64(neg1_64, 1i64) == 9223372036854775807i64 && ashr64(neg1_64, 1i64) == neg1_64, 3);
  score = score + bit_ok(ushr64(i64_min, 63i64) == 1i64 && ashr64(i64_min, 63i64) == neg1_64 && ushr64(i64_min, 1i64) == 4611686018427387904i64, 4);
  # i64 runtime: shift-count masking mod 64 (0, 64, 65, -1)
  score = score + bit_ok(ushr64(neg1_64, 0i64) == neg1_64 && ushr64(neg1_64, 64i64) == neg1_64 && ushr64(neg1_64, 65i64) == 9223372036854775807i64 && ushr64(i64_min, neg1_64) == 1i64, 5);

  # Constant-foldable pure expressions (literals + pure calls)
  score = score + bit_ok((-1 >>> 1) == 2147483647 && (-1 >>> 32) == -1 && (-1 >>> -1) == 1, 6);
  score = score + bit_ok((-1i64 >>> 1i64) == 9223372036854775807i64 && (-1i64 >>> 64i64) == -1i64 && (-1i64 >>> -1i64) == 1i64, 7);

  score
}
"#;
    let expected = 255; // all 8 checks (bits 0..=7)

    let module = parse(runtime_source).unwrap();
    typecheck(&module).unwrap();

    // 1. Bootstrap native x86-64
    let boot_native = temp_path("ushr-boot-native");
    write_host_fixture(&module, &boot_native).unwrap();
    assert_eq!(run_executable(&boot_native).code(), Some(expected));
    let _ = fs::remove_file(&boot_native);

    // 2. Bootstrap WASM
    let boot_wasm = compile_wasm(&module).unwrap();
    assert_eq!(run_wasm_main(&boot_wasm), WasmRun::Value(expected as i64));

    // 3. Bootstrap LLVM IR + execution
    let boot_ir = compile_llvm_ir(&module).unwrap();
    assert!(boot_ir.contains("lshr i32"), "bootstrap LLVM IR missing lshr i32");
    assert!(boot_ir.contains("lshr i64"), "bootstrap LLVM IR missing lshr i64");
    assert!(boot_ir.contains("and i32") && boot_ir.contains(", 31"), "bootstrap LLVM IR missing i32 shift mask");
    assert!(boot_ir.contains("and i64") && boot_ir.contains(", 63"), "bootstrap LLVM IR missing i64 shift mask");
    if heme::llvm::toolchain_command("clang").arg("--version").output().is_ok() {
        let boot_llvm = temp_path("ushr-boot-llvm");
        write_llvm_executable(&module, &boot_llvm).unwrap();
        assert_eq!(run_executable(&boot_llvm).code(), Some(expected));
        let _ = fs::remove_file(&boot_llvm);
        let _ = fs::remove_file(boot_llvm.with_extension("ll"));
    }

    let src_path = temp_path("ushr-runtime.heme");
    fs::write(&src_path, runtime_source).unwrap();

    // 4. Self-hosted native x86-64 (plus comptime/const evaluation!)
    let native_driver = load_module(&PathBuf::from("selfhost/compiler_driver.heme")).unwrap();
    typecheck(&native_driver).unwrap();
    let stage1_native = temp_path("ushr-stage1-native");
    write_host_fixture(&native_driver, &stage1_native).unwrap();
    let sh_native_out = temp_path("ushr-sh-native-bin");
    let st = compile_selfhosted_fixture(&stage1_native, &src_path, &sh_native_out);
    assert_eq!(st.status.code(), Some(0), "selfhost native compile: {}", String::from_utf8_lossy(&st.stdout));
    assert_eq!(run_executable(&sh_native_out).code(), Some(expected));
    let _ = fs::remove_file(&sh_native_out);

    // Self-hosted comptime & module const with >>>
    let comptime_src = r#"
const C32_HALF: i32 = (0 - 1) >>> 1;
const C32_SIGN: i32 = (0 - 2147483647 - 1) >>> 31;
const C32_MASK: i32 = (0 - 1) >>> 32;
const C64_HALF: i64 = (0i64 - 1i64) >>> 1i64;
const C64_SIGN: i64 = (0i64 - 9223372036854775807i64 - 1i64) >>> 63i64;
const C64_MASK: i64 = (0i64 - 1i64) >>> 64i64;

fn main() -> i32 {
  let ok_const = C32_HALF == 2147483647 && C32_SIGN == 1 && C32_MASK == -1
    && C64_HALF == 9223372036854775807i64 && C64_SIGN == 1i64 && C64_MASK == -1i64;
  let ct_val = comptime {
    let a = (0 - 1) >>> 1;
    let b = (0 - 2147483647 - 1) >>> -1;
    let c = (0i64 - 1i64) >>> 65i64;
    if a == 2147483647 && b == 1 && c == 9223372036854775807i64 { 42 } else { 0 }
  };
  if ok_const { ct_val } else { 0 }
}
"#;
    let ct_path = temp_path("ushr-comptime.heme");
    let ct_bin = temp_path("ushr-comptime-bin");
    fs::write(&ct_path, comptime_src).unwrap();
    let ct_compile = compile_selfhosted_fixture(&stage1_native, &ct_path, &ct_bin);
    assert_eq!(ct_compile.status.code(), Some(0), "selfhost comptime compile: {}", String::from_utf8_lossy(&ct_compile.stdout));
    assert_eq!(run_executable(&ct_bin).code(), Some(42));
    let _ = fs::remove_file(&ct_path);
    let _ = fs::remove_file(&ct_bin);
    let _ = fs::remove_file(&stage1_native);

    // 5. Self-hosted WASM
    let wasm_driver = load_module(&PathBuf::from("selfhost/wasm_driver.heme")).unwrap();
    typecheck(&wasm_driver).unwrap();
    let stage1_wasm = temp_path("ushr-stage1-wasm");
    write_host_fixture(&wasm_driver, &stage1_wasm).unwrap();
    let sh_wasm_out = temp_path("ushr-sh-wasm.wasm");
    let st = run_command_output(&stage1_wasm, &[src_path.to_str().unwrap(), sh_wasm_out.to_str().unwrap()]);
    assert_eq!(st.status.code(), Some(0), "selfhost wasm compile: {}", String::from_utf8_lossy(&st.stdout));
    let sh_wasm_bytes = fs::read(&sh_wasm_out).unwrap();
    assert_eq!(run_wasm_main(&sh_wasm_bytes), WasmRun::Value(expected as i64));
    let _ = fs::remove_file(&stage1_wasm);
    let _ = fs::remove_file(&sh_wasm_out);

    // 6. Self-hosted TIR-WASM
    let tir_wasm_driver = load_module(&PathBuf::from("selfhost/wasm_tir_driver.heme")).unwrap();
    typecheck(&tir_wasm_driver).unwrap();
    let stage1_tir_wasm = temp_path("ushr-stage1-tir-wasm");
    write_host_fixture(&tir_wasm_driver, &stage1_tir_wasm).unwrap();
    let sh_tir_wasm_out = temp_path("ushr-sh-tir-wasm.wasm");
    let st = run_command_output(&stage1_tir_wasm, &[src_path.to_str().unwrap(), sh_tir_wasm_out.to_str().unwrap()]);
    assert_eq!(st.status.code(), Some(0), "selfhost tir-wasm compile: {}", String::from_utf8_lossy(&st.stdout));
    let sh_tir_wasm_bytes = fs::read(&sh_tir_wasm_out).unwrap();
    assert_eq!(run_wasm_main(&sh_tir_wasm_bytes), WasmRun::Value(expected as i64));
    let _ = fs::remove_file(&stage1_tir_wasm);
    let _ = fs::remove_file(&sh_tir_wasm_out);

    // 7. Self-hosted LLVM IR + execution
    let llvm_driver = load_module(&PathBuf::from("selfhost/llvm_driver.heme")).unwrap();
    typecheck(&llvm_driver).unwrap();
    let stage1_llvm = temp_path("ushr-stage1-llvm");
    write_host_fixture(&llvm_driver, &stage1_llvm).unwrap();
    let sh_ir_path = temp_path("ushr-sh-llvm.ll");
    let st = run_command_output(&stage1_llvm, &[src_path.to_str().unwrap(), sh_ir_path.to_str().unwrap(), "--target", host_llvm_target()]);
    assert_eq!(st.status.code(), Some(0), "selfhost llvm compile: {}", String::from_utf8_lossy(&st.stdout));
    let sh_ir = fs::read_to_string(&sh_ir_path).unwrap();
    assert!(sh_ir.contains("lshr i32"), "selfhost LLVM IR missing lshr i32");
    assert!(sh_ir.contains("lshr i64"), "selfhost LLVM IR missing lshr i64");
    assert!(sh_ir.contains("and i32") && sh_ir.contains(", 31"), "selfhost LLVM IR missing i32 shift mask");
    assert!(sh_ir.contains("and i64") && sh_ir.contains(", 63"), "selfhost LLVM IR missing i64 shift mask");
    assert!(sh_ir.contains("sub i64 0, 1"), "selfhost LLVM IR must lower negated i64 operands as i64: {sh_ir}");
    if heme::llvm::toolchain_command("clang").arg("--version").output().is_ok() {
        let sh_llvm_bin = temp_path("ushr-sh-llvm-bin");
        compile_selfhosted_host(&sh_ir_path, &sh_llvm_bin);
        assert_eq!(run_executable(&sh_llvm_bin).code(), Some(expected));
        let _ = fs::remove_file(&sh_llvm_bin);
    }
    let _ = fs::remove_file(&stage1_llvm);
    let _ = fs::remove_file(&sh_ir_path);
    let _ = fs::remove_file(&src_path);
}

#[test]
fn llvm_heap_lazy_zero_and_large_allocations_keep_values() {
    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    // Runtime-zero initial values skip the fill loop; a large (hugepage-advised)
    // allocation followed by small ones must not overlap or lose values.
    let module = parse(r#"
fn main() -> i32 {
  let zero = i64(0);
  let mut big = array(700000, zero);
  big[699999] = 5i64;
  let mut ones = array(400000, 1);
  let mut flags = array(10, 1 == 2);
  flags[3] = true;
  let mut small = array(16, i64(0));
  small[15] = 9i64;
  let mut i = 0;
  let mut acc = 0i64;
  while i < len(big) {
    acc = acc + big[i];
    i = i + 1;
  }
  let mut j = 0;
  let mut count = 0;
  while j < len(ones) {
    count = count + ones[j];
    j = j + 1;
  }
  let flag = if flags[3] { 1 } else { 0 };
  let other = if flags[2] { 100 } else { 0 };
  i32(acc) + i32(small[15]) + i32(small[0]) + (count - 400000) + flag + other + i32(big[0]) + 27
}
"#).unwrap();
    typecheck(&module).unwrap();
    let path = temp_path("llvm-heap-lazy-zero");
    write_llvm_executable(&module, &path).unwrap();
    let status = run_executable(&path);
    let _ = fs::remove_file(&path);
    let _ = fs::remove_file(path.with_extension("ll"));
    assert_eq!(status.code(), Some(42));
}


#[test]


fn llvm_range_versioned_loops_keep_results_and_traps() {
    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let run = |name: &str, source: &str| {
        let module = parse(source).unwrap();
        typecheck(&module).unwrap();
        let ir = compile_llvm_ir(&module).unwrap();
        let path = temp_path(name);
        write_llvm_executable(&module, &path).unwrap();
        let status = run_executable(&path);
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(path.with_extension("ll"));
        (ir, status.code())
    };

    let (ir, code) = run("llvm-range-ok", r#"
fn shift(xs: [i64], ys: &mut [mut i64], base: i32, n: i32) -> i64 {
  let mut i = 0;
  let mut acc = 0i64;
  while i < n {
    ys[i + base] = xs[i] + xs[base + i];
    acc = acc + ys[i + base];
    i = i + 1;
  }
  acc
}

fn upto(s: str, last: i32) -> i32 {
  let mut i = 1;
  let mut acc = 0;
  while i <= last {
    acc = acc + s[i - 1];
    i = i + 1;
  }
  acc
}

fn main() -> i32 {
  let xs = array(8, 3i64);
  let mut ys = array(8, 0i64);
  i32(shift(xs, &mut ys, 2, 6)) + upto("abc", 3) - 294 + i32(ys[7])
}
"#);
    assert!(ir.contains("while.rangeok"), "expected a versioned loop");
    assert_eq!(code, Some(42));

    // Upper bound fails the preheader proof; the checked loop traps only after
    // performing the earlier in-range stores.
    let (_, code) = run("llvm-range-upper-trap", r#"
fn fill(xs: &mut [mut i32], n: i32) -> i32 {
  let mut i = 0;
  while i < n {
    xs[i] = 7;
    i = i + 1;
  }
  0
}

fn main() -> i32 {
  let mut xs = array(4, 0);
  fill(&mut xs, 5)
}
"#);
    assert_eq!(code, Some(134));

    let (_, code) = run("llvm-range-negative-trap", r#"
fn main() -> i32 {
  let xs = array(4, 1);
  let mut i = 0;
  let mut acc = 0;
  while i < 4 {
    acc = acc + xs[i - 1];
    i = i + 1;
  }
  acc
}
"#);
    assert_eq!(code, Some(134));

    // The proof fails (bound exceeds the length) but the loop leaves early, so
    // the checked fallback must run to completion without trapping.
    let (_, code) = run("llvm-range-fallback-break", r#"
fn main() -> i32 {
  let xs = array(4, 5);
  let mut i = 0;
  let mut acc = 0;
  while i <= 2147483647 {
    if i == 3 { break; } else { };
    acc = acc + xs[i];
    i = i + 1;
  }
  acc + 27
}
"#);
    assert_eq!(code, Some(42));

    // Accesses inside an untaken branch still participate in the proof; when
    // the proof fails the loop must still not trap.
    let (_, code) = run("llvm-range-conditional-site", r#"
fn main() -> i32 {
  let xs = array(4, 10);
  let mut i = 0;
  let mut acc = 0;
  while i < 4 {
    acc = acc + xs[i];
    if i > 100 { acc = acc + xs[i + 50]; } else { };
    i = i + 1;
  }
  acc + 2
}
"#);
    assert_eq!(code, Some(42));
}


#[test]

fn clock_monotonic_ns_requires_clock_effect_and_zero_args() {
    let missing_effect = parse(r#"
fn main() -> i32 {
  let t = clock_monotonic_ns();
  if t > 0i64 { 0 } else { 1 }
}
"#).unwrap();
    let err = typecheck(&missing_effect).unwrap_err().0;
    assert!(err.contains("clock"), "expected clock effect error, got: {err}");

    let wrong_arity = parse(r#"
fn main() -> i32 with clock {
  let t = clock_monotonic_ns(1);
  if t > 0i64 { 0 } else { 1 }
}
"#).unwrap();
    assert!(typecheck(&wrong_arity).is_err());

    let transitive_missing = parse(r#"
fn now() -> i64 with clock {
  clock_monotonic_ns()
}
fn main() -> i32 {
  if now() > 0i64 { 0 } else { 1 }
}
"#).unwrap();
    let err = typecheck(&transitive_missing).unwrap_err().0;
    assert!(err.contains("clock"), "expected transitive clock effect error, got: {err}");

    let valid = parse(r#"
fn main() -> i32 with clock {
  let t = clock_monotonic_ns();
  if t > 0i64 { 0 } else { 1 }
}
"#).unwrap();
    typecheck(&valid).unwrap();
    let wasm = compile_wasm(&valid).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
}

#[test]
fn clock_monotonic_ns_executes_in_direct_native_and_llvm_backends() {
    let source = r#"
fn frameless_clock(offset: i32) -> i64 with clock {
  clock_monotonic_ns() + i64(offset) - clock_monotonic_ns()
}

fn busy_work(n: i32) -> i32 {
  let mut i = 0;
  let mut acc = 0;
  while i < n {
    acc = acc + (i % 7);
    i = i + 1;
  }
  acc
}

fn main() -> i32 with clock {
  let t0 = clock_monotonic_ns();
  let sink = busy_work(200000);
  let t1 = clock_monotonic_ns();
  let t2 = clock_monotonic_ns();
  let delta = frameless_clock(100000000);
  let mut code = 0;
  if t0 <= 0i64 { code = code + 1; } else { };
  if t1 < t0 { code = code + 2; } else { };
  if t1 - t0 <= 0i64 { code = code + 4; } else { };
  if t2 < t1 { code = code + 8; } else { };
  if delta <= 0i64 { code = code + 16; } else { };
  if sink == 0 { code = code + 32; } else { };
  code
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();

    // Direct-native x86-64 ELF backend
    let native_path = temp_path("native-clock-monotonic-ns");
    write_native_executable(&module, &native_path).unwrap();
    if cfg!(target_os = "linux") {
        let native_status = run_executable(&native_path);
        assert_eq!(
            native_status.code(),
            Some(0),
            "direct-native clock_monotonic_ns failed with code {:?}",
            native_status.code()
        );
    }
    let _ = fs::remove_file(&native_path);

    // LLVM backend
    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_ok()
    {
        let llvm_path = temp_path("llvm-clock-monotonic-ns");
        write_llvm_executable(&module, &llvm_path).unwrap();
        let llvm_status = run_executable(&llvm_path);
        assert_eq!(llvm_status.code(), Some(0), "LLVM clock_monotonic_ns failed with code {:?}", llvm_status.code());
        let _ = fs::remove_file(&llvm_path);
        let _ = fs::remove_file(llvm_path.with_extension("ll"));
    }
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "executes the direct x86-64 Linux backend"
)]
fn native_regalloc_bce_not_and_shifts_preserve_exact_semantics() {
    // Verify bitwise NOT lowering, variable & immediate shifts, wrapping i32/i64 arithmetic,
    // array aliasing inside BCE-versioned loops, and break/continue inside versioned loops.
    let ok_src = r#"
fn compute_all(n: i32, seed: i32) -> i32 {
  let mask32 = -1;
  let mask64 = i64(-1);
  let mut a = array(n, 0);
  let mut alias = a;
  let mut i = 0;
  while i < n {
    let v = (i * 17 + seed) ^ mask32;
    let shifted = ((v << (i & 7)) ^ (v >>> ((i + 3) & 7))) ^ -1;
    a[i] = shifted;
    i = i + 1;
  }
  let mut acc = 0;
  let mut j = 0;
  while j < n {
    if j == 2 {
      j = j + 1;
      continue;
    } else {
      0;
    };
    alias[j] = alias[j] + 1;
    acc = acc + a[j];
    if j == n - 1 {
      break;
    } else {
      0;
    };
    j = j + 1;
  }
  let mut x64 = i64(seed) ^ mask64;
  let mut k = 0;
  while k < 16 {
    let s = i64(k + 1);
    let t = (x64 << s) ^ (x64 >>> s);
    x64 = (t ^ i64(-1)) + i64(1);
    k = k + 1;
  }
  (acc ^ i32(x64)) & 127
}

fn main() -> i32 {
  compute_all(12, 37)
}
"#;
    let ok_mod = parse(ok_src).unwrap();
    typecheck(&ok_mod).unwrap();
    let wasm = compile_wasm(&ok_mod).unwrap();
    let WasmRun::Value(expected) = run_wasm_main(&wasm) else {
        panic!("expected wasm value");
    };
    let ok_bin = temp_path("native-opt-ok");
    write_native_executable(&ok_mod, &ok_bin).unwrap();
    assert_eq!(run_executable(&ok_bin).code(), Some(expected as i32));
    let _ = fs::remove_file(&ok_bin);

    // Out-of-bounds cases inside BCE-candidate loops must still trap via slow fallback.
    let trap_cases = [
        // Upper bound exceeds array length
        r#"
fn main() -> i32 {
  let a = array(4, 1);
  let mut i = 0;
  let mut s = 0;
  while i < 5 {
    s = s + a[i];
    i = i + 1;
  }
  s
}
"#,
        // Negative start index
        r#"
fn main() -> i32 {
  let a = array(4, 1);
  let mut i = -1;
  let mut s = 0;
  while i < 4 {
    s = s + a[i];
    i = i + 1;
  }
  s
}
"#,
        // Offset index base + i exceeds length
        r#"
fn main() -> i32 {
  let a = array(6, 1);
  let base = 4;
  let mut i = 0;
  let mut s = 0;
  while i < 4 {
    s = s + a[base + i];
    i = i + 1;
  }
  s
}
"#,
    ];
    for (idx, trap_src) in trap_cases.iter().enumerate() {
        let m = parse(trap_src).unwrap();
        typecheck(&m).unwrap();
        let bin = temp_path(&format!("native-opt-trap-{idx}"));
        write_native_executable(&m, &bin).unwrap();
        let status = run_executable(&bin);
        let _ = fs::remove_file(&bin);
        assert_eq!(status.code(), None, "expected bounds trap (signal) for case {idx}, got {status:?}");
    }
}

#[test]
fn llvm_heap_scoped_functions_reuse_memory_without_breaking_aliases() {
    let source = r#"
enum Box { Wrap([i64]) }

fn fill(n: i32, seed: i32) -> i32 {
  let zero = 0;
  let mut a = array(n, zero);
  let mut b = array(n, 0);
  let mut f = array(n, 1 == 2);
  let mut bad = 0;
  let mut i = 0;
  while i < n {
    if a[i] != 0 || b[i] != 0 || f[i] { bad = bad + 1; } else { };
    a[i] = seed;
    b[i] = seed + 1;
    f[i] = true;
    i = i + 1;
  }
  bad
}

fn grow(n: i32) -> i32 {
  let mut big = array(n, i64(0));
  big[n - 1] = 3i64;
  i32(big[n - 1]) + i32(big[0]) + fill(64, 9)
}

fn bump(xs: &mut [mut i64], k: i32) -> unit {
  let mut tmp = array(8, i64(0));
  tmp[0] = i64(k);
  xs[0] = xs[0] + tmp[0];
}

fn depth(k: i32, s: i32) -> i32 {
  let t = array(4, k + s);
  if k == 0 { 0 } else { depth(k - 1, s) + fill(16, k) + t[0] - k - s }
}

fn make(n: i32) -> [i64] { array(n, i64(5)) }

fn wrap(n: i32) -> Box {
  let items: [i64] = array(n, i64(6));
  Box::Wrap(items)
}

fn stash(slots: [mut [mut i64]], n: i32) -> i32 {
  let mut s = slots;
  s[0] = array(n, i64(8));
  n
}

fn unwrap_first(b: Box) -> i64 {
  match b { Box::Wrap(items) => { items[0] } }
}

fn main() -> i32 {
  let keep = array(100, 7);
  let mut errors = 0;
  let mut r = 0;
  while r < 200 {
    errors = errors + fill(1000, r + 1);
    r = r + 1;
  }
  let g = grow(300000);
  errors = errors + fill(5000, 2) + fill(200000, 3);
  let mut acc = array(1, i64(0));
  bump(&mut acc, 4);
  bump(&mut acc, 6);
  let d = depth(30, 5);
  let made = make(10);
  let wrapped = wrap(10);
  let mut slots = array(1, array(1, i64(0)));
  let stashed = stash(slots, 12);
  errors = errors + fill(64, 1) + fill(64, 2);
  let ok = keep[99] == 7 && made[3] == 5i64 && unwrap_first(wrapped) == 6i64
    && len(slots[0]) == stashed && slots[0][11] == 8i64 && acc[0] == 10i64;
  errors + d + g + (if ok { 39 } else { 0 })
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let ir = compile_llvm_ir(&module).unwrap();
    for scoped in ["fill", "grow", "bump", "depth"] {
        assert!(ir.contains(&format!("@heme.scoped.{scoped}(")), "{scoped} should be heap-scoped");
    }
    for escaping in ["make", "wrap", "stash", "unwrap_first", "user_main"] {
        assert!(!ir.contains(&format!("@heme.scoped.{escaping}(")), "{escaping} must not be heap-scoped");
    }
    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let path = temp_path("llvm-heap-scoped");
    write_llvm_executable(&module, &path).unwrap();
    let status = run_executable(&path);
    let _ = fs::remove_file(&path);
    let _ = fs::remove_file(path.with_extension("ll"));
    assert_eq!(status.code(), Some(42));
}


#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "executes the direct x86-64 Linux backend"
)]
fn native_heap_scoped_functions_reset_and_rezero_without_breaking_aliases() {
    let source = r#"
enum Box { Wrap([i64]) }

fn fill(n: i32, seed: i32) -> i32 {
  let zero = 0;
  let mut a = array(n, zero);
  let mut b = array(n, 0);
  let mut f = array(n, 1 == 2);
  let mut bad = 0;
  let mut i = 0;
  while i < n {
    if a[i] != 0 || b[i] != 0 || f[i] { bad = bad + 1; } else { };
    a[i] = seed;
    b[i] = seed + 1;
    f[i] = true;
    i = i + 1;
  }
  bad
}

fn grow(n: i32) -> i32 {
  let mut big = array(n, i64(0));
  big[n - 1] = 3i64;
  i32(big[n - 1]) + i32(big[0]) + fill(64, 9)
}

fn bump(xs: &mut [mut i64], k: i32) -> unit {
  let mut tmp = array(8, i64(0));
  tmp[0] = i64(k);
  xs[0] = xs[0] + tmp[0];
}

fn depth(k: i32, s: i32) -> i32 {
  let t = array(4, k + s);
  if k == 0 { 0 } else { depth(k - 1, s) + fill(16, k) + t[0] - k - s }
}

fn make(n: i32) -> [i64] { array(n, i64(5)) }

fn wrap(n: i32) -> Box {
  let items: [i64] = array(n, i64(6));
  Box::Wrap(items)
}

fn stash(slots: [mut [mut i64]], n: i32) -> i32 {
  let mut s = slots;
  s[0] = array(n, i64(8));
  n
}

fn unwrap_first(b: Box) -> i64 {
  match b { Box::Wrap(items) => { items[0] } }
}

fn main() -> i32 {
  let keep = array(100, 7);
  let mut errors = 0;
  let mut r = 0;
  while r < 200 {
    errors = errors + fill(1000, r + 1);
    r = r + 1;
  }
  let g = grow(300000);
  errors = errors + fill(5000, 2) + fill(200000, 3);
  let mut acc = array(1, i64(0));
  bump(&mut acc, 4);
  bump(&mut acc, 6);
  let d = depth(30, 5);
  let made = make(10);
  let wrapped = wrap(10);
  let mut slots = array(1, array(1, i64(0)));
  let stashed = stash(slots, 12);
  errors = errors + fill(64, 1) + fill(64, 2);
  let ok = keep[99] == 7 && made[3] == 5i64 && unwrap_first(wrapped) == 6i64
    && len(slots[0]) == stashed && slots[0][11] == 8i64 && acc[0] == 10i64;
  errors + d + g + (if ok { 39 } else { 0 })
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();

    let (elf, meta) = compile_native_elf_with_metadata(&module, None).unwrap();
    // mov [0x504020],r15: the dirty high-water update emitted only by scoped epilogues.
    let reset_store = &[0x4c, 0x89, 0x3c, 0x25, 0x20, 0x40, 0x50, 0x00];
    let body_has_reset = |name: &str| {
        let function = meta.functions.iter().find(|function| function.name == name).unwrap();
        let start = function.file_offset as usize;
        let end = start + function.used_bytes as usize;
        elf[start..end]
            .windows(reset_store.len())
            .any(|window| window == reset_store)
    };
    for scoped in ["fill", "grow", "bump", "depth"] {
        assert!(body_has_reset(scoped), "{scoped} should have a direct-native scoped heap epilogue");
    }
    for escaping in ["make", "wrap", "stash", "unwrap_first", "main"] {
        assert!(!body_has_reset(escaping), "{escaping} must not be heap-scoped");
    }

    let path = temp_path("native-heap-scoped-alias");
    write_native_executable(&module, &path).unwrap();
    let status = run_executable(&path);
    let _ = fs::remove_file(&path);
    assert_eq!(status.code(), Some(42));
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "executes the direct x86-64 Linux backend"
)]
fn native_heap_scoped_reset_rezeroes_straddled_array_reuse_and_early_returns() {
    let source = r#"
fn dirty() -> i32 {
  let mut a = array(4, 9);
  a[0] + a[3]
}

fn early(flag: i32) -> i32 {
  let mut a = array(4, 5);
  a[0] = 6;
  if flag == 0 { return 7; } else {};
  a[0]
}

fn clean() -> i32 {
  let a = array(64, 0);
  let mut i = 0;
  let mut bad = 0;
  while i < 64 {
    if a[i] != 0 { bad = bad + 1; } else { };
    i = i + 1;
  }
  bad
}

fn main() -> i32 {
  let d = dirty();
  let e = early(0);
  let c = clean();
  if d == 18 && e == 7 && c == 0 { 42 } else { 1 }
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();

    let (elf, meta) = compile_native_elf_with_metadata(&module, None).unwrap();
    let reset_store = &[0x4c, 0x89, 0x3c, 0x25, 0x20, 0x40, 0x50, 0x00];
    let early = meta.functions.iter().find(|function| function.name == "early").unwrap();
    let start = early.file_offset as usize;
    let end = start + early.used_bytes as usize;
    let reset_count = elf[start..end]
        .windows(reset_store.len())
        .filter(|window| *window == reset_store)
        .count();
    assert_eq!(reset_count, 2, "both the early return and fallthrough epilogue must reset the heap");

    let path = temp_path("native-heap-scoped-rezero");
    write_native_executable(&module, &path).unwrap();
    let status = run_executable(&path);
    let _ = fs::remove_file(&path);
    assert_eq!(status.code(), Some(42));
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "executes the direct x86-64 Linux backend"
)]
fn native_heap_scoping_excludes_linear_recursion_memo_cache() {
    let source = r#"
fn fib_alloc(n: i32) -> i32 {
  if n < 2 { array(1, 0)[0] + n } else { fib_alloc(n - 1) + fib_alloc(n - 2) }
}
fn main() -> i32 { fib_alloc(8) }
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let (elf, meta) = compile_native_elf_with_metadata(&module, None).unwrap();
    let reset_store = &[0x4c, 0x89, 0x3c, 0x25, 0x20, 0x40, 0x50, 0x00];
    let fib = meta.functions.iter().find(|function| function.name == "fib_alloc").unwrap();
    let start = fib.file_offset as usize;
    let end = start + fib.used_bytes as usize;
    assert!(
        !elf[start..end]
            .windows(reset_store.len())
            .any(|window| window == reset_store),
        "raw memo-cache hit returns cannot run scoped epilogues, so this function must stay unscoped"
    );

    let path = temp_path("native-heap-scoped-memo-exclusion");
    write_native_executable(&module, &path).unwrap();
    let status = run_executable(&path);
    let _ = fs::remove_file(&path);
    assert_eq!(status.code(), Some(21));
}


#[test]
fn llvm_array_noalias_preserves_aliasing_and_promotes_recurrences() {
    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let run = |name: &str, source: &str| {
        let module = parse(source).unwrap();
        typecheck(&module).unwrap();
        let ir = compile_llvm_ir(&module).unwrap();
        let path = temp_path(name);
        write_llvm_executable(&module, &path).unwrap();
        let status = run_executable(&path);
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(path.with_extension("ll"));
        (ir, status.code())
    };

    // 1. Reference-like mutable array/slice aliasing must remain sound:
    //    local alias rebinding, same-array helper args, and conditional aliasing.
    let (_, code) = run("llvm-alias-soundness", r#"
fn propagate(src: [mut i32], dst: [mut i32], n: i32) -> i32 {
  let mut out = dst;
  let mut i = 1;
  while i < n {
    out[i] = src[i - 1] + 2;
    i = i + 1;
  }
  src[n - 1]
}

fn cond_alias(flag: bool) -> i32 {
  let mut a = array(5, 1);
  let mut b = if flag { a } else { array(5, 10) };
  let mut i = 1;
  while i < 5 {
    b[i] = a[i - 1] + 3;
    i = i + 1;
  }
  a[4] + b[4]
}

fn main() -> i32 {
  let mut a = array(6, 1);
  let mut b = a;
  let mut i = 1;
  while i < 6 {
    b[i] = a[i - 1] + 2;
    i = i + 1;
  }
  let r1 = a[5];

  let c = array(4, 1);
  let r2 = propagate(c, c, 4);

  let r3 = cond_alias(true);
  let r4 = cond_alias(false);

  r1 + r2 + r3 + r4 - 7
}
"#);
    assert_eq!(code, Some(42));

    // 2. Distinct local allocations swapped across an outer loop (Wagner-Fischer
    //    recurrence) must preserve noalias so LLVM -O3 promotes both prev[k-1]
    //    and curr[k-1] into registers (leaving only one i32 load in the inner loop).
    let (ir, code) = run("llvm-noalias-recurrence", r#"
fn min3(a: i32, b: i32, c: i32) -> i32 {
  let m = if a < b { a } else { b };
  if m < c { m } else { c }
}

fn lev(s1: str, s2: str) -> i32 {
  let m = len(s1);
  let n = len(s2);
  let mut prev = array(n + 1, 0);
  let mut curr = array(n + 1, 0);
  let mut j = 0;
  while j <= n {
    prev[j] = j;
    j = j + 1;
  }
  let mut i = 1;
  while i <= m {
    curr[0] = i;
    let c1 = s1[i - 1];
    let mut k = 1;
    while k <= n {
      let cost = if c1 == s2[k - 1] { 0 } else { 1 };
      curr[k] = min3(prev[k] + 1, curr[k - 1] + 1, prev[k - 1] + cost);
      k = k + 1;
    }
    let tmp = prev;
    prev = curr;
    curr = tmp;
    i = i + 1;
  }
  prev[n]
}

fn main() -> i32 with args {
  let d = if arg_count() > 2 {
    lev(arg(1), arg(2))
  } else {
    lev("kitten", "sitting") * 10 + lev("intention", "execution") * 2 + 2
  };
  d
}
"#);
    assert_eq!(code, Some(42));
    assert!(
        ir.contains("define internal noalias i8* @heme_rt_malloc(i64 %size) noinline"),
        "expected noalias noinline heme_rt_malloc"
    );
    assert!(
        ir.contains("getelementptr inbounds i32, i32*"),
        "expected typed inbounds array element GEP"
    );
    assert!(
        ir.contains("add nsw i32"),
        "expected proven-nsw increment in versioned fast loop"
    );

    let ir_path = temp_path("llvm-noalias-opt-in").with_extension("ll");
    let opt_path = temp_path("llvm-noalias-opt-out").with_extension("ll");
    fs::write(&ir_path, &ir).unwrap();
    let status = heme::llvm::toolchain_command("clang")
        .args(["-O3", "-S", "-emit-llvm"])
        .arg(&ir_path)
        .arg("-o")
        .arg(&opt_path)
        .status()
        .unwrap();
    assert!(status.success());
    let opt_ir = fs::read_to_string(&opt_path).unwrap();
    let _ = fs::remove_file(&ir_path);
    let _ = fs::remove_file(&opt_path);
    // In the optimized inner loop of lev, both prev[k-1] and curr[k-1] should
    // be carried in i32 phi nodes so there is at most one `load i32` in the
    // recurrence loop body.
    let mut found_promoted_loop = false;
    for block in opt_ir.split("\n\n") {
        let i32_phis = block.matches("= phi i32").count();
        let i32_loads = block.matches("= load i32,").count();
        let i32_stores = block.matches("store i32 ").count();
        // Clang can canonicalize the conditional minimum to llvm.smin.
        let has_minimum = block.contains("select i1") || block.contains("@llvm.smin.i32(");
        if i32_phis >= 2 && i32_loads == 1 && i32_stores == 1 && has_minimum {
            found_promoted_loop = true;
            break;
        }
    }
    assert!(
        found_promoted_loop,
        "expected clang -O3 to promote both prev[k-1] and curr[k-1] into i32 PHIs"
    );
}

#[test]
fn wasm_zero_init_elision_reads_untouched_elements_as_zero() {
    use heme::compiler::{compile_source_wasm_with_target, WasmTarget};
    // Regression coverage for the zero-fill elision: arrays created with
    // array(n, 0) / array(n, 0i64) / array(n, false) skip the elementwise fill,
    // so correctness relies on fresh linear memory actually being zero. Read
    // untouched first/middle/last elements of each numeric/bool element type and
    // verify they are observed as zero on both wasm32 and wasm64. A nonzero
    // initializer (array(n, 1)) must still fill elementwise.
    let source = "fn main() -> i32 {\n\
        let xs = array(4096, 0);\n\
        let ys = array(4096, 0i64);\n\
        let zs = array(4096, false);\n\
        let ones = array(256, 1);\n\
        xs[0] + xs[2048] + xs[4095]\n\
          + i32(ys[0]) + i32(ys[2048]) + i32(ys[4095])\n\
          + (if zs[0] { 1 } else { 0 }) + (if zs[4095] { 1 } else { 0 })\n\
          + (ones[0] + ones[255] - 2)\n\
      }\n";
    for target in [WasmTarget::Wasm32, WasmTarget::Wasm64] {
        let wasm = compile_source_wasm_with_target(source, target).unwrap();
        let (run, _, _) = match target {
            WasmTarget::Wasm32 => {
                let r = run_wasm_main(&wasm);
                (r, Vec::new(), std::collections::HashMap::new())
            }
            WasmTarget::Wasm64 => run_wasm64_with_host(&wasm, &[], &[], 1_000_000_000),
        };
        assert_eq!(run, WasmRun::Value(0), "zero-init elements must read as zero on {target:?}");
    }
}

#[test]
fn wasm_zero_init_elision_isolated_per_allocation() {
    use heme::compiler::{compile_source_wasm_with_target, WasmTarget};
    // Allocations after earlier memory has been dirtied must still observe zeros:
    // write nonzero data into a first array, then allocate a fresh zero-init
    // array and confirm none of the dirtied bytes are observed through it.
    let source = "fn main() -> i32 {\n\
        let mut dirty = array(4096, 1);\n\
        let xs = array(4096, 0);\n\
        let ys = array(4096, 0i64);\n\
        xs[0] + xs[4095] + i32(ys[0]) + i32(ys[4095])\n\
      }\n";
    for target in [WasmTarget::Wasm32, WasmTarget::Wasm64] {
        let wasm = compile_source_wasm_with_target(source, target).unwrap();
        let run = match target {
            WasmTarget::Wasm32 => run_wasm_main(&wasm),
            WasmTarget::Wasm64 => run_wasm64_with_host(&wasm, &[], &[], 1_000_000_000).0,
        };
        assert_eq!(run, WasmRun::Value(0), "fresh zero-init arrays must not observe dirty memory on {target:?}");
    }
}

#[test]
fn concise_control_flow_and_assignments_preserve_semantics() {
    let short = r#"
type Score = i32;
type Row = { bonus: [Score; 2], score: Score };
fn skip() -> unit { return; }
fn after(x: Score) -> Score { if x < 0 { return 0; } (x + 1) }
fn value(row: Row) -> Score { row.score + row.bonus[1] }
fn pick(x: Score) -> Score {
  if x < 0 { return 0; }
  let mut n = x;
  n += 1 + 2;
  n -= 3;
  n *= 6;
  n /= 3;
  n %= 64;
  n |= 1;
  n ^= 1;
  n &= 63;
  if n < 10 { 3 } else if n == 42 { n } else { 10 }
}

fn main() -> i32 {
  skip();
  if len("é\n東京") != 9 { return 1; }
  value({ score: pick(after(20)), bonus: [9, pick(-1)] })
}
"#;
    let long = r#"
fn skip() -> unit { return if true {} else {}; }
fn after(x: i32) -> i32 { if x < 0 { return 0; } else {}; (x + 1) }
fn value(row: { bonus: [i32; 2], score: i32 }) -> i32 { row.score + row.bonus[1] }
fn pick(x: i32) -> i32 {
  if x < 0 { return 0; } else {};
  let mut n = x;
  n = n + (1 + 2);
  n = n - 3;
  n = n * 6;
  n = n / 3;
  n = n % 64;
  n = n | 1;
  n = n ^ 1;
  n = n & 63;
  if n < 10 { 3 } else { if n == 42 { n } else { 10 } }
}

fn main() -> i32 {
  skip();
  if len("é\n東京") != 9 { return 1; } else {};
  value({ score: pick(after(20)), bonus: [9, pick(-1)] })
}
"#;
    let module = parse(short).unwrap();
    typecheck(&module).unwrap();
    let canonical = canonical_module(&module);
    assert_eq!(canonical, canonical_module(&parse(long).unwrap()));
    assert_eq!(
        run_wasm_main(&compile_wasm(&module).unwrap()),
        WasmRun::Value(42)
    );
    let native = temp_path("control-flow-elf");
    write_native_executable(&module, &native).unwrap();
    if cfg!(target_os = "linux") {
        assert_eq!(run_executable(&native).code(), Some(42));
    }
    fs::remove_file(native).unwrap();

    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let binary = temp_path("control-flow-llvm");
    write_llvm_executable(&module, &binary).unwrap();
    assert_eq!(run_executable(&binary).code(), Some(42));

    // Compare both ASTs again with the compiler implemented in Heme.
    let probe = temp_path("control-flow-canonical.heme");
    let root = std::env::current_dir().unwrap().join("selfhost");
    fs::write(
        &probe,
        format!(
            r#"import {:?};
import {:?};
fn main() -> i32 with console {{
  let short = match compile_frontend_source({short:?}) {{
    FrontendResult::FrontendError(e) => {{ print(e); return 1; }}
    FrontendResult::FrontendOk(m) => {{ m }}
  }};
  let long = match compile_frontend_source({long:?}) {{
    FrontendResult::FrontendError(e) => {{ print(e); return 2; }}
    FrontendResult::FrontendOk(m) => {{ m }}
  }};
  match parse_module_source("type Bad = Bad; fn main() -> i32 {{ 1 }}") {{
    ModuleResult::Error(e) => {{}}
    ModuleResult::ModuleOk(m) => {{ return 4; }}
  }}
  print(canonical_module(short));
  if semantic_hash_module(short) == semantic_hash_module(long) {{ 0 }} else {{ 3 }}
}}
"#,
            root.join("pipeline"),
            root.join("canonical")
        ),
    )
    .unwrap();
    let driver = load_module(&probe).unwrap();
    typecheck(&driver).unwrap();
    write_llvm_executable(&driver, &binary).unwrap();
    let out = run_executable_output(&binary);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8(out.stdout).unwrap(), canonical);
    for path in [&probe, &binary, &binary.with_extension("ll")] {
        let _ = fs::remove_file(path);
    }
}

#[test]
fn concise_syntax_keeps_type_mutability_and_effect_checks() {
    assert_eq!(lex(r#""कafé\n☃""#).unwrap()[0].value, "कafé\n☃");
    for source in ["f(東京)", "+é", "☃"] {
        assert!(
            lex(source)
                .unwrap_err()
                .to_string()
                .contains("unexpected character")
        );
    }
    for source in [
        "fn main() -> i32 { if true { 1 } }",
        "fn main() -> i32 { return; }",
        "fn main() -> i32 { let n = 0; n += 1; n }",
        "fn main() -> i32 { let mut n = 0; n += false; n }",
        "fn main() -> i32 { let mut n = 0; n += arg_count(); n }",
        "fn main() -> i32 { if false { print(\"oops\"); } 0 }",
    ] {
        assert!(typecheck(&parse(source).unwrap()).is_err(), "{source}");
    }
    // Records are immutable values, so their fields have no update form.
    assert!(parse("fn main() -> i32 { let p = { x: 1 }; p.x += 1; p.x }").is_err());
}

#[test]
fn loop_backedges_and_mapped_addresses_survive_composite_storage() {
    let source = r#"
enum Buffer { Mapping(ptr) }
fn fold(data: [i32]) -> i32 {
  let mut total = 0;
  let mut index = 0;
  let limit = len(data);
  while index < limit {
    let value = data[index];
    index += 1;
    if value == 1 { continue; }
    total += value;
  }
  total
}
fn main() -> i32 with memory {
  if fold([1, 2, 40]) != 42 { return 1; }
  let page = sys_mmap_private(4096i64);
  let another = sys_mmap_private(4096i64);
  let rec = { a: 1, buffer: page, z: 2 };
  let pair = tuple(8i64, rec.buffer, 30);
  let mut pointers = array(2, another);
  pointers[1] = pair.1;
  let literal = [pointers[0], pointers[1]];
  let payload = Buffer::Mapping(literal[1]);
  match payload {
    Buffer::Mapping(p) => {
      sys_ptr_write_i64(p, 0i64, 4i64);
      sys_ptr_write_str(p, 4i64, "Heme");
    }
  }
  let view = sys_memory_str(page, 0i64);
  let views = [view, "x"];
  let text = { data: views[0], errno: 0 };
  if text.data != "Heme" || sys_ptr_read_i64(another, 0i64) != 0i64 { return 2; }
  rec.a + rec.z + i32(pair.0) + pair.2 + 1
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let native = temp_path("loop-and-pointers-elf");
    write_native_executable(&module, &native).unwrap();
    if cfg!(target_os = "linux") {
        assert_eq!(run_executable(&native).code(), Some(42));
    }
    fs::remove_file(native).unwrap();
    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_ok()
    {
        let path = temp_path("loop-and-pointers-llvm");
        write_llvm_executable(&module, &path).unwrap();
        assert_eq!(run_executable(&path).code(), Some(42));
        fs::remove_file(&path).unwrap();
        let _ = fs::remove_file(path.with_extension("ll"));
    }
}

#[test]
fn structural_aliases_have_file_scope_and_bounded_expansion() {
    for prefix in [
        "type i32 = str;",
        "type A = str; type A = i32;",
        "type A = i32; enum A { B }",
        "type A = [A];",
        "type A = B; type B = i32;",
        "type A = { n: Unknown };",
        "type A = i32",
    ] {
        assert!(
            parse(&format!("{prefix} fn main() -> i32 {{ 0 }}")).is_err(),
            "{prefix}"
        );
    }
    let mut wide = String::from("type T0 = i32;\n");
    for i in 0..12 {
        wide.push_str(&format!("type T{} = (T{i}, T{i});\n", i + 1));
    }
    let mut deep = String::from("type A0 = i32;\n");
    for n in 1..=128 {
        deep.push_str(&format!("type A{n} = [A{}];\n", n - 1));
    }
    assert!(parse(&deep).unwrap_err().to_string().contains("128 levels"));
    assert!(parse(&wide).unwrap_err().to_string().contains("4096 nodes"));
    let borrowed = parse("type View = &i32; fn f(x: View) -> View { x }").unwrap();
    assert!(typecheck(&borrowed).is_err());
    let binding = parse("fn main() -> i32 { let type = 42; type }").unwrap();
    typecheck(&binding).unwrap();

    let dir = temp_path("type-alias-imports");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("child.heme"),
        "type T = bool; fn flag(x: T) -> T { x }",
    )
    .unwrap();
    let main = dir.join("main.heme");
    fs::write(
        &main,
        r#"import "child"; type T = i32; fn main() -> T { if flag(true) { 42 } else { 0 } }"#,
    )
    .unwrap();
    let module = load_module(&main).unwrap();
    typecheck(&module).unwrap();
    assert_eq!(
        run_wasm_main(&compile_wasm(&module).unwrap()),
        WasmRun::Value(42)
    );
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn loop_control_is_validated_in_conditions_indices_and_array_items() {
    for body in [
        "if (if true { break; } else { true }) { 1 } else { 0 }",
        "[if true { continue; } else { 2 }][0]",
        "[42][if true { break; } else { 0 }]",
    ] {
        let module = parse(&format!("fn main() -> i32 {{ {body} }}")).unwrap();
        let error = typecheck(&module).unwrap_err().to_string();
        assert!(error.contains("outside a loop"), "{body}: {error}");
    }
}

#[test]
fn f64_operators_casts_and_composite_storage_agree_across_backends() {
    use heme::compiler::{WasmTarget, compile_wasm_with_target};
    for source in [
        include_str!("fixtures/floats.heme"),
        include_str!("fixtures/arguments.heme"),
        include_str!("fixtures/layout.heme"),
        include_str!("fixtures/tree.heme"),
        include_str!("fixtures/raw.heme"),
        include_str!("fixtures/iteration.heme"),
        include_str!("fixtures/affine.heme"),
        include_str!("fixtures/division.heme"),
        include_str!("fixtures/unit.heme"),
        include_str!("fixtures/byte_search.heme"),
        r#"
        fn main() -> i32 {
            let xs = [1.0, 2.0, -4.5];
            let ys = par_map i in 0..30 { f64(i) * xs[1] };
            let mut t = 0.25;
            let mut i = 0;
            while i < 7 { t += ys[i]; i += 1; }
            if t == 42.25 && f64_bits(5e-324) == 1i64 { i32(t) } else { 1 }
        }"#,
    ] {
        let module = parse(source).unwrap();
        typecheck(&module).unwrap();
        for target in [WasmTarget::Wasm32, WasmTarget::Wasm64] {
            let wasm = compile_wasm_with_target(&module, target).unwrap();
            let result = match target {
                WasmTarget::Wasm32 => run_wasm_main(&wasm),
                WasmTarget::Wasm64 => run_wasm64_with_host(&wasm, &[], &[], 1_000_000_000).0,
            };
            assert_eq!(result, WasmRun::Value(42), "{target:?}");
        }
        let native = temp_path("floats-direct");
        write_native_executable(&module, &native).unwrap();
        if cfg!(target_os = "linux") {
            assert_eq!(run_executable(&native).code(), Some(42));
        }
        fs::remove_file(native).unwrap();
        if heme::llvm::toolchain_command("clang")
            .arg("--version")
            .output()
            .is_ok()
        {
            let llvm = temp_path("floats-llvm");
            write_llvm_executable(&module, &llvm).unwrap();
            assert_eq!(run_executable(&llvm).code(), Some(42));
            fs::remove_file(&llvm).unwrap();
            let _ = fs::remove_file(llvm.with_extension("ll"));
        }
    }
}

#[test]
fn all_seven_tools_compile_to_both_wasm_widths_without_search_imports() {
    use heme::compiler::{WasmTarget, compile_wasm_with_target};
    for name in ["hcat", "hwc", "hgrep", "hfd", "hdu", "hawk", "hjq"] {
        let module = load_module(&PathBuf::from(format!("examples/{name}.heme"))).unwrap();
        typecheck(&module).unwrap();
        for target in [WasmTarget::Wasm32, WasmTarget::Wasm64] {
            let wasm = compile_wasm_with_target(&module, target).unwrap();
            wasmparser::Validator::new()
                .validate_all(&wasm)
                .unwrap_or_else(|e| panic!("{name} {target:?}: {e}"));
            // Intrinsic names must never appear in an import or export. The
            // helper functions have no names in the module's binary encoding.
            for payload in wasmparser::Parser::new(0).parse_all(&wasm) {
                match payload.unwrap() {
                    wasmparser::Payload::ImportSection(section) => {
                        for import in section.into_imports() {
                            assert!(!matches!(import.unwrap().name, "str_find" | "str_find_byte" | "str_count_byte"));
                        }
                    }
                    wasmparser::Payload::ExportSection(section) => {
                        for export in section {
                            assert!(!matches!(export.unwrap().name, "str_find" | "str_find_byte" | "str_count_byte"));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

#[test]
fn discarded_integer_divisions_still_trap_at_runtime() {
    for (ty, one, zero) in [("i32", "1", "0"), ("i64", "1i64", "0i64")] {
        for op in ["/", "%"] {
            let source = format!(
                r#"
                fn unused(d: {ty}) -> i32 {{
                    let ignored = {one} {op} d;
                    42
                }}
                fn main() -> i32 {{ let values = [{zero}]; unused(values[0]) }}
            "#
            );
            let module = parse(&source).unwrap();
            typecheck(&module).unwrap();
            assert_eq!(
                run_wasm_main(&compile_wasm(&module).unwrap()),
                WasmRun::Trap
            );
            #[cfg(target_os = "linux")]
            {
                let native = temp_path("integer-trap");
                write_native_executable(&module, &native).unwrap();
                assert_eq!(run_executable(&native).code(), None, "{source}");
                fs::remove_file(native).unwrap();
            }
            if heme::llvm::toolchain_command("clang")
                .arg("--version")
                .output()
                .is_ok()
            {
                let llvm = temp_path("integer-trap-llvm");
                write_llvm_executable(&module, &llvm).unwrap();
                assert_eq!(run_executable(&llvm).code(), Some(134), "{source}");
                fs::remove_file(llvm.with_extension("ll")).unwrap();
                fs::remove_file(llvm).unwrap();
            }
        }
    }
}

#[test]
fn f64_requires_explicit_conversions_and_rejects_invalid_literals() {
    for expr in [
        "1.5 + 1",
        "1.0 % 1.0",
        "1.0 & 1.0",
        "1.0 << 2.0",
        "f64_bits(1)",
        "f64_from_bits(1.0)",
        "f64(true)",
        "f64_sqrt(1)",
    ] {
        let module = parse(&format!("fn main() -> i32 {{ let bad = {expr}; 0 }}")).unwrap();
        assert!(typecheck(&module).is_err(), "{expr}");
    }
    for bad in ["1e+", "1.0e-", "1e9999", "1.2i64"] {
        assert!(
            parse(&format!("fn main() -> f64 {{ {bad} }}")).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn float_selfhosted_backends_agree_on_the_same_program() {
    for driver in ["compiler", "llvm", "wasm", "wasm_tir"] {
        let module = load_module(&PathBuf::from(format!("selfhost/{driver}_driver.heme"))).unwrap();
        typecheck(&module).unwrap();
        let stage = temp_path(driver);
        write_host_fixture(&module, &stage).unwrap();
        for (fixture, memory64) in [
            ("tests/fixtures/floats.heme", false),
            ("tests/fixtures/float32.heme", false),
            ("tests/fixtures/float32.heme", true),
            ("tests/fixtures/arguments.heme", false),
            ("tests/fixtures/layout.heme", false),
            ("tests/fixtures/layout.heme", true),
            ("tests/fixtures/tree.heme", false),
            ("tests/fixtures/raw.heme", false),
            ("tests/fixtures/raw.heme", true),
            ("tests/fixtures/iteration.heme", false),
            ("tests/fixtures/iteration.heme", true),
            ("tests/fixtures/division.heme", false),
            ("tests/fixtures/division.heme", true),
            ("tests/fixtures/unit.heme", false),
            ("tests/fixtures/unit.heme", true),
            ("tests/fixtures/parallelism.heme", false),
            ("tests/fixtures/remainder_zero.heme", false),
            ("tests/fixtures/remainder_zero.heme", true),
            ("selfhost/testdata/tir-wasm/div-zero.heme", false),
            ("tests/fixtures/tree.heme", true),
            ("tests/fixtures/floats.heme", true),
        ] {
            if fixture.ends_with("parallelism.heme") && driver != "llvm" {
                continue;
            }
            if memory64 && driver != "wasm_tir" {
                continue;
            }
            let result = temp_path(if driver == "llvm" {
                "output.ll"
            } else {
                "output"
            });
            let mut cmd = Command::new(&stage);
            cmd.arg(fixture).arg(&result);
            if driver == "llvm" && cfg!(target_os = "macos") {
                cmd.args(["--target", host_llvm_target()]);
            }
            if memory64 {
                cmd.arg("--wasm64");
            }
            let out = cmd.output().unwrap();
            assert!(out.status.success(), "{driver} {out:?}");
            let bytes = fs::read(&result).unwrap();
            let trap =
                fixture.ends_with("remainder_zero.heme") || fixture.ends_with("div-zero.heme");
            match driver {
                "compiler" => {
                    assert!(bytes.starts_with(b"\x7fELF"));
                    #[cfg(target_os = "linux")]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        fs::set_permissions(&result, fs::Permissions::from_mode(0o700)).unwrap();
                        assert_eq!(
                            run_executable(&result).code(),
                            if trap { None } else { Some(42) },
                            "{fixture}"
                        );
                    }
                }
                "llvm" => {
                    let ir = std::str::from_utf8(&bytes).unwrap();
                    if fixture.ends_with("floats.heme") {
                        assert!(ir.contains("llvm.sqrt.f64") && ir.contains("fcmp une double"));
                    } else if fixture.ends_with("float32.heme") {
                        assert!(ir.contains("llvm.sqrt.f32") && ir.contains("fcmp une float"));
                    } else if fixture.ends_with("arguments.heme") {
                        assert!(ir.contains("@heme_fn_f64") && !ir.contains("llvm.sqrt.f64"));
                    }
                    if fixture.ends_with("raw.heme") {
                        assert!(ir.contains("private unnamed_addr constant"));
                        assert!(ir.contains(r#"c"A\00B\00""#));
                    }
                    if heme::llvm::toolchain_command("clang")
                        .arg("--version")
                        .output()
                        .is_ok()
                    {
                        let binary = temp_path("output-llvm");
                        compile_selfhosted_host(&result, &binary);
                        assert_eq!(
                            run_executable(&binary).code(),
                            Some(if trap { 134 } else { 42 }),
                            "{fixture}"
                        );
                        fs::remove_file(binary).unwrap();
                    }
                }
                _ => {
                    let run = if memory64 {
                        run_wasm64_with_host(&bytes, &[], &[], 0).0
                    } else {
                        run_wasm_main(&bytes)
                    };
                    assert_eq!(
                        run,
                        if trap {
                            WasmRun::Trap
                        } else {
                            WasmRun::Value(42)
                        },
                        "{fixture}: {driver}, memory64={memory64}"
                    );
                }
            }
            fs::remove_file(result).unwrap();
        }
        fs::remove_file(stage).unwrap();
    }
}

#[test]
fn f64_decimal_reader_rounds_to_nearest_even() {
    // Exercise the source parser shared by the self-hosted compiler and CLI tools.
    let source = concat!(
        include_str!("../lib/decimal.heme"),
        r#"
fn main() -> i32 with args, fs, memory {
  let data = read_file(arg(1));
  let p = sys_str_ptr(data, 0);
  let mut pos = 0;
  while pos < len(data) {
    let end = str_find_byte(data, 10, pos);
    if decimal_bits(data, pos, end) != sys_ptr_read_i64(p, i64(end + 1)) {
      sys_write(1, substring(data, pos, end - pos));
      return 1;
    }
    pos = end + 9;
  }
  0
}
"#
    );
    let mut cases = Vec::new();
    let mut add = |token: &str| {
        cases.extend_from_slice(token.as_bytes());
        cases.push(b'\n');
        cases.extend_from_slice(&token.parse::<f64>().unwrap().to_le_bytes());
    };
    for token in [
        "0",
        "-0.00e8",
        "1e9999999",
        "-1e-9999999",
        "5e-324",
        "2.2250738585072014e-308",
        "1.7976931348623157e308",
        "1.7976931348623159e308",
        "9007199254740993",
        "9007199254740995",
        "0.12345678901234567890123456789",
    ] {
        add(token);
    }
    let halfway = "1.00000000000000011102230246251565404236316680908203125";
    add(halfway);
    add(&format!("{halfway}{}1", "0".repeat(900)));
    add(&format!("1{}e-1000", "0".repeat(1000)));
    let mut bits = 0x7c391d28b2429091_u64;
    for _ in 0..1024 {
        bits = bits.wrapping_mul(6364136223846793005).wrapping_add(1);
        let x = f64::from_bits(bits);
        if x.is_finite() {
            add(&format!("{x:e}"));
        }
    }
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let data = temp_path("decimal-input");
    let binary = temp_path("decimal-reader");
    fs::write(&data, cases).unwrap();
    write_host_fixture(&module, &binary).unwrap();
    let out = Command::new(&binary).arg(&data).output().unwrap();
    assert!(out.status.success(), "decimal mismatch {out:?}");
    fs::remove_file(data).unwrap();
    fs::remove_file(binary).unwrap();
}

#[test]
fn public_type_aliases_cross_diamond_imports_and_preserve_private_names() {
    let dir = temp_path("export-aliases");
    fs::create_dir_all(&dir).unwrap();
    let main = dir.join("main.heme");
    fs::write(
        dir.join("root.heme"),
        "type T = f64; pub type Vec = { y: T, x: T };",
    )
    .unwrap();
    fs::write(
        dir.join("a.heme"),
        r#"import "root"; pub type List = [Vec];"#,
    )
    .unwrap();
    fs::write(
        dir.join("b.heme"),
        r#"import "root"; type T = str; fn val(v: Vec) -> i32 { i32(v.x + v.y) }"#,
    )
    .unwrap();
    fs::write(
        &main,
        r#"import "a"; import "b";
        type T = i32;
        fn main() -> T { let xs: List = [{ x: 40.5, y: 1.5 }]; val(xs[0]) }"#,
    )
    .unwrap();
    let module = load_module(&main).unwrap();
    typecheck(&module).unwrap();
    assert_eq!(
        run_wasm_main(&compile_wasm(&module).unwrap()),
        WasmRun::Value(42)
    );
    let canonical = canonical_module(&module);
    assert!(
        canonical
            .contains(r#""types":[["List","[{ x: f64, y: f64 }]"],["Vec","{ x: f64, y: f64 }"]]"#)
    );

    let root = PathBuf::from("selfhost").canonicalize().unwrap();
    let probe = dir.join("export-check.heme");
    fs::write(
        &probe,
        format!(
            r#"import {:?}; import {:?};
fn main() -> i32 with args, console, fs {{
  match compile_frontend_file(arg(1)) {{
    FrontendResult::FrontendError(e) => {{ print(e); 1 }}
    FrontendResult::FrontendOk(m) => {{ print(canonical_module(m)); 0 }}
  }}
}}"#,
            root.join("pipeline"),
            root.join("canonical")
        ),
    )
    .unwrap();
    let driver = load_module(&probe).unwrap();
    typecheck(&driver).unwrap();
    let binary = dir.join("driver");
    write_host_fixture(&driver, &binary).unwrap();
    let run = || Command::new(&binary).arg(&main).output().unwrap();
    let out = run();
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    // The two loaders have different historical function-order conventions.
    assert_eq!(
        text.split_once("\"types\":").unwrap().1.trim(),
        canonical.split_once("\"types\":").unwrap().1
    );
    fs::write(dir.join("b.heme"), "pub type Vec = f64;").unwrap();
    assert!(
        load_module(&main)
            .unwrap_err()
            .to_string()
            .contains("conflicting public type alias Vec")
    );
    let bad = run();
    assert_eq!(bad.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&bad.stdout).contains("conflicting public type alias Vec"));
    fs::write(&main, r#"import "root"; fn main() -> T { 1 }"#).unwrap();
    assert!(typecheck(&load_module(&main).unwrap()).is_err());
    assert_eq!(run().status.code(), Some(1));
    fs::write(dir.join("node.heme"), "enum Value { Empty, Leaf(i32) }").unwrap();
    fs::write(
        dir.join("nodes.heme"),
        r#"import "node"; pub type List = {items: [Value]};"#,
    )
    .unwrap();
    fs::write(
        &main,
        r#"import "nodes";
        type Wrapped = (Value, List);
        fn unpack(v: Wrapped) -> i32 {
            match v.1.items[0] { Value::Empty => {0} Value::Leaf(n) => {n} }
        }
        fn main() -> i32 { unpack(tuple(Value::Empty, { items: [Value::Leaf(42)] })) }"#,
    )
    .unwrap();
    let imported = load_module(&main).unwrap();
    typecheck(&imported).unwrap();
    assert_eq!(
        run_wasm_main(&compile_wasm(&imported).unwrap()),
        WasmRun::Value(42)
    );
    let parsed = run();
    assert!(parsed.status.success(), "{parsed:?}");
    fs::write(
        &main,
        r#"import "node"; type Value = i32; fn main() -> i32 { 0 }"#,
    )
    .unwrap();
    assert!(load_module(&main).is_err());
    assert_eq!(run().status.code(), Some(1));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn public_and_local_aliases_survive_merge_and_ingestion() {
    let base = "pub type X = i32; type Y = X; fn main() -> Y { 1 }";
    let ours = base.replace("i32", "i64");
    let theirs = base.replace("1 }", "2 }");
    let (text, conflicts) = merge_sources(base, &ours, &theirs).unwrap();
    // Each branch changes the same function after expanding the alias.
    assert!(!text.contains("type X = i32"));
    assert!(text.contains("pub type X = i64;") && text.contains("type Y = i64;"));
    assert_eq!(conflicts, ["main"]);
    let (text, conflicts) = merge_sources(base, base, &theirs).unwrap();
    assert!(conflicts.is_empty());
    typecheck(&parse(&text).unwrap()).unwrap();
    assert_eq!(
        canonical_module(&parse(&text).unwrap()),
        canonical_module(&parse(&theirs).unwrap())
    );
    let (_, conflicts) = merge_sources(
        "pub type X = i32;",
        "pub type X = f64;",
        "pub type X = str;",
    )
    .unwrap();
    assert_eq!(conflicts, ["X"]);
    let db = temp_path("alias-codebase.db");
    let conn = connect(&db).unwrap();
    let hashes = ingest_source(&conn, std::path::Path::new("aliases.heme"), base).unwrap();
    assert_eq!(hashes.len(), 3);
    let stored: String = conn
        .query_row(
            "SELECT source FROM defs WHERE kind='type' AND name='X'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored, "pub type X = i32;");
    drop(conn);
    fs::remove_file(db).unwrap();
}

#[test]
fn portable_math_handles_extreme_ranges_and_special_values() {
    let source = concat!(
        include_str!("../lib/math.heme"),
        r#"
fn close(x: f64, expected: f64) -> bool {
  let delta = f64_bits(x) - f64_bits(expected);
  x == expected || (delta >= -4i64 && delta <= 4i64)
}
fn main() -> i32 {
  let nan = 0.0 / 0.0;
  let inf = math_inf();
  if math_remainder(nan, inf) == 0.0 { return 1; }
  if f64_bits(math_remainder(-12.0, 3.0)) != f64_bits(-0.0) { return 2; }
  if math_remainder(1e300, 5e-324) != 0.0 { return 3; }
  if math_exp(-1000.0) != 0.0 || math_exp(1000.0) != inf { return 4; }
  if f64_bits(math_exp(-744.5)) != 1i64 { return 5; }
  if !close(math_exp(-1.0), 0.36787944117144233) { return 6; }
  if !close(math_log(5e-324), -744.4400719213812) { return 7; }
  if !close(math_log(1.7976931348623157e308), 709.782712893384) { return 8; }
  if !close(math_pow(1e50, 3.141592653589793), 1.2012480052127405e157) { return 9; }
  if !close(math_pow(1.0000000000000002, 4503599627370496.0), 2.718281828459045) { return 10; }
  if math_pow(-2.0, -3.0) != -0.125 || math_pow(-1.0, inf) != 1.0 { return 11; }
  if !close(math_atan2(-0.0, -1.0), -3.141592653589793) { return 12; }
  if !close(math_trig(1e100, false), -0.3806377310050287) { return 13; }
  if !close(math_trig(1e100, true), 0.9247242387519338) { return 14; }
  let result = math_trig(nan, false);
  if result == result { return 15; }
  0
}
"#
    );
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let wasm = compile_wasm(&module).unwrap();
    assert_eq!(run_wasm_main(&wasm), WasmRun::Value(0));
    let path = temp_path("portable-math");
    write_host_fixture(&module, &path).unwrap();
    assert_eq!(run_executable(&path).code(), Some(0));
    fs::remove_file(path).unwrap();
}

#[test]
fn vector_i32_loops_preserve_bounds_order_remainders_and_wrapping() {
    let bin = temp_path("vectors");
    for fixture in [
        include_str!("fixtures/vectors.heme"),
        include_str!("fixtures/for_vectors.heme"),
    ] {
        let module = parse(fixture).unwrap();
        typecheck(&module).unwrap();
        let elf = compile_native_elf(&module).unwrap();
        // Both directions of the unaligned vector accesses, plus the horizontal fold.
        for prefix in [
            &[0xf3, 0x41, 0x0f, 0x6f][..],
            &[0xf3, 0x41, 0x0f, 0x7f],
            &[0x66, 0x0f, 0x70, 0xc8, 0x4e],
        ] {
            assert!(elf.windows(prefix.len()).any(|w| w == prefix));
        }
        let wasm = compile_wasm(&module).unwrap();
        assert_eq!(run_wasm_main(&wasm), WasmRun::Value(42));
        write_host_fixture(&module, &bin).unwrap();
        assert_eq!(run_executable(&bin).code(), Some(42));
        fs::remove_file(&bin).unwrap();
    }

    for (from, to) in [(-1, 32), (0, 33), (0, 2147483647)] {
        for body in [
            format!("let mut i = {from}; while i < {to} {{ xs[i] = i + 1; i += 1; }}"),
            format!("let mut i = {from}; while i < {to} {{ acc += xs[i]; i += 1; }}"),
            format!("for i in {from}..{to} {{ xs[i] = i + 1; }}"),
            format!("for i in {from}..{to} {{ acc += xs[i]; }}"),
            format!("for i in {from}..{to} {{ acc = acc * -17 + xs[i]; }}"),
        ] {
            let source = format!(
                r#"
fn main() -> i32 {{
    let mut xs = array(32, 1);
    let mut acc = 0;
    {body}
    acc
}}"#
            );
            let module = parse(&source).unwrap();
            typecheck(&module).unwrap();
            write_host_fixture(&module, &bin).unwrap();
            let code = run_executable(&bin).code();
            assert!(
                code.is_none() || cfg!(target_os = "macos") && code == Some(134),
                "expected bounds trap, got {code:?} for {source}"
            );
            fs::remove_file(&bin).unwrap();
        }
    }
}

#[test]
fn recursion_cache_isolates_functions_and_nested_slot_collisions() {
    // stride(1) calls stride(-1023) while the parent is still computing.
    // Both map to slot 1. fib and series also share keys but differ in value.
    let module = parse(include_str!("fixtures/memo.heme")).unwrap();
    typecheck(&module).unwrap();
    for llvm in [false, true] {
        let bin = temp_path("recursion-cache");
        if llvm {
            write_llvm_executable(&module, &bin).unwrap();
            let _ = fs::remove_file(bin.with_extension("ll"));
        } else {
            write_native_executable(&module, &bin).unwrap();
        }
        if llvm || cfg!(target_os = "linux") {
            assert_eq!(run_executable(&bin).code(), Some(42));
        }
        fs::remove_file(bin).unwrap();
    }
}

#[test]
fn raw_literals_preserve_bytes_locations_and_canonical_identity() {
    let source = "\"\"\"é\\n\r\n  \"#\"\"\" x";
    let tokens = lex(source).unwrap();
    assert_eq!(tokens[0].value, "é\\n\r\n  \"#");
    assert_eq!((tokens[1].line, tokens[1].col), (2, 9));
    assert_eq!(tokens[0].end + 1, tokens[1].pos);
    assert!(
        lex("\n  \"\"\"bad\n")
            .unwrap_err()
            .to_string()
            .contains("2:3: unterminated raw")
    );
    assert!(lex("\"normal\nline\"").is_err());
    assert!(lex(r#""\q""#).is_err());
    let raw = parse("fn s() -> str { \"\"\"a\n\\b\"\"\" }").unwrap();
    let escaped = parse(r#"fn s() -> str { "a\n\\b" }"#).unwrap();
    assert_eq!(canonical_module(&raw), canonical_module(&escaped));
}

#[cfg(target_os = "macos")]
#[test]
fn self_hosted_llvm_rebuilds_the_driver_on_darwin() {
    let driver = "selfhost/llvm_driver.heme";
    let module = load_module(std::path::Path::new(driver)).unwrap();
    typecheck(&module).unwrap();
    let stage1 = temp_path("llvm-darwin-1");
    let stage2 = temp_path("llvm-darwin-2");
    let ir = temp_path("llvm-darwin-2.ll");
    let copy = temp_path("llvm-darwin-3.ll");
    write_host_fixture(&module, &stage1).unwrap();
    let emit = |compiler: &PathBuf, output: &PathBuf, target: &str| {
        let result = Command::new(compiler)
            .arg(driver)
            .arg(output)
            .args(["--target", target])
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
    };
    emit(&stage1, &ir, host_llvm_target());
    let first = fs::read_to_string(&ir).unwrap();
    assert!(first.lines().next().unwrap().contains("apple-macosx"));
    assert!(first.lines().any(|l| l.starts_with("define i32 @main(")));
    assert!(!first.lines().any(|l| l.starts_with("module asm ")));
    assert_all_allocas_in_entry_blocks(&first, driver);
    compile_selfhosted_host(&ir, &stage2);
    emit(&stage2, &copy, host_llvm_target());
    assert!(
        first.as_bytes() == fs::read(&copy).unwrap(),
        "Darwin compiler did not reach a fixed point"
    );
    emit(&stage1, &ir, "linux-x86_64");
    emit(&stage2, &copy, "linux-x86_64");
    assert!(
        fs::read(&ir).unwrap() == fs::read(&copy).unwrap(),
        "Linux output changed across stages"
    );
    let result = Command::new(&stage2)
        .arg(driver)
        .arg(&copy)
        .args(["--target", "unknown"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    for f in [stage1, stage2, ir, copy] {
        fs::remove_file(f).unwrap();
    }
}

#[test]
fn for_loops_scope_bindings_and_reject_invalid_operands() {
    for (stmt, message) in [
        ("for i in 0..1 { i = 2; }", "immutable"),
        ("for i in 0..1 { } let leak = i;", "i"),
        ("for i in 0i64..1 { }", "for range start"),
        ("for i in 0..false { }", "for range end"),
        ("for i in 1 { }", "len"),
        ("for i in 0..2 { let i = 3; }", "duplicate local"),
    ] {
        let module = parse(&format!("fn main() -> i32 {{ {stmt} 42 }}")).unwrap();
        let error = typecheck(&module).unwrap_err().to_string();
        assert!(error.contains(message), "{stmt}: {error}");
    }
    for stmt in ["for v of xs {}", "for i in 0.. {}", "for x in {}"] {
        assert!(parse(&format!("fn main() -> i32 {{ {stmt} 42 }}")).is_err());
    }
}

#[test]
fn for_loops_survive_semantic_merge() {
    let base =
        "fn main() -> i32 { let mut sum = 1; for i in 0..3 { for x in [5, 6] { sum += x; } } sum }";
    let ours = base.replace("sum = 1", "sum = 6");
    let theirs = base.replace("[5, 6]", "[6, 6]");
    let (merged, conflicts) = merge_sources(base, &ours, &theirs).unwrap();
    assert!(conflicts.is_empty(), "{conflicts:?}");
    assert!(!merged.contains(".for."), "{merged}");
    assert!(
        merged.contains("for i in") && merged.contains("for x in"),
        "{merged}"
    );
    let module = parse(&merged).unwrap();
    typecheck(&module).unwrap();
    assert_eq!(
        run_wasm_main(&compile_wasm(&module).unwrap()),
        WasmRun::Value(42)
    );
}
