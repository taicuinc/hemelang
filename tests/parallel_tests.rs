use std::fs;
use std::path::PathBuf;
use std::process::Command;

use heme::codebase::merge_sources;
use heme::compiler::{compile_wasm, load_module, parse, typecheck};
use heme::llvm::{compile_llvm_ir, write_llvm_executable};
use heme::native::write_native_executable;

fn temp_path(name: &str) -> PathBuf {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("heme-par-test-{}-{nonce}-{name}", std::process::id()))
}

fn run_status(path: &PathBuf, args: &[&str]) -> i32 {
    for attempt in 0..50 {
        match Command::new(path).args(args).status() {
            Err(error) if error.raw_os_error() == Some(26) && attempt < 49 => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            result => return result.unwrap().code().unwrap(),
        }
    }
    unreachable!()
}

fn run_stdout(path: &PathBuf, args: &[&str]) -> String {
    for attempt in 0..50 {
        match Command::new(path).args(args).output() {
            Err(error) if error.raw_os_error() == Some(26) && attempt < 49 => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            result => {
                let output = result.unwrap();
                assert!(
                    output.status.success(),
                    "binary failed with status {:?}",
                    output.status.code()
                );
                return String::from_utf8(output.stdout).unwrap();
            }
        }
    }
    unreachable!()
}

fn assert_all_backends(source: &str, expected_exit: i32, tag: &str) {
    let module = parse(source).unwrap_or_else(|e| panic!("parse {tag}: {e}"));
    typecheck(&module).unwrap_or_else(|e| panic!("typecheck {tag}: {e}"));

    let wasm = compile_wasm(&module).unwrap_or_else(|e| panic!("wasm {tag}: {e}"));
    wasmparser::validate(&wasm).unwrap_or_else(|e| panic!("wasm validate {tag}: {e}"));

    let ir = compile_llvm_ir(&module).unwrap_or_else(|e| panic!("llvm-ir {tag}: {e}"));
    // The runtime is pruned, so this shows that the program itself dispatches.
    let parallel = source.contains("par_map ");
    assert_eq!(ir.contains("heme_rt_par_dispatch"), parallel, "par dispatch in {tag}");

    let native_bin = temp_path(&format!("{tag}-native"));
    write_native_executable(&module, &native_bin).unwrap_or_else(|e| panic!("native {tag}: {e}"));
    if cfg!(target_os = "linux") {
        let native_code = run_status(&native_bin, &[]);
        assert_eq!(native_code, expected_exit, "native exit mismatch for {tag}");
    } else {
        assert_eq!(&fs::read(&native_bin).unwrap()[..4], b"\x7fELF");
    }
    let _ = fs::remove_file(&native_bin);

    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_ok()
    {
        let llvm_bin = temp_path(&format!("{tag}-llvm"));
        write_llvm_executable(&module, &llvm_bin).unwrap_or_else(|e| panic!("llvm {tag}: {e}"));
        let llvm_code = run_status(&llvm_bin, &[]);
        let _ = fs::remove_file(&llvm_bin);
        let _ = fs::remove_file(llvm_bin.with_extension("ll"));
        assert_eq!(llvm_code, expected_exit, "llvm exit mismatch for {tag}");
    }
}

#[test]
fn par_map_bounds_are_evaluated_before_shadowing_and_check_length() {
    assert_all_backends(
        r#"
fn main() -> i32 {
  let i = 17;
  let a = par_map i in i..i+2 { i + 6 };
  let b = par_map i in i..i-1 { i };
  a[0] + a[1] + len(b)
}"#,
        47,
        "shadowed-index",
    );

    let source = "fn main() -> i32 { let a = par_map i in -2..2147483647 { i }; len(a) }";
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    for llvm in [false, true] {
        let bin = temp_path("par-overflow");
        if llvm {
            if heme::llvm::toolchain_command("clang")
                .arg("--version")
                .output()
                .is_err()
            {
                continue;
            }
            write_llvm_executable(&module, &bin).unwrap();
            fs::remove_file(bin.with_extension("ll")).unwrap();
        } else if cfg!(target_os = "linux") {
            write_native_executable(&module, &bin).unwrap();
        } else {
            continue;
        }
        let result = Command::new(&bin).status().unwrap().code();
        assert!(
            result.is_none() || result == Some(134),
            "unrepresentable length: {result:?}"
        );
        fs::remove_file(bin).unwrap();
    }
}

