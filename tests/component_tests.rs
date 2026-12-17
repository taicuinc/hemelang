use heme::compiler::{WasmTarget, compile_source_wasm_with_target, parse, typecheck};
use heme::component::{compile_source_component_with_target, generate_wit};
use std::fs;
use std::process::Command;

fn checked_module(source: &str) -> heme::compiler::ModuleAst {
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    module
}

fn validate_component(bytes: &[u8]) {
    let mut validator = wasmparser::Validator::new_with_features(
        wasmparser::WasmFeatures::WASM3 | wasmparser::WasmFeatures::COMPONENT_MODEL,
    );
    validator
        .validate_all(bytes)
        .unwrap_or_else(|e| panic!("invalid component: {e}"));
    match wit_parser::decoding::decode(bytes)
        .unwrap_or_else(|e| panic!("component did not decode as canonical interface types: {e}"))
    {
        wit_parser::decoding::DecodedWasm::Component(_, _) => {}
        _ => panic!("expected concrete component decoding"),
    }
}


fn component_bytes(values: &[u8]) -> wasmtime::component::Val {
    wasmtime::component::Val::List(
        values
            .iter()
            .map(|value| wasmtime::component::Val::U8(*value))
            .collect(),
    )
}

fn component_bytes_result(value: &wasmtime::component::Val) -> Vec<u8> {
    let wasmtime::component::Val::List(items) = value else {
        panic!("expected list result, got {value:?}")
    };
    items
        .iter()
        .map(|item| match item {
            wasmtime::component::Val::U8(byte) => *byte,
            other => panic!("expected u8 list element, got {other:?}"),
        })
        .collect()
}

fn instantiate_component(bytes: &[u8]) -> (wasmtime::Store<()>, wasmtime::component::Instance) {
    let engine = wasmtime::Engine::default();
    let component = wasmtime::component::Component::new(&engine, bytes)
        .unwrap_or_else(|e| panic!("wasmtime rejected component: {e}"));
    let linker = wasmtime::component::Linker::new(&engine);
    let mut store = wasmtime::Store::new(&engine, ());
    let instance = linker
        .instantiate(&mut store, &component)
        .unwrap_or_else(|e| panic!("wasmtime failed to instantiate component: {e}"));
    (store, instance)
}

#[test]
fn byte_list_export_executes_through_canonical_abi_in_wasmtime() {
    let source = r#"
fn greet(name: str) -> str {
  concat("hi ", name)
}
"#;
    let component = compile_source_component_with_target(source, WasmTarget::Wasm32).unwrap();
    validate_component(&component);
    let (mut store, instance) = instantiate_component(&component);
    let greet = instance.get_func(&mut store, "greet").unwrap();
    let input = [0xff, 0, b'z'];
    let mut results = [component_bytes(&[])];
    greet
        .call(&mut store, &[component_bytes(&input)], &mut results)
        .unwrap();
    let mut expected = b"hi ".to_vec();
    expected.extend(input);
    assert_eq!(component_bytes_result(&results[0]), expected);
}

#[test]
fn byte_list_capability_argument_executes_through_canonical_abi_in_wasmtime() {
    let source = r#"
fn main() -> i32 with console {
  print("ready");
  0
}
"#;
    let component = compile_source_component_with_target(source, WasmTarget::Wasm32).unwrap();
    validate_component(&component);

    let engine = wasmtime::Engine::default();
    let compiled = wasmtime::component::Component::new(&engine, &component).unwrap();
    let mut linker = wasmtime::component::Linker::new(&engine);
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Vec<u8>>::new()));
    let seen_in_host = seen.clone();
    linker
        .instance("heme:component/console@0.1.0")
        .unwrap()
        .func_wrap("print", move |_store, (message,): (Vec<u8>,)| {
            seen_in_host.lock().unwrap().push(message);
            Ok::<(), wasmtime::Error>(())
        })
        .unwrap();
    let mut store = wasmtime::Store::new(&engine, ());
    let instance = linker.instantiate(&mut store, &compiled).unwrap();
    let main = instance.get_func(&mut store, "main").unwrap();
    let mut results = [wasmtime::component::Val::S32(0)];
    main.call(&mut store, &[], &mut results).unwrap();
    assert!(matches!(results[0], wasmtime::component::Val::S32(0)));
    assert_eq!(*seen.lock().unwrap(), vec![b"ready".to_vec()]);
}

