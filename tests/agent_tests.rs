use serde_json::Value;
use std::{
    io::Write,
    process::{Command, Stdio},
};

fn request(args: &[&str], code: &str, exit: i32) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_heme"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(code.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(exit),
        "{args:?} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stderr.is_empty(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn std_search_is_typed_and_includes_its_import_and_effects() {
    let capabilities = request(&["capabilities", "--json"], "", 0);
    let modules = request(&["std", "--json"], "", 0);
    let listing = modules["modules"].as_array().unwrap();
    let names: Vec<_> = listing.iter().map(|m| m["name"].clone()).collect();
    assert_eq!(capabilities["standard_modules"], serde_json::json!(names));
    for m in listing {
        let name = m["name"].as_str().unwrap();
        let src = request(&["std", name, "--source", "--json"], "", 0);
        let text = src["modules"][0]["source"].as_str().unwrap();
        assert_eq!(heme::compiler::sources::standard(name), Some(text));
        let import = m["import"].as_str().unwrap();
        for f in src["modules"][0]["functions"].as_array().unwrap() {
            let name = f["name"].as_str().unwrap();
            let sig = f["signature"].as_str().unwrap();
            assert!(sig.starts_with(&format!("fn {name}(")), "{sig}");
            assert!(text.contains(sig));
            assert!(f["documentation"].is_string());
        }
        let checked = request(
            &["check", "-", "--strict", "--json"],
            import,
            if m["strict"] == true { 0 } else { 1 },
        );
        assert_eq!(checked["ok"], m["strict"]);
    }
    let found = request(&["std", "std:matrix", "--find", "MatMul", "--json"], "", 0);
    let module = &found["modules"][0];
    let functions = module["functions"].as_array().unwrap();
    assert_eq!(functions.len(), 2);
    assert_eq!(functions[0]["name"], "matmul32");
    assert_eq!(functions[1]["params"][0]["name"], "a");
    assert_eq!(functions[1]["result"], "Matrix64Result");
    assert_eq!(module["enums"][0]["name"], "MatrixError");
    assert_eq!(module["types"][0]["name"], "Matrix32");
    let result = request(&["std", "--find", "solve64", "--json"], "", 0);
    let solve = &result["modules"][0]["functions"][0];
    assert!(
        solve["documentation"]
            .as_str()
            .unwrap()
            .contains("pivoting")
    );
    assert!(solve["signature"].as_str().unwrap().contains("a: Matrix64"));
    let png = listing.iter().find(|m| m["name"] == "png").unwrap();
    assert_eq!(png["strict"], false);
    assert!(
        png["effects"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("memory"))
    );
    let stream = listing.iter().find(|m| m["name"] == "png_stream").unwrap();
    assert_eq!(stream["strict"], true);
    assert!(
        stream["effects"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("buffer"))
    );
}

#[test]
fn strict_byte_operations_are_discoverable_without_raw_handles() {
    let api = request(&["capabilities", "--json"], "", 0);
    assert_eq!(api["byte_count"]["effects"], serde_json::json!([]));
    assert_eq!(api["buffers"]["opaque"], true);
    let functions = api["buffers"]["signatures"].as_array().unwrap();
    assert!(
        functions
            .iter()
            .any(|s| s == "fn buf_private(bytes: i64) -> ByteBuffer with buffer")
    );
    assert!(functions.iter().any(|s| s
        == "fn buf_read(fd: i32, b: ByteBuffer, offset: i64, size: i64) -> i64 with fs, buffer"));
    for signature in functions {
        let sig = signature.as_str().unwrap();
        assert!(
            sig.starts_with("fn buf_") && sig.contains("buffer"),
            "{sig}"
        );
        assert!(!sig.contains("ptr") && !sig.contains("memory"), "{sig}");
    }
    let result = request(&["std", "--find", "text_count_byte", "--json"], "", 0);
    assert_eq!(
        result["modules"][0]["functions"][0]["name"],
        "text_count_byte"
    );
    let guide = include_str!("../docs/checked-bytes.md");
    let mut blocks = guide.split("```heme\n").skip(1);
    let pure = blocks.next().unwrap().split_once("\n```").unwrap().0;
    request(&["test", "-", "--json", "--allow", "pure"], pure, 0);
    let mapped = blocks.next().unwrap().split_once("\n```").unwrap().0;
    request(
        &["check", "-", "--json", "--strict", "--allow", "buffer"],
        mapped,
        0,
    );
}

