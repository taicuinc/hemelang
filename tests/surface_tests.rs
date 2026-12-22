use heme::codebase::merge_sources;
use heme::compiler::diagnostics::check_source;
use heme::compiler::{
    WasmTarget, canonical_module, compile_wasm_with_target, fold_constant_calls, load_module,
    ownership::Policy, parse, typecheck,
};
use heme::llvm::compile_llvm_ir;
use std::path::Path;
use std::process::Command;
use wasmi::{Config, Engine, Linker, Module, Store};

const FIXTURE: &str = include_str!("fixtures/surface.heme");

fn error(source: &str) -> String {
    match check_source(Path::new("t.heme"), source) {
        Ok(_) => panic!("accepted {source}"),
        Err(e) => e.to_string(),
    }
}

fn run(source: &str, target: WasmTarget, name: &str) -> i32 {
    let ast = parse(source).unwrap();
    typecheck(&ast).unwrap();
    let wasm = compile_wasm_with_target(&ast, target).unwrap();
    let mut config = Config::default();
    config.wasm_memory64(true).consume_fuel(true);
    let engine = Engine::new(&config);
    let module = Module::new(&engine, &wasm[..]).unwrap();
    let mut store = Store::new(&engine, ());
    store.set_fuel(5_000_000).unwrap();
    let instance = Linker::new(&engine).instantiate_and_start(&mut store, &module).unwrap();
    instance.get_typed_func::<(), i32>(&store, name).unwrap().call(&mut store, ()).unwrap()
}

