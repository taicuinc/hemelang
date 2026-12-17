use std::fs;
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use heme::compiler::{parse, typecheck};
use heme::llvm::write_llvm_executable;
use heme::native::compile_native_elf;

// llvm.trap is BRK (SIGTRAP) on Apple Silicon and UD2 (SIGILL) on x86.
const TRAP_SIGNAL: i32 = if cfg!(target_arch = "aarch64") { 5 } else { 4 };

// These operations require both the Darwin kernel feature and the SDK
// declarations. Linux always exercises the original syscall behavior.
fn api_available_since_macos(release: u32) -> bool {
    if !cfg!(target_os = "macos") {
        return true;
    }
    for (tool, flag) in [
        ("sw_vers", "-productVersion"),
        ("xcrun", "--show-sdk-version"),
    ] {
        let output = heme::llvm::toolchain_command(tool)
            .arg(flag)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "cannot determine platform version via {tool}"
        );
        let version = String::from_utf8(output.stdout).unwrap();
        if version
            .trim()
            .split('.')
            .next()
            .unwrap()
            .parse::<u32>()
            .unwrap()
            < release
        {
            return false;
        }
    }
    true
}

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

fn compile_and_run_native(name: &str, source: &str, args: &[&str]) -> std::process::Output {
    let module = parse(source).expect("parse should succeed");
    typecheck(&module).expect("typecheck should succeed");
    let native_path = temp_bin_path(name);
    let elf = compile_native_elf(&module).expect("native compile should succeed");
    fs::write(&native_path, &elf).unwrap();
    use std::os::unix::fs::PermissionsExt;
    let mut perms = fs::metadata(&native_path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&native_path, perms).unwrap();
    let mut cmd = Command::new(&native_path);
    cmd.args(args);
    let output = exec_output_retry(&mut cmd);
    let _ = fs::remove_file(&native_path);
    output
}

fn run_both_backends(name: &str, source: &str, args: &[&str], piped_stdin: bool) -> (i32, String) {
    let (code, stdout, _) = run_both_backends_with_signal(name, source, args, piped_stdin);
    (code, stdout)
}

