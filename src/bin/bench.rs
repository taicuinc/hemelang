use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use heme::compiler::{parse, typecheck};
use heme::native::write_native_executable;

struct Case {
    name: &'static str,
    heme: String,
    rust: String,
}

fn fib_case(n: i32) -> Case {
    Case {
        name: Box::leak(format!("fib({n})").into_boxed_str()),
        heme: format!(r#"
fn fib(n: i32) -> i32 {{
  if n < 2 {{ n }} else {{ fib(n - 1) + fib(n - 2) }}
}}
fn main() -> i32 {{ fib({n}) }}
"#),
        rust: format!(r#"
fn fib(n: i32) -> i32 {{
    if n < 2 {{ n }} else {{ fib(n - 1) + fib(n - 2) }}
}}
fn main() {{ std::process::exit(fib({n})); }}
"#),
    }
}

fn exit_case() -> Case {
    Case {
        name: "exit(42)",
        heme: "fn main() -> i32 { 42 }\n".into(),
        rust: "fn main() { std::process::exit(42); }\n".into(),
    }
}

fn temp(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("heme-bench-{}-{name}", std::process::id()))
}

fn median(times: &mut [Duration]) -> Duration {
    times.sort();
    times[times.len() / 2]
}

fn measure_once(path: &PathBuf) -> Duration {
    let start = Instant::now();
    let status = Command::new(path).status().expect("benchmark executable failed to start");
    assert!(status.code().is_some());
    start.elapsed()
}

fn main() {
    let rounds = std::env::args().nth(1).and_then(|v| v.parse::<usize>().ok()).unwrap_or(7);
    let cases = vec![exit_case(), fib_case(10), fib_case(25), fib_case(30)];

    println!("| workload | implementation | median process wall time | binary size | time vs Rust |");
    println!("|---|---|---:|---:|---:|");

    for case in cases {
        let safe_name = case.name.replace(['(', ')'], "").replace(' ', "-");
        let heme_exe = temp(&format!("{safe_name}-heme"));
        let rust_src = temp(&format!("{safe_name}.rs"));
        let rust_exe = temp(&format!("{safe_name}-rust"));

        let module = parse(&case.heme).unwrap();
        typecheck(&module).unwrap();
        write_native_executable(&module, &heme_exe).unwrap();
        fs::write(&rust_src, &case.rust).unwrap();
        let rust_build = Command::new("rustc")
            .args(["-O", rust_src.to_str().unwrap(), "-o", rust_exe.to_str().unwrap()])
            .status()
            .expect("rustc comparator failed to start");
        assert!(rust_build.success(), "rustc comparator failed");

        for path in [&heme_exe, &rust_exe] { let _ = measure_once(path); }
        let mut heme_times = Vec::new();
        let mut rust_times = Vec::new();
        for _ in 0..rounds {
            heme_times.push(measure_once(&heme_exe));
            rust_times.push(measure_once(&rust_exe));
            rust_times.push(measure_once(&rust_exe));
            heme_times.push(measure_once(&heme_exe));
        }

        let heme_median = median(&mut heme_times);
        let rust_median = median(&mut rust_times);
        let heme_size = fs::metadata(&heme_exe).unwrap().len();
        let rust_size = fs::metadata(&rust_exe).unwrap().len();
        let ratio = heme_median.as_secs_f64() / rust_median.as_secs_f64();

        println!(
            "| {} | Heme direct x86-64 ELF | {:.3} ms | {} B | {:.2}× |",
            case.name,
            heme_median.as_secs_f64() * 1000.0,
            heme_size,
            ratio
        );
        println!(
            "| {} | Rust rustc -O | {:.3} ms | {} B | 1.00× |",
            case.name,
            rust_median.as_secs_f64() * 1000.0,
            rust_size
        );

        let _ = fs::remove_file(heme_exe);
        let _ = fs::remove_file(rust_src);
        let _ = fs::remove_file(rust_exe);
    }

    eprintln!("note: process creation is included; these are baseline honesty benchmarks, not broad performance claims");
}