#[test]
fn byte_list_capability_result_executes_through_canonical_abi_in_wasmtime() {
    let source = r#"
fn main() -> i32 with fs, console {
  let contents = read_file("input.bin");
  print(contents);
  len(contents)
}
"#;
    let component = compile_source_component_with_target(source, WasmTarget::Wasm32).unwrap();
    validate_component(&component);

    let engine = wasmtime::Engine::default();
    let compiled = wasmtime::component::Component::new(&engine, &component).unwrap();
    let mut linker = wasmtime::component::Linker::new(&engine);
    linker
        .instance("heme:component/fs@0.1.0")
        .unwrap()
        .func_wrap("read-file", |_store, (path,): (Vec<u8>,)| {
            assert_eq!(path, b"input.bin");
            Ok::<(Vec<u8>,), wasmtime::Error>((vec![0xff, 0, b'a', b'z'],))
        })
        .unwrap();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Vec<u8>>::new()));
    let seen_in_host = seen.clone();
    linker
        .instance("heme:component/console@0.1.0")
        .unwrap()
        .func_wrap("print", move |_store, (message,): (Vec<u8>,)| {
            seen_in_host.lock().unwrap().push(message);
            Ok::<(), wasmtime::Error>(())
        })
        .unwrap();
    let mut store = wasmtime::Store::new(&engine, ());
    let instance = linker.instantiate(&mut store, &compiled).unwrap();
    let main = instance.get_func(&mut store, "main").unwrap();
    let mut results = [wasmtime::component::Val::S32(0)];
    main.call(&mut store, &[], &mut results).unwrap();
    assert!(matches!(results[0], wasmtime::component::Val::S32(4)));
    assert_eq!(*seen.lock().unwrap(), vec![vec![0xff, 0, b'a', b'z']]);
}


#[test]
fn byte_list_imports_and_exports_share_one_canonical_allocator() {
    let source = r#"
fn echo(name: str) -> str with console {
  print("start");
  concat(name, "!")
}
"#;
    let component = compile_source_component_with_target(source, WasmTarget::Wasm32).unwrap();
    validate_component(&component);

    let engine = wasmtime::Engine::default();
    let compiled = wasmtime::component::Component::new(&engine, &component).unwrap();
    let mut linker = wasmtime::component::Linker::new(&engine);
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Vec<u8>>::new()));
    let seen_in_host = seen.clone();
    linker
        .instance("heme:component/console@0.1.0")
        .unwrap()
        .func_wrap("print", move |_store, (message,): (Vec<u8>,)| {
            seen_in_host.lock().unwrap().push(message);
            Ok::<(), wasmtime::Error>(())
        })
        .unwrap();
    let mut store = wasmtime::Store::new(&engine, ());
    let instance = linker.instantiate(&mut store, &compiled).unwrap();
    let echo = instance.get_func(&mut store, "echo").unwrap();

    for input in [b"one".as_slice(), b"".as_slice(), &[0xff, 0, b'z']] {
        let mut results = [component_bytes(&[])];
        echo.call(&mut store, &[component_bytes(input)], &mut results)
            .unwrap();
        let mut expected = input.to_vec();
        expected.push(b'!');
        assert_eq!(component_bytes_result(&results[0]), expected);
    }
    assert_eq!(*seen.lock().unwrap(), vec![b"start".to_vec(), b"start".to_vec(), b"start".to_vec()]);
}


#[test]
fn byte_list_multiple_parameters_preserve_canonical_order_in_wasmtime() {
    let source = r#"
fn surround(prefix: str, n: i32, suffix: str) -> str {
  concat(prefix, concat(byte_string(48 + (n % 10)), suffix))
}

fn main() -> i32 with fs {
  write_file("out.bin", "abc");
  0
}
"#;
    let component = compile_source_component_with_target(source, WasmTarget::Wasm32).unwrap();
    validate_component(&component);

    let engine = wasmtime::Engine::default();
    let compiled = wasmtime::component::Component::new(&engine, &component).unwrap();
    let mut linker = wasmtime::component::Linker::new(&engine);
    linker
        .instance("heme:component/fs@0.1.0")
        .unwrap()
        .func_wrap(
            "write-file",
            |_store, (path, contents): (Vec<u8>, Vec<u8>)| {
                assert_eq!(path, b"out.bin");
                assert_eq!(contents, b"abc");
                Ok::<(), wasmtime::Error>(())
            },
        )
        .unwrap();
    let mut store = wasmtime::Store::new(&engine, ());
    let instance = linker.instantiate(&mut store, &compiled).unwrap();

    let surround = instance.get_func(&mut store, "surround").unwrap();
    let mut surround_results = [component_bytes(&[])];
    surround
        .call(
            &mut store,
            &[
                component_bytes(b"<"),
                wasmtime::component::Val::S32(42),
                component_bytes(b">"),
            ],
            &mut surround_results,
        )
        .unwrap();
    assert_eq!(component_bytes_result(&surround_results[0]), b"<2>");

    let main = instance.get_func(&mut store, "main").unwrap();
    let mut main_results = [wasmtime::component::Val::S32(0)];
    main.call(&mut store, &[], &mut main_results).unwrap();
    assert!(matches!(main_results[0], wasmtime::component::Val::S32(0)));
}