fn run_both_backends_with_signal(
    name: &str,
    source: &str,
    args: &[&str],
    piped_stdin: bool,
) -> (i32, String, Option<i32>) {
    let module = parse(source).expect("parse should succeed");
    typecheck(&module).expect("typecheck should succeed");

    // Always compile the freestanding ELF. Only Linux can execute it.
    let elf = compile_native_elf(&module).expect("native compile should succeed");
    assert!(elf.starts_with(b"\x7fELF"));
    let native_out = if cfg!(target_os = "linux") {
        let native_path = temp_bin_path(&format!("{name}-native"));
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
        Some(native_out)
    } else {
        None
    };

    // LLVM emits an executable for the current host.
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

    if let Some(native) = native_out {
        assert_eq!(
            native.status.code(),
            llvm_out.status.code(),
            "exit mismatch for {name}"
        );
        assert_eq!(
            native.status.signal(),
            llvm_out.status.signal(),
            "signal mismatch for {name}"
        );
        assert_eq!(native.stdout, llvm_out.stdout, "stdout mismatch for {name}");
    }
    (llvm_code, llvm_stdout, llvm_out.status.signal())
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
#[cfg_attr(target_os = "macos", ignore = "reads Linux /proc/self/comm")]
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
        291,
        "exit42 direct-native static ELF grows only by 8 bytes of deterministic slot slack"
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
    #[cfg(target_os = "macos")]
    let darwin = source.replace("/proc/self/comm", "Cargo.toml");
    #[cfg(target_os = "macos")]
    let source = darwin.as_str();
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
#[cfg_attr(target_os = "macos", ignore = "inspects Linux vDSO")]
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

#[test]
fn modern_filesystem_statx_openat2_and_directory_ops() {
    let root = temp_bin_path("modern-fs");
    fs::create_dir(&root).unwrap();
    let root_str = root.to_string_lossy().to_string();
    let file = root.join("file");
    let file_str = file.to_string_lossy().to_string();
    let renamed = root.join("renamed");
    let renamed_str = renamed.to_string_lossy().to_string();

    let source = r#"
fn main() -> i32 with args, fs, memory {
    let root = arg(1);
    let file = arg(2);
    let renamed = arg(3);

    # Open the directory with openat2: O_RDONLY|O_CLOEXEC|O_DIRECTORY = 589824.
    let dir_rc = sys_openat2(0 - 100, root, 589824, 0, 0i64);
    if sys_is_err(dir_rc) { return 1; } else {};
    let dirfd = i32(dir_rc);

    # RESOLVE_BENEATH permits an interior file but rejects escape attempts with EXDEV (18).
    let beneath = HAS_BENEATH;
    let opened = sys_openat2(dirfd, "file", 578, 420, 8i64);
    if !beneath && sys_errno(opened) != 95 { return 32; }
    let fd_rc = if beneath { opened } else { sys_openat2(dirfd, "file", 578, 420, 0i64) };
    if sys_is_err(fd_rc) { return 2; } else {};
    let fd = i32(fd_rc);
    if sys_write(fd, "abcde") != 5i64 { return 3; } else {};
    if sys_fsync(fd) != 0i64 { return 4; } else {};
    if sys_ftruncate(fd, 4i64) != 0i64 { return 5; } else {};
    if sys_close(fd) != 0i64 { return 6; } else {};

    let escape = sys_openat2(dirfd, "../escape", 0, 0, 8i64);
    let expect = if beneath { 18 } else { 95 };
    if sys_errno(escape) != expect { return 7; } else {};

    let st = sys_statx(dirfd, "file", 0, 2047);
    if st.errno != 0 { return 8; } else {};
    if st.size != 4i64 { return 9; } else {};
    if st.ino <= 0i64 { return 10; } else {};
    if st.nlink < 1 { return 11; } else {};
    if st.mtime_ns <= 0i64 { return 12; } else {};
    if (st.mode & 32768) == 0 { return 13; } else {};
    let dst = sys_statx(dirfd, ".", 0, 2047);
    if dst.errno != 0 { return 30; } else {};
    if st.dev_major != dst.dev_major || st.dev_minor != dst.dev_minor { return 31; } else {};

    if sys_renameat2(dirfd, "file", dirfd, "renamed", 0) != 0i64 { return 14; } else {};
    let rst = sys_statx(dirfd, "renamed", 0, 2047);
    if rst.errno != 0 || rst.size != 4i64 { return 15; } else {};

    # Raw NUL-terminated pointer forms avoid copying path strings in hot traversal loops.
    let rawname = sys_str_ptr("renamed", 0);
    let pst = sys_statx_ptr(dirfd, rawname, 0, 2047);
    if pst.errno != 0 || pst.size != 4i64 || pst.ino != rst.ino { return 25; } else {};
    let pfd_rc = sys_openat2_ptr(dirfd, rawname, 0, 0, 0i64);
    if sys_is_err(pfd_rc) { return 26; } else {};
    if sys_close(i32(pfd_rc)) != 0i64 { return 27; } else {};
    let ofd_rc = sys_openat_ptr(dirfd, rawname, 0, 0);
    if sys_is_err(ofd_rc) { return 28; } else {};
    if sys_close(i32(ofd_rc)) != 0i64 { return 29; } else {};

    let entries = sys_getdents64(dirfd, 4096);
    if entries.errno != 0 || len(entries.data) == 0 { return 16; } else {};
    if sys_close(dirfd) != 0i64 { return 17; } else {};

    # mkdirat/unlinkat cover mutation errno behavior exactly.
    let subdir = concat(root, "/sub");
    if sys_mkdirat(0 - 100, subdir, 493) != 0i64 { return 18; } else {};
    if sys_unlinkat(0 - 100, subdir, 512) != 0i64 { return 19; } else {}; # AT_REMOVEDIR
    if sys_unlinkat(0 - 100, renamed, 0) != 0i64 { return 20; } else {};

    # Error paths stay raw Linux -errno values.
    if sys_errno(sys_fsync(9999)) != 9 { return 21; } else {};
    if sys_errno(sys_ftruncate(9999, 8i64)) != 9 { return 22; } else {};
    let bad_dents = sys_getdents64(9999, 64);
    if bad_dents.errno != 9 || len(bad_dents.data) != 0 { return 23; } else {};
    let missing = sys_statx(0 - 100, concat(root, "/missing"), 0, 2047);
    if missing.errno != 2 || missing.size != 0i64 { return 24; } else {};
    0
}
"#;
    let source = source.replace("HAS_BENEATH", &api_available_since_macos(26).to_string());
    let (code, _) = run_both_backends(
        "modern_fs",
        &source,
        &[&root_str, &file_str, &renamed_str],
        false,
    );
    let _ = fs::remove_dir_all(&root);
    assert_eq!(code, 0);
}

#[test]
fn getrandom_envp_and_auxv_are_available_in_both_backends() {
    let source = r#"
fn main() -> i32 with env, entropy {
    let random = sys_getrandom(32);
    if random.errno != 0 || len(random.data) != 32 { return 1; } else {};
    let empty = sys_getrandom(0);
    if empty.errno != 0 || len(empty.data) != 0 { return 2; } else {};
    let invalid = sys_getrandom(0 - 1);
    if invalid.errno != 22 || len(invalid.data) != 0 { return 3; } else {};

    let count = sys_envp_count();
    if count < 1 { return 4; } else {};
    if len(sys_envp(0)) == 0 { return 5; } else {};
    let mut env_i = 0;
    let mut found_path = 0;
    while env_i < count {
        let entry = sys_envp(env_i);
        if len(entry) >= 5 {
            if substring(entry, 0, 5) == "PATH=" { found_path = 1; } else {};
        } else {};
        env_i = env_i + 1;
    }
    if found_path != 1 { return 9; } else {};

    # AT_PAGESZ=6, AT_RANDOM=25, AT_NULL=0.
    if sys_auxv(6i64) != 4096i64 { return 6; } else {};
    if sys_auxv(25i64) == 0i64 { return 7; } else {};
    if sys_auxv(0i64) != 0i64 { return 8; } else {};
    0
}
"#;
    // Darwin reports its real hardware page size and has no ELF AT_RANDOM.
    #[cfg(target_os = "macos")]
    let darwin = source
        .replace(
            "sys_auxv(6i64) != 4096i64",
            if cfg!(target_arch = "aarch64") {
                "sys_auxv(6i64) != 16384i64"
            } else {
                "sys_auxv(6i64) != 4096i64"
            },
        )
        .replace("sys_auxv(25i64) == 0i64", "sys_auxv(25i64) != 0i64");
    #[cfg(target_os = "macos")]
    let source = darwin.as_str();
    let (code, _) = run_both_backends("env_entropy", source, &[], false);
    assert_eq!(code, 0);
}

#[test]
fn modern_syscall_builtins_enforce_effects() {
    for (name, call) in [
        ("sys_statx", "let _ = sys_statx(0 - 100, \"/tmp\", 0, 2047);"),
        ("sys_openat2", "let _ = sys_openat2(0 - 100, \"/tmp\", 0, 0, 0i64);"),
        ("sys_mkdirat", "let _ = sys_mkdirat(0 - 100, \"/tmp/x\", 0);"),
        ("sys_unlinkat", "let _ = sys_unlinkat(0 - 100, \"/tmp/x\", 0);"),
        ("sys_renameat2", "let _ = sys_renameat2(0 - 100, \"a\", 0 - 100, \"b\", 0);"),
        ("sys_getdents64", "let _ = sys_getdents64(0, 1);"),
        ("sys_read_dir", "let _ = sys_read_dir(0, 4096, true);"),
        ("sys_ftruncate", "let _ = sys_ftruncate(0, 0i64);"),
        ("sys_fsync", "let _ = sys_fsync(0);"),
        ("sys_getrandom", "let _ = sys_getrandom(1);"),
        ("sys_envp_count", "let _ = sys_envp_count();"),
        ("sys_envp", "let _ = sys_envp(0);"),
        ("sys_auxv", "let _ = sys_auxv(6i64);"),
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
fn modern_syscall_imports_validate_in_wasm32_and_wasm64() {
    use heme::compiler::{compile_wasm_with_target, WasmTarget};
    let source = r#"
fn main() -> i32 with fs, env, entropy {
    let st = sys_statx(0 - 100, "/tmp", 0, 2047);
    let fd = sys_openat2(0 - 100, "/tmp", 0, 0, 0i64);
    let mk = sys_mkdirat(0 - 100, "/tmp/x", 493);
    let un = sys_unlinkat(0 - 100, "/tmp/x", 512);
    let rn = sys_renameat2(0 - 100, "a", 0 - 100, "b", 0);
    let entries = sys_getdents64(0, 16);
    let bulk = sys_read_dir(0, 4096, true);
    let tr = sys_ftruncate(0, 0i64);
    let sy = sys_fsync(0);
    let random = sys_getrandom(4);
    let count = sys_envp_count();
    let first = sys_envp(0);
    let pagesz = sys_auxv(6i64);
    if bulk.errno == 0 && st.errno == 22 && len(entries.data) == 0 && len(random.data) == 0 && count == 0 && len(first) == 0 && pagesz == 0i64 && fd == mk && un == rn && tr == sy { 1 } else { 0 }
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    for target in [WasmTarget::Wasm32, WasmTarget::Wasm64] {
        let wasm = compile_wasm_with_target(&module, target).unwrap();
        wasmparser::Validator::new().validate_all(&wasm).unwrap();
    }
}

#[test]
fn embedded_nul_paths_are_rejected_without_truncation_in_both_backends() {
    let prefix = temp_bin_path("nul-prefix");
    fs::write(&prefix, b"original").unwrap();
    let prefix_str = prefix.to_string_lossy().to_string();

    // The positive controls prove that the truncated prefix really is an
    // existing file: any accidental C-string truncation would be observable as
    // a successful open/stat/mutation instead of EINVAL.
    let source = r#"
fn main() -> i32 with args, fs {
    let prefix = arg(1);
    let nulpath = concat(prefix, "\0evil");

    let good_open = sys_openat(0 - 100, prefix, 0, 0);
    if sys_is_err(good_open) { return 1; } else {};
    if sys_close(i32(good_open)) != 0i64 { return 2; } else {};
    let good_open2 = sys_openat2(0 - 100, prefix, 0, 0, 0i64);
    if sys_is_err(good_open2) { return 3; } else {};
    if sys_close(i32(good_open2)) != 0i64 { return 4; } else {};
    let good_st = sys_statx(0 - 100, prefix, 0, 2047);
    if good_st.errno != 0 { return 5; } else {};
    # statx stx_mode is a 16-bit ABI field even though the kernel struct
    # contains reserved padding after it.
    if good_st.mode != (good_st.mode & 65535) { return 6; } else {};

    let open = sys_openat(0 - 100, nulpath, 0, 0);
    if open != 0i64 - 22i64 { return 7; } else {};
    let open2 = sys_openat2(0 - 100, nulpath, 0, 0, 0i64);
    if open2 != 0i64 - 22i64 { return 8; } else {};
    let mk = sys_mkdirat(0 - 100, nulpath, 493);
    if mk != 0i64 - 22i64 { return 9; } else {};
    let un = sys_unlinkat(0 - 100, nulpath, 0);
    if un != 0i64 - 22i64 { return 10; } else {};
    let rn_old = sys_renameat2(0 - 100, nulpath, 0 - 100, prefix, 0);
    if rn_old != 0i64 - 22i64 { return 11; } else {};
    let rn_new = sys_renameat2(0 - 100, prefix, 0 - 100, nulpath, 0);
    if rn_new != 0i64 - 22i64 { return 12; } else {};
    let st = sys_statx(0 - 100, nulpath, 0, 2047);
    if st.errno != 22 || st.size != 0i64 { return 13; } else {};
    let final_st = sys_statx(0 - 100, prefix, 0, 2047);
    if final_st.errno != 0 { return 14; } else {};
    0
}
"#;
    let (code, _) = run_both_backends("embedded_nul_paths", source, &[&prefix_str], false);
    let _ = fs::remove_file(&prefix);
    assert_eq!(code, 0);
}

#[test]
fn empty_and_logical_nul_path_boundaries_preserve_linux_semantics() {
    let prefix = temp_bin_path("path-boundary-prefix");
    fs::write(&prefix, b"original").unwrap();
    let prefix_str = prefix.to_string_lossy().to_string();
    let missing_final_nonzero = format!("{prefix_str}x");
    let _ = fs::remove_file(&missing_final_nonzero);

    let source = r#"
fn main() -> i32 with args, fs {
    let prefix = arg(1);
    let nul_first = concat("\0", prefix);
    let nul_final = concat(prefix, "\0");
    let missing_nonzero_final = concat(prefix, "x");

    # Empty logical paths contain no NUL and must keep Linux ENOENT behavior.
    if sys_openat(0 - 100, "", 0, 0) != 0i64 - 2i64 { return 1; } else {};
    if sys_openat2(0 - 100, "", 0, 0, 0i64) != 0i64 - 2i64 { return 2; } else {};
    if sys_mkdirat(0 - 100, "", 493) != 0i64 - 2i64 { return 3; } else {};
    if sys_unlinkat(0 - 100, "", 0) != 0i64 - 2i64 { return 4; } else {};
    if sys_renameat2(0 - 100, "", 0 - 100, "", 0) != 0i64 - 2i64 { return 5; } else {};
    let empty_st = sys_statx(0 - 100, "", 0, 2047);
    if empty_st.errno != 2 { return 6; } else {};

    # A nonzero final byte is part of the logical path: prefixx must not be
    # truncated to the existing prefix, while prefix itself still opens.
    let nonzero_missing = sys_openat(0 - 100, missing_nonzero_final, 0, 0);
    if nonzero_missing != 0i64 - 2i64 { return 7; } else {};
    let good_open = sys_openat(0 - 100, prefix, 0, 0);
    if sys_is_err(good_open) { return 8; } else {};
    if sys_close(i32(good_open)) != 0i64 { return 9; } else {};

    # A NUL as the first logical byte would otherwise look like an empty path,
    # and a trailing logical NUL would disappear before the kernel. Both must
    # be rejected as embedded NULs instead of being truncated.
    if sys_openat(0 - 100, nul_first, 0, 0) != 0i64 - 22i64 { return 10; } else {};
    if sys_openat2(0 - 100, nul_first, 0, 0, 0i64) != 0i64 - 22i64 { return 11; } else {};
    let first_st = sys_statx(0 - 100, nul_first, 0, 2047);
    if first_st.errno != 22 { return 12; } else {};
    if sys_openat(0 - 100, nul_final, 0, 0) != 0i64 - 22i64 { return 13; } else {};
    if sys_openat2(0 - 100, nul_final, 0, 0, 0i64) != 0i64 - 22i64 { return 14; } else {};
    let final_st = sys_statx(0 - 100, nul_final, 0, 2047);
    if final_st.errno != 22 { return 15; } else {};
    0
}
"#;
    let (code, _) = run_both_backends("path_nul_boundaries", source, &[&prefix_str], false);
    let _ = fs::remove_file(&prefix);
    assert_eq!(code, 0);
}

#[test]
fn embedded_nul_read_file_and_write_file_trap_before_truncating() {
    let prefix = temp_bin_path("nul-high-level-prefix");
    fs::write(&prefix, b"original").unwrap();
    let prefix_str = prefix.to_string_lossy().to_string();
    let source = r#"
fn main() -> i32 with args, fs {
    let path = concat(arg(1), "\0evil");
    if arg(2) == "write" {
        write_file(path, "corrupted");
    } else {
        let _ = read_file(path);
    };
    0
}
"#;
    for mode in ["write", "read"] {
        let (code, stdout, signal) = run_both_backends_with_signal("embedded_nul_file_api", source, &[&prefix_str, mode], false);
        assert_eq!(code, -1, "{mode} should trap in both backends");
        assert_eq!(
            signal,
            Some(TRAP_SIGNAL),
            "{mode} embedded-NUL trap delivered the wrong signal"
        );
        assert_eq!(stdout, "");
        assert_eq!(fs::read(&prefix).unwrap(), b"original");
    }
    let _ = fs::remove_file(&prefix);
}

#[test]
fn getdents_zero_and_positive_too_small_counts_preserve_linux_einval() {
    let root = temp_bin_path("dents-root");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("file"), b"x").unwrap();
    let root_str = root.to_string_lossy().to_string();
    let source = r#"
fn main() -> i32 with args, fs {
    let root = arg(1);
    let dir_rc = sys_openat2(0 - 100, root, 589824, 0, 0i64);
    if sys_is_err(dir_rc) { return 1; } else {};
    let dirfd = i32(dir_rc);

    let zero = sys_getdents64(dirfd, 0);
    if zero.errno != 22 || len(zero.data) != 0 { return 2; } else {};
    let tiny = sys_getdents64(dirfd, 1);
    if tiny.errno != 22 || len(tiny.data) != 0 { return 3; } else {};
    let negative = sys_getdents64(dirfd, 0 - 1);
    if negative.errno != 22 || len(negative.data) != 0 { return 4; } else {};
    let entries = sys_getdents64(dirfd, 4096);
    if entries.errno != 0 || len(entries.data) == 0 { return 5; } else {};
    if sys_close(dirfd) != 0i64 { return 6; } else {};
    0
}
"#;
    let (code, _) = run_both_backends("getdents_counts", source, &[&root_str], false);
    let _ = fs::remove_dir_all(&root);
    assert_eq!(code, 0);
}

#[test]
fn invalid_sys_envp_indexes_trap_consistently_in_both_backends() {
    let source = r#"
fn main() -> i32 with args, env {
    if arg(1) == "negative" {
        let _ = sys_envp(0 - 1);
    } else {
        let _ = sys_envp(sys_envp_count());
    };
    0
}
"#;
    for mode in ["negative", "at-count"] {
        let (code, stdout, signal) = run_both_backends_with_signal("envp_invalid_index", source, &[mode], false);
        assert_eq!(code, -1, "{mode} should trap in both backends");
        assert_eq!(
            signal,
            Some(TRAP_SIGNAL),
            "{mode} invalid sys_envp index delivered the wrong trap signal"
        );
        assert_eq!(stdout, "");
    }
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "runs Linux ELF")]
fn direct_native_oversized_buffer_syscall_traps_before_heap_end() {
    let source = r#"
fn main() -> i32 with entropy {
    let huge = sys_getrandom(2147483647);
    huge.errno
}
"#;
    let module = parse(source).expect("parse should succeed");
    typecheck(&module).expect("typecheck should succeed");
    let native_path = temp_bin_path("heap-guard-native");
    let elf = compile_native_elf(&module).expect("native compile should succeed");
    fs::write(&native_path, &elf).unwrap();
    use std::os::unix::fs::PermissionsExt;
    let mut perms = fs::metadata(&native_path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&native_path, perms).unwrap();
    let output = exec_output_retry(&mut Command::new(&native_path));
    let _ = fs::remove_file(&native_path);
    assert_eq!(output.status.signal(), Some(4), "oversized direct-native syscall buffer should trap with SIGILL");
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "runs Linux ELF")]
fn direct_native_read_file_heap_guard_accepts_exact_boundary_and_traps_overflow() {
    const HEAP_SIZE: u64 = 1024 * 1024 * 1024;
    const HEAP_METADATA: u64 = 16 + 65536;
    const PAGE: u64 = 4096;
    let heap_memsz = (HEAP_SIZE + HEAP_METADATA + PAGE + PAGE - 1) & !(PAGE - 1);
    let available = heap_memsz - HEAP_METADATA;

    // Dynamic i32 arrays occupy len * 4 + 4 bytes, while high-level read_file
    // occupies fstat_size + 5. This pair fills the static heap exactly. A
    // zero-valued array uses the zero-init elision, so the large padding
    // allocation does not write its element pages.
    let exact_capacity = 1_048_579u64;
    let pad_len = (available - exact_capacity - 9) / 4;
    assert_eq!(pad_len * 4 + 4 + exact_capacity + 5, available);
    assert!(pad_len <= i32::MAX as u64);

    for (name, capacity, expect_signal) in [
        ("exact", exact_capacity, None),
        ("overflow", exact_capacity + 1, Some(4)),
    ] {
        let data_path = temp_bin_path(&format!("read-file-heap-{name}"));
        let data = fs::File::create(&data_path).unwrap();
        data.set_len(capacity).unwrap();
        drop(data);
        let source = format!(
            r#"fn main() -> i32 with fs {{
    let pad = array({pad_len}, 0);
    let data = read_file("{}");
    if len(pad) != {pad_len} {{ return 1; }} else {{}};
    if len(data) != {capacity} {{ return 2; }} else {{}};
    0
}}
"#,
            data_path.to_string_lossy()
        );
        let output = compile_and_run_native(&format!("read-file-heap-{name}"), &source, &[]);
        let _ = fs::remove_file(&data_path);
        assert_eq!(output.status.signal(), expect_signal, "{name} signal mismatch: {output:?}");
        if expect_signal.is_none() {
            assert_eq!(output.status.code(), Some(0), "exact-boundary read_file should succeed: {output:?}");
        }
    }
}

