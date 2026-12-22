//! Laws. `heme test` tries each one on sample inputs. `heme prove` also asks
//! Lean for a proof that covers every input.
use super::{Scratch, evaluate};
use heme::compiler::{
    Expr, Function, Param, Stmt, Type, compile_wasm, contracts, diagnostics::CheckedFile, enum_map, laws::Law, ownership::Policy, reachable_from, sources,
};
use heme::prove;
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};
use wasmi::{Engine, Module, TrapCode};

const SAMPLES: usize = 160;
const SAMPLE_FUEL: u64 = 1_000_000;
const LAW_FUEL: u64 = 60_000_000;
/// An array longer than this counts as too large to run.
const MOST_ITEMS: i32 = 1 << 18;
const PROOF_TIME: Duration = Duration::from_secs(120);
/// Megabytes for each run of Lean.
const LEAN_MEMORY: &str = "4096";
const TOOLCHAIN: &str = include_str!("../../proofs/lean-toolchain");
/// The three axioms of Lean's own library.
const AXIOMS: [&str; 3] = ["propext", "Classical.choice", "Quot.sound"];

pub(super) struct Sampled {
    pub tested: usize,
    /// Arguments in Heme syntax, and what went wrong.
    pub counterexample: Option<(String, String)>,
}

/// A fixed sequence, so that every run tries the same inputs.
struct Samples<'a> {
    state: u64,
    enums: &'a std::collections::HashMap<String, heme::compiler::EnumDecl>,
}

impl Samples<'_> {
    fn next(&mut self, below: u64) -> u64 {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        (self.state >> 11) % below
    }

    fn integer(&mut self, round: usize, bits: u32) -> i64 {
        let limit = 1i64 << (bits - 2);
        let max = limit - 1 + limit;
        let edges = [0, 1, -1, 2, -2, max, -max - 1, max - 1, i64::from(bits), 1 << (bits / 2)];
        match self.next(8) {
            0 | 1 => edges[self.next(edges.len() as u64) as usize],
            2 => (self.next(u64::MAX) as i64) >> (64 - bits),
            3 => self.next(2000) as i64 - 1000,
            // Small numbers first, since a small counterexample reads best.
            _ => self.next(round as u64 / 4 + 2) as i64 - i64::from(self.next(4) == 0) * 3,
        }
    }

    /// A value as an expression and as source text.
    fn value(&mut self, typ: &Type, round: usize, depth: usize) -> Result<(Expr, String), String> {
        const FLOATS: [f64; 10] = [0.0, 1.0, -1.0, 0.5, -0.0, 3.25, 1e30, 1e-30, f64::INFINITY, f64::NAN];
        Ok(match typ {
            Type::I32 => {
                let n = self.integer(round, 32) as i32;
                (Expr::IntLit(n), n.to_string())
            }
            Type::I64 => {
                let n = self.integer(round, 64);
                (Expr::I64Lit(n), format!("{n}i64"))
            }
            Type::Bool => {
                let b = self.next(2) == 1;
                (Expr::BoolLit(b), b.to_string())
            }
            Type::F64 => {
                let x = FLOATS[self.next(10) as usize];
                (Expr::F64Lit(x.to_bits()), format!("{x:?}"))
            }
            Type::F32 => {
                let x = FLOATS[self.next(10) as usize] as f32;
                (Expr::F32Lit(x.to_bits()), format!("{x:?}f32"))
            }
            Type::Str => {
                let n = self.next(5);
                let text = (0..n).map(|_| b"ab 01z"[self.next(6) as usize] as char).collect::<String>();
                (Expr::StringLit(text.clone()), format!("{text:?}"))
            }
            Type::Tuple(items) => {
                let items = items.iter().map(|t| self.value(t, round, depth)).collect::<Result<Vec<_>, _>>()?;
                let (values, text): (Vec<_>, Vec<_>) = items.into_iter().unzip();
                (Expr::Call("tuple".into(), values), format!("({})", text.join(", ")))
            }
            Type::Record(fields) => {
                let mut values = Vec::new();
                let mut text = Vec::new();
                for (name, typ) in fields {
                    let (value, source) = self.value(typ, round, depth)?;
                    values.push((name.clone(), value));
                    text.push(format!("{name}: {source}"));
                }
                (Expr::RecordLit(values), format!("{{ {} }}", text.join(", ")))
            }
            Type::Slice(item) => {
                let n = self.next(6);
                if n == 0 {
                    let (first, text) = self.value(item, round, depth)?;
                    return Ok((Expr::Call("array".into(), vec![Expr::IntLit(0), first]), format!("array(0, {text})")));
                }
                let items = (0..n).map(|_| self.value(item, round, depth)).collect::<Result<Vec<_>, _>>()?;
                let (values, text): (Vec<_>, Vec<_>) = items.into_iter().unzip();
                (Expr::ArrayLit(values), format!("[{}]", text.join(", ")))
            }
            Type::Enum(name) => {
                let decl = &self.enums[name];
                // Past a few levels, take the variant that ends soonest.
                let pick = if depth > round / 24 + 1 {
                    let nested = |t: &Option<Type>| t.as_ref().map_or(0, |t| if t.canonical_name().contains(name.as_str()) { 2 } else { 1 });
                    decl.variants.iter().min_by_key(|v| nested(&v.payload)).unwrap()
                } else {
                    &decl.variants[self.next(decl.variants.len() as u64) as usize]
                };
                if depth > 24 {
                    return Err(format!("cannot make a small {}", short(name)));
                }
                let payload = pick.payload.as_ref().map(|t| self.value(t, round, depth + 1)).transpose()?;
                let (payload, text) = payload.unzip();
                (
                    Expr::EnumConstruct { enum_name: name.clone(), variant: pick.name.clone(), payload: payload.map(Box::new) },
                    format!("{}::{}{}", short(name), pick.name, text.map_or_else(String::new, |t| format!("({t})"))),
                )
            }
            other => return Err(format!("cannot make sample values of type {}", other.canonical_name())),
        })
    }
}

