use std::collections::HashMap;

use wasm_encoder::{
    BlockType, CodeSection, ConstExpr, EntityType, ExportKind, ExportSection, Function,
    FunctionSection, GlobalSection, GlobalType, ImportSection, MemArg, MemArgTarget, MemorySection,
    MemoryType, Module, TypeSection, ValType,
};

use crate::compiler::{EnumDecl, Function as HemeFunction, HostImportSpec, Result, Type};

mod values;
pub(crate) use values::MAX_FLAT_PARAMS;

pub(crate) fn boxed_value(typ: &Type) -> bool {
    !matches!(
        typ,
        Type::I32 | Type::Bool | Type::I64 | Type::F32 | Type::F64 | Type::Unit
    )
}

pub(crate) const RUNTIME_MODULE: &str = "runtime";
pub(crate) const RUNTIME_MEMORY: &str = "memory";
pub(crate) const RUNTIME_HEAP: &str = "__heme_heap";
pub(crate) const RUNTIME_REALLOC: &str = "__cabi_realloc";
pub(crate) const RUNTIME_STRING: &str = "__cabi_heme_string";

fn memarg(offset: u64) -> MemArg {
    MemArg {
        offset,
        align: 0,
        target: MemArgTarget::Memory(0),
        ordering: None,
    }
}

fn memory_type(minimum: u64) -> MemoryType {
    MemoryType {
        minimum,
        maximum: None,
        memory64: false,
        shared: false,
        page_size_log2: None,
    }
}

fn heap_global_type() -> GlobalType {
    GlobalType {
        val_type: ValType::I32,
        mutable: true,
        shared: false,
    }
}

pub(crate) fn uses_byte_list(typ: &Type) -> bool {
    matches!(typ, Type::Str)
}

pub(crate) fn boundary_type_supported(typ: &Type) -> bool {
    matches!(
        typ,
        Type::I32 | Type::I64 | Type::F32 | Type::F64 | Type::Bool | Type::Str
    )
}

fn heme_core_valtype(typ: &Type) -> ValType {
    match typ {
        Type::I64 => ValType::I64,
        Type::F32 => ValType::F32,
        Type::F64 => ValType::F64,
        Type::I32
        | Type::Bool
        | Type::Str
        | Type::Record(_)
        | Type::Tuple(_)
        | Type::Slice(_)
        | Type::Enum(_) => ValType::I32,
        _ => unreachable!("unsupported component boundary type {typ:?}"),
    }
}

pub(crate) fn canonical_flat_types(typ: &Type) -> Vec<ValType> {
    match typ {
        Type::I32 | Type::Bool => vec![ValType::I32],
        Type::I64 => vec![ValType::I64],
        Type::F32 => vec![ValType::F32],
        Type::F64 => vec![ValType::F64],
        Type::Str => vec![ValType::I32, ValType::I32],
        _ => unreachable!("unsupported component boundary type {typ:?}"),
    }
}

pub(crate) fn canonical_flat_len(typ: &Type) -> usize {
    canonical_flat_types(typ).len()
}

fn heme_result_types(result: &Type) -> Vec<ValType> {
    if *result == Type::Unit {
        Vec::new()
    } else {
        vec![heme_core_valtype(result)]
    }
}

fn heme_function_type(params: &[Type], result: &Type) -> (Vec<ValType>, Vec<ValType>) {
    (
        params.iter().map(heme_core_valtype).collect(),
        heme_result_types(result),
    )
}

pub(crate) fn canonical_import_core_type(spec: &HostImportSpec) -> (Vec<ValType>, Vec<ValType>) {
    let mut params = Vec::new();
    for param in &spec.params {
        params.extend(canonical_flat_types(&param.typ));
    }
    let results = if spec.result == Type::Unit {
        Vec::new()
    } else if uses_byte_list(&spec.result) {
        params.push(ValType::I32);
        Vec::new()
    } else {
        vec![heme_core_valtype(&spec.result)]
    };
    (params, results)
}

