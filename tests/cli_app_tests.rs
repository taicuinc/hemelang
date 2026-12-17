use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use heme::compiler::{load_module, typecheck};
use heme::llvm::{compile_llvm_ir, write_llvm_executable};
use heme::native::write_native_executable;

fn temp_path(name: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "heme-cli-app-{name}-{}-{ts}-{seq}",
        std::process::id()
    ))
}

fn has_clang() -> bool {
    heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_ok()
}

fn compile_app(name: &str) -> Vec<(&'static str, PathBuf)> {
    let source_path = PathBuf::from("examples").join(format!("{name}.heme"));
    let module = load_module(&source_path).unwrap_or_else(|e| panic!("load {name}: {e}"));
    typecheck(&module).unwrap_or_else(|e| panic!("typecheck {name}: {e}"));

    let native = temp_path(&format!("{name}-native"));
    write_native_executable(&module, &native)
        .unwrap_or_else(|e| panic!("native compile {name}: {e}"));
    let mut bins = Vec::new();
    if cfg!(target_os = "macos") {
        assert_eq!(&fs::read(&native).unwrap()[..4], b"\x7fELF");
        fs::remove_file(native).unwrap();
        assert!(has_clang(), "macOS execution tests require clang");
    } else {
        bins.push(("direct-native", native));
    }

    if has_clang() {
        let llvm = temp_path(&format!("{name}-llvm"));
        write_llvm_executable(&module, &llvm)
            .unwrap_or_else(|e| panic!("llvm compile {name}: {e}"));
        bins.push(("llvm", llvm));
    }
    bins
}

fn cleanup_bins(bins: &[(&str, PathBuf)]) {
    for (_, path) in bins {
        let _ = fs::remove_file(path);
        let _ = fs::remove_file(path.with_extension("ll"));
    }
}

fn run_cli(path: &PathBuf, args: &[&str], stdin: &[u8]) -> (i32, Vec<u8>, Vec<u8>) {
    let mut child = Command::new(path)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("spawn {}: {e}", path.display()));
    // Drain output while feeding input. A matching line may fill the
    // child's stdout pipe long before it has seen the end of our stdin.
    let mut input = child.stdin.take().unwrap();
    let output = std::thread::scope(|scope| {
        let writer = scope.spawn(move || input.write_all(stdin));
        let output = child.wait_with_output().expect("wait for child");
        let result = writer.join().unwrap();
        if !stdin.is_empty() {
            result.expect("write child stdin");
        }
        output
    });
    (
        output.status.code().unwrap_or(-1),
        output.stdout,
        output.stderr,
    )
}

fn run_cli_with_stdout_path(
    path: &PathBuf,
    args: &[&str],
    stdin: &[u8],
    stdout_path: &str,
) -> (i32, Vec<u8>) {
    let stdout = fs::OpenOptions::new()
        .write(true)
        .open(stdout_path)
        .unwrap_or_else(|e| panic!("open {stdout_path}: {e}"));
    let mut child = Command::new(path)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("spawn {}: {e}", path.display()));
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin)
        .expect("write child stdin");
    let output = child.wait_with_output().expect("wait for child");
    (output.status.code().unwrap_or(-1), output.stderr)
}

fn assert_tool_info(name: &str, bins: &[(&str, PathBuf)]) {
    for (backend, bin) in bins {
        let (code, out, err) = run_cli(bin, &["--help"], b"");
        assert_eq!(code, 0, "{name} --help on {backend}: {err:?}");
        assert!(err.is_empty(), "{name} --help on {backend}: {err:?}");
        assert!(
            out.starts_with(format!("usage: {name} ").as_bytes()),
            "{name} on {backend}"
        );
        assert!(out.ends_with(b"\n"));
        let version = format!("{name} 0.2 (Heme)\n").into_bytes();
        assert_eq!(
            run_cli(bin, &["--version"], b""),
            (0, version, vec![]),
            "{name} --version on {backend}"
        );
    }
}

fn assert_case(
    backends: &[(&str, PathBuf)],
    app: &str,
    args: &[&str],
    stdin: &[u8],
    expected: (i32, Vec<u8>, Vec<u8>),
) {
    for (backend, bin) in backends {
        let actual = run_cli(bin, args, stdin);
        assert_eq!(
            actual,
            expected,
            "{app}/{backend} mismatch for args {args:?}: stdout={:?} stderr={:?}",
            String::from_utf8_lossy(&actual.1),
            String::from_utf8_lossy(&actual.2)
        );
    }
}