#[test]
fn wit_generation_describes_capability_interfaces_and_exports() {
    let source = r#"
fn main() -> i32 with args, console {
  print("ready");
  arg_count()
}
"#;
    let module = checked_module(source);
    let wit = generate_wit(&module).unwrap();
    assert!(wit.contains("package heme:component@0.1.0;"));
    assert!(wit.contains("interface console {"));
    assert!(wit.contains("print: func(message: list<u8>);"));
    assert!(wit.contains("interface args {"));
    assert!(wit.contains("arg-count: func() -> s32;"));
    assert!(wit.contains("import console;"));
    assert!(wit.contains("import args;"));
    assert!(wit.contains("export main: func() -> s32;"));

    let mut resolve = wit_parser::Resolve::new();
    resolve
        .push_str("heme-component.wit", &wit)
        .unwrap_or_else(|e| panic!("generated WIT did not parse: {e}\n{wit}"));
}

#[test]
fn scalar_component_validates_and_exports_canonical_functions() {
    let source = r#"
fn add(a: i32, b: i32) -> i32 {
  a + b
}

fn main() -> i32 {
  add(19, 23)
}
"#;
    let component = compile_source_component_with_target(source, WasmTarget::Wasm32).unwrap();
    assert_eq!(&component[..8], b"\0asm\x0d\0\x01\0");
    validate_component(&component);
    let core = compile_source_wasm_with_target(source, WasmTarget::Wasm32).unwrap();
    assert!(
        component.len() - core.len() <= 128,
        "scalar component wrapper should stay minimal: core={} component={}",
        core.len(),
        component.len()
    );
}

#[test]
fn component_supports_bool_parameters_and_results() {
    let source = r#"
fn invert(x: bool) -> bool {
  !x
}
"#;
    let component = compile_source_component_with_target(source, WasmTarget::Wasm32).unwrap();
    validate_component(&component);
}

#[test]
fn component_uses_wit_normalized_parameter_names() {
    let source = r#"
fn echo(first_value: i32) -> i32 {
  first_value
}
"#;
    let component = compile_source_component_with_target(source, WasmTarget::Wasm32).unwrap();
    let wit_parser::decoding::DecodedWasm::Component(resolve, world_id) =
        wit_parser::decoding::decode(&component).unwrap()
    else {
        panic!("expected concrete component decoding")
    };
    let world = &resolve.worlds[world_id];
    let function = world
        .exports
        .values()
        .find_map(|item| match item {
            wit_parser::WorldItem::Function(function) if function.name == "echo" => Some(function),
            _ => None,
        })
        .expect("echo export");
    assert_eq!(function.params[0].name, "first-value");
}

#[test]
fn component_switches_to_indirect_parameters_above_flat_limit() {
    let params16 = (0..16)
        .map(|index| format!("p{index}: i32"))
        .collect::<Vec<_>>()
        .join(", ");
    let valid = format!("fn wide({params16}) -> i32 {{ p0 }}\n");
    let component = compile_source_component_with_target(&valid, WasmTarget::Wasm32).unwrap();
    validate_component(&component);

    let params17 = (0..17)
        .map(|index| format!("p{index}: i32"))
        .collect::<Vec<_>>()
        .join(", ");
    let wide = format!("fn wide({params17}) -> i32 {{ p0 + p16 }}\n");
    let component = compile_source_component_with_target(&wide, WasmTarget::Wasm32).unwrap();
    validate_component(&component);
    let (mut store, instance) = instantiate_component(&component);
    let func = instance.get_func(&mut store, "wide").unwrap();
    use wasmtime::component::Val;
    let inputs = (0..17).map(|i| Val::S32(i + 13)).collect::<Vec<_>>();
    let mut results = [Val::S32(0)];
    func.call(&mut store, &inputs, &mut results).unwrap();
    assert_eq!(results[0], Val::S32(42));
    let error = compile_source_component_with_target(&wide, WasmTarget::Wasm64).unwrap_err();
    assert!(
        error
            .0
            .contains("canonical ABI maximum of 16 flat scalar parameters"),
        "{error}"
    );
}

#[test]
fn wit_rejects_canonical_name_collisions_in_boundary_names() {
    let record_source = r#"
fn f(x: { fooBar: i32, foobar: i32 }) -> i32 {
  x.fooBar + x.foobar
}
"#;
    let error = generate_wit(&checked_module(record_source)).unwrap_err();
    assert!(
        error
            .0
            .contains("record fields have canonically duplicate WIT names"),
        "{error}"
    );

    let variant_source = r#"
enum Choice {
  FooBar,
  Foobar,
}
fn choose(x: i32) -> Choice {
  Choice::FooBar
}
"#;
    let error = generate_wit(&checked_module(variant_source)).unwrap_err();
    assert!(
        error
            .0
            .contains("variants in enum Choice have canonically duplicate WIT names"),
        "{error}"
    );

    let param_source = r#"
fn f(fooBar: i32, foobar: i32) -> i32 {
  fooBar + foobar
}
"#;
    let error = generate_wit(&checked_module(param_source)).unwrap_err();
    assert!(
        error
            .0
            .contains("parameters have canonically duplicate WIT names"),
        "{error}"
    );
}