#[test]
fn write_file_uses_executable_cloexec_creation_mode_consistently() {
    let path = temp_bin_path("write-mode-data");
    let path_str = path.to_string_lossy().to_string();
    let source = r#"
fn main() -> i32 with args, fs {
    let path = arg(1);
    write_file(path, "abc");
    let st = sys_statx(0 - 100, path, 0, 2047);
    if st.errno != 0 { return 1; } else {};
    if st.size != 3i64 { return 2; } else {};
    # Preserve the executable creation mode needed by Heme-written compiler drivers.
    if (st.mode & 64) == 0 { return 3; } else {};
    if read_file(path) != "abc" { return 4; } else {};
    0
}
"#;
    let (code, _) = run_both_backends("write_mode", source, &[&path_str], false);
    let _ = fs::remove_file(&path);
    assert_eq!(code, 0);
}

#[test]
fn pipe_dup_process_roundtrip_and_nonzero_exit_status() {
    let source = r#"
fn main() -> i32 with fs, pipe, process {
    # O_CLOEXEC = 524288. The duplicated stdout endpoint below intentionally
    # clears CLOEXEC so it survives execve; the original pipe ends do not.
    let cloexec = HAS_PIPE_CLOEXEC;
    let requested = sys_pipe2(524288);
    if !cloexec && requested.errno != 95 { return 13; }
    let p = if cloexec { requested } else { sys_pipe2(0) };
    let expected = if cloexec { 9 } else { 95 };
    if sys_errno(sys_dup3(-1, 1, 524288)) != expected { return 14; }
    if p.errno != 0 { return 1; } else {};

    let child_rc = sys_fork();
    if sys_is_err(child_rc) { return 2; } else {};
    if child_rc == 0i64 {
        if sys_close(p.read_fd) != 0i64 { return 20; } else {};
        if sys_dup3(p.write_fd, 1, 0) != 1i64 { return 21; } else {};
        if sys_close(p.write_fd) != 0i64 { return 22; } else {};
        let argv = ["sh", "-c", "printf $HEME_PIPE; exit 7"];
        let envp = ["HEME_PIPE=pipe-child"];
        let exec_rc = sys_execve("/bin/sh", argv, envp);
        if sys_errno(exec_rc) == 0 { return 23; } else {};
        return 24;
    } else {};

    if sys_close(p.write_fd) != 0i64 { return 3; } else {};
    let dup_read = sys_dup(p.read_fd);
    if sys_is_err(dup_read) { return 4; } else {};
    # Closing the original pipe fd must not close the independently owned dup.
    if sys_close(p.read_fd) != 0i64 { return 5; } else {};
    let r = sys_read(i32(dup_read), 64);
    if r.errno != 0 { return 6; } else {};
    if r.data != "pipe-child" { return 7; } else {};
    if sys_close(i32(dup_read)) != 0i64 { return 8; } else {};

    let w = sys_wait4(i32(child_rc), 0);
    if w.errno != 0 { return 9; } else {};
    if w.pid != i32(child_rc) { return 10; } else {};
    if (w.status & 255) != 0 { return 11; } else {};
    if ((w.status & 65280) >> 8) != 7 { return 12; } else {};
    0
}
"#;
    let source = source.replace(
        "HAS_PIPE_CLOEXEC",
        &api_available_since_macos(27).to_string(),
    );
    let (code, _) = run_both_backends("process_pipe_roundtrip", &source, &[], false);
    assert_eq!(code, 0);
}

