use std::fs;
use std::path::PathBuf;
use std::process::Command;

use heme::compiler::{compile_wasm, parse, typecheck};
use heme::llvm::{compile_llvm_ir, write_llvm_executable, write_llvm_executable_with_cpu};
use heme::native::compile_native_elf;

fn temp_path(name: &str) -> PathBuf {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("heme-simd-test-{}-{nonce}-{name}", std::process::id()))
}

fn run_bin(path: &PathBuf) -> std::process::Output {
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

#[test]
fn i64x4_all_ops_deterministic_baseline_and_native() {
    let src = r#"
fn shift_insert0(v: i64x4, x: i64) -> i64x4 {
  i64x4_replace(i64x4_shuffle(v, v, 0, 0, 1, 2), 0, x)
}

fn shift_carry3(v: i64x4, prev: i64x4) -> i64x4 {
  i64x4_shuffle(v, prev, 7, 0, 1, 2)
}

fn main() -> i32 {
  let a = i64x4_new(10i64, -20i64, 30i64, -40i64);
  let b = i64x4_splat(5i64);

  let sum = a + b;
  if i64x4_extract(sum, 0) != 15i64 { return 1; } else { 0 };
  if i64x4_extract(sum, 1) != -15i64 { return 2; } else { 0 };
  if i64x4_extract(sum, 2) != 35i64 { return 3; } else { 0 };
  if i64x4_extract(sum, 3) != -35i64 { return 4; } else { 0 };

  let diff = a - b;
  if i64x4_extract(diff, 0) != 5i64 { return 5; } else { 0 };
  if i64x4_extract(diff, 3) != -45i64 { return 6; } else { 0 };

  # Bitwise ops & select
  let all1 = i64x4_splat(-1i64);
  let mask = i64x4_new(-1i64, 0i64, 15i64, -1i64);
  let sel = i64x4_select(mask, a, b);
  if i64x4_extract(sel, 0) != 10i64 { return 7; } else { 0 };
  if i64x4_extract(sel, 1) != 5i64 { return 8; } else { 0 };
  if i64x4_extract(sel, 2) != ((15i64 & 30i64) | ((15i64 ^ -1i64) & 5i64)) { return 9; } else { 0 };
  if i64x4_extract(sel, 3) != -40i64 { return 10; } else { 0 };

  # Shifts: scalar shift count and vector shift count, including >= 64 wrap (& 63)
  let shl1 = a << 1i64;
  if i64x4_extract(shl1, 0) != 20i64 { return 11; } else { 0 };
  let shl65 = a << 65i64;
  if i64x4_extract(shl65, 0) != 20i64 { return 12; } else { 0 };

  let lshr = i64x4_splat(-1i64) >>> 63i64;
  if i64x4_extract(lshr, 0) != 1i64 { return 13; } else { 0 };
  if i64x4_extract(lshr, 3) != 1i64 { return 14; } else { 0 };

  let ashr = i64x4_new(-8i64, 8i64, -1i64, 0i64) >> i64x4_new(1i64, 2i64, 63i64, 3i64);
  if i64x4_extract(ashr, 0) != -4i64 { return 15; } else { 0 };
  if i64x4_extract(ashr, 1) != 2i64 { return 16; } else { 0 };
  if i64x4_extract(ashr, 2) != -1i64 { return 17; } else { 0 };

  # Shuffle, replace, and TB8 carry helpers
  let si = shift_insert0(i64x4_new(100i64, 200i64, 300i64, 400i64), 7i64);
  if i64x4_extract(si, 0) != 7i64 { return 18; } else { 0 };
  if i64x4_extract(si, 1) != 100i64 { return 19; } else { 0 };
  if i64x4_extract(si, 2) != 200i64 { return 20; } else { 0 };
  if i64x4_extract(si, 3) != 300i64 { return 21; } else { 0 };

  let sc = shift_carry3(i64x4_new(1i64, 2i64, 3i64, 4i64), i64x4_new(10i64, 20i64, 30i64, 99i64));
  if i64x4_extract(sc, 0) != 99i64 { return 22; } else { 0 };
  if i64x4_extract(sc, 1) != 1i64 { return 23; } else { 0 };
  if i64x4_extract(sc, 2) != 2i64 { return 24; } else { 0 };
  if i64x4_extract(sc, 3) != 3i64 { return 25; } else { 0 };

  # Signmask (bit k = sign bit of lane k)
  let sm = i64x4_signmask(a);
  # a = (10, -20, 30, -40) -> lanes 1 and 3 negative -> binary 1010 = 10
  if sm != 10 { return 26; } else { 0 };
  if i64x4_signmask(all1) != 15 { return 27; } else { 0 };
  if i64x4_signmask(i64x4_splat(0i64)) != 0 { return 28; } else { 0 };

  # Load & store on mutable i64 slice
  let mut buf = array(8, 0i64);
  i64x4_store(buf, 2, i64x4_new(11i64, 22i64, 33i64, 44i64));
  let loaded = i64x4_load(buf, 2);
  if i64x4_extract(loaded, 0) != 11i64 { return 29; } else { 0 };
  if i64x4_extract(loaded, 1) != 22i64 { return 30; } else { 0 };
  if i64x4_extract(loaded, 2) != 33i64 { return 31; } else { 0 };
  if i64x4_extract(loaded, 3) != 44i64 { return 32; } else { 0 };

  # Array of i64x4 values
  let mut vecs = array(2, i64x4_splat(0i64));
  vecs[1] = loaded ^ all1;
  if i64x4_extract(vecs[1], 0) != (11i64 ^ -1i64) { return 33; } else { 0 };
  if i64x4_extract(vecs[1], 3) != (44i64 ^ -1i64) { return 34; } else { 0 };

  0
}
"#;

    let module = parse(src).expect("parse simd test");
    typecheck(&module).expect("typecheck simd test");

    let ir = compile_llvm_ir(&module).expect("compile llvm ir");
    assert!(ir.contains("<4 x i64>"), "expected <4 x i64> in LLVM IR");
    assert!(ir.contains("shufflevector <4 x i64>"), "expected shufflevector in LLVM IR");

    // 1. Portable baseline (no -march=native; deterministic SSE2 legalization on x86-64)
    let bin_base = temp_path("i64x4-base");
    write_llvm_executable(&module, &bin_base).expect("compile baseline llvm");
    let out_base = run_bin(&bin_base);
    let _ = fs::remove_file(&bin_base);
    let _ = fs::remove_file(bin_base.with_extension("ll"));
    assert_eq!(out_base.status.code(), Some(0), "baseline SSE2 fallback failed");

    // 2. Native CPU target (-march=native; AVX2 on this VM)
    let bin_native = temp_path("i64x4-native");
    write_llvm_executable_with_cpu(&module, &bin_native, Some("native"))
        .expect("compile native llvm");
    let out_native = run_bin(&bin_native);
    let _ = fs::remove_file(&bin_native);
    let _ = fs::remove_file(bin_native.with_extension("ll"));
    assert_eq!(out_native.status.code(), Some(0), "native CPU lowering failed");
}

#[test]
fn i64x4_load_bounds_check_aborts() {
    let src = r#"
fn main() -> i32 {
  let buf = array(5, 0i64);
  let v = i64x4_load(buf, 2);
  i32(i64x4_extract(v, 0))
}
"#;
    let module = parse(src).expect("parse");
    typecheck(&module).expect("typecheck");
    let bin = temp_path("i64x4-oob");
    write_llvm_executable(&module, &bin).expect("compile");
    let out = run_bin(&bin);
    let _ = fs::remove_file(&bin);
    let _ = fs::remove_file(bin.with_extension("ll"));
    assert!(!out.status.success(), "out-of-bounds i64x4_load must abort");
}

#[test]
fn i64x4_rejected_cleanly_by_wasm_and_native_backends() {
    let src = r#"
fn main() -> i32 {
  let v = i64x4_splat(1i64);
  i32(i64x4_extract(v, 0))
}
"#;
    let module = parse(src).expect("parse");
    typecheck(&module).expect("typecheck");

    let wasm_err = compile_wasm(&module).unwrap_err().to_string();
    assert!(wasm_err.contains("i64x4"), "unexpected wasm error: {wasm_err}");

    let native_err = compile_native_elf(&module).unwrap_err().to_string();
    assert!(native_err.contains("i64x4"), "unexpected native error: {native_err}");
}

#[test]
fn i64x4_typecheck_errors() {
    let bad_lane = r#"
fn main() -> i32 {
  let v = i64x4_splat(1i64);
  i32(i64x4_extract(v, 4))
}
"#;
    assert!(typecheck(&parse(bad_lane).unwrap()).is_err());

    let dynamic_lane = r#"
fn main() -> i32 {
  let k = 1;
  let v = i64x4_splat(1i64);
  i32(i64x4_extract(v, k))
}
"#;
    assert!(typecheck(&parse(dynamic_lane).unwrap()).is_err());

    let bad_shuffle = r#"
fn main() -> i32 {
  let v = i64x4_splat(1i64);
  let w = i64x4_shuffle(v, v, 0, 1, 2, 8);
  i32(i64x4_extract(w, 0))
}
"#;
    assert!(typecheck(&parse(bad_shuffle).unwrap()).is_err());

    let immut_store = r#"
fn helper(s: [i64]) -> unit {
  i64x4_store(s, 0, i64x4_splat(1i64));
}
fn main() -> i32 { 0 }
"#;
    assert!(typecheck(&parse(immut_store).unwrap()).is_err());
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
        out.push((b'a' + (rng.range(alpha) as u8)) as char);
    }
    out
}