#[test]
fn keyword_colliding_boundary_names_are_rejected() {
    let source = "fn interface(x: i32) -> i32 { x }\n";
    let error = generate_wit(&checked_module(source)).unwrap_err();
    assert!(
        error.0.contains("normalizes to WIT keyword interface"),
        "{error}"
    );
    let error = compile_source_component_with_target(source, WasmTarget::Wasm32).unwrap_err();
    assert!(
        error.0.contains("normalizes to WIT keyword interface"),
        "{error}"
    );
}

#[test]
fn generated_type_names_use_canonical_uniqueness() {
    let source = r#"
enum FooBar {
  A,
}
enum Foobar {
  B,
}
fn f(x: FooBar) -> FooBar { x }
fn g(y: Foobar) -> Foobar { y }
"#;
    let wit = generate_wit(&checked_module(source)).unwrap();
    assert!(wit.contains("variant foo-bar"), "{wit}");
    assert!(wit.contains("variant foobar-2"), "{wit}");
    let mut resolve = wit_parser::Resolve::new();
    resolve.push_str("canonical-types.wit", &wit).unwrap();
}

#[test]
fn wit_rejects_fixed_array_lengths_above_u32() {
    let source = "fn f(xs: [i32; 4294967296]) -> i32 { 0 }\n";
    let error = generate_wit(&checked_module(source)).unwrap_err();
    assert!(
        error
            .0
            .contains("fixed array length 4294967296 exceeds the u32 range"),
        "{error}"
    );
}

#[test]
fn wit_generation_includes_modern_env_and_entropy_capabilities() {
    let source = r#"
fn main() -> i32 with env, entropy {
  let random = sys_getrandom(4);
  random.errno + sys_envp_count() + len(sys_envp(0)) + i32(sys_auxv(3i64))
}
"#;
    let wit = generate_wit(&checked_module(source)).unwrap();
    assert!(wit.contains("interface entropy {"), "{wit}");
    assert!(wit.contains("sys-getrandom: func(count: s32)"), "{wit}");
    assert!(wit.contains("interface env {"), "{wit}");
    assert!(wit.contains("sys-envp-count: func() -> s32;"), "{wit}");
    assert!(
        wit.contains("sys-envp: func(index: s32) -> list<u8>;"),
        "{wit}"
    );
    assert!(wit.contains("sys-auxv: func(key: s64) -> s64;"), "{wit}");
    let mut resolve = wit_parser::Resolve::new();
    resolve.push_str("modern-capabilities.wit", &wit).unwrap();
}

#[test]
fn wit_generation_includes_pipe_and_process_capabilities() {
    let source = r#"
fn main() -> i32 with pipe, process {
  let p = sys_pipe2(0);
  let argv = ["sh"];
  let envp = array(0, "");
  let exec_rc = sys_execve("/bin/sh", argv, envp);
  let waited = sys_wait4(0, 0);
  p.errno + i32(sys_dup(0) + sys_dup3(0, 1, 0) + sys_fork() + exec_rc) + waited.errno
}
"#;
    let wit = generate_wit(&checked_module(source)).unwrap();
    assert!(wit.contains("interface pipe {"), "{wit}");
    assert!(wit.contains("sys-pipe2: func(pipe-flags: s32)"), "{wit}");
    assert!(wit.contains("sys-dup3: func(oldfd: s32, newfd: s32, dup-flags: s32) -> s64;"), "{wit}");
    assert!(wit.contains("interface process {"), "{wit}");
    assert!(wit.contains("sys-fork: func() -> s64;"), "{wit}");
    assert!(wit.contains("sys-execve: func(path: list<u8>, argv: list<list<u8>>, envp: list<list<u8>>) -> s64;"), "{wit}");
    assert!(wit.contains("sys-wait4: func(pid: s32, options: s32)"), "{wit}");
    let mut resolve = wit_parser::Resolve::new();
    resolve.push_str("process-pipe-capabilities.wit", &wit).unwrap();
}

