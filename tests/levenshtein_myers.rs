use std::fs;
use std::path::PathBuf;
use std::process::Command;

use heme::compiler::{compile_wasm, parse, typecheck};
use heme::llvm::{compile_llvm_ir, write_llvm_executable};
use heme::native::write_native_executable;

fn temp_path(name: &str) -> PathBuf {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("heme-myers-test-{}-{nonce}-{name}", std::process::id()))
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

fn run_wasm_main(wasm: &[u8]) -> i32 {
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
    let instance = linker.instantiate_and_start(&mut store, &module).unwrap();
    let main = instance.get_func(&store, "main").unwrap();
    let mut results = [Val::I32(0)];
    main.call(&mut store, &[], &mut results).unwrap();
    match &results[0] {
        Val::I32(v) => *v,
        other => panic!("unexpected main result {other:?}"),
    }
}

fn classical_dp(a: &[u8], b: &[u8], n: usize) -> i32 {
    let mut prev: Vec<i32> = (0..=n as i32).collect();
    let mut cur = vec![0i32; n + 1];
    for i in 1..=n {
        cur[0] = i as i32;
        for j in 1..=n {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            let del = prev[j] + 1;
            let ins = cur[j - 1] + 1;
            let sub = prev[j - 1] + cost;
            cur[j] = del.min(ins).min(sub);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[n]
}

fn extract_fn_levenshtein_myers(src: &str) -> String {
    let start = src
        .find("fn levenshtein_myers(")
        .expect("missing fn levenshtein_myers in bench.heme");
    let end = src[start..]
        .find("\nfn run(")
        .expect("missing fn run in bench.heme");
    src[start..start + end].to_string()
}

fn extract_bench_strings(src: &str) -> (String, String) {
    let run_idx = src.find("fn run(").expect("missing fn run");
    let slice = &src[run_idx..];
    let q1 = slice.find('"').unwrap();
    let q2 = slice[q1 + 1..].find('"').unwrap() + q1 + 1;
    let q3 = slice[q2 + 1..].find('"').unwrap() + q2 + 1;
    let q4 = slice[q3 + 1..].find('"').unwrap() + q3 + 1;
    (slice[q1 + 1..q2].to_string(), slice[q3 + 1..q4].to_string())
}

struct Lcg(u64);
impl Lcg {
    fn next_u32(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 32) as u32
    }
    fn range(&mut self, bound: usize) -> usize {
        (self.next_u32() as usize) % bound
    }
}

fn make_ascii_string(rng: &mut Lcg, len: usize, alpha: usize) -> String {
    let mut out = String::with_capacity(len);
    for _ in 0..len {
        let ch = b'a' + (rng.range(alpha) as u8);
        out.push(ch as char);
    }
    out
}

#[test]
fn levenshtein_myers_matches_classical_dp_exhaustively() {
    let bench_src = fs::read_to_string("benchmarks/levenshtein_bitparallel_argv/bench.heme")
        .expect("read bench.heme");
    let myers_fn = extract_fn_levenshtein_myers(&bench_src);
    let (bench_a, bench_b) = extract_bench_strings(&bench_src);
    assert_eq!(bench_a.len(), 4096);
    assert_eq!(bench_b.len(), 4096);

    let mut rng = Lcg(0xDEADBEEF_12345678);
    let mut cases: Vec<(String, String, usize, i32)> = Vec::new();

    // 1. Word-boundary and edge lengths across deterministic patterns
    for &n in &[0usize, 1, 2, 3, 63, 64, 65, 127, 128, 129, 191, 192, 193, 255, 256] {
        // Identical
        let s = make_ascii_string(&mut rng, n, 26);
        cases.push((s.clone(), s, n, 0));

        // Completely disjoint (distance == n)
        let a = "a".repeat(n);
        let b = "b".repeat(n);
        cases.push((a, b, n, n as i32));

        // Shifted by 1 (tests diagonal shift + low distance)
        let s1 = make_ascii_string(&mut rng, n, 4);
        let s2 = if n > 0 {
            format!("{}{}", &s1[1..], &s1[..1])
        } else {
            String::new()
        };
        let exp = classical_dp(s1.as_bytes(), s2.as_bytes(), n);
        cases.push((s1, s2, n, exp));

        // Random binary alphabet (high match density)
        let r1 = make_ascii_string(&mut rng, n, 2);
        let r2 = make_ascii_string(&mut rng, n, 2);
        let exp = classical_dp(r1.as_bytes(), r2.as_bytes(), n);
        cases.push((r1, r2, n, exp));
    }

    // 2. 60 randomized edit-mutated pairs across lengths 1..=260 and varied edit rates
    for _ in 0..60 {
        let n = 1 + rng.range(260);
        let alpha = [2, 4, 10, 26][rng.range(4)];
        let a = make_ascii_string(&mut rng, n, alpha);
        let mut b_bytes = a.as_bytes().to_vec();
        let edits = rng.range(n + 1);
        for _ in 0..edits {
            let op = rng.range(3);
            let pos = rng.range(n);
            let ch = b'a' + (rng.range(alpha) as u8);
            if op == 0 {
                b_bytes[pos] = ch;
            } else if op == 1 {
                b_bytes.remove(pos);
                b_bytes.push(ch);
            } else {
                b_bytes.insert(pos, ch);
                b_bytes.pop();
            }
        }
        let b = String::from_utf8(b_bytes).unwrap();
        let exp = classical_dp(a.as_bytes(), b.as_bytes(), n);
        cases.push((a, b, n, exp));
    }

    // 2b. Adversarial cases exercising m > 256 (q=2 heuristic path), maximal diagonal shift,
    // prefix/suffix trimming, exact k boundaries, and loose-bound binary alphabet.
    for &(n, shift) in &[(64usize, 32usize), (65, 33), (128, 64), (129, 65), (300, 1), (300, 64), (300, 150)] {
        let a = make_ascii_string(&mut rng, n, 26);
        let tail = make_ascii_string(&mut rng, shift, 26);
        let b = format!("{}{}", &a[shift..], tail);
        let exp = classical_dp(a.as_bytes(), b.as_bytes(), n);
        cases.push((a.clone(), b.clone(), n, exp));
        cases.push((b, a, n, exp));
    }
    // Identical and shared-prefix/suffix strings with n = 350
    {
        let n = 350usize;
        let a = make_ascii_string(&mut rng, n, 26);
        cases.push((a.clone(), a.clone(), n, 0));
        let mut b_bytes = a.as_bytes().to_vec();
        for pos in [100usize, 150, 200, 220, 250] {
            b_bytes[pos] = if b_bytes[pos] == b'a' { b'b' } else { b'a' };
        }
        let b = String::from_utf8(b_bytes).unwrap();
        let exp = classical_dp(a.as_bytes(), b.as_bytes(), n);
        cases.push((a, b, n, exp));
    }
    // Loose q=2 bound (binary alphabet, n = 360) and disjoint (d == n)
    for &(n, alpha, edits) in &[(360usize, 2usize, 180usize), (360, 2, 40), (320, 26, 320)] {
        let a = make_ascii_string(&mut rng, n, alpha);
        let mut b_bytes = a.as_bytes().to_vec();
        for _ in 0..edits {
            let op = rng.range(3);
            let pos = rng.range(n);
            let ch = b'a' + (rng.range(alpha) as u8);
            if op == 0 {
                b_bytes[pos] = ch;
            } else if op == 1 {
                b_bytes.remove(pos);
                b_bytes.push(ch);
            } else {
                b_bytes.insert(pos, ch);
                b_bytes.pop();
            }
        }
        let b = String::from_utf8(b_bytes).unwrap();
        let exp = classical_dp(a.as_bytes(), b.as_bytes(), n);
        cases.push((a, b, n, exp));
    }

    // Build Heme harness running all edge/random/adversarial cases and returning 0 on exact match,
    // or (case_index + 1) on the first mismatch.
    let mut harness = String::new();
    harness.push_str(&myers_fn);
    harness.push_str("\n\nfn main() -> i32 {\n");
    for (idx, (a, b, n, exp)) in cases.iter().enumerate() {
        harness.push_str(&format!(
            "  if levenshtein_myers(\"{a}\", \"{b}\", {n}) != {exp} {{ return {}; }} else {{ 0 }};\n",
            idx + 1
        ));
    }
    harness.push_str("  0\n}\n");

    let module = parse(&harness).expect("parse small-case harness");
    typecheck(&module).expect("typecheck small-case harness");

    // Verify WASM execution via wasmi
    let wasm = compile_wasm(&module).expect("compile wasm");
    wasmparser::validate(&wasm).expect("validate wasm");
    let wasm_res = run_wasm_main(&wasm);
    assert_eq!(wasm_res, 0, "WASM mismatch on case index {}", wasm_res - 1);

    // Verify native ELF execution
    let native_bin = temp_path("myers-small-native");
    write_native_executable(&module, &native_bin).expect("write native");
    let native_res = run_with_args(&native_bin, &[]);
    let _ = fs::remove_file(&native_bin);
    assert_eq!(native_res, 0, "Native ELF mismatch on case index {}", native_res - 1);

    // Verify LLVM IR (and execute if clang is available)
    let ir = compile_llvm_ir(&module).expect("compile llvm ir");
    assert!(ir.contains("target triple"));
    if Command::new("clang").arg("--version").output().is_ok() {
        let llvm_bin = temp_path("myers-small-llvm");
        write_llvm_executable(&module, &llvm_bin).expect("write llvm");
        let llvm_res = run_with_args(&llvm_bin, &[]);
        let _ = fs::remove_file(&llvm_bin);
        let _ = fs::remove_file(llvm_bin.with_extension("ll"));
        assert_eq!(llvm_res, 0, "LLVM mismatch on case index {}", llvm_res - 1);
    }

    // 3. Verify exact full (unmasked) distances on benchmark strings A and B across prefix lengths up to 4096
    let prefix_lens = [0usize, 1, 16, 63, 64, 65, 128, 256, 512, 1024, 4096];
    let mut prefix_harness = String::new();
    prefix_harness.push_str(&myers_fn);
    prefix_harness.push_str("\n\nfn main() -> i32 {\n");
    prefix_harness.push_str(&format!("  let a = \"{bench_a}\";\n"));
    prefix_harness.push_str(&format!("  let b = \"{bench_b}\";\n"));
    for (idx, &n) in prefix_lens.iter().enumerate() {
        let exp = classical_dp(bench_a.as_bytes(), bench_b.as_bytes(), n);
        if n == 4096 {
            assert_eq!(exp, 348, "expected canonical distance 348 for n=4096");
        }
        prefix_harness.push_str(&format!(
            "  if levenshtein_myers(a, b, {n}) != {exp} {{ return {}; }} else {{ 0 }};\n",
            idx + 1
        ));
    }
    prefix_harness.push_str("  0\n}\n");

    let prefix_mod = parse(&prefix_harness).expect("parse prefix harness");
    typecheck(&prefix_mod).expect("typecheck prefix harness");

    let prefix_wasm = compile_wasm(&prefix_mod).expect("compile prefix wasm");
    wasmparser::validate(&prefix_wasm).expect("validate prefix wasm");
    assert_eq!(run_wasm_main(&prefix_wasm), 0, "WASM prefix mismatch");

    let prefix_bin = temp_path("myers-prefix-native");
    write_native_executable(&prefix_mod, &prefix_bin).expect("write prefix native");
    let prefix_res = run_with_args(&prefix_bin, &[]);
    let _ = fs::remove_file(&prefix_bin);
    assert_eq!(prefix_res, 0, "Native ELF prefix mismatch at index {}", prefix_res - 1);
}
