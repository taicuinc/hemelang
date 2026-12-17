//! Build the searchable standard-library index from the compiler's embedded
//! sources. It is available in an empty directory and has no on-disk cache.
use heme::compiler::{diagnostics::check_source, lex, ownership::Policy, sources::STANDARD};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path};

// Find the body's opening brace from the right. A header can itself
// contain record types. Tokens exclude braces in comments and strings.
fn signature(text: &str) -> Result<&str, String> {
    let mut depth = 0;
    for token in lex(text).map_err(|e| e.to_string())?.iter().rev() {
        match token.kind.as_str() {
            "}" => depth += 1,
            "{" if depth == 1 => return Ok(text[..token.pos].trim()),
            "{" => depth -= 1,
            _ => {}
        }
    }
    Err("missing standard function body".to_owned())
}

fn describe(
    name: &str,
    source: &str,
    find: Option<&str>,
    detail: bool,
) -> Result<Option<Value>, String> {
    let path = format!("std:{name}");
    let import = format!("import \"{path}\";");
    let file = check_source(Path::new("<std>"), &import).map_err(|e| e.to_string())?;
    let policy = Policy {
        strict: true,
        ..Default::default()
    };
    let restricted = file.enforce(&policy).err().map(|e| e.message);
    let mut effects = BTreeSet::new();
    let mut symbols = Vec::new();
    let matches = |s: &str| find.is_none_or(|needle| s.to_ascii_lowercase().contains(needle));
    for (i, f) in file.module.functions.iter().enumerate() {
        effects.extend(f.effects.iter().map(String::as_str));
        let (origin, (line, column)) = file.function_origin(i);
        if origin != Path::new(&path) || !matches(&f.name) {
            continue;
        }
        if !detail {
            symbols.push(json!(&f.name));
            continue;
        }
        let parameters = f
            .params
            .iter()
            .map(|p| json!({"name":p.name,"type":p.typ.canonical_name()}))
            .collect::<Vec<_>>();
        let header = signature(&source[f.start..f.end])?;
        let mut comments: Vec<_> = source[..f.start]
            .lines()
            .rev()
            .map_while(|line| line.trim().strip_prefix('#').map(str::trim))
            .collect();
        comments.reverse();
        symbols.push(
            json!({"name":f.name,"file":path,"line":line,"column":column,"params":parameters,
            "result":f.return_type.canonical_name(),"effects":f.effects,
            "signature":header,"documentation":comments.join("\n")}),
        );
    }
    if find.is_some() && symbols.is_empty() {
        return Ok(None);
    }
    let mut value = json!({"name":name,"import":import,"strict":restricted.is_none(),
                   "restriction":restricted,"effects":effects,"functions":symbols});
    if detail {
        let aliases = file
            .module
            .aliases
            .iter()
            .filter(|a| a.public)
            .map(|a| json!({"name":a.name,"type":a.typ.canonical_name()}))
            .collect::<Vec<_>>();
        let enums = file
            .module
            .enums
            .iter()
            .map(|e| {
                let variants = e
                    .variants
                    .iter()
                    .map(|v| {
                        json!({"name":v.name,
                "payload":v.payload.as_ref().map(|t|t.canonical_name())})
                    })
                    .collect::<Vec<_>>();
                json!({"name":e.name,"variants":variants})
            })
            .collect::<Vec<_>>();
        value["types"] = json!(aliases);
        value["enums"] = json!(enums);
    }
    Ok(Some(value))
}

fn display(module: &Value, detail: bool) {
    let functions = module["functions"].as_array().unwrap();
    let strict = if module["strict"] == true {
        "strict"
    } else {
        "requires unrestricted checking"
    };
    let unit = if functions.len() == 1 {
        "function"
    } else {
        "functions"
    };
    println!(
        "{}  {} {unit}  {strict}",
        module["import"].as_str().unwrap(),
        functions.len()
    );
    if detail {
        for f in functions {
            println!("  {}", f["signature"].as_str().unwrap());
        }
    }
}

pub(crate) fn command(args: &[String]) -> Result<u8, (u8, String)> {
    let (mut find, mut name, mut source, mut json) = (None, None, false, false);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--find" if find.is_none() => {
                find = Some(
                    it.next()
                        .filter(|s| !s.is_empty() && !s.starts_with('-'))
                        .ok_or((2, "--find needs a name".into()))?
                        .to_ascii_lowercase(),
                )
            }
            "--source" if !source => source = true,
            "--json" if !json => json = true,
            module if !module.starts_with('-') && name.is_none() => {
                name = Some(module.strip_prefix("std:").unwrap_or(module))
            }
            _ => return Err((2, format!("unexpected or repeated std argument {arg:?}"))),
        }
    }
    if source && (name.is_none() || find.is_some()) {
        return Err((2, "--source needs one module without --find".into()));
    }
    if let Some(name) = name
        && !STANDARD.iter().any(|(key, _)| *key == name)
    {
        return Err((
            1,
            format!("unknown standard module {name:?}. Use heme std to list modules"),
        ));
    }
    let detail = name.is_some() || find.is_some();
    let mut entries = vec![];
    for &(key, text) in STANDARD {
        if name.is_some_and(|name| name != key) {
            continue;
        }
        if let Some(mut report) =
            describe(key, text, find.as_deref(), detail).map_err(|e| (1, e))?
        {
            if source {
                if !json {
                    print!("{text}");
                    return Ok(0);
                }
                report["source"] = text.into();
            }
            if !json {
                display(&report, detail);
            }
            entries.push(report);
        }
    }
    if json {
        println!("{}", json!({"ok":true,"modules":entries,"diagnostics":[]}));
    }
    Ok(0)
}
