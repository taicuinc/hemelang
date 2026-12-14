use std::collections::{HashMap, HashSet};

use wasm_encoder::{
    ComponentBuilder, ComponentExportKind, ComponentTypeRef, ComponentValType, ExportKind,
    InstanceType, ModuleArg, PrimitiveValType,
};

use crate::compiler::{
    CompileError, EnumDecl, HostImportSpec, ModuleAst, Result, Type, WasmTarget,
    compile_wasm_with_target, host_imports_used,
};

const WIT_PACKAGE: &str = "heme:component@0.1.0";
const COMPONENT_IMPORT_NAMESPACE: &str = "heme:component";

fn cerr(message: impl Into<String>) -> CompileError {
    CompileError(message.into())
}

const MAX_FLAT_PARAMS: usize = 16;

const WIT_KEYWORDS: &[&str] = &[
    "use",
    "type",
    "func",
    "u8",
    "u16",
    "u32",
    "u64",
    "s8",
    "s16",
    "s32",
    "s64",
    "f32",
    "f64",
    "char",
    "resource",
    "own",
    "borrow",
    "record",
    "flags",
    "variant",
    "enum",
    "bool",
    "string",
    "option",
    "result",
    "future",
    "stream",
    "error-context",
    "list",
    "map",
    "_",
    "as",
    "from",
    "static",
    "interface",
    "tuple",
    "world",
    "import",
    "export",
    "package",
    "constructor",
    "include",
    "with",
    "async",
];

fn wit_name_key(name: &str) -> String {
    name.chars()
        .filter(|ch| *ch != '-')
        .flat_map(char::to_lowercase)
        .collect()
}

fn validate_wit_name(name: &str, what: &str) -> Result<String> {
    let normalized = wit_ident(name);
    if WIT_KEYWORDS
        .iter()
        .any(|keyword| wit_name_key(&normalized) == wit_name_key(keyword))
    {
        return Err(cerr(format!(
            "WIT boundary error: {what} {name} normalizes to WIT keyword {normalized}; keyword-colliding boundary names are not supported"
        )));
    }
    Ok(normalized)
}

pub fn wit_ident(name: &str) -> String {
    let mut out = String::new();
    let mut previous_dash = false;
    for ch in name.chars() {
        if ch == '_' || ch == '-' {
            if !out.is_empty() && !previous_dash {
                out.push('-');
                previous_dash = true;
            }
        } else if ch.is_ascii_uppercase() {
            if !out.is_empty() && !previous_dash {
                out.push('-');
            }
            out.push(ch.to_ascii_lowercase());
            previous_dash = false;
        } else if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            out.push(ch);
            previous_dash = false;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        out.push_str("x");
    }
    if out.as_bytes()[0].is_ascii_digit() {
        out.insert(0, 'x');
    }
    out
}

struct WitTypeRenderer<'a> {
    enums: &'a HashMap<String, EnumDecl>,
    definitions: Vec<String>,
    record_names: HashMap<String, String>,
    enum_names: HashMap<String, String>,
    used_type_names: Vec<String>,
    active_enums: HashSet<String>,
    next_anonymous: usize,
}

impl<'a> WitTypeRenderer<'a> {
    fn new(enums: &'a HashMap<String, EnumDecl>) -> Self {
        Self {
            enums,
            definitions: Vec::new(),
            record_names: HashMap::new(),
            enum_names: HashMap::new(),
            used_type_names: Vec::new(),
            active_enums: HashSet::new(),
            next_anonymous: 0,
        }
    }

    fn fresh_type_name(&mut self, base: &str) -> Result<String> {
        let base = validate_wit_name(base, "type name")?;
        let mut name = base.clone();
        let mut suffix = 2usize;
        while self
            .used_type_names
            .iter()
            .any(|existing| wit_name_key(existing) == wit_name_key(&name))
        {
            name = format!("{base}-{suffix}");
            suffix += 1;
        }
        self.used_type_names.push(name.clone());
        Ok(name)
    }

