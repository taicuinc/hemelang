// Native-code wasmtime host for Heme WASM benchmarks.
// Import signatures are matched dynamically because pointer-typed parameters
// are i32 on wasm32 and i64 on wasm64.
use anyhow::{anyhow, Result};
use std::time::Instant;
use wasmtime::*;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: wasm_host [--wasmi] <module.wasm> <arg|-> [reps]");
        std::process::exit(2);
    }
    if args[1] == "--wasmi" {
        return run_wasmi(&args[2..]);
    }
    let bytes = std::fs::read(&args[1])?;
    let pass_arg: Option<i32> = if args[2] == "-" { None } else { Some(args[2].parse()?) };
    let reps: u32 = if args.len() > 3 { args[3].parse()? } else { 1 };

    let mut config = Config::new();
    config.wasm_memory64(true);
    let engine = Engine::new(&config)?;
    let compile_t0 = Instant::now();
    let module = Module::new(&engine, &bytes)?;
    let compile_ms = compile_t0.elapsed().as_secs_f64() * 1000.0;

    let mut linker = Linker::new(&engine);
    for imp in module.imports() {
        if imp.module() != "env" {
            return Err(anyhow!("unexpected import module {}", imp.module()));
        }
        let ty = match imp.ty() {
            ExternType::Func(f) => f,
            _ => continue,
        };
        let name = imp.name().to_string();
        let result_types: Vec<ValType> = ty.results().collect();
        let name_in = name.clone();
        linker.func_new("env", name.as_str(), ty, move |_caller, _params, results| {
            for (r, rt) in results.iter_mut().zip(result_types.iter()) {
                *r = match rt {
                    ValType::I32 => Val::I32(if name_in == "arg_count" { 2 } else { 0 }),
                    ValType::I64 => {
                        if name_in == "clock_monotonic_ns" || name_in == "sys_clock_gettime_ns" {
                            use std::time::{SystemTime, UNIX_EPOCH};
                            Val::I64(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as i64).unwrap_or(0))
                        } else {
                            Val::I64(0)
                        }
                    }
                    other => return Err(anyhow!("unsupported result type {:?}", other)),
                };
            }
            Ok(())
        })?;
    }

    let mut total_ms = 0.0f64;
    let mut result: i64 = 0;
    let mut min_ms = f64::MAX;
    for _ in 0..reps {
        let t0 = Instant::now();
        let mut store = Store::new(&engine, ());
        let instance = linker.instantiate(&mut store, &module)?;
        let run = instance.get_func(&mut store, "run").ok_or_else(|| anyhow!("no run export"))?;
        let mut buf = [Val::I32(0)];
        match pass_arg {
            Some(a) => run.call(&mut store, &[Val::I32(a)], &mut buf)?,
            None => run.call(&mut store, &[], &mut buf)?,
        }
        result = match buf[0] {
            Val::I32(v) => v as i64,
            Val::I64(v) => v,
            _ => -1,
        };
        let dt = t0.elapsed().as_secs_f64() * 1000.0;
        total_ms += dt;
        if dt < min_ms { min_ms = dt; }
    }
    println!("result={} mean_ms={:.4} min_ms={:.4} compile_ms={:.4} reps={}", result, total_ms / reps as f64, min_ms, compile_ms, reps);
    Ok(())
}


fn run_wasmi(args: &[String]) -> Result<()> {
    use wasmi::{Caller, Engine as WEngine, Linker as WLinker, Module as WModule, Store as WStore, Val as WVal};
    let bytes = std::fs::read(&args[0])?;
    let pass_arg: Option<i32> = if args[1] == "-" { None } else { Some(args[1].parse()?) };
    let reps: u32 = if args.len() > 2 { args[2].parse()? } else { 1 };

    let mut config = wasmi::Config::default();
    config.wasm_memory64(true);
    let engine = WEngine::new(&config);
    let compile_t0 = Instant::now();
    let module = WModule::new(&engine, &bytes[..]).map_err(|e| anyhow!("wasmi parse: {e}"))?;
    let compile_ms = compile_t0.elapsed().as_secs_f64() * 1000.0;

    let mut total_ms = 0.0f64;
    let mut result: i64 = 0;
    let mut min_ms = f64::MAX;
    for _ in 0..reps {
        let t0 = Instant::now();
        let mut store = WStore::new(&engine, ());
        let mut linker = <WLinker<()>>::new(&engine);
        // wasmi import shims; signatures must match the module's own imports,
        // so register each import with its declared type.
        let import_specs: Vec<(String, wasmi::FuncType)> = module.imports().filter_map(|imp| {
            if imp.module() != "env" { return None; }
            match imp.ty() {
                wasmi::ExternType::Func(fty) => Some((imp.name().to_string(), fty.clone())),
                _ => None,
            }
        }).collect();
        for (name, fty) in import_specs {
            {
                let name_in = name.clone();
                let result_types: Vec<wasmi::ValType> = fty.results().to_vec();
                let func = wasmi::Func::new(&mut store, fty.clone(), move |_caller: Caller<'_, ()>, _inputs, outputs| {
                    for (i, rt) in result_types.iter().enumerate() {
                        outputs[i] = match *rt {
                            wasmi::ValType::I32 => WVal::I32(if name_in == "arg_count" { 2 } else { 0 }),
                            wasmi::ValType::I64 => {
                                if name_in == "clock_monotonic_ns" || name_in == "sys_clock_gettime_ns" {
                                    use std::time::{SystemTime, UNIX_EPOCH};
                                    WVal::I64(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as i64).unwrap_or(0))
                                } else {
                                    WVal::I64(0)
                                }
                            }
                            other => return Err(wasmi::Error::new(format!("unsupported result type {other:?}"))),
                        };
                    }
                    Ok(())
                });
                linker.define("env", &name, func)?;
            }
        }
        let instance = linker.instantiate_and_start(&mut store, &module).map_err(|e| anyhow!("wasmi instantiate: {e}"))?;
        let run = instance.get_func(&store, "run").ok_or_else(|| anyhow!("no run export"))?;
        let mut buf = [WVal::I32(0)];
        match pass_arg {
            Some(a) => run.call(&mut store, &[WVal::I32(a)], &mut buf).map_err(|e| anyhow!("wasmi call: {e}"))?,
            None => run.call(&mut store, &[], &mut buf).map_err(|e| anyhow!("wasmi call: {e}"))?,
        }
        result = match buf[0] {
            WVal::I32(v) => v as i64,
            WVal::I64(v) => v,
            _ => -1,
        };
        let dt = t0.elapsed().as_secs_f64() * 1000.0;
        total_ms += dt;
        if dt < min_ms { min_ms = dt; }
    }
    println!("result={} mean_ms={:.4} min_ms={:.4} compile_ms={:.4} reps={}", result, total_ms / reps as f64, min_ms, compile_ms, reps);
    Ok(())
}