fn short(instance: &str) -> &str {
    instance.split('.').next().unwrap()
}

/// Run a law on sample inputs until one refutes it.
pub(super) fn sample(file: &CheckedFile, law: &Law) -> Result<Sampled, String> {
    evaluate_law(file, law, None)
}

fn evaluate_law(file: &CheckedFile, law: &Law, given: Option<&[(Expr, String)]>) -> Result<Sampled, String> {
    let name = law.function_name();
    let f = file.module.functions.iter().find(|f| f.name == name).ok_or("missing law")?;
    let (condition, claim) = prove::split(law, f);
    let enums = enum_map(&file.module);
    let mut samples = Samples { state: 0x9e37_79b9_7f4a_7c15, enums: &enums };
    let mut module = contracts::stripped(&file.module);
    contracts::bound_arrays(&mut module.functions, MOST_ITEMS);
    let part = |suffix: &str, body| Function { name: format!("{name}.{suffix}"), body, ..f.clone() };
    module.functions.push(part("given", vec![Stmt::FinalExpr(condition.cloned().unwrap_or(Expr::BoolLit(true)))]));
    module.functions.push(part("claim", claim.clone()));
    let mut inputs = Vec::new();
    let rounds = if f.params.is_empty() || given.is_some() { 1 } else { SAMPLES };
    for round in 0..rounds {
        let values = match given {
            Some(values) => values.to_vec(),
            None => f.params.iter().map(|p| samples.value(&p.typ, round, 0)).collect::<Result<Vec<_>, _>>()?,
        };
        let (args, text): (Vec<_>, Vec<_>) = values.into_iter().unzip();
        let text = f.params.iter().zip(text).map(|(Param { name, .. }, t)| format!("{name} = {t}")).collect::<Vec<_>>().join(", ");
        if inputs.iter().any(|(_, seen)| *seen == text) {
            continue;
        }
        let call = |part: &str| Expr::Call(format!("{name}.{part}"), args.clone());
        let number = |n| vec![Stmt::FinalExpr(Expr::IntLit(n))];
        // An empty argument list has no identity of its own, which is fine
        // here: neither call is generic.
        let claim = Expr::If(Box::new(call("claim")), number(1), number(0));
        let body = vec![Stmt::FinalExpr(Expr::If(Box::new(call("given")), vec![Stmt::FinalExpr(claim)], number(2)))];
        let wrapper = Function { name: format!("heme_law_sample_{round}"), params: vec![], return_type: Type::I32, body, ..f.clone() };
        module.functions.push(wrapper.clone());
        inputs.push((wrapper, text));
    }
    let roots = inputs.iter().map(|(f, _)| f.name.clone()).collect::<Vec<_>>();
    let bytes = compile_wasm(&reachable_from(&module, &roots)).map_err(|e| e.to_string())?;
    let wasm = Module::new(&Engine::new(&evaluate::config()), &bytes[..]).map_err(|e| e.to_string())?;
    let (mut tested, mut spent) = (0, 0);
    for (f, text) in inputs {
        let problem = match evaluate::invoke(&wasm, &f, &[], SAMPLE_FUEL) {
            Ok((value, fuel)) => {
                spent += fuel;
                tested += usize::from(value != 2);
                (value == 0).then(|| "is false".to_string())
            }
            // Too large to run says nothing about the law.
            Err(e) if matches!(e.as_trap_code(), Some(TrapCode::OutOfFuel | TrapCode::StackOverflow | TrapCode::GrowthOperationLimited)) => {
                spent += SAMPLE_FUEL;
                None
            }
            Err(e) => Some(format!("traps ({e})")),
        };
        if let Some(problem) = problem {
            return Ok(Sampled { tested, counterexample: Some((text, problem)) });
        }
        if spent > LAW_FUEL {
            break;
        }
    }
    Ok(Sampled { tested, counterexample: None })
}