    fn render(&mut self, typ: &Type) -> Result<String> {
        match typ {
            Type::I32 => Ok("s32".to_string()),
            Type::I64 => Ok("s64".to_string()),
            Type::Bool => Ok("bool".to_string()),
            Type::Str => Ok("list<u8>".to_string()),
            Type::Array(elem, len) => {
                if *len > u32::MAX as usize {
                    return Err(cerr(format!(
                        "WIT boundary type error: fixed array length {len} exceeds the u32 range representable in WIT"
                    )));
                }
                let elem = self.render(elem)?;
                Ok(format!("list<{elem}, {len}>"))
            }
            Type::Slice(elem) => {
                let elem = self.render(elem)?;
                Ok(format!("list<{elem}>"))
            }
            Type::Tuple(items) => {
                let items = items
                    .iter()
                    .map(|item| self.render(item))
                    .collect::<Result<Vec<_>>>()?;
                Ok(format!("tuple<{}>", items.join(", ")))
            }
            Type::Record(fields) => self.render_record(fields),
            Type::Enum(name) => self.render_enum(name),
            Type::Ptr => Err(cerr(
                "WIT boundary type error: opaque foreign pointers cannot cross a component boundary",
            )),
            Type::MutSlice(_) => Err(cerr(
                "WIT boundary type error: mutable slices cannot cross a component boundary",
            )),
            Type::Borrow { .. } => Err(cerr(
                "WIT boundary type error: borrows cannot cross a component boundary",
            )),
            Type::Unit => Err(cerr(
                "WIT boundary type error: unit is only valid as an empty function result",
            )),
            Type::Never => Err(cerr(
                "WIT boundary type error: never cannot cross a component boundary",
            )),
        }
    }

    fn render_record(&mut self, fields: &[(String, Type)]) -> Result<String> {
        let key = Type::Record(fields.to_vec()).canonical_name();
        if let Some(name) = self.record_names.get(&key) {
            return Ok(name.clone());
        }
        self.next_anonymous += 1;
        let name = self.fresh_type_name(&format!("heme-record-{}", self.next_anonymous))?;
        let mut rendered = Vec::new();
        let mut seen_fields = HashSet::new();
        for (field_name, field_type) in fields {
            let wit_field_name = validate_wit_name(field_name, "record field")?;
            if !seen_fields.insert(wit_name_key(&wit_field_name)) {
                return Err(cerr(format!(
                    "WIT boundary type error: record fields have canonically duplicate WIT names around {wit_field_name}"
                )));
            }
            let ty = self.render(field_type)?;
            rendered.push(format!("    {wit_field_name}: {ty},"));
        }
        self.record_names.insert(key, name.clone());
        self.definitions
            .push(format!("  record {name} {{\n{}\n  }}", rendered.join("\n")));
        Ok(name)
    }

    fn render_enum(&mut self, enum_name: &str) -> Result<String> {
        if let Some(name) = self.enum_names.get(enum_name) {
            return Ok(name.clone());
        }
        let Some(declaration) = self.enums.get(enum_name) else {
            return Err(cerr(format!(
                "WIT boundary type error: unknown enum type {enum_name}"
            )));
        };
        if !self.active_enums.insert(enum_name.to_string()) {
            return Err(cerr(format!(
                "WIT boundary type error: recursive enum type {enum_name} cannot cross a component boundary"
            )));
        }
        let name = self.fresh_type_name(enum_name)?;
        let mut cases = Vec::new();
        let mut seen_cases = HashSet::new();
        for variant in &declaration.variants {
            let case_name = validate_wit_name(&variant.name, "variant case")?;
            if !seen_cases.insert(wit_name_key(&case_name)) {
                return Err(cerr(format!(
                    "WIT boundary type error: variants in enum {enum_name} have canonically duplicate WIT names around {case_name}"
                )));
            }
            if let Some(payload) = &variant.payload {
                let payload = self.render(payload)?;
                cases.push(format!("    {case_name}({payload}),"));
            } else {
                cases.push(format!("    {case_name},"));
            }
        }
        self.active_enums.remove(enum_name);
        self.enum_names.insert(enum_name.to_string(), name.clone());
        self.definitions
            .push(format!("  variant {name} {{\n{}\n  }}", cases.join("\n")));
        Ok(name)
    }
}

