use heme::compiler::{
    WasmTarget, compile_wasm_with_target, diagnostics::check_source, parse, typecheck,
};
use heme::llvm::write_llvm_executable;
use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};
use wasmi::{Config, Engine, Linker, Module, Store};
const EXAMPLE: &str = include_str!("../examples/tasks.heme");

#[test]
fn tasks_join_exactly_once_in_their_block_and_are_pure() {
    for (body, problem) in [
        ("let a=async{1}; 0", "awaited exactly once"),
        ("let y=await missing; y", "pending task"),
        (
            "let a=async{1}; let x=await a; let y=await a; x+y",
            "pending task",
        ),
        (
            "let a=async{1}; if true { let y=await a; } await a",
            "pending task",
        ),
        (
            "let a=async{1}; if true { return 5; } await a",
            "before leaving",
        ),
        (
            "while true { let a=async{1}; break; let y=await a; } 0",
            "before leaving",
        ),
        (
            "while true { let a=async{2}; continue; let y=await a; } 0",
            "before leaving",
        ),
        (
            "let a=async{1}; print(\"oops\"); await a",
            "before effectful",
        ),
        ("let a=async{print(\"bad\"); 1}; await a", "requires effect"),
        (
            "let a=async{[array(3,0)]}; let x=await a; x[0][0]",
            "must return a scalar",
        ),
        (
            "let xs=[array(3,0)]; let a=async{xs[0][0]}; await a",
            "cannot capture",
        ),
        (
            "let mut xs=array(3,0); let z=await [async {xs[0]=2; 0}]; z[0]",
            "index assignment",
        ),
        ("let z=await [async {1},async {true}]; z[0]", "branch"),
        ("let z=await [async {return 1; 1}]; z[0]", "return"),
        ("let z=await []; 0", "at least one task"),
        ("let a=1; let a=async{3}; await a", "shadows"),
        (
            "let mut x=array(3,1); let a=async{x[0]}; x[0]=2; await a",
            "borrowed value",
        ),
        (
            "let mut x=array(3,1); let a=async{x[0]}; let b=async{x[1]}; let y=await b; x[0]=2; await a",
            "borrowed value",
        ),
        (
            "let mut x=array(3,1); let a=async{x[0]}; x=array(2,2); await a",
            "borrowed value",
        ),
        (
            "let x=array(3,1); let a=async{x[0]}; let moved=x; await a",
            "borrowed value",
        ),
        (
            "let x=array(3,1); let alias=x; let a=async{x[0]}; await a",
            "moved value",
        ),
        (
            "let x=array(3,1); let a=async{x}; let y=await a; y[0]",
            "must return a scalar",
        ),
        (
            "let a=async{array(3,1)}; let x=await a; let alias=x; x[0]",
            "moved value",
        ),
        (
            "let a=async{1}; let a=3; let y=await a; y",
            "shadow pending",
        ),
    ] {
        let src = format!("fn main()->i32 with console {{ {body} }}");
        let err = check_source(Path::new("job.heme"), &src)
            .err()
            .unwrap_or_else(|| panic!("{body}"));
        assert!(err.message.contains(problem), "{body}: {err}");
    }
    for code in [
        "fn main()->i32 {let a=async{1}; return await a;}",
        "fn main()->i32 {let async=3; let await=[1]; async+await[0]}",
        "fn main()->i32 {let t=async{let j=async{1}; await j}; await t}",
    ] {
        typecheck(&parse(code).unwrap()).unwrap();
    }
}

