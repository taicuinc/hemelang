use heme::compiler::{
    diagnostics::{check_file, check_source},
    ownership::Policy,
};
use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn strict() -> Policy {
    Policy {
        strict: true,
        ..Policy::default()
    }
}

fn check(code: &str, expected: Option<&str>) {
    let program = check_source(Path::new("example.heme"), code)
        .unwrap_or_else(|e| panic!("ordinary checking failed: {e}\n{code}"));
    match (program.enforce(&strict()), expected) {
        (Ok(()), None) => (),
        (Err(issue), Some(code)) => {
            assert_eq!(issue.code_and_help().0, code, "{issue}");
            let diagnostic: Value = serde_json::from_str(&issue.to_json()).unwrap();
            assert_eq!(diagnostic["code"], code);
            assert!(diagnostic["help"].as_str().unwrap().len() > 10);
            assert!(issue.position.is_some() || issue.phase == "policy");
        }
        (got, expected) => panic!("expected {expected:?}, got {got:?} from {code}"),
    }
}

const PRELUDE: &str = "
fn take(xs: [mut i32]) -> i32 { xs[0] }
fn read(xs: [i32]) -> i32 { xs[0] }
fn bump(xs: &mut [mut i32]) -> unit { xs[0] = xs[0]+1; }
fn pass(xs: [mut i32]) -> [mut i32] { xs }
fn view(xs: [i32]) -> [i32] { xs }
fn pair(a: [i32], b: [mut i32]) -> i32 { a[0]+b[0] }
enum Boxed { Empty, Value([mut i32]) }
";

fn body(src: &str) -> String {
    format!("{PRELUDE}fn test(flag: bool) -> i32 {{ let mut xs = array(2, 3); {src} }}")
}

#[test]
fn reachable_paths_and_composites_preserve_unique_ownership() {
    for src in [
        "let ys = xs; xs[0]",
        "let ys = xs; xs[0] = 4; 0",
        "let ys = xs; bump(&mut xs); 0",
        "if flag { take(xs); } xs[0]",
        "if flag { take(xs); } else { xs = array(1,1); } len(xs)",
        "if flag && take(xs) == 1 { return 0; } read(xs)",
        "let p = tuple(xs, 2); xs[0]",
        "let p = { x: xs }; let a = p.x; p.x[0]",
        "let block = [xs, xs]; 0",
        "let b = Boxed::Value(xs); let n = match b { Boxed::Empty => { 0 } Boxed::Value(y) => { take(y) } }; xs[0] + n",
        "let ys = xs; let zs = par_map i in 0..2 { xs[i] }; zs[0]",
        "let v = view(xs); xs[0] = 8; v[0]",
        "let ys = xs; while flag { xs = array(3,0); } xs[0]",
        "while flag { take(xs); break; } read(xs)",
    ] {
        check(&body(src), Some("H0210"));
    }
    for src in [
        "let ys = xs; xs = array(2,3); xs[0]+ys[1]",
        "if flag { return take(xs); } read(xs)",
        "if flag { take(xs); xs = array(2,4); } xs[0]",
        "if flag { let r = &xs; let n = r[0]; } bump(&mut xs); take(xs)",
        "for i in 0..2 { xs = pass(xs); } read(xs)",
        "for i in 0..2 { let local = array(1,4); take(local); } xs[0]",
        "for x in xs { let n = x; } bump(&mut xs); xs[0]",
        "let y = if flag { xs } else { array(1,1) }; read(y) + take(y)",
        "let z = par_map i in 0..2 { xs[i] }; bump(&mut xs); z[0] + xs[0]",
        "let z = par_map i in 0..2 { array(1,i) }; z[0][0]+z[1][0]",
        "let s = Boxed::Value(xs); match s { Boxed::Empty => { 0 } Boxed::Value(y) => { take(y) } }",
        "while flag { if read(xs)==1 { return take(xs); } xs = pass(xs); } xs[0]",
        "let ys = xs; if flag { xs = array(1,1); } else { xs = ys; } take(xs)",
    ] {
        check(&body(src), None);
    }
}