#[test]
fn par_map_executes_deterministically_with_captures_allocations_and_multiple_epochs() {
    let source = r#"
fn mix(x: i32, bias: i32) -> i32 {
    let mut scratch = array(8, 0);
    let mut i = 0;
    while i < 8 {
        scratch[i] = (x + i) * 3 + bias;
        i = i + 1;
    }
    scratch[x & 7]
}

fn main() -> i32 {
    let mut weights = array(1024, 0);
    let mut i = 0;
    while i < 1024 {
        weights[i] = (i * 7 + 5) % 97;
        i = i + 1;
    }
    let bias = 11;
    let first = par_map k in 0..1024 {
        mix(k, bias) + weights[k]
    };
    let second = par_map k in 0..1024 {
        first[k] * 2 - weights[1023 - k]
    };
    let mut hash = 17;
    i = 0;
    while i < len(second) {
        hash = (hash * 31 + second[i]) % 251;
        if hash < 0 { hash = hash + 251; } else {};
        i = i + 1;
    }
    hash
}
"#;
    let mut weights = vec![0i32; 1024];
    for i in 0..1024i32 {
        weights[i as usize] = (i * 7 + 5) % 97;
    }
    let first: Vec<i32> = (0..1024i32)
        .map(|k| ((k + (k & 7)) * 3 + 11) + weights[k as usize])
        .collect();
    let second: Vec<i32> = (0..1024i32)
        .map(|k| first[k as usize] * 2 - weights[(1023 - k) as usize])
        .collect();
    let mut expected = 17i32;
    for v in second {
        expected = (expected * 31 + v) % 251;
        if expected < 0 {
            expected += 251;
        }
    }
    assert_all_backends(source, expected, "par-deterministic");
}

#[test]
fn par_map_handles_empty_negative_single_and_nested_ranges() {
    let source = r#"
fn main() -> i32 {
    let empty1 = par_map i in 5..5 { i * 2 };
    let empty2 = par_map i in 10..3 { i * 2 };
    let single = par_map i in 7..8 { i * 3 };
    let neg = par_map i in -5..5 { i + 10 };
    let nested = par_map i in 0..8 {
        let row = par_map j in 0..6 {
            let mut acc = 0;
            let mut t = 0;
            while t < 4 {
                if t == 2 { break; } else {};
                acc = acc + i * 10 + j + t;
                t = t + 1;
            }
            acc
        };
        let mut s = 0;
        let mut k = 0;
        while k < len(row) {
            s = s + row[k];
            k = k + 1;
        }
        s
    };
    let mut total = len(empty1) + len(empty2) + single[0];
    let mut i = 0;
    while i < len(neg) {
        total = total + neg[i];
        i = i + 1;
    }
    i = 0;
    while i < len(nested) {
        total = total + nested[i];
        i = i + 1;
    }
    total % 251
}
"#;
    let neg_sum: i32 = (-5..5).map(|i| i + 10).sum();
    let nested_sum: i32 = (0..8)
        .map(|i| {
            (0..6)
                .map(|j| (0..2).map(|t| i * 10 + j + t).sum::<i32>())
                .sum::<i32>()
        })
        .sum();
    let expected = (21 + neg_sum + nested_sum) % 251;
    assert_all_backends(source, expected, "par-edge-nested");
}

#[test]
fn par_map_supports_i64_and_string_results() {
    let source = r#"
fn main() -> i32 {
    let words = ["alpha", "beta", "gamma", "delta"];
    let wide = par_map i in 0..16 {
        i64(i * 1000) + i64(7)
    };
    let copied = par_map i in 0..4 {
        concat(words[i], "!")
    };
    let mut sum = i32(wide[15] - wide[0]) / 1000;
    let mut i = 0;
    while i < len(copied) {
        sum = sum + len(copied[i]);
        i = i + 1;
    }
    sum
}
"#;
    // 15 + (6 + 5 + 6 + 6) = 38
    assert_all_backends(source, 38, "par-i64-str");
}

