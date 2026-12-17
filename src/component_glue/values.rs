//! Canonical ABI layout and conversion for wasm32 component exports.
//! The core compiler boxes tuples/records, stores booleans as i32 and
//! prefixes arrays with an element count. Canonical memory inlines fields,
//! aligns each one and uses a (pointer, length) descriptor for a list.
use super::{heme_core_valtype, memarg};
use crate::compiler::{CompileError, EnumDecl, Function as HemeFunction, Result, Type};
use std::collections::HashMap;
use wasm_encoder::{BlockType, Function, InstructionSink, ValType};

pub(crate) const MAX_FLAT_PARAMS: usize = 16;

struct Layout {
    kind: Kind,
    size: u32,
    align: u32,
    flat: Vec<ValType>,
}

struct Field {
    value: Layout,
    canonical: u32,
    heme: u32,
    flat: u32,
}

enum Kind {
    Scalar(ValType),
    Boolean,
    Bytes,
    List(Box<Layout>),
    Product {
        fields: Vec<Field>,
        heme_size: u32,
    },
    Variant {
        cases: Vec<Option<Layout>>,
        tag: u32,
        offset: u32,
        heme_size: u32,
    },
}

fn aligned(bytes: u32, align: u32) -> u32 {
    (bytes + align - 1) & !(align - 1)
}

fn abi_error(message: &str) -> CompileError {
    CompileError(format!("component encoder boundary type error: {message}"))
}

fn width(ty: ValType) -> u32 {
    if matches!(ty, ValType::I64 | ValType::F64) {
        8
    } else {
        4
    }
}

impl Layout {
    fn core(&self) -> ValType {
        match self.kind {
            Kind::Scalar(t) => t,
            _ => ValType::I32,
        }
    }

    fn product(values: Vec<Layout>) -> Self {
        let mut fields = Vec::with_capacity(values.len());
        let mut flat = Vec::new();
        let mut size = 0;
        let mut align = 1;
        let mut heme_size = 4;
        for value in values {
            align = align.max(value.align);
            size = aligned(size, value.align);
            let canonical = size;
            let heme = heme_size;
            let slot = flat.len() as u32;
            size += value.size;
            heme_size += width(value.core());
            flat.extend(&value.flat);
            fields.push(Field {
                value,
                canonical,
                heme,
                flat: slot,
            });
        }
        Self {
            kind: Kind::Product { fields, heme_size },
            size: aligned(size, align),
            align,
            flat,
        }
    }

    fn variant(cases: Vec<Option<Self>>) -> Self {
        let tag = if cases.len() <= 256 {
            1
        } else if cases.len() <= 65536 {
            2
        } else {
            4
        };
        let mut flat = vec![ValType::I32];
        let mut payload_align = 1;
        let mut heme_size = 4;
        let mut size = 0;
        for case in cases.iter().flatten() {
            payload_align = payload_align.max(case.align);
            size = size.max(case.size);
            heme_size = heme_size.max(4 + width(case.core()));
            for (i, t) in case.flat.iter().enumerate() {
                match flat.get_mut(i + 1) {
                    None => flat.push(*t),
                    Some(v) if v != t => {
                        *v = if width(*v) == 4 && width(*t) == 4 {
                            ValType::I32
                        } else {
                            ValType::I64
                        };
                    }
                    _ => {}
                }
            }
        }
        let align = tag.max(payload_align);
        let offset = aligned(tag, payload_align);
        Self {
            kind: Kind::Variant {
                cases,
                tag,
                offset,
                heme_size,
            },
            size: aligned(offset + size, align),
            align,
            flat,
        }
    }

