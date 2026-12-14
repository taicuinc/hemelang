use heme::compiler::{compile_wasm_with_target, parse, typecheck, WasmTarget};

fn compile_both(source: &str) -> (Vec<u8>, Vec<u8>) {
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let wasm32 = compile_wasm_with_target(&module, WasmTarget::Wasm32).unwrap();
    wasmparser::Validator::new().validate_all(&wasm32).unwrap();
    let wasm64 = compile_wasm_with_target(&module, WasmTarget::Wasm64).unwrap();
    wasmparser::Validator::new().validate_all(&wasm64).unwrap();
    (wasm32, wasm64)
}

fn run_i32(wasm: &[u8], function: &str, args: &[i32]) -> i32 {
    use wasmi::{Engine, Linker, Module, Store, Val};
    let engine = Engine::default();
    let module = Module::new(&engine, wasm).unwrap();
    let mut store = Store::new(&engine, ());
    let linker = Linker::<()>::new(&engine);
    let instance = linker.instantiate_and_start(&mut store, &module).unwrap();
    let func = instance.get_func(&store, function).unwrap();
    let params = args.iter().copied().map(Val::I32).collect::<Vec<_>>();
    let mut results = [Val::I32(0)];
    func.call(&mut store, &params, &mut results).unwrap();
    match results[0] {
        Val::I32(value) => value,
        ref other => panic!("unexpected result {other:?}"),
    }
}

fn loop_count_and_i32_consts(wasm: &[u8]) -> (usize, Vec<i32>) {
    let mut loops = 0;
    let mut consts = Vec::new();
    for payload in wasmparser::Parser::new(0).parse_all(wasm) {
        let wasmparser::Payload::CodeSectionEntry(body) = payload.unwrap() else {
            continue;
        };
        let mut reader = body.get_operators_reader().unwrap();
        while !reader.eof() {
            match reader.read().unwrap() {
                wasmparser::Operator::Loop { .. } => loops += 1,
                wasmparser::Operator::I32Const { value } => consts.push(value),
                _ => {}
            }
        }
    }
    (loops, consts)
}

fn progression_oracle(mut start: i32, limit: i32, mut acc: i32) -> i32 {
    while start < limit {
        acc = acc.wrapping_add(start);
        start = start.wrapping_add(1);
    }
    acc
}

fn progression_closed_form(start: i32, limit: i32, acc: i32) -> i32 {
    if start >= limit {
        return acc;
    }
    let count = limit as i128 - start as i128;
    let sum = count * start as i128 + count * (count - 1) / 2;
    let modulus = 1i128 << 32;
    let sum_mod = sum.rem_euclid(modulus);
    ((acc as u32 as i128 + sum_mod) % modulus) as u32 as i32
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
    let (wasm32, wasm64) = compile_both(source);
    assert_eq!(loop_count_and_i32_consts(&wasm32).0, 0, "closed-form fast path did not fire");
    assert_eq!(loop_count_and_i32_consts(&wasm64).0, 0, "wasm64 closed-form fast path did not fire");

    let cases = [
        (0, 0, 3),
        (0, 100, 0),
        (-5, 5, 7),
        (5, -3, 11),
        (-10, -3, 0),
        (2_147_483_644, 2_147_483_647, 19),
        (-2_147_483_648, -2_147_483_640, 23),
        (0, 1, i32::MAX),
        (0, 2, i32::MIN),
        (-1, 1, i32::MAX),
        (-1, 2, i32::MIN),
    ];
    for (start, limit, acc) in cases {
        assert_eq!(
            run_i32(&wasm32, "sum_from", &[start, limit, acc]),
            progression_oracle(start, limit, acc),
            "start={start} limit={limit} acc={acc}"
        );
    }
}

#[test]
fn wasm_closed_form_progression_const_limit_commuted_and_extreme_counts() {
    let source = r#"
fn sum_const(start: i32, acc: i32) -> i32 {
  let mut i = start;
  let mut total = acc;
  while i < 17 {
    total = i + total;
    i = 1 + i;
  }
  total
}
"#;
    let (wasm32, wasm64) = compile_both(source);
    assert_eq!(loop_count_and_i32_consts(&wasm32).0, 0, "const-limit commuted fast path did not fire");
    assert_eq!(loop_count_and_i32_consts(&wasm64).0, 0);
    for (start, acc) in [
        (0, 0),
        (16, i32::MAX),
        (17, i32::MIN),
        (18, -7),
        (-20, i32::MAX),
    ] {
        assert_eq!(
            run_i32(&wasm32, "sum_const", &[start, acc]),
            progression_oracle(start, 17, acc),
            "start={start} acc={acc}"
        );
    }

    let variable_source = r#"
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
    let (variable_wasm, _) = compile_both(variable_source);
    for (start, limit, acc) in [
        (i32::MIN, i32::MAX, 0),          // maximum count: 2^32 - 1, odd
        (i32::MIN, i32::MAX - 1, -1),     // maximum even count: 2^32 - 2
        (i32::MIN + 1, i32::MAX, i32::MAX),
        (i32::MAX - 1, i32::MAX, i32::MIN),
    ] {
        assert_eq!(
            run_i32(&variable_wasm, "sum_from", &[start, limit, acc]),
            progression_closed_form(start, limit, acc),
            "start={start} limit={limit} acc={acc}"
        );
    }
}

