//! Laws, from syntax to proofs. Tests that run Lean are ignored by default,
//! like the other proofs in this repository.
use serde_json::Value;
use std::process::{Command, Output, Stdio};

fn heme(args: &[&str], source: &str) -> Output {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_heme"))
        .args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(source.as_bytes()).unwrap();
    child.wait_with_output().unwrap()
}

fn results(args: &[&str], source: &str) -> Vec<(String, String, String)> {
    let out = heme(args, source);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&out.stderr)));
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    report["results"].as_array().unwrap_or_else(|| panic!("{report}")).iter()
        .map(|r| (text(&r["name"]), text(&r["status"]), text(&r["detail"]) + &text(&r["error"]))).collect()
}

const FALSE: &str = "
fn sum(n: i32) -> i32 { if n <= 0 { 0 } else { n + sum(n - 1) } }
law off_by_one(n: i32) requires n >= 0 { 2 * sum(n) == n * n }
law absolute(x: i32) { (if x < 0 { -x } else { x }) >= 0 }
law divides(a: i32, b: i32) { a / b * b + a % b == a }
law floats(x: f64) { x + 0.0 == x }
law claim() { 1 == 2 }
";

#[test]
fn samples_refute_false_laws() {
    for (command, kind) in [("test", "is false"), ("prove", "it is false")] {
        if command == "prove" && std::env::var_os("LEAN").is_none() {
            continue;
        }
        let found = results(&[command, "-", "--json"], FALSE);
        let expected = [("n = 1", kind), ("x = -2147483648", kind), ("b = 0", "traps"), ("x = NaN", kind), ("", kind)];
        assert_eq!(found.len(), expected.len());
        for ((name, _, detail), (input, problem)) in found.iter().zip(expected) {
            assert!(detail.contains(input) && detail.contains(problem), "{name}: {detail}");
        }
    }
}

#[test]
fn laws_are_checked_but_never_compiled() {
    let program = "fn same<T>(x: T) -> T { x } fn main() -> i32 { 7 }";
    let with_law = format!("{program} law same_is_same(x: i64) {{ same(x) == x }}");
    let wasm = |source: &str| {
        let checked = heme::compiler::diagnostics::check_source("t.heme".as_ref(), source).unwrap();
        heme::compiler::compile_wasm(&checked.module).unwrap()
    };
    assert_eq!(wasm(program), wasm(&with_law));
    for (source, expected) in [
        ("law f(x: i32) { x + 1 }", "law f"),
        ("law f(x: i32) requires x { true }", "condition"),
        ("law f(x: i32) using g { true } law g(x: i32) { true }", "earlier"),
        ("law f(x: i32) { true } law f(x: i32) { true }", "law f"),
        ("fn g() -> i32 with console { 1 } law f(x: i32) { g() == x }", "console"),
    ] {
        let message = heme::compiler::diagnostics::check_source("t.heme".as_ref(), source).err().unwrap_or_else(|| panic!("{source}")).to_string();
        assert!(message.contains(expected), "{source}\n{message}");
    }
    // A program may still use the words of a law as names.
    let checked = heme::compiler::diagnostics::check_source("t.heme".as_ref(), "fn law(requires: i32) -> i32 { let using = requires; using } fn main() -> i32 { law(3) }");
    assert!(checked.is_ok());
}

#[test]
#[ignore = "requires the Lean toolchain pinned in proofs/lean-toolchain"]
fn lean_proves_the_fixture_and_the_library() {
    for file in ["tests/fixtures/laws.heme", "tests/fixtures/loops.heme", "lib/numbers.heme"] {
        for (name, status, detail) in results(&["prove", file, "--json"], "") {
            assert_eq!(status, "proved", "{name}: {detail}");
        }
    }
}

