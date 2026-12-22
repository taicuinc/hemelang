//! Effect-free tests and scalar evaluation for tools. No host functions are
//! linked. Each invocation gets a fresh, bounded Wasm32 instance.
use super::{laws, project};
use heme::compiler::{
    Function, Type, compile_wasm,
    diagnostics::{self, CheckedFile, Diagnostic},
    ownership::Policy,
    reachable_from,
};
use serde_json::{Value, json};
use std::{io::Read, path::Path};
use wasmi::{Config, Engine, Linker, Module, Store, StoreLimitsBuilder, TrapCode, Val};

pub(super) const FUEL: u64 = 10_000_000;
pub(super) const MAX_FUEL: u64 = 1_000_000_000;
pub(super) const MEMORY: usize = 64 * 1024 * 1024;
pub(super) const STDIN_BYTES: usize = 4 * 1024 * 1024;

pub(crate) fn checked_input(input: &str, policy: &Policy) -> Result<CheckedFile, Diagnostic> {
    if input != "-" {
        return project::checked(Path::new(input), policy);
    }
    let label = Path::new("<stdin>");
    let problem = |message: String| Diagnostic {
        file: label.into(),
        position: None,
        phase: "load",
        function: None,
        message,
    };
    if policy.locked {
        return Err(problem("--locked requires a project path".into()));
    }
    let mut bytes = Vec::new();
    std::io::stdin()
        .lock()
        .take(STDIN_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| problem(format!("failed to read stdin: {e}")))?;
    if bytes.len() > STDIN_BYTES {
        return Err(problem(format!(
            "stdin exceeds {STDIN_BYTES} bytes. Use a file path for larger programs"
        )));
    }
    let source = String::from_utf8(bytes)
        .map_err(|e| problem(format!("expected UTF-8 source on stdin: {e}")))?;
    let checked = diagnostics::check_source(label, &source)?;
    checked.enforce(policy)?;
    Ok(checked)
}

struct Options<'a> {
    tests: bool,
    json: bool,
    name: Option<&'a str>,
    args: Vec<&'a str>,
    fuel: u64,
}

impl<'a> Options<'a> {
    fn parse(args: &'a [String]) -> Result<Self, String> {
        let mut opts = Self {
            tests: args[0] == "test",
            json: false,
            name: None,
            args: vec![],
            fuel: FUEL,
        };
        let mut fuel_seen = false;
        let mut flags = args[2..].iter();
        while let Some(flag) = flags.next() {
            let mut value = || {
                flags
                    .next()
                    .filter(|s| !s.is_empty() && !s.starts_with("--"))
                    .map(String::as_str)
                    .ok_or_else(|| format!("{flag} needs a value"))
            };
            match flag.as_str() {
                "--json" if !opts.json => opts.json = true,
                "--fn" if !opts.tests && opts.name.is_none() => opts.name = Some(value()?),
                "--filter" if opts.tests && opts.name.is_none() => opts.name = Some(value()?),
                "--arg" if !opts.tests => opts.args.push(value()?),
                "--fuel" if !fuel_seen => {
                    fuel_seen = true;
                    opts.fuel = value()?
                        .parse()
                        .ok()
                        .filter(|n| (1..=MAX_FUEL).contains(n))
                        .ok_or("expected --fuel between 1 and 1000000000")?;
                }
                _ => return Err(format!("unknown or duplicate option {flag:?}")),
            }
        }
        Ok(opts)
    }

    fn selects(&self, f: &Function) -> bool {
        if self.tests {
            f.name.starts_with("test_") && self.name.is_none_or(|s| f.name.contains(s))
        } else {
            f.name == self.name.unwrap_or("main")
        }
    }
}

fn arguments(f: &Function, values: &[&str]) -> Result<Vec<Val>, String> {
    if f.params.len() != values.len() {
        return Err(format!(
            "{} expects {} arguments, got {}",
            f.name,
            f.params.len(),
            values.len()
        ));
    }
    f.params
        .iter()
        .zip(values)
        .map(|(p, s)| {
            match p.typ {
                Type::Bool => s.parse::<bool>().ok().map(|v| Val::I32(i32::from(v))),
                Type::I32 => s.parse().ok().map(Val::I32),
                Type::I64 => s.parse().ok().map(Val::I64),
                Type::F32 => s.parse::<f32>().ok().map(|v| Val::F32(v.into())),
                Type::F64 => s.parse::<f64>().ok().map(|v| Val::F64(v.into())),
                _ => return Err(format!("expected scalar parameter {}", p.name)),
            }
            .ok_or_else(|| format!("invalid {} value for {}", p.typ.canonical_name(), p.name))
        })
        .collect()
}