fn affine_mix_oracle(start: i32, limit: i32, mut x: i32, mut y: i32, mut acc: i32) -> i32 {
    let mut i = start;
    while i < limit {
        x = x.wrapping_mul(1103515245).wrapping_add(12345);
        y = y.wrapping_mul(-7).wrapping_sub(11);
        let t = (x >> 5).wrapping_add(y & 65535).wrapping_add(i);
        acc ^= t ^ x;
        i = i.wrapping_add(1);
    }
    acc ^ x.wrapping_add(y).wrapping_add(i)
}

fn affine_coeffs(a: i32, b: i32, steps: usize) -> (i32, i32) {
    let mut ak = a;
    let mut bk = b;
    for _ in 1..steps {
        ak = ak.wrapping_mul(a);
        bk = bk.wrapping_mul(a).wrapping_add(b);
    }
    (ak, bk)
}

#[test]
fn wasm_affine_recurrence_unrolling_matches_randomized_wrapping_oracle() {
    let source = r#"
fn mix_general(start: i32, limit: i32, x0: i32, y0: i32, acc0: i32) -> i32 {
  let mut i = start;
  let mut x = x0;
  let mut y = y0;
  let mut acc = acc0;
  let mut t = 0;
  while i < limit {
    x = x * 1103515245 + 12345;
    y = y * -7 - 11;
    t = (x >> 5) + (y & 65535) + i;
    acc = acc ^ (t ^ x);
    i = i + 1;
  }
  acc ^ (x + y + i)
}
"#;
    let fallback_source = r#"
fn mix_general(start: i32, limit: i32, x0: i32, y0: i32, acc0: i32) -> i32 {
  let mut i = start;
  let mut x = x0;
  let mut y = y0;
  let mut acc = acc0;
  let mut t = 0;
  while i < limit {
    x = x * 1103515245 + 12345;
    y = y * -7 - 11;
    t = (x >> 5) + (y & 65535) + i;
    acc = acc ^ (t ^ x);
    if 1 == 1 { acc = acc; } else { acc = acc; };
    i = i + 1;
  }
  acc ^ (x + y + i)
}
"#;
    let (fallback_wasm, _) = compile_both(fallback_source);
    assert_eq!(loop_count_and_i32_consts(&fallback_wasm).0, 1, "fallback fixture unexpectedly optimized");

    let (wasm32, wasm64) = compile_both(source);
    let (loops, consts) = loop_count_and_i32_consts(&wasm32);
    assert!(loops >= 2, "affine unrolling fast path did not fire");
    let (a8, b8) = affine_coeffs(1103515245, 12345, 8);
    assert!(consts.contains(&a8) && consts.contains(&b8), "composed affine coefficients missing");
    let (ya8, yb8) = affine_coeffs(-7, -11, 8);
    assert!(consts.contains(&ya8) && consts.contains(&yb8), "second composed recurrence missing");
    wasmparser::Validator::new().validate_all(&wasm64).unwrap();

    let cases = [
        (0, 0, 17, -23, 0),
        (5, 2, 17, -23, 0),
        (0, 1, 17, -23, 0),
        (0, 7, 17, -23, 0),
        (0, 8, 17, -23, 0),
        (0, 9, 17, -23, 0),
        (0, 15, 17, -23, 0),
        (0, 16, 17, -23, 0),
        (0, 17, 17, -23, 0),
        (-5, 6, i32::MIN, i32::MAX, 99),
        (-20, -3, i32::MAX, i32::MIN, -99),
        (i32::MAX - 6, i32::MAX, 17, -23, 5),
        (i32::MIN, i32::MIN + 9, -1, 1, i32::MIN),
    ];
    for case in cases {
        let args = [case.0, case.1, case.2, case.3, case.4];
        let optimized = run_i32(&wasm32, "mix_general", &args);
        assert_eq!(
            optimized,
            affine_mix_oracle(case.0, case.1, case.2, case.3, case.4),
            "oracle case={case:?}"
        );
        assert_eq!(
            optimized,
            run_i32(&fallback_wasm, "mix_general", &args),
            "unoptimized-execution case={case:?}"
        );
    }

    let mut seed = 0x9e3779b9u32;
    let mut next = move || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed as i32
    };
    for case in 0..128 {
        let start = next().rem_euclid(61) - 30;
        let len = next().rem_euclid(73);
        let limit = start.wrapping_add(len);
        let x0 = next();
        let y0 = next();
        let acc0 = next();
        let args = [start, limit, x0, y0, acc0];
        let optimized = run_i32(&wasm32, "mix_general", &args);
        assert_eq!(
            optimized,
            affine_mix_oracle(start, limit, x0, y0, acc0),
            "random oracle case={case} args={args:?}"
        );
        assert_eq!(
            optimized,
            run_i32(&fallback_wasm, "mix_general", &args),
            "random unoptimized-execution case={case} args={args:?}"
        );
    }
}