#[test]
fn scalar_capability_import_is_lowered_into_core_env_instance() {
    let source = r#"
fn main() -> i32 with args {
  arg_count() + 1
}
"#;
    let component = compile_source_component_with_target(source, WasmTarget::Wasm32).unwrap();
    validate_component(&component);

    let mut saw_core_module = false;
    let mut lowered = 0usize;
    let mut lifted = 0usize;
    let mut import_names = Vec::new();
    let mut export_names = Vec::new();
    for payload in wasmparser::Parser::new(0).parse_all(&component) {
        match payload.unwrap() {
            wasmparser::Payload::ModuleSection { .. } => saw_core_module = true,
            wasmparser::Payload::ComponentCanonicalSection(reader) => {
                for function in reader {
                    match function.unwrap() {
                        wasmparser::CanonicalFunction::Lower { options, .. } => {
                            assert!(options.is_empty());
                            lowered += 1;
                        }
                        wasmparser::CanonicalFunction::Lift { options, .. } => {
                            assert!(options.is_empty());
                            lifted += 1;
                        }
                        other => panic!("unexpected canonical function: {other:?}"),
                    }
                }
            }
            wasmparser::Payload::ComponentImportSection(reader) => {
                import_names.extend(
                    reader
                        .into_iter()
                        .map(|import| import.unwrap().name.name.to_string()),
                );
            }
            wasmparser::Payload::ComponentExportSection(reader) => {
                export_names.extend(
                    reader
                        .into_iter()
                        .map(|export| export.unwrap().name.name.to_string()),
                );
            }
            _ => {}
        }
    }
    assert!(saw_core_module);
    assert_eq!(lowered, 1, "arg-count must be canonically lowered");
    assert_eq!(lifted, 1, "main must be canonically lifted");
    assert_eq!(import_names, vec!["heme:component/args@0.1.0"]);
    assert_eq!(export_names, vec!["main"]);
}

#[test]
fn scalar_component_supports_opt_in_wasm64_core() {
    let source = r#"
fn main() -> i64 {
  42i64
}
"#;
    let component = compile_source_component_with_target(source, WasmTarget::Wasm64).unwrap();
    validate_component(&component);
    let mut saw_memory64 = false;
    for payload in wasmparser::Parser::new(0).parse_all(&component) {
        if let wasmparser::Payload::MemorySection(reader) = payload.unwrap() {
            for memory in reader {
                saw_memory64 |= memory.unwrap().memory64;
            }
        }
    }
    assert!(saw_memory64, "embedded wasm64 core must use memory64");
}

#[test]
fn component_encoder_supports_byte_lists_and_distinguishes_composite_imports() {
    let source = r#"
fn greet(name: str) -> str {
  name
}
"#;
    let component = compile_source_component_with_target(source, WasmTarget::Wasm32).unwrap();
    validate_component(&component);

    let source = r#"
fn main() -> i32 with console {
  print("ready");
  0
}
"#;
    let component = compile_source_component_with_target(source, WasmTarget::Wasm32).unwrap();
    validate_component(&component);

    let composite_capability = r#"
fn main() -> i32 with fs {
  let r = sys_read(0, 1);
  r.errno
}
"#;
    let error = compile_source_component_with_target(composite_capability, WasmTarget::Wasm32)
        .unwrap_err();
    assert!(
        error.0.contains("record") && error.0.contains("not yet supported"),
        "{error}"
    );

    let composite_export = r#"
fn pair(x: i32) -> (i32, str) {
  tuple(x, "x")
}
"#;
    let component =
        compile_source_component_with_target(composite_export, WasmTarget::Wasm32).unwrap();
    validate_component(&component);
    let (mut store, instance) = instantiate_component(&component);
    let pair = instance.get_func(&mut store, "pair").unwrap();
    use wasmtime::component::Val;
    let mut results = [Val::S32(0)];
    pair.call(&mut store, &[Val::S32(-42)], &mut results)
        .unwrap();
    assert_eq!(
        results[0],
        Val::Tuple(vec![Val::S32(-42), component_bytes(b"x")])
    );

    let error = compile_source_component_with_target(source, WasmTarget::Wasm64).unwrap_err();
    assert!(
        error.0.contains("wasm32 only") && error.0.contains("memory64"),
        "{error}"
    );

    let duplicate_names = r#"
fn f(foo_bar: i32, fooBar: i32) -> i32 {
  foo_bar + fooBar
}
"#;
    let error =
        compile_source_component_with_target(duplicate_names, WasmTarget::Wasm32).unwrap_err();
    assert!(
        error
            .0
            .contains("parameters have canonically duplicate WIT names around foo-bar"),
        "{error}"
    );

    let ptr_source = r#"
fn opaque(p: ptr) -> ptr {
  p
}
"#;
    let error = compile_source_component_with_target(ptr_source, WasmTarget::Wasm32).unwrap_err();
    assert!(
        error
            .0
            .contains("opaque foreign pointers cannot cross a component boundary"),
        "{error}"
    );
    let wit_error = generate_wit(&checked_module(ptr_source)).unwrap_err();
    assert!(
        wit_error
            .0
            .contains("opaque foreign pointers cannot cross a component boundary"),
        "{wit_error}"
    );
}