#[test]
fn pipe_process_errno_and_embedded_nul_boundaries() {
    let source = r#"
fn execve_error_preserves_unary_param(x: i32) -> i32 with process {
    let argv = ["sh"];
    let envp = array(0, "");
    let rc = sys_execve("/tmp/heme-definitely-missing", argv, envp);
    if sys_errno(rc) == 2 { x } else { 0 - x }
}

fn main() -> i32 with fs, pipe, process {
    let badpipe = sys_pipe2(0 - 1);
    if badpipe.errno != 22 { return 1; } else {};
    if badpipe.read_fd != 0 || badpipe.write_fd != 0 { return 2; } else {};

    if sys_errno(sys_dup(9999)) != 9 { return 3; } else {};
    let p = sys_pipe2(0);
    if p.errno != 0 { return 4; } else {};
    if sys_errno(sys_dup3(p.read_fd, p.read_fd, 0)) != 22 { return 5; } else {};
    if sys_close(p.read_fd) != 0i64 { return 6; } else {};
    if sys_close(p.write_fd) != 0i64 { return 7; } else {};

    let nochild = sys_wait4(0 - 1, 0);
    if nochild.errno != 10 { return 8; } else {};
    if nochild.pid != 0 || nochild.status != 0 { return 9; } else {};

    let argv = ["sh"];
    let envp = array(0, "");
    let missing = sys_execve("/tmp/heme-definitely-missing", argv, envp);
    if sys_errno(missing) != 2 { return 10; } else {};
    if execve_error_preserves_unary_param(42) != 42 { return 14; } else {};

    let nulargv = [concat("sh\0x", "")];
    let nulexec = sys_execve("/bin/sh", nulargv, envp);
    if nulexec != 0i64 - 22i64 { return 11; } else {};
    let nulenv = array(1, concat("A=B\0x", ""));
    let nulenvexec = sys_execve("/bin/sh", argv, nulenv);
    if nulenvexec != 0i64 - 22i64 { return 12; } else {};
    let nulpath = sys_execve(concat("/bin/sh\0x", ""), argv, envp);
    if nulpath != 0i64 - 22i64 { return 13; } else {};
    0
}
"#;
    let (code, _) = run_both_backends("process_pipe_errors", source, &[], false);
    assert_eq!(code, 0);
}