pub(crate) fn export_needs_wrapper(function: &HemeFunction) -> bool {
    function.params.len() > MAX_FLAT_PARAMS
        || function.params.iter().any(|p| boxed_value(&p.typ))
        || boxed_value(&function.return_type)
}

struct TypeDedup {
    section: TypeSection,
    indices: HashMap<(Vec<ValType>, Vec<ValType>), u32>,
}

impl TypeDedup {
    fn new() -> Self {
        Self {
            section: TypeSection::new(),
            indices: HashMap::new(),
        }
    }

    fn index(&mut self, params: Vec<ValType>, results: Vec<ValType>) -> u32 {
        let key = (params, results);
        if let Some(index) = self.indices.get(&key) {
            return *index;
        }
        let index = self.indices.len() as u32;
        self.section.ty().function(key.0.clone(), key.1.clone());
        self.indices.insert(key, index);
        index
    }
}

const POST_RETURN: [(&str, Option<ValType>); 5] = [
    ("__heme_post_unit", None),
    ("__heme_post_i32", Some(ValType::I32)),
    ("__heme_post_i64", Some(ValType::I64)),
    ("__heme_post_f64", Some(ValType::F64)),
    ("__heme_post_f32", Some(ValType::F32)),
];

pub(crate) fn post_return_symbol(typ: &Type) -> &'static str {
    match typ {
        Type::Unit => POST_RETURN[0].0,
        Type::I64 => POST_RETURN[2].0,
        Type::F32 => POST_RETURN[4].0,
        Type::F64 => POST_RETURN[3].0,
        Type::Tuple(ts) if ts.len() == 1 => post_return_symbol(&ts[0]),
        Type::Record(fs) if fs.len() == 1 => post_return_symbol(&fs[0].1),
        _ => POST_RETURN[1].0,
    }
}

