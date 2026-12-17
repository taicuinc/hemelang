use heme::compiler::{WasmTarget, compile_wasm_with_target, parse, typecheck};
use heme::llvm::compile_llvm_ir;
use wasmi::{Config, Engine, Instance, Linker, Module, Store, TrapCode};

const FIXTURE: &str = include_str!("fixtures/affine.heme");
const TARGETS: [WasmTarget; 2] = [WasmTarget::Wasm32, WasmTarget::Wasm64];

fn instantiate(source: &str, target: WasmTarget) -> (Store<()>, Instance) {
    let parsed = parse(source).unwrap();
    typecheck(&parsed).unwrap();
    let wasm = compile_wasm_with_target(&parsed, target).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let mut config = Config::default();
    config.wasm_memory64(true).consume_fuel(true);
    let engine = Engine::new(&config);
    let module = Module::new(&engine, &wasm[..]).unwrap();
    let mut store = Store::new(&engine, ());
    // A regression to one step per element must fail quickly on full-width ranges.
    store.set_fuel(5_000_000).unwrap();
    let instance = Linker::new(&engine)
        .instantiate_and_start(&mut store, &module)
        .unwrap();
    (store, instance)
}

#[test]
fn jumps_match_repeated_wrapping_operations() {
    for target in TARGETS {
        let (mut store, instance) = instantiate(FIXTURE, target);
        let advance = instance
            .get_typed_func::<(i32, i32, i32, i32, i32), i32>(&store, "advance")
            .unwrap();
        let wide = instance
            .get_typed_func::<(i32, i32, i64, i64, i64), i64>(&store, "wide")
            .unwrap();
        let narrow_sum = instance
            .get_typed_func::<(i32, i32, i32, i32, i32), i32>(&store, "weighted32")
            .unwrap();
        let wide_sum = instance
            .get_typed_func::<(i32, i32, i64, i64, i64), i64>(&store, "weighted64")
            .unwrap();
        let square = instance
            .get_typed_func::<(i32, i32), i64>(&store, "squares64")
            .unwrap();
        let square32 = instance
            .get_typed_func::<(i32, i32), i32>(&store, "squares32")
            .unwrap();
        let mut state = 789_i64;
        let mut next = || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            state
        };
        for n in -2..=257 {
            let (seed, a, b) = (next(), next(), next());
            let start = (next() as i32).clamp(i32::MIN + 2, i32::MAX - 257);
            let end = start + n;
            let sq = (start..end).fold(0i64, |v, i| v.wrapping_add(i64::from(i) * i64::from(i)));
            assert_eq!(square.call(&mut store, (start, end)).unwrap(), sq);
            assert_eq!(square32.call(&mut store, (start, end)).unwrap(), sq as i32);
            let expected = (start..end).fold(seed, |x, _| x.wrapping_mul(a).wrapping_add(b));
            assert_eq!(
                wide.call(&mut store, (start, end, seed, a, b)).unwrap(),
                expected
            );
            let args = (start, end, seed as i32, a as i32, b as i32);
            assert_eq!(advance.call(&mut store, args).unwrap(), expected as i32);
            let sum = (start..end).fold(0i64, |x, i| {
                x.wrapping_add((i as i64).wrapping_mul(a).wrapping_add(b))
            });
            assert_eq!(
                narrow_sum.call(&mut store, args).unwrap(),
                seed.wrapping_add(sum) as i32
            );
            assert_eq!(
                wide_sum.call(&mut store, (start, end, seed, a, b)).unwrap(),
                seed.wrapping_sub(sum)
            );
        }
        let full = (i32::MIN, i32::MAX, 11, 1664525, 1013904223);
        assert_eq!(
            square.call(&mut store, (full.0, full.1)).unwrap(),
            1537228677819924479
        );
        assert_eq!(advance.call(&mut store, full).unwrap(), 427417692);
        assert_eq!(
            narrow_sum
                .call(&mut store, (i32::MIN, i32::MAX, 1, 7, 11))
                .unwrap(),
            -3
        );
        assert_eq!(
            wide_sum
                .call(&mut store, (i32::MIN, i32::MAX, 1, 7, 11))
                .unwrap(),
            -17179869179
        );
    }
}

#[test]
fn grouped_loads_have_checked_remainders_and_fallbacks() {
    let parsed = parse(FIXTURE).unwrap();
    typecheck(&parsed).unwrap();
    let ir = compile_llvm_ir(&parsed).unwrap();
    assert!(ir.contains("load <32 x i8>"));
    assert!(ir.contains("load <32 x i32>"));
    assert!(ir.contains("call i32 @llvm.vector.reduce.add.v32i32"));

    let source = r#"
fn digest(lo: i32, hi: i32) -> i32 {
    let s = "0123456789abcdef0123456789abcdef0";
    let mut x = -7;
    for i in lo..hi { x = x * 31 + s[i]; }
    x
}
fn later(i: i32) -> i32 {
    let xs = array(32, 1);
    let mut x = 7;
    for j in 0..32 { x = x * 13 + xs[j]; }
    x + xs[i]
}
"#;
    for target in TARGETS {
        let (mut store, instance) = instantiate(source, target);
        let digest = instance
            .get_typed_func::<(i32, i32), i32>(&store, "digest")
            .unwrap();
        let later = instance
            .get_typed_func::<i32, i32>(&store, "later")
            .unwrap();
        for args in [(i32::MIN, i32::MIN), (-1, -4), (98, 45)] {
            assert_eq!(digest.call(&mut store, args).unwrap(), -7);
        }
        let trap = Some(TrapCode::UnreachableCodeReached);
        for args in [(-1, 32), (0, 34), (0, i32::MAX), (i32::MIN, 0)] {
            assert_eq!(
                digest.call(&mut store, args).unwrap_err().as_trap_code(),
                trap
            );
        }
        assert_eq!(later.call(&mut store, 32).unwrap_err().as_trap_code(), trap);
    }
}