#[test]
fn par_map_rejects_data_races_and_mutable_captures() {
    let cases = [
        (
            "outer mut var assignment",
            r#"
fn main() -> i32 {
    let mut acc = 0;
    let xs = par_map i in 0..4 {
        acc = acc + i;
        i
    };
    xs[0]
}
"#,
            "cannot assign immutable variable acc",
        ),
        (
            "direct mutation of captured mut slice",
            r#"
fn main() -> i32 {
    let mut buf = array(4, 0);
    let xs = par_map i in 0..4 {
        buf[i] = i;
        i
    };
    xs[0]
}
"#,
            "index assignment target must be mutable array memory",
        ),
        (
            "alias rebinding of captured mut slice",
            r#"
fn main() -> i32 {
    let mut buf = array(4, 0);
    let xs = par_map i in 0..4 {
        let mut alias = buf;
        alias[i] = i;
        i
    };
    xs[0]
}
"#,
            "index assignment target must be mutable array memory",
        ),
        (
            "capturing mutable borrow",
            r#"
fn f(r: &mut i32) -> i32 {
    let xs = par_map i in 0..4 {
        i + r
    };
    xs[0]
}
fn main() -> i32 { 0 }
"#,
            "par_map cannot capture mutable borrow",
        ),
        (
            "capturing mutably borrowed outer binding",
            r#"
fn main() -> i32 {
    let mut x = 10;
    let r = &mut x;
    let xs = par_map i in 0..4 {
        i + x
    };
    xs[0] + r
}
"#,
            "cannot immutably borrow x while x is mutably borrowed",
        ),
        (
            "capturing enum containing mutable slice",
            r#"
enum Boxed { Buf([mut i32]) }
fn main() -> i32 {
    let b = Boxed::Buf(array(2, 1));
    let xs = par_map i in 0..2 {
        match b {
            Boxed::Buf(arr) => { len(arr) + i }
        }
    };
    xs[0]
}
"#,
            "par_map cannot capture enum",
        ),
    ];

    for (label, source, expected_err) in cases {
        let module = parse(source).unwrap_or_else(|e| panic!("parse failed for {label}: {e}"));
        let err = typecheck(&module)
            .expect_err(&format!("expected typecheck error for {label}"))
            .to_string();
        assert!(
            err.contains(expected_err),
            "case '{label}': expected error containing '{expected_err}', got '{err}'"
        );
    }
}

#[test]
fn par_map_rejects_effects_and_nonlocal_control_flow() {
    let cases = [
        (
            "console effect inside par_map",
            r#"
fn main() -> i32 with console {
    let xs = par_map i in 0..4 {
        print("hi");
        i
    };
    xs[0]
}
"#,
            "effect console",
        ),
        (
            "user fs effect inside par_map",
            r#"
fn load(p: str) -> i32 with fs {
    len(read_file(p))
}
fn main() -> i32 with fs {
    let xs = par_map i in 0..2 {
        load("README.md") + i
    };
    xs[0]
}
"#,
            "effect fs",
        ),
        (
            "return inside par_map",
            r#"
fn main() -> i32 {
    let xs = par_map i in 0..4 {
        if i == 2 { return 99; } else {};
        i
    };
    xs[0]
}
"#,
            "return is not allowed inside par_map",
        ),
        (
            "break targeting outer loop",
            r#"
fn main() -> i32 {
    let mut k = 0;
    while k < 2 {
        let xs = par_map i in 0..4 {
            break;
            i
        };
        k = k + len(xs);
    }
    k
}
"#,
            "break/continue outside a loop",
        ),
        (
            "continue targeting outer loop",
            r#"
fn main() -> i32 {
    let mut k = 0;
    while k < 2 {
        let xs = par_map i in 0..4 {
            continue;
            i
        };
        k = k + len(xs);
    }
    k
}
"#,
            "break/continue outside a loop",
        ),
        (
            "non-i32 range bound",
            r#"
fn main() -> i32 {
    let xs = par_map i in 0..true { i };
    xs[0]
}
"#,
            "par_map range end must be i32",
        ),
        (
            "unit body",
            r#"
fn main() -> i32 {
    let xs = par_map i in 0..4 {
        let _x = i;
    };
    len(xs)
}
"#,
            "par_map body must return a value",
        ),
        (
            "escaping second-class borrow",
            r#"
fn main() -> i32 {
    let base = 42;
    let xs = par_map i in 0..4 {
        &base
    };
    len(xs)
}
"#,
            "second-class borrow cannot escape par_map",
        ),
    ];

    for (label, source, expected_err) in cases {
        let module = parse(source).unwrap_or_else(|e| panic!("parse failed for {label}: {e}"));
        let err = typecheck(&module)
            .expect_err(&format!("expected typecheck error for {label}"))
            .to_string();
        assert!(
            err.contains(expected_err),
            "case '{label}': expected error containing '{expected_err}', got '{err}'"
        );
    }
}