/// Laws of the user's own files, with the index of each law's function.
pub(super) fn own<'a>(file: &'a CheckedFile, filter: Option<&str>) -> Vec<(usize, &'a Law)> {
    let functions = &file.module.functions;
    file.module.laws.iter()
        .filter(|law| filter.is_none_or(|s| law.name.contains(s)))
        .map(|law| (functions.iter().position(|f| f.name == law.function_name()).unwrap(), law))
        .filter(|(i, _)| sources::builtin(file.function_origin(*i).0).is_none())
        .collect()
}

/// The pinned Lean, without letting elan download anything.
fn find_lean() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("LEAN") {
        return Ok(path.into());
    }
    let version = TOOLCHAIN.trim();
    let home = std::env::var_os("ELAN_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".elan")));
    let pinned = home.map(|h| h.join("toolchains").join(version.replace('/', "--").replace(':', "---")).join("bin/lean"));
    match pinned {
        Some(path) if path.is_file() => Ok(path),
        _ => Err(format!(
            "heme prove needs Lean 4. Install it with: elan toolchain install {version}. Or set LEAN to a lean executable. Without Lean, heme test still tries laws on sample inputs"
        )),
    }
}

enum Verdict {
    /// Lean's kernel checked the proof. With `solver`, the proof also relies
    /// on a SAT certificate that a compiled Lean program checked.
    /// `vacuous` means that no sample input met the precondition.
    Proved { solver: bool, vacuous: bool },
    Refuted(String, String),
    Unproved(String),
}

