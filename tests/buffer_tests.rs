use heme::compiler::{
    WasmTarget, compile_wasm_with_target,
    diagnostics::{check_file, check_source},
    host_imports_used,
    ownership::Policy,
};
use heme::{llvm::write_llvm_executable, native::write_native_executable};
use std::{fs, path::Path, process::Command};

fn strict(effects: &[&str]) -> Policy {
    Policy {
        strict: true,
        allow: Some(effects.iter().copied().map(String::from).collect()),
        ..Policy::default()
    }
}

#[test]
fn all_cli_tools_have_bounded_effects_and_pass_strict_checking() {
    let policy = include_str!("../scripts/cli-effects.txt");
    assert_eq!(policy.lines().count(), 7);
    for (name, allowed) in [
        ("hcat", "args,fs"),
        ("hwc", "args,fs"),
        ("hfd", "args,fs,buffer,process"),
        ("hgrep", "args,fs,buffer,process"),
        ("hdu", "args,fs,buffer,process,clock"),
        ("hawk", "args,env,fs,buffer,process"),
        ("hjq", "args,fs,buffer,process"),
    ] {
        assert!(policy.lines().any(|row| row == format!("{name} {allowed}")));
        let path = format!("examples/{name}.heme");
        let file = check_file(Path::new(&path)).unwrap();
        file.enforce(&strict(&allowed.split(',').collect::<Vec<_>>()))
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(file.module.foreigns.is_empty(), "{name}");
        for target in [WasmTarget::Wasm32, WasmTarget::Wasm64] {
            let wasm = compile_wasm_with_target(&file.module, target).unwrap();
            wasmparser::Validator::new().validate_all(&wasm).unwrap();
        }
    }
}

#[test]
fn users_cannot_forge_or_open_handles_or_replace_runtime_operations() {
    for code in [
        "enum ByteBuffer { Fake } fn get()->ByteBuffer { ByteBuffer::Fake }",
        "type ByteBuffer = i32; fn get()->ByteBuffer { 4 }",
        "fn get()->ByteBuffer { ByteBuffer::Handle(0) }",
        "fn get()->ByteBuffer { {data:0, size:100i64, closed:array(1,0)} }",
        "fn peek(b:ByteBuffer)->i64 { b.size }",
        "fn peek(b:ByteBuffer)->i64 { match b { ByteBuffer::Handle(x) => { x.size } } }",
        "fn get()->ByteBuffer { buf_private(8i64) }",
        "fn get()->ByteBuffer with memory { buf_private(8i64) }",
        "fn get()->ByteBuffer with buffer { buf_shared(8i64) }",
        "fn get()->ByteBuffer with buffer { buf_map_file(0,0i64,8i64) }",
        "fn read(b:ByteBuffer)->i64 with buffer { buf_read(0,b,0i64,1i64) }",
        "fn raw()->ptr with buffer { sys_mmap_private(8i64) }",
        "fn copy(b:ByteBuffer)->i32 { buf_read_byte(b,0i64) }",
        "fn buf_private(n:i64)->i32 { 1 }",
        "foreign \"C\" fn buf_size(n:i32)->i64;",
        "fn i64(x:i32)->i64 { 1i64 } fn f(b:ByteBuffer)->bool with buffer { buf_write_str(b,0i64,\"abc\") }",
        "fn len(x:str)->i32 { 1 } fn f(b:ByteBuffer)->bool with buffer { buf_write_str(b,0i64,\"abc\") }",
        "fn f(b:ByteBuffer)->i64 with buffer { let x = async { buf_close(b) }; await x }",
    ] {
        assert!(check_source(Path::new("bad.heme"), code).is_err(), "{code}");
    }
    let f = check_source(
        Path::new("capability.heme"),
        "fn check(b:ByteBuffer)->bool with buffer { buf_closed(b) }",
    )
    .unwrap();
    f.enforce(&strict(&["buffer"])).unwrap();
    assert!(f.enforce(&strict(&[])).is_err());
    let raw = check_source(
        Path::new("raw.heme"),
        "fn raw()->ptr with memory { sys_mmap_private(8i64) }",
    )
    .unwrap();
    assert!(raw.enforce(&strict(&["memory", "buffer"])).is_err());
}