#[test]
fn heme_simd_tb8_myers_matches_classical_dp_oracle() {
    let tb8_src = fs::read_to_string("benchmarks/levenshtein_bitparallel_argv/bench_simd_tb8.heme")
        .expect("read bench_simd_tb8.heme");
    let run_idx = tb8_src.find("\nfn run(").expect("missing fn run");
    let tb8_fns = &tb8_src[..run_idx];

    let slice = &tb8_src[run_idx..];
    let q1 = slice.find('"').unwrap();
    let q2 = slice[q1 + 1..].find('"').unwrap() + q1 + 1;
    let q3 = slice[q2 + 1..].find('"').unwrap() + q2 + 1;
    let q4 = slice[q3 + 1..].find('"').unwrap() + q3 + 1;
    let bench_a = &slice[q1 + 1..q2];
    let bench_b = &slice[q3 + 1..q4];

    let mut rng = Lcg(0xCAFEBABE_98765432);
    let mut cases: Vec<(String, String, usize, i32)> = Vec::new();

    // Word-boundary, multi-band (4/8/9+ blocks), and carry-cascade shift cases
    for &n in &[0usize, 1, 2, 63, 64, 65, 128, 192, 256, 320, 512, 600] {
        let s = make_ascii_string(&mut rng, n, 26);
        cases.push((s.clone(), s, n, 0));
        cases.push(("a".repeat(n), "b".repeat(n), n, n as i32));
        if n >= 64 {
            let shift = (n / 3).max(1);
            let a = make_ascii_string(&mut rng, n, 4);
            let tail = make_ascii_string(&mut rng, shift, 4);
            let b = format!("{}{}", &a[shift..], tail);
            let exp = classical_dp(a.as_bytes(), b.as_bytes(), n);
            cases.push((a.clone(), b.clone(), n, exp));
            cases.push((b, a, n, exp));
        }
    }

    // 60 randomized edit-mutated pairs across lengths 1..=600 (exercises 4-block, 8-block, and scalar paths)
    for _ in 0..60 {
        let n = 1 + rng.range(600);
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

    let mut harness = String::new();
    harness.push_str(tb8_fns);
    harness.push_str("\n\nfn main() -> i32 {\n");
    for (idx, (a, b, n, exp)) in cases.iter().enumerate() {
        harness.push_str(&format!(
            "  if levenshtein_myers_tb8(\"{a}\", \"{b}\", {n}) != {exp} {{ return {}; }} else {{ 0 }};\n",
            idx + 1
        ));
    }
    // Also verify benchmark prefixes up to full 4096 (d=348)
    harness.push_str(&format!("  let ba = \"{bench_a}\";\n  let bb = \"{bench_b}\";\n"));
    for (idx, &n) in [0usize, 1, 64, 128, 256, 512, 1024, 4096].iter().enumerate() {
        let exp = classical_dp(bench_a.as_bytes(), bench_b.as_bytes(), n);
        harness.push_str(&format!(
            "  if levenshtein_myers_tb8(ba, bb, {n}) != {exp} {{ return {}; }} else {{ 0 }};\n",
            100 + idx
        ));
    }
    harness.push_str("  0\n}\n");

    let module = parse(&harness).expect("parse tb8 oracle harness");
    typecheck(&module).expect("typecheck tb8 oracle harness");

    // Verify deterministic portable baseline (SSE2 fallback)
    let bin_base = temp_path("tb8-oracle-base");
    write_llvm_executable(&module, &bin_base).expect("compile tb8 baseline");
    let out_base = run_bin(&bin_base);
    let _ = fs::remove_file(&bin_base);
    let _ = fs::remove_file(bin_base.with_extension("ll"));
    assert_eq!(out_base.status.code(), Some(0), "TB8 baseline SSE2 oracle mismatch: {:?}", out_base.status.code());

    // Verify native AVX2 lowering
    let bin_native = temp_path("tb8-oracle-native");
    write_llvm_executable_with_cpu(&module, &bin_native, Some("native")).expect("compile tb8 native");
    let out_native = run_bin(&bin_native);
    let _ = fs::remove_file(&bin_native);
    let _ = fs::remove_file(bin_native.with_extension("ll"));
    assert_eq!(out_native.status.code(), Some(0), "TB8 native AVX2 oracle mismatch: {:?}", out_native.status.code());
}