#[test]
fn par_map_formats_and_merges_cleanly() {
    let base = "fn main() -> i32 { let xs = par_map i in 0..4 { i + 1 }; xs[0] }\n";
    let ours = "fn main() -> i32 { let xs = par_map i in 0..8 { i + 1 }; xs[0] }\n";
    let theirs = "fn main() -> i32 { let xs = par_map i in 0..4 { i + 2 }; xs[0] }\n";
    let (merged, conflicts) = merge_sources(base, ours, theirs).unwrap();
    assert!(conflicts.is_empty(), "unexpected merge conflicts: {conflicts:?}");
    let module = parse(&merged).unwrap();
    typecheck(&module).unwrap();
    assert!(merged.contains("par_map i in 0..8"));
    assert!(merged.contains("i + 2"));
}

#[test]
fn levenshtein_par_benchmark_fixture_matches_expected_sum() {
    let par_path = PathBuf::from("benchmarks/levenshtein_par/bench.heme");
    let seq_path = PathBuf::from("benchmarks/levenshtein_par/bench_seq.heme");
    let words_path = PathBuf::from("benchmarks/levenshtein_par/words.txt");

    let par_module = load_module(&par_path).unwrap();
    typecheck(&par_module).unwrap();
    let wasm = compile_wasm(&par_module).unwrap();
    wasmparser::validate(&wasm).unwrap();
    let ir = compile_llvm_ir(&par_module).unwrap();
    assert!(ir.contains("heme_rt_par_dispatch"));

    let seq_module = load_module(&seq_path).unwrap();
    typecheck(&seq_module).unwrap();

    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_ok()
    {
        let par_bin = temp_path("lev-par-llvm");
        write_llvm_executable(&par_module, &par_bin).unwrap();
        let par_out = run_stdout(&par_bin, &["1", words_path.to_str().unwrap()]);
        let _ = fs::remove_file(&par_bin);
        let _ = fs::remove_file(par_bin.with_extension("ll"));
        assert_eq!(par_out.trim(), "554324");

        let seq_bin = temp_path("lev-seq-llvm");
        write_llvm_executable(&seq_module, &seq_bin).unwrap();
        let seq_out = run_stdout(&seq_bin, &["1", words_path.to_str().unwrap()]);
        let _ = fs::remove_file(&seq_bin);
        let _ = fs::remove_file(seq_bin.with_extension("ll"));
        assert_eq!(seq_out.trim(), "554324");
    }
}