pub(crate) fn runtime_module(heap_start: u32, initial_pages: u64) -> Vec<u8> {
    let mut types = TypeSection::new();
    types.ty().function(
        vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        vec![ValType::I32],
    );
    types
        .ty()
        .function(vec![ValType::I32, ValType::I32], vec![ValType::I32]);

    let mut functions = FunctionSection::new();
    functions.function(0);
    functions.function(1);

    let mut memories = MemorySection::new();
    memories.memory(memory_type(initial_pages));

    let mut globals = GlobalSection::new();
    globals.global(heap_global_type(), &ConstExpr::i32_const(heap_start as i32));

    let mut exports = ExportSection::new();
    exports.export(RUNTIME_MEMORY, ExportKind::Memory, 0);
    exports.export(RUNTIME_HEAP, ExportKind::Global, 0);
    exports.export(RUNTIME_REALLOC, ExportKind::Func, 0);
    exports.export(RUNTIME_STRING, ExportKind::Func, 1);
    for (j, (name, result)) in POST_RETURN.into_iter().enumerate() {
        types.ty().function(result, []);
        functions.function(2 + j as u32);
        exports.export(name, ExportKind::Func, 2 + j as u32);
    }

    let mut realloc = Function::new_with_locals_types(vec![
        ValType::I32,
        ValType::I32,
        ValType::I32,
        ValType::I32,
        ValType::I32,
        ValType::I32,
    ]);
    {
        let mut ins = realloc.instructions();
        // Trap if the requested alignment is zero or not a power of two.
        ins.local_get(2)
            .i32_eqz()
            .local_get(2)
            .local_get(2)
            .i32_const(1)
            .i32_sub()
            .i32_and()
            .i32_or()
            .if_(BlockType::Empty)
            .unreachable()
            .end();

        // ptr = heap + padding, where padding aligns heap without a
        // potentially wrapping heap + alignment - 1 computation. Trap if even
        // this small padding addition wraps the wasm32 address space.
        ins.global_get(0)
            .local_get(2)
            .i32_const(1)
            .i32_sub()
            .i32_and()
            .local_set(4)
            .local_get(2)
            .local_get(4)
            .i32_sub()
            .local_get(2)
            .i32_const(1)
            .i32_sub()
            .i32_and()
            .global_get(0)
            .i32_add()
            .local_tee(4)
            .global_get(0)
            .i32_lt_u()
            .if_(BlockType::Empty)
            .unreachable()
            .end();

        // end = ptr + new_byte_length; trap on unsigned wraparound.
        ins.local_get(4)
            .local_get(3)
            .i32_add()
            .local_set(5)
            .local_get(5)
            .local_get(4)
            .i32_lt_u()
            .if_(BlockType::Empty)
            .unreachable()
            .end();

        // Grow memory to hold end. end is nonzero because the heap starts nonzero.
        ins.local_get(5)
            .i32_const(1)
            .i32_sub()
            .i32_const(16)
            .i32_shr_u()
            .i32_const(1)
            .i32_add()
            .local_set(8)
            .memory_size(0)
            .local_set(9)
            .local_get(8)
            .local_get(9)
            .i32_gt_u()
            .if_(BlockType::Empty)
            .local_get(8)
            .local_get(9)
            .i32_sub()
            .memory_grow(0)
            .i32_const(-1)
            .i32_eq()
            .if_(BlockType::Empty)
            .unreachable()
            .end()
            .end();

        // The allocation stays live until the canonical post-return call.
        ins.local_get(5).global_set(0);

        // copy_len = min(old_byte_length, new_byte_length), interpreted unsigned.
        ins.local_get(1)
            .local_get(3)
            .local_get(1)
            .local_get(3)
            .i32_lt_u()
            .select()
            .local_set(6);

        // Copy the preserved prefix byte-by-byte.
        ins.i32_const(0)
            .local_set(7)
            .block(BlockType::Empty)
            .loop_(BlockType::Empty)
            .local_get(7)
            .local_get(6)
            .i32_ge_u()
            .br_if(1)
            .local_get(4)
            .local_get(7)
            .i32_add()
            .local_get(0)
            .local_get(7)
            .i32_add()
            .i32_load8_u(memarg(0))
            .i32_store8(memarg(0))
            .local_get(7)
            .i32_const(1)
            .i32_add()
            .local_set(7)
            .br(0)
            .end()
            .end()
            .local_get(4)
            .end();
    }

    let mut string_from_parts = Function::new_with_locals_types(vec![ValType::I32, ValType::I32]);
    {
        let mut ins = string_from_parts.instructions();
        ins.local_get(1)
            .i32_const(i32::MAX - 5)
            .i32_gt_u()
            .if_(BlockType::Empty)
            .unreachable()
            .end();
        // Allocate len + 5 bytes: a four-byte length, the bytes, and Heme's NUL terminator.
        ins.i32_const(0)
            .i32_const(0)
            .i32_const(1)
            .local_get(1)
            .i32_const(5)
            .i32_add()
            .call(0)
            .local_set(2)
            .local_get(2)
            .local_get(1)
            .i32_store(memarg(0));

        ins.i32_const(0)
            .local_set(3)
            .block(BlockType::Empty)
            .loop_(BlockType::Empty)
            .local_get(3)
            .local_get(1)
            .i32_ge_u()
            .br_if(1)
            .local_get(2)
            .local_get(3)
            .i32_add()
            .local_get(0)
            .local_get(3)
            .i32_add()
            .i32_load8_u(memarg(0))
            .i32_store8(memarg(4))
            .local_get(3)
            .i32_const(1)
            .i32_add()
            .local_set(3)
            .br(0)
            .end()
            .end();

        ins.local_get(2)
            .local_get(1)
            .i32_add()
            .i32_const(0)
            .i32_store8(memarg(4))
            .local_get(2)
            .end();
    }

    let mut code = CodeSection::new();
    code.function(&realloc);
    code.function(&string_from_parts);
    // No boxed references survive a call. Once the caller has lifted the
    // result, clear this call's arena before reuse, preserving literal data
    // and the core compiler's guarantee of zero-filled fresh allocations.
    for _ in POST_RETURN {
        let mut reset = Function::new([]);
        reset
            .instructions()
            .i32_const(heap_start as i32)
            .i32_const(0)
            .global_get(0)
            .i32_const(heap_start as i32)
            .i32_sub()
            .memory_fill(0)
            .i32_const(heap_start as i32)
            .global_set(0)
            .end();
        code.function(&reset);
    }

    let mut module = Module::new();
    module
        .section(&types)
        .section(&functions)
        .section(&memories)
        .section(&globals)
        .section(&exports)
        .section(&code);
    module.finish()
}

