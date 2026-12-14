use heme::compiler::{compile_wasm_with_target, parse, typecheck, WasmTarget};

fn run_sum_from(wasm: &[u8], start: i32, limit: i32, acc: i32) -> i32 {
    use wasmi::{Engine, Linker, Module, Store, Val};
    let engine = Engine::default();
    let module = Module::new(&engine, wasm).unwrap();
    let mut store = Store::new(&engine, ());
    let linker = Linker::<()>::new(&engine);
    let instance = linker.instantiate_and_start(&mut store, &module).unwrap();
    let func = instance.get_func(&store, "sum_from").unwrap();
    let mut results = [Val::I32(0)];
    func.call(
        &mut store,
        &[Val::I32(start), Val::I32(limit), Val::I32(acc)],
        &mut results,
    )
    .unwrap();
    match results[0] {
        Val::I32(value) => value,
        ref other => panic!("unexpected result {other:?}"),
    }
}

fn oracle(mut start: i32, limit: i32, mut acc: i32) -> i32 {
    while start < limit {
        acc = acc.wrapping_add(start);
        start = start.wrapping_add(1);
    }
    acc
}

#[test]
fn wasm_closed_form_progression_matches_wrapping_oracle() {
    let source = r#"
fn sum_from(start: i32, limit: i32, acc: i32) -> i32 {
  let mut i = start;
  let mut total = acc;
  while i < limit {
    total = total + i;
    i = i + 1;
  }
  total
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let wasm32 = compile_wasm_with_target(&module, WasmTarget::Wasm32).unwrap();
    wasmparser::Validator::new().validate_all(&wasm32).unwrap();
    let wasm64 = compile_wasm_with_target(&module, WasmTarget::Wasm64).unwrap();
    wasmparser::Validator::new().validate_all(&wasm64).unwrap();

    let cases = [
        (0, 0, 3),
        (0, 100, 0),
        (-5, 5, 7),
        (5, -3, 11),
        (-10, -3, 0),
        (2_147_483_644, 2_147_483_647, 19),
        (-2_147_483_648, -2_147_483_640, 23),
    ];
    for (start, limit, acc) in cases {
        assert_eq!(
            run_sum_from(&wasm32, start, limit, acc),
            oracle(start, limit, acc),
            "start={start} limit={limit} acc={acc}"
        );
    }
}