#[test]
fn number_theory_matches_simple_definitions() {
    let out = heme(&["test", "tests/fixtures/numbers.heme", "--fuel", "200000000"], "");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
#[ignore = "requires the Lean toolchain pinned in proofs/lean-toolchain"]
fn lean_never_accepts_a_false_or_partial_law() {
    let source = "
law rare(x: i32) { x * 7 != 123456789 }
law relies(x: i32) using rare { x * 7 != 123456789 }
law empty(x: i32) requires x > 5 && x < 3 { x == 9 }
fn spin(n: i32) -> i32 { if n == 0 { 0 } else { spin(n + 1) } }
law spins(n: i32) requires n == 0 { spin(n) == 0 }
fn total(n: i32) -> i32 { let mut t = 0; for i in 0..n { t += i; } t }
law loops(n: i32) requires n < 100 { total(n) >= 0 }
fn quotient(a: i32, b: i32) -> i32 { if a == 918273645 { a / b } else { 0 } }
law traps(a: i32, b: i32) { quotient(a, b) == quotient(a, b) }
";
    let found = results(&["prove", "-", "--json"], source);
    let expected = [
        ("refuted", "x = -1209496829"), ("unproved", "law rare"), ("proved", "no sample input"),
        ("unproved", "ends for every input"), ("unproved", "found no proof"), ("unproved", "divide by zero"),
    ];
    assert_eq!(found.len(), expected.len());
    for ((name, status, detail), (wanted, text)) in found.iter().zip(expected) {
        assert!(status == wanted && detail.contains(text), "{name}: {status} {detail}");
    }
}

/// Lean cannot check the translation itself. Compute values with the compiled
/// code, then ask Lean to prove that its definitions give the same ones.
#[test]
#[ignore = "requires the Lean toolchain pinned in proofs/lean-toolchain"]
fn lean_definitions_agree_with_compiled_code() {
    const FUNCTIONS: &str = "
fn mix(a: i32, b: i32) -> i32 {
  let mut x = a * 31 + (b ^ a);
  if b != 0 { x = x / b - a % b; }
  x += (a << b) ^ (a >> b) ^ (b >>> a);
  if x == 17 || (x & 1 == 0) == true { return -x; }
  let p = { low: x, high: (a, i64(b)) };
  p.low + i32(p.high.1 * 5000000000i64) - p.high.0
}
fn wide(a: i64, b: i64) -> i64 {
  let q = if b == 0i64 { a } else { a / b + a % b };
  (q << b) - (q >>> a) * (a >> b) | (b & ~a)
}
enum Step { Go({ x: i32, y: i32 }), Pair((i32, bool)), Stop }
fn pick(a: i32, b: i32) -> Step {
  if a > b { return Step::Go({ y: a, x: b }); }
  if a == b { Step::Stop } else { Step::Pair((b, a < 0)) }
}
fn checked(a: i32, b: i32) -> Result<i32, i32> { if b == 0 { Err(a) } else { Ok(a % b) } }
fn flow(a: i32, b: i32) -> Result<i32, i32> {
  let mut x = a;
  let y = { let x = b; x * 2 };
  if a > 3 { let y = 5; x += y; if b > 3 { x -= 1; let mut x = 9; x += 1; } else { return Ok(y); } }
  let r = checked(x, b)?;
  let s = match pick(x, r) {
    Go(p) if p.x > 100 => p.x - p.y,
    Go(q) => { let whole = q; whole.y }
    Pair(p) if p.1 => { x = p.0; -7 }
    _ => y,
  };
  Ok(s * 3 + x - (if r > 0 && x / r > 2 { 1 } else { 0 }))
}
fn flowed(a: i32, b: i32) -> i32 { match flow(a, b) { Ok(n) => n, Err(n) => n ^ 1431655765 } }
fn place(n: i32) -> i32 { if n < 0 { 0 } else { if n > 3 { 3 } else { n } } }
fn stored(a: i32, b: i32) -> i32 {
  let mut t = array(4, a);
  let i = place(a);
  let j = place(b);
  t[i] = b;
  let old = t[j];
  t[j] = old * 3 + t[3 - i];
  t[0] += t[i];
  let mut g = [[1, 2, 3], [a, b, old]];
  g[1][1] -= t[j];
  g[0][2] = g[1][1] ^ g[1][0];
  t[0] + 5 * t[1] + 7 * t[2] + 11 * t[3] + 13 * g[0][2] + 17 * g[1][1] + len(t) + len(g[1])
}
";
    let functions = FUNCTIONS.replace("(x & 1 == 0) == true", "(x & 1) == 0").replace("(b & ~a)", "(b & (a ^ -1i64))");
    let ints = [0i32, 1, -1, 3, -7, 31, 32, 33, 1000003, i32::MAX, i32::MIN];
    let longs = [0i64, 1, -1, 5, 63, 64, -4294967297, i64::MAX, i64::MIN];
    let mut cases = Vec::new();
    for a in ints { for b in ints { cases.push((format!("mix({a}, {b})"), "i32")); cases.push((format!("flowed({a}, {b})"), "i32")); cases.push((format!("stored({a}, {b})"), "i32")); } }
    for a in longs { for b in longs { cases.push((format!("wide({a}i64, {b}i64)"), "i64")); } }
    let mut source = functions.clone();
    for (i, (call, typ)) in cases.iter().enumerate() {
        source += &format!("fn case_{i}() -> {typ} {{ {call} }}\n");
    }
    let checked = heme::compiler::diagnostics::check_source("t.heme".as_ref(), &source).unwrap();
    let wasm = heme::compiler::compile_wasm(&checked.module).unwrap();
    let engine = wasmi::Engine::default();
    let module = wasmi::Module::new(&engine, &wasm[..]).unwrap();
    let mut store = wasmi::Store::new(&engine, ());
    let instance = wasmi::Linker::new(&engine).instantiate_and_start(&mut store, &module).unwrap();
    let mut laws = functions;
    for (chunk, group) in cases.chunks(41).enumerate() {
        let claims = group.iter().enumerate().map(|(i, (call, typ))| {
            let name = format!("case_{}", chunk * 41 + i);
            if *typ == "i32" {
                format!("{call} == {}", instance.get_typed_func::<(), i32>(&store, &name).unwrap().call(&mut store, ()).unwrap())
            } else {
                format!("{call} == {}i64", instance.get_typed_func::<(), i64>(&store, &name).unwrap().call(&mut store, ()).unwrap())
            }
        }).collect::<Vec<_>>();
        laws += &format!("law agrees_{chunk}() {{ {} }}\n", claims.join(" && "));
    }
    for (name, status, detail) in results(&["prove", "-", "--json"], &laws) {
        assert_eq!(status, "proved", "{name}: {detail}");
    }
}

/// Each program makes a claim that is false for some input, or that has no
/// value there. The Lean source must fail even without the samples.
const FALSE_LOOPS: &[(&str, &str)] = &[
    ("fn f(n: i32) -> i32 { let mut t = 0; for i in 0..10 { if i == 3 { break; } t += 1; } t } law l(n: i32) { f(n) == 10 }", "found no proof"),
    ("fn f(n: i32) -> i32 { let mut t = 0; for i in 0..4 invariant t == i { if i == 2 { continue; } t += 1; } t } law l(n: i32) { f(n) == 4 }", "keeps the loop invariant"),
    ("fn f(n: i32) -> i32 { let mut i = 0; while i < 10 { if i == n { return 7; } i += 1; } 0 } law l(n: i32) { f(n) == 0 }", "found no proof"),
    ("fn f(n: i32) -> i32 { let mut t = 0; for i in 0..n invariant t == i { t += 1; } t } law l(n: i32) { f(n) == n }", "found no proof"),
    ("fn f(n: i32) -> i32 { let mut t = 0; for i in 0..=n invariant t == i { t += 1; } t } law l(n: i32) requires n >= 0 { f(n) == n + 1 }", "keeps the loop invariant"),
    ("fn f(a: [i32], i: i32) -> i32 { a[i] } law l(a: [i32], i: i32) { f(a, i) == f(a, i) }", "inside its array"),
    ("fn f(a: [i32]) -> i32 { let mut t = 0; for i in 0..=len(a) { t += a[i] * 0; } t } law l(a: [i32]) { f(a) == f(a) }", "inside its array"),
    ("fn f(n: i32) -> i32 { len(array(n, 0)) } law l(n: i32) { f(n) == n }", "negative length"),
    ("fn f(n: i32) -> i32 { let mut i = 0; while true decreases 5 { i += 1; } i } law l(n: i32) { f(n) == 123 }", "ends for every input"),
    ("fn f(n: i32) -> i32 { let mut i = 0; while i < n invariant i == 0 { i += 1; } i } law l(n: i32) { f(n) == 0 }", "keeps the loop invariant"),
    ("fn f(n: i32) -> i32 { let mut i = 5; while i < n invariant i < 5 { i += 1; } i } law l(n: i32) { f(n) < 5 }", "when the loop starts"),
    ("fn f(n: i32) -> i32 requires n > 3 { n } law l(n: i32) { f(n) == n }", "requires condition"),
    ("fn f(n: i32) -> i32 { let mut a = array(3, 0); a[1] = n; a[0] } law l(n: i32) { f(n) == n }", "found no proof"),
    ("fn f(n: i32) -> i32 { for i in 0..3 { for j in 0..3 { if j == 1 { return 9; } } } 4 } law l(n: i32) { f(n) == 4 }", "leaves as it should"),
    ("fn f(n: i32) -> i32 { let mut t = 1; for i in 0..3 invariant t == 1 { let mut t = 5; t += 1; } t } law l(n: i32) { f(n) == 6 }", "found no proof"),
    ("fn f(n: i32) -> i32 { let mut a = [[1, 2], [3, 4]]; a[1][0] = n; a[0][0] } law l(n: i32) { f(n) == n }", "found no proof"),
];

#[test]
#[ignore = "requires the Lean toolchain pinned in proofs/lean-toolchain"]
fn lean_rejects_false_claims_about_loops() {
    let lean = std::env::var("LEAN").expect("set LEAN");
    let dir = std::env::temp_dir().join(format!("heme-false-loops-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let Some((i, (source, _))) = {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    FALSE_LOOPS.get(i).map(|case| (i, case))
                } {
                    let out = heme(&["prove", "-", "--lean"], source);
                    assert!(out.status.success(), "{source}\n{}", String::from_utf8_lossy(&out.stderr));
                    let path = dir.join(format!("{i}.lean"));
                    std::fs::write(&path, out.stdout).unwrap();
                    let run = Command::new(&lean).args(["-M", "4096"]).arg(&path).output().unwrap();
                    assert!(!run.status.success(), "Lean accepted {source}");
                }
            });
        }
    });
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn claims_are_checked_and_leave_no_trace() {
    let claimed = "fn f(a: [i32], n: i32) -> i32 requires n >= 0, len(a) > n {
        let mut t = 0;
        for i in 0..n invariant t <= i, all k in 0..i { a[k] == a[k] } { if a[i] > 0 { t += 1; } }
        while t > 100 invariant t > 0 decreases t { t -= 1; }
        loop decreases 1 { return t; }
        0
    }
    fn main() -> i32 { f([1, 0, 2, 5], 3) }";
    let plain = "fn f(a: [i32], n: i32) -> i32 {
        let mut t = 0;
        for i in 0..n { if a[i] > 0 { t += 1; } }
        while t > 100 { t -= 1; }
        loop { return t; }
        0
    }
    fn main() -> i32 { f([1, 0, 2, 5], 3) }";
    let wasm = |source: &str| {
        let checked = heme::compiler::diagnostics::check_source("t.heme".as_ref(), source).unwrap();
        heme::compiler::compile_wasm(&checked.module).unwrap()
    };
    assert_eq!(wasm(claimed), wasm(plain));
    for (source, expected) in [
        ("fn f(n: i32) -> i32 requires n { n }", "requires needs bool"),
        ("fn f(n: i32) -> i32 { while n > 0 invariant n { } n }", "invariant needs bool"),
        ("fn f(n: i32) -> i32 { while n > 0 decreases true { } n }", "decreases needs an i32 or i64"),
        ("fn f(n: i32) -> i32 { let mut t = 0; for i in 0..n { t += 1; } u }", "unknown variable u"),
    ] {
        let message = heme::compiler::diagnostics::check_source("t.heme".as_ref(), source).err().unwrap_or_else(|| panic!("{source}")).to_string();
        assert!(message.contains(expected), "{source}\n{message}");
    }
    // Tests run beside laws and claims.
    let both = format!("{claimed} law l(n: i32) {{ n == n }} fn test_f() -> bool {{ f([1, 0, 2, 5], 3) == 2 }}");
    let out = heme(&["test", "-"], &both);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    // An error after a claim still points at its own line.
    let late = "fn f(n: i32) -> i32 requires n > 0 {\n  let mut a = array(3, 0);\n  let b = a;\n  a[0] = 1;\n  b[0]\n}";
    let out = heme(&["check", "-", "--strict"], late);
    assert!(String::from_utf8_lossy(&out.stderr).contains(":4:"), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn quantifiers_run() {
    let source = "
fn test_all() -> bool { all k in 0..5 { k < 5 } && !(all k in 0..=5 { k < 5 }) && all k in 3..0 { false } }
fn test_any() -> bool { any k in 0..=5 { k == 5 } && !(any k in 0..5 { k == 5 }) && !(any k in 3..0 { true }) }
fn test_items() -> bool { let a = [3, 1, 2]; all x in a { x > 0 } && any x in a { x == 1 } }
fn test_nested() -> bool { all i in 0..4 { any j in 0..4 { i + j == 3 } } }
fn test_words() -> bool { let all = 1; let any = all; let invariant = any; invariant == 1 }
";
    let found = results(&["test", "-", "--json"], source);
    assert!(found.len() == 5 && found.iter().all(|(_, _, error)| error.is_empty()), "{found:?}");
    assert!(heme(&["test", "-"], source).status.success());
}
