use std::fs;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use heme::compiler::{parse, typecheck};
use heme::llvm::write_llvm_executable;
use heme::native::compile_native_elf;

fn temp_bin_path(prefix: &str) -> std::path::PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("heme-syscall-{prefix}-{}-{ts}-{seq}", std::process::id()))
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

fn run_both_backends(name: &str, source: &str, args: &[&str], piped_stdin: bool) -> (i32, String) {
    let module = parse(source).expect("parse should succeed");
    typecheck(&module).expect("typecheck should succeed");

    // 1. Direct-native ELF
    let native_path = temp_bin_path(&format!("{name}-native"));
    let elf = compile_native_elf(&module).expect("native compile should succeed");
    fs::write(&native_path, &elf).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&native_path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&native_path, perms).unwrap();
    }
    let mut native_cmd = Command::new(&native_path);
    native_cmd.args(args);
    if piped_stdin {
        native_cmd.stdin(Stdio::piped());
    }
    let native_out = exec_output_retry(&mut native_cmd);
    let _ = fs::remove_file(&native_path);
    let native_code = native_out.status.code().unwrap_or(-1);
    let native_stdout = String::from_utf8_lossy(&native_out.stdout).to_string();

    // 2. LLVM no-libc static ELF
    let llvm_path = temp_bin_path(&format!("{name}-llvm"));
    write_llvm_executable(&module, &llvm_path).expect("llvm compile should succeed");
    let mut llvm_cmd = Command::new(&llvm_path);
    llvm_cmd.args(args);
    if piped_stdin {
        llvm_cmd.stdin(Stdio::piped());
    }
    let llvm_out = exec_output_retry(&mut llvm_cmd);
    let _ = fs::remove_file(&llvm_path);
    let _ = fs::remove_file(llvm_path.with_extension("ll"));
    let llvm_code = llvm_out.status.code().unwrap_or(-1);
    let llvm_stdout = String::from_utf8_lossy(&llvm_out.stdout).to_string();

    assert_eq!(
        native_code, llvm_code,
        "exit code mismatch for {name}: native={native_code}, llvm={llvm_code}"
    );
    assert_eq!(
        native_stdout, llvm_stdout,
        "stdout mismatch for {name}: native={native_stdout:?}, llvm={llvm_stdout:?}"
    );
    (native_code, native_stdout)
}

#[test]
fn sys_is_err_and_sys_errno_boundaries() {
    let source = r#"
fn main() -> i32 {
    if sys_is_err(0i64) { return 1; } else {};
    if sys_is_err(42i64) { return 2; } else {};
    if sys_is_err(0i64 - 4096i64) { return 3; } else {};
    if !sys_is_err(0i64 - 1i64) { return 4; } else {};
    if !sys_is_err(0i64 - 4095i64) { return 5; } else {};
    if sys_errno(0i64) != 0 { return 6; } else {};
    if sys_errno(123i64) != 0 { return 7; } else {};
    if sys_errno(0i64 - 4096i64) != 0 { return 8; } else {};
    if sys_errno(0i64 - 2i64) != 2 { return 9; } else {};
    if sys_errno(0i64 - 4095i64) != 4095 { return 10; } else {};
    0
}
"#;
    let (code, _) = run_both_backends("err_bounds", source, &[], false);
    assert_eq!(code, 0);
}

