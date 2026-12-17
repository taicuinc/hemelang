use heme::compiler::{
    WasmTarget, compile_wasm_with_target,
    diagnostics::{CheckedFile, check_file, check_source},
    ownership::Policy,
    parse, typecheck,
};
use heme::{llvm::write_llvm_executable, native::write_native_executable};
use std::{fmt::Write, fs, path::Path, process::Command};
use wasmi::{Config, Engine, Linker, Module, Store};

const SOURCE: &str = include_str!("fixtures/byte_count.heme");

fn check_all(name: &str, checked: CheckedFile) {
    checked
        .enforce(&Policy {
            strict: true,
            allow: Some(Default::default()),
            ..Default::default()
        })
        .unwrap();
    for target in [WasmTarget::Wasm32, WasmTarget::Wasm64] {
        let bytes = compile_wasm_with_target(&checked.module, target).unwrap();
        wasmparser::Validator::new().validate_all(&bytes).unwrap();
        let mut config = Config::default();
        config.wasm_memory64(true);
        let engine = Engine::new(&config);
        let module = Module::new(&engine, &bytes[..]).unwrap();
        assert_eq!(module.imports().count(), 0);
        let mut store = Store::new(&engine, ());
        let instance = Linker::new(&engine)
            .instantiate_and_start(&mut store, &module)
            .unwrap();
        for private in ["str_count_byte", "wasm_count_byte"] {
            assert!(instance.get_export(&store, private).is_none());
        }
        let main = instance.get_typed_func::<(), i32>(&store, "main").unwrap();
        assert_eq!(main.call(&mut store, ()).unwrap(), 0, "{target:?}");
    }
    let dir = std::env::temp_dir().join(format!("heme-count-{name}-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let elf = dir.join("elf");
    write_native_executable(&checked.module, &elf).unwrap();
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        assert!(Command::new(elf).status().unwrap().success());
    }
    let exe = dir.join("host");
    write_llvm_executable(&checked.module, &exe).unwrap();
    let out = Command::new(&exe).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn binary_ranges_tails_and_accumulator_limits() {
    check_all(
        "dense",
        check_file(Path::new("tests/fixtures/byte_count.heme")).unwrap(),
    );
}

#[test]
fn packed_scan_matches_scalar_decoding_on_native_and_wasm() {
    check_all(
        "packed",
        check_file(Path::new("tests/fixtures/byte_scan.heme")).unwrap(),
    );
}

#[test]
#[ignore = "requires the Lean toolchain pinned in proofs/lean-toolchain"]
fn lean_verifies_packed_scans_and_buffer_guards() {
    let output = Command::new(std::env::var_os("LEAN").unwrap_or_else(|| "lean".into()))
        .current_dir("proofs")
        .args(["-DwarningAsError=true", "ByteScan.lean"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn byte_count_requires_bytes_and_three_i32_arguments() {
    for args in [
        r#""text", 10, 0"#,
        r#""text", 10, 0, 3, 4"#,
        "[10], 10, 0, 1",
        r#""text", 10i64, 0, 4"#,
        r#""text", 10, false, 4"#,
        r#""text", 10, 0, 4.0"#,
    ] {
        let source = format!("fn main() -> i32 {{ str_count_byte({args}) }}");
        let error = typecheck(&parse(&source).unwrap()).unwrap_err().to_string();
        assert!(error.contains("str_count_byte"), "{error}");
    }
    assert!(typecheck(&parse("fn str_count_byte() -> i32 { 0 }").unwrap()).is_err());
}

#[test]
fn strict_word_count_needs_only_arguments_and_files() {
    let ast = heme::compiler::load_module(Path::new("examples/hwc.heme")).unwrap();
    typecheck(&ast).unwrap();
    Policy {
        strict: true,
        allow: Some(["args".into(), "fs".into()].into()),
        ..Default::default()
    }
    .check(&ast)
    .unwrap();
    let ir = heme::llvm::compile_llvm_ir(&ast).unwrap();
    let wrapper = ir
        .split_once("define internal i32 @heme_hwc_count_chunk(")
        .unwrap()
        .1
        .split_once("\n}")
        .unwrap()
        .0;
    assert!(wrapper.contains("call i32 @heme.scoped.hwc_count_chunk("));
    assert!(wrapper.contains("call void @heme_rt_heap_reset("));
    assert!(ir.contains("call i32 @heme_rt_str_count_byte("));
}

#[test]
fn parallel_grep_reclaims_each_read_and_output_snapshot() {
    let file = check_file(Path::new("examples/hgrep.heme")).unwrap();
    let ir = heme::llvm::compile_llvm_ir(&file.module).unwrap();
    for name in ["hgrep_piece", "hgrep_boundary_probe", "hgrep_ordered_line"] {
        let wrapper = ir
            .split_once(&format!("define internal i64 @heme_{name}("))
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0;
        assert!(wrapper.contains(&format!("call i64 @heme.scoped.{name}(")));
        assert!(wrapper.contains("call void @heme_rt_heap_reset("));
    }
}

#[test]
#[ignore = "requires the Lean toolchain pinned in proofs/lean-toolchain"]
fn lean_byte_counts_match_native_and_wasm() {
    let output = Command::new(std::env::var_os("LEAN").unwrap_or_else(|| "lean".into()))
        .current_dir("proofs")
        .args(["-DwarningAsError=true", "--run", "ByteCount.lean"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let rows = String::from_utf8(output.stdout).unwrap();
    assert_eq!(rows.lines().count(), 192);
    let mut source = SOURCE.split_once("fn main()").unwrap().0.to_string();
    source.push_str("fn main() -> i32 { let text = sample_bytes(32656);\n");
    for (i, row) in rows.lines().enumerate() {
        let values: Vec<i32> = row.split_whitespace().map(|x| x.parse().unwrap()).collect();
        let [start, n, byte, count] = values[..] else {
            panic!("{row}")
        };
        writeln!(
            source,
            "if str_count_byte(text, {byte}, {start}, {}) != {count} {{ return {}; }}",
            start + n,
            i + 1
        )
        .unwrap();
    }
    source.push_str("0 }");
    check_all(
        "lean",
        check_source(Path::new("lean-count.heme"), &source).unwrap(),
    );
}
