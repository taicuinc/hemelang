//! Explicit previews stop before SQLite, history recording and output writes.
use heme::codebase::{connect, merge_json, merge_sources, record_merge};
use heme::compiler::CompileError;
use std::fs;
use std::path::Path;

#[derive(Default)]
struct Options<'a> {
    files: Vec<&'a str>,
    output: Option<&'a str>,
    database: Option<&'a str>,
    dry_run: bool,
    json: bool,
}

impl<'a> Options<'a> {
    fn parse(args: &'a [String]) -> Result<Self, String> {
        let mut opt = Self::default();
        let mut args = args.iter().map(String::as_str);
        while let Some(arg) = args.next() {
            match arg {
                "--" => {
                    opt.files.extend(args);
                    break;
                }
                "-o" | "--db" => {
                    let slot = if arg == "-o" {
                        &mut opt.output
                    } else {
                        &mut opt.database
                    };
                    if slot.is_some() {
                        return Err(format!("duplicate option {arg}"));
                    }
                    let value = args
                        .next()
                        .filter(|v| !v.starts_with('-') && !v.is_empty())
                        .ok_or_else(|| format!("{arg} requires a path"))?;
                    *slot = Some(value);
                }
                "--dry-run" => opt.dry_run = true,
                "--json" => opt.json = true,
                flag if flag.starts_with('-') => {
                    return Err(format!("unknown merge option {flag}"));
                }
                input => opt.files.push(input),
            }
        }
        if opt.files.len() != 3 {
            return Err("merge requires exactly three files (base, ours, theirs)".into());
        }
        if opt.dry_run && (opt.database.is_some() || opt.output.is_some()) {
            return Err("--dry-run cannot be combined with --db or -o".into());
        }
        if opt.json && !opt.dry_run {
            return Err("use --dry-run with --json to preview a merge".into());
        }
        Ok(opt)
    }
}

pub(crate) fn run(args: &[String]) -> Result<u8, (u8, String)> {
    let opt = Options::parse(args).map_err(|e| (2, e))?;
    let read = |i: usize| crate::read_input(opt.files[i]).map_err(CompileError);
    let result = (|| {
        let base = read(0)?;
        let ours = read(1)?;
        let theirs = read(2)?;
        let (merged, conflicts) = merge_sources(&base, &ours, &theirs)?;
        if !opt.dry_run {
            let conn = connect(Path::new(opt.database.unwrap_or(".heme/codebase.db")))?;
            record_merge(&conn, &base, &ours, &theirs, &merged, &conflicts)?;
        }
        Ok((merged, conflicts))
    })();
    if opt.json {
        println!("{}", merge_json(&result));
        return Ok(if result.as_ref().is_ok_and(|(_, c)| c.is_empty()) {
            0
        } else {
            1
        });
    }
    let (merged, conflicts) = result.map_err(|e| (1, e.to_string()))?;
    if !conflicts.is_empty() {
        for conflict in conflicts {
            eprintln!("semantic conflict: {conflict}");
        }
        return Err((1, "semantic merge failed".into()));
    }
    if opt.dry_run {
        print!("{merged}");
    } else {
        let out = opt.output.unwrap_or("merged.heme");
        fs::write(out, merged).map_err(|e| (1, format!("failed to write {out}: {e}")))?;
        println!("wrote {out}");
    }
    Ok(0)
}
