//! Checked byte storage. The frontend exposes only an opaque named type and
//! effect-checked functions. After checking user code, link just the required
//! Heme implementations. In particular, the raw handle constructor and the
//! backing memory never enter the source program's name resolution.
use super::*;
use std::{borrow::Cow, sync::OnceLock};

pub(super) const TYPE: &str = "ByteBuffer";

fn runtime() -> &'static ModuleAst {
    static LIB: OnceLock<ModuleAst> = OnceLock::new();
    LIB.get_or_init(|| {
        let ast = parse(include_str!("../runtime/buffer.heme")).expect("parse buffer runtime");
        TypeChecker::new_inner(&ast, &mut None, true)
            .and_then(|checker| checker.check())
            .expect("check buffer runtime");
        ast
    })
}

pub(super) fn intrinsic(name: &str) -> bool {
    name.starts_with("buf_") && runtime().functions.iter().any(|f| f.name == name)
}

fn public_effects(f: &Function) -> Vec<String> {
    f.effects
        .iter()
        .map(|e| {
            if e == "memory" {
                "buffer".into()
            } else {
                e.clone()
            }
        })
        .collect()
}

/// Public Heme declarations for agent discovery, from the same checked
/// definitions and effect translation as the type checker.
pub fn checked_buffer_signatures() -> Vec<String> {
    runtime()
        .functions
        .iter()
        .map(|f| {
            let params = f
                .params
                .iter()
                .map(|p| format!("{}: {}", p.name, p.typ.canonical_name()))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "fn {}({}) -> {} with {}",
                f.name,
                params,
                f.return_type.canonical_name(),
                public_effects(f).join(", ")
            )
        })
        .collect()
}

pub(super) fn register(functions: &mut HashMap<String, Signature>) {
    for f in &runtime().functions {
        // No public operation may take or return a pointer, mutable view,
        // or implementation record. Keep this allowlist deliberately small.
        let public = |t: &Type| {
            matches!(
                t,
                Type::I32 | Type::I64 | Type::Bool | Type::Str | Type::Unit
            ) || matches!(t, Type::Enum(n) if n == TYPE)
        };
        assert!(f.name.starts_with("buf_") && f.params.iter().all(|p| public(&p.typ)));
        assert!(public(&f.return_type) && f.effects.iter().any(|e| e == "memory"));
        let signature = Signature {
            params: f.params.iter().map(|p| p.typ.clone()).collect(),
            result: f.return_type.clone(),
            effects: public_effects(f),
        };
        assert!(functions.insert(f.name.clone(), signature).is_none());
    }
}

// Numeric conversions normally allow user shadowing. A checked buffer
// operation must never dispatch a length conversion to caller code.
pub(super) fn check_names(module: &ModuleAst) -> Result<()> {
    for f in &module.functions {
        if matches!(
            f.name.as_str(),
            "i64" | "i32" | "array" | "len" | "substring"
        ) && runtime()
            .functions
            .iter()
            .any(|g| module_uses_function(module, &g.name))
        {
            return err(format!(
                "type error: cannot shadow {} when using checked buffers",
                f.name
            ));
        }
    }
    Ok(())
}

pub(crate) fn link(module: &ModuleAst) -> Cow<'_, ModuleAst> {
    if module.enums.iter().any(|e| e.name == TYPE) {
        return Cow::Borrowed(module);
    }
    let mut roots = HashSet::new();
    for f in &module.functions {
        visit_block_exprs(&f.body, &mut |expr| {
            if let Expr::Call(name, _) = expr
                && intrinsic(name)
            {
                roots.insert(name.clone());
            }
        });
    }
    if roots.is_empty() {
        return Cow::Borrowed(module);
    }
    let helpers = reachable_from(runtime(), &roots.into_iter().collect::<Vec<_>>());
    let mut linked = module.clone();
    linked.enums.extend(helpers.enums);
    linked.functions.extend(helpers.functions);
    Cow::Owned(linked)
}