/// Translate before metering. A shared helper must cost the same fuel to every
/// test, regardless of which test was the first to call it.
pub(super) fn config() -> Config {
    let mut config = Config::default();
    config
        .compilation_mode(wasmi::CompilationMode::Eager)
        .consume_fuel(true);
    config
}

pub(super) fn invoke(
    module: &Module,
    f: &Function,
    inputs: &[Val],
    fuel: u64,
) -> Result<(Value, u64), wasmi::Error> {
    let limits = StoreLimitsBuilder::new()
        .memory_size(MEMORY)
        .instances(1)
        .memories(1)
        .tables(0)
        .trap_on_grow_failure(true)
        .build();
    let engine = module.engine();
    let mut store = Store::new(engine, limits);
    store.limiter(|limits| limits);
    store.set_fuel(fuel)?;
    let instance = Linker::new(engine).instantiate_and_start(&mut store, module)?;
    let function = instance
        .get_func(&store, &f.name)
        .ok_or_else(|| wasmi::Error::new(format!("missing export {}", f.name)))?;
    let mut results = [Val::I32(0)];
    function.call(&mut store, inputs, &mut results)?;
    // Preserve large integers in JSON. Non-finite floats are strings, since
    // JSON has no NaN or Infinity number literals.
    let value = match (&f.return_type, &results[0]) {
        (Type::Bool, Val::I32(n)) => json!(*n != 0),
        (Type::I32, Val::I32(n)) => json!(n),
        (Type::I64, Val::I64(n)) => json!(n.to_string()),
        (Type::F32, Val::F32(n)) => {
            let x = f32::from(*n);
            if x.is_finite() {
                json!(x)
            } else {
                json!(x.to_string())
            }
        }
        (Type::F64, Val::F64(n)) => {
            let x = f64::from(*n);
            if x.is_finite() {
                json!(x)
            } else {
                json!(x.to_string())
            }
        }
        _ => return Err(wasmi::Error::new("unexpected scalar result")),
    };
    Ok((value, fuel - store.get_fuel()?))
}

fn advice(error: &wasmi::Error) -> (&'static str, &'static str) {
    match error.as_trap_code() {
        Some(TrapCode::OutOfFuel) => (
            "H0402",
            "Check loop termination and input sizes before raising --fuel.",
        ),
        Some(TrapCode::GrowthOperationLimited) => (
            "H0403",
            "Reduce allocation sizes or process the input in smaller batches.",
        ),
        Some(TrapCode::StackOverflow) => ("H0404", "Check recursion depth and base cases."),
        _ => (
            "H0404",
            "Check indices, division by zero and other trapping operations.",
        ),
    }
}