#[test]
fn llvm_scoped_heap_reset_is_per_thread_under_par_map() {
    let source = r#"
fn work(n: i32, seed: i32) -> i32 {
    let mut a = array(n, 0);
    let mut bad = 0;
    let mut i = 0;
    while i < n {
        if a[i] != 0 { bad = bad + 1; } else {};
        a[i] = seed + i;
        i = i + 1;
    }
    bad * 1000 + a[n - 1] - seed
}

fn par_total(n: i32) -> i32 {
    let xs = par_map k in 0..n {
        work(64 + (k & 15), k)
    };
    let mut t = 0;
    let mut i = 0;
    while i < len(xs) {
        t = t + xs[i];
        i = i + 1;
    }
    t
}

fn main() -> i32 {
    let rows = par_map k in 0..256 {
        let mut r = array(32, 0);
        r[0] = work(40 + (k & 7), k);
        r[1] = k;
        r
    };
    let mut wrong = 0;
    let mut rep = 0;
    while rep < 40 {
        if par_total(512) != 36096 { wrong = wrong + 1; } else {};
        rep = rep + 1;
    }
    let mut k = 0;
    while k < 256 {
        let r = rows[k];
        if r[0] != 39 + (k & 7) || r[1] != k || r[2] != 0 { wrong = wrong + 1; } else {};
        k = k + 1;
    }
    wrong + 42
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let ir = compile_llvm_ir(&module).unwrap();
    for scoped in ["work", "par_total"] {
        assert!(ir.contains(&format!("@heme.scoped.{scoped}(")), "{scoped} should be heap-scoped");
    }
    assert_all_backends(source, 42, "par-scoped-heap");
}

#[test]
fn par_map_concurrent_memoized_recursion_and_hash_collisions() {
    let source = r#"
fn fib(n: i32) -> i32 {
    if n <= 1 {
        n
    } else {
        fib(n - 1) + fib(n - 2)
    }
}

fn collide(n: i32) -> i32 {
    if n <= 0 {
        1
    } else {
        let step = if n >= 1024 { n - 1024 } else { n - 1 };
        collide(step) + (n & 7) + 1
    }
}

fn main() -> i32 {
    let fibs = par_map i in 0..512 {
        fib(i % 36)
    };
    let mut bad = 0;
    let mut i = 0;
    while i < 512 {
        let k = i % 36;
        let mut a = 0;
        let mut b = 1;
        let mut j = 0;
        while j < k {
            let next = a + b;
            a = b;
            b = next;
            j = j + 1;
        }
        if fibs[i] != a {
            bad = bad + 1;
        } else {
            bad = bad;
        };
        i = i + 1;
    }

    let colls = par_map i in 0..1024 {
        let base = i & 63;
        let tier = (i / 64) % 3;
        collide(base + tier * 1024)
    };
    let mut c = 0;
    while c < 1024 {
        let base = c & 63;
        let tier = (c / 64) % 3;
        let mut expected = 1;
        let mut cur = base;
        while cur > 0 {
            expected = expected + (cur & 7) + 1;
            cur = cur - 1;
        }
        let mut t = 1;
        while t <= tier {
            let v = base + t * 1024;
            expected = expected + (v & 7) + 1;
            t = t + 1;
        }
        if colls[c] != expected {
            bad = bad + 1;
        } else {
            bad = bad;
        };
        c = c + 1;
    }
    bad
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let ir = compile_llvm_ir(&module).unwrap();
    assert!(ir.contains("load atomic i32, i32* %stateptr acquire"));
    assert!(ir.contains("cmpxchg i32* %stateptr, i32 0, i32 1 acq_rel monotonic"));
    assert!(ir.contains("store atomic i32 2, i32* %stateptr release"));
    assert_all_backends(source, 0, "par-memo-stress");
}

#[test]
fn memoized_single_thread_regression_keeps_linear_time() {
    let source = r#"
fn fib(n: i32) -> i32 {
    if n <= 1 {
        n
    } else {
        fib(n - 1) + fib(n - 2)
    }
}

fn main() -> i32 {
    let mut acc = 0;
    let mut i = 0;
    while i < 200000 {
        acc = (acc ^ fib(42)) & 255;
        i = i + 1;
    }
    if fib(42) == 267914296 && acc == 0 {
        7
    } else {
        1
    }
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_ok()
    {
        let bin = temp_path("memo-seq-reg");
        write_llvm_executable(&module, &bin).unwrap();
        // On Apple Silicon, translating a newly linked Intel executable
        // can itself exceed 500 ms, even for an empty program. Warm just
        // the translation. A fresh process gets a new, empty memo table.
        #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
        if Command::new("/usr/bin/arch")
            .args(["-arm64", "/usr/bin/true"])
            .output()
            .is_ok_and(|probe| probe.status.success())
        {
            let cold = Command::new(&bin).status().unwrap();
            assert_eq!(cold.code(), Some(7), "incorrect result on first launch");
        }
        let t0 = std::time::Instant::now();
        let status = Command::new(&bin).status().unwrap();
        let elapsed = t0.elapsed();
        let _ = fs::remove_file(&bin);
        let _ = fs::remove_file(bin.with_extension("ll"));
        assert_eq!(status.code().unwrap(), 7);
        assert!(
            elapsed.as_millis() < 500,
            "single-thread memoized fib(42) x 200k took too long: {elapsed:?}"
        );
    }
}

#[test]
fn par_map_deep_recursion_uses_8mib_worker_stacks() {
    // Non-tail-recursive, non-memoized (2-arg) recursion 60,000 frames deep
    // across all workers (~2+ MiB stack per worker, exceeding the old 1 MiB stack).
    let source = r#"
fn deep(n: i32, salt: i32) -> i32 {
    if n <= 0 {
        salt
    } else {
        let a = n & 3;
        let sub = deep(n - 1, salt);
        ((sub ^ a) + 1) & 1048575
    }
}

fn main() -> i32 {
    let out = par_map i in 0..16 {
        deep(60000, i)
    };
    let mut bad = 0;
    let mut i = 0;
    while i < 16 {
        let mut expected = i;
        let mut n = 1;
        while n <= 60000 {
            expected = ((expected ^ (n & 3)) + 1) & 1048575;
            n = n + 1;
        }
        if out[i] != expected {
            bad = bad + 1;
        } else {
            bad = bad;
        };
        i = i + 1;
    }
    bad
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let ir = heme::llvm::compile_llvm_ir_for_target(&module, heme::llvm::LlvmTarget::LinuxX86_64)
        .unwrap();
    assert!(ir.contains("i64 8392704"));
    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_ok()
    {
        let bin = temp_path("par-deep-stack");
        write_llvm_executable(&module, &bin).unwrap();
        let code = run_status(&bin, &[]);
        let _ = fs::remove_file(&bin);
        let _ = fs::remove_file(bin.with_extension("ll"));
        assert_eq!(code, 0, "deep recursion inside par_map failed on 8 MiB worker stacks");
    }
}

#[test]
fn llvm_scoped_heap_reset_never_reclaims_pointers_stored_into_reachable_memory() {
    // Every function below except `row_sum` can write a freshly allocated
    // pointer into memory reachable from a parameter (through records, tuples,
    // enums, mutable borrows, nested arrays or string arrays), so none of them
    // may be scoped. Each stored array is read back after `row_sum` has reused
    // the heap, on the main thread and inside `par_map` workers whose
    // results land in the shared output array.
    let source = r#"
enum Holder { Hold([mut [mut i64]]), Empty }

fn row_sum(row: [i64], k: i32) -> i32 {
    let mut tmp = array(64, i64(0));
    let mut bad = 0;
    let mut i = 0;
    while i < 64 {
        if tmp[i] != 0i64 { bad = bad + 1; } else {};
        tmp[i] = i64(k + 99);
        i = i + 1;
    }
    let mut s = 0i64;
    let mut j = 0;
    while j < len(row) {
        s = s + row[j];
        j = j + 1;
    }
    i32(s) + bad * 1000
}

fn rec_store(r: { slots: [mut [mut i64]], k: i32 }, n: i32) -> i32 {
    let mut s = r.slots;
    s[0] = array(n, i64(r.k));
    n
}

fn tup_store(p: ([mut [mut i64]], i32), n: i32) -> i32 {
    let mut s = p.0;
    s[0] = array(n, i64(p.1));
    n
}

fn enum_store(h: Holder, n: i32) -> i32 {
    match h {
        Holder::Hold(slots) => { let mut s = slots; s[0] = array(n, i64(3)); n }
        Holder::Empty => { 0 }
    }
}

fn borrow_store(xs: &mut [mut [mut i64]], n: i32) -> i32 {
    xs[0] = array(n, i64(4));
    n
}

fn nested_store(xs: [mut [mut [mut i64]]], n: i32) -> i32 {
    let mut inner = xs[0];
    inner[0] = array(n, i64(5));
    n
}

fn str_store(xs: [mut str], n: i32) -> i32 {
    let mut s = xs;
    s[0] = concat("ab", "cd");
    n
}

fn main() -> i32 {
    let mut grid = array(64, array(4, i64(0)));
    let mut k = 0;
    while k < 64 {
        grid[k] = array(4, i64(k));
        k = k + 1;
    }
    let out = par_map k in 0..64 {
        let a = row_sum(grid[k], k);
        let mut s1 = array(1, array(1, i64(0)));
        let n1 = rec_store({ slots: s1, k: k }, 8);
        let mut s2 = array(1, array(1, i64(0)));
        let n2 = tup_store(tuple(s2, k + 100), 8);
        let mut s3 = array(1, array(1, i64(0)));
        let n3 = enum_store(Holder::Hold(s3), 8);
        let b = row_sum(grid[k], k);
        let mut res = array(8, i64(0));
        res[0] = i64(a + b);
        res[1] = s1[0][7];
        res[2] = s2[0][7];
        res[3] = s3[0][7];
        res[4] = i64(n1 + n2 + n3);
        let c = row_sum(grid[(k + 1) & 63], k);
        res[5] = i64(c);
        res
    };
    let mut wrong = 0;
    let mut slots = array(1, array(1, i64(0)));
    let nb = borrow_store(&mut slots, 6);
    let mut cube = array(1, array(1, array(1, i64(0))));
    let nn = nested_store(cube, 6);
    let mut names = array(1, "x");
    let ns = str_store(names, 6);
    let mut r = 0;
    while r < 50 {
        if row_sum(grid[r], r) != 4 * r { wrong = wrong + 1; } else {};
        r = r + 1;
    }
    if slots[0][5] != 4i64 || cube[0][0][5] != 5i64 || names[0] != "abcd" || nb + nn + ns != 18 {
        wrong = wrong + 100;
    } else {};
    let mut k2 = 0;
    while k2 < 64 {
        let res = out[k2];
        if res[0] != i64(8 * k2) || res[1] != i64(k2) || res[2] != i64(k2 + 100) || res[3] != 3i64
            || res[4] != 24i64 || res[5] != i64(4 * ((k2 + 1) & 63)) || res[6] != 0i64 {
            wrong = wrong + 1;
        } else {};
        k2 = k2 + 1;
    }
    wrong + 42
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let ir = compile_llvm_ir(&module).unwrap();
    assert!(ir.contains("@heme.scoped.row_sum("), "row_sum should be heap-scoped");
    for escaping in ["rec_store", "tup_store", "enum_store", "borrow_store", "nested_store", "str_store"] {
        assert!(!ir.contains(&format!("@heme.scoped.{escaping}(")), "{escaping} must not be heap-scoped");
    }
    if heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let bin = temp_path("par-scoped-escape-audit-llvm");
    write_llvm_executable(&module, &bin).unwrap();
    let code = run_status(&bin, &[]);
    let _ = fs::remove_file(&bin);
    let _ = fs::remove_file(bin.with_extension("ll"));
    assert_eq!(code, 42, "llvm exit mismatch for par-scoped-escape-audit");
}

#[test]
fn scoped_allocations_distinguish_read_only_views_from_writable_elements() {
    let source = r#"
fn length(words: [str]) -> i32 { len(concat(words[0], words[1])) }
fn assign(buckets: [[mut str]], word: str) -> i32 {
  let mut first = buckets[0];
  first[0] = concat(word, "!");
  0
}
fn main() -> i32 {
  let words = ["ab", "cd"];
  let buckets = [array(1, "")];
  assign(buckets, words[0]);
  if length(words) == 4 && buckets[0][0] == "ab!" { 42 } else { 1 }
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let ir = compile_llvm_ir(&module).unwrap();
    assert!(ir.contains("@heme.scoped.length("));
    assert!(!ir.contains("@heme.scoped.assign("));
    assert_all_backends(source, 42, "readonly-slice-lifetime");
}