#[test]
fn typed_file_syscall_lifecycle_and_errno_paths() {
    let tmp_file = temp_bin_path("io-data");
    let tmp_str = tmp_file.to_string_lossy().to_string();
    let missing = format!("{tmp_str}.does-not-exist");

    let source = r#"
fn main() -> i32 with args, fs {
    let path = arg(1);
    let missing = arg(2);

    # 1. Missing file -> ENOENT (2), no trap
    let bad_open = sys_openat(0 - 100, missing, 0, 0);
    if !sys_is_err(bad_open) { return 1; } else {};
    if sys_errno(bad_open) != 2 { return 2; } else {};

    # 2. Bad fd operations -> EBADF (9), no trap
    let bad_close = sys_close(9999);
    if sys_errno(bad_close) != 9 { return 3; } else {};
    let bad_write = sys_write(9999, "hi");
    if sys_errno(bad_write) != 9 { return 4; } else {};
    let bad_stat = sys_fstat_size(9999);
    if sys_errno(bad_stat) != 9 { return 5; } else {};
    let bad_seek = sys_lseek(9999, 0i64, 0);
    if sys_errno(bad_seek) != 9 { return 6; } else {};
    let bad_read = sys_read(9999, 16);
    if bad_read.errno != 9 { return 7; } else {};
    if len(bad_read.data) != 0 { return 8; } else {};

    # 3. Invalid negative max_bytes -> EINVAL (22), zero max_bytes -> ok empty
    let neg_read = sys_read(0, 0 - 1);
    if neg_read.errno != 22 { return 9; } else {};
    let zero_read = sys_read(0, 0);
    if zero_read.errno != 0 || len(zero_read.data) != 0 { return 10; } else {};

    # 4. Create, write, fstat, lseek, chunked read, EOF, close
    # O_RDWR | O_CREAT | O_TRUNC = 2 | 64 | 512 = 578, mode 0644 = 420
    let fd_rc = sys_openat(0 - 100, path, 578, 420);
    if sys_is_err(fd_rc) { return 11; } else {};
    let fd = i32(fd_rc);

    let w1 = sys_write(fd, "hello ");
    if w1 != 6i64 { return 12; } else {};
    let w2 = sys_write(fd, "syscalls!");
    if w2 != 9i64 { return 13; } else {};

    let sz = sys_fstat_size(fd);
    if sz != 15i64 { return 14; } else {};

    let pos_end = sys_lseek(fd, 0i64, 2);
    if pos_end != 15i64 { return 15; } else {};
    let pos_start = sys_lseek(fd, 0i64, 0);
    if pos_start != 0i64 { return 16; } else {};

    let r1 = sys_read(fd, 6);
    if r1.errno != 0 { return 17; } else {};
    if r1.data != "hello " { return 18; } else {};

    let r2 = sys_read(fd, 64);
    if r2.errno != 0 { return 19; } else {};
    if r2.data != "syscalls!" { return 20; } else {};

    let r3 = sys_read(fd, 64);
    if r3.errno != 0 || len(r3.data) != 0 { return 21; } else {};

    let c = sys_close(fd);
    if c != 0i64 { return 22; } else {};
    0
}
"#;
    let (code, _) = run_both_backends("file_lifecycle", source, &[&tmp_str, &missing], false);
    let _ = fs::remove_file(&tmp_file);
    assert_eq!(code, 0);
}

#[test]
fn lseek_on_pipe_returns_espipe_and_proc_read_file_works() {
    let source = r#"
fn main() -> i32 with fs {
    # stdin is a pipe -> lseek returns -ESPIPE (-29)
    let rc = sys_lseek(0, 0i64, 1);
    if sys_errno(rc) != 29 { return 1; } else {};

    # /proc/self/comm has st_size == 0; read_file must still read it in both backends
    let comm = read_file("/proc/self/comm");
    if len(comm) == 0 { return 2; } else {};
    0
}
"#;
    let (code, _) = run_both_backends("pipe_and_proc", source, &[], true);
    assert_eq!(code, 0);
}

#[test]
fn vdso_clock_gettime_monotonic_and_error_handling() {
    let source = r#"
fn main() -> i32 with clock {
    # Invalid clock_id -> -EINVAL (-22)
    let bad = sys_clock_gettime_ns(999);
    if !sys_is_err(bad) { return 1; } else {};
    if sys_errno(bad) != 22 { return 2; } else {};

    # CLOCK_REALTIME (0) and CLOCK_MONOTONIC (1)
    let rt = sys_clock_gettime_ns(0);
    if sys_is_err(rt) || rt <= 0i64 { return 3; } else {};

    let mut prev = clock_monotonic_ns();
    if prev <= 0i64 { return 4; } else {};
    let mut i = 0;
    while i < 10000 {
        let now = sys_clock_gettime_ns(1);
        if sys_is_err(now) || now < prev { return 5; } else {};
        prev = now;
        i = i + 1;
    }
    0
}
"#;
    let (code, _) = run_both_backends("vdso_clock", source, &[], false);
    assert_eq!(code, 0);
}

#[test]
fn syscall_builtins_enforce_effects() {
    for (name, call) in [
        ("sys_openat", "let _ = sys_openat(0 - 100, \"/tmp\", 0, 0);"),
        ("sys_close", "let _ = sys_close(0);"),
        ("sys_read", "let _ = sys_read(0, 1);"),
        ("sys_write", "let _ = sys_write(1, \"\");"),
        ("sys_lseek", "let _ = sys_lseek(0, 0i64, 0);"),
        ("sys_fstat_size", "let _ = sys_fstat_size(0);"),
        ("sys_clock_gettime_ns", "let _ = sys_clock_gettime_ns(1);"),
    ] {
        let src = format!("fn main() -> i32 {{ {call} 0 }}");
        let module = parse(&src).expect("parse should succeed");
        assert!(
            typecheck(&module).is_err(),
            "{name} should be rejected when required effect is missing"
        );
    }
}