#[test]
fn wasm_affine_unrolling_handles_const_limit_and_counter_unused_in_body() {
    let source = r#"
fn const_limit(start: i32, x0: i32, acc0: i32) -> i32 {
  let mut i = start;
  let mut x = x0;
  let mut acc = acc0;
  while i < 19 {
    x = 747796405 * x - 289133645;
    acc = acc ^ x;
    i = i + 1;
  }
  acc ^ (x + i)
}
"#;
    let (wasm32, _) = compile_both(source);
    let (loops, consts) = loop_count_and_i32_consts(&wasm32);
    assert!(loops >= 2, "const-limit affine fast path did not fire");
    let (a8, b8) = affine_coeffs(747796405, -289133645, 8);
    assert!(consts.contains(&a8) && consts.contains(&b8));

    fn oracle(start: i32, mut x: i32, mut acc: i32) -> i32 {
        let mut i = start;
        while i < 19 {
            x = 747796405i32.wrapping_mul(x).wrapping_sub(289133645);
            acc ^= x;
            i = i.wrapping_add(1);
        }
        acc ^ x.wrapping_add(i)
    }
    for (start, x0, acc0) in [
        (0, 1, 0),
        (10, -1, i32::MAX),
        (18, i32::MIN, 3),
        (19, 7, 4),
        (20, 9, 5),
        (-3, i32::MAX, i32::MIN),
    ] {
        assert_eq!(
            run_i32(&wasm32, "const_limit", &[start, x0, acc0]),
            oracle(start, x0, acc0),
            "start={start} x0={x0} acc0={acc0}"
        );
    }
}

#[test]
fn wasm_affine_optimizer_conservatively_falls_back_for_calls() {
    let source = r#"
fn call_in_body(start: i32, limit: i32, x0: i32) -> i32 {
  let mut i = start;
  let mut x = x0;
  let mut acc = 0;
  while i < limit {
    x = x * 1103515245 + 12345;
    acc = acc + len("abc") + x;
    i = i + 1;
  }
  acc
}
"#;
    let (wasm32, _) = compile_both(source);
    let (_, consts) = loop_count_and_i32_consts(&wasm32);
    let (a8, b8) = affine_coeffs(1103515245, 12345, 8);
    assert!(
        !consts.contains(&a8) || !consts.contains(&b8),
        "unsupported call shape unexpectedly used affine unrolling"
    );
}

#[test]
fn wasm_affine_unrolling_preserves_outer_loop_control() {
    let source = r#"
fn nested(limit: i32) -> i32 {
  let mut outer = 0;
  let mut total = 0;
  while outer < 3 {
    let mut i = 0;
    let mut x = outer * 3 + 1;
    while i < limit {
      x = x * 1103515245 + 12345;
      total = total ^ x;
      i = i + 1;
    }
    if total < 0 { break; } else { total = total; };
    outer = outer + 1;
  }
  total + outer
}
"#;
    let (wasm32, _) = compile_both(source);
    let (_, consts) = loop_count_and_i32_consts(&wasm32);
    let (a8, b8) = affine_coeffs(1103515245, 12345, 8);
    assert!(consts.contains(&a8) && consts.contains(&b8), "nested affine fast path did not fire");

    fn oracle(limit: i32) -> i32 {
        let mut outer: i32 = 0;
        let mut total: i32 = 0;
        while outer < 3 {
            let mut i: i32 = 0;
            let mut x = outer.wrapping_mul(3).wrapping_add(1);
            while i < limit {
                x = x.wrapping_mul(1103515245).wrapping_add(12345);
                total ^= x;
                i = i.wrapping_add(1);
            }
            if total < 0 {
                break;
            }
            outer = outer.wrapping_add(1);
        }
        total.wrapping_add(outer)
    }

    for limit in [0, 1, 7, 8, 9, 17, 31] {
        assert_eq!(run_i32(&wasm32, "nested", &[limit]), oracle(limit), "limit={limit}");
    }
}