#[test]
fn cli_apps_compile_and_validate_on_direct_native_and_llvm() {
    let hcat = compile_app("hcat");
    let hwc = compile_app("hwc");
    let hgrep = compile_app("hgrep");
    assert_tool_info("hcat", &hcat);
    assert_tool_info("hwc", &hwc);
    assert_tool_info("hgrep", &hgrep);

    // hcat: empty stdin, exact streaming of a multi-chunk file, concatenation, and missing files.
    assert_case(&hcat, "hcat", &["-"], b"", (0, b"".to_vec(), b"".to_vec()));

    let cat_path = temp_path("hcat-input");
    let mut cat_text = String::new();
    for i in 0..45000 {
        cat_text.push_str(&format!("line {i}: alpha beta gamma\n"));
    }
    cat_text.push_str("tail-without-newline");
    fs::write(&cat_path, &cat_text).unwrap();
    let cat_path_str = cat_path.to_string_lossy().to_string();
    assert_case(
        &hcat,
        "hcat",
        &[&cat_path_str],
        b"",
        (0, cat_text.as_bytes().to_vec(), b"".to_vec()),
    );

    let alias = temp_path("hcat-hard-link");
    fs::hard_link(&cat_path, &alias).unwrap();
    for (backend, path) in &hcat {
        let stdout = fs::OpenOptions::new().write(true).open(&alias).unwrap();
        let out = Command::new(path)
            .arg(&cat_path)
            .stdout(stdout)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
            .wait_with_output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{backend} self-copy");
        assert!(String::from_utf8_lossy(&out.stderr).contains("input file is output file"));
        assert_eq!(
            fs::metadata(&cat_path).unwrap().len(),
            cat_text.len() as u64
        );
    }
    fs::remove_file(alias).unwrap();

    let cat_extra = temp_path("hcat-extra");
    fs::write(&cat_extra, b"second\0file\n").unwrap();
    let cat_extra_str = cat_extra.to_string_lossy().to_string();
    let mut cat_combined = cat_text.as_bytes().to_vec();
    cat_combined.extend_from_slice(b"second\0file\n");
    assert_case(
        &hcat,
        "hcat",
        &[&cat_path_str, &cat_extra_str],
        b"",
        (0, cat_combined, b"".to_vec()),
    );

    let missing = temp_path("missing-input");
    let missing_str = missing.to_string_lossy().to_string();
    assert_case(
        &hcat,
        "hcat",
        &[&missing_str],
        b"",
        (
            1,
            b"".to_vec(),
            format!("hcat: {missing_str}: errno 2\n").into_bytes(),
        ),
    );

    // hwc: empty input, stdin counting, realistic multi-chunk input, file labels, totals, and errors.
    assert_case(
        &hwc,
        "hwc",
        &[],
        b"",
        (0, b"0 0 0\n".to_vec(), b"".to_vec()),
    );
    assert_case(
        &hwc,
        "hwc",
        &[],
        b"one two\nthree\n",
        (0, b"2 3 14\n".to_vec(), b"".to_vec()),
    );

    let wc_path = temp_path("hwc-input");
    let mut wc_text = String::new();
    for _ in 0..1000 {
        wc_text.push_str("alpha beta\n");
    }
    fs::write(&wc_path, &wc_text).unwrap();
    let wc_path_str = wc_path.to_string_lossy().to_string();
    assert_case(
        &hwc,
        "hwc",
        &[&wc_path_str],
        b"",
        (
            0,
            format!("1000 2000 11000 {wc_path_str}\n").into_bytes(),
            b"".to_vec(),
        ),
    );
    assert_case(
        &hwc,
        "hwc",
        &[&wc_path_str, &wc_path_str],
        b"",
        (
            0,
            format!(
                "1000 2000 11000 {wc_path_str}\n1000 2000 11000 {wc_path_str}\n2000 4000 22000 total\n"
            )
            .into_bytes(),
            b"".to_vec(),
        ),
    );
    assert_case(
        &hwc,
        "hwc",
        &[&missing_str],
        b"",
        (
            1,
            b"".to_vec(),
            format!("hwc: {missing_str}: errno 2\n").into_bytes(),
        ),
    );

    // hgrep: empty input, literal fixed-string matching, lines crossing the 8192-byte read
    // chunk boundary, an unterminated final line, empty needles, usage, and missing files.
    assert_case(
        &hgrep,
        "hgrep",
        &["alpha", "-"],
        b"",
        (1, b"".to_vec(), b"".to_vec()),
    );
    assert_case(
        &hgrep,
        "hgrep",
        &["alpha", "-"],
        b"alpha\nbeta alpha\ngamma\n",
        (0, b"alpha\nbeta alpha\n".to_vec(), b"".to_vec()),
    );
    assert_case(
        &hgrep,
        "hgrep",
        &["a.p", "-"],
        b"alpha\naXpha\n",
        (1, b"".to_vec(), b"".to_vec()),
    );
    assert_case(
        &hgrep,
        "hgrep",
        &["", "-"],
        b"abc\n\nx\n",
        (0, b"abc\n\nx\n".to_vec(), b"".to_vec()),
    );

    let long_line = format!("{}needle", "a".repeat(9000));
    let long_input = format!("before\n{long_line}\nafter needle\n");
    assert_case(
        &hgrep,
        "hgrep",
        &["needle", "-"],
        long_input.as_bytes(),
        (
            0,
            format!("{long_line}\nafter needle\n").into_bytes(),
            b"".to_vec(),
        ),
    );
    assert_case(
        &hgrep,
        "hgrep",
        &["alpha", "-"],
        b"xalpha",
        (0, b"xalpha\n".to_vec(), b"".to_vec()),
    );
    assert_case(
        &hgrep,
        "hgrep",
        &[],
        b"",
        (
            2,
            b"".to_vec(),
            b"usage: hgrep [-F|-E] [-i] [-l|-c] PATTERN [PATH...]\n       hgrep --files [PATH...]\n".to_vec(),
        ),
    );
    assert_case(
        &hgrep,
        "hgrep",
        &["alpha", &missing_str],
        b"",
        (
            2,
            b"".to_vec(),
            format!("hgrep: {missing_str}: errno 2\n").into_bytes(),
        ),
    );

    // Large explicit files use the parallel mmap scanner. Put matches exactly
    // on worker split boundaries and at a page-aligned unterminated EOF: these
    // cover ownership, header placement, and vectorized tail behavior.
    let big_path = temp_path("hgrep-big-input");
    let big_size = 8 * 1024 * 1024;
    let mut big = vec![b'a'; big_size];
    for worker in 1..8usize {
        let start = big_size * (worker * 6 - 5) / (8 * 6 - 5);
        big[start - 1] = b'\n';
        let marker = format!("needleW{worker}\n");
        big[start..start + marker.len()].copy_from_slice(marker.as_bytes());
    }
    big[big_size - 5] = b'\n';
    big[big_size - 4..].copy_from_slice(b"zzzz");
    fs::write(&big_path, &big).unwrap();
    let big_path_str = big_path.to_string_lossy().to_string();
    for worker in [1usize, 2, 7] {
        let needle_text = format!("needleW{worker}");
        let expected = format!("needleW{worker}\n").into_bytes();
        assert_case(
            &hgrep,
            "hgrep",
            &[&needle_text, &big_path_str],
            b"",
            (0, expected, b"".to_vec()),
        );
    }
    assert_case(
        &hgrep,
        "hgrep",
        &["-c", "needle", &big_path_str],
        b"",
        (0, b"7\n".to_vec(), b"".to_vec()),
    );
    assert_case(
        &hgrep,
        "hgrep",
        &["zzzz", &big_path_str],
        b"",
        (0, b"zzzz\n".to_vec(), b"".to_vec()),
    );
    assert_case(
        &hgrep,
        "hgrep",
        &["absent-needle", &big_path_str],
        b"",
        (1, b"".to_vec(), b"".to_vec()),
    );

    assert_case(
        &hgrep,
        "hgrep",
        &["-Ei", r"^needlew[1-7]$", &big_path_str],
        b"",
        (
            0,
            (1..8)
                .map(|i| format!("needleW{i}\n"))
                .collect::<String>()
                .into_bytes(),
            vec![],
        ),
    );

    // Include partitions with no hits, a partial final line, and spans
    // crossing multiple worker boundaries. Numbering is global to the file.
    for workers in ["1", "4", "8"] {
        let expected = (1..8)
            .map(|i| format!("{big_path_str}\0{}:needleW{i}\n", 2 * i))
            .chain(std::iter::once(format!("{big_path_str}\x0016:zzzz\n")))
            .collect::<String>();
        assert_case(
            &hgrep,
            "hgrep",
            &["-j", workers, "-H0nEx", "needleW[1-7]|zzzz", &big_path_str],
            b"",
            (0, expected.into_bytes(), vec![]),
        );
    }
    assert_case(
        &hgrep,
        "hgrep",
        &["-Evxc", "needleW[1-7]", &big_path_str],
        b"",
        (0, b"9\n".to_vec(), vec![]),
    );

    // More matches than the old one-byte-per-input-byte metadata allocation
    // could hold in a single worker. No blank line is duplicated or omitted.
    let dense = 1_110_000;
    let begin = big_size / 43;
    big.fill(b'x');
    big[begin - 1..begin + dense].fill(b'\n');
    fs::write(&big_path, &big).unwrap();
    for (backend, bin) in &hgrep {
        let (code, stdout, stderr) = run_cli(bin, &["-E", "^$", &big_path_str], b"");
        assert_eq!((code, stderr), (0, vec![]), "{backend}");
        assert_eq!(stdout.len(), dense, "{backend}");
        assert!(stdout.iter().all(|&b| b == b'\n'), "{backend}");
    }

    let _ = fs::remove_file(&big_path);
    let _ = fs::remove_file(&cat_path);
    let _ = fs::remove_file(&cat_extra);
    let _ = fs::remove_file(&wc_path);
    cleanup_bins(&hcat);
    cleanup_bins(&hwc);
    cleanup_bins(&hgrep);
}

