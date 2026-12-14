use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use heme::artifact;
use heme::codebase;
use heme::compiler::{self, compile_wasm_with_target, load_module, typecheck, WasmTarget};
use heme::component::{compile_component_with_target, generate_wit};
use heme::llvm::{compile_llvm_ir, write_llvm_executable_with_objects};
use heme::native::write_native_executable_with_manifest;

fn usage() {
    eprintln!("heme bootstrap compiler");
    eprintln!("usage:");
    eprintln!("  heme check <input.heme>");
    eprintln!("  heme compile <input.heme> [-o output.wasm] [--target wasm32|wasm64]");
    eprintln!("  heme component <input.heme> [-o output.component.wasm] [--target wasm32|wasm64]");
    eprintln!("  heme wit <input.heme> [-o output.wit]");
    eprintln!("  heme native <input.heme> [-o output]");
    eprintln!("  heme llvm <input.heme> [-o output] [--link object-or-archive]...");
    eprintln!("  heme llvm-ir <input.heme> [-o output.ll]");
    eprintln!("  heme artifact observe <elf-path> [--range <range-id>] [--pretty]");
    eprintln!("  heme ingest <input.heme> [--db .heme/codebase.db]");
    eprintln!("  heme worktree create <name> [--parent main] [--db .heme/codebase.db]");
    eprintln!("  heme worktree list [--db .heme/codebase.db]");
    eprintln!("  heme merge <base> <ours> <theirs> -o <output> [--db .heme/codebase.db]");
}

fn read_input(path: &str) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("failed to read {path}: {e}"))
}

fn parse_checked(path: &str) -> Result<compiler::ModuleAst, String> {
    let module = load_module(std::path::Path::new(path)).map_err(|e| e.to_string())?;
    typecheck(&module).map_err(|e| e.to_string())?;
    Ok(module)
}

fn output_arg(args: &[String], default: PathBuf) -> PathBuf {
    args.iter().position(|a| a == "-o")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from)
        .unwrap_or(default)
}

fn flag_value(args: &[String], flag: &str, default: &str) -> String {
    args.iter().position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
        .unwrap_or_else(|| default.to_string())
}

fn wasm_target_arg(args: &[String]) -> Result<WasmTarget, (u8, String)> {
    match flag_value(args, "--target", "wasm32").as_str() {
        "wasm32" => Ok(WasmTarget::Wasm32),
        "wasm64" => Ok(WasmTarget::Wasm64),
        other => Err((1, format!("unknown wasm target \"{other}\" (expected wasm32 or wasm64)"))),
    }
}

fn repeated_path_values(args: &[String], flag: &str) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    for (index, arg) in args.iter().enumerate() {
        if arg != flag {
            continue;
        }
        let Some(value) = args.get(index + 1) else {
            return Err(format!("{flag} requires an object or archive path"));
        };
        if value.starts_with('-') {
            return Err(format!("{flag} requires an object or archive path, got {value:?}"));
        }
        out.push(PathBuf::from(value));
    }
    Ok(out)
}