#[test]
fn parallelism_is_a_bounded_process_hint() {
    let source = r#"
fn main() -> i32 with process {
    let n = sys_parallelism();
    if n < 1 || n > 32 { return 100; }
    let a = array(n, 9);
    len(a)
}
"#;
    let (cores, _) = run_both_backends("parallelism", source, &[], false);
    assert!((1..=32).contains(&cores), "parallelism returned {cores}");
    // Linux affinity can differ from both the installed CPU count and
    // cgroup CPU quotas. Inspect this test thread's actual mask if available.
    #[cfg(target_os = "linux")]
    if let Ok(status) = fs::read_to_string("/proc/thread-self/status") {
        if let Some(mask) = status
            .lines()
            .find_map(|line| line.strip_prefix("Cpus_allowed:"))
        {
            let digits = mask
                .chars()
                .filter_map(|c| c.to_digit(16))
                .collect::<Vec<_>>();
            let allowed = digits.iter().map(|v| v.count_ones()).sum::<u32>();
            if !digits.is_empty() && digits.len() <= 256 {
                assert_eq!(cores, allowed.clamp(1, 32) as i32);
            }
        }
    }
    #[cfg(target_os = "macos")]
    if let Ok(cpus) = std::thread::available_parallelism() {
        assert_eq!(cores, cpus.get().min(32) as i32);
    }
    let wrong = parse("fn main() -> i32 with process { sys_parallelism(1) }").unwrap();
    assert!(typecheck(&wrong).is_err());
}