#[test]
fn moves_and_loans_overlap_ancestors_but_leave_siblings_available() {
    let source = |s: &str| {
        body(&format!(
            "let mut p = {{a:xs, b:tuple(array(2,1),array(2,2)), n:7}}; {s}"
        ))
    };
    for src in [
        "let a = p.a; let b = p.b.0; take(a) + take(b) + take(p.b.1) + p.n",
        "let b = p.b.0; bump(&mut p.b.1); take(p.a) + p.b.1[0]",
        "let loan = &p.b.0; let c = p.b.1; loan[0] + take(c)",
        "let loan = &mut p.b.0; let c = p.b.1; bump(loan); take(c)",
        "if flag { take(p.a); } else { take(p.b.0); } take(p.b.1)",
        "take(p.b.0); if flag { p = {a:array(1,2), b:tuple(array(1,3),array(1,4)), n:9}; } take(p.b.1)",
        "take(p.a); p = {a:array(1,1), b:p.b, n:p.n}; take(p.a)+take(p.b.0)",
        "pair(p.b.0,p.b.1)",
        "p.b.0[0] = take(p.b.1); p.b.0[0]",
        "for x in p.a { bump(&mut p.b.0); } take(p.b.0)",
        "while flag { take(p.b.0); break; } take(p.b.1)",
    ] {
        check(&source(src), None);
    }
    for (src, code) in [
        ("take(p.b.0); take(p.b.0)", "H0210"),
        ("take(p.b.0); let whole=p.b; 0", "H0210"),
        ("take(p.b.0); let whole=p; 0", "H0210"),
        ("let pair=p.b; take(p.b.1)", "H0210"),
        (
            "if flag { take(p.a); } else { take(p.b.1); } take(p.a)",
            "H0210",
        ),
        (
            "if flag { take(p.a); } else { take(p.b.1); } take(p.b.1)",
            "H0210",
        ),
        ("while flag { take(p.b.1); break; } let y=p.b; 0", "H0210"),
        ("let loan=&p.b.0; let r=p.b; 0", "H0211"),
        ("let loan=&p; let r=loan.b.0; 0", "H0211"),
        ("let loan=&mut p.b; let r=loan.0; 0", "H0211"),
        ("let loan=&p.b; take(p.b.1)", "H0211"),
        ("while flag { take(p.b.1); } 0", "H0212"),
        (
            "take(p.a); while flag { take(p.b.1); continue; } 0",
            "H0212",
        ),
    ] {
        check(&source(src), Some(code));
    }
}

#[test]
fn loans_cannot_be_invalidated_or_saved_past_their_lifetime() {
    for (src, code) in [
        ("let view = &xs; take(xs)", "H0211"),
        (
            "let r = { a: xs }; let loan = &r; let escaped = loan.a; 0",
            "H0211",
        ),
        (
            "let r = { a: xs }; let loan = &r.a; let moved = r; 0",
            "H0211",
        ),
        ("pair(xs,xs)", "H0211"),
        ("xs[0] = take(xs); 0", "H0211"),
        ("let z = xs[take(xs)]; z", "H0211"),
        ("for x in xs { bump(&mut xs); } 0", "H0211"),
        ("while flag { take(xs); } 0", "H0212"),
        ("while flag { if flag { take(xs); continue; } } 0", "H0212"),
        ("let r = array(3, xs); 0", "H0213"),
        ("let r = par_map i in 0..3 { xs }; r[2][0]", "H0214"),
        ("let v = [xs]; let w = v[0]; 0", "H0215"),
    ] {
        check(&body(src), Some(code));
    }
}

