use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use heme::artifact;
use heme::codebase;

mod driver;

const USAGE: &str = include_str!("usage.txt");

fn read_input(path: &str) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("failed to read {path}: {e}"))
}

fn flag_value(args: &[String], flag: &str, default: &str) -> String {
    args.iter().position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
        .unwrap_or_else(|| default.to_string())
}

fn run() -> Result<u8, (u8, String)> {
    let mut raw: Vec<_> = env::args_os().skip(1).collect();
    let mut program_args = vec![];
    if raw.first().is_some_and(|arg| arg == "run")
        && let Some(pos) = raw.iter().position(|a| a == "--")
    {
        program_args = raw.split_off(pos + 1);
        raw.pop();
    }
    let args: Vec<String> = raw
        .into_iter()
        .map(|s| {
            s.into_string()
                .map_err(|_| (2, "compiler argument must be UTF-8".to_owned()))
        })
        .collect::<Result<_, _>>()?;
    if matches!(
        args.first().map(String::as_str),
        Some("-h" | "--help" | "help")
    ) || (args.len() == 2 && args[1] == "--help")
    {
        print!("{USAGE}");
        return Ok(0);
    }
    if matches!(args.first().map(String::as_str), Some("--version" | "-V")) {
        println!(
            "heme {} ({}-{})",
            env!("CARGO_PKG_VERSION"),
            env::consts::OS,
            env::consts::ARCH
        );
        return Ok(0);
    }
    if args.first().is_some_and(|command| command == "std") {
        return driver::standard::command(&args[1..]);
    }
    if args.len() < 2 {
        eprint!("{USAGE}");
        return Err((1, "missing command or input".into()));
    }
    let (args, policy) = driver::policy::parse(args).map_err(|e| (2, e))?;
    let command = args[0].as_str();
    if command == "artifact" {
        return run_artifact_command(&args, &policy);
    }
    if command == "merge" {
        return driver::merge::run(&args[1..]);
    }
    if command == "worktree" {
        return run_worktree_command(&args).map(|()| 0).map_err(|e| (1, e));
    }
    let input = args[1].as_str();
    match command {
        "capabilities" if args.len() == 2 && input == "--json" => driver::policy::capabilities(),
        "capabilities" => return Err((2, "expected heme capabilities --json".into())),
        "pkg" => return driver::project::command(&args[1..]),
        "gpu" => return driver::gpu::command(&args, policy),
        "prove" => return driver::laws::command(&args, policy),
        "test" | "eval" => return driver::evaluate::command(&args, policy),
        "new" => {
            let flags = &args[2..];
            let lib = flags.iter().any(|s| s == "--lib");
            let json = flags.iter().any(|s| s == "--json");
            if flags.len() != usize::from(lib) + usize::from(json)
                || input.is_empty() || input.starts_with('-')
            {
                return Err((2, "expected heme new <directory> [--lib] [--json]".into()));
            }
            driver::project::create(std::path::Path::new(input), lib, json).map_err(|e| (1, e))?;
        }
        "build" | "run" => return driver::host_command(&args, &program_args, &policy),
        "check" => {
            let (mut symbols, mut json) = (false, false);
            for flag in &args[2..] {
                match flag.as_str() {
                    "--symbols" if !symbols => symbols = true,
                    "--json" if !json => json = true,
                    _ => return Err((2, format!("unknown or duplicate check option {flag:?}"))),
                }
            }
            let json = json || symbols;
            let result = driver::evaluate::checked_input(input, &policy);
            match result {
                Ok(result) if json => println!("{}", result.to_json(symbols)),
                Ok(result) => println!("ok: {} function(s)", result.function_count()),
                Err(error) if json => {
                    println!(r#"{{"ok":false,"diagnostics":[{}]}}"#, error.to_json());
                    return Ok(1);
                }
                Err(error) => return Err((1, error.to_string())),
            }
        }
        "compile" | "component" | "wit" | "native" | "llvm" | "llvm-ir" => {
            return driver::emit::command(&args, &policy);
        }
        "ingest" => {
            let db = PathBuf::from(flag_value(&args, "--db", ".heme/codebase.db"));
            let conn = codebase::connect(&db).map_err(|e| (1, e.to_string()))?;
            let source = read_input(input).map_err(|e| (1, e))?;
            let hashes = codebase::ingest_source(&conn, &PathBuf::from(input), &source)
                .map_err(|e| (1, e.to_string()))?;
            for hash in hashes { println!("{hash}"); }
        }
        _ => {
            eprint!("{USAGE}");
            return Err((1, format!("unknown command {command:?}")));
        }
    }
    Ok(0)
}

fn run_artifact_command(
    args: &[String],
    policy: &heme::compiler::ownership::Policy,
) -> Result<u8, (u8, String)> {
    let sub = args.get(1).map(String::as_str).unwrap_or("");
    if sub != "observe" {
        use std::path::Path;
        let required: &[&str] = match sub {
            "verify" => &["--source"],
            "apply" => &["--source", "--base", "--range", "-o"],
            "rollback" => &["--expect", "-o"],
            _ => return Err((2, format!("unknown artifact subcommand {sub:?}"))),
        };
        let input = args
            .get(2)
            .filter(|v| !v.starts_with('-'))
            .ok_or_else(|| (2, format!("artifact {sub} requires an input path")))?;
        let mut options = std::collections::HashMap::new();
        for pair in args[3..].chunks(2) {
            let key = pair[0].as_str();
            if !required.contains(&key) {
                return Err((2, format!("unexpected artifact {sub} argument {key:?}")));
            }
            let value = pair
                .get(1)
                .filter(|v| !v.is_empty() && !v.starts_with('-'))
                .ok_or_else(|| (2, format!("missing value for {key}")))?;
            if options.insert(key, value.as_str()).is_some() {
                return Err((2, format!("duplicate {key}")));
            }
        }
        for &key in required {
            if !options.contains_key(key) {
                return Err((2, format!("artifact {sub} requires {key}")));
            }
        }
        let path = Path::new(input);
        let load = |source: &Path| {
            driver::project::checked(source, policy)
                .map(|file| file.module)
                .map_err(|diagnostic| diagnostic.to_string())
        };
        let digest = match sub {
            "verify" => artifact::edit::verify_with_loader(path, Path::new(options["--source"]), load),
            "apply" => artifact::edit::apply_with_loader(
                path,
                Path::new(options["--base"]),
                Path::new(options["--source"]),
                options["--range"],
                Path::new(options["-o"]),
                load,
            ),
            "rollback" => {
                artifact::edit::rollback(path, options["--expect"], Path::new(options["-o"]))
            }
            _ => unreachable!(),
        }
        .map_err(|e| (1, e))?;
        println!("{digest}");
        return Ok(0);
    }
    let mut target_path: Option<PathBuf> = None;
    let mut range_filter: Option<String> = None;
    let mut pretty = false;
    let mut i = 2usize;
    while i < args.len() {
        match args[i].as_str() {
            "--pretty" => {
                pretty = true;
                i += 1;
            }
            "--artifact" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| (2, "--artifact requires a file path".to_string()))?;
                target_path = Some(PathBuf::from(val));
                i += 2;
            }
            "--range" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| (2, "--range requires a range id".to_string()))?;
                range_filter = Some(val.clone());
                i += 2;
            }
            flag if flag.starts_with('-') => {
                return Err((2, format!("unknown artifact observe flag {flag:?}")));
            }
            positional => {
                if target_path.is_some() {
                    return Err((2, format!("unexpected extra positional argument {positional:?}")));
                }
                target_path = Some(PathBuf::from(positional));
                i += 1;
            }
        }
    }
    let path = target_path.ok_or_else(|| {
        (2, "usage: heme artifact observe <elf-path> [--range <range-id>] [--pretty]".to_string())
    })?;
    let obs = artifact::observe_elf_file(&path, range_filter.as_deref())
        .map_err(|e| (2, format!("failed to read {}: {e}", path.display())))?;
    println!("{}", obs.to_json(pretty));
    Ok(if obs.ok { 0 } else { 1 })
}