fn write_runtime_imports(imports: &mut ImportSection, realloc_type: u32, string_type: u32) {
    imports.import(RUNTIME_MODULE, RUNTIME_MEMORY, memory_type(1));
    imports.import(RUNTIME_MODULE, RUNTIME_HEAP, heap_global_type());
    imports.import(
        RUNTIME_MODULE,
        RUNTIME_REALLOC,
        EntityType::Function(realloc_type),
    );
    imports.import(
        RUNTIME_MODULE,
        RUNTIME_STRING,
        EntityType::Function(string_type),
    );
}

pub(crate) fn import_adapter_module(specs: &[HostImportSpec]) -> Vec<u8> {
    let mut types = TypeDedup::new();
    let realloc_type = types.index(
        vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        vec![ValType::I32],
    );
    let string_type = types.index(vec![ValType::I32, ValType::I32], vec![ValType::I32]);
    let canonical_types = specs
        .iter()
        .map(|spec| {
            let (params, results) = canonical_import_core_type(spec);
            types.index(params, results)
        })
        .collect::<Vec<_>>();
    let adapter_types = specs
        .iter()
        .map(|spec| {
            let (params, results) = heme_function_type(
                &spec
                    .params
                    .iter()
                    .map(|param| param.typ.clone())
                    .collect::<Vec<_>>(),
                &spec.result,
            );
            types.index(params, results)
        })
        .collect::<Vec<_>>();

    let mut imports = ImportSection::new();
    write_runtime_imports(&mut imports, realloc_type, string_type);
    for (spec, type_index) in specs.iter().zip(&canonical_types) {
        imports.import("canon", spec.name, EntityType::Function(*type_index));
    }

    let mut functions = FunctionSection::new();
    for type_index in &adapter_types {
        functions.function(*type_index);
    }

    let defined_base = 2 + specs.len() as u32;
    let mut exports = ExportSection::new();
    for (index, spec) in specs.iter().enumerate() {
        exports.export(spec.name, ExportKind::Func, defined_base + index as u32);
    }

    let mut code = CodeSection::new();
    for (spec_index, spec) in specs.iter().enumerate() {
        let param_count = spec.params.len() as u32;
        let result_is_bytes = uses_byte_list(&spec.result);
        let locals = if result_is_bytes {
            vec![ValType::I32]
        } else {
            Vec::new()
        };
        let mut function = Function::new_with_locals_types(locals);
        let result_ptr = param_count;
        {
            let mut ins = function.instructions();
            if result_is_bytes {
                ins.i32_const(0)
                    .i32_const(0)
                    .i32_const(4)
                    .i32_const(8)
                    .call(0)
                    .local_set(result_ptr);
            }
            for (param_index, param) in spec.params.iter().enumerate() {
                if uses_byte_list(&param.typ) {
                    ins.local_get(param_index as u32)
                        .i32_const(4)
                        .i32_add()
                        .local_get(param_index as u32)
                        .i32_load(memarg(0));
                } else {
                    ins.local_get(param_index as u32);
                }
            }
            if result_is_bytes {
                ins.local_get(result_ptr);
            }
            ins.call(2 + spec_index as u32);
            if result_is_bytes {
                ins.local_get(result_ptr)
                    .i32_load(memarg(0))
                    .local_get(result_ptr)
                    .i32_load(memarg(4))
                    .call(1);
            }
            ins.end();
        }
        code.function(&function);
    }

    let mut module = Module::new();
    module
        .section(&types.section)
        .section(&imports)
        .section(&functions)
        .section(&exports)
        .section(&code);
    module.finish()
}

