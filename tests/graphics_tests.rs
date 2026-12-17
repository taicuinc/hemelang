use heme::compiler::{
    WasmTarget, canonical_module, compile_source_wasm_with_target, parse, typecheck,
};
use heme::llvm::{compile_llvm_ir, write_llvm_executable};
use heme::native::write_native_executable;
use std::process::Command;
use wasmi::{Config, Engine, F32, Instance, Linker, Module, Store};

const TARGETS: [WasmTarget; 2] = [WasmTarget::Wasm32, WasmTarget::Wasm64];
const FLOATS: &str = include_str!("fixtures/float32.heme");
const PRODUCTS: &str = include_str!("fixtures/float_products.heme");

fn instantiate(source: &str, target: WasmTarget) -> (Store<()>, Instance) {
    let bytes = compile_source_wasm_with_target(source, target).unwrap();
    wasmparser::Validator::new().validate_all(&bytes).unwrap();
    let mut cfg = Config::default();
    cfg.wasm_memory64(true);
    let engine = Engine::new(&cfg);
    let module = Module::new(&engine, &bytes[..]).unwrap();
    let mut store = Store::new(&engine, ());
    let instance = Linker::new(&engine)
        .instantiate_and_start(&mut store, &module)
        .unwrap();
    (store, instance)
}

fn next(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    *state
}

#[test]
fn float_programs_agree_across_targets() {
    let scratch = std::env::temp_dir().join(format!("heme-f32-{}", std::process::id()));
    std::fs::create_dir_all(&scratch).unwrap();
    for source in [FLOATS, PRODUCTS] {
        let ast = parse(source).unwrap();
        typecheck(&ast).unwrap();
        for target in TARGETS {
            let (mut store, instance) = instantiate(source, target);
            let main = instance.get_typed_func::<(), i32>(&store, "main").unwrap();
            assert_eq!(main.call(&mut store, ()).unwrap(), 42);
        }
        let elf = scratch.join("direct");
        write_native_executable(&ast, &elf).unwrap();
        if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            assert_eq!(Command::new(elf).status().unwrap().code(), Some(42));
        }
        let binary = scratch.join("host");
        write_llvm_executable(&ast, &binary).unwrap();
        assert_eq!(Command::new(binary).status().unwrap().code(), Some(42));
    }
    let ir = compile_llvm_ir(&parse(PRODUCTS).unwrap()).unwrap();
    for size in 2..=4 {
        for element in ["float", "double"] {
            assert!(ir.contains(&format!("[{size} x {element}]")));
        }
    }
    std::fs::remove_dir_all(scratch).unwrap();
}

#[test]
fn f32_is_a_distinct_type_and_hex_literals_obey_their_width() {
    for bad in [
        "1f32 + 2.0",
        "1f32 == 1",
        "1f32 & 1f32",
        "1f32 % 1f32",
        "f32(true)",
        "f32_bits(1.0)",
        "f32_from_bits(0i64)",
        "f32_sqrt(1)",
        "f64_bits(0f32)",
    ] {
        let source = format!("fn main() -> i32 {{ let x = {bad}; 0 }}");
        assert!(typecheck(&parse(&source).unwrap()).is_err(), "{bad}");
    }
    for bad in [
        "1.0f32x",
        "1ef32",
        "3.5e38f32",
        "0x",
        "0xgi64",
        "0x7g",
        "0x100000000",
        "0x10000000000000000i64",
    ] {
        assert!(
            parse(&format!("fn main() -> i32 {{ {bad} }}")).is_err(),
            "{bad}"
        );
    }
    let canonical =
        |value| canonical_module(&parse(&format!("fn value() -> i32 {{ {value} }}")).unwrap());
    assert_eq!(canonical("0xffffffff"), canonical("0xFFFFFFFF"));
    assert_eq!(canonical("0x0000000010"), canonical("16"));
    assert_ne!(
        canonical("f32_bits(1.5f32)"),
        canonical("f32_bits(1.25f32)")
    );
}