#[test]
fn policy_covers_every_declaration_and_standard_helpers() {
    for code in [
        "fn unchecked(x: ptr) -> i32 { 0 }",
        "foreign \"C\" fn read(x:i32) -> i32; fn main() -> i32 { 0 }",
        "fn unused() -> unit with memory {}",
        "fn unused() -> unit with ffi {}",
        "fn nested(x: { p: (ptr, i64) }) -> unit {}",
        "fn nested(x: [[mut i32]]) -> unit {}",
    ] {
        check(code, Some("H0200"));
    }
    for path in [
        "examples/start.heme",
        "examples/hcat.heme",
        "lib/io.heme",
        "lib/math.heme",
        "lib/decimal.heme",
        "lib/number.heme",
        "lib/integer.heme",
        "lib/text.heme",
        "lib/float32.heme",
        "lib/adler32.heme",
        "lib/crc32.heme",
    ] {
        check_file(Path::new(path))
            .unwrap()
            .enforce(&strict())
            .unwrap();
    }
}

#[test]
fn policy_survives_imports_targets_and_a_warm_run_cache() {
    let tmp = std::env::temp_dir().join(format!("heme-policy-{}", std::process::id()));
    fs::create_dir_all(&tmp).unwrap();
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_heme"))
            .current_dir(&tmp)
            .env("TMPDIR", &tmp)
            .args(args)
            .output()
            .unwrap()
    };
    fs::write(
        tmp.join("main.heme"),
        "import \"part\"; fn main() -> i32 { f() }",
    )
    .unwrap();
    fs::write(
        tmp.join("part.heme"),
        "fn f() -> i32 {\n  let buf = array(4, 0);\n  let next = buf;\n  buf[0]\n}\n",
    )
    .unwrap();
    for _ in 0..2 {
        assert!(
            cli(&["run", "main.heme", "--backend", "llvm"])
                .status
                .success()
        );
    }
    let error = cli(&["check", "main.heme", "--strict", "--json"]);
    let json: Value = serde_json::from_slice(&error.stdout).unwrap();
    assert_eq!(json["diagnostics"][0]["code"], "H0210");
    assert_eq!(json["diagnostics"][0]["line"], 4);
    assert!(
        json["diagnostics"][0]["file"]
            .as_str()
            .unwrap()
            .ends_with("part.heme")
    );
    for cmd in [
        "check",
        "run",
        "build",
        "native",
        "llvm",
        "llvm-ir",
        "component",
        "wit",
        "compile",
    ] {
        let result = cli(&[cmd, "main.heme", "--strict"]);
        assert_eq!(result.status.code(), Some(1), "{cmd} {result:?}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("moved value buf"),
            "{cmd} {result:?}"
        );
    }
    fs::write(
        tmp.join("part.heme"),
        "fn f() -> i32 { 0 } fn unused() -> i32 with fs { 0 }",
    )
    .unwrap();
    assert!(
        cli(&["check", "main.heme", "--allow", "fs"])
            .status
            .success()
    );
    assert_eq!(
        cli(&["check", "main.heme", "--allow", "pure"])
            .status
            .code(),
        Some(1)
    );
    assert_eq!(
        cli(&["run", "main.heme", "--allow", "console"])
            .status
            .code(),
        Some(1)
    );
    assert_eq!(
        cli(&["build", "main.heme", "--strict", "--link", "x.o"])
            .status
            .code(),
        Some(1)
    );
    for args in [
        &["--allow", "ffs"][..],
        &["--allow", "fs,fs"],
        &["--strict", "--strict"],
    ] {
        let mut flags = vec!["check", "main.heme"];
        flags.extend_from_slice(args);
        assert_eq!(cli(&flags).status.code(), Some(2));
    }
    fs::remove_dir_all(tmp).unwrap();
}

