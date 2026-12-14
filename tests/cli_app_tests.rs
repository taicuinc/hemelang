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
    Command::new("clang").arg("--version").output().is_ok()
}

fn compile_app(name: &str) -> Vec<(&'static str, PathBuf)> {
    let source_path = PathBuf::from("examples").join(format!("{name}.heme"));
    let module = load_module(&source_path).unwrap_or_else(|e| panic!("load {name}: {e}"));
    typecheck(&module).unwrap_or_else(|e| panic!("typecheck {name}: {e}"));

    let native = temp_path(&format!("{name}-native"));
    write_native_executable(&module, &native)
        .unwrap_or_else(|e| panic!("native compile {name}: {e}"));
    let mut bins = vec![("direct-native", native)];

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
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin)
        .expect("write child stdin");
    let output = child.wait_with_output().expect("wait for child");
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

    // hcat: empty stdin, exact streaming of a multi-chunk file, concatenation, and missing files.
    assert_case(&hcat, "hcat", &["-"], b"", (0, b"".to_vec(), b"".to_vec()));

    let cat_path = temp_path("hcat-input");
    let mut cat_text = String::new();
    for i in 0..1500 {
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
            b"usage: hgrep FIXED_STRING [FILE...]\n".to_vec(),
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

    let _ = fs::remove_file(&big_path);
    let _ = fs::remove_file(&cat_path);
    let _ = fs::remove_file(&cat_extra);
    let _ = fs::remove_file(&wc_path);
    cleanup_bins(&hcat);
    cleanup_bins(&hwc);
    cleanup_bins(&hgrep);
}


#[test]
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
fn hcat_pump_is_heap_scoped_in_llvm_ir() {
    let source_path = PathBuf::from("examples/hcat.heme");
    let module = load_module(&source_path).expect("load hcat");
    typecheck(&module).expect("typecheck hcat");
    let ir = compile_llvm_ir(&module).expect("compile hcat llvm ir");
    assert!(
        ir.contains("define internal i32 @heme_hcat_pump("),
        "hcat_pump should keep its public wrapper"
    );
    assert!(
        ir.contains("define internal i32 @heme.scoped.hcat_pump("),
        "hcat_pump should be emitted as a heap-scoped body"
    );
    assert!(
        ir.contains("call i32 @heme.scoped.hcat_pump(")
            && ir.contains("call void @heme_rt_heap_reset"),
        "hcat_pump wrapper should reset the heap after the scoped body"
    );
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
        assert_eq!(code, 0, "hfd/{backend} stderr={:?}", String::from_utf8_lossy(&stderr));
        let mut lines = stdout.split(|b| *b == b'\n').filter(|line| !line.is_empty()).map(|line| String::from_utf8_lossy(line).into_owned()).collect::<Vec<_>>();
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
        let mut lines = stdout.split(|b| *b == b'\n').filter(|line| !line.is_empty()).map(|line| String::from_utf8_lossy(line).into_owned()).collect::<Vec<_>>();
        lines.sort();
        assert_eq!(lines, vec![format!("{root_str}/a.rs"), format!("{root_str}/alink.rs")], "hfd/{backend} extension filter");
    }

    #[cfg(unix)]
    for (backend, bin) in &hdu {
        use std::os::unix::fs::MetadataExt;
        let root_blocks = fs::metadata(&root).unwrap().blocks();
        let file_blocks = fs::metadata(root.join("a.rs")).unwrap().blocks();
        let sub_blocks = fs::metadata(root.join("sub")).unwrap().blocks();
        // The tiny .txt file may share a sparse/zero block state depending on filesystem;
        // compare against GNU du for the complete tree instead of reconstructing filesystem heuristics.
        let du = Command::new("du").args(["-sk", &root_str]).output().expect("run du");
        assert!(du.status.success());
        let (code, stdout, stderr) = run_cli(bin, &["-s", "-k", &root_str], b"");
        assert_eq!(code, 0, "hdu/{backend} stderr={:?}", String::from_utf8_lossy(&stderr));
        assert_eq!(stdout, du.stdout, "hdu/{backend} total mismatch (blocks root={root_blocks} file={file_blocks} sub={sub_blocks})");
    }

    cleanup_bins(&hfd);
    cleanup_bins(&hdu);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn hawk_subset_compile_and_validate_on_direct_native_and_llvm() {
    let hawk = compile_app("hawk");
    let input = temp_path("hawk-input");
    fs::write(&input, b"a,1,x\nb,2,y\nc,-3,z\nlast,4").unwrap();
    let input_str = input.to_string_lossy().to_string();
    for (backend, bin) in &hawk {
        let (code, stdout, stderr) = run_cli(bin, &["-F,", "{ s += $2 } END { print s }", &input_str], b"");
        assert_eq!((code, stdout, stderr), (0, b"4\n".to_vec(), b"".to_vec()), "hawk sum/{backend}");
        let (code, stdout, stderr) = run_cli(bin, &["END { print NR }", &input_str], b"");
        assert_eq!((code, stdout, stderr), (0, b"4\n".to_vec(), b"".to_vec()), "hawk count/{backend}");
    }
    cleanup_bins(&hawk);
    let _ = fs::remove_file(&input);
}

#[test]
fn hjq_subset_compile_and_validate_on_direct_native_and_llvm() {
    let hjq = compile_app("hjq");
    let input = temp_path("hjq-input");
    fs::write(&input, br#"{"id":1,"user":{"id":7},"path":"/a","status":500,"ms":3}
{"id":2,"user":{"id":8},"path":"/b","status":200,"ms":4}
{"id":3,"user":{"id":9},"path":"/c","status":404,"ms":5}
"#).unwrap();
    let input_str = input.to_string_lossy().to_string();
    let query = "select(.status >= 400) | {id: .user.id, path, ms}";
    for (backend, bin) in &hjq {
        let (code, stdout, stderr) = run_cli(bin, &["-c", query, &input_str], b"");
        assert_eq!(
            (code, stdout, stderr),
            (0, b"{\"id\":7,\"path\":\"/a\",\"ms\":3}\n{\"id\":9,\"path\":\"/c\",\"ms\":5}\n".to_vec(), b"".to_vec()),
            "hjq select-project/{backend}"
        );
    }
    cleanup_bins(&hjq);
    let _ = fs::remove_file(&input);
}
