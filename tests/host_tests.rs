//! Host LLVM execution checks and target separation. These run on macOS
//! as well as Linux, without requiring an emulator or the source checkout
//! at executable startup.
use heme::compiler::{parse, typecheck};
use heme::llvm::{LlvmTarget, compile_llvm_ir_for_target, write_llvm_executable};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "heme-host-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn compile(&self, source: &str) -> PathBuf {
        let ast = parse(source).unwrap();
        typecheck(&ast).unwrap();
        let path = self.0.join("program");
        write_llvm_executable(&ast, &path).unwrap();
        let bytes = fs::read(&path).unwrap();
        let (magic, machine) = match LlvmTarget::host() {
            LlvmTarget::MacOsArm64 => (b"\xcf\xfa\xed\xfe", 0x0100000c_u32),
            LlvmTarget::MacOsX86_64 => (b"\xcf\xfa\xed\xfe", 0x01000007_u32),
            LlvmTarget::LinuxX86_64 | LlvmTarget::LinuxX86_64Libc => (b"\x7fELF", 0),
        };
        assert_eq!(&bytes[..4], magic);
        if machine != 0 {
            assert_eq!(&bytes[4..8], &machine.to_le_bytes());
        }
        fs::remove_file(path.with_extension("ll")).unwrap();
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn check_program(bin: &Path, data: &Path) {
    let out = Command::new(bin)
        .current_dir(bin.parent().unwrap())
        .env("HEME_TEST_VAR", "host")
        .arg(data)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(out.stdout.is_empty() && out.stderr.is_empty(), "{out:?}");
}

#[test]
fn host_and_cross_targets_keep_separate_startup_and_abi() {
    let ast = parse("fn main() -> i32 { let a = par_map i in 0..9 { i }; a[4] }").unwrap();
    let emit = |target| compile_llvm_ir_for_target(&ast, target).unwrap();
    let linux = emit(LlvmTarget::LinuxX86_64);
    assert!(linux.contains("x86_64-pc-linux-gnu"));
    assert!(linux.contains("_start"));
    assert!(!linux.contains("apple-macos"));
    let hosted = emit(LlvmTarget::LinuxX86_64Libc);
    assert!(hosted.contains("x86_64-pc-linux-gnu"));
    assert!(hosted.contains("define i32 @main("));
    assert!(hosted.contains("@heme_tls = internal thread_local"));
    assert!(hosted.contains("declare void @heme_rt_par_dispatch"));
    assert!(!hosted.contains(".globl _start"));
    assert!(!hosted.contains("heme_rt_clone_thread"));
    assert!(!hosted.contains("movq %fs:0"));
    assert!(!hosted.contains("define i8* @memset("));
    assert!(!hosted.contains("define i8* @memcpy("));
    for (target, arch) in [
        (LlvmTarget::MacOsArm64, "arm64"),
        (LlvmTarget::MacOsX86_64, "x86_64"),
    ] {
        let ir = emit(target);
        assert!(ir.contains(&format!("{arch}-apple-macosx")));
        assert!(ir.contains("define i32 @main("));
        assert!(!ir.contains("asm sideeffect"));
        assert!(!ir.contains("x86_64-pc-linux-gnu"));
    }
}