/// Read Lean's answer. Success needs a clean exit and only known axioms.
fn judge(output: &str, clean: bool, law: &Law, goal: &prove::Obligation) -> Verdict {
    if clean {
        let flat = output.split_whitespace().collect::<Vec<_>>().join(" ");
        let axioms = match flat.split_once("depends on axioms: [") {
            Some((_, rest)) => rest.split(']').next().unwrap().split(", ").map(str::to_string).collect(),
            None if flat.contains("does not depend on any axioms") => vec![],
            None => return Verdict::Unproved("Lean gave no axiom report".into()),
        };
        let mut solver = false;
        for axiom in axioms {
            let plain = axiom.replace(['«', '»'], "");
            if AXIOMS.contains(&axiom.as_str()) || law.using.iter().any(|n| plain == format!("law.{n}")) {
                continue;
            }
            if !axiom.contains("._native.bv_decide.ax_") {
                return Verdict::Unproved(format!("the proof assumes {axiom}"));
            }
            solver = true;
        }
        return Verdict::Proved { solver, vacuous: false };
    }
    let error = output.lines().find_map(|line| {
        let (place, message) = line.split_once(": error")?;
        let row = place.rsplit(':').nth(1)?.parse::<usize>().ok()?;
        Some((goal.lines.iter().rev().find(|(first, _)| *first <= row).map_or("", |(_, what)| what.as_str()), message))
    });
    Verdict::Unproved(match error {
        Some((place, message)) if message.contains("heme: ") && !message.contains("heme: law") => {
            let place = if place == "law" { "the law".to_string() } else { format!("fn {}", readable(place)) };
            let help = "Lean could not show that";
            match message.split("heme: ").nth(1).unwrap().split_whitespace().next().unwrap_or_default() {
                "divisor" => format!("{place} may divide by zero for some input, so it has no value there"),
                "index" => format!("{help} every index in {place} is inside its array. Add a requires condition or an invariant"),
                "length" => format!("{help} {place} never makes an array of negative length"),
                "requires" => format!("{help} {place} meets the requires condition of a function it calls"),
                "start" => format!("{help} a loop invariant in {place} holds when the loop starts"),
                "invariant" => format!("{help} an iteration in {place} keeps the loop invariant. It may be false, or need another invariant beside it"),
                "ends" => format!("{help} {place} ends for every input. A loop can say what falls with decreases"),
                _ => format!("{help} a loop in {place} leaves as it should"),
            }
        }
        Some(("law", _)) => "Lean found no proof. Split it into smaller laws and name them with using, or add a requires condition".into(),
        Some(("", message)) => format!("Lean rejected the translation{message}"),
        Some((f, message)) if !message.contains("heme: ends") && !message.contains("fail to show termination") && !message.contains("timeout") => {
            format!("Lean rejected the translation of fn {}{message}", readable(f))
        }
        Some((f, _)) => format!("Lean could not show that fn {} ends for every input. A loop can say what falls with decreases", readable(f)),
        None => "Lean stopped without an answer".into(),
    })
}

fn readable(instance: &str) -> &str {
    short(instance)
}

/// Folder and name of the module that holds what all laws share.
const MODULES: &str = "modules";
const PRELUDE: &str = "HemePrelude";

/// Let Lean check the shared definitions and lemmas, for this run only.
fn build_prelude(lean: &Path, dir: &Path, prelude: &str) -> Result<(), String> {
    let modules = dir.join(MODULES);
    fs::create_dir(&modules).map_err(|e| e.to_string())?;
    match run_lean(lean, &modules, PRELUDE, prelude, Some(&modules.join(format!("{PRELUDE}.olean"))))? {
        Some((true, _)) => Ok(()),
        Some((false, output)) => Err(format!("Lean rejected the definitions that every proof uses. heme prove needs {}\n{output}", TOOLCHAIN.trim())),
        None => Err(format!("Lean needed more than {} seconds to start", PROOF_TIME.as_secs())),
    }
}