#[test]
fn wasm_binary32_rounding_arithmetic_and_saturation_match_rust() {
    for target in TARGETS {
        let (mut store, instance) = instantiate(FLOATS, target);
        let narrow = instance
            .get_typed_func::<i64, i32>(&store, "narrow")
            .unwrap();
        let sat = instance
            .get_typed_func::<i32, i64>(&store, "saturate")
            .unwrap();
        let convert = instance
            .get_typed_func::<i64, i32>(&store, "integer32")
            .unwrap();
        let scale = instance
            .get_typed_func::<(F32, F32), F32>(&store, "scale")
            .unwrap();
        let mut state = 17;
        for _ in 0..4096 {
            let bits = next(&mut state);
            let x = f32::from_bits(bits as u32);
            let y = f32::from_bits((bits >> 32) as u32);
            let wide = f64::from_bits(bits);
            let n = bits as i64;
            if !wide.is_nan() {
                assert_eq!(
                    narrow.call(&mut store, n).unwrap() as u32,
                    (wide as f32).to_bits()
                );
            }
            assert_eq!(sat.call(&mut store, bits as i32).unwrap(), x as i64);
            assert_eq!(
                convert.call(&mut store, n).unwrap() as u32,
                (n as f32).to_bits()
            );
            let want = (x + 0.25) * y - x / 2.0;
            let got: f32 = scale.call(&mut store, (x.into(), y.into())).unwrap().into();
            assert!(
                want.is_nan() && got.is_nan() || want.to_bits() == got.to_bits(),
                "{x}, {y}: {got} != {want}"
            );
        }
    }
}