#[test]
#[ignore = "requires the Lean toolchain pinned in proofs/lean-toolchain"]
fn lean_projection_rules_match_branches_breaks_loans_and_loop_back_edges() {
    let lean = Command::new(std::env::var_os("LEAN").unwrap_or_else(|| "lean".into()))
        .current_dir("proofs")
        .args(["-DwarningAsError=true", "--run", "Ownership.lean"])
        .output()
        .unwrap();
    assert!(lean.status.success(), "{lean:?}");
    let fresh = "{a:array(1,0), b:tuple(array(1,1),array(1,2)), c:array(1,3)}";
    let program =
        |body: String| format!("fn trial(flag:bool)->i32 {{ let mut p={fresh}; {body} 0 }}");
    let paths = ["p", "p.a", "p.b", "p.b.0", "p.b.1", "p.c"];
    let mut seen = std::collections::BTreeSet::new();
    for line in String::from_utf8(lean.stdout).unwrap().lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        let &[a, b, p, allowed, restored, disjoint, falls_through] = fields.as_slice() else {
            panic!("malformed Lean row: {line}");
        };
        let path = |index: &str| paths[index.parse::<usize>().unwrap()];
        let (a, b, p) = (path(a), path(b), path(p));
        assert!(seen.insert((a, b, p)));
        let moved = (!allowed.parse::<bool>().unwrap()).then_some("H0210");
        check(
            &program(format!(
                "if flag {{ let x={a}; }} else {{ let y={b}; }} let z={p};"
            )),
            moved,
        );
        for branches in [
            format!("if flag {{ let x={a}; return 1; }} else {{ let y={b}; }}"),
            format!("if flag {{ let y={b}; }} else {{ let x={a}; return 1; }}"),
        ] {
            check(
                &program(format!("{branches} let z={p};")),
                (!falls_through.parse::<bool>().unwrap()).then_some("H0210"),
            );
        }
        // The two possible exit states are the unentered loop and the break.
        check(
            &program(format!(
                "let x={a}; while flag {{ p={fresh}; let y={b}; break; }} let z={p};"
            )),
            moved,
        );
        if p == "p" {
            for back in ["", "continue;"] {
                check(
                    &program(format!(
                        "let x={a}; while flag {{ p={fresh}; let y={b}; {back} }}"
                    )),
                    (!restored.parse::<bool>().unwrap()).then_some("H0212"),
                );
            }
            check(
                &program(format!("let loan=&{a}; let x={b};")),
                (!disjoint.parse::<bool>().unwrap()).then_some("H0211"),
            );
        }
    }
    assert_eq!(seen.len(), paths.len().pow(3));
}

#[test]
fn named_loans_are_reborrowed_after_nested_calls_complete() {
    let prelude = r#"
        type State = { data: [mut i32] };
        fn next(s: &mut State) -> i32 {
            s.data[0] = s.data[0] + 1;
            s.data[0]
        }
        fn put(s: &mut State, value: i32) -> i32 { s.data[0] = value; value }
        fn read(s: &State, value: i32) -> i32 { s.data[0] + value }
        fn two(s: &mut State, t: &mut State) -> i32 { next(s) + next(t) }
        fn both(s: &mut State, t: &State) -> i32 { next(s) + t.data[0] }
        fn part(s: &mut State, t: &[i32]) -> i32 { next(s) + t[0] }
    "#;
    check(
        &format!("{prelude} fn f(s: &mut State) -> i32 {{ put(s, read(s, next(s)) + s.data[0]) }}"),
        None,
    );
    for expr in ["two(s, s)", "both(s, s)", "part(s, &s.data)"] {
        let code = format!("{prelude} fn f(s: &mut State) -> i32 {{ {expr} }}");
        let error = check_source(Path::new("aliased.heme"), &code)
            .err()
            .unwrap();
        assert!(error.message.contains("borrow"), "{error}");
    }
    let code = format!(
        "{prelude} fn f() -> i32 {{ let mut s = {{data: array(1, 0)}}; put(&mut s, next(&mut s)) }}"
    );
    assert!(check_source(Path::new("explicit.heme"), &code).is_err());
}