    fn build(
        ty: &Type,
        enums: &HashMap<String, EnumDecl>,
        depth: usize,
        budget: &mut usize,
    ) -> Result<Self> {
        // Reject recursive values and exponentially expanding variant graphs
        // before generating code. Aliases are already expanded by the parser.
        if depth > 128 || *budget == 0 {
            return Err(abi_error("recursive or excessively large composite type"));
        }
        *budget -= 1;
        let mut child = |t: &Type| Self::build(t, enums, depth + 1, budget);
        let pair = vec![ValType::I32, ValType::I32];
        Ok(match ty {
            Type::I32 | Type::I64 | Type::F32 | Type::F64 => {
                let core = heme_core_valtype(ty);
                Self {
                    kind: Kind::Scalar(core),
                    size: width(core),
                    align: width(core),
                    flat: vec![core],
                }
            }
            Type::Bool => Self {
                kind: Kind::Boolean,
                size: 1,
                align: 1,
                flat: vec![ValType::I32],
            },
            Type::Str => Self {
                kind: Kind::Bytes,
                size: 8,
                align: 4,
                flat: pair,
            },
            Type::Slice(t) => Self {
                kind: Kind::List(Box::new(child(t)?)),
                size: 8,
                align: 4,
                flat: pair,
            },
            Type::Tuple(items) if !items.is_empty() => {
                Self::product(items.iter().map(child).collect::<Result<_>>()?)
            }
            Type::Record(fields) if !fields.is_empty() => Self::product(
                fields
                    .iter()
                    .map(|(_, t)| child(t))
                    .collect::<Result<_>>()?,
            ),
            Type::Enum(name) => {
                let declaration = enums.get(name).ok_or_else(|| abi_error("unknown enum"))?;
                Self::variant(
                    declaration
                        .variants
                        .iter()
                        .map(|v| v.payload.as_ref().map(&mut child).transpose())
                        .collect::<Result<_>>()?,
                )
            }
            _ => {
                return Err(abi_error(&format!(
                    "{} is not supported on a component boundary",
                    ty.canonical_name()
                )));
            }
        })
    }
}

pub(super) struct Plan {
    params: Layout,
    result: Option<Layout>,
}

impl Plan {
    pub(super) fn new(f: &HemeFunction, enums: &HashMap<String, EnumDecl>) -> Result<Self> {
        let mut budget = 8192;
        let params = Layout::product(
            f.params
                .iter()
                .map(|p| Layout::build(&p.typ, enums, 0, &mut budget))
                .collect::<Result<_>>()?,
        );
        let result = if f.return_type == Type::Unit {
            None
        } else {
            Some(Layout::build(&f.return_type, enums, 0, &mut budget)?)
        };
        Ok(Self { params, result })
    }

    pub(super) fn signature(&self) -> (Vec<ValType>, Vec<ValType>) {
        let params = if self.params.flat.len() > MAX_FLAT_PARAMS {
            vec![ValType::I32]
        } else {
            self.params.flat.clone()
        };
        let results = match &self.result {
            None => Vec::new(),
            Some(r) if r.flat.len() == 1 => r.flat.clone(),
            Some(_) => vec![ValType::I32],
        };
        (params, results)
    }
}

// A flat parameter is one or more consecutive locals. An indirect parameter
// is addressed relative to the supplied canonical memory pointer.
#[derive(Clone, Copy)]
enum Input {
    Flat(u32),
    Memory(u32, u32),
}

impl Input {
    fn shift(self, index: u32, bytes: u32) -> Self {
        match self {
            Self::Flat(first) => Self::Flat(first + index),
            Self::Memory(ptr, base) => Self::Memory(ptr, base + bytes),
        }
    }
}

struct Code<'a> {
    i: InstructionSink<'a>,
    flat: &'a [ValType],
    locals: Vec<ValType>,
}