#[test]
#[cfg(target_os = "linux")]
fn direct_native_hcat_streaming_rss_is_bounded() {
    if !PathBuf::from("/usr/bin/time").exists() {
        eprintln!("skipping direct-native hcat RSS regression: GNU /usr/bin/time is unavailable");
        return;
    }

    let source_path = PathBuf::from("examples/hcat.heme");
    let module = load_module(&source_path).expect("load hcat");
    typecheck(&module).expect("typecheck hcat");
    let native = temp_path("hcat-rss-native");
    write_native_executable(&module, &native).expect("compile direct-native hcat");

    let input = temp_path("hcat-rss-input");
    {
        let mut file = fs::File::create(&input).expect("create hcat RSS input");
        let chunk = vec![0x5au8; 1024 * 1024];
        for _ in 0..32 {
            file.write_all(&chunk).expect("write hcat RSS input");
        }
    }
    let time_output = temp_path("hcat-rss-time");
    let output = Command::new("/usr/bin/time")
        .args(["-f", "%M", "-o"])
        .arg(&time_output)
        .arg(&native)
        .arg(&input)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .expect("run hcat under GNU time");
    assert!(
        output.status.success(),
        "hcat RSS run failed with {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    let rss_kib: u64 = fs::read_to_string(&time_output)
        .expect("read GNU time output")
        .trim()
        .parse()
        .expect("parse max RSS KiB");
    assert!(
        rss_kib <= 8192,
        "direct-native hcat should stay bounded while streaming 32 MiB, got {rss_kib} KiB"
    );

    let _ = fs::remove_file(&native);
    let _ = fs::remove_file(&input);
    let _ = fs::remove_file(&time_output);
}

#[test]
fn hcat_file_is_heap_scoped_in_llvm_ir() {
    let source_path = PathBuf::from("examples/hcat.heme");
    let module = load_module(&source_path).expect("load hcat");
    typecheck(&module).expect("typecheck hcat");
    heme::compiler::ownership::Policy {
        strict: true,
        allow: Some(["args".to_string(), "fs".to_string()].into_iter().collect()),
        ..Default::default()
    }.check(&module).expect("hcat needs only args and fs");
    let ir = compile_llvm_ir(&module).expect("compile hcat llvm ir");
    assert!(
        ir.contains("define internal i32 @heme_hcat_file("),
        "hcat_file should keep its public wrapper"
    );
    assert!(
        ir.contains("define internal i32 @heme.scoped.hcat_file("),
        "hcat_file should be emitted as a heap-scoped body"
    );
    assert!(
        ir.contains("call i32 @heme.scoped.hcat_file(")
            && ir.contains("call void @heme_rt_heap_reset"),
        "hcat_file wrapper should reset the heap after the scoped body"
    );
    let pump = ir
        .split("define internal i32 @heme_hcat_stream(")
        .nth(1)
        .unwrap()
        .split("\n}")
        .next()
        .unwrap();
    assert!(pump.contains("call i32 @heme.scoped.hcat_stream("));
    assert!(pump.contains("call void @heme_rt_heap_reset("));
    let chunk = ir
        .split("define internal i32 @heme.scoped.hcat_stream(")
        .nth(1).unwrap().split("\n}").next().unwrap();
    assert!(chunk.contains("@heme_io_read_some(") && chunk.contains("i32 524288)"));
    assert!(chunk.contains("@heme_io_stdout("));
    assert!(!chunk.contains("call noalias i8* @heme_rt_malloc"));
    assert!(!chunk.contains("@heme_rt_substring("));
}

#[test]
fn cli_apps_report_stdout_write_failures() {
    if !PathBuf::from("/dev/full").exists() {
        eprintln!("skipping /dev/full write-error test: /dev/full is unavailable");
        return;
    }

    let hcat = compile_app("hcat");
    let hwc = compile_app("hwc");
    let hgrep = compile_app("hgrep");

    for (backend, bin) in &hcat {
        let actual = run_cli_with_stdout_path(bin, &["-"], b"abc\n", "/dev/full");
        assert_eq!(
            actual,
            (1, b"hcat: write failed: errno 28\n".to_vec()),
            "hcat/{backend} did not report stdout write failure"
        );
    }
    let wc_path = temp_path("hwc-full-input");
    fs::write(&wc_path, b"alpha beta\n").unwrap();
    let wc_path_str = wc_path.to_string_lossy().to_string();
    for (backend, bin) in &hwc {
        let actual = run_cli_with_stdout_path(bin, &[], b"one two\n", "/dev/full");
        assert_eq!(
            actual,
            (1, b"hwc: write failed: errno 28\n".to_vec()),
            "hwc/{backend} did not report stdin stdout write failure"
        );

        let actual = run_cli_with_stdout_path(bin, &[&wc_path_str], b"", "/dev/full");
        assert_eq!(
            actual,
            (1, b"hwc: write failed: errno 28\n".to_vec()),
            "hwc/{backend} did not report per-file stdout write failure"
        );

        let actual = run_cli_with_stdout_path(bin, &[&wc_path_str, &wc_path_str], b"", "/dev/full");
        assert_eq!(
            actual,
            (
                1,
                b"hwc: write failed: errno 28\nhwc: write failed: errno 28\nhwc: write failed: errno 28\n".to_vec()
            ),
            "hwc/{backend} did not report per-file and total stdout write failures"
        );
    }
    let _ = fs::remove_file(&wc_path);
    for (backend, bin) in &hgrep {
        let actual = run_cli_with_stdout_path(bin, &["alpha", "-"], b"alpha\n", "/dev/full");
        assert_eq!(
            actual,
            (2, b"hgrep: -: errno 28\n".to_vec()),
            "hgrep/{backend} did not report stdout write failure"
        );
    }

    cleanup_bins(&hcat);
    cleanup_bins(&hwc);
    cleanup_bins(&hgrep);
}

#[test]
fn filesystem_tools_compile_and_validate_on_direct_native_and_llvm() {
    let hfd = compile_app("hfd");
    let hdu = compile_app("hdu");
    assert_tool_info("hfd", &hfd);
    assert_tool_info("hdu", &hdu);
    let root = temp_path("tree-root");
    fs::create_dir(&root).unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("a.rs"), vec![b'x'; 4096]).unwrap();
    fs::write(root.join("sub").join("b.txt"), b"hello").unwrap();
    fs::hard_link(root.join("a.rs"), root.join("alink.rs")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("a.rs", root.join("link")).unwrap();
    let root_str = root.to_string_lossy().to_string();

    for (backend, bin) in &hfd {
        let (code, stdout, stderr) = run_cli(bin, &["-H", "-I", "", &root_str], b"");
        assert_eq!(
            code,
            0,
            "hfd/{backend} stderr={:?}",
            String::from_utf8_lossy(&stderr)
        );
        let mut lines = stdout
            .split(|b| *b == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| String::from_utf8_lossy(line).into_owned())
            .collect::<Vec<_>>();
        lines.sort();
        let mut expected = vec![
            format!("{root_str}/a.rs"),
            format!("{root_str}/alink.rs"),
            format!("{root_str}/link"),
            format!("{root_str}/sub/"),
            format!("{root_str}/sub/b.txt"),
        ];
        expected.sort();
        assert_eq!(lines, expected, "hfd/{backend}");

        let (code, stdout, _) = run_cli(bin, &["-H", "-I", "-e", "rs", "", &root_str], b"");
        assert_eq!(code, 0);
        let mut lines = stdout
            .split(|b| *b == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| String::from_utf8_lossy(line).into_owned())
            .collect::<Vec<_>>();
        lines.sort();
        assert_eq!(
            lines,
            vec![format!("{root_str}/a.rs"), format!("{root_str}/alink.rs")],
            "hfd/{backend} extension filter"
        );
    }

    #[cfg(unix)]
    for (backend, bin) in &hdu {
        use std::os::unix::fs::MetadataExt;
        let root_blocks = fs::metadata(&root).unwrap().blocks();
        let file_blocks = fs::metadata(root.join("a.rs")).unwrap().blocks();
        let sub_blocks = fs::metadata(root.join("sub")).unwrap().blocks();
        // The tiny .txt file may share a sparse/zero block state depending on filesystem;
        // compare against GNU du for the complete tree instead of reconstructing filesystem heuristics.
        let du = Command::new("du")
            .args(["-sk", &root_str])
            .output()
            .expect("run du");
        assert!(du.status.success());
        let (code, stdout, stderr) = run_cli(bin, &["-s", "-k", &root_str], b"");
        assert_eq!(
            code,
            0,
            "hdu/{backend} stderr={:?}",
            String::from_utf8_lossy(&stderr)
        );
        assert_eq!(stdout, du.stdout, "hdu/{backend} total mismatch (blocks root={root_blocks} file={file_blocks} sub={sub_blocks})");
    }

    cleanup_bins(&hfd);
    cleanup_bins(&hdu);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn hawk_subset_compile_and_validate_on_direct_native_and_llvm() {
    let hawk = compile_app("hawk");
    assert_tool_info("hawk", &hawk);
    let input = temp_path("hawk-input");
    fs::write(&input, b"a,1,x\nb,2,y\nc,-3,z\nlast,4").unwrap();
    let input_str = input.to_string_lossy().to_string();
    for (backend, bin) in &hawk {
        let (code, stdout, stderr) = run_cli(
            bin,
            &["-F,", "{ s += $2 } END { print s }", &input_str],
            b"",
        );
        assert_eq!(
            (code, stdout, stderr),
            (0, b"4\n".to_vec(), b"".to_vec()),
            "hawk sum/{backend}"
        );
        let (code, stdout, stderr) = run_cli(bin, &["END { print NR }", &input_str], b"");
        assert_eq!(
            (code, stdout, stderr),
            (0, b"4\n".to_vec(), b"".to_vec()),
            "hawk count/{backend}"
        );
    }
    // These programs exercise the parser and interpreter independently
    // of the regular-file optimizer. The expected bytes use LC_ALL=C.
    let cases: &[(&str, &str, &str)] = &[
        (
            r#"BEGIN{print ($0==0),($1==0),($2<0),NF}
            {print ($2==0),($2<0),NF;$2=x;$4=3;NF=6;print ($2==0),($3==0),($6==0),NF}"#,
            "a,0\n\n",
            "0 0 1 0\n1 0 2\n1 0 0 6\n0 1 0\n1 0 0 6\n",
        ),
        (
            r#"function add(a,k,x, tmp) {tmp=a[k]+x;a[k]=tmp;return tmp}
            BEGIN{tmp="outer";OFS=":"}
            $1~/^b/ {add(total,$1,$2);n[$1]++}
            END{print total["blue"],n["blue"],tmp,NR}"#,
            "blue,+12.5\nblack,7\nred,10\nblue,-3e0",
            "9.5:2:outer:4\n",
        ),
        (
            r#"function fib(n){return n<2?n:fib(n-1)+fib(n-2)}
            BEGIN{print fib(9),sprintf("%08.3f/%#.4x",1.125,42)}"#,
            "",
            "34 0001.125/0x002a\n",
        ),
        (
            r#"NR==2,/^stop/ {print NR, $1} /stop/{print "end"}"#,
            "ignore\na,1\nb,2\nstop\nignore",
            "2 a\n3 b\n4 stop\nend\n",
        ),
        (
            r#"BEGIN{FS="[,:]+";RS=";+";OFS="|"} {print NF,$2,RT}"#,
            "a,:b;c::d;;;e,f",
            "2|b|;\n2|d|;;;\n2|f|\n",
        ),
        (
            r#"BEGIN{RS=""} {print NF,$1,$NF}"#,
            "\n\na,b\nc,d\n\n\nx,y\n",
            "4 a d\n2 x y\n",
        ),
        (
            r#"{print match($1,/[[:digit:]]+/),RSTART,RLENGTH
             print gsub(/a|ab+/,"<&>",$2), $0; sub(/^[^ ]+/,"X");print}"#,
            "x123z,abbaba\n",
            "2 2 3\n3 x123z <abb><ab><a>\nX <abb><ab><a>\n",
        ),
        (
            r#"BEGIN{x="abc";print gsub(/x*/,".",x),x
                    y="aaa";print gsub(/a*/,"!",y),y}"#,
            "",
            "4 .a.b.c.\n1 !\n",
        ),
        (
            r#"{n=split($1,a,/:/);for(i=1;i<=n;i++) t[a[i]]++}
            END{for(k in t){s+=t[k];delete t[k]}print s,length(t)}"#,
            "a:b,b\nb:c:d,3\n",
            "5 0\n",
        ),
        (
            r#"BEGIN{while((getline x)>0) {if(NR==2)continue;print NR,toupper(x)}}
            END{print NR,NF}"#,
            "one\ntwo\nthree",
            "1 ONE\n3 THREE\n3 0\n",
        ),
        (
            r#"NR==1 {FS=":"} {print NF,$2,$2+0,($2?1:0)}"#,
            "a,012\nb:0\n",
            "2 012 12 1\n2 0 0 0\n",
        ),
        (
            r#"BEGIN{print 2^3^2,-2^2,int(-2.5),-7%2
                  printf "%.0f %.0f %.2f %.2f %.3g %.2e\n",2.5,3.5,1.125,1.375,0.009999,1.234e12
                  print 1e22, sprintf("%u",-1)}"#,
            "",
            "512 -4 -2 -1\n2 4 1.12 1.38 0.01 1.23e+12\n10000000000000000000000 18446744073709551615\n",
        ),
        (
            r#"BEGIN{print 1||1/0,0&&1/0;print (0?1/0:7)}"#,
            "",
            "1 0\n7\n",
        ),
        (
            r#"{if (NR==1) next; $3=9;print NF,$0;NF=1;print NF,$0}"#,
            "a,1\nb,2\n",
            "3 b 2 9\n1 b\n",
        ),
    ];
    let large = temp_path("hawk-shards");
    let fraction = temp_path("hawk-fraction");
    let source = temp_path("hawk-program");
    let redirect = temp_path("hawk-redirect");
    // Exceed the parallel threshold and cross a shard boundary inside
    // a record. Verify the last input line even without a trailing LF.
    let mut data = b"item,2,X\nitem,-1,Y\n".repeat(245_000);
    data.extend_from_slice(b"last,7,Z");
    fs::write(&large, &data).unwrap();
    fs::write(&fraction, b"x,1\nx,2\n".repeat(1_000)).unwrap();
    fs::write(
        &source,
        r#"BEGIN{print initial > path;close(path);
        getline x < path; print x;close(path);exit 7} END{print "finished"}"#,
    )
    .unwrap();
    for (backend, bin) in &hawk {
        for &(program, data, expected) in cases {
            let (code, out, err) = run_cli(bin, &["-F,", program], data.as_bytes());
            assert_eq!(
                (code, out, err),
                (0, expected.as_bytes().to_vec(), vec![]),
                "hawk/{backend} {program}"
            );
        }
        let file = large.to_str().unwrap();
        // An earlier record separator must win over a later field
        // separator in the same word. A digit separator ends the number
        // even when four ASCII digits would otherwise decode together.
        let packed = temp_path("hawk-packed");
        for (field, record, data, expected) in [
            ("-F,", r"RS=\n", "x,1234\nlongprefix,-0012\nmissing\n,0005\n", "314112\n"),
            ("-F2", r"RS=\n", "longprefix21234,tail\n", "256\n"),
            ("-F,", "RS=2", "longprefix,12342unused2", "256\n"),
        ] {
            fs::write(&packed, data.repeat(256)).unwrap();
            let args = [field, "-v", record, "{s+=$2}END{print s}", packed.to_str().unwrap()];
            assert_eq!(
                run_cli(bin, &args, b""),
                (0, expected.as_bytes().to_vec(), vec![]),
                "hawk/{backend} {field} {record}"
            );
        }
        fs::remove_file(packed).unwrap();
        for workers in ["1", "4"] {
            let p = r#"BEGIN{s=1}{s=$2+s; ++n; v-=3} END{print n,s,v,NR,FNR,NF,$0,length(RT)}"#;
            let got = run_cli(bin, &["-j", workers, "-F,", p, file], b"");
            assert_eq!(
                got,
                (
                    0,
                    b"490001 245008 -1470003 490001 490001 3 last,7,Z 0\n".to_vec(),
                    vec![]
                ),
                "hawk/{backend} {workers} workers"
            );
        }
        let got = run_cli(
            bin,
            &[
                "-F,",
                "{s+=$2} END{print NR,FNR,s,NF,$2}",
                file,
                "s=9",
                &input_str,
            ],
            b"",
        );
        assert_eq!(
            got,
            (0, b"490005 4 13 2 4\n".to_vec(), vec![]),
            "hawk/{backend} files"
        );
        for (program, expected) in [
            ("BEGIN{s=0.5}{s+=$2}END{print s}", "3000.5\n"),
            ("BEGIN{s=2^53}{s+=$2}END{print s}", "9007199254744990\n"),
            ("{s+=$2; a+=s}END{print a}", "3001000\n"),
        ] {
            let got = run_cli(bin, &["-F,", program, fraction.to_str().unwrap()], b"");
            assert_eq!(
                got,
                (0, expected.as_bytes().to_vec(), vec![]),
                "hawk/{backend} {program}"
            );
        }
        let got = run_cli(
            bin,
            &[
                "-v",
                "initial=ready",
                "-v",
                &format!("path={}", redirect.display()),
                "-f",
                source.to_str().unwrap(),
            ],
            b"",
        );
        assert_eq!(
            got,
            (7, b"ready\nfinished\n".to_vec(), vec![]),
            "hawk/{backend} -f"
        );
        for program in [
            "BEGIN junk",
            "END{print 1}END",
            "{s+=$2",
            "BEGIN{break}",
            "BEGIN{print missing()}",
            "BEGIN{printf \"%s\"}",
            "BEGIN{print 1/0}",
        ] {
            let (code, out, err) = run_cli(bin, &[program], b"");
            assert_eq!(code, 2, "hawk/{backend} {program}");
            assert!(
                out.is_empty() && err.starts_with(b"hawk:"),
                "hawk/{backend} {err:?}"
            );
        }
    }
    for path in [large, fraction, source, redirect] {
        fs::remove_file(path).unwrap();
    }
    cleanup_bins(&hawk);
    let _ = fs::remove_file(&input);
}

