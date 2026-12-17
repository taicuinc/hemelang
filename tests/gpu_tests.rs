use heme::compiler::diagnostics::check_file;
use heme::gpu;
use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

fn agent(source: &str, name: &str, ok: bool) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_heme"))
        .args(["gpu", "-", "--fn", name, "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(source.as_bytes())
        .unwrap();
    let result = child.wait_with_output().unwrap();
    let report: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(result.status.success(), ok, "{report}");
    assert_eq!(report["ok"], ok);
    report
}

#[test]
fn kernels_are_checked_before_emission_and_never_embed_user_identifiers() {
    for (code, expected) in [
        (
            "fn k(i:i32)->i32 with console {print(\"unsafe\"); i}",
            "pure",
        ),
        ("fn k()->i32 {7}", "index"),
        ("fn k(i:f32)->f32 {i}", "index"),
        ("fn k(i:i32)->f64 {0.0}", "i32 or f32"),
        ("fn k(i:i32,a:[mut f32])->f32 {a[i]}", "parameter a"),
        (
            "fn plus(i:i32)->i32{i+1} fn k(i:i32)->i32 {plus(i)}",
            "user function",
        ),
        (
            "fn k(i:i32,a:i32,b:i32,c:i32,d:i32,e:i32,f:i32,g:i32)->i32{i}",
            "limit",
        ),
    ] {
        let error = &agent(code, "k", false)["diagnostics"][0];
        assert_eq!(error["code"], "H0600", "{error}");
        assert!(
            error["message"].as_str().unwrap().contains(expected),
            "{error}"
        );
        assert_eq!(error["line"], 1);
    }
    let bad = agent(
        "fn k(i:i32)->i32 { let a=array(1,1); let b=a; a[i] }",
        "k",
        false,
    );
    assert_eq!(bad["diagnostics"][0]["phase"], "ownership");
    let code="fn k(texture:i32,workgroup:[i32],override:i32)->i32 {
        let storage=workgroup[texture]; if storage<0 {storage>>>override} else {storage/override} }";
    let out = agent(code, "k", true);
    let wgsl = out["kernel"]["wgsl"].as_str().unwrap();
    assert!(!wgsl.contains("override") && !wgsl.contains("texture"));
    assert!(wgsl.contains("quotient(v1, arg3)") && wgsl.contains("& 31u"));
    assert_eq!(out["kernel"]["inputs"][1]["name"], "override");
}

#[test]
fn gpu_examples_have_checked_buffers_and_bounded_work() {
    let input = check_file(Path::new("examples/gpu.heme")).unwrap();
    let mut found = 0;
    for f in &input.module.functions {
        if f.name.starts_with("gpu_") || f.name == "transform" {
            let k = gpu::compile(&input.module, &f.name).unwrap();
            assert!(k.wgsl.contains("@compute @workgroup_size(64)"));
            assert!(k.wgsl.contains("id.x >= arrayLength(&result)"));
            assert!(k.wgsl.contains("atomicOr(&flags, 1u)"));
            for (i, param) in k.inputs.iter().enumerate() {
                assert_eq!(param.binding, i + 2);
            }
            if f.name == "gpu_matmul32" {
                assert_eq!(k.inputs.len(), 4);
                assert!(k.wgsl.contains("budget -= 1u"));
                assert!(k.wgsl.contains("atomicOr(&flags, 4u)"));
            }
            found += 1;
        }
    }
    assert_eq!(found, 4);
    assert!(
        Command::new(env!("CARGO_BIN_EXE_heme"))
            .args(["test", "examples/gpu.heme"])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn javascript_and_shader_publication_protect_source_files() {
    let dir = std::env::temp_dir().join(format!("heme-kernel-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let file = dir.join("input.heme");
    let out = dir.join("kernel.mjs");
    let source = include_str!("../examples/gpu.heme");
    fs::write(&file, source).unwrap();
    let generate = |p: &Path| {
        Command::new(env!("CARGO_BIN_EXE_heme"))
            .arg("gpu")
            .arg(&file)
            .args(["--fn", "gpu_axpy32", "--js", "-o"])
            .arg(p)
            .output()
            .unwrap()
    };
    assert!(!generate(&file).status.success());
    assert_eq!(fs::read_to_string(&file).unwrap(), source);
    assert!(generate(&out).status.success());
    let code = fs::read_to_string(&out).unwrap();
    assert!(code.contains("export async function run("));
    if Command::new("node").arg("--version").output().is_ok() {
        assert!(
            Command::new("node")
                .arg("tests/webgpu.mjs")
                .arg(&out)
                .status()
                .unwrap()
                .success()
        );
    }
    fs::remove_dir_all(&dir).unwrap();
}