#[test]
fn pipe_process_builtins_enforce_granular_effects() {
    for (name, call) in [
        ("sys_pipe2", "let _ = sys_pipe2(0);"),
        ("sys_dup", "let _ = sys_dup(0);"),
        ("sys_dup3", "let _ = sys_dup3(0, 1, 0);"),
        ("sys_fork", "let _ = sys_fork();"),
        ("sys_parallelism", "let _ = sys_parallelism();"),
        ("sys_execve", "let argv = [\"sh\"]; let envp = array(0, \"\"); let _ = sys_execve(\"/bin/sh\", argv, envp);"),
        ("sys_wait4", "let _ = sys_wait4(0, 0);"),
    ] {
        let src = format!("fn main() -> i32 {{ {call} 0 }}");
        let module = parse(&src).expect("parse should succeed");
        assert!(
            typecheck(&module).is_err(),
            "{name} should be rejected when its granular effect is missing"
        );
    }
}

#[test]
fn pipe_process_imports_validate_in_wasm32_and_wasm64() {
    use heme::compiler::{compile_wasm_with_target, WasmTarget};
    let source = r#"
fn main() -> i32 with pipe, process {
    let cores = sys_parallelism();
    let p = sys_pipe2(0);
    let d = sys_dup(0);
    let d3 = sys_dup3(0, 1, 0);
    let f = sys_fork();
    let argv = ["sh"];
    let envp = array(0, "");
    let e = sys_execve("/bin/sh", argv, envp);
    let w = sys_wait4(0, 0);
    if p.errno == 22 && d == d3 && f == e && w.errno == 10 { cores } else { 0 }
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    for target in [WasmTarget::Wasm32, WasmTarget::Wasm64] {
        let wasm = compile_wasm_with_target(&module, target).unwrap();
        wasmparser::Validator::new().validate_all(&wasm).unwrap();
    }
}

#[test]
fn directory_snapshots_match_descriptor_relative_stat_and_preserve_effects() {
    let root = temp_bin_path("batch");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("payload"), vec![42; 66000]).unwrap();
    fs::hard_link(root.join("payload"), root.join("another")).unwrap();
    std::os::unix::fs::symlink("payload", root.join("link")).unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    for n in 0..120 {
        fs::write(root.join(format!("混合-{n}-{}", "x".repeat(n))), b"").unwrap();
    }
    let source = r#"
fn want_metadata(a: [mut i32]) -> bool {
    let mut x = a;
    x[0] = x[0] + 1;
    true
}
fn main() -> i32 with args, fs, memory {
    let fd = sys_openat(-100, arg(1), 65536, 0);
    if sys_is_err(fd) { return 1; }
    let mut seen = 0;
    let mut calls = 0;
    let mut hits = array(1, 0);
    while true {
        let entries = sys_read_dir(i32(fd), 4096, want_metadata(hits));
        calls += 1;
        if entries.errno != 0 { return 2; }
        let data = entries.data;
        if len(data) == 0 { break; }
        let mut p = 0;
        while p < len(data) {
            let width = data[p + 16] + data[p + 17] * 256;
            if width < 20 || p + width > len(data) { return 3; }
            let kind = data[p + 18];
            let end = str_find_byte(data, 0, p + 19);
            if end < 0 || end >= p + width { return 4; }
            let name = substring(data, p + 19, end - p - 19);
            let raw = sys_str_ptr(data, p);
            p += width;
            if name == "." || name == ".." { continue; }
            let st = sys_statx(i32(fd), name, 256, 4095);
            if st.errno != 0 { return 5; }
            if (kind & 127) != 0 && (kind & 127) != ((st.mode & 61440) >> 12) { return 6; }
            if (kind & 128) != 0 {
                let pos = i64(width) - 40i64;
                if sys_ptr_read_i64(raw, 0i64) != st.ino { return 7; }
                if sys_ptr_read_i64(raw, pos) != st.size { return 8; }
                if sys_ptr_read_i64(raw, pos + 8i64) != st.blocks { return 9; }
                if sys_ptr_read_i64(raw, pos + 16i64) != i64(st.dev_major) { return 10; }
                if sys_ptr_read_i64(raw, pos + 24i64) != i64(st.dev_minor) { return 11; }
                if sys_ptr_read_i64(raw, pos + 32i64) != i64(st.nlink) { return 12; }
            }
            seen += 1;
        }
    }
    sys_close(i32(fd));
    if seen != 124 || hits[0] != calls || calls < 3 { 13 } else { 0 }
}
"#;
    let path = root.to_str().unwrap();
    let (code, out) = run_both_backends("dir-batch", source, &[path], false);
    fs::remove_dir_all(root).unwrap();
    assert_eq!((code, out.as_str()), (0, ""));
}