#[test]
fn hjq_subset_compile_and_validate_on_direct_native_and_llvm() {
    let hjq = compile_app("hjq");
    assert_tool_info("hjq", &hjq);
    let input = temp_path("hjq-input");
    fs::write(
        &input,
        br#"{"id":1,"user":{"id":7},"path":"/a","status":500,"ms":3}
{"id":2,"user":{"id":8},"path":"/b","status":200,"ms":4}
{"id":3,"user":{"id":9},"path":"/c","status":404,"ms":5}
"#,
    )
    .unwrap();
    let input_str = input.to_string_lossy().to_string();
    let query = "select(.status >= 400) | {id: .user.id, path, ms}";
    for (backend, bin) in &hjq {
        let (code, stdout, stderr) = run_cli(bin, &["-c", query, &input_str], b"");
        assert_eq!(
            (code, stdout, stderr),
            (
                0,
                b"{\"id\":7,\"path\":\"/a\",\"ms\":3}\n{\"id\":9,\"path\":\"/c\",\"ms\":5}\n"
                    .to_vec(),
                b"".to_vec()
            ),
            "hjq select-project/{backend}"
        );

        let cases: &[(&[&str], &str, &str)] = &[
            (
                &["."],
                "{\"z\":1,\"a\":[true,null]}",
                "{\n  \"z\": 1,\n  \"a\": [\n    true,\n    null\n  ]\n}\n",
            ),
            (
                &["-acS", "."],
                r#"{"z":1,"\u007a":2,"s":"☃\ud83d\ude00\u0000"}"#,
                "{\"s\":\"\\u2603\\ud83d\\ude00\\u0000\",\"z\":2}\n",
            ),
            (
                &["-c", "."],
                "[1e-7,1e-6,1.00,-0,9007199254740993,0.00000000123]",
                "[1E-7,0.000001,1.00,-0,9007199254740993,1.23E-9]\n",
            ),
            (
                &["-c", "unique"],
                "[9007199254740993,9007199254740992,0.01,1e-2]",
                "[0.01,9007199254740992,9007199254740993]\n",
            ),
            (&["-se", "length"], "", "0\n"),
            (
                &["-s", "map(. , .) | length"],
                "false {} null [2,3] 1",
                "10\n",
            ),
            (
                &["-s", "[.[] | select(.ok)] | length"],
                "{\"ok\":1} {} {\"ok\":false}",
                "1\n",
            ),
            (
                &["-se", "length", &input_str, "-", &input_str],
                "true\n[1,2]\n",
                "8\n",
            ),
            (
                &["-sr", "map(.id) | add"],
                "{\"id\": 2} {\"id\": 4}\n{\"id\":\n 5}",
                "11\n",
            ),
            (
                &[
                    "-nc",
                    "--arg",
                    "s",
                    "hey",
                    "--argjson",
                    "n",
                    "[3,5]",
                    "{$s, total:($n|add)}",
                ],
                "",
                "{\"s\":\"hey\",\"total\":8}\n",
            ),
            (
                &["-Rc", "split(\",\")"],
                "x,,y\nz",
                "[\"x\",\"\",\"y\"]\n[\"z\"]\n",
            ),
            (
                &["-r", ".[] | .s? // \"?\""],
                "[{}, {\"s\":\"yes\"}, 1]",
                "?\nyes\n?\n",
            ),
            (
                &["-c", "[.[] | .s?]"],
                "[{}, {\"s\":false}, 0]",
                "[null,false]\n",
            ),
            (
                &["-c", ".[] | .[1:-1]"],
                "[[0,1,2,3],\"a🐝x\"]",
                "[1,2]\n\"🐝\"\n",
            ),
            (
                &[
                    "-c",
                    "map(select(.k >= 1)) | sort_by(.k,.v) | group_by(.k) | map(map(.v))",
                ],
                r#"[{"k":2,"v":8},{"k":1,"v":5},{"k":2,"v":7}]"#,
                "[[5],[7,8]]\n",
            ),
            (
                &["-c", "unique_by(.k) | map(.v)"],
                r#"[{"k":1,"v":8},{"k":0,"v":2},{"k":1,"v":1}]"#,
                "[2,8]\n",
            ),
            (
                &[
                    "-c",
                    ". as $old | .a[] += 2 | .b |= empty | .c[1] = 3 | [$old,.]",
                ],
                r#"{"a":[0,1],"b":true}"#,
                "[{\"a\":[0,1],\"b\":true},{\"a\":[2,3],\"c\":[null,3]}]\n",
            ),
            (
                &["-c", "( .[] | select(.%2==0) ) |= empty"],
                "[0,1,2,3,4,5]",
                "[1,3,5]\n",
            ),
            (&["-nc", "reduce range(1;6) as $x (1; .*$x)"], "", "120\n"),
            (
                &[
                    "-c",
                    "map(if type==\"string\" then ascii_downcase else . end)",
                ],
                "[\"AbC\",true,\"EÉ\"]",
                "[\"abc\",true,\"eÉ\"]\n",
            ),
            (
                &["-c", "[.[] | select(test(\"^ab[0-9]+$\"; \"i\"))]"],
                "[\"Ab2\",\"ab\",\"Ab34\"]",
                "[\"Ab2\",\"Ab34\"]\n",
            ),
            (
                &["-c", "[.a, .b] | @tsv"],
                r#"{"a":"\u0000","b":"\t"}"#,
                "\"\\\\0\\t\\\\t\"\n",
            ),
        ];
        for (args, data, want) in cases {
            let (code, out, err) = run_cli(bin, args, data.as_bytes());
            assert_eq!(
                (code, out, err),
                (0, want.as_bytes().to_vec(), vec![]),
                "hjq/{backend} {args:?}"
            );
        }
        for (args, data, want) in [
            (&["-ne", "false"][..], "", 1),
            (&["-ne", "empty"][..], "", 4),
            (&["-n", "--argjson", "bad", "{", "."][..], "", 2),
            (&["map("][..], "", 3),
            (&[".foo"][..], "42", 5),
            (&["."][..], "[0,]", 5),
            (&["."][..], "01", 5),
            (&["."][..], r#""\ud800""#, 5),
        ] {
            let (code, _, err) = run_cli(bin, args, data.as_bytes());
            assert_eq!(code, want, "hjq/{backend} {args:?} on {data}");
            assert_eq!(err.is_empty(), args.contains(&"-ne"));
        }

        // A pipe may have a nonzero size smaller than the complete input.
        let bytes = b"lines\tand\0more\n".repeat(12_000);
        assert_eq!(run_cli(bin, &["-Rsj", "."], &bytes), (0, bytes, vec![]));
        let mut large = vec![b' '; 65535];
        large.extend_from_slice(b"{\"x\":\"");
        large.extend(std::iter::repeat_n(b'x', 65526));
        large.extend_from_slice(b"\\u2603\"}\n{\"x\":[]}");
        assert_eq!(
            run_cli(bin, &[".x|length"], &large),
            (0, b"65527\n0\n".to_vec(), vec![])
        );

        // Span multiple worker pieces. The fallback case must not duplicate
        // accepted records or skip a duplicate key, malformed suffix or
        // an invalid value in a field absent from the projection.
        let bulk = temp_path("hjq-workers");
        let path = bulk.to_str().unwrap();
        let mut data = Vec::new();
        for i in 0..4 {
            data.extend_from_slice(format!("{{\"m\":1,\"nested\":{{\"x\":{i}}}}}\n").as_bytes());
            data.extend_from_slice(
                &b"{\"m\":0,\"junk\":[false,null,1.2e3,{},[2]]}\n".repeat(8_000),
            );
        }
        let select = "select(.m > 0) | {x: .nested.x}";
        let first = b"{\"x\":0}\n{\"x\":1}\n{\"x\":2}\n{\"x\":3}\n";
        for (extra, output, code) in [
            ("", "", 0),
            (
                r#"{"m":1,"nested":{"x":2},"nested":{}}"#,
                "{\"x\":null}\n",
                0,
            ),
            (
                r#"{"m":0,"\u006d":1,"nested":{"x":"\u2603"}}"#,
                "{\"x\":\"☃\"}\n",
                0,
            ),
            // "nested" and "neatly" share the first two bytes. A cache
            // hit must check every byte, the parent, the quote and colon.
            (
                r#"{"m":1,"neatly":{"x":7},"nested":{"m":0,"x":9},"more":0}"#,
                "{\"x\":9}\n",
                0,
            ),
            (
                r#"{"m" : 1, "nested" : {"x" : 12}, "suffix": 1.25e2}"#,
                "{\"x\":12}\n",
                0,
            ),
            (r#"{"m" 1,"nested":{"x":7}}"#, "", 5),
            (r#"{"m":0,"ignored":12e+}"#, "", 5),
            (r#"{"m":0,"ignored":[1,]}"#, "", 5),
        ] {
            fs::write(&bulk, [&data[..], extra.as_bytes()].concat()).unwrap();
            for jobs in ["1", "4"] {
                let (status, out, err) = run_cli(bin, &["--jobs", jobs, "-c", select, path], &[]);
                assert_eq!(status, code, "hjq/{backend} {extra} jobs={jobs}");
                assert_eq!(err.is_empty(), code == 0);
                assert_eq!(out, [first.as_slice(), output.as_bytes()].concat());
                let (status, out, err) = run_cli(
                    bin,
                    &["--jobs", jobs, "-se", "map(select(.m > 0)) | length", path],
                    &[],
                );
                assert_eq!(status, code, "hjq slurp/{backend} {extra} jobs={jobs}");
                assert_eq!(err.is_empty(), code == 0);
                let expected = if code != 0 {
                    ""
                } else if extra.is_empty() {
                    "4\n"
                } else {
                    "5\n"
                };
                assert_eq!(out, expected.as_bytes());
            }
        }
        fs::remove_file(bulk).unwrap();
    }
    cleanup_bins(&hjq);
    let _ = fs::remove_file(&input);
}

fn hfd_paths(bin: &std::path::Path, cwd: &std::path::Path, args: &[&str]) -> Vec<String> {
    let output = Command::new(bin)
        .current_dir(cwd)
        .args(["-0", "--strip-cwd-prefix"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "hfd {args:?}: {output:?}");
    assert_eq!(output.stderr, b"", "hfd {args:?}");
    let mut data = output.stdout;
    if data.is_empty() {
        return Vec::new();
    }
    assert_eq!(data.pop(), Some(0), "missing NUL terminator");
    let mut paths: Vec<_> = data
        .split(|&byte| byte == 0)
        .map(|bytes| String::from_utf8(bytes.to_vec()).unwrap())
        .collect();
    paths.sort();
    paths
}

#[test]
fn hfd_ignore_precedence_pruning_parent_paths_and_options() {
    let bins = compile_app("hfd");
    let root = temp_path("ignore");
    fs::create_dir_all(root.join(".git/info")).unwrap();
    let files = [
        "keep.tmp",
        "drop.tmp",
        "local",
        "vcs",
        "a.o",
        "z.o",
        "from-git",
        "extra",
        "back",
        "!literal",
        "#literal",
        ".show",
        ".hidden",
        "cache/a",
        "pruned/yes",
        "space ",
        "trim",
        "sub/child",
        "sub/b.tmp",
        "sub/c.tmp",
        "sub/keep.tmp",
        "sub/d.o",
        "sub/e.o",
        "sub/p1a.log",
        "sub/p3a.log",
        "sub/sub/p1a.log",
        "sub/cache/a",
        "sub/junk/data/x",
        "sub/junk/file",
        "sub/pruned",
        "outside/new\nline",
    ];
    for name in files {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"").unwrap();
    }
    for (file, text) in [
        (
            ".fdignore",
            "# top\r\n\n*.tmp\n!keep.tmp\n!local\n!.show\n/cache/\nsub/p[12]?.log\n**/junk/**\n\\!literal\n\\#literal\npruned/\n!pruned/yes\ntrim   \nspace\\ \n",
        ),
        ("sub/.fdignore", "!b.tmp\nkeep.tmp\n/child"),
        (".ignore", "local\n!a.o\nkeep.tmp\nfrom-git\n"),
        ("sub/.ignore", "!child\n!d.o\n!c.tmp\n"),
        (".gitignore", "vcs\n*.o\n!from-git\n!back\n"),
        (".git/info/exclude", "!vcs\nextra\nback\n"),
        ("sub/.gitignore", "!e.o\n"),
    ] {
        fs::write(root.join(file), text).unwrap();
    }

    let expected = [
        ".show",
        "a.o",
        "back",
        "keep.tmp",
        "local",
        "outside/",
        "outside/new\nline",
        "sub/",
        "sub/b.tmp",
        "sub/cache/",
        "sub/cache/a",
        "sub/d.o",
        "sub/e.o",
        "sub/junk/",
        "sub/p3a.log",
        "sub/pruned",
        "sub/sub/",
        "sub/sub/p1a.log",
    ];
    for (backend, bin) in &bins {
        for jobs in ["1", "2", "8"] {
            assert_eq!(hfd_paths(bin, &root, &["-j", jobs]), expected, "{backend}");
        }
        let mut no_vcs = expected.to_vec();
        no_vcs.extend(["extra", "vcs", "z.o"]);
        no_vcs.sort();
        assert_eq!(hfd_paths(bin, &root, &["--no-ignore-vcs"]), no_vcs);
        let mut visible: Vec<_> = files
            .iter()
            .copied()
            .filter(|p| !p.starts_with('.'))
            .collect();
        visible.sort();
        for flag in ["-I", "--no-ignore"] {
            assert_eq!(hfd_paths(bin, &root, &[flag, "-t", "f"]), visible);
        }
        for flag in ["-u", "--unrestricted"] {
            assert_eq!(
                hfd_paths(bin, &root, &[flag]),
                hfd_paths(bin, &root, &["-H", "-I"])
            );
        }
        let sub = &expected[8..];
        assert_eq!(hfd_paths(bin, &root, &["", "sub"]), sub);
        let relative: Vec<_> = sub.iter().map(|s| &s[4..]).collect();
        assert_eq!(hfd_paths(bin, &root.join("sub"), &[]), relative);
        assert_eq!(
            hfd_paths(bin, &root, &["-t", "f", "", "sub/cache", "outside"]),
            ["outside/new\nline", "sub/cache/a"]
        );
    }

    // Nested repository markers reset only the Git rules. A rules file
    // alongside many unrelated dotfiles must affect the whole directory,
    // independently of enumeration order and how the kernel batches it.
    fs::create_dir_all(root.join("nested/.git/info")).unwrap();
    fs::write(root.join("nested/.git/info/exclude"), "omit-local\n").unwrap();
    fs::write(root.join("nested/.gitignore"), "omit-vcs\n").unwrap();
    fs::write(root.join("nested/.FdIgnore"), "case-check\n").unwrap();
    for name in [
        "vcs",
        "omit-vcs",
        "omit-local",
        "case-check",
        "keep.tmp",
        "lost.tmp",
    ] {
        fs::write(root.join("nested").join(name), b"").unwrap();
    }
    let mut nested = vec!["nested/keep.tmp", "nested/vcs"];
    // Probe the test volume itself. Macs can also use case-sensitive APFS.
    if !root.join("nested/.fdignore").exists() {
        nested.insert(0, "nested/case-check");
    }
    fs::create_dir(root.join("wide")).unwrap();
    for i in 0..96 {
        fs::write(root.join(format!("wide/.{i:02}-{}", "x".repeat(96))), b"").unwrap();
    }
    fs::write(root.join("wide/first"), b"").unwrap();
    fs::write(root.join("wide/.ignore"), "first\nlast\n").unwrap();
    fs::write(root.join("wide/last"), b"").unwrap();
    fs::write(root.join("wide/visible"), b"").unwrap();
    for (_, bin) in &bins {
        for workers in ["-j1", "-j4"] {
            assert_eq!(
                hfd_paths(bin, &root, &[workers, "-tf", "-p", "/nested/"]),
                nested
            );
            assert_eq!(
                hfd_paths(bin, &root, &[workers, "-tf", "-p", "/wide/"]),
                ["wide/visible"]
            );
        }
    }
    fs::remove_dir_all(root.join("nested")).unwrap();
    fs::remove_dir_all(root.join("wide")).unwrap();
    fs::remove_dir_all(root.join(".git")).unwrap();
    for (_, bin) in &bins {
        assert!(hfd_paths(bin, &root, &[]).contains(&"vcs".to_string()));
    }
    fs::write(root.join(".fdignore"), "x\n".repeat(8192) + "vcs\n").unwrap();
    for (_, bin) in &bins {
        assert!(hfd_paths(bin, &root, &["vcs"]).is_empty());
    }
    fs::write(root.join(".fdignore"), vec![b'x'; 1_048_577]).unwrap();
    for (_, bin) in &bins {
        let out = Command::new(bin).current_dir(&root).output().unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&out.stderr).contains(".fdignore: errno 27"));
        assert_eq!(hfd_paths(bin, &root, &["-I", "vcs"]), ["vcs"]);
    }
    cleanup_bins(&bins);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn hfd_parallel_pipe_preserves_complete_records() {
    let bins = compile_app("hfd");
    let root = temp_path("pipe-records");
    let mut expected = Vec::new();
    for i in 0..16 {
        let dir = format!("{i:02}-{}", "x".repeat(160));
        fs::create_dir_all(root.join(&dir)).unwrap();
        for j in 0..192 {
            let name = format!("{dir}/{j:03}-{}", "y".repeat(180));
            fs::write(root.join(&name), b"").unwrap();
            expected.push(name);
        }
    }
    for (_, bin) in &bins {
        assert_eq!(
            hfd_paths(bin, &root, &["-I", "-t", "f", "-j", "8"]),
            expected
        );
    }
    cleanup_bins(&bins);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn byte_regex_ranges_repetition_and_reused_queues() {
    for name in ["rxtest", "rxci"] {
        let bins = compile_app(name);
        assert_case(&bins, name, &[], b"", (0, vec![], vec![]));
        cleanup_bins(&bins);
    }
}

#[test]
fn hfd_regex_filters_paths_options_and_errors() {
    let bins = compile_app("hfd");
    let root = temp_path("hfd-patterns");
    for file in [
        "a/lib42.rs",
        "a/CORE7.RS",
        "b/test.log",
        "c/node12.rs",
        "d/-name",
        "-flag",
    ] {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"").unwrap();
    }
    for (backend, bin) in &bins {
        let files = |args: &[&str]| hfd_paths(bin, &root, args);
        assert_eq!(
            files(&["-HIi", r"^(?:lib|core)\d{1,2}\.rs$"]),
            ["a/CORE7.RS", "a/lib42.rs"]
        );
        assert_eq!(
            files(&["-Is", r"\D\d{2}\.rs$"]),
            ["a/lib42.rs", "c/node12.rs"]
        );
        assert_eq!(files(&["-Ij1", "-g", "*[a-z]7.rs"]), ["a/CORE7.RS"]);
        assert_eq!(files(&["-Igp", "**/a/*.rs"]), ["a/CORE7.RS", "a/lib42.rs"]);
        assert_eq!(
            files(&["-I", "-e.rs", "--extension=log", "", "a", "b", "c", "d"]),
            ["a/CORE7.RS", "a/lib42.rs", "b/test.log", "c/node12.rs"]
        );
        assert_eq!(files(&["-I", "--", "-flag"]), ["./-flag"]);
        assert_eq!(files(&["-i", "-s", "core"]), Vec::<String>::new());
        let default_nul = Command::new(bin)
            .current_dir(&root)
            .args(["-0I", "lib42"])
            .output()
            .unwrap();
        assert_eq!(default_nul.stdout, b"./a/lib42.rs\0", "{backend}");
        for pattern in [
            r"a{2,1}",
            "a{",
            "(?=x)",
            "(?<=x)",
            r"(x)\1",
            r"x\",
            r"\q",
            "[z-a]",
            "a{10001}",
            "(ab{4000}){4000}",
            "((?:){1000}){1000}",
            "*x",
            "[[a]",
        ] {
            let out = Command::new(bin)
                .current_dir(&root)
                .arg(pattern)
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(2), "{backend} {pattern}");
            assert!(out.stdout.is_empty());
            assert_eq!(
                out.stderr,
                b"hfd: invalid or unsupported regular expression\n"
            );
        }
        for invalid in [
            "-d99999999999",
            "-j0",
            "--min-depth=4oops",
            "--exact-depth=-1",
        ] {
            let out = Command::new(bin)
                .current_dir(&root)
                .arg(invalid)
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(2));
            assert!(out.stdout.is_empty());
        }
    }
    cleanup_bins(&bins);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn hgrep_byte_patterns_stream_boundaries_and_recursive_work_distribution() {
    let bins = compile_app("hgrep");
    for (args, input, expected) in [
        (
            &["-Ei", r"^(cat|dog)[0-9]{2}$"][..],
            &b"cat2\nDOG42\nCat11\n"[..],
            &b"DOG42\nCat11\n"[..],
        ),
        (&["-F", "a.b"], b"acb\na.b\n", b"a.b\n"),
        (&["-E", r"^\x00\w+$"], b"zero\0\n\0name\n", b"\0name\n"),
        (&["-Ec", "^$"], b"\nabc\n\n\n", b"3\n"),
        (&["-E", r"\babc\b"], b"abcx\nxx abc#\nxabc\n", b"xx abc#\n"),
        (&["-i", "--", "-a"], b"0-Ab\n", b"0-Ab\n"),
    ] {
        assert_case(&bins, "hgrep", args, input, (0, expected.to_vec(), vec![]));
    }
    for bad in ["(", "[z-a]", "(?=x)", r"(ab)\1", "a{9,4}"] {
        assert_case(
            &bins,
            "hgrep",
            &["-E", bad],
            b"",
            (
                2,
                vec![],
                b"hgrep: invalid or unsupported regular expression\n".to_vec(),
            ),
        );
    }
    let first = format!("{}abcdef", "x".repeat(65_534));
    let last = format!("{}ABCDEF", "y".repeat(65_536 * 5 + 123));
    let input = format!("{first}\nshort\n{last}");
    // Exercise each candidate lane, all three pairs of required offsets,
    // and fallback when even one alternative cannot use the filter.
    for (pattern, hits) in [
        (
            "a.c|d.e|g.h|i.j|k.l|m.n",
            &["a0c", "D1e", "g2h", "i3J", "k4l", "M5N"][..],
        ),
        ("init|sys|[0123]xx", &["init", "SYS", "2xX"]),
        ("ab.|cd.|ef.", &["AB0", "cd1", "eF2"]),
        ("ab|cd|ef|gh|ij|kl|mn", &["ab", "CD", "kl", "Mn"]),
        ("ab|cd|e", &["ab", "cD", "e"]),
    ] {
        let mut records = String::new();
        let mut selected = String::new();
        for lane in 0..8 {
            for hit in hits {
                records.push_str("_________\n");
                let line = format!("{}{hit}____\n", "_".repeat(24 + lane));
                records.push_str(&line);
                selected.push_str(&line);
            }
        }
        assert_case(
            &bins,
            "hgrep",
            &["-Ei", pattern],
            records.as_bytes(),
            (0, selected.into_bytes(), vec![]),
        );
    }
    // Dense matches suspend the prefilter temporarily. Crossing 16 KiB and
    // resuming it must preserve both the count and original line numbers.
    let mixed = format!(
        "{}{}\n_____BEe\n{}\nFox",
        "cat\n".repeat(40),
        "_".repeat(17_000),
        "_".repeat(96)
    );
    let choices = "cat|dog|bat|abc|bee|fox";
    assert_case(
        &bins,
        "hgrep",
        &["-Eic", choices],
        mixed.as_bytes(),
        (0, b"42\n".to_vec(), vec![]),
    );
    assert_case(
        &bins,
        "hgrep",
        &["-Einv", choices],
        mixed.as_bytes(),
        (
            0,
            format!("41:{}\n43:{}\n", "_".repeat(17_000), "_".repeat(96)).into_bytes(),
            vec![],
        ),
    );
    assert_case(
        &bins,
        "hgrep",
        &["-Eic", "a.c|xyz"],
        input.as_bytes(),
        (0, b"2\n".to_vec(), vec![]),
    );
    assert_case(
        &bins,
        "hgrep",
        &["-nEiv", "abc|def"],
        input.as_bytes(),
        (0, b"2:short\n".to_vec(), vec![]),
    );
    // OR with 0x20 maps '[' to '{' and ']' to '}'. The exact verifier
    // must reject both false positives, including at the end of a word.
    let mut lanes = String::new();
    for width in 0..32 {
        lanes.push_str(&format!("{}{{ab}}[aB]\n{{ab}}\n", "x".repeat(width)));
    }
    assert_case(
        &bins,
        "hgrep",
        &["-Fic", "[Ab]"],
        lanes.as_bytes(),
        (0, b"32\n".to_vec(), vec![]),
    );
    assert_case(
        &bins,
        "hgrep",
        &["-nHv0i", "abc"],
        input.as_bytes(),
        (0, b"<stdin>\x002:short\n".to_vec(), vec![]),
    );
    let long = format!("{}end\n\nabc\n", "filler\n".repeat(60_000));
    assert_case(
        &bins,
        "hgrep",
        &["-nEx", "end|abc"],
        long.as_bytes(),
        (0, b"60001:end\n60003:abc\n".to_vec(), vec![]),
    );
    assert_case(
        &bins,
        "hgrep",
        &["--invert-match", "--line-regexp", "--line-number", "a"],
        b"aa\na\n\na",
        (0, b"1:aa\n3:\n".to_vec(), vec![]),
    );
    for (backend, bin) in &bins {
        let (code, stdout, stderr) = run_cli(bin, &["-Ei", "abc[d-f]{3}$"], input.as_bytes());
        assert_eq!((code, stderr), (0, vec![]), "{backend}");
        assert!(
            stdout == format!("{first}\n{last}\n").as_bytes(),
            "{backend}"
        );
    }

    // One line crosses two complete worker partitions. Preserve output
    // order and numbering even when those workers have no lines to emit.
    let large = temp_path("hgrep-partitions");
    let file = large.to_str().unwrap();
    let mut bytes = b"hit\n\n".to_vec();
    bytes.resize(6_500_000, b'x');
    bytes.extend_from_slice(b"\nhit\n");
    bytes.resize(8_388_611, b'y');
    bytes.extend_from_slice(b"\nhit");
    fs::write(&large, &bytes).unwrap();
    for threads in ["-j1", "-j4"] {
        for (flags, expected) in [
            ("-n", b"1:hit\n4:hit\n6:hit\n".as_slice()),
            ("-c", b"3\n"),
            ("-F", b"hit\nhit\nhit\n"),
        ] {
            assert_case(
                &bins, "hgrep", &[threads, flags, "hit", file], b"",
                (0, expected.to_vec(), vec![]),
            );
        }
    }
    assert_case(
        &bins, "hgrep", &["-j4", "-l", "hit", file], b"",
        (0, format!("{file}\n").into_bytes(), vec![]),
    );
    assert_case(
        &bins, "hgrep", &["-j4", "-lx", "hi", file], b"",
        (1, vec![], vec![]),
    );
    assert_eq!(fs::read(&large).unwrap(), bytes);
    fs::remove_file(large).unwrap();

    let root = temp_path("hgrep-tree");
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    let entry = repo.join("top");
    fs::write(&entry, "signal1\n").unwrap();
    fs::write(repo.join(".hidden"), "signal2\n").unwrap();
    let mut paths = vec![entry.display().to_string()];
    for i in 0..48 {
        let sub = repo.join(format!("sub-{i}"));
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join(".cargo-ok"), b"").unwrap();
        fs::write(sub.join(".rgignore"), "omitted\n").unwrap();
        fs::write(sub.join("omitted"), "signal2\n").unwrap();
        let path = sub.join("child");
        fs::write(&path, "no\nsignal2\n").unwrap();
        paths.push(path.display().to_string());
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&repo, repo.join("loop")).unwrap();
    paths.sort();
    let root_arg = root.to_str().unwrap();
    for (backend, bin) in &bins {
        for args in [
            &["--files", root_arg][..],
            &["-El", "^signal[12]$", root_arg],
        ] {
            let (code, stdout, stderr) = run_cli(bin, args, b"");
            assert_eq!((code, stderr), (0, vec![]), "{backend} {args:?}");
            let text = String::from_utf8(stdout).unwrap();
            let mut actual = text.lines().collect::<Vec<_>>();
            actual.sort();
            assert_eq!(actual, paths, "{backend}");
        }
    }
    assert_case(
        &bins,
        "hgrep",
        &["--files", entry.to_str().unwrap()],
        b"",
        (0, format!("{}\n", entry.display()).into_bytes(), vec![]),
    );
    assert_case(
        &bins,
        "hgrep",
        &["never", root_arg],
        b"",
        (1, vec![], vec![]),
    );
    fs::write(repo.join("binary"), b"\0signal3\n").unwrap();
    fs::write(repo.join(".ignore"), "sub-*/\ntop\n").unwrap();
    fs::write(repo.join(".rgignore"), "!top\n").unwrap();
    fs::write(repo.join(".fdignore"), "top\n").unwrap();
    for workers in ["1", "4"] {
        assert_case(
            &bins,
            "hgrep",
            &["-j", workers, "-l", "signal", root_arg],
            b"",
            (0, format!("{}\n", entry.display()).into_bytes(), vec![]),
        );
        assert_case(
            &bins,
            "hgrep",
            &["-j", workers, "-al", "signal3", root_arg],
            b"",
            (
                0,
                format!("{}/binary\n", repo.display()).into_bytes(),
                vec![],
            ),
        );
    }
    assert_case(
        &bins,
        "hgrep",
        &["-l", "signal3", root_arg],
        b"",
        (1, vec![], vec![]),
    );
    assert_case(
        &bins,
        "hgrep",
        &["-l", "signal3", repo.join("binary").to_str().unwrap()],
        b"",
        (
            0,
            format!("{}/binary\n", repo.display()).into_bytes(),
            vec![],
        ),
    );
    assert_case(
        &bins,
        "hgrep",
        &["--hidden", "-l", "signal2", root_arg],
        b"",
        (
            0,
            format!("{}/.hidden\n", repo.display()).into_bytes(),
            vec![],
        ),
    );
    for (backend, bin) in &bins {
        let (code, stdout, stderr) = run_cli(bin, &["--no-ignore", "-l", "signal2", root_arg], b"");
        assert_eq!((code, stderr), (0, vec![]), "{backend}");
        let mut expected = Vec::new();
        for i in 0..48 {
            for file in ["child", "omitted"] {
                expected.push(repo.join(format!("sub-{i}/{file}")).display().to_string());
            }
        }
        expected.sort();
        let listing = String::from_utf8(stdout).unwrap();
        let mut actual: Vec<_> = listing.lines().collect();
        actual.sort();
        assert_eq!(actual, expected, "{backend}");
    }
    fs::remove_dir_all(root).unwrap();
    cleanup_bins(&bins);
}

#[test]
fn hfd_combines_empty_and_executable_constraints_with_types() {
    use std::os::unix::fs::PermissionsExt;
    let bins = compile_app("hfd");
    let root = temp_path("hfd-types");
    fs::create_dir_all(root.join("emptydir")).unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("empty"), b"").unwrap();
    fs::write(root.join("exe"), b"x").unwrap();
    fs::write(root.join("sub/emptyexe"), b"").unwrap();
    fs::write(root.join("regular"), b"x").unwrap();
    for file in ["exe", "sub/emptyexe"] {
        fs::set_permissions(root.join(file), fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::os::unix::fs::symlink("regular", root.join("link")).unwrap();
    for (backend, bin) in &bins {
        for (flags, expected) in [
            (&["-te", "-td"][..], &["emptydir/"][..]),
            (&["-te", "-tf"], &["empty", "sub/emptyexe"]),
            (&["-te", "-tx"], &["sub/emptyexe"]),
            (&["-tx", "-tf"], &["exe", "sub/emptyexe"]),
            (&["-te", "-tl"], &["empty", "emptydir/", "sub/emptyexe"]),
            (
                &["-tx", "-td"],
                &["emptydir/", "exe", "sub/", "sub/emptyexe"],
            ),
        ] {
            assert_eq!(
                hfd_paths(bin, &root, flags),
                expected,
                "{backend}/{flags:?}"
            );
        }
    }
    fs::remove_dir_all(root).unwrap();
    cleanup_bins(&bins);
}

#[test]
fn hdu_ranked_totals_hardlinks_filters_and_cycles() {
    use std::os::unix::fs::symlink;
    let bins = compile_app("hdu");
    let root = temp_path("hdu-ranked");
    let folder = root.join("nested");
    let cache = root.join("cache");
    fs::create_dir_all(&folder).unwrap();
    fs::create_dir(&cache).unwrap();
    let payload = folder.join("payload");
    let small = root.join("small");
    fs::write(&payload, vec![1; 131_077]).unwrap();
    fs::write(&small, b"xyz").unwrap();
    let tag = cache.join("CACHEDIR.TAG");
    fs::write(
        &tag,
        b"Signature: 8a477f597d28d172789f06886806bc55\n# test\n",
    )
    .unwrap();
    let odd = root.join("quote\"line\n\t");
    fs::write(&odd, b"tiny").unwrap();
    let arg = root.to_str().unwrap();
    let size = |p: &std::path::Path| fs::symlink_metadata(p).unwrap().len();
    let total = || {
        size(&root)
            + size(&folder)
            + size(&payload)
            + size(&small)
            + size(&cache)
            + size(&tag)
            + size(&odd)
    };
    let summary = |n| (0, format!("{n}\t{arg}\n").into_bytes(), vec![]);
    assert_case(&bins, "hdu", &["-sb", arg], b"", summary(total()));
    assert_case(
        &bins,
        "hdu",
        &["-sb", "--exclude-caches", arg],
        b"",
        summary(total() - size(&cache) - size(&tag)),
    );
    assert_case(
        &bins,
        "hdu",
        &["-sb", "-E", "nested/*", "-E", "ca?he", arg],
        b"",
        summary(total() - size(&payload) - size(&cache) - size(&tag)),
    );
    assert_case(
        &bins,
        "hdu",
        &["-sb", "-j1", "--total", arg],
        b"",
        (
            0,
            format!("{}\t{arg}\n{}\ttotal\n", total(), total()).into_bytes(),
            vec![],
        ),
    );
    assert_case(&bins, "hdu", &["-sm", arg], b"", summary(1));
    assert_case(
        &bins,
        "hdu",
        &["-sbh", small.to_str().unwrap()],
        b"",
        (0, format!("3\t{}\n", small.display()).into_bytes(), vec![]),
    );
    for workers in ["1", "4"] {
        assert_case(
            &bins,
            "hdu",
            &["-b0", "-j", workers, "--top", "2", arg],
            b"",
            (
                0,
                format!("{}\0{}\0", folder.display(), payload.display()).into_bytes(),
                vec![],
            ),
        );
        assert_case(
            &bins,
            "hdu",
            &["--paths-only", "-d1", "--min-bytes", "1K", "-b", arg],
            b"",
            (0, format!("{}\n", folder.display()).into_bytes(), vec![]),
        );
    }
    assert_case(
        &bins,
        "hdu",
        &["--paths-only", "--max-depth=0", arg],
        b"",
        (0, vec![], vec![]),
    );
    for (backend, bin) in &bins {
        let (code, out, err) = run_cli(bin, &["--json", "--top=10", arg], b"");
        assert_eq!((code, err), (0, vec![]), "{backend}");
        let json = String::from_utf8(out).unwrap();
        assert!(json.starts_with("{\"root\":") && json.ends_with("}\n"));
        assert!(json.contains(r#"quote\"line\n\t"#), "{json}");
        assert!(
            json.contains(&format!("\"apparent_bytes\":{},\"file_count\":4,", total())),
            "{json}"
        );
        assert!(json.contains("\"dir_count\":3,\"error_count\":0"), "{json}");
        assert!(json.contains("\"total_entries\":6"), "{json}");
        for opt in [
            &["--top", "-1"][..],
            &["-j", "overflow"],
            &["--sort", "bogus"],
            &["--unknown"],
        ] {
            let (code, stdout, stderr) = run_cli(bin, opt, b"");
            assert_eq!(code, 2, "{backend} {opt:?}");
            assert!(stdout.is_empty() && !stderr.is_empty());
        }
    }
    fs::hard_link(&payload, cache.join("second")).unwrap();
    symlink("nested/payload", root.join("link")).unwrap();
    let linked = total() + size(&root.join("link"));
    for workers in ["1", "4"] {
        assert_case(
            &bins,
            "hdu",
            &["-sbx", "-j", workers, arg],
            b"",
            summary(linked),
        );
        assert_case(
            &bins,
            "hdu",
            &["-sbl", "-j", workers, arg],
            b"",
            summary(linked + size(&payload)),
        );
        assert_case(
            &bins,
            "hdu",
            &["-sbL", "-j", workers, arg],
            b"",
            summary(total()),
        );
    }
    symlink("..", folder.join("cycle")).unwrap();
    for (backend, bin) in &bins {
        let (code, _, stderr) = run_cli(bin, &["-sL", arg], b"");
        assert_eq!(code, 2, "{backend}");
        assert!(String::from_utf8_lossy(&stderr).contains("errno 40"));
    }
    fs::remove_dir_all(&root).unwrap();
    cleanup_bins(&bins);
}

#[test]
fn count_modes_preserve_word_boundaries_and_support_sparse_files() {
    let hwc = compile_app("hwc");
    // The first word continues across the 256 KiB read boundary.
    let mut bytes = vec![b'x'; 262_144 + 58];
    bytes.extend_from_slice(b"\t\r\none\x0bword\x0cstill\x00here\nlast");
    assert_case(&hwc, "hwc", &["-w"], &bytes, (0, b"5\n".to_vec(), vec![]));
    assert_case(
        &hwc,
        "hwc",
        &["-cll", "--"],
        &bytes,
        (0, format!("2 {}\n", bytes.len()).into_bytes(), vec![]),
    );
    assert_case(
        &hwc,
        "hwc",
        &["--bytes", "--lines", "--words", "-"],
        &bytes,
        (0, format!("2 5 {} -\n", bytes.len()).into_bytes(), vec![]),
    );
    let input = temp_path("hwc-chunks");
    fs::write(&input, &bytes).unwrap();
    let path = input.to_str().unwrap();
    assert_case(
        &hwc,
        "hwc",
        &["-lc", path],
        b"",
        (
            0,
            format!("2 {} {path}\n", bytes.len()).into_bytes(),
            vec![],
        ),
    );
    let size = (1u64 << 32) + 177;
    fs::File::create(&input).unwrap().set_len(size).unwrap();
    assert_case(
        &hwc,
        "hwc",
        &["-c", path],
        b"",
        (0, format!("{size} {path}\n").into_bytes(), vec![]),
    );
    fs::remove_file(input).unwrap();
    cleanup_bins(&hwc);
}