fn enum_map(module: &ModuleAst) -> HashMap<String, EnumDecl> {
    module
        .enums
        .iter()
        .map(|declaration| (declaration.name.clone(), declaration.clone()))
        .collect()
}

struct WitParam {
    name: String,
    typ: Type,
}

fn render_wit_function(
    renderer: &mut WitTypeRenderer<'_>,
    name: &str,
    params: &[WitParam],
    result: &Type,
) -> Result<String> {
    let mut rendered_params = Vec::new();
    let mut seen_params = HashSet::new();
    for param in params {
        let param_name = validate_wit_name(&param.name, "parameter")?;
        if !seen_params.insert(wit_name_key(&param_name)) {
            return Err(cerr(format!(
                "WIT boundary error in {name}: parameters have canonically duplicate WIT names around {param_name}"
            )));
        }
        let ty = renderer.render(&param.typ)?;
        rendered_params.push(format!("{param_name}: {ty}"));
    }
    let result_suffix = if *result == Type::Unit {
        String::new()
    } else {
        format!(" -> {}", renderer.render(result)?)
    };
    Ok(format!(
        "{}: func({}){};",
        validate_wit_name(name, "function")?,
        rendered_params.join(", "),
        result_suffix
    ))
}

fn group_host_imports(imports: Vec<HostImportSpec>) -> Vec<(&'static str, Vec<HostImportSpec>)> {
    let mut groups: Vec<(&'static str, Vec<HostImportSpec>)> = Vec::new();
    for import in imports {
        if let Some((_, specs)) = groups
            .iter_mut()
            .find(|(name, _)| *name == import.interface)
        {
            specs.push(import);
        } else {
            groups.push((import.interface, vec![import]));
        }
    }
    groups
}

/// Generate a WIT package describing both Heme's host capability interfaces and
/// the module's exported function boundary.
pub fn generate_wit(module: &ModuleAst) -> Result<String> {
    let enums = enum_map(module);
    let groups = group_host_imports(host_imports_used(module));
    let mut out = format!("package {WIT_PACKAGE};\n\n");

    for (interface, specs) in &groups {
        let mut renderer = WitTypeRenderer::new(&enums);
        let mut functions = Vec::new();
        for spec in specs {
            let params = spec
                .params
                .iter()
                .map(|param| WitParam {
                    name: param.name.to_string(),
                    typ: param.typ.clone(),
                })
                .collect::<Vec<_>>();
            functions.push(render_wit_function(
                &mut renderer,
                spec.name,
                &params,
                &spec.result,
            )?);
        }
        out.push_str(&format!("interface {interface} {{\n"));
        for definition in &renderer.definitions {
            out.push_str(definition);
            out.push_str("\n\n");
        }
        for function in functions {
            out.push_str("  ");
            out.push_str(&function);
            out.push('\n');
        }
        out.push_str("}\n\n");
    }

    let mut renderer = WitTypeRenderer::new(&enums);
    let mut exports = Vec::new();
    let mut seen_exports = HashSet::new();
    for function in &module.functions {
        let export_name = validate_wit_name(&function.name, "exported function")?;
        if !seen_exports.insert(wit_name_key(&export_name)) {
            return Err(cerr(format!(
                "WIT boundary error: exported functions have canonically duplicate WIT names around {export_name}"
            )));
        }
        let params = function
            .params
            .iter()
            .map(|param| WitParam {
                name: param.name.clone(),
                typ: param.typ.clone(),
            })
            .collect::<Vec<_>>();
        exports.push(render_wit_function(
            &mut renderer,
            &function.name,
            &params,
            &function.return_type,
        )?);
    }

    out.push_str("world heme-module {\n");
    for (interface, _) in &groups {
        out.push_str(&format!("  import {interface};\n"));
    }
    if !renderer.definitions.is_empty() {
        out.push('\n');
        for definition in &renderer.definitions {
            out.push_str(definition);
            out.push_str("\n\n");
        }
    }
    if !exports.is_empty() && renderer.definitions.is_empty() {
        out.push('\n');
    }
    for export in exports {
        out.push_str("  export ");
        out.push_str(&export);
        out.push('\n');
    }
    out.push_str("}\n");
    Ok(out)
}

fn scalar_valtype(typ: &Type) -> Option<PrimitiveValType> {
    match typ {
        Type::I32 => Some(PrimitiveValType::S32),
        Type::I64 => Some(PrimitiveValType::S64),
        Type::Bool => Some(PrimitiveValType::Bool),
        _ => None,
    }
}

fn component_scalar_type(typ: &Type) -> Result<ComponentValType> {
    if matches!(typ, Type::Ptr) {
        return Err(cerr(
            "component encoder boundary type error: opaque foreign pointers cannot cross a component boundary",
        ));
    }
    scalar_valtype(typ)
        .map(ComponentValType::Primitive)
        .ok_or_else(|| {
            cerr(format!(
                "component encoder boundary type error: {} is not yet supported; this first component slice supports i32, i64, bool, and unit results",
                typ.as_str()
            ))
        })
}

fn validate_component_function_boundary(module: &ModuleAst) -> Result<()> {
    let mut seen_exports = HashSet::new();
    for function in &module.functions {
        let export_name = validate_wit_name(&function.name, "exported function")?;
        if !seen_exports.insert(wit_name_key(&export_name)) {
            return Err(cerr(format!(
                "component encoder boundary error: exported functions have canonically duplicate WIT names around {export_name}"
            )));
        }
        if function.params.len() > MAX_FLAT_PARAMS {
            return Err(cerr(format!(
                "component encoder boundary error in {}: {} parameters exceed the canonical ABI maximum of {MAX_FLAT_PARAMS} flat scalar parameters",
                function.name,
                function.params.len()
            )));
        }
        let mut seen_params = HashSet::new();
        for param in &function.params {
            let param_name = validate_wit_name(&param.name, "parameter")?;
            if !seen_params.insert(wit_name_key(&param_name)) {
                return Err(cerr(format!(
                    "component encoder boundary error in {}: parameters have canonically duplicate WIT names around {param_name}",
                    function.name
                )));
            }
            component_scalar_type(&param.typ).map_err(|e| {
                cerr(format!(
                    "component export {} parameter {}: {}",
                    function.name, param.name, e.0
                ))
            })?;
        }
        if function.return_type != Type::Unit {
            component_scalar_type(&function.return_type).map_err(|e| {
                cerr(format!(
                    "component export {} result: {}",
                    function.name, e.0
                ))
            })?;
        }
    }
    Ok(())
}

fn validate_component_imports(imports: &[HostImportSpec]) -> Result<()> {
    for import in imports {
        if import.params.len() > MAX_FLAT_PARAMS {
            return Err(cerr(format!(
                "component capability {} is not encodable because {} parameters exceed the canonical ABI maximum of {MAX_FLAT_PARAMS} flat scalar parameters",
                import.name,
                import.params.len()
            )));
        }
        for param in &import.params {
            if scalar_valtype(&param.typ).is_none() {
                return Err(cerr(format!(
                    "component capability {} is not yet encodable because parameter {} has type {}; byte-string and composite lowering are the next component-model slice",
                    import.name,
                    param.name,
                    param.typ.as_str()
                )));
            }
        }
        if import.result != Type::Unit && scalar_valtype(&import.result).is_none() {
            return Err(cerr(format!(
                "component capability {} is not yet encodable because result type {}; byte-string and composite lifting are the next component-model slice",
                import.name,
                import.result.as_str()
            )));
        }
    }
    Ok(())
}

fn encode_function_type(
    builder: &mut ComponentBuilder,
    debug_name: Option<&str>,
    params: &[(String, Type)],
    result: &Type,
) -> Result<u32> {
    let (type_index, encoder) = builder.ty(debug_name);
    let mut function = encoder.function();
    let mut rendered_params = Vec::new();
    for (name, typ) in params {
        rendered_params.push((name.as_str(), component_scalar_type(typ)?));
    }
    function.params(rendered_params);
    if *result == Type::Unit {
        function.result(None);
    } else {
        function.result(Some(component_scalar_type(result)?));
    }
    Ok(type_index)
}

fn signature_key(params: &[(String, Type)], result: &Type) -> (Vec<(String, Type)>, Type) {
    (params.to_vec(), result.clone())
}

/// Encode a minimal WebAssembly component around a Heme core module.
///
/// This first slice is deliberately exact: exported functions and imported host
/// capabilities must have scalar canonical-ABI signatures. Those scalar
/// signatures need no memory, allocation, or copying glue, so the lifted and
/// lowered functions are fully validated component-model constructs rather than
/// metadata-only placeholders.
pub fn compile_component_with_target(module: &ModuleAst, target: WasmTarget) -> Result<Vec<u8>> {
    validate_component_function_boundary(module)?;
    let imports = host_imports_used(module);
    validate_component_imports(&imports)?;
    let core_module = compile_wasm_with_target(module, target)?;

    let mut builder = ComponentBuilder::default();
    let module_index = builder.core_module_raw(Some("heme-core"), &core_module);

    let mut env_exports = Vec::new();
    for (interface, specs) in group_host_imports(imports) {
        let mut instance_type = InstanceType::new();
        for (index, spec) in specs.iter().enumerate() {
            {
                let mut encoder = instance_type.ty().function();
                let names = spec
                    .params
                    .iter()
                    .map(|param| wit_ident(param.name))
                    .collect::<Vec<_>>();
                let params = names
                    .iter()
                    .zip(&spec.params)
                    .map(|(name, param)| {
                        (
                            name.as_str(),
                            ComponentValType::Primitive(scalar_valtype(&param.typ).unwrap()),
                        )
                    })
                    .collect::<Vec<_>>();
                encoder.params(params);
                if spec.result == Type::Unit {
                    encoder.result(None);
                } else {
                    encoder.result(Some(ComponentValType::Primitive(
                        scalar_valtype(&spec.result).unwrap(),
                    )));
                }
            }
            instance_type.export(wit_ident(spec.name), ComponentTypeRef::Func(index as u32));
        }
        let instance_type_index = builder.type_instance(Some(interface), &instance_type);
        let instance_index = builder.import(
            format!("{COMPONENT_IMPORT_NAMESPACE}/{interface}@0.1.0"),
            ComponentTypeRef::Instance(instance_type_index),
        );
        for spec in &specs {
            let component_func = builder.alias_export(
                instance_index,
                &wit_ident(spec.name),
                ComponentExportKind::Func,
            );
            let core_func = builder.lower_func(
                Some(spec.name),
                component_func,
                [] as [wasm_encoder::CanonicalOption; 0],
            );
            env_exports.push((spec.name, ExportKind::Func, core_func));
        }
    }

    let core_instance = if env_exports.is_empty() {
        builder.core_instantiate(None, module_index, [] as [(&str, ModuleArg); 0])
    } else {
        let env_instance =
            builder.core_instantiate_exports(Some("env"), env_exports.iter().copied());
        builder.core_instantiate(
            None,
            module_index,
            [("env", ModuleArg::Instance(env_instance))],
        )
    };

    let mut type_indices: HashMap<(Vec<(String, Type)>, Type), u32> = HashMap::new();
    for function in &module.functions {
        let params = function
            .params
            .iter()
            .map(|param| (wit_ident(&param.name), param.typ.clone()))
            .collect::<Vec<_>>();
        let key = signature_key(&params, &function.return_type);
        let type_index = if let Some(index) = type_indices.get(&key) {
            *index
        } else {
            let index = encode_function_type(
                &mut builder,
                Some(&function.name),
                &params,
                &function.return_type,
            )?;
            type_indices.insert(key, index);
            index
        };
        let core_func = builder.core_alias_export(
            Some(&function.name),
            core_instance,
            &function.name,
            ExportKind::Func,
        );
        let component_func = builder.lift_func(
            Some(&function.name),
            core_func,
            type_index,
            [] as [wasm_encoder::CanonicalOption; 0],
        );
        builder.export(
            wit_ident(&function.name),
            ComponentExportKind::Func,
            component_func,
            Some(ComponentTypeRef::Func(type_index)),
        );
    }

    Ok(builder.finish())
}

pub fn compile_source_component_with_target(source: &str, target: WasmTarget) -> Result<Vec<u8>> {
    let module = crate::compiler::parse(source)?;
    crate::compiler::typecheck(&module)?;
    compile_component_with_target(&module, target)
}