#[test]
fn host_runtime_syscalls_mapped_offsets_threads_and_processes() {
    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let temp = Fixture::new();
    let input = temp.0.join("mapping");
    let mut bytes = vec![0; 32768];
    bytes[4096..4104].copy_from_slice(b"\x04\0\0\0Heme");
    fs::write(&input, bytes).unwrap();
    let bin = temp.compile(
        r#"
fn main() -> i32 with fs, args, process, memory, env, entropy, pipe, clock {
  if arg_count() != 2 { return 1; }
  let mut i = 0;
  let mut found = false;
  while i < sys_envp_count() {
    if sys_envp(i) == "HEME_TEST_VAR=host" { found = true; }
    i += 1;
  }
  if !found || sys_auxv(6i64) < 4096i64 { return 2; }
  let fd = sys_openat(-100, arg(1), 524288, 0);
  if sys_is_err(fd) { return 3; }
  let st = sys_statx(i32(fd), "", 4096, 4095);
  if st.errno != 0 || st.size != 32768i64 || (st.mode & 61440) != 32768 { return 4; }
  let map = sys_mmap_file(i32(fd), 4096i64, 4096i64);
  sys_close(i32(fd));
  if sys_ptr_is_null(map) || sys_memory_str(map, 0i64) != "Heme" { return 5; }
  if sys_munmap(map, 4096i64) != 0i64 { return 31; }
  let dir = sys_openat(-100, ".", 65536, 0);
  if sys_is_err(dir) { return 6; }
  let mut seen = 0;
  while true {
    let chunk = sys_getdents64(i32(dir), 64);
    if chunk.errno != 0 { return 7; }
    if len(chunk.data) == 0 { break; }
    if str_find(chunk.data, "mapping\0", 0) >= 0 { seen += 1; }
  }
  sys_close(i32(dir));
  if seen != 1 { return 8; }
  let random = sys_getrandom(128);
  if random.errno != 0 || len(random.data) != 128 { return 9; }
  if sys_openat(-100, "mapping\0suffix", 0, 0) != -22i64 { return 10; }
  let chan = sys_pipe2(0);
  if chan.errno != 0 { return 11; }
  let child = sys_fork();
  if sys_is_err(child) { return 12; }
  if child == 0i64 {
    sys_close(chan.read_fd);
    let n = sys_write(chan.write_fd, "ok");
    sys_exit(if n == 2i64 { 7 } else { 6 });
  }
  sys_close(chan.write_fd);
  let read = sys_read(chan.read_fd, 32);
  sys_close(chan.read_fd);
  let wait = sys_wait4(i32(child), 0);
  if read.errno != 0 || read.data != "ok" || wait.errno != 0 || wait.status != 1792 { return 13; }
  let start = sys_clock_gettime_ns(1);
  let results = par_map j in 0..4096 {
    let a = array(8, j);
    a[7] + 1
  };
  let second = par_map k in 0..4096 { results[k] + 2 };
  if second[0] != 3 || second[4095] != 4098 { return 14; }
  if start <= 0i64 || sys_clock_gettime_ns(1) < start { return 15; }
  0
}
"#,
    );
    check_program(&bin, &input);
}

#[test]
fn byte_search_agrees_with_slice_search_at_vector_and_page_boundaries() {
    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let temp = Fixture::new();
    let cases = temp.0.join("cases");
    let mut state = 903_u32;
    let mut next = || {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        state >> 16
    };
    let mut records = Vec::new();
    for k in [
        1, 2, 3, 4, 7, 15, 16, 17, 31, 32, 33, 64, 127, 128, 129, 241,
    ] {
        for tail in 0..=66 {
            let n = k + tail;
            let mask = if tail % 2 == 0 { 255 } else { 3 };
            let mut data: Vec<u8> = (0..n).map(|_| next() as u8 & mask).collect();
            let key: Vec<u8> = (0..k).map(|_| next() as u8 & mask).collect();
            let pos = match tail % 4 {
                0 => tail,
                1 => next() as usize % (tail + 1),
                2 => 0,
                _ => n,
            };
            if pos < n {
                data[pos..pos + k].copy_from_slice(&key);
            }
            let start = (next() as usize % (tail + 3)).min(n);
            let found = data[start..]
                .windows(k)
                .position(|window| window == key)
                .map_or(0, |at| start + at + 1);
            records.extend([n as u8, (n >> 8) as u8, k as u8, start as u8, found as u8]);
            records.extend(data);
            records.extend(key);
        }
    }
    fs::write(&cases, records).unwrap();
    let bin = temp.compile(
        r#"
fn main() -> i32 with fs, args, memory {
  let data = read_file(arg(1));
  let mut p = 0;
  while p < len(data) {
    let n = data[p] + 256 * data[p + 1];
    let k = data[p + 2];
    let start = data[p + 3];
    let result = data[p + 4] - 1;
    let input = substring(data, p + 5, n);
    let key = substring(data, p + 5 + n, k);
    if str_find(input, key, start) != result { return 1; }
    p += 5 + n + k;
  }
  if str_find("a\0bc", "\0b", -1) != 1 { return 2; }
  if str_find("x", "", 1) != 1 || str_find("x", "", 2) != -1 { return 3; }
  if str_find("short", "longer", 0) != -1 { return 4; }
  # No trailing NUL or readable padding is required for a mapped view.
  let map = sys_mmap_private(16384i64);
  let mut n = 16;
  while n < 110 {
    let base = 16384i64 - i64(n) - 4i64;
    sys_ptr_write_i64(map, base, i64(n));
    sys_ptr_write_str(map, 16378i64, "needle");
    let text = sys_memory_str(map, base);
    if str_find(text, "needle", 0) != n - 6 { return 5; }
    if str_find(text, "needlx", 0) >= 0 { return 6; }
    n += 1;
  }
  0
}
"#,
    );
    check_program(&bin, &cases);
}

