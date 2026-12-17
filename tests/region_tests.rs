use heme::compiler::{
    WasmTarget, compile_wasm_with_target, diagnostics::check_source, ownership::Policy,
};
use std::{fs, path::Path, process::Command};
use wasmi::{Config, Engine, Instance, Linker, Module, Store};

const BOTH: [WasmTarget; 2] = [WasmTarget::Wasm32, WasmTarget::Wasm64];
const STRESS: &str = include_str!("fixtures/regions.heme");

fn compile(source: &str, target: WasmTarget) -> (Store<()>, Instance) {
    let file = check_source(Path::new("regions.heme"), source).unwrap();
    file.enforce(&Policy {
        strict: true,
        ..Default::default()
    })
    .unwrap();
    let wasm = compile_wasm_with_target(&file.module, target).unwrap();
    wasmparser::Validator::new().validate_all(&wasm).unwrap();
    let mut cfg = Config::default();
    cfg.wasm_memory64(true);
    let engine = Engine::new(&cfg);
    let module = Module::new(&engine, &wasm[..]).unwrap();
    let mut store = Store::new(&engine, ());
    let instance = Linker::new(&engine)
        .instantiate_and_start(&mut store, &module)
        .unwrap();
    (store, instance)
}

#[test]
fn scalar_calls_and_workers_reuse_their_private_allocations() {
    for target in BOTH {
        let (mut store, instance) = compile(STRESS, target);
        let memory = instance.get_memory(&store, "memory").unwrap();
        for name in ["test_recycle", "test_workers", "main", "main"] {
            let function = instance.get_typed_func::<(), i32>(&store, name).unwrap();
            assert_eq!(
                function.call(&mut store, ()).unwrap(),
                i32::from(name != "main")
            );
            assert_eq!(memory.size(&store), 17, "{name} on {target:?}");
            assert!(memory.data(&store).iter().all(|&b| b == 0));
        }
    }
    let report = Command::new(env!("CARGO_BIN_EXE_heme"))
        .args(["test", "tests/fixtures/regions.heme", "--json"])
        .output()
        .unwrap();
    assert!(
        report.status.success(),
        "{}",
        String::from_utf8_lossy(&report.stdout)
    );
    let ir = heme::llvm::compile_llvm_ir(
        &check_source(Path::new("regions.heme"), STRESS)
            .unwrap()
            .module,
    )
    .unwrap();
    assert!(ir.contains("call void @heme_rt_heap_reset(i8* %scratch.base, i64 %scratch.offset)"));
    let root = std::env::temp_dir().join(format!("heme-regions-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_heme"))
        .env("TMPDIR", &root)
        .args([
            "run",
            "tests/fixtures/regions.heme",
            "--strict",
            "--backend",
            "llvm",
        ])
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(out.status.success(), "{out:?}");
}

const LIFE: &str = r#"
fn make(n:i32)->[mut i32] {array(n, 12345)}
fn write(xs:&mut [mut str])->unit { xs[0] = concat("live-", "caller"); }
fn recur(n:i32)->i32 {
    let a = array(16,n);
    if n==0 {return a[0];}
    let v = recur(n-1);
    v+a[7]
}
fn clean(n:i32) -> i32 {
    let mut x=array(n,0);
    let old=x[n-1];
    x[n-1]=9;
    if n%2==0 {return old;}
    old
}
fn unit_test()->unit {let a = make(19); return;}
fn test_lifetimes()->bool {
    let mut cells = array(2,"");
    write(&mut cells);
    let next = make(120);
    let jobs = par_map i in 0..4 { array(4,i+4) };
    unit_test();
    let sum = recur(19);
    let job = async { let p=make(201); p[17] };
    let spare = clean(55);
    let value = await job;
    cells[0]=="live-caller" && next[119]==12345 && jobs[1][3]==5 &&
       jobs[3][2]==7 && sum==190 && value==12345 && spare==0 && clean(56)==0
}
"#;

#[test]
fn nested_frames_preserve_caller_stores_returned_arrays_and_worker_results() {
    for target in BOTH {
        let (mut store, instance) = compile(LIFE, target);
        let run = instance
            .get_typed_func::<(), i32>(&store, "test_lifetimes")
            .unwrap();
        for _ in 0..128 {
            assert_eq!(run.call(&mut store, ()).unwrap(), 1);
        }
        assert_eq!(
            instance.get_memory(&store, "memory").unwrap().size(&store),
            1
        );
    }
}

