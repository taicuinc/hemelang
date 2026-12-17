use super::{Scratch, emit::check_destination, evaluate::checked_input};
use heme::{
    compiler::{
        diagnostics::{CheckedFile, Diagnostic},
        ownership::Policy,
    },
    gpu,
};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
};

fn install(file: &CheckedFile, output: &Path, code: &str) -> Result<(), String> {
    check_destination(output, file, &[])?;
    let tmp = Scratch::new(output.parent().unwrap_or_else(|| Path::new(".")))?;
    let staged = tmp.0.join("artifact");
    fs::write(&staged, code).map_err(|e| format!("failed to write shader: {e}"))?;
    fs::rename(&staged, output).map_err(|e| format!("cannot install {}: {e}", output.display()))
}

fn failed(error: Diagnostic, json: bool) -> Result<u8, (u8, String)> {
    if !json {
        return Err((1, error.to_string()));
    }
    println!(r#"{{"ok":false,"diagnostics":[{}]}}"#, error.to_json());
    Ok(1)
}

pub(crate) fn command(args: &[String], mut policy: Policy) -> Result<u8, (u8, String)> {
    let mut name = None;
    let mut js = false;
    let mut json = false;
    let mut out = None;
    let mut flags = args[2..].iter();
    while let Some(flag) = flags.next() {
        let mut value = || {
            flags
                .next()
                .filter(|s| !s.is_empty() && !s.starts_with('-'))
                .ok_or_else(|| (2, format!("{flag} needs a value")))
        };
        match flag.as_str() {
            "--fn" if name.is_none() => name = Some(value()?.as_str()),
            "--js" if !js => js = true,
            "--json" if !json => json = true,
            "-o" if out.is_none() => out = Some(PathBuf::from(value()?)),
            _ => return Err((2, format!("unexpected or repeated gpu option {flag:?}"))),
        }
    }
    let name = name.ok_or((2, "gpu needs --fn NAME".to_owned()))?;
    policy.strict = true;
    let checked = match checked_input(&args[1], &policy) {
        Ok(file) => file,
        Err(error) => return failed(error, json),
    };
    let issue = |message: String| {
        let origin = checked
            .module
            .functions
            .iter()
            .position(|f| f.name == name)
            .map(|i| checked.function_origin(i));
        Diagnostic {
            file: origin.map_or_else(|| PathBuf::from(&args[1]), |(p, _)| p.into()),
            position: origin.map(|(_, pos)| pos),
            phase: "gpu",
            function: Some(name.into()),
            message,
        }
    };
    let kernel = match gpu::compile(&checked.module, name) {
        Ok(artifact) => artifact,
        Err(error) => return failed(issue(error), json),
    };
    let source = js.then(|| kernel.javascript());
    let text = source.as_deref().unwrap_or(&kernel.wgsl);
    if let Some(path) = &out
        && let Err(e) = install(&checked, path, text)
    {
        return failed(issue(e), json);
    }
    if json {
        let mut report =
            json!({"ok":true,"target":"webgpu","output":out,"kernel":kernel,"diagnostics":[]});
        if let Some(source) = source {
            report["javascript"] = source.into();
        }
        println!("{report}");
    } else if let Some(path) = out {
        println!("wrote {} ({} bytes)", path.display(), text.len());
    } else {
        print!("{text}");
    }
    Ok(0)
}