#[test]
fn wit_generation_supports_records_lists_tuples_and_variants() {
    let source = r#"
enum Choice {
  Empty,
  Value(i32),
}

fn choose(x: i32) -> Choice {
  Choice::Value(x)
}

fn pair(x: i32) -> (i32, str) {
  tuple(x, "x")
}

fn main() -> i32 with fs {
  let r = sys_read(0, 1);
  r.errno
}
"#;
    let module = checked_module(source);
    let wit = generate_wit(&module).unwrap();
    assert!(wit.contains("record heme-record-1"));
    assert!(wit.contains("data: list<u8>,"));
    assert!(wit.contains("errno: s32,"));
    assert!(wit.contains("variant choice"));
    assert!(wit.contains("empty,"));
    assert!(wit.contains("value(s32),"));
    assert!(wit.contains("export pair: func(x: s32) -> tuple<s32, list<u8>>;"));

    let mut resolve = wit_parser::Resolve::new();
    resolve
        .push_str("heme-component.wit", &wit)
        .unwrap_or_else(|e| {
            panic!(
                "generated composite WIT did not parse: {e}
{wit}"
            )
        });
}

#[test]
fn wit_generation_preserves_fixed_array_lengths() {
    let source = r#"
fn takes_fixed(xs: [i32; 3]) -> i32 {
  xs[0] + xs[1] + xs[2]
}
"#;
    let module = checked_module(source);
    let wit = generate_wit(&module).unwrap();
    assert!(wit.contains("export takes-fixed: func(xs: list<s32, 3>) -> s32;"));
    let mut resolve = wit_parser::Resolve::new();
    resolve.push_str("fixed-array.wit", &wit).unwrap();
}

#[test]
fn wit_generation_rejects_recursive_boundary_types_without_overflowing() {
    let source = r#"
enum Tree {
  Leaf(i32),
  Node({ left: Tree, right: Tree })
}

fn sum_tree(t: Tree) -> i32 {
  match t {
    Tree::Leaf(x) => { x }
    Tree::Node(n) => { sum_tree(n.left) + sum_tree(n.right) }
  }
}
"#;
    let module = checked_module(source);
    let error = generate_wit(&module).unwrap_err();
    assert!(error.0.contains("recursive enum type Tree"));
}

#[test]
fn same_shaped_exports_keep_distinct_parameter_names() {
    let source = r#"
fn add(left: i32, right: i32) -> i32 { left + right }
fn sub(x: i32, y: i32) -> i32 { x - y }
"#;
    let component = compile_source_component_with_target(source, WasmTarget::Wasm32).unwrap();
    validate_component(&component);
    let text = String::from_utf8_lossy(&component);
    for name in ["left", "right", "x", "y"] {
        assert!(text.contains(name), "missing parameter name {name}");
    }
}

#[test]
fn component_supports_multiple_scalar_capability_interfaces() {
    let source = r#"
fn main() -> i64 with args, fs, clock {
  let argc = arg_count();
  let close_rc = sys_close(9999);
  let now = clock_monotonic_ns();
  close_rc + now + i64(argc)
}
"#;
    let component = compile_source_component_with_target(source, WasmTarget::Wasm32).unwrap();
    validate_component(&component);
    let text = String::from_utf8_lossy(&component);
    for interface in [
        "heme:component/args@0.1.0",
        "heme:component/fs@0.1.0",
        "heme:component/clock@0.1.0",
    ] {
        assert!(text.contains(interface), "missing {interface}");
    }
}

#[test]
fn component_scalar_boundary_may_use_composites_internally() {
    let source = r#"
fn main() -> i32 {
  let pair = tuple("ab", [1, 2, 3]);
  len(pair.0) + len(pair.1)
}
"#;
    let component = compile_source_component_with_target(source, WasmTarget::Wasm32).unwrap();
    validate_component(&component);
}

#[test]
fn wit_and_component_reject_export_name_collisions() {
    let source = r#"
fn fooBar() -> i32 { 1 }
fn foobar() -> i32 { 2 }
"#;
    let module = checked_module(source);
    assert!(
        generate_wit(&module)
            .unwrap_err()
            .0
            .contains("canonically duplicate WIT names")
    );
    assert!(
        compile_source_component_with_target(source, WasmTarget::Wasm32)
            .unwrap_err()
            .0
            .contains("canonically duplicate WIT names")
    );
}