fn run(file: &CheckedFile, opts: &Options<'_>) -> Result<Value, String> {
    let selected: Vec<_> = file
        .module
        .functions
        .iter()
        .enumerate()
        .filter(|(_, f)| opts.selects(f))
        .collect();
    let laws = if opts.tests { laws::own(file, opts.name) } else { vec![] };
    if selected.is_empty() && laws.is_empty() {
        return Err(if opts.tests {
            "no matching test_* functions or laws".into()
        } else {
            format!("no function named {}", opts.name.unwrap_or("main"))
        });
    }
    for (_, f) in &selected {
        if !f.effects.is_empty() {
            return Err(format!(
                "{} requires effects. Only pure functions can be evaluated",
                f.name
            ));
        }
        if opts.tests && (!f.params.is_empty() || f.return_type != Type::Bool) {
            return Err(format!("expected fn {}() -> bool", f.name));
        }
        if !matches!(
            f.return_type,
            Type::Bool | Type::I32 | Type::I64 | Type::F32 | Type::F64
        ) {
            return Err(format!("{} must return a number or bool", f.name));
        }
    }
    let roots: Vec<_> = selected.iter().map(|(_, f)| f.name.clone()).collect();
    let module = reachable_from(&file.module, &roots);
    let bytes = compile_wasm(&module).map_err(|e| e.to_string())?;
    let engine = Engine::new(&config());
    let wasm = Module::new(&engine, &bytes[..]).map_err(|e| e.to_string())?;
    if wasm.imports().next().is_some() {
        return Err("evaluation forbids host imports".into());
    }
    let mut results = vec![];
    let mut diagnostics = vec![];
    let mut passed = 0;
    for (i, f) in selected {
        let inputs = arguments(f, &opts.args)?;
        let (path, (line, column)) = file.function_origin(i);
        let mut record = json!({"name":f.name,"file":path.to_string_lossy(),"line":line,"column":column,
                              "type":f.return_type.canonical_name()});
        let failure = match invoke(&wasm, f, &inputs, opts.fuel) {
            Ok((value, consumed)) => {
                let ok = !opts.tests || value == true;
                record["value"] = value;
                record["fuel_used"] = json!(consumed);
                (!ok).then(|| {
                    (
                        "H0401",
                        "Inspect the failing test and its expected value.",
                        "returned false".to_owned(),
                    )
                })
            }
            Err(e) => {
                let (code, help) = advice(&e);
                Some((code, help, e.to_string()))
            }
        };
        record["ok"] = json!(failure.is_none());
        if let Some((code, help, message)) = failure {
            record["code"] = json!(code);
            record["error"] = json!(message);
            diagnostics.push(json!({
                "severity":"error","phase":"evaluate","code":code,"help":help,"message":message,
                "file":path.to_string_lossy(),"line":line,"column":column,"function":f.name
            }));
        } else {
            passed += 1;
        }
        results.push(record);
    }
    for (i, law) in laws {
        let (path, (line, column)) = file.function_origin(i);
        let name = format!("law {}", law.name);
        let mut record = json!({"name":name,"file":path.to_string_lossy(),"line":line,"column":column,"type":"law"});
        let message = match laws::sample(file, law) {
            Ok(laws::Sampled { counterexample: Some((input, problem)), .. }) if input.is_empty() => Some(problem),
            Ok(laws::Sampled { counterexample: Some((input, problem)), .. }) => Some(format!("{problem} for {input}")),
            Ok(laws::Sampled { tested: 0, .. }) => Some("no sample input could test it. Use heme prove".into()),
            Ok(laws::Sampled { tested, .. }) => {
                record["samples"] = json!(tested);
                None
            }
            Err(e) => Some(e),
        };
        record["ok"] = json!(message.is_none());
        if let Some(message) = message {
            record["code"] = json!("H0401");
            record["error"] = json!(message);
            diagnostics.push(json!({
                "severity":"error","phase":"evaluate","code":"H0401","help":"Correct the law, or the code it describes.",
                "message":message,"file":path.to_string_lossy(),"line":line,"column":column,"function":name
            }));
        } else {
            passed += 1;
        }
        results.push(record);
    }
    Ok(
        json!({"ok":passed==results.len(),"passed":passed,"failed":results.len()-passed,
              "target":"wasm32","fuel_per_call":opts.fuel,"memory_bytes":MEMORY,
              "results":results,"diagnostics":diagnostics}),
    )
}

pub(crate) fn command(args: &[String], mut policy: Policy) -> Result<u8, (u8, String)> {
    let opts = Options::parse(args).map_err(|e| (2, e))?;
    policy.strict = true;
    let checked = match checked_input(&args[1], &policy) {
        Ok(mut file) => {
            if opts.tests {
                file.restore_laws();
                file.module = heme::compiler::contracts::stripped(&file.module);
                file.enforce(&policy).map_err(|e| (1, e.to_string()))?;
            }
            file
        }
        Err(e) if opts.json => {
            println!(r#"{{"ok":false,"diagnostics":[{}]}}"#, e.to_json());
            return Ok(1);
        }
        Err(e) => return Err((1, e.to_string())),
    };
    let report = match run(&checked, &opts) {
        Ok(v) => v,
        Err(e) if opts.json => {
            json!({"ok":false,"diagnostics":[{
                "severity":"error","code":"H0400","phase":"evaluate","message":e,
                "help":"Use check --symbols to verify the entry point, effects and scalar arguments."
            }]})
        }
        Err(e) => return Err((1, e)),
    };
    if opts.json {
        println!("{report}");
    } else if let Some(results) = report["results"].as_array() {
        for item in results {
            let name = item["name"].as_str().unwrap();
            if let Some(error) = item["error"].as_str() {
                eprintln!("FAIL {name} ({error})");
            } else if let Some(n) = item["samples"].as_u64() {
                println!("ok {name} ({n} samples)");
            } else if opts.tests {
                println!("ok {name}");
            } else if let Some(v) = item["value"].as_str() {
                println!("{v}");
            } else {
                println!("{}", item["value"]);
            }
        }
        if opts.tests {
            println!("{} passed, {} failed", report["passed"], report["failed"]);
        }
    }
    Ok(u8::from(report["ok"] != true))
}