#[test]
fn bounded_byte_scans_match_scalar_results_on_offsets_and_tails() {
    let source = r#"
fn main() -> i32 with memory {
    if !sys_ptr_is_null(sys_mmap_file(0 - 1, 0i64, 4096i64)) { return 13; }
    if !sys_ptr_is_null(sys_mmap_private(0i64)) { return 14; }
    let data = sys_mmap_private(65536i64);
    if sys_ptr_is_null(data) { return 15; }
    let miss = 0i64 - 1i64;
    if sys_ptr_count_byte(data, 13i64, 65523i64, 0) != 65523i64 { return 1; }
    if sys_ptr_find_byte(data, 13i64, 65523i64, 1) != miss { return 2; }
    if sys_ptr_count_byte(data, 0i64, 0i64, 0) != 0i64 { return 3; }
    if sys_ptr_count_byte(data, miss, 20i64, 0) != 0i64 { return 4; }
    if sys_ptr_count_byte(data, 5i64, miss, 0) != 0i64 { return 5; }
    if sys_ptr_count_byte(data, 0i64, 64i64, 256) != 0i64 { return 6; }
    if sys_ptr_find_byte(data, 0i64, 64i64, 256) != miss { return 7; }
    if sys_ptr_find_byte(data, 9223372036854775807i64, 3i64, 0) != miss { return 8; }
    let mut i = 0i64;
    while i < 65536i64 {
        sys_ptr_write_byte(data, i, 255);
        i += 31i64;
    }
    let mut start = 0i64;
    while start <= 40i64 {
        let mut size = 0i64;
        let mut count = 0i64;
        let mut first = miss;
        while size <= 289i64 {
            if sys_ptr_count_byte(data, start, size, 255) != count { return 9; }
            if sys_ptr_find_byte(data, start, size, 255) != first { return 10; }
            if (start + size) % 31i64 == 0i64 {
                count += 1i64;
                if first == miss { first = start + size; }
            }
            size += 1i64;
        }
        start += 1i64;
    }
    if sys_ptr_count_byte(data, 0i64, 65536i64, 255) != 2115i64 { return 11; }
    if sys_munmap(data, 65536i64) != 0i64 { return 16; }
    let p = sys_str_ptr("a,b,c", 0);
    if sys_ptr_find_byte(p, 2i64, 3i64, 44) != 3i64 { return 12; }
    0
}
"#;
    assert_eq!(
        run_both_backends("byte-scans", source, &[], false),
        (0, String::new())
    );
    for op in ["sys_ptr_count_byte", "sys_ptr_find_byte"] {
        let program = format!("fn missing(p: ptr) -> i64 {{ {op}(p, 0i64, 1i64, 0) }}");
        let e = typecheck(&parse(&program).unwrap()).unwrap_err();
        assert!(e.to_string().contains("memory"), "{e}");
    }
}