#[test]
#[ignore = "requires the Lean toolchain pinned in proofs/lean-toolchain"]
fn lean_and_generated_code_agree() {
    let output =
        std::process::Command::new(std::env::var_os("LEAN").unwrap_or_else(|| "lean".into()))
            .current_dir("proofs")
            .args(["-DwarningAsError=true", "--run", "Affine.lean"])
            .output()
            .unwrap();
    assert!(output.status.success(), "{output:?}");
    let vectors = String::from_utf8(output.stdout).unwrap();
    assert!(!vectors.trim().is_empty());
    for target in TARGETS {
        let (mut store, instance) = instantiate(FIXTURE, target);
        let advance = instance
            .get_typed_func::<(i32, i32, i32, i32, i32), i32>(&store, "advance")
            .unwrap();
        let wide = instance
            .get_typed_func::<(i32, i32, i64, i64, i64), i64>(&store, "wide")
            .unwrap();
        let added = instance
            .get_typed_func::<(i32, i32, i64, i64), i64>(&store, "added")
            .unwrap();
        let last = instance
            .get_typed_func::<(i32, i32), i32>(&store, "last")
            .unwrap();
        let sum32 = instance
            .get_typed_func::<(i32, i32), i32>(&store, "sum32")
            .unwrap();
        let sum64 = instance
            .get_typed_func::<(i32, i32), i64>(&store, "sum64")
            .unwrap();
        let prefix = instance
            .get_typed_func::<i32, i32>(&store, "prefix")
            .unwrap();
        let narrow_sum = instance
            .get_typed_func::<(i32, i32, i32, i32, i32), i32>(&store, "weighted32")
            .unwrap();
        let wide_sum = instance
            .get_typed_func::<(i32, i32, i64, i64, i64), i64>(&store, "weighted64")
            .unwrap();
        let square = instance
            .get_typed_func::<(i32, i32), i64>(&store, "squares64")
            .unwrap();
        let square32 = instance
            .get_typed_func::<(i32, i32), i32>(&store, "squares32")
            .unwrap();
        let mut counts = (0, 0);
        for line in vectors.lines() {
            let values: Vec<i64> = line
                .split_whitespace()
                .map(|v| v.parse().unwrap())
                .collect();
            if let [n, expected] = values[..] {
                assert_eq!(
                    prefix.call(&mut store, n as i32).unwrap(),
                    expected as i32,
                    "{line}"
                );
                counts.1 += 1;
                continue;
            }
            counts.0 += 1;
            let [
                lo,
                hi,
                x,
                a,
                b,
                r32,
                r64,
                sum,
                counter,
                series,
                add,
                sub,
                squares,
            ] = values[..]
            else {
                panic!("unexpected Lean output {line}");
            };
            let (i, stop) = (lo as i32, hi as i32);
            assert_eq!(
                square.call(&mut store, (i, stop)).unwrap(),
                squares,
                "{line}"
            );
            assert_eq!(
                square32.call(&mut store, (i, stop)).unwrap(),
                squares as i32,
                "{line}"
            );
            assert_eq!(
                sum32.call(&mut store, (i, stop)).unwrap(),
                series as i32,
                "{line}"
            );
            assert_eq!(sum64.call(&mut store, (i, stop)).unwrap(), series, "{line}");
            let args = (i, stop, x as i32, a as i32, b as i32);
            assert_eq!(
                narrow_sum.call(&mut store, args).unwrap(),
                add as i32,
                "{line}"
            );
            assert_eq!(
                wide_sum.call(&mut store, (i, stop, x, a, b)).unwrap(),
                sub,
                "{line}"
            );
            assert_eq!(
                advance.call(&mut store, args).unwrap(),
                r32 as i32,
                "{line}"
            );
            assert_eq!(
                wide.call(&mut store, (i, stop, x, a, b)).unwrap(),
                r64,
                "{line}"
            );
            assert_eq!(
                added.call(&mut store, (i, stop, x, b)).unwrap(),
                sum,
                "{line}"
            );
            assert_eq!(
                last.call(&mut store, (i, stop)).unwrap(),
                counter as i32,
                "{line}"
            );
        }
        assert_eq!(counts, (48, 103));
    }
}

#[test]
fn conversions_keep_their_source_width_and_user_definitions() {
    let shadowed = r#"
        fn i64(x:i32)->i64 { if x == 1 {5i64} else {3i64} }
        fn f(n:i32)->i64 { let mut s=0i64; for j in 0..n {s+=i64(j)*i64(j);} s }
    "#;
    let wrapped = r#"
        fn f(n:i32)->i64 {
          let mut s=0i64;
          for j in 100000..n {s+=i64(j*j);}
          s
        }
    "#;
    for target in TARGETS {
        for (code, n, expected) in [
            (shadowed, 3, 43i64),
            (wrapped, 100001, 100000_i32.wrapping_mul(100000) as i64),
        ] {
            let (mut store, instance) = instantiate(code, target);
            let func = instance.get_typed_func::<i32, i64>(&store, "f").unwrap();
            assert_eq!(func.call(&mut store, n).unwrap(), expected);
        }
    }
}