fn run() -> Result<u8, (u8, String)> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() < 2 {
        usage();
        return Err((1, "missing command or input".into()));
    }
    let command = args[0].as_str();
    if command == "artifact" {
        return run_artifact_command(&args);
    }
    if command == "worktree" || command == "merge" {
        return run_codebase_command(&args).map(|()| 0).map_err(|e| (1, e));
    }
    let input = args[1].as_str();
    match command {
        "check" => {
            let module = parse_checked(input).map_err(|e| (1, e))?;
            println!("ok: {} function(s)", module.functions.len());
        }
        "compile" => {
            let target = wasm_target_arg(&args)?;
            let module = parse_checked(input).map_err(|e| (1, e))?;
            let wasm = compile_wasm_with_target(&module, target).map_err(|e| (1, e.to_string()))?;
            let out = output_arg(&args, PathBuf::from(input).with_extension("wasm"));
            fs::write(&out, &wasm)
                .map_err(|e| (1, format!("failed to write {}: {e}", out.display())))?;
            println!("wrote {} ({} bytes)", out.display(), wasm.len());
        }
        "component" => {
            let target = wasm_target_arg(&args)?;
            let module = parse_checked(input).map_err(|e| (1, e))?;
            let component = compile_component_with_target(&module, target).map_err(|e| (1, e.to_string()))?;
            let out = output_arg(&args, PathBuf::from(input).with_extension("component.wasm"));
            fs::write(&out, &component)
                .map_err(|e| (1, format!("failed to write {}: {e}", out.display())))?;
            println!("wrote {} ({} bytes)", out.display(), component.len());
        }
        "wit" => {
            let module = parse_checked(input).map_err(|e| (1, e))?;
            let wit = generate_wit(&module).map_err(|e| (1, e.to_string()))?;
            let out = output_arg(&args, PathBuf::from(input).with_extension("wit"));
            fs::write(&out, &wit)
                .map_err(|e| (1, format!("failed to write {}: {e}", out.display())))?;
            println!("wrote {} ({} bytes)", out.display(), wit.len());
        }
        "native" => {
            let module = parse_checked(input).map_err(|e| (1, e))?;
            let out = output_arg(&args, PathBuf::from(input).with_extension(""));
            write_native_executable_with_manifest(&module, &out, Some(input))
                .map_err(|e| (1, e.to_string()))?;
            let size = fs::metadata(&out).map_err(|e| (1, e.to_string()))?.len();
            println!("wrote {} ({size} bytes)", out.display());
        }
        "llvm" => {
            let module = parse_checked(input).map_err(|e| (1, e))?;
            let out = output_arg(&args, PathBuf::from(input).with_extension(""));
            let objects = repeated_path_values(&args, "--link").map_err(|e| (1, e))?;
            write_llvm_executable_with_objects(&module, &out, &objects).map_err(|e| (1, e.to_string()))?;
            let size = fs::metadata(&out).map_err(|e| (1, e.to_string()))?.len();
            println!("wrote {} ({size} bytes)", out.display());
        }
        "llvm-ir" => {
            let module = parse_checked(input).map_err(|e| (1, e))?;
            let ir = compile_llvm_ir(&module).map_err(|e| (1, e.to_string()))?;
            let out = output_arg(&args, PathBuf::from(input).with_extension("ll"));
            fs::write(&out, &ir)
                .map_err(|e| (1, format!("failed to write {}: {e}", out.display())))?;
            println!("wrote {} ({} bytes)", out.display(), ir.len());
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
            usage();
            return Err((1, format!("unknown command {command:?}")));
        }
    }
    Ok(0)
}

fn run_artifact_command(args: &[String]) -> Result<u8, (u8, String)> {
    let sub = args.get(1).map(String::as_str).unwrap_or("");
    if sub != "observe" {
        return Err((
            2,
            format!("unsupported artifact subcommand {sub:?} (only \"observe\" is implemented)"),
        ));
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

fn run_codebase_command(args: &[String]) -> Result<(), String> {
    let db = PathBuf::from(flag_value(args, "--db", ".heme/codebase.db"));
    let conn = codebase::connect(&db).map_err(|e| e.to_string())?;
    match args[0].as_str() {
        "worktree" => {
            if args.len() < 2 { return Err("worktree requires create|list".into()); }
            match args[1].as_str() {
                "create" => {
                    let name = args.get(2).ok_or("worktree create requires a name")?;
                    let parent = args.iter().position(|a| a == "--parent").and_then(|i| args.get(i + 1)).map(String::as_str);
                    codebase::create_worktree(&conn, name, parent).map_err(|e| e.to_string())?;
                    println!("created zero-copy worktree {name}");
                }
                "list" => {
                    for (name, parent, created) in codebase::list_worktrees(&conn).map_err(|e| e.to_string())? {
                        println!("{name}\tparent={}\tcreated={created:.0}", parent.unwrap_or_else(|| "-".into()));
                    }
                }
                other => return Err(format!("unknown worktree action {other:?}")),
            }
        }
        "merge" => {
            if args.len() < 4 { return Err("merge requires base ours theirs".into()); }
            let base = read_input(&args[1])?;
            let ours = read_input(&args[2])?;
            let theirs = read_input(&args[3])?;
            let (merged, conflicts) = codebase::merge_sources(&base, &ours, &theirs).map_err(|e| e.to_string())?;
            codebase::record_merge(&conn, &base, &ours, &theirs, &merged, &conflicts).map_err(|e| e.to_string())?;
            if !conflicts.is_empty() {
                for conflict in conflicts { eprintln!("semantic conflict: {conflict}"); }
                return Err("semantic merge failed".into());
            }
            let out = output_arg(args, PathBuf::from("merged.heme"));
            fs::write(&out, merged).map_err(|e| format!("failed to write {}: {e}", out.display()))?;
            println!("wrote {}", out.display());
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err((code, e)) => {
            eprintln!("heme: error: {e}");
            ExitCode::from(code)
        }
    }
}