// Read exported pointers, confirm the exact heap cursor after a scalar
// return, and check that a clear cannot erase the preceding live array.
fn check_layout(target: WasmTarget, cases: &[(i32, usize)]) {
    let source = r#"
        fn keep(n:i32)->[mut i32] {array(n, 0)}
        fn discard(n:i32)->i32 {let a=array(n, 55); len(a)}
    "#;
    let (mut store, instance) = compile(source, target);
    let memory = instance.get_memory(&store, "memory").unwrap();
    let discard = instance
        .get_typed_func::<i32, i32>(&store, "discard")
        .unwrap();
    let keep = |store: &mut Store<()>, n| -> usize {
        if target.is_wasm64() {
            instance
                .get_typed_func::<i32, i64>(&*store, "keep")
                .unwrap()
                .call(store, n)
                .unwrap() as usize
        } else {
            instance
                .get_typed_func::<i32, i32>(&*store, "keep")
                .unwrap()
                .call(store, n)
                .unwrap() as usize
        }
    };
    let base = keep(&mut store, 1);
    memory
        .write(&mut store, base + 4, &42i32.to_le_bytes())
        .unwrap();
    let mut at = base + 8;
    for &(n, size) in cases {
        assert_eq!(discard.call(&mut store, n).unwrap(), n);
        assert!(memory.data(&store)[at..at + size].iter().all(|&x| x == 0));
        assert_eq!(keep(&mut store, n), at);
        at += size;
    }
    assert_eq!(keep(&mut store, 0), at);
    assert_eq!(
        &memory.data(&store)[base + 4..base + 8],
        &42i32.to_le_bytes()
    );
}

#[test]
fn cursor_reuse_handles_empty_allocations_padding_and_page_boundaries() {
    check_layout(BOTH[0], &[(0, 4), (1, 8), (2, 12), (16_384, 65_540)]);
    check_layout(BOTH[1], &[(0, 8), (1, 8), (2, 16), (16_384, 65_544)]);
}

#[test]
#[ignore = "requires the Lean toolchain pinned in proofs/lean-toolchain"]
fn lean_region_sizes_match_compiled_wasm_allocations() {
    let lean = Command::new(std::env::var_os("LEAN").unwrap_or_else(|| "lean".into()))
        .current_dir("proofs")
        .args(["-DwarningAsError=true", "--run", "Regions.lean"])
        .output()
        .unwrap();
    assert!(lean.status.success(), "{lean:?}");
    let lines = String::from_utf8(lean.stdout).unwrap();
    for target in BOTH {
        let cases: Vec<_> = lines
            .lines()
            .filter_map(|line| {
                let fields: Vec<usize> = line
                    .split_whitespace()
                    .map(|v| v.parse().unwrap())
                    .collect();
                let &[bits, n, size] = fields.as_slice() else {
                    panic!("{line}")
                };
                (bits == target.ptr_bytes() as usize * 8).then_some((n as i32, size))
            })
            .collect();
        assert_eq!(cases.len(), 14);
        check_layout(target, &cases);
    }
}

#[test]
fn direct_native_bounds_every_allocation_at_the_end_of_the_arena() {
    use heme::native::compile_native_elf;
    // Match the direct ELF writable segment, excluding the metadata prefix.
    // The filler only touches its header, even though it spans nearly 1 GiB.
    let metadata = 16 + 65536;
    let limit = (1024 * 1024 * 1024 + metadata + 4096 + 4095) & !4095;
    let available: u32 = limit - metadata;
    let run = |name: &str, reserved: u32, more: &str, fits: bool| {
        let n = (available - reserved - 4) / 4;
        assert_eq!(4 * n + 4 + reserved, available);
        let src = format!(
            "fn main() -> i32 with fs {{
               let pad = array({n}, 0);
               {more}
               if len(pad) == {n} {{ 0 }} else {{ 1 }}
             }}"
        );
        let file = check_source(Path::new("limit.heme"), &src).unwrap();
        file.enforce(&Policy {
            strict: true,
            ..Default::default()
        })
        .unwrap();
        let elf = compile_native_elf(&file.module).unwrap();
        let mut end_check = (0x500000 + limit).to_le_bytes().to_vec();
        end_check.extend([0x76, 0x02, 0x0f, 0x0b]); // jbe +2, ud2
        let checks = elf
            .windows(end_check.len())
            .filter(|w| *w == end_check)
            .count();
        assert!(checks >= 2, "{name} lacks a heap guard");
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            use std::os::unix::{fs::PermissionsExt, process::ExitStatusExt};
            let dir =
                std::env::temp_dir().join(format!("heme-limit-{}-{name}", std::process::id()));
            fs::create_dir(&dir).unwrap();
            let exe = dir.join("app");
            fs::write(&exe, elf).unwrap();
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
            let result = Command::new(&exe).current_dir(&dir).output().unwrap();
            fs::remove_dir_all(dir).unwrap();
            if fits {
                assert!(
                    result.status.success(),
                    "{name} should fit exactly: {result:?}"
                );
            } else {
                assert_eq!(
                    result.status.signal(),
                    Some(4),
                    "{name} should trap: {result:?}"
                );
            }
        }
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        let _ = fits;
    };
    for (name, bytes, more) in [
        ("empty", 4, "let a = array(0,0);"),
        ("dynamic", 28, "let a = array(3,1i64);"),
        ("fixed", 16, "let a = [2,3,4];"),
        ("record", 12, "let a = {x:2,y:3};"),
        ("map", 12, "let a = par_map i in 0..2 { i };"),
        ("concat", 8, "let a = concat(\"a\",\"bc\");"),
        ("substring", 8, "let a = substring(\"abcdef\",1,3);"),
        ("pack", 24, "let a = bytepack([65,66,67]);"),
        ("zero_read", 24, "let a = sys_read(-1,0);"),
        ("invalid_read", 24, "let a = sys_read(-1,-1);"),
    ] {
        run(name, bytes, more, true);
        run(name, bytes - 4, more, false);
    }
    run("wide", 16, "let a = array(2147483647,0i64);", false);
    run("too_long", 8, "let a = concat(\"a\",\"bcd\");", false);
}