impl Code<'_> {
    fn save(&mut self, ty: ValType) -> u32 {
        let index = (self.flat.len() + self.locals.len()) as u32;
        self.locals.push(ty);
        self.i.local_set(index);
        index
    }

    fn save_ptr(&mut self) -> u32 {
        self.save(ValType::I32)
    }

    fn allocate(&mut self, align: u32, size: u32) -> u32 {
        self.i
            .i32_const(0)
            .i32_const(0)
            .i32_const(align as i32)
            .i32_const(size as i32)
            .call(0);
        self.save_ptr()
    }

    fn buffer(&mut self, len: u32, align: u32, stride: u32, prefix: u32) -> u32 {
        let max = (i32::MAX as u32 - prefix) / stride;
        self.i
            .local_get(len)
            .i32_const(max as i32)
            .i32_gt_u()
            .if_(BlockType::Empty)
            .unreachable()
            .end()
            .i32_const(0)
            .i32_const(0)
            .i32_const(align as i32)
            .local_get(len)
            .i32_const(stride as i32)
            .i32_mul()
            .i32_const(prefix as i32)
            .i32_add()
            .call(0);
        self.save_ptr()
    }

    fn load(&mut self, ptr: u32, offset: u32, ty: ValType, bytes: u32) {
        self.i.local_get(ptr);
        let at = memarg(offset.into());
        match (ty, bytes) {
            (ValType::I32, 1) => self.i.i32_load8_u(at),
            (ValType::I32, 2) => self.i.i32_load16_u(at),
            (ValType::I32, _) => self.i.i32_load(at),
            (ValType::I64, _) => self.i.i64_load(at),
            (ValType::F32, _) => self.i.f32_load(at),
            (ValType::F64, _) => self.i.f64_load(at),
            _ => unreachable!(),
        };
    }

    fn store(&mut self, offset: u32, ty: ValType, bytes: u32) {
        let at = memarg(offset.into());
        match (ty, bytes) {
            (ValType::I32, 1) => self.i.i32_store8(at),
            (ValType::I32, 2) => self.i.i32_store16(at),
            (ValType::I32, _) => self.i.i32_store(at),
            (ValType::I64, _) => self.i.i64_store(at),
            (ValType::F32, _) => self.i.f32_store(at),
            (ValType::F64, _) => self.i.f64_store(at),
            _ => unreachable!(),
        };
    }

    fn read(&mut self, source: Input, ty: ValType, bytes: u32) {
        match source {
            Input::Memory(ptr, offset) => self.load(ptr, offset, ty, bytes),
            Input::Flat(index) => {
                self.i.local_get(index);
                // A variant's shared payload slot can hold values of different
                // types. Recover the selected case's bits without rounding.
                let actual = self.flat[index as usize];
                if ty == ValType::F32 && actual != ValType::F32 {
                    if actual == ValType::I64 {
                        self.i.i32_wrap_i64();
                    }
                    self.i.f32_reinterpret_i32();
                } else if actual == ValType::I64 && ty == ValType::I32 {
                    self.i.i32_wrap_i64();
                } else if actual == ValType::I64 && ty == ValType::F64 {
                    self.i.f64_reinterpret_i64();
                } else {
                    debug_assert_eq!(actual, ty);
                }
            }
        }
    }

    fn loop_start(&mut self, len: u32) -> u32 {
        self.i.i32_const(0);
        let index = self.save_ptr();
        self.i
            .block(BlockType::Empty)
            .loop_(BlockType::Empty)
            .local_get(index)
            .local_get(len)
            .i32_ge_u()
            .br_if(1);
        index
    }

    fn element(&mut self, ptr: u32, index: u32, stride: u32) -> u32 {
        self.i
            .local_get(ptr)
            .local_get(index)
            .i32_const(stride as i32)
            .i32_mul()
            .i32_add();
        self.save_ptr()
    }

    fn loop_end(&mut self, index: u32) {
        self.i
            .local_get(index)
            .i32_const(1)
            .i32_add()
            .local_set(index)
            .br(0)
            .end()
            .end();
    }

    // Push one Heme value from a canonical flat or memory representation.
    fn into_heme(&mut self, value: &Layout, src: Input) {
        match &value.kind {
            Kind::Scalar(ty) => self.read(src, *ty, value.size),
            Kind::Boolean => self.read(src, ValType::I32, 1),
            Kind::Bytes => {
                self.read(src, ValType::I32, 4);
                self.read(src.shift(1, 4), ValType::I32, 4);
                self.i.call(1);
            }
            Kind::List(item) => {
                self.read(src, ValType::I32, 4);
                let data = self.save_ptr();
                self.read(src.shift(1, 4), ValType::I32, 4);
                let len = self.save_ptr();
                let stride = width(item.core());
                let out = self.buffer(len, 4, stride, 4);
                self.i.local_get(out).local_get(len).i32_store(memarg(0));
                if matches!(item.kind, Kind::Scalar(_)) {
                    self.i
                        .local_get(out)
                        .i32_const(4)
                        .i32_add()
                        .local_get(data)
                        .local_get(len)
                        .i32_const(stride as i32)
                        .i32_mul()
                        .memory_copy(0, 0);
                } else {
                    let index = self.loop_start(len);
                    let from = self.element(data, index, item.size);
                    let to = self.element(out, index, stride);
                    self.i.local_get(to);
                    self.into_heme(item, Input::Memory(from, 0));
                    self.store(4, item.core(), stride);
                    self.loop_end(index);
                }
                self.i.local_get(out);
            }
            Kind::Product { fields, heme_size } => {
                let out = self.allocate(4, *heme_size);
                self.i
                    .local_get(out)
                    .i32_const(fields.len() as i32)
                    .i32_store(memarg(0));
                for field in fields {
                    self.i.local_get(out);
                    self.into_heme(&field.value, src.shift(field.flat, field.canonical));
                    self.store(field.heme, field.value.core(), width(field.value.core()));
                }
                self.i.local_get(out);
            }
            Kind::Variant {
                cases,
                tag,
                offset,
                heme_size,
            } => {
                self.read(src, ValType::I32, *tag);
                let which = self.save_ptr();
                let out = self.allocate(4, *heme_size);
                self.i.local_get(out).local_get(which).i32_store(memarg(0));
                for (n, case) in cases.iter().enumerate() {
                    let Some(payload) = case else { continue };
                    self.i
                        .local_get(which)
                        .i32_const(n as i32)
                        .i32_eq()
                        .if_(BlockType::Empty)
                        .local_get(out);
                    self.into_heme(payload, src.shift(1, *offset));
                    self.store(4, payload.core(), width(payload.core()));
                    self.i.end();
                }
                self.i.local_get(out);
            }
        }
    }

    fn into_canonical(&mut self, value: &Layout, src: u32, dst: u32, offset: u32) {
        match &value.kind {
            Kind::Scalar(_) | Kind::Boolean => {
                self.i.local_get(dst).local_get(src);
                self.store(offset, value.core(), value.size);
            }
            Kind::Bytes => {
                self.i
                    .local_get(dst)
                    .local_get(src)
                    .i32_const(4)
                    .i32_add()
                    .i32_store(memarg(offset.into()))
                    .local_get(dst)
                    .local_get(src)
                    .i32_load(memarg(0))
                    .i32_store(memarg((offset + 4).into()));
            }
            Kind::List(item) => {
                self.load(src, 0, ValType::I32, 4);
                let len = self.save_ptr();
                let data = self.buffer(len, item.align, item.size, 0);
                self.i
                    .local_get(dst)
                    .local_get(data)
                    .i32_store(memarg(offset.into()))
                    .local_get(dst)
                    .local_get(len)
                    .i32_store(memarg((offset + 4).into()));
                if matches!(item.kind, Kind::Scalar(_)) {
                    self.i
                        .local_get(data)
                        .local_get(src)
                        .i32_const(4)
                        .i32_add()
                        .local_get(len)
                        .i32_const(item.size as i32)
                        .i32_mul()
                        .memory_copy(0, 0);
                } else {
                    let index = self.loop_start(len);
                    let stride = width(item.core());
                    let from = self.element(src, index, stride);
                    let to = self.element(data, index, item.size);
                    self.load(from, 4, item.core(), stride);
                    let element = self.save(item.core());
                    self.into_canonical(item, element, to, 0);
                    self.loop_end(index);
                }
            }
            Kind::Product { fields, .. } => {
                for field in fields {
                    self.load(
                        src,
                        field.heme,
                        field.value.core(),
                        width(field.value.core()),
                    );
                    let inner = self.save(field.value.core());
                    self.into_canonical(&field.value, inner, dst, offset + field.canonical);
                }
            }
            Kind::Variant {
                cases,
                tag,
                offset: payload_offset,
                ..
            } => {
                self.load(src, 0, ValType::I32, 4);
                let which = self.save_ptr();
                self.i.local_get(dst).local_get(which);
                self.store(offset, ValType::I32, *tag);
                for (n, case) in cases.iter().enumerate() {
                    let Some(payload) = case else { continue };
                    self.i
                        .local_get(which)
                        .i32_const(n as i32)
                        .i32_eq()
                        .if_(BlockType::Empty);
                    self.load(src, 4, payload.core(), width(payload.core()));
                    let inner = self.save(payload.core());
                    self.into_canonical(payload, inner, dst, offset + payload_offset);
                    self.i.end();
                }
            }
        }
    }
}

impl Plan {
    pub(super) fn wrapper(&self, target: u32) -> Function {
        let (params, _) = self.signature();
        let mut bytes = Vec::new();
        let mut code = Code {
            i: InstructionSink::new(&mut bytes),
            flat: &params,
            locals: Vec::new(),
        };
        let Kind::Product { fields, .. } = &self.params.kind else {
            unreachable!()
        };
        let src = if self.params.flat.len() > MAX_FLAT_PARAMS {
            Input::Memory(0, 0)
        } else {
            Input::Flat(0)
        };
        for field in fields {
            code.into_heme(&field.value, src.shift(field.flat, field.canonical));
        }
        code.i.call(target);
        if let Some(result) = &self.result {
            if !matches!(result.kind, Kind::Scalar(_) | Kind::Boolean) {
                let object = code.save_ptr();
                let dest = code.allocate(result.align, result.size);
                code.into_canonical(result, object, dest, 0);
                if result.flat.len() == 1 {
                    code.load(dest, 0, result.flat[0], result.size);
                } else {
                    code.i.local_get(dest);
                }
            }
        }
        code.i.end();
        let mut wrapper = Function::new_with_locals_types(code.locals);
        wrapper.raw(bytes);
        wrapper
    }
}
