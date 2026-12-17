//! Shared profile switches. Never silently discard a constraint on any target.
use heme::compiler::{EFFECTS, ownership::Policy};
use serde_json::json;
use std::{collections::BTreeSet, path::PathBuf};

pub(super) fn effects<'a>(
    items: impl IntoIterator<Item = &'a str>,
) -> Result<BTreeSet<String>, String> {
    let mut set = BTreeSet::new();
    for effect in items {
        if !EFFECTS.contains(&effect) || !set.insert(effect.into()) {
            return Err(format!("unknown or repeated effect {effect:?}"));
        }
    }
    Ok(set)
}

pub(crate) fn parse(args: Vec<String>) -> Result<(Vec<String>, Policy), String> {
    let mut policy = Policy::default();
    let artifact_source = args[0] == "artifact" && matches!(args[1].as_str(), "verify" | "apply");
    if !artifact_source
        && !matches!(
            args[0].as_str(),
            "check"
                | "test"
                | "eval"
                | "gpu"
                | "build"
                | "run"
                | "compile"
                | "native"
                | "llvm"
                | "llvm-ir"
                | "component"
                | "wit"
        )
    {
        return Ok((args, policy));
    }
    if args[1].is_empty() || args[1].starts_with("--") {
        return Err(format!("{} needs an input before options", args[0]));
    }
    let mut it = args.into_iter();
    let mut out: Vec<_> = it.by_ref().take(2).collect();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--locked" if !policy.locked => policy.locked = true,
            "--strict" if !policy.strict => policy.strict = true,
            "--allow" if policy.allow.is_none() => {
                let values = it
                    .next()
                    .ok_or("--allow needs a comma-separated list or pure")?;
                policy.allow = Some(if values == "pure" {
                    BTreeSet::new()
                } else {
                    effects(values.split(','))?
                });
            }
            "--strict" | "--allow" | "--locked" => return Err(format!("duplicate option {arg}")),
            _ => out.push(arg),
        }
    }
    Ok((out, policy))
}

pub(super) fn check_links(policy: &Policy, links: &[PathBuf]) -> Result<(), (u8, String)> {
    if !links.is_empty() && !policy.permits_linking() {
        return Err((
            1,
            "external objects are excluded by this compilation policy".into(),
        ));
    }
    Ok(())
}

pub(crate) fn capabilities() {
    let contract = json!({
        "schema": 1,
        "version": env!("CARGO_PKG_VERSION"),
        "host": {"os": std::env::consts::OS, "arch": std::env::consts::ARCH},
        "targets": ["wasm32", "wasm64", "linux-x86_64", "linux-x86_64-libc", "macos-arm64", "macos-x86_64"],
        "check": {"stdin": ["heme","check","-","--json","--symbols"],
                  "pure_stdin":["heme","check","-","--strict","--allow","pure","--json","--symbols"],
                  "positions": {"line_base":1,"column_base":1,"unit":"utf8-byte"},
                  "exit_codes": {"0":"ok","1":"failed","2":"usage"}},
        "effects": EFFECTS,
        "byte_count": {
            "signature":"fn str_count_byte(text: str, byte: i32, start: i32, end: i32) -> i32",
            "effects":[], "range":"[start,end)", "unit":"byte", "invalid_result":0
        },
        "buffers": {
            "type":"ByteBuffer", "opaque":true, "effect":"buffer",
            "close":"invalidates all copies in this process", "automatic_close":false,
            "signatures":heme::compiler::buffers::checked_buffer_signatures()
        },
        "limits":{"stdin_bytes":super::evaluate::STDIN_BYTES,
                  "syntax_depth":heme::compiler::SYNTAX_DEPTH,
                  "expression_height":heme::compiler::EXPRESSION_HEIGHT},
        "policy": {"strict": "--strict", "excluded_effects": ["memory", "ffi"],
                   "allow": "--allow", "no_effects": "pure", "sandbox": false},
        "standard_modules": heme::compiler::sources::STANDARD.iter().map(|(n,_)| *n).collect::<Vec<_>>(),
        "standard_search":["heme","std","--find","NAME","--json"],
        "packages": {"manifest":"heme.json", "lock":"heme.lock", "strict":true,"kind":"local"},
        "evaluation": {"host_imports":false,"target":"wasm32","memory_bytes":super::evaluate::MEMORY,
                       "fuel":super::evaluate::FUEL,"strict":true,"tests":"test_*() -> bool",
                       "max_fuel":super::evaluate::MAX_FUEL,"failures":{
                           "entry":"H0400","false":"H0401","fuel":"H0402",
                           "memory_growth":"H0403","trap":"H0404"
                       }},
        "tasks": {"forms":["let job = async { expression }; let result = await job;",
                           "await [async { expression }, async { expression }]"],
                  "workers":["macos-arm64","macos-x86_64","linux-x86_64-libc"],
                  "effects":[],"detached":false,"array_captures":"shared until await",
                  "array_result":"unique owner","array_tasks_require_strict":true},
        "gpu": {"target":"webgpu","formats":["wgsl","esm"],"index":"i32","scalars":["i32","f32"],
                "inputs":heme::gpu::MAX_INPUTS,"workgroup_size":heme::gpu::WORKGROUP_SIZE,
                "loop_budget":heme::gpu::LOOP_BUDGET,"strict":true},
        "commands": ["new","pkg","std","check","test","eval","gpu","build","run","compile","llvm","llvm-ir","native","wit","component","artifact","ingest","merge","worktree","capabilities"]
    });
    println!("{contract}");
}