#[test]
fn reading_into_a_window_checks_both_effects_and_preserves_offsets() {
    for effects in ["fs", "memory"] {
        let source = format!(
            "fn fill(fd: i32, p: ptr) -> i64 with {effects} {{ sys_read_ptr(fd, p, 0i64, 1i64) }}"
        );
        assert!(typecheck(&parse(&source).unwrap()).is_err());
    }
    let input = temp_bin_path("read-into");
    fs::write(&input, b"A\x00B\xff").unwrap();
    let source = r#"
fn main() -> i32 with args, fs, memory {
  let fd = i32(sys_openat(-100, arg(1), 0, 0));
  if fd < 0 { return 1; }
  let data = sys_mmap_private(4096i64);
  if sys_ptr_is_null(data) { return 2; }
  sys_ptr_write_byte(data, 19i64, 222);
  sys_ptr_write_byte(data, 24i64, 111);
  if sys_read_ptr(fd, data, 20i64, 0i64) != 0i64 { return 3; }
  if sys_read_ptr(fd, data, 20i64, 32i64) != 4i64 { return 4; }
  if sys_read_ptr(fd, data, 20i64, 1i64) != 0i64 { return 5; }
  if sys_ptr_read_byte(data, 19i64) != 222 || sys_ptr_read_byte(data, 24i64) != 111 { return 6; }
  if sys_ptr_read_byte(data, 20i64) != 65 || sys_ptr_read_byte(data, 21i64) != 0 { return 7; }
  if sys_ptr_read_byte(data, 22i64) != 66 || sys_ptr_read_byte(data, 23i64) != 255 { return 8; }
  sys_close(fd);
  if sys_errno(sys_read_ptr(fd, data, 20i64, 1i64)) != 9 { return 9; }
  sys_munmap(data, 4096i64);
  42
}"#;
    let (code, _) = run_both_backends("read-window", source, &[input.to_str().unwrap()], false);
    fs::remove_file(input).unwrap();
    assert_eq!(code, 42);
}

#[test]
fn short_reads_keep_distinct_strings_and_reuse_only_the_unused_tail() {
    let path = temp_bin_path("short-input");
    fs::write(&path, b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789").unwrap();
    // Each category alone requests more than the direct emitter's 1 GiB
    // arena. The actual retained data fits in a few hundred KiB.
    let src = r#"
fn main() -> i32 with args, fs {
    let fd = i32(sys_openat(-100, arg(1), 0, 0));
    if fd < 0 { return 1; }
    let mut keep = array(1100, "");
    let mut i = 0;
    while i < len(keep) {
        let offset = i % 36;
        if sys_lseek(fd, i64(offset), 0) != i64(offset) { return 2; }
        let chunk = sys_read(fd, 1048576);
        if chunk.errno != 0 { return 3; }
        keep[i] = chunk.data;
        let eof = sys_read(fd, 1048576);
        if eof.errno != 0 || len(eof.data) != 0 { return 4; }
        let bad = sys_read(-1, 1048576);
        if bad.errno != 9 || len(bad.data) != 0 { return 5; }
        let dir = sys_read_dir(-1, 1048576, false);
        if dir.errno != 9 || len(dir.data) != 0 { return 6; }
        i += 1;
    }
    if sys_close(fd) != 0i64 { return 7; }
    let clean = array(2048, 0);
    for c in clean { if c != 0 { return 8; } }
    while i > 0 {
        i -= 1;
        let offset = i % 36;
        let expected = substring("ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789", offset, 36 - offset);
        if keep[i] != expected { return 9; }
    }
    0
}
"#;
    let (code, out) = run_both_backends("retained_reads", src, &[path.to_str().unwrap()], false);
    let _ = fs::remove_file(path);
    assert_eq!((code, out), (0, String::new()));
}