pub(crate) fn export_wrapper_module(
    functions: &[HemeFunction],
    enums: &HashMap<String, EnumDecl>,
) -> Result<Vec<u8>> {
    let plans = functions
        .iter()
        .map(|f| values::Plan::new(f, enums))
        .collect::<Result<Vec<_>>>()?;
    let mut types = TypeDedup::new();
    let realloc_type = types.index(
        vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        vec![ValType::I32],
    );
    let string_type = types.index(vec![ValType::I32, ValType::I32], vec![ValType::I32]);
    let internal_types = functions
        .iter()
        .map(|function| {
            let (params, results) = heme_function_type(
                &function
                    .params
                    .iter()
                    .map(|param| param.typ.clone())
                    .collect::<Vec<_>>(),
                &function.return_type,
            );
            types.index(params, results)
        })
        .collect::<Vec<_>>();
    let wrapper_types = plans
        .iter()
        .map(|function| {
            let (params, results) = function.signature();
            types.index(params, results)
        })
        .collect::<Vec<_>>();

    let mut imports = ImportSection::new();
    write_runtime_imports(&mut imports, realloc_type, string_type);
    for (function, type_index) in functions.iter().zip(&internal_types) {
        imports.import("heme", &function.name, EntityType::Function(*type_index));
    }

    let mut function_section = FunctionSection::new();
    for type_index in &wrapper_types {
        function_section.function(*type_index);
    }

    let defined_base = 2 + functions.len() as u32;
    let mut exports = ExportSection::new();
    for (index, function) in functions.iter().enumerate() {
        exports.export(
            &function.name,
            ExportKind::Func,
            defined_base + index as u32,
        );
    }

    let mut code = CodeSection::new();
    for (index, plan) in plans.iter().enumerate() {
        code.function(&plan.wrapper(2 + index as u32));
    }

    let mut module = Module::new();
    module
        .section(&types.section)
        .section(&imports)
        .section(&function_section)
        .section(&exports)
        .section(&code);
    Ok(module.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_realloc_aligns_grows_and_copies_prefix_bytes() {
        let engine = wasmtime::Engine::default();
        let module = wasmtime::Module::new(&engine, runtime_module(20, 1)).unwrap();
        let linker = wasmtime::Linker::new(&engine);
        let mut store = wasmtime::Store::new(&engine, ());
        let instance = linker.instantiate(&mut store, &module).unwrap();
        let realloc = instance
            .get_typed_func::<(i32, i32, i32, i32), i32>(&mut store, RUNTIME_REALLOC)
            .unwrap();
        let memory = instance.get_memory(&mut store, RUNTIME_MEMORY).unwrap();

        let first = realloc.call(&mut store, (0, 0, 8, 10)).unwrap() as usize;
        assert_eq!(first % 8, 0);
        for (index, byte) in b"0123456789".iter().enumerate() {
            memory.data_mut(&mut store)[first + index] = *byte;
        }

        let second = realloc.call(&mut store, (first as i32, 10, 4, 6)).unwrap() as usize;
        assert_eq!(second % 4, 0);
        assert_ne!(first, second);
        assert_eq!(&memory.data(&store)[second..second + 6], b"012345");

        let large = realloc.call(&mut store, (0, 0, 1, 70_000)).unwrap() as usize;
        memory.data_mut(&mut store)[large + 69_999] = 0xa5;
        assert_eq!(memory.data(&store)[large + 69_999], 0xa5);

        let zero = realloc.call(&mut store, (0, 0, 16, 0)).unwrap() as usize;
        assert_eq!(zero % 16, 0);
        assert!(realloc.call(&mut store, (0, 0, 3, 1)).is_err());

        let heap = instance.get_global(&mut store, RUNTIME_HEAP).unwrap();
        heap.set(&mut store, wasmtime::Val::I32(-2)).unwrap();
        assert!(realloc.call(&mut store, (0, 0, 4, 0)).is_err());
    }
}