#[test]
fn source_functions_cannot_shadow_platform_globals_workers_or_memo_tables() {
    let source = r#"
fn tls() -> i32 { 1 }
fn tls_slabs() -> i32 { 2 }
fn argc() -> i32 { 3 }
fn argv() -> i32 { 4 }
fn envp() -> i32 { len(concat("abc","de")) }
fn start() -> i32 { 6 }
fn user_main() -> i32 { 7 }
fn rt_strlen(n: i32) -> i32 { if n <= 0 { 0 } else { rt_strlen(n - 1) + 1 } }
fn impl_rt_strlen() -> i32 { 1 }
fn memo_rt_strlen() -> i32 { 2 }
fn workers() -> i32 {
  let result = par_map i in 0..2048 { tls() + i };
  result[0]
}
fn workers_par_0() -> i32 { 2 }
fn main() -> i32 {
  tls() + tls_slabs() + argc() + argv() + envp() + start() + user_main()
  + rt_strlen(8) + impl_rt_strlen() + memo_rt_strlen() + workers() + workers_par_0()
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    for target in [
        LlvmTarget::LinuxX86_64,
        LlvmTarget::LinuxX86_64Libc,
        LlvmTarget::MacOsArm64,
        LlvmTarget::MacOsX86_64,
    ] {
        let ir = compile_llvm_ir_for_target(&module, target).unwrap();
        for name in [
            "tls",
            "envp",
            "argc",
            "user_main",
            "rt_strlen",
            "impl_rt_strlen",
        ] {
            assert!(
                ir.contains(&format!("@heme.fn.{name}(")),
                "{target:?} {name}"
            );
        }
    }
    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_ok()
    {
        let fixture = Fixture::new();
        let bin = fixture.compile(source);
        let result = Command::new(bin).output().unwrap();
        assert_eq!(result.status.code(), Some(42), "{result:?}");
    }
}

fn driver(dir: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_heme"));
    cmd.current_dir(dir).env("TMPDIR", dir);
    cmd
}

#[test]
fn new_project_works_outside_the_checkout_and_never_overwrites_existing_files() {
    let temp = Fixture::new();
    let root = &temp.0;
    let help = driver(root).arg("--help").output().unwrap();
    assert!(help.status.success() && help.stderr.is_empty());
    assert!(String::from_utf8_lossy(&help.stdout).contains("heme new <directory>"));
    let result = driver(root).args(["new", "my app"]).output().unwrap();
    assert!(result.status.success(), "{result:?}");
    let entry = root.join("my app/main.heme");
    assert_eq!(
        fs::read(&entry).unwrap(),
        include_bytes!("../examples/start.heme")
    );
    let result = driver(root)
        .args(["run", "my app/main.heme"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(result.stdout, b"hello from Heme\n");
    fs::write(&entry, b"local edits").unwrap();
    std::os::unix::fs::symlink("my app", root.join("alias")).unwrap();
    for path in ["my app", "alias", "my app/main.heme", "."] {
        let result = driver(root).args(["new", path]).output().unwrap();
        assert!(!result.status.success() && result.stdout.is_empty());
    }
    assert_eq!(fs::read(&entry).unwrap(), b"local edits");
}

#[test]
fn scalar_main_statuses_survive_host_build_and_cached_run() {
    let temp = Fixture::new();
    for (body, status) in [
        ("i64 { 4294967338i64 }", 42),
        ("bool { true }", 1),
        ("bool { false }", 0),
        ("unit { let ignored = 47; }", 0),
    ] {
        fs::write(temp.0.join("app.heme"), format!("fn main() -> {body}")).unwrap();
        for _ in 0..2 {
            let result = driver(&temp.0)
                .args(["run", "app.heme", "--backend", "llvm"])
                .output()
                .unwrap();
            assert_eq!(result.status.code(), Some(status), "{body}: {result:?}");
            assert!(
                result.stderr.is_empty() && result.stdout.is_empty(),
                "{body}: {result:?}"
            );
        }
        let built = driver(&temp.0)
            .args(["build", "app.heme", "-o", "app"])
            .output()
            .unwrap();
        assert!(built.status.success(), "{body}: {built:?}");
        assert_eq!(
            Command::new(temp.0.join("app")).status().unwrap().code(),
            Some(status)
        );
    }
}

#[test]
fn host_build_and_run_forward_arguments_and_exit_status() {
    use std::os::unix::ffi::OsStrExt;
    let temp = Fixture::new();
    let source = r#"
fn main() -> i32 with console, args {
  if arg_count() != 5 { return 1; }
  if arg(1) != "--backend" || arg(2) != "two words" || arg(3) != "" { return 2; }
  if arg(4)[0] != 255 { return 3; }
  print("hello\n");
  47
}"#;
    fs::write(temp.0.join("a b.heme"), source).unwrap();
    let launch = |cmd: &mut Command| {
        let output = cmd
            .args(["--backend", "two words", ""])
            .arg(std::ffi::OsStr::from_bytes(&[255]))
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(47), "{output:?}");
        assert_eq!(output.stdout, b"hello\n");
        assert!(output.stderr.is_empty(), "{output:?}");
    };
    launch(driver(&temp.0).args(["run", "a b.heme", "--no-cache", "--"]));
    fs::write(temp.0.join("tool.ll"), "preserve me").unwrap();
    let out = driver(&temp.0)
        .args(["build", "a b.heme", "-o", "tool"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(fs::read(temp.0.join("tool.ll")).unwrap(), b"preserve me");
    launch(&mut Command::new(temp.0.join("tool")));
    for args in [
        &["build", "a b.heme", "-o", "./a b.heme"][..],
        &["build", "a b.heme", "--backend", "wat"],
        &["build", "a b.heme", "-o"],
        &["run", "a b.heme", "--target", "linux-x86_64"],
        &["run", "a b.heme", "--backend", "native", "--link", "x.o"],
        &["run", "a b.heme", "--backend"],
    ] {
        let out = driver(&temp.0).args(args).output().unwrap();
        assert!(!out.status.success(), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty());
    }
    assert_eq!(fs::read_to_string(temp.0.join("a b.heme")).unwrap(), source);
    assert!(
        !fs::read_dir(&temp.0)
            .unwrap()
            .flatten()
            .any(|p| p.file_name().to_string_lossy().starts_with(".heme-"))
    );
}

#[test]
fn llvm_runner_rechecks_imports_and_rejects_a_changed_executable() {
    use std::os::unix::fs::MetadataExt;
    let temp = Fixture::new();
    let input = "test.heme";
    fs::write(
        temp.0.join(input),
        r#"import "value"; fn main() -> i32 { value() }"#,
    )
    .unwrap();
    let update = |n| {
        fs::write(
            temp.0.join("value.heme"),
            format!("fn value() -> i32 {{ {n} }}"),
        )
        .unwrap()
    };
    let run = |expected| {
        let out = driver(&temp.0)
            .args(["run", input, "--backend", "llvm"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(expected), "{out:?}");
        assert!(out.stdout.is_empty());
    };
    update(12);
    run(12);
    let cache = temp
        .0
        .join(format!("heme-run-{}", rustix::process::geteuid().as_raw()));
    assert_eq!(cache.metadata().unwrap().mode() & 0o077, 0);
    let cached = fs::read_dir(&cache)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let inode = cached.metadata().unwrap().ino();
    run(12);
    assert_eq!(cached.metadata().unwrap().ino(), inode);
    fs::write(&cached, b"damaged executable").unwrap();
    run(12);
    update(79);
    run(79);
    fs::write(temp.0.join("value.heme"), "fn value() -> i32 { false }").unwrap();
    let out = driver(&temp.0)
        .args(["run", input, "--backend", "llvm"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("type error"));
}

#[test]
fn check_stdin_matches_file_diagnostics_without_reading_imports() {
    use heme::compiler::diagnostics::{check_file, check_source};
    use std::io::Write;
    use std::process::Stdio;
    let temp = Fixture::new();
    let label = Path::new("<stdin>");
    let check = |src: &[u8], option: &str| {
        let mut child = driver(&temp.0)
            .args(["check", "-", option])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(src).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.stderr.is_empty(), "{output:?}");
        (
            output.status.code().unwrap(),
            String::from_utf8(output.stdout).unwrap(),
        )
    };
    let src = "# unsaved\nfn next(n: i32) -> i32 { n + 1 }\n";
    let expected = check_source(label, src).unwrap();
    let (code, json) = check(src.as_bytes(), "--symbols");
    assert_eq!(code, 0, "{json}");
    assert_eq!(json, expected.to_json(true) + "\n");
    assert!(json.contains(r#""file":"<stdin>","line":2,"column":1"#));
    let path = temp.0.join("real.heme");
    fs::write(&path, src).unwrap();
    assert_ne!(
        check_file(&path).unwrap().source_digest,
        check_source(&path, src).unwrap().source_digest,
    );
    for src in [
        "fn f() -> i32 {\n  let s = \"猫\"; true + 1\n}",
        "fn f() -> i32 {\n  for k in 0..2 {\n    print(\"no\");\n  }\n  0\n}",
        "fn f() -> i32 { @ }",
        "fn f() -> i32 { 1 + }",
    ] {
        fs::write(&path, src).unwrap();
        let disk = check_file(&path).err().unwrap();
        let error = check_source(label, src).err().unwrap();
        assert_eq!(error.position, disk.position);
        assert!(error.position.is_some(), "{src}");
        assert_eq!(error.message, disk.message);
        assert_eq!(error.function, disk.function);
        assert_eq!(error.phase, disk.phase);
        let (code, json) = check(src.as_bytes(), "--json");
        assert_eq!(code, 1);
        assert_eq!(
            json,
            format!("{{\"ok\":false,\"diagnostics\":[{}]}}\n", error.to_json())
        );
    }
    fs::write(&path, src).unwrap();
    let (code, json) = check(
        b"import \"real\";\nfn main() -> i32 { next(1) }",
        "--symbols",
    );
    assert_eq!(code, 1);
    assert!(json.contains("single file"), "{json}");
    assert!(json.contains(r#""line":1,"column":1"#));
    let (code, json) = check(&[0xff], "--json");
    assert_eq!(code, 1);
    assert!(json.contains(r#""phase":"load","file":"<stdin>""#));
}

#[test]
fn check_reports_imported_statements_and_effectful_symbols() {
    use heme::compiler::diagnostics::check_file;
    let temp = Fixture::new();
    let main = temp.0.join("main.heme");
    let dependency = temp.0.join("values.heme");
    fs::write(
        &main,
        "import \"values\";\nfn main() -> i32 with args { value(arg_count()) }",
    )
    .unwrap();
    for (body, position, phase) in [
        (
            "fn value(x: i32) -> i32 {\n  for i in 0..x {\n    for i in 0..i {\n      let y = true + i;\n    }\n  }\n  x\n}",
            (4, 7),
            "type",
        ),
        (
            "fn value(x: i32) -> i32 {\n  for i in 0..false { }\n  x\n}",
            (2, 3),
            "type",
        ),
        (
            "fn value(x: i32) -> i32 {\n  if x > 0 {\n    break;\n  }\n  x\n}",
            (3, 5),
            "type",
        ),
        ("fn value(x: i32) -> i32 {\n  false\n}", (2, 3), "type"),
        ("fn value(x: i32) -> i32 {\n  @\n}", (2, 3), "lex"),
        (
            "fn value(x: i32) -> i32 {\n  let = 3;\n  x\n}",
            (2, 7),
            "parse",
        ),
    ] {
        fs::write(&dependency, body).unwrap();
        let error = check_file(&main).err().unwrap();
        assert_eq!(error.position, Some(position), "{error}");
        assert_eq!(error.phase, phase, "{error}");
        assert_eq!(
            error.file.canonicalize().unwrap(),
            dependency.canonicalize().unwrap()
        );
        let output = driver(&temp.0)
            .args(["check", "main.heme", "--json"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stderr.is_empty(), "{output:?}");
        let json = String::from_utf8(output.stdout).unwrap();
        assert_eq!(
            json,
            format!("{{\"ok\":false,\"diagnostics\":[{}]}}\n", error.to_json())
        );
    }
    fs::write(dependency, "fn value(n: i32) -> i32 { n + 1 }").unwrap();
    let output = driver(&temp.0)
        .args(["check", "main.heme", "--symbols"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let json = String::from_utf8(output.stdout).unwrap();
    assert!(json.contains(r#""functions":2,"diagnostics":[]"#));
    assert!(json.contains(r#""name":"value""#));
    assert!(json.contains(r#""params":[{"name":"n","type":"i32"}]"#));
    assert!(json.contains(r#""effects":["args"]"#));
}

#[test]
fn runner_fingerprint_tracks_all_import_edges_and_checked_bytes() {
    use heme::compiler::diagnostics::{check_file, source_digest};
    let temp = Fixture::new();
    let root = temp.0.join("root.heme");
    let value = temp.0.join("value.heme");
    fs::write(&value, "fn value() -> i32 { 42 }").unwrap();
    fs::write(
        temp.0.join("left.heme"),
        "import \"value\";\nfn left() -> i32 { value() }",
    )
    .unwrap();
    fs::write(
        temp.0.join("right.heme"),
        "import \"./value.heme\";\nfn right() -> i32 { value() }",
    )
    .unwrap();
    fs::write(
        &root,
        concat!(
            "# comment\n import \"\"\"left\"\"\"; # path\nimport\n  \"right\" ;\n",
            "fn main() -> i32 { left() + right() }\n"
        ),
    )
    .unwrap();
    let key = source_digest(&root).unwrap();
    assert_eq!(check_file(&root).unwrap().source_digest, key);
    fs::write(&value, "fn value() -> i32 { 41 }").unwrap();
    let changed = source_digest(&root).unwrap();
    assert_ne!(changed, key);
    assert_eq!(check_file(&root).unwrap().source_digest, changed);
    fs::remove_file(value).unwrap();
    assert!(source_digest(&root).is_err());
    fs::write(temp.0.join("value.heme"), "import \"root\";").unwrap();
    assert!(source_digest(&root).is_err());
}

#[test]
fn emission_checks_explicit_and_implicit_outputs_against_all_inputs() {
    let temp = Fixture::new();
    let root = &temp.0;
    let source = r#"import "types"; fn main() -> Answer { 42 }"#;
    let types = "pub type Answer = i32;";
    fs::write(root.join("app.heme"), source).unwrap();
    fs::write(root.join("types.heme"), types).unwrap();
    fs::hard_link(root.join("types.heme"), root.join("alias")).unwrap();
    std::os::unix::fs::symlink("app.heme", root.join("link")).unwrap();
    fs::hard_link(root.join("app.heme"), root.join("tool.ll")).unwrap();
    fs::hard_link(
        root.join("types.heme"),
        root.join("tool.heme-artifact.json"),
    )
    .unwrap();
    fs::write(root.join("dependency.o"), b"preserve").unwrap();
    let reject = |args: &[&str]| {
        let result = driver(root).args(args).output().unwrap();
        assert!(
            !result.status.success() && result.stdout.is_empty(),
            "{args:?}: {result:?}"
        );
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("overwrite input"),
            "{args:?}: {result:?}"
        );
        assert_eq!(fs::read_to_string(root.join("app.heme")).unwrap(), source);
        assert_eq!(fs::read_to_string(root.join("types.heme")).unwrap(), types);
        assert_eq!(fs::read(root.join("dependency.o")).unwrap(), b"preserve");
    };
    for cmd in [
        "compile",
        "component",
        "wit",
        "native",
        "llvm-ir",
        "llvm",
        "build",
    ] {
        for dest in ["./app.heme", "types.heme", "alias", "link"] {
            reject(&[cmd, "app.heme", "-o", dest]);
        }
    }
    for cmd in ["native", "llvm"] {
        reject(&[cmd, "app.heme", "-o", "tool"]);
    }
    for cmd in ["llvm", "build"] {
        reject(&[
            cmd,
            "app.heme",
            "--link",
            "dependency.o",
            "-o",
            "dependency.o",
        ]);
    }
    assert!(!root.join("tool").exists());
}

#[test]
fn emission_rejects_incomplete_flags_and_preserves_previous_outputs() {
    let temp = Fixture::new();
    let root = &temp.0;
    fs::write(root.join("app.heme"), "fn main() -> i32 { 42 }").unwrap();
    fs::write(root.join("tool"), "last good binary").unwrap();
    fs::write(root.join("tool.ll"), "last good IR").unwrap();
    for args in [
        &["compile", "app.heme", "-o"][..],
        &["compile", "app.heme", "--target"],
        &["component", "app.heme", "-o", "--target", "wasm32"],
        &["native", "app.heme", "--target", "macos-arm64"],
        &["wit", "app.heme", "--link", "missing"],
        &["llvm-ir", "app.heme", "-o", "tool", "-o", "tool.ll"],
        &["llvm", "app.heme", "--target", "host", "--target", "host"],
        &["llvm", "app.heme", "-o", "tool.ll"],
        &["llvm", "app.heme", "-o", "tool", "--link", "missing.o"],
    ] {
        let result = driver(root).args(args).output().unwrap();
        assert!(!result.status.success(), "{args:?}: {result:?}");
        assert!(!result.stderr.is_empty() && result.stdout.is_empty());
    }
    assert_eq!(fs::read(root.join("tool")).unwrap(), b"last good binary");
    assert_eq!(fs::read(root.join("tool.ll")).unwrap(), b"last good IR");
    assert!(!root.join("app.wasm").exists());
    let result = driver(root)
        .args(["llvm", "app.heme", "-o", "tool"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert!(
        fs::read_to_string(root.join("tool.ll"))
            .unwrap()
            .contains("target triple")
    );
    assert_eq!(
        Command::new(root.join("tool")).status().unwrap().code(),
        Some(42)
    );
    assert!(
        !fs::read_dir(root)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with(".heme-"))
    );
}

#[test]
fn merge_preview_checks_all_inputs_and_never_writes_history_or_partial_source() {
    let tmp = Fixture::new();
    let root = &tmp.0;
    let file = |name: &str, body: &str| fs::write(root.join(name), body).unwrap();
    let merge = |args: &[&str]| {
        driver(root)
            .args(["merge", "base", "ours", "theirs"])
            .args(args)
            .output()
            .unwrap()
    };
    let json = |code| {
        let result = merge(&["--dry-run", "--json"]);
        assert_eq!(result.status.code(), Some(code), "{result:?}");
        assert!(result.stderr.is_empty(), "{result:?}");
        String::from_utf8(result.stdout).unwrap()
    };
    let base = "fn main() -> i32 { 4 * 5 }";
    file("base", base);
    file("ours", "fn main() -> i32 { 6 * 5 }");
    file("theirs", "fn main() -> i32 { 4 * 7 }");
    assert_eq!(
        json(0).trim(),
        r#"{"ok":true,"source":"fn main() -> i32 { (6 * 7) }\n","conflicts":[],"error":null}"#
    );
    let preview = merge(&["--dry-run"]);
    assert!(preview.status.success());
    assert_eq!(preview.stdout, b"fn main() -> i32 { (6 * 7) }\n");
    assert!(!root.join("merged.heme").exists());
    file("merged.heme", "keep me");
    file(
        "theirs",
        "fn main() -> i32 { 8 * 5 }\nfn untouched() -> i32 { 1 }",
    );
    assert_eq!(
        json(1).trim(),
        r#"{"ok":false,"source":null,"conflicts":["main"],"error":null}"#
    );
    let conflict = merge(&["--dry-run"]);
    assert!(!conflict.status.success());
    assert!(conflict.stdout.is_empty());
    assert!(
        String::from_utf8(conflict.stderr)
            .unwrap()
            .contains("semantic conflict: main")
    );
    for args in [
        &["--dry-run", "-o", "other"][..],
        &["--dry-run", "--db", "other"],
        &["--json"],
        &["--dry-rnu"],
        &["-o"],
        &["--db"],
        &["--dry-run", "extra"],
        &["-o", "other", "-o", "other2"],
    ] {
        assert_eq!(merge(args).status.code(), Some(2), "{args:?}");
    }
    assert!(!root.join("other").exists());
    for side in ["base", "ours", "theirs"] {
        for (bad, expected) in [
            (
                "fn f() -> i32 { 1 }\nfn f() -> i32 { 2 }",
                "duplicate function f",
            ),
            ("enum E { A }\nenum E { B }", "duplicate enum E"),
            ("type Name = i32; type Name = i64;", "duplicate"),
            ("fn incomplete(", "parse"),
        ] {
            file(side, bad);
            let err = json(1);
            assert!(
                err.contains(&format!("{side}:")) && err.contains(expected),
                "{err}"
            );
            assert!(!merge(&[]).status.success());
        }
        file(side, base);
    }
    fs::remove_file(root.join("theirs")).unwrap();
    let missing = json(1);
    assert!(missing.contains("failed to read theirs"));
    assert!(!root.join(".heme").exists());
    assert_eq!(
        fs::read_to_string(root.join("merged.heme")).unwrap(),
        "keep me"
    );

    file("theirs", base);
    let normal = merge(&["-o", "written.heme", "--db", "history.db"]);
    assert!(normal.status.success(), "{normal:?}");
    assert_eq!(
        fs::read_to_string(root.join("written.heme")).unwrap(),
        format!("{base}\n")
    );
    assert!(root.join("history.db").is_file());
}

#[test]
fn merge_preview_round_trips_imports_and_literal_bytes() {
    use heme::codebase::{merge_json, merge_sources};
    let base = "import \"path\\\\to\\\"part\";\nfn demo() -> str { let n = 4 * 5; \"🜂\u{1b}\\0\\n\\t\\\"\\\\\" }";
    let result = merge_sources(
        base,
        &base.replace("4 *", "6 *"),
        &base.replace("* 5", "* 7"),
    );
    let (text, conflicts) = result.as_ref().unwrap();
    assert!(conflicts.is_empty());
    let before = parse(base).unwrap();
    let after = parse(text).unwrap();
    assert_eq!(after.imports, before.imports);
    assert_eq!(
        *text,
        base.replace(";\nfn", ";\n\nfn").replace("4 * 5", "(6 * 7)") + "\n"
    );
    let json = merge_json(&result);
    assert!(json.contains("\\u001b"));
    assert!(!json.contains('\u{1b}'));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn linux_libc_preserves_tls_pthreads_and_exit_hooks() {
    use heme::llvm::{toolchain_command, write_llvm_executable_for_target};
    if toolchain_command("clang")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let fixture = Fixture::new();
    let src = fixture.0.join("client.c");
    let object = fixture.0.join("client.o");
    let binary = fixture.0.join("hosted");
    fs::write(&src, include_str!("fixtures/hosted_tls.c")).unwrap();
    assert!(
        toolchain_command("clang")
            .arg("-c")
            .arg(src)
            .arg("-o")
            .arg(&object)
            .status()
            .unwrap()
            .success()
    );
    let module = parse(include_str!("fixtures/hosted_tls.heme")).unwrap();
    typecheck(&module).unwrap();
    write_llvm_executable_for_target(&module, &binary, &[object], LlvmTarget::LinuxX86_64Libc)
        .unwrap();
    let output = Command::new(binary).arg("hosted").output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stdout, b"hosted exit\n");
}