#[test]
fn buffer_helpers_are_private_and_only_link_needed_imports() {
    let file = check_source(
        Path::new("one.heme"),
        "fn one(b:ByteBuffer)->i32 with buffer { buf_read_byte(b,1i64) }",
    )
    .unwrap();
    let mut expected = host_imports_used(&file.module)
        .into_iter()
        .map(|s| s.name)
        .collect::<Vec<_>>();
    expected.sort();
    assert_eq!(expected, ["sys_ptr_read_byte"]);
    for target in [WasmTarget::Wasm32, WasmTarget::Wasm64] {
        let bytes = compile_wasm_with_target(&file.module, target).unwrap();
        wasmparser::Validator::new().validate_all(&bytes).unwrap();
        let mut imports = vec![];
        let mut exports = vec![];
        for chunk in wasmparser::Parser::new(0).parse_all(&bytes) {
            match chunk.unwrap() {
                wasmparser::Payload::ImportSection(items) => {
                    for item in items.into_imports() {
                        imports.push(item.unwrap().name);
                    }
                }
                wasmparser::Payload::ExportSection(items) => {
                    for item in items {
                        let export = item.unwrap();
                        if export.kind == wasmparser::ExternalKind::Func {
                            exports.push(export.name);
                        }
                    }
                }
                _ => {}
            }
        }
        imports.sort();
        assert_eq!(imports, expected);
        assert_eq!(exports, ["one"]);
    }
}

#[test]
fn checked_buffers_keep_snapshots_and_invalidate_all_copies() {
    let file = check_file(Path::new("tests/fixtures/buffers.heme")).unwrap();
    file.enforce(&strict(&["buffer", "process"])).unwrap();
    let dir = std::env::temp_dir().join(format!("heme-buffers-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    for native in [false, true] {
        let exe = dir.join(if native { "direct" } else { "llvm" });
        if native {
            write_native_executable(&file.module, &exe).unwrap();
            if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
                continue;
            }
        } else {
            write_llvm_executable(&file.module, &exe).unwrap();
        }
        let output = Command::new(&exe).output().unwrap();
        assert!(output.status.success(), "{exe:?} {output:?}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn only_valid_literal_indices_skip_fixed_array_checks() {
    let source = r#"
        fn fixed(xs: &mut [i32; 3]) -> i32 { xs[0] = 5; xs[2] }
        fn dynamic(xs: &[i32; 3], i: i32) -> i32 { xs[i] }
        fn slice(xs: &[i32]) -> i32 { xs[0] }
        fn invalid(xs: &mut [i32; 3]) -> i32 { xs[3] = 0; xs[3] }
        fn main() -> i32 {
            let mut xs = [0, 1, 2];
            if fixed(&mut xs) != 2 { return invalid(&mut xs); }
            dynamic(&xs, 0) - slice(&xs)
        }
    "#;
    let file = check_source(Path::new("fixed.heme"), source).unwrap();
    file.enforce(&strict(&[])).unwrap();
    let ir = heme::llvm::compile_llvm_ir(&file.module).unwrap();
    for (name, checks) in [("fixed", 0), ("dynamic", 1), ("slice", 1), ("invalid", 2)] {
        let signature = format!("define internal i32 @heme_{name}(");
        let body = ir
            .split_once(&signature)
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0;
        assert_eq!(body.matches("call void @abort()").count(), checks, "{body}");
    }
}

#[test]
fn private_file_mapping_does_not_modify_the_input_or_advance_the_descriptor() {
    let file = check_file(Path::new("tests/fixtures/buffer_io.heme")).unwrap();
    file.enforce(&strict(&["buffer", "fs"])).unwrap();
    let dir = std::env::temp_dir().join(format!("heme-buffer-io-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let input = dir.join("data");
    let data = b"A\0BC\xffDEF";
    fs::write(&input, data).unwrap();
    for native in [false, true] {
        let exe = dir.join(if native { "direct" } else { "llvm" });
        if native {
            write_native_executable(&file.module, &exe).unwrap();
            if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
                continue;
            }
        } else {
            write_llvm_executable(&file.module, &exe).unwrap();
        }
        let output = Command::new(&exe)
            .stdin(fs::File::open(&input).unwrap())
            .output()
            .unwrap();
        assert!(output.status.success(), "{exe:?} {output:?}");
        assert_eq!(output.stdout, data);
        assert_eq!(fs::read(&input).unwrap(), data);
    }
    fs::remove_dir_all(dir).unwrap();
}