#[test]
fn strict_streams_handle_interrupts_short_writes_and_binary_data() {
    use std::collections::VecDeque;
    use wasmi::Val;

    #[derive(Default)]
    struct Io {
        reads: VecDeque<i32>,
        writes: VecDeque<i64>,
        sent: Vec<u8>,
    }

    let source = r#"
        import "std:io";
        fn pump()->i32 with fs {
            let chunk=io_read_some(9,16);
            if chunk.errno!=0 {return chunk.errno;}
            io_stdout(chunk.data)
        }
    "#;
    let file = check_source(Path::new("io.heme"), source).unwrap();
    file.enforce(&Policy {
        strict: true,
        allow: Some(["fs".into()].into_iter().collect()),
        ..Default::default()
    })
    .unwrap();
    for target in BOTH {
        let wasm = compile_wasm_with_target(&file.module, target).unwrap();
        let mut config = Config::default();
        config.wasm_memory64(true).consume_fuel(true);
        let engine = Engine::new(&config);
        let module = Module::new(&engine, &wasm[..]).unwrap();
        let mut store = Store::new(&engine, Io::default());
        store.set_fuel(100_000).unwrap();
        let mut linker = Linker::<Io>::new(&engine);
        for import in module.imports() {
            let read = match import.name() {
                "sys_read" => true,
                "sys_write" => false,
                other => panic!("unexpected import {other}"),
            };
            let width = target.ptr_bytes() as usize;
            linker
                .func_new(
                    "env",
                    import.name(),
                    import.ty().func().unwrap().clone(),
                    move |mut caller, args, result| {
                        let memory = caller.get_export("memory").unwrap().into_memory().unwrap();
                        let (bytes, io) = memory.data_and_store_mut(&mut caller);
                        if read {
                            assert_eq!((args[0].i32(), args[1].i32()), (Some(9), Some(16)));
                            let errno = io.reads.pop_front().unwrap();
                            let data = b"A\0B\xffC";
                            let len = if errno == 0 { data.len() } else { 0 };
                            let row = &mut bytes[4096..];
                            row[..4].copy_from_slice(&2i32.to_le_bytes());
                            row[width..2 * width].copy_from_slice(&8192i64.to_le_bytes()[..width]);
                            row[2 * width..2 * width + 4].copy_from_slice(&errno.to_le_bytes());
                            bytes[8192..8196].copy_from_slice(&(len as i32).to_le_bytes());
                            bytes[8196..8196 + len].copy_from_slice(&data[..len]);
                            result[0] = if width == 4 {
                                Val::I32(4096)
                            } else {
                                Val::I64(4096)
                            };
                        } else {
                            assert_eq!(args[0].i32(), Some(1));
                            let start = if width == 4 {
                                args[1].i32().unwrap() as usize
                            } else {
                                args[1].i64().unwrap() as usize
                            };
                            let len =
                                u32::from_le_bytes(bytes[start..start + 4].try_into().unwrap())
                                    as usize;
                            let n = io.writes.pop_front().unwrap();
                            if n > 0 && n as usize <= len {
                                io.sent
                                    .extend_from_slice(&bytes[start + 4..start + 4 + n as usize]);
                            }
                            result[0] = Val::I64(n);
                        }
                        Ok(())
                    },
                )
                .unwrap();
        }
        let instance = linker.instantiate_and_start(&mut store, &module).unwrap();
        let pump = instance.get_typed_func::<(), i32>(&store, "pump").unwrap();
        for (reads, writes, errno, sent) in [
            (vec![4, 4, 0], vec![-4, 2, -4, 1, 2], 0, &b"A\0B\xffC"[..]),
            (vec![0], vec![1, -28], 28, b"A"),
            (vec![0], vec![0], 5, b""),
            (vec![0], vec![6], 5, b""),
            (vec![4, 9], vec![], 9, b""),
        ] {
            *store.data_mut() = Io {
                reads: reads.into(),
                writes: writes.into(),
                sent: Vec::new(),
            };
            assert_eq!(pump.call(&mut store, ()).unwrap(), errno);
            let io = store.data();
            assert!(io.reads.is_empty() && io.writes.is_empty());
            assert_eq!(io.sent, sent);
        }
    }
}