#[test]
fn cli_emits_wit_and_valid_component() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let base =
        std::env::temp_dir().join(format!("heme-component-cli-{}-{nonce}", std::process::id()));
    let input = base.with_extension("heme");
    let wit_out = base.with_extension("wit");
    let component_out = base.with_extension("component.wasm");
    fs::write(
        &input,
        "fn add(a: i32, b: i32) -> i32 { a + b }
fn main() -> i32 { add(1, 2) }
",
    )
    .unwrap();

    let status = Command::new(env!("CARGO_BIN_EXE_heme"))
        .args([
            "wit",
            input.to_str().unwrap(),
            "-o",
            wit_out.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    let wit = fs::read_to_string(&wit_out).unwrap();
    let mut resolve = wit_parser::Resolve::new();
    resolve.push_str("cli.wit", &wit).unwrap();

    let status = Command::new(env!("CARGO_BIN_EXE_heme"))
        .args([
            "component",
            input.to_str().unwrap(),
            "-o",
            component_out.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    validate_component(&fs::read(&component_out).unwrap());

    for path in [input, wit_out, component_out] {
        let _ = fs::remove_file(path);
    }
}

#[test]
fn component_encoder_honestly_rejects_pipe_process_composite_capabilities() {
    let pipe_source = r#"
fn main() -> i32 with pipe {
  sys_pipe2(0).errno
}
"#;
    let error = compile_source_component_with_target(pipe_source, WasmTarget::Wasm32).unwrap_err();
    assert!(
        error.0.contains("component capability sys_pipe2 result:")
            && error.0.contains("record is not yet supported")
            && error
                .0
                .contains("Other composite values are limited to wasm32 exports"),
        "{error}"
    );

    let process_source = r#"
fn main() -> i32 with process {
  let argv = ["sh"];
  let envp = array(0, "");
  i32(sys_execve("/bin/sh", argv, envp))
}
"#;
    let error = compile_source_component_with_target(process_source, WasmTarget::Wasm32).unwrap_err();
    assert!(
        error.0.contains("component capability sys_execve parameter argv:")
            && error.0.contains("Other composite values are limited to wasm32 exports"),
        "{error}"
    );
}

#[test]
fn f64_component_round_trip_preserves_negative_zero_and_fractions() {
    use wasmtime::component::Val;
    let source = "fn half(x: f64) -> f64 { x * 0.5 }";
    let component = compile_source_component_with_target(source, WasmTarget::Wasm32).unwrap();
    validate_component(&component);
    let (mut store, instance) = instantiate_component(&component);
    let half = instance.get_func(&mut store, "half").unwrap();
    for x in [-0.0_f64, 1.25, -3.5, f64::MAX] {
        let mut results = [Val::Float64(0.0)];
        half.call(&mut store, &[Val::Float64(x)], &mut results)
            .unwrap();
        let Val::Float64(y) = results[0] else {
            panic!("expected f64")
        };
        assert_eq!(y.to_bits(), (x * 0.5).to_bits());
    }
}

fn component_echo(source: &str, name: &str, cases: &[wasmtime::component::Val]) {
    use wasmtime::component::Val;
    let bytes = compile_source_component_with_target(source, WasmTarget::Wasm32).unwrap();
    validate_component(&bytes);
    let (mut store, instance) = instantiate_component(&bytes);
    let f = instance.get_func(&mut store, name).unwrap();
    for input in cases {
        let mut out = [Val::S32(0)];
        f.call(&mut store, std::slice::from_ref(input), &mut out)
            .unwrap();
        assert_eq!(&out[0], input);
    }
}

#[test]
fn f32_components_preserve_width_in_scalars_lists_and_joined_variants() {
    use wasmtime::component::Val::*;
    let src = "fn half(x: f32) -> f32 { x * 0.5f32 }";
    assert!(generate_wit(&checked_module(src)).unwrap().contains("f32"));
    let bytes = compile_source_component_with_target(src, WasmTarget::Wasm32).unwrap();
    validate_component(&bytes);
    let (mut store, instance) = instantiate_component(&bytes);
    let half = instance.get_func(&mut store, "half").unwrap();
    for x in [-0.0_f32, 1.25, -3.5, f32::MAX, f32::MIN_POSITIVE] {
        let mut result = [Float32(0.0)];
        half.call(&mut store, &[Float32(x)], &mut result).unwrap();
        let Float32(y) = result[0] else { panic!("expected f32") };
        assert_eq!(y.to_bits(), (x * 0.5).to_bits());
    }
    component_echo(
        "fn echo(x: [f32]) -> [f32] { x }",
        "echo",
        &[List(vec![Float32(-1.25), Float32(f32::MIN_POSITIVE), Float32(3.5)])],
    );
    for other in ["i32", "i64", "f64"] {
        component_echo(
            &format!("enum Sample {{ Small(f32), Other({other}) }} fn echo(x: Sample) -> Sample {{ x }}"),
            "echo",
            &[Variant("small".into(), Some(Box::new(Float32(-123.75))))],
        );
    }
}

#[test]
fn component_nested_record_fields_are_aligned_and_named() {
    use wasmtime::component::Val::*;
    let src = r#"
type Data = { value: (bool, i64, str), aFlag: bool, rows: [{ x: f64, data: str }] };
fn echo(arg: Data) -> Data {
  { rows: arg.rows, value: tuple(arg.value.0, arg.value.1, arg.value.2), aFlag: arg.aFlag }
}"#;
    let input = Record(vec![
        ("a-flag".into(), Bool(true)),
        (
            "rows".into(),
            List(vec![
                Record(vec![
                    ("data".into(), component_bytes(&[0, 255, 1])),
                    ("x".into(), Float64(3.5)),
                ]),
                Record(vec![
                    ("data".into(), component_bytes(b"")),
                    ("x".into(), Float64(-9.25)),
                ]),
            ]),
        ),
        (
            "value".into(),
            Tuple(vec![Bool(false), S64(i64::MIN), component_bytes(b"hello")]),
        ),
    ]);
    component_echo(src, "echo", &[input]);
}

#[test]
fn component_lists_handle_empty_large_nested_and_boolean_inputs() {
    use wasmtime::component::Val::*;
    component_echo(
        "fn nums(xs: [i64]) -> [i64] { xs }",
        "nums",
        &[
            List(vec![]),
            List((0..25000).map(|i| S64(i * -77777777)).collect()),
        ],
    );
    component_echo(
        "fn boolean_list(xs: [[bool]]) -> [[bool]] { xs }",
        "boolean-list",
        &[List(vec![
            List(vec![]),
            List(vec![Bool(true), Bool(false), Bool(true)]),
        ])],
    );
    component_echo(
        "fn nested(xs: [(i32, [str])]) -> [(i32, [str])] { xs }",
        "nested",
        &[List(vec![Tuple(vec![
            S32(-42),
            List(vec![component_bytes(&[0, 128, 255])]),
        ])])],
    );
}

#[test]
fn component_variant_conversions_preserve_tags_and_joined_payload_bits() {
    use wasmtime::component::Val::*;
    let src = r#"
enum Choice { Empty, Text(str), Count(i32), Fraction(f64), Wide(i64) }
fn choose(c: Choice) -> Choice {
  match c {
    Choice::Empty => { Choice::Empty }
    Choice::Text(v) => { Choice::Text(v) }
    Choice::Count(v) => { Choice::Count(v) }
    Choice::Fraction(v) => { Choice::Fraction(v) }
    Choice::Wide(v) => { Choice::Wide(v) }
  }
}"#;
    component_echo(
        src,
        "choose",
        &[
            Variant("empty".into(), None),
            Variant("text".into(), Some(Box::new(component_bytes(&[0, 255])))),
            Variant("count".into(), Some(Box::new(S32(-13)))),
            Variant("fraction".into(), Some(Box::new(Float64(-23.75)))),
            Variant("wide".into(), Some(Box::new(S64(i64::MIN)))),
        ],
    );
    component_echo(
        "enum Flag { Off, On } fn toggle(v: Flag) -> Flag { v }",
        "toggle",
        &[Variant("on".into(), None), Variant("off".into(), None)],
    );
}

#[test]
fn component_rejects_recursive_and_mutable_boundaries_without_panicking() {
    for src in [
        "enum Tree { Leaf, Branch([Tree]) } fn echo(x: Tree) -> Tree { x }",
        "fn echo(x: [mut i32]) -> [mut i32] { x }",
        "fn echo(x: ([mut i32], bool)) -> i32 { 0 }",
    ] {
        let error = compile_source_component_with_target(src, WasmTarget::Wasm32).unwrap_err();
        assert!(error.to_string().contains("boundary"), "{error}");
    }
}

#[test]
fn component_post_return_reuses_only_cleared_memory_after_lifting() {
    use wasmtime::component::{Component, Linker};
    use wasmtime::{Engine, Store, StoreLimitsBuilder};
    let src = r#"
fn copy_plus(data: str) -> str { concat(data, "!") }
fn dirty(n: i32) -> i64 { let v = array(n, 99); i64(v[n - 1]) }
fn fresh(n: i32) -> i32 { let v = array(n, 0); v[n - 1] }
fn single(v: { x: f64 }) -> { x: f64 } { v }
fn nothing() -> unit { return; }
"#;
    let bytes = compile_source_component_with_target(src, WasmTarget::Wasm32).unwrap();
    validate_component(&bytes);
    let engine = Engine::default();
    let component = Component::new(&engine, &bytes).unwrap();
    let mut store = Store::new(
        &engine,
        StoreLimitsBuilder::new().memory_size(4 * 65536).build(),
    );
    store.limiter(|limits| limits);
    let instance = Linker::new(&engine)
        .instantiate(&mut store, &component)
        .unwrap();
    let copy = instance
        .get_typed_func::<(Vec<u8>,), (Vec<u8>,)>(&mut store, "copy-plus")
        .unwrap();
    let dirty = instance
        .get_typed_func::<(i32,), (i64,)>(&mut store, "dirty")
        .unwrap();
    let fresh = instance
        .get_typed_func::<(i32,), (i32,)>(&mut store, "fresh")
        .unwrap();
    for i in 0..32 {
        let mut value = vec![i; 50000];
        let (got,) = copy.call(&mut store, (value.clone(),)).unwrap();
        value.push(b'!');
        assert_eq!(got, value);
        assert_eq!(dirty.call(&mut store, (16000,)).unwrap(), (99,));
        assert_eq!(fresh.call(&mut store, (16000,)).unwrap(), (0,));
    }
}