#[test]
fn decimal_input_rounds_once_including_ties_and_subnormals() {
    let mut cases = vec![
        "-0",
        "0.000",
        "+.5",
        "1.",
        "1.000000059604644775390625",
        "1.0000000596046447753906251",
        "-1e-50",
        "1e+1000",
        "7.006492321624085e-46",
        "7.006492321624086e-46",
        "1.1754943508222875e-38",
        "3.4028235677973366e38",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect::<Vec<_>>();
    cases.push(format!("1.000000059604644775390625{}1", "0".repeat(900)));
    let mut state = 8;
    for i in 0..1024 {
        let x = next(&mut state) as i64;
        cases.push(format!("{x}e{}", i % 100 - 70));
    }
    let text = cases.concat();
    let source = format!(
        "{}\nfn read(a: i32, b: i32) -> i32 {{ decimal_bits32(\"{text}\",a,b) }}",
        include_str!("../lib/decimal.heme")
    );
    for target in TARGETS {
        let (mut store, instance) = instantiate(&source, target);
        let read = instance
            .get_typed_func::<(i32, i32), i32>(&store, "read")
            .unwrap();
        let mut start = 0;
        for case in &cases {
            let end = start + case.len() as i32;
            assert_eq!(
                read.call(&mut store, (start, end)).unwrap() as u32,
                case.parse::<f32>().unwrap().to_bits(),
                "{case}"
            );
            start = end;
        }
    }
}

// Check the portable checksum implementation used by the native PNG writer.
// A Heme array handle is i32 on wasm32 and i64 on wasm64.
fn check_crc(table: &[i32]) {
    assert_eq!(table.len(), 2048);
    let source = concat!(
        include_str!("../lib/crc32.heme"),
        "\nfn lookup(a: [i32], i: i32) -> i32 { a[i] }"
    );
    macro_rules! run {
        ($target:expr, $ptr:ty) => {{
            let (mut store, instance) = instantiate(source, $target);
            let init = instance
                .get_typed_func::<(), $ptr>(&store, "crc32_table")
                .unwrap();
            let get = instance
                .get_typed_func::<($ptr, i32), i32>(&store, "lookup")
                .unwrap();
            let word = instance
                .get_typed_func::<($ptr, i32, i64), i32>(&store, "crc32_word")
                .unwrap();
            let handle = init.call(&mut store, ()).unwrap();
            for (i, entry) in table.iter().enumerate() {
                assert_eq!(
                    get.call(&mut store, (handle, i as i32)).unwrap(),
                    *entry,
                    "row {}, byte {}",
                    i / 256,
                    i % 256
                );
            }
            let mut state = 310;
            for _ in 0..4096 {
                let input = next(&mut state);
                let crc = next(&mut state) as u32;
                let expected = input.to_le_bytes().into_iter().fold(crc, update);
                assert_eq!(
                    word.call(&mut store, (handle, crc as i32, input as i64))
                        .unwrap() as u32,
                    expected
                );
            }
        }};
    }
    run!(WasmTarget::Wasm32, i32);
    run!(WasmTarget::Wasm64, i64);
}

fn update(crc: u32, byte: u8) -> u32 {
    (0..8).fold(crc ^ u32::from(byte), |x, _| {
        (x >> 1) ^ if x & 1 == 1 { 0xedb88320 } else { 0 }
    })
}

#[test]
fn crc_tables_and_slices_agree_with_bit_at_a_time_reference() {
    let table = (0..2048)
        .map(|i| (0..=i / 256).fold(i % 256, |x, _| update(x, 0)) as i32)
        .collect::<Vec<_>>();
    check_crc(&table);
}

#[test]
#[ignore = "requires the Lean toolchain pinned in proofs/lean-toolchain"]
fn lean_crc_tables_agree_with_generated_code() {
    let output = Command::new(std::env::var_os("LEAN").unwrap_or_else(|| "lean".into()))
        .current_dir("proofs")
        .args(["-DwarningAsError=true", "--run", "Crc32.lean"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let table = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|x| x.parse::<i32>().unwrap())
        .collect::<Vec<_>>();
    check_crc(&table);
}

#[test]
#[ignore = "requires the Lean toolchain pinned in proofs/lean-toolchain"]
fn lean_adler32_lanes_agree_with_generated_code() {
    let output = Command::new(std::env::var_os("LEAN").unwrap_or_else(|| "lean".into()))
        .current_dir("proofs")
        .args(["-DwarningAsError=true", "--run", "Adler32.lean"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let expected = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|s| s.parse::<i32>().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(expected.len(), 8 * 256);
    for target in TARGETS {
        let (mut store, instance) = instantiate(include_str!("../lib/adler32.heme"), target);
        let word = instance
            .get_typed_func::<i64, i32>(&store, "adler32_word")
            .unwrap();
        for (i, &sums) in expected.iter().enumerate() {
            let position = i / 256;
            let byte = (i % 256) as i64;
            let input = byte << (8 * position);
            assert_eq!(
                word.call(&mut store, input).unwrap(),
                sums,
                "position {position}, byte {byte}"
            );
        }
    }
}

fn reference_png(w: u32, h: u32) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(tag);
        out.extend_from_slice(data);
        let crc = tag.iter().chain(data).fold(u32::MAX, |x, b| update(x, *b));
        out.extend_from_slice(&(!crc).to_be_bytes());
    }
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = w.to_be_bytes().to_vec();
    ihdr.extend(h.to_be_bytes());
    ihdr.extend([8, 6, 0, 0, 0]);
    chunk(&mut png, b"IHDR", &ihdr);
    let mut raw = Vec::new();
    for row in 0..h {
        raw.push(0);
        for col in 0..w {
            let i = row * w + col;
            raw.extend([i as u8, (i * 3) as u8, (!i) as u8, (i * 5 + 127) as u8]);
        }
    }
    let mut data = vec![0x78, 1];
    for (i, block) in raw.chunks(65535).enumerate() {
        let n = block.len() as u16;
        data.push(u8::from((i + 1) * 65535 >= raw.len()));
        data.extend(n.to_le_bytes());
        data.extend((!n).to_le_bytes());
        data.extend_from_slice(block);
    }
    let (a, b) = raw.into_iter().fold((1u32, 0u32), |(a, b), x| {
        let a = (a + u32::from(x)) % 65521;
        (a, (a + b) % 65521)
    });
    data.extend((b << 16 | a).to_be_bytes());
    chunk(&mut png, b"IDAT", &data);
    chunk(&mut png, b"IEND", &[]);
    png
}

#[test]
fn strict_png_is_exact_across_scanline_and_deflate_boundaries() {
    use heme::compiler::{compile_wasm_with_target, diagnostics::check_source, ownership::Policy};
    use std::path::Path;
    let code = r#"
      import "std:image";
      fn render(w:i32,h:i32)->str {
        let mut values=array(w*h,0);
        for i in 0..len(values) {
          values[i]=image_rgba(i,3*i,i ^ -1,5*i+127);
        }
        match image_png(w,h,values) {
          ImagePng::Ok(bytes)=>{bytes}
          ImagePng::InvalidShape=>{""}
          ImagePng::TooLarge=>{""}
        }
      }
    "#;
    let checked = check_source(Path::new("image.heme"), code).unwrap();
    checked
        .enforce(&Policy {
            strict: true,
            allow: Some(Default::default()),
            locked: false,
        })
        .unwrap();
    for target in TARGETS {
        let bytes = compile_wasm_with_target(&checked.module, target).unwrap();
        let mut cfg = Config::default();
        cfg.wasm_memory64(true);
        let engine = Engine::new(&cfg);
        let module = Module::new(&engine, &bytes[..]).unwrap();
        let mut store = Store::new(&engine, ());
        let instance = Linker::new(&engine)
            .instantiate_and_start(&mut store, &module)
            .unwrap();
        let memory = instance.get_memory(&store, "memory").unwrap();
        for (w, h) in [(1, 1), (2, 3), (64, 255), (16384, 1), (257, 161)] {
            let addr = match target {
                WasmTarget::Wasm32 => instance
                    .get_typed_func::<(i32, i32), i32>(&store, "render")
                    .unwrap()
                    .call(&mut store, (w, h))
                    .unwrap() as usize,
                WasmTarget::Wasm64 => instance
                    .get_typed_func::<(i32, i32), i64>(&store, "render")
                    .unwrap()
                    .call(&mut store, (w, h))
                    .unwrap() as usize,
            };
            let mem = memory.data(&store);
            let n = u32::from_le_bytes(mem[addr..addr + 4].try_into().unwrap()) as usize;
            let actual = &mem[addr + 4..addr + 4 + n];
            let expected = reference_png(w as u32, h as u32);
            assert_eq!(n, expected.len());
            assert_eq!(
                actual.iter().zip(expected).position(|(a, b)| *a != b),
                None,
                "{target:?} {w}x{h}"
            );
        }
    }
    let example = check_source(
        Path::new("image.heme"),
        include_str!("../examples/image.heme"),
    )
    .unwrap();
    let dir = std::env::temp_dir().join(format!("heme-image-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let out = dir.join("encode");
    write_llvm_executable(&example.module, &out).unwrap();
    assert!(Command::new(&out).status().unwrap().success());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn checked_streaming_png_matches_independent_encoder_without_closing_fd() {
    use heme::compiler::{diagnostics::check_source, ownership::Policy};
    use std::{fs, path::Path};
    let input = r#"
        import "std:png_stream";
        fn frame(w:i32, h:i32) -> i32 with fs, buffer {
            let mut values = array(w*h, 0);
            for i in 0..len(values) { values[i] = image_rgba(i, 3*i, i ^ -1, 5*i+127); }
            png_stream(1,w,h,values)
        }
        fn main() -> i32 with fs, buffer {
            if png_stream(1,0,1,[0]) != 22 || png_stream(1,999999,999999,[0]) != 22 { return 1; }
            if png_stream(-1,1,1,[0]) == 0 { return 2; }
            if frame(1,1) != 0 || frame(2,3) != 0 || frame(64,255) != 0 { return 3; }
            if frame(16384,1) != 0 || frame(257,161) != 0 { return 4; }
            0
        }
    "#;
    let file = check_source(Path::new("stream.heme"), input).unwrap();
    file.enforce(&Policy {
        strict: true,
        allow: Some(["fs".to_owned(), "buffer".to_owned()].into()),
        ..Default::default()
    })
    .unwrap();
    let expected: Vec<u8> = [(1, 1), (2, 3), (64, 255), (16384, 1), (257, 161)]
        .into_iter()
        .flat_map(|(w, h)| reference_png(w, h))
        .collect();
    let dir = std::env::temp_dir().join(format!("heme-png-stream-{}", std::process::id()));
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
        let out = Command::new(exe).output().unwrap();
        assert!(out.status.success(), "{:?}", out.status);
        assert_eq!(out.stdout.len(), expected.len());
        let mismatch = out.stdout.iter().zip(&expected).position(|(a, b)| a != b);
        assert_eq!(mismatch, None);
    }
    fs::remove_dir_all(dir).unwrap();
}