#[test]
fn direct_native_exit42_preserves_minimal_binary_size() {
    let module = parse("fn main() -> i32 { 42 }").unwrap();
    typecheck(&module).unwrap();
    let elf = compile_native_elf(&module).unwrap();
    assert_eq!(
        elf.len(),
        283,
        "exit42 direct-native static ELF must stay 283 bytes (zero unused syscall/vDSO bloat)"
    );
}

#[test]
fn vdso_clock_and_syscalls_work_alongside_par_map_worker_pool() {
    let source = r#"
fn work(x: i32) -> i32 {
    let mut tmp = array(4, x);
    tmp[0] + tmp[1] + tmp[2] + tmp[3]
}

fn main() -> i32 with clock, fs {
    # First epoch spawns the LLVM worker pool (clone/futex/arch_prctl + TLS slabs)
    # BEFORE lazy vDSO clock resolution has ever run.
    let first = par_map i in 0..256 {
        work(i)
    };
    if first[10] != 40 { return 1; } else {};

    # Now resolve vDSO clock_gettime lazily and run 10,000 monotonic calls.
    let mut prev = sys_clock_gettime_ns(1);
    if sys_is_err(prev) || prev <= 0i64 { return 2; } else {};
    let mut k = 0;
    while k < 10000 {
        let now = sys_clock_gettime_ns(1);
        if sys_is_err(now) || now < prev { return 3; } else {};
        prev = now;
        k = k + 1;
    }

    # Second par_map epoch + TLS-allocated syscall read_file after vDSO init.
    let second = par_map i in 0..256 {
        first[i] + 1
    };
    if second[10] != 41 { return 4; } else {};

    let comm = read_file("/proc/self/comm");
    if len(comm) == 0 { return 5; } else {};

    let after = clock_monotonic_ns();
    if after < prev { return 6; } else {};
    0
}
"#;
    let (code, _) = run_both_backends("par_map_vdso", source, &[], false);
    assert_eq!(code, 0);

    // Effects (including clock syscalls) must remain forbidden inside pure par_map bodies.
    let forbidden = r#"
fn main() -> i32 with clock {
    let bad = par_map i in 0..8 {
        i32(sys_clock_gettime_ns(1))
    };
    bad[0]
}
"#;
    let module = parse(forbidden).expect("parse should succeed");
    assert!(
        typecheck(&module).is_err(),
        "sys_clock_gettime_ns must remain forbidden inside pure par_map body"
    );
}


#[test]
fn direct_native_vdso_cache_does_not_overlap_linear_memo_slots() {
    // Direct-native reserves 1024 linear-recursion memo slots at
    // 0x500010..0x504010. The vDSO cache must live after that range; emitting it
    // at 0x500010/0x500018 would let memoized fib() overwrite the cached vDSO
    // pointer/state and vice versa.
    let source = r#"
fn fib(n: i32) -> i32 {
    if n < 2 { n } else { fib(n - 1) + fib(n - 2) }
}

fn main() -> i32 with clock {
    let before = sys_clock_gettime_ns(1);
    if sys_is_err(before) { return 1; } else {};
    let n = if before > 0i64 { 12 } else { 1 };
    let x = fib(n);
    let after = sys_clock_gettime_ns(1);
    if sys_is_err(after) || after < before { return 2; } else {};
    if x == 144 { 0 } else { 3 }
}
"#;
    let module = parse(source).expect("parse should succeed");
    typecheck(&module).expect("typecheck should succeed");
    let elf = compile_native_elf(&module).expect("native compile should succeed");

    // cmp dword [abs 0x504018], 2 is the vDSO state fast-path check.
    let relocated_state_check = [0x83, 0x3c, 0x25, 0x18, 0x40, 0x50, 0x00, 0x02];
    assert!(
        elf.windows(relocated_state_check.len()).any(|w| w == relocated_state_check),
        "direct-native vDSO cache should use the post-memo metadata range"
    );

    // Guard against regressing to the overlapping memo-slot address.
    let overlapping_state_check = [0x83, 0x3c, 0x25, 0x18, 0x00, 0x50, 0x00, 0x02];
    assert!(
        !elf.windows(overlapping_state_check.len()).any(|w| w == overlapping_state_check),
        "direct-native vDSO state overlaps the linear memo table"
    );
}