/// Run Lean on a source file. None means that it ran out of time.
fn run_lean(lean: &Path, dir: &Path, name: &str, source: &str, output: Option<&Path>) -> Result<Option<(bool, String)>, String> {
    let (path, log) = (dir.join(format!("{name}.lean")), dir.join(format!("{name}.log")));
    fs::write(&path, source).map_err(|e| e.to_string())?;
    let out = File::create(&log).map_err(|e| e.to_string())?;
    // The limits also hold if this process is killed and cannot stop Lean.
    let mut child = Command::new("/bin/sh")
        .args(["-c", "ulimit -t \"$1\"; shift; exec \"$@\"", "sh"])
        .arg((4 * PROOF_TIME.as_secs()).to_string())
        .arg(lean)
        .args(["-M", LEAN_MEMORY])
        .args(output.iter().flat_map(|path| [Path::new("-o"), path]))
        .arg(&path)
        .env("LEAN_PATH", dir.join(MODULES))
        .current_dir(dir)
        .stdin(Stdio::null())
        .stderr(out.try_clone().map_err(|e| e.to_string())?)
        .stdout(out)
        .spawn()
        .map_err(|e| format!("cannot run {}: {e}", lean.display()))?;
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if start.elapsed() > PROOF_TIME {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let output = fs::read_to_string(&log).map_err(|e| e.to_string())?;
    Ok(Some((status.success(), output)))
}

/// The input that a SAT solver reports. It may be wrong, because the solver
/// ignores what it cannot model, so the caller runs the law on it.
fn suggested(file: &CheckedFile, law: &Law, output: &str) -> Option<Vec<(Expr, String)>> {
    let name = law.function_name();
    let f = file.module.functions.iter().find(|f| f.name == name)?;
    f.params.iter().map(|p| {
        let value = output.lines().find_map(|line| {
            let (name, value) = line.split_once(" = ")?;
            (name.trim().trim_matches(['«', '»']) == p.name).then(|| value.trim().to_string())
        });
        // An input that the solver leaves out does not matter.
        Some(match p.typ {
            Type::Bool => {
                let b = value.is_some_and(|v| v == "true");
                (Expr::BoolLit(b), b.to_string())
            }
            Type::I32 => {
                let n = value.map_or(Some(0), |v| v.parse().ok())?;
                (Expr::IntLit(n), n.to_string())
            }
            Type::I64 => {
                let n = value.map_or(Some(0), |v| v.parse().ok())?;
                (Expr::I64Lit(n), format!("{n}i64"))
            }
            _ => return None,
        })
    }).collect()
}

fn check(lean: &Path, dir: &Path, prelude: &str, file: &CheckedFile, law: &Law) -> Result<Verdict, String> {
    let run = |name: &str, source: &str| run_lean(lean, dir, name, &prove::importing(source, prelude, PRELUDE), None);
    let mut vacuous = false;
    if let Ok(Sampled { counterexample, tested }) = sample(file, law) {
        if let Some((input, problem)) = counterexample {
            return Ok(Verdict::Refuted(input, problem));
        }
        vacuous = tested == 0 && law.requires;
    }
    let goal = match prove::obligation(&file.module, law) {
        Ok(goal) => goal,
        Err(e) => return Ok(Verdict::Unproved(e)),
    };
    let Some((clean, output)) = run(&law.name, &goal.source)? else {
        return Ok(Verdict::Unproved(format!("Lean needed more than {} seconds", PROOF_TIME.as_secs())));
    };
    let mut verdict = judge(&output, clean, law, &goal);
    if let Verdict::Proved { vacuous: note, .. } = &mut verdict {
        *note = vacuous;
    }
    if matches!(verdict, Verdict::Unproved(_))
        && let Some(source) = &goal.search
        && let Some((false, output)) = run(&format!("{}.search", law.name), source)?
        && let Some(input) = suggested(file, law, &output)
        && let Ok(Sampled { counterexample: Some((input, problem)), .. }) = evaluate_law(file, law, Some(&input))
    {
        return Ok(Verdict::Refuted(input, problem));
    }
    Ok(verdict)
}

pub(crate) fn command(args: &[String], mut policy: Policy) -> Result<u8, (u8, String)> {
    let (mut json, mut lean_source, mut filter) = (false, false, None);
    let mut flags = args[2..].iter();
    while let Some(flag) = flags.next() {
        match flag.as_str() {
            "--json" if !json => json = true,
            "--lean" if !lean_source => lean_source = true,
            "--filter" if filter.is_none() => filter = Some(flags.next().ok_or((2, "--filter needs a value".to_string()))?.as_str()),
            _ => return Err((2, format!("unknown or duplicate option {flag:?}"))),
        }
    }
    policy.strict = true;
    let mut file = match evaluate::checked_input(&args[1], &policy) {
        Ok(file) => file,
        Err(e) if json => {
            println!(r#"{{"ok":false,"diagnostics":[{}]}}"#, e.to_json());
            return Ok(1);
        }
        Err(e) => return Err((1, e.to_string())),
    };
    file.restore_laws();
    file.enforce(&policy).map_err(|e| (1, e.to_string()))?;
    let laws = own(&file, filter);
    if laws.is_empty() {
        return Err((1, "no matching laws. Write one as law name(x: i32) { claim }".into()));
    }
    if lean_source {
        for (_, law) in laws {
            print!("{}", prove::obligation(&file.module, law).map_err(|e| (1, format!("law {}: {e}", law.name)))?.source);
        }
        return Ok(0);
    }
    let lean = find_lean().map_err(|e| (1, e))?;
    let scratch = Scratch::new(&std::env::temp_dir()).map_err(|e| (1, e))?;
    let prelude = prove::prelude();
    build_prelude(&lean, &scratch.0, &prelude).map_err(|e| (1, e))?;
    let next = AtomicUsize::new(0);
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get() / 2).clamp(1, laws.len());
    let (file, laws_ref, lean, dir, prelude) = (&file, &laws, &lean, &scratch.0, &prelude);
    let mut done = std::thread::scope(|scope| {
        let threads = (0..workers).map(|_| scope.spawn(|| {
            let mut out = Vec::new();
            while let Some((_, law)) = laws_ref.get(next.fetch_add(1, Ordering::Relaxed)) {
                let start = Instant::now();
                out.push((law.name.clone(), check(lean, dir, prelude, file, law), start.elapsed()));
            }
            out
        })).collect::<Vec<_>>();
        threads.into_iter().flat_map(|t| t.join().unwrap()).collect::<Vec<_>>()
    });
    done.sort_by_key(|(name, ..)| laws.iter().position(|(_, law)| law.name == *name));

    let failed = |name: &String| done.iter().any(|(n, v, _)| n == name && !matches!(v, Ok(Verdict::Proved { .. })));
    // A law is only as good as the laws it relies on.
    let weak = |law: &Law| {
        let mut stack = law.using.clone();
        while let Some(name) = stack.pop() {
            if failed(&name) || !done.iter().any(|(n, ..)| *n == name) {
                return Some(name);
            }
            stack.extend(file.module.laws.iter().find(|l| l.name == name).unwrap().using.clone());
        }
        None
    };
    let (mut proved, mut results) = (0, Vec::<Value>::new());
    for ((index, law), (name, verdict, time)) in laws.iter().zip(&done) {
        let (path, (line, column)) = file.function_origin(*index);
        let (status, detail) = match verdict {
            Ok(Verdict::Proved { solver, vacuous }) => match weak(law) {
                Some(other) => ("unproved", format!("it relies on law {other}, which is not proved in this run")),
                None => ("proved", [
                    solver.then_some("with a SAT certificate"),
                    vacuous.then_some("no sample input met its requires clause, so check that one can"),
                ].into_iter().flatten().collect::<Vec<_>>().join(". ")),
            },
            Ok(Verdict::Refuted(input, problem)) if input.is_empty() => ("refuted", format!("it {problem}")),
            Ok(Verdict::Refuted(input, problem)) => ("refuted", format!("it {problem} for {input}")),
            Ok(Verdict::Unproved(why)) => ("unproved", why.clone()),
            Err(e) => return Err((1, e.clone())),
        };
        proved += usize::from(status == "proved");
        if !json {
            let detail = if detail.is_empty() { detail.clone() } else { format!(": {detail}") };
            match status {
                "proved" => println!("proved {name}{detail}"),
                _ => eprintln!("{} {name}{detail}\n  at {}:{line}:{column}", status.to_uppercase(), path.display()),
            }
        }
        results.push(json!({"name": name, "status": status, "detail": detail, "file": path.to_string_lossy(),
                            "line": line, "column": column, "seconds": time.as_secs_f64()}));
    }
    let bad = laws.len() - proved;
    if json {
        println!("{}", json!({"ok": bad == 0, "proved": proved, "failed": bad, "results": results}));
    } else {
        println!("{proved} proved, {bad} not proved");
    }
    Ok(u8::from(bad > 0))
}
