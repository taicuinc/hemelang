use std::fs;
use std::path::PathBuf;
use std::process::Command;

use heme::compiler::{compile_wasm, load_module, typecheck};
use heme::llvm::{compile_llvm_ir, write_llvm_executable};
use heme::native::write_native_executable;

fn temp_path(name: &str) -> PathBuf {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("heme-bench-test-{}-{nonce}-{name}", std::process::id()))
}

fn run_with_args(path: &PathBuf, args: &[&str]) -> i32 {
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

#[test]
fn benchmark_fixtures_validate_and_match_expected_outputs() {
    // Small fast inputs for CI/test speed; full benchmark sizes live in scripts/bench_suite.py.
    let cases: &[(&str, Option<&str>, i32)] = &[
        ("exit42", None, 42),
        ("affine", Some("100"), 86),       // range_sum(100) = 4950
        ("fib_static", None, 40),          // fib(30) = 832040; 832040 & 127 = 40
        ("fib_argv", Some("10"), 55),      // fib(10) = 55
        ("tak_argv", Some("18"), 3),       // tak(18, 10, 2) = 3
        ("sum_argv", Some("100"), 86),     // sum(0..100) = 4950; 4950 & 127 = 86
        ("lcg_mix_argv", Some("100"), 101), // verified against C ground truth
        ("sieve_argv", Some("100"), 25),    // 25 primes < 100
        ("array_sum_argv", Some("16"), 72), // 2 * (1+2+3+4+5+6+7+8) = 72
        ("str_scan_argv", Some("2"), 1),    // verified against C ground truth
        ("str_concat_argv", Some("10"), 43),// verified against C ground truth
    ];

    let has_clang = heme::llvm::toolchain_command("clang")
        .arg("--version")
        .output()
        .is_ok();

    for &(name, arg, expected) in cases {
        let path = PathBuf::from("benchmarks").join(name).join("bench.heme");
        let module = load_module(&path).unwrap_or_else(|e| panic!("load {name}: {e}"));
        typecheck(&module).unwrap_or_else(|e| panic!("typecheck {name}: {e}"));

        // Validate WASM output
        let wasm = compile_wasm(&module).unwrap_or_else(|e| panic!("wasm {name}: {e}"));
        wasmparser::validate(&wasm).unwrap_or_else(|e| panic!("wasm validate {name}: {e}"));

        // Validate LLVM IR emission
        let ir = compile_llvm_ir(&module).unwrap_or_else(|e| panic!("llvm-ir {name}: {e}"));
        assert!(ir.contains("target triple"), "missing target triple in {name}");

        // Validate native ELF execution
        let native_bin = temp_path(&format!("{name}-native"));
        write_native_executable(&module, &native_bin).unwrap_or_else(|e| panic!("native {name}: {e}"));
        let args: Vec<&str> = arg.into_iter().collect();
        if cfg!(target_os = "macos") {
            assert!(has_clang, "macOS execution tests require clang");
            assert_eq!(&fs::read(&native_bin).unwrap()[..4], b"\x7fELF");
        } else {
            let native_code = run_with_args(&native_bin, &args);
            assert_eq!(native_code, expected, "native exit mismatch for {name}");
        }
        let _ = fs::remove_file(&native_bin);

        // Validate LLVM executable matches native when clang is installed
        if has_clang {
            let llvm_bin = temp_path(&format!("{name}-llvm"));
            write_llvm_executable(&module, &llvm_bin).unwrap_or_else(|e| panic!("llvm {name}: {e}"));
            let llvm_code = run_with_args(&llvm_bin, &args);
            let _ = fs::remove_file(&llvm_bin);
            let _ = fs::remove_file(llvm_bin.with_extension("ll"));
            assert_eq!(llvm_code, expected, "llvm exit mismatch for {name}");
        }
    }
}