#[test]
fn named_jobs_and_groups_match_on_both_wasm_widths_and_llvm() {
    let source = format!(
        r#"{EXAMPLE}
      fn repeat(n:i32)->i32 {{
        let mut sum=0;
        for i in 0..n {{
          let a=async{{let nested=async{{i}}; let j=await nested; tuple(j,0.25f32)}};
          let b=async{{concat("hello","!")}};
          let c=await [async{{i+1}},async{{i+2}},async{{i+3}}];
          let text=await b;
          let t=await a;
          if text != "hello!" || t.1 != 0.25f32 || c[2]!=i+3 || c[0]!=i+1 {{ return -1; }}
          sum+=t.0;
        }}
        sum
      }}"#
    )
    .replace("fn main()", "fn base()")
        + "\nfn main()->i32 { if base()==0 && repeat(257)==32896 {42}else{1} }";
    let module = parse(&source).unwrap();
    typecheck(&module).unwrap();
    let mut cfg = Config::default();
    cfg.wasm_memory64(true);
    let engine = Engine::new(&cfg);
    for target in [WasmTarget::Wasm32, WasmTarget::Wasm64] {
        let bytes = compile_wasm_with_target(&module, target).unwrap();
        let m = Module::new(&engine, &bytes[..]).unwrap();
        let mut store = Store::new(&engine, ());
        let instance = Linker::new(&engine)
            .instantiate_and_start(&mut store, &m)
            .unwrap();
        assert_eq!(
            instance
                .get_typed_func::<i32, i32>(&store, "repeat")
                .unwrap()
                .call(&mut store, 257)
                .unwrap(),
            32896
        );
        for name in ["test_snapshot", "test_order", "test_loan"] {
            assert_eq!(
                instance
                    .get_typed_func::<(), i32>(&store, name)
                    .unwrap()
                    .call(&mut store, ())
                    .unwrap(),
                1
            );
        }
    }
    let dir = std::env::temp_dir().join(format!("heme-jobs-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let bin = dir.join("run");
    write_llvm_executable(&module, &bin).unwrap();
    assert_eq!(Command::new(&bin).status().unwrap().code(), Some(42));
    let ir = fs::read_to_string(bin.with_extension("ll")).unwrap();
    assert!(ir.contains("call i8* @heme_rt_async_start("));
    assert!(ir.contains("call void @heme_rt_async_join("));
    assert!(
        Command::new("clang")
            .args(["-O2", "-pthread", "tests/fixtures/task_pool.c", "-o"])
            .arg(&bin)
            .status()
            .unwrap()
            .success()
    );
    assert!(Command::new(&bin).status().unwrap().success());
    fs::remove_dir_all(dir).unwrap();
}

fn agent(args: &[&str], code: &str, exit: i32) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_heme"))
        .args(args)
        .arg("--json")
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
    assert_eq!(out.status.code(), Some(exit), "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn agents_get_typed_results_and_failures_are_isolated() {
    let code = r#"
        fn main() -> i32 with console {print("never run"); 0}
        fn test_slow() -> bool {while true{} false}
        fn test_large() -> bool {let a=array(20000000, 0); len(a)==0}
        fn test_trap() -> bool {let a=[1]; a[5]==0}
        fn test_failed() -> bool {false}
        fn test_ok() -> bool {true}"#;
    let report = agent(&["test", "-", "--fuel", "1000"], code, 1);
    assert_eq!(report["failed"], 4);
    assert_eq!(report["passed"], 1);
    for (i, code) in ["H0402", "H0403", "H0404", "H0401"].iter().enumerate() {
        let diagnostic = &report["diagnostics"][i];
        assert_eq!(diagnostic["code"], *code, "{report}");
        assert_eq!(diagnostic["function"], report["results"][i]["name"]);
        assert_eq!(diagnostic["code"], report["results"][i]["code"]);
        assert!(diagnostic["help"].as_str().unwrap().len() > 10);
    }
    assert!(
        report["results"][0]["error"]
            .as_str()
            .unwrap()
            .contains("fuel")
    );
    assert_eq!(report["results"][4]["value"], true);
    assert_eq!(
        agent(&["test", "-", "--filter", "_ok"], code, 0)["passed"],
        1
    );
    assert_eq!(
        agent(&["eval", "-"], code, 1)["diagnostics"][0]["code"],
        "H0400"
    );
    let src = "fn id(a:i64)->i64 {a}";
    let n = "-9223372036854775808";
    assert_eq!(
        agent(&["eval", "-", "--fn", "id", "--arg", n], src, 0)["results"][0]["value"],
        n
    );
    let src = "import \"std:math\"; fn square(a:f64)->f64 { math_pow(a,2.0) }";
    assert_eq!(
        agent(&["eval", "-", "--fn", "square", "--arg", "3.0"], src, 0)["results"][0]["value"],
        9.0
    );
    assert_eq!(agent(&["test", "-"], EXAMPLE, 0)["passed"], 3);
}