fn run_worktree_command(args: &[String]) -> Result<(), String> {
    let db = PathBuf::from(flag_value(args, "--db", ".heme/codebase.db"));
    let conn = codebase::connect(&db).map_err(|e| e.to_string())?;
    if args.len() < 2 {
        return Err("worktree requires create|list".into());
    }
    match args[1].as_str() {
        "create" => {
            let name = args.get(2).ok_or("worktree create requires a name")?;
            let parent = args
                .iter()
                .position(|a| a == "--parent")
                .and_then(|i| args.get(i + 1))
                .map(String::as_str);
            codebase::create_worktree(&conn, name, parent).map_err(|e| e.to_string())?;
            println!("created zero-copy worktree {name}");
        }
        "list" => {
            for (name, parent, created) in
                codebase::list_worktrees(&conn).map_err(|e| e.to_string())?
            {
                println!(
                    "{name}\tparent={}\tcreated={created:.0}",
                    parent.unwrap_or_else(|| "-".into())
                );
            }
        }
        other => return Err(format!("unknown worktree action {other:?}")),
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err((code, e)) => {
            let mut args = env::args_os().skip(1);
            let command = args.next();
            let command = command.as_deref().and_then(|s| s.to_str()).unwrap_or("");
            if matches!(command, "new" | "std" | "check" | "eval" | "test" | "gpu" | "pkg" | "capabilities")
                && args.any(|s| s == "--json" || (command == "check" && s == "--symbols"))
            {
                let (phase, kind, help) = match (code, command) {
                    (2, _) => ("usage", "H0000", format!("Run heme {command} --help for usage.")),
                    (_, "std") => ("load", "H0003", "Run heme std to list available modules.".into()),
                    (_, "new") => ("package", "H0300", "Choose a new project directory with a valid package name.".into()),
                    _ => ("package", "H0300", "Inspect the manifest and dependency changes before refreshing the lock.".into()),
                };
                println!("{}", serde_json::json!({"ok":false,"diagnostics":[{
                    "severity":"error","phase":phase,"code":kind,"message":e,
                    "help":help
                }]}));
            } else {
                eprintln!("heme: error: {e}");
            }
            ExitCode::from(code)
        }
    }
}