#[test]
fn surface_forms_agree_on_every_backend() {
    let ast = parse(FIXTURE).unwrap();
    typecheck(&ast).unwrap();
    Policy { strict: true, ..Default::default() }.check(&ast).unwrap_or_else(|e| panic!("{}", e.message));
    for target in [WasmTarget::Wasm32, WasmTarget::Wasm64] {
        assert_eq!(run(FIXTURE, target, "main"), 0, "{target:?}");
    }
    // Compile-time evaluation runs before the direct ELF backend.
    let folded = fold_constant_calls(&ast);
    let wasm = heme::compiler::compile_wasm(&folded).unwrap();
    let engine = Engine::default();
    let module = Module::new(&engine, &wasm[..]).unwrap();
    let mut store = Store::new(&engine, ());
    let instance = Linker::new(&engine).instantiate_and_start(&mut store, &module).unwrap();
    let main = instance.get_typed_func::<(), i32>(&store, "main").unwrap();
    assert_eq!(main.call(&mut store, ()).unwrap(), 0);
    compile_llvm_ir(&ast).unwrap();

    let dir = std::env::temp_dir().join(format!("heme-surface-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let backends: &[&str] = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        &["llvm", "native"]
    } else {
        &["llvm"]
    };
    for backend in backends {
        let out = dir.join(backend);
        let build = Command::new(env!("CARGO_BIN_EXE_heme"))
            .args(["build", "tests/fixtures/surface.heme", "--backend", backend, "-o"])
            .arg(&out)
            .output()
            .unwrap();
        assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
        assert_eq!(Command::new(&out).status().unwrap().code(), Some(0), "{backend}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

// These calls once folded to 3 and 50 in direct ELF builds.
#[test]
fn compile_time_calls_respect_returns_and_scopes() {
    let source = "fn early(x: i32) -> i32 { if x > 2 { return 7; } x }
        fn shadow(x: i32) -> i32 { let y = x; if x > 0 { let y = 50; } y }
        fn condition(x: i32) -> i32 { if (if x > 0 { return 9; } else { true }) { 1 } else { 2 } }
        fn main() -> i32 { early(3) * 100 + shadow(1) * 10 + condition(1) }";
    let folded = fold_constant_calls(&parse(source).unwrap());
    let main = folded.functions.iter().find(|f| f.name == "main").unwrap();
    let text = heme::compiler::canonical_function(main);
    assert!(!text.contains("call"), "{text}");
    assert_eq!(run(source, WasmTarget::Wasm32, "main"), 719);
    let expected = parse("fn main() -> i32 { 7 * 100 + 1 * 10 + 9 }").unwrap();
    assert_eq!(text, heme::compiler::canonical_function(&expected.functions[0]));
}

#[test]
fn indexed_updates_keep_the_direct_form_the_vectorizers_recognize() {
    let short = "fn f(xs: [i32]) -> i32 { let mut a = array(9, 1); for i in 0..9 { a[i] += xs[i]; } a[0] }";
    let long = short.replace("a[i] += xs[i]", "a[i] = a[i] + xs[i]");
    assert_eq!(canonical_module(&parse(short).unwrap()), canonical_module(&parse(&long).unwrap()));
    let inclusive = short.replace("0..9", "0..=8");
    assert_eq!(canonical_module(&parse(short).unwrap()), canonical_module(&parse(&inclusive).unwrap()));
}

#[test]
fn generic_instances_are_shared_and_private() {
    let source = "fn same<T>(x: T) -> T { x }
        fn a() -> i32 { same(1) + same(2) }
        fn main() -> i32 { same(a()) + len(same(\"four\")) }";
    let checked = check_source(Path::new("t.heme"), source).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(checked.module.functions.len(), 4);
    assert_eq!(checked.function_count(), 3);
    let json: serde_json::Value = serde_json::from_str(&checked.to_json(true)).unwrap();
    let symbols = json["symbols"].as_array().unwrap();
    assert_eq!(symbols.len(), 3);
    assert_eq!(symbols[2]["type_params"], serde_json::json!(["T"]));
    let wasm = heme::compiler::compile_wasm(&checked.module).unwrap();
    let names = wasmparser::Parser::new(0).parse_all(&wasm).filter_map(|p| match p.unwrap() {
        wasmparser::Payload::ExportSection(s) => Some(s.into_iter().map(|e| e.unwrap().name.to_owned()).collect::<Vec<_>>()),
        _ => None,
    }).flatten().collect::<Vec<_>>();
    assert_eq!(names, ["a", "main", "memory"]);
    heme::component::generate_wit(&checked.module).map(|wit| assert!(!wit.contains("same"))).unwrap();
}

#[test]
fn errors_name_the_problem_and_position() {
    for (source, expected) in [
        ("fn big<T>(a: T, b: T) -> bool {\n  a > b\n}\nfn main() -> i32 { big(\"a\", \"b\"); 0 }", "t.heme:2:3: type error in big<str>: comparison"),
        ("fn big<T>(a: T, b: T) -> bool { a > b }\nfn main() -> i32 { big(1, 2.0); 0 }", "t.heme:2:20: type error in main: call to fn big<T>(a: T, b: T) -> bool type parameter T is both i32 and f64"),
        ("fn f<T>(x: i32) -> i32 { x }", "type parameter T must appear in a parameter type"),
        ("fn grow<T>(x: T, n: i32) -> i32 { if n == 0 { 0 } else { grow((x, x), n - 1) } } fn main() -> i32 { grow(1, 3) }", "too many generic instances"),
        ("fn f<i32>(x: i32) -> i32 { x }", "reserved type parameter i32"),
        ("const N: i32 = 1.5;", "constant N is i32, value is f64"),
        ("const N: i32 = 1 / 0;", "dividing by zero"),
        ("const N: i32 = 1;\nfn f(N: i32) -> i32 { N }", "t.heme:2:6: parse error at 2:6: N is a constant"),
        ("const N: i32 = 1; fn f() -> i32 { N = 2; N }", "N is a constant"),
        ("fn f(x: i32) -> i32 { match x { 1 => 2 } }", "needs a final _ arm"),
        ("fn f(x: i32) -> i32 { match x { 1 => 2, 1 => 3, _ => 4 } }", "already appeared"),
        ("fn f(x: i32) -> i32 { match x { _ => 2, 1 => 3 } }", "must be the last arm"),
        ("fn f(x: i32) -> i32 { match x { 5..5 => 2, _ => 3 } }", "matches nothing"),
        ("fn f(x: f64) -> i32 { match x { 1.0 => 2, _ => 3 } }", "floating-point patterns"),
        ("fn f(x: i32) -> i32 { match x { \"a\" => 2, _ => 3 } }", "equality operands differ"),
        ("enum E { A, B } fn f(x: E) -> i32 { match x { E::A => 1, E::B => 2, _ => 3 } }", "_ arm is unreachable"),
        ("fn f(p: { x: i32 }) -> i32 { p.x += 1; p.x }", "t.heme:1:30: parse error at 1:30: assignment target must be a variable or array index. Records"),
        ("fn f() -> i32 { let value = 3; vlaue }", "Did you mean value?"),
        ("fn compute() -> i32 { 1 } fn f() -> i32 { compte() }", "Did you mean compute?"),
        ("fn f(v: &mut [i32]) -> i32 { v[0] = 1; 0 }", "&mut [mut i32]"),
    ] {
        let actual = error(source);
        assert!(actual.contains(expected), "{source}\n{actual}\n{expected}");
    }
}

#[test]
fn deep_generic_calls_finish_quickly() {
    let mut call = "1".to_owned();
    for _ in 0..100 {
        call = format!("same({call})");
    }
    let source = format!("fn same<T>(x: T) -> T {{ x }} fn main() -> i32 {{ {call} }}");
    assert_eq!(run(&source, WasmTarget::Wasm32, "main"), 1);
}

#[test]
fn public_constants_and_templates_cross_imports() {
    let dir = std::env::temp_dir().join(format!("heme-surface-import-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("lib.heme"), "pub const N: i32 = 40; const HIDDEN: i32 = 1; fn same<T>(x: T) -> T { x }").unwrap();
    std::fs::write(dir.join("main.heme"), "import \"lib.heme\"; fn main() -> i32 { let HIDDEN = 2; same(N) + HIDDEN }").unwrap();
    let ast = load_module(&dir.join("main.heme")).unwrap();
    typecheck(&ast).unwrap();
    assert!(ast.functions.iter().any(|f| f.name == "same.i32"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn merges_print_valid_source_for_lowered_forms() {
    let base = "const N: i32 = 3;
fn g(x: i32) -> i32 { x }
fn f(n: i32) -> i32 {
  let mut a = [1, 2, 3];
  let (p, q) = (n, 5);
  a[g(1)] += 2;
  for i in 0..=n { a[0] += i; }
  let k = match g(n) { 1 => 10, 2 | 3 => 20, _ => 30 };
  let first = 1;
  let last = 1;
  a[0] + a[1] + p + q + k + first + last + N
}
fn main() -> i32 { f(3) }
";
    let ours = base.replace("let first = 1", "let first = 100").replace("const N: i32 = 3", "const M: i32 = 3").replace("last + N", "last + M");
    let theirs = base.replace("let last = 1", "let last = 1000");
    let (merged, conflicts) = merge_sources(base, &ours, &theirs).unwrap();
    assert!(conflicts.is_empty());
    let expected = base.replace("let first = 1", "let first = 100").replace("let last = 1", "let last = 1000");
    for target in [WasmTarget::Wasm32, WasmTarget::Wasm64] {
        assert_eq!(run(&merged, target, "main"), run(&expected, target, "main"), "{merged}");
    }
}

const OUTCOMES: &str = include_str!("fixtures/outcomes.heme");

#[test]
fn generic_enums_agree_on_every_backend() {
    let path = Path::new("tests/fixtures/outcomes.heme");
    let ast = load_module(path).unwrap();
    typecheck(&ast).unwrap();
    Policy { strict: true, ..Default::default() }.check(&ast).unwrap_or_else(|e| panic!("{}", e.message));
    for target in [WasmTarget::Wasm32, WasmTarget::Wasm64] {
        let wasm = compile_wasm_with_target(&ast, target).unwrap();
        let mut config = Config::default();
        config.wasm_memory64(true);
        let engine = Engine::new(&config);
        let module = Module::new(&engine, &wasm[..]).unwrap();
        let mut store = Store::new(&engine, ());
        let instance = Linker::new(&engine).instantiate_and_start(&mut store, &module).unwrap();
        let main = instance.get_typed_func::<(), i32>(&store, "main").unwrap();
        assert_eq!(main.call(&mut store, ()).unwrap(), 0, "{target:?}");
    }
    assert!(OUTCOMES.contains("import \"std:option\""));
    let backends: &[&str] = if cfg!(all(target_os = "linux", target_arch = "x86_64")) { &["llvm", "native"] } else { &["llvm"] };
    let dir = std::env::temp_dir().join(format!("heme-outcomes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for backend in backends {
        let out = dir.join(backend);
        let build = Command::new(env!("CARGO_BIN_EXE_heme"))
            .args(["build", "tests/fixtures/outcomes.heme", "--backend", backend, "-o"]).arg(&out).output().unwrap();
        assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
        assert_eq!(Command::new(&out).status().unwrap().code(), Some(0), "{backend}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn generic_enum_errors_name_source_types() {
    for (source, expected) in [
        ("fn main() -> i32 { let x = None; 1 }", "cannot infer type parameter T of Option::None"),
        ("fn f(x: Option<i32>) -> i32 { x? } fn main() -> i32 { 1 }", "must return an Option or Result, not i32"),
        ("fn f(x: Result<i32, str>) -> Option<i32> { Some(x?) } fn main() -> i32 { 1 }", "cannot return early from a function that returns Option<i32>"),
        ("fn f(x: Result<i32, str>) -> Result<i32, i32> { Ok(x?) } fn main() -> i32 { 1 }", "expects i32, got str"),
        ("fn f(x: Option) -> i32 { 1 } fn main() -> i32 { 1 }", "It needs type arguments"),
        ("fn f(x: Option<i32, i32>) -> i32 { 1 } fn main() -> i32 { 1 }", "no generic enum Option takes 2"),
        ("fn f(x: Option<i32>) -> i32 { match x { Some(a) if a > 1 => 1, None => 2 } } fn main() -> i32 { 1 }", "every arm for Some has a guard"),
        ("fn f(x: Option<i32>) -> i32 { match x { Some(a) => 1 } } fn main() -> i32 { 1 }", "non-exhaustive match on Option<i32>; missing None"),
        ("fn f(x: Option<i32>, a: i32) -> i32 { match x { Some(a) if a > 1 => 1, _ => a } } fn main() -> i32 { 1 }", "Rename that binding"),
        ("enum Bad<T> { A(Bad<(T, T)>), B(T) } fn main() -> i32 { let b = Bad::B(1); 1 }", "too large"),
        ("fn main() -> i32 { 5? }", "? needs an Option or Result, got i32"),
        ("enum E<T> { A(T), A(T) } fn main() -> i32 { 1 }", "each with its own name"),
    ] {
        let message = error(source);
        assert!(message.contains(expected), "{source}\n{message}");
    }
    let generic = "fn main() -> i32 { match Some(1) { Some(x) => x, None => 0 } }";
    assert!(merge_sources(generic, generic, generic).unwrap_err().to_string().contains("generic"));
}