#[test]
fn command_usage_errors_are_json_too() {
    for args in [
        &["eval", "-", "--fuel", "0", "--json"][..],
        &["check", "-", "--allow", "bogus", "--json"],
        &["check", "-", "--strict", "--strict", "--symbols"],
        &["check", "--json"],
        &["check", "-", "--symbols", "--symbols"],
        &["eval", "-", "--fn", "--json"],
        &["eval", "-", "--arg", "--json"],
        &["test", "--json"],
        &["capabilities", "--json", "--json"],
        &["std", "--json", "--source"],
        &["pkg", "bad", "--json"],
        &["gpu", "-", "--json"],
        &["new", "--json"],
    ] {
        let record = request(args, "", 2);
        assert_eq!(record["ok"], false);
        assert_eq!(record["diagnostics"][0]["code"], "H0000");
        assert_eq!(record["diagnostics"][0]["severity"], "error");
        assert!(record["diagnostics"][0]["help"].is_string());
    }
    assert_eq!(
        request(&["std", "../lib", "--json"], "", 1)["diagnostics"][0]["code"],
        "H0003"
    );
}

#[test]
fn nested_inputs_stop_with_a_diagnostic_and_wide_lists_work() {
    let n = 2000;
    for expr in [
        format!("{}1{}", "(".repeat(n), ")".repeat(n)),
        format!("{}1", "-".repeat(n)),
        format!("1{}", "+1".repeat(n)),
        format!("a{}", "[0]".repeat(n)),
        format!("{}0{}", "if true {".repeat(n), "} else {0}".repeat(n)),
        format!("{}{{0}}", "if true {0} else ".repeat(n)),
        format!("{}0{}", "f(".repeat(n), ")".repeat(n)),
    ] {
        let input = format!("fn main()->i32 {{ {expr} }}");
        let err = request(&["eval", "-", "--json"], &input, 1);
        assert_eq!(err["diagnostics"][0]["code"], "H0004", "{err}");
        assert_eq!(err["diagnostics"][0]["line"], 1);
    }
    let large = format!("fn main()->i32 {{ len([{}1]) }}", "1,".repeat(2500));
    request(&["check", "-", "--strict", "--json"], &large, 0);
    let limits = request(&["capabilities", "--json"], "", 0);
    let n = limits["limits"]["stdin_bytes"].as_u64().unwrap() as usize;
    let issue = request(&["check", "-", "--json"], &" ".repeat(n + 1), 1);
    assert!(
        issue["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("stdin exceeds")
    );
}

#[test]
fn operators_keep_their_precedence_and_associativity() {
    let source = r#"
    fn test_precedence()->bool{
        10-3-2==5 && 12/3/2==2 && 7 % 4 * 2 == 6 &&
        1+2*3==7 && (1 << 2+1)==8 && (1|2^3&4)==3 &&
        (32 >> 1 >> 2)==4 && 1<2==true && (true || false && false)
    }"#;
    let result = request(&["test", "-", "--json"], source, 0);
    assert_eq!(result["passed"], 1);
}

#[test]
fn fuel_counts_execution_independently_of_test_order() {
    let source = r#"
        fn helper(x:i32)->i32 { let a = array(20,x); a[8] }
        fn test_a()->bool { helper(42)==42 }
        fn test_b()->bool { helper(42)==42 }
    "#;
    let both = request(&["test", "-", "--json"], source, 0);
    let only = request(&["test", "-", "--filter", "test_b", "--json"], source, 0);
    let cost = &both["results"][0]["fuel_used"];
    assert!(cost.as_u64().unwrap() > 0);
    assert_eq!(cost, &both["results"][1]["fuel_used"]);
    assert_eq!(cost, &only["results"][0]["fuel_used"]);
}

#[test]
fn examples_in_the_guides_execute_with_strict_checking() {
    for guide in [
        include_str!("../docs/agents.md"),
        include_str!("../docs/numerics.md"),
    ] {
        let mut runs = 0;
        for block in guide.split("```heme\n").skip(1) {
            let (source, _) = block.split_once("\n```").unwrap();
            // The package example imports the stock library generated by "heme new --lib".
            let source = source.replace(
                "import \"pkg:calc\";",
                include_str!("../examples/library.heme"),
            );
            let report = request(&["test", "-", "--json", "--allow", "pure"], &source, 0);
            assert_eq!(report["ok"], true);
            runs += 1;
        }
        assert!(runs >= 2);
    }
    let spec = include_str!("../LANGUAGE_SPEC.md");
    let tasks = spec.split_once("### 7.2 Structured concurrency").unwrap().1;
    let source = tasks
        .split_once("```heme\n")
        .unwrap()
        .1
        .split_once("\n```")
        .unwrap()
        .0;
    let output = request(
        &["eval", "-", "--json", "--fn", "example", "--arg", "5"],
        source,
        0,
    );
    assert_eq!(output["results"][0]["value"], 35);
}
