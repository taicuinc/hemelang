//! Generic functions are templates. Before code generation, each distinct
//! list of inferred type arguments produces one ordinary function, which the
//! type, effect and ownership checks treat like handwritten code. Backends
//! never see a type parameter and calls have no runtime indirection.
use super::{
    Block, EnumDecl, Expr, Function, ModuleAst, Result, Signature, Stmt, Type, TypeChecker,
    VariantDecl, diagnostics::stmt_id, err, peel_borrow, surface,
};
use std::collections::{HashMap, HashSet};

/// Bounds instances per program, so recursion at ever larger types ends.
const MAX_INSTANCES: usize = 4096;
const MAX_NAME: usize = 1024;
const CANNOT_INFER: &str = "cannot infer type parameter";

/// Why a generic call has no type arguments yet.
enum Uninferred {
    Conflict(String),
    Argument(super::CompileError),
}

#[derive(Clone, Debug)]
pub struct Generic {
    pub params: Vec<String>,
    pub function: Function,
}

/// `enum Name<T> { … }`. Each list of type arguments makes one ordinary enum.
#[derive(Clone, Debug)]
pub struct EnumTemplate {
    pub params: Vec<String>,
    pub decl: EnumDecl,
    /// Option and Result, which every module can use without an import.
    pub prelude: bool,
}

/// Enum instances found so far. Names are the same in every pass.
#[derive(Clone, Debug, Default)]
pub struct EnumInstances {
    /// Template index and type arguments by instance name.
    arguments: HashMap<String, (usize, Vec<Type>)>,
    /// Declarations and source names not yet moved into the module.
    fresh: Vec<EnumDecl>,
    sources: HashMap<String, String>,
}

pub(super) const PRELUDE: [&str; 2] = ["Option", "Result"];

fn prelude() -> Vec<EnumTemplate> {
    let make = |name: &str, params: &[&str], variants: &[(&str, Option<&str>)]| EnumTemplate {
        params: params.iter().map(|p| p.to_string()).collect(),
        decl: EnumDecl {
            name: name.into(),
            variants: variants
                .iter()
                .map(|(name, payload)| VariantDecl {
                    name: name.to_string(),
                    payload: payload.map(|p| Type::Enum(p.into())),
                })
                .collect(),
            start: 0,
            end: 0,
        },
        prelude: true,
    };
    vec![
        make("Option", &["T"], &[("None", None), ("Some", Some("T"))]),
        make("Result", &["T", "E"], &[("Ok", Some("T")), ("Err", Some("E"))]),
    ]
}

impl EnumInstances {
    /// Replace every application of an enum template by its instance. A type
    /// that matches no template, or is too large, stays for `validate_type`.
    pub(super) fn resolve(&mut self, typ: &mut Type, templates: &[EnumTemplate]) {
        match typ {
            Type::Array(t, _) | Type::Slice(t) | Type::MutSlice(t) | Type::Borrow { elem: t, .. } => {
                self.resolve(t, templates)
            }
            Type::Tuple(items) => items.iter_mut().for_each(|t| self.resolve(t, templates)),
            Type::Record(fields) => fields.iter_mut().for_each(|(_, t)| self.resolve(t, templates)),
            Type::Apply(name, types) => {
                types.iter_mut().for_each(|t| self.resolve(t, templates));
                if let Some(index) = templates.iter().position(|t| t.decl.name == *name)
                    && templates[index].params.len() == types.len()
                    && !types.iter().any(|t| matches!(t, Type::Borrow { .. }) || applies(t))
                    && let Some(instance) = self.instance(index, types, templates)
                {
                    *typ = Type::Enum(instance);
                }
            }
            _ => {}
        }
    }

    fn instance(&mut self, index: usize, types: &[Type], templates: &[EnumTemplate]) -> Option<String> {
        let template = &templates[index];
        let source = source_name(&template.decl.name, types);
        if source.len() > MAX_NAME {
            return None;
        }
        let name = linker_name(&source);
        if !self.arguments.contains_key(&name) {
            if self.arguments.len() == MAX_INSTANCES {
                return None;
            }
            // Record the name first, since a payload can contain the same type.
            self.arguments.insert(name.clone(), (index, types.to_vec()));
            self.sources.insert(name.clone(), source);
            let arguments = template.params.iter().cloned().zip(types.iter().cloned()).collect();
            let mut decl = template.decl.clone();
            decl.name = name.clone();
            for payload in decl.variants.iter_mut().filter_map(|v| v.payload.as_mut()) {
                substitute(payload, &arguments);
                self.resolve(payload, templates);
            }
            self.fresh.push(decl);
        }
        Some(name)
    }

    fn arguments_of(&self, typ: &Type, template: usize) -> Option<&[Type]> {
        let Type::Enum(name) = peel_borrow(typ) else { return None };
        self.arguments.get(name).filter(|(index, _)| *index == template).map(|(_, types)| types.as_slice())
    }

    fn install(&mut self, module: &mut ModuleAst) {
        module.enums.append(&mut self.fresh);
        module.instances.extend(self.sources.drain());
    }
}

fn applies(typ: &Type) -> bool {
    match typ {
        Type::Apply(..) => true,
        Type::Array(t, _) | Type::Slice(t) | Type::MutSlice(t) | Type::Borrow { elem: t, .. } => applies(t),
        Type::Tuple(items) => items.iter().any(applies),
        Type::Record(fields) => fields.iter().any(|(_, t)| applies(t)),
        _ => false,
    }
}

/// What the checker found for an enum value or match with a shortened form.
pub(super) enum Resolved {
    Construct { enum_name: String, variant: String, payload: bool },
    /// The variant of each arm and whether it keeps its binding. An arm that
    /// the guarded arms before it made unreachable is absent.
    Match { enum_name: String, arms: Vec<(String, bool)> },
}

fn expr_id(expr: &Expr) -> usize {
    std::ptr::from_ref(expr).addr()
}

type Arguments = HashMap<String, Type>;

/// Where the functions appended by an expansion came from.
#[derive(Default)]
pub(super) struct Expansion {
    /// Index of the template of each new function, in order.
    pub(super) templates: Vec<usize>,
    /// Statement identities in an instance and its template.
    pub(super) statements: Vec<(usize, usize)>,
}

pub(super) fn mentions(typ: &Type, param: &str) -> bool {
    match typ {
        Type::Enum(name) => name == param,
        Type::Array(t, _) | Type::Slice(t) | Type::MutSlice(t) | Type::Borrow { elem: t, .. } => {
            mentions(t, param)
        }
        Type::Tuple(items) | Type::Apply(_, items) => items.iter().any(|t| mentions(t, param)),
        Type::Record(fields) => fields.iter().any(|(_, t)| mentions(t, param)),
        _ => false,
    }
}

fn substitute(typ: &mut Type, arguments: &Arguments) {
    match typ {
        Type::Enum(name) => {
            if let Some(actual) = arguments.get(name) {
                *typ = actual.clone();
            }
        }
        Type::Array(t, _) | Type::Slice(t) | Type::MutSlice(t) | Type::Borrow { elem: t, .. } => {
            substitute(t, arguments)
        }
        Type::Tuple(items) | Type::Apply(_, items) => items.iter_mut().for_each(|t| substitute(t, arguments)),
        Type::Record(fields) => fields.iter_mut().for_each(|(_, t)| substitute(t, arguments)),
        _ => {}
    }
}

fn source_name(name: &str, types: &[Type]) -> String {
    let types = types.iter().map(Type::canonical_name).collect::<Vec<_>>();
    format!("{name}<{}>", types.join(", "))
}

struct Unifier<'a> {
    params: &'a [String],
    templates: &'a [EnumTemplate],
    instances: &'a EnumInstances,
}

impl Unifier<'_> {
    // Structural mismatches are left to the ordinary argument check, which
    // reports the expected and actual types.
    fn unify(&self, expected: &Type, actual: &Type, out: &mut Arguments) -> std::result::Result<(), String> {
        let actual = peel_borrow(actual);
        match (expected, actual) {
            (Type::Apply(name, items), Type::Enum(_)) => {
                let Some(index) = self.templates.iter().position(|t| t.decl.name == *name) else { return Ok(()) };
                let types = self.instances.arguments_of(actual, index).unwrap_or_default();
                items.iter().zip(types).try_for_each(|(a, b)| self.unify(a, b, out))
            }
            (Type::Enum(name), _) if self.params.contains(name) => {
                if *actual == Type::Never {
                    return Ok(());
                }
                match out.get(name) {
                    Some(known) if known != actual => Err(format!(
                        "type parameter {name} is both {} and {}",
                        known.canonical_name(),
                        actual.canonical_name()
                    )),
                    Some(_) => Ok(()),
                    None => {
                        out.insert(name.clone(), actual.clone());
                        Ok(())
                    }
                }
            }
            (Type::Borrow { elem, .. }, _) => self.unify(elem, actual, out),
            (
                Type::Array(a, _) | Type::Slice(a) | Type::MutSlice(a),
                Type::Array(b, _) | Type::Slice(b) | Type::MutSlice(b),
            ) => self.unify(a, b, out),
            (Type::Tuple(a), Type::Tuple(b)) => {
                a.iter().zip(b).try_for_each(|(a, b)| self.unify(a, b, out))
            }
            (Type::Record(a), Type::Record(b)) => a.iter().try_for_each(|(name, a)| {
                b.iter()
                    .find(|(other, _)| other == name)
                    .map_or(Ok(()), |(_, b)| self.unify(a, b, out))
            }),
            _ => Ok(()),
        }
    }

    fn infer<'t>(&self, pairs: impl Iterator<Item = (&'t Type, &'t Type)>) -> std::result::Result<Vec<Type>, String> {
        let mut found = Arguments::new();
        for (expected, actual) in pairs {
            self.unify(expected, actual, &mut found)?;
        }
        self.params
            .iter()
            .map(|name| {
                found
                    .remove(name)
                    .ok_or_else(|| format!("{CANNOT_INFER} {name}"))
            })
            .collect()
    }
}

impl Generic {
    fn arguments(&self, types: &[Type]) -> Arguments {
        self.params.iter().cloned().zip(types.iter().cloned()).collect()
    }

    pub(super) fn signature(&self, types: &[Type]) -> Signature {
        let arguments = self.arguments(types);
        let apply = |typ: &Type| {
            let mut typ = typ.clone();
            substitute(&mut typ, &arguments);
            typ
        };
        Signature {
            params: self.function.params.iter().map(|p| apply(&p.typ)).collect(),
            result: apply(&self.function.return_type),
            effects: self.function.effects.clone(),
        }
    }

    fn source_name(&self, types: &[Type]) -> String {
        source_name(&self.function.name, types)
    }

    fn instantiate(
        &self,
        types: &[Type],
        name: String,
        enums: &mut EnumInstances,
        templates: &[EnumTemplate],
    ) -> Function {
        let arguments = self.arguments(types);
        let mut f = self.function.clone();
        f.name = name;
        each_type(&mut f, &mut |typ| {
            substitute(typ, &arguments);
            enums.resolve(typ, templates);
        });
        f
    }

    pub fn declaration(&self) -> String {
        let f = &self.function;
        let params = f.params.iter()
            .map(|p| format!("{}: {}", p.name, p.typ.canonical_name()))
            .collect::<Vec<_>>().join(", ");
        format!("fn {}<{}>({params}) -> {}", f.name, self.params.join(", "), f.return_type.canonical_name())
    }
}

fn each_type(f: &mut Function, visit: &mut dyn FnMut(&mut Type)) {
    f.params.iter_mut().for_each(|p| visit(&mut p.typ));
    visit(&mut f.return_type);
    each_statement(&mut f.body, &mut |stmt| {
        if let Stmt::Let { typ: Some(typ), .. } = stmt {
            visit(typ);
        }
    }, &mut |_| {});
}

/// An injective linker-safe name. Source identifiers contain no dot.
fn linker_name(source: &str) -> String {
    let (name, types) = source.split_once('<').expect("instance name");
    let mut out = format!("{name}.");
    for byte in types[..types.len() - 1].bytes() {
        if byte.is_ascii_alphanumeric() {
            out.push(byte as char);
        } else {
            out.push_str(&format!("_{byte:02x}"));
        }
    }
    out
}

/// True for functions that only exist inside one compiled module.
pub fn is_instance(name: &str) -> bool {
    name.contains('.')
}

/// The address of a nonempty argument list identifies a call in an AST that
/// does not move. Every generic function takes at least one argument.
pub(super) fn call_id(args: &[Expr]) -> usize {
    args.as_ptr().addr()
}

pub(super) fn each_statement(block: &mut Block, stmt: &mut dyn FnMut(&mut Stmt), call: &mut dyn FnMut(&mut Expr)) {
    for item in block {
        stmt(item);
        match item {
            Stmt::Let { expr, .. } | Stmt::Assign { expr, .. } | Stmt::Return(expr)
            | Stmt::ExprStmt(expr) | Stmt::FinalExpr(expr) => each_expr(expr, stmt, call),
            Stmt::IndexAssign { array, index, expr } => {
                each_expr(array, stmt, call);
                each_expr(index, stmt, call);
                each_expr(expr, stmt, call);
            }
            Stmt::While { cond, body } => {
                each_expr(cond, stmt, call);
                each_statement(body, stmt, call);
            }
            Stmt::Break | Stmt::Continue => {}
        }
    }
}

fn each_expr(expr: &mut Expr, stmt: &mut dyn FnMut(&mut Stmt), call: &mut dyn FnMut(&mut Expr)) {
    call(expr);
    match expr {
        Expr::Unary(_, x) | Expr::TupleIndex(x, _) | Expr::Field(x, _)
        | Expr::Borrow { target: x, .. } => each_expr(x, stmt, call),
        Expr::Binary(_, a, b) | Expr::Index(a, b) => {
            each_expr(a, stmt, call);
            each_expr(b, stmt, call);
        }
        Expr::Call(_, items) | Expr::ArrayLit(items) => {
            items.iter_mut().for_each(|x| each_expr(x, stmt, call))
        }
        Expr::RecordLit(fields) => fields.iter_mut().for_each(|(_, x)| each_expr(x, stmt, call)),
        Expr::EnumConstruct { payload, .. } => {
            if let Some(x) = payload {
                each_expr(x, stmt, call);
            }
        }
        Expr::If(cond, yes, no) => {
            each_expr(cond, stmt, call);
            each_statement(yes, stmt, call);
            each_statement(no, stmt, call);
        }
        Expr::Match(x, arms) => {
            each_expr(x, stmt, call);
            arms.iter_mut().for_each(|arm| each_statement(&mut arm.body, stmt, call));
        }
        Expr::ParMap { start, end, body, .. } => {
            each_expr(start, stmt, call);
            each_expr(end, stmt, call);
            each_statement(body, stmt, call);
        }
        Expr::IntLit(_) | Expr::I64Lit(_) | Expr::F32Lit(_) | Expr::F64Lit(_)
        | Expr::BoolLit(_) | Expr::StringLit(_) | Expr::Var(_) => {}
    }
}

pub(super) fn statement_ids(block: &mut Block) -> Vec<usize> {
    let mut out = Vec::new();
    each_statement(block, &mut |stmt| out.push(stmt_id(stmt)), &mut |_| {});
    out
}

/// Instantiate every generic type and reachable generic call, and spell out
/// shortened enum values and patterns. An error leaves the remaining work in
/// place, and the following type check reports it at its source position.
pub(super) fn expand(module: &mut ModuleAst) -> Expansion {
    let mut done = Expansion::default();
    for template in prelude() {
        let name = &template.decl.name;
        if !module.enums.iter().any(|e| e.name == *name)
            && !module.enum_templates.iter().any(|t| t.decl.name == *name)
        {
            module.enum_templates.push(template);
        }
    }
    let templates = module.enum_templates.clone();
    let mut enums = std::mem::take(&mut module.enum_instances);
    for alias in &mut module.aliases {
        enums.resolve(&mut alias.typ, &templates);
    }
    for payload in module.enums.iter_mut().flat_map(|e| &mut e.variants).filter_map(|v| v.payload.as_mut()) {
        enums.resolve(payload, &templates);
    }
    for f in &mut module.functions {
        each_type(f, &mut |typ| enums.resolve(typ, &templates));
    }
    enums.install(module);
    module.enum_instances = enums;

    let names = module.generics.iter().map(|g| g.function.name.clone()).collect::<HashSet<_>>();
    let open_name = |name: &str| {
        name.is_empty() || name == surface::TRY || templates.iter().any(|t| t.decl.name == name)
    };
    let mut first = 0;
    // Each pass checks only the functions that the previous pass added.
    while first < module.functions.len() {
        let end = module.functions.len();
        let open = module.functions[first..end]
            .iter_mut()
            .map(|f| {
                let mut open = false;
                each_statement(&mut f.body, &mut |_| {}, &mut |expr| {
                    open |= match expr {
                        Expr::Call(name, _) => names.contains(name),
                        Expr::EnumConstruct { enum_name, .. } => open_name(enum_name),
                        Expr::Match(_, arms) => arms.iter().any(|arm| {
                            open_name(&arm.enum_name) || arm.variant == surface::WILDCARD && arm.binding.is_some()
                        }),
                        _ => false,
                    }
                });
                open
            })
            .collect::<Vec<_>>();
        if !open.contains(&true) {
            return done;
        }
        let Ok(checker) = TypeChecker::new(module) else { return done };
        for (f, _) in module.functions[first..end].iter().zip(&open).filter(|(_, open)| **open) {
            if checker.check_function(f).is_err() {
                return done;
            }
        }
        let calls = checker.generic_calls.take();
        let resolved = checker.resolved.take();
        let mut enums = checker.instances.take();
        let mut targets = HashMap::new();
        let mut added = Vec::new();
        for f in &mut module.functions[first..end] {
            each_statement(&mut f.body, &mut |_| {}, &mut |expr| {
                match resolved.get(&expr_id(expr)) {
                    Some(Resolved::Construct { enum_name, variant, payload }) => {
                        if let Expr::EnumConstruct { enum_name: n, variant: v, payload: p } = expr {
                            (*n, *v) = (enum_name.clone(), variant.clone());
                            if !payload {
                                *p = None;
                            }
                        }
                    }
                    Some(Resolved::Match { enum_name, arms: found }) => {
                        if let Expr::Match(_, arms) = expr {
                            arms.truncate(found.len());
                            for (arm, (variant, binds)) in arms.iter_mut().zip(found) {
                                arm.enum_name = enum_name.clone();
                                arm.variant = variant.clone();
                                if !binds {
                                    arm.binding = None;
                                }
                            }
                        }
                    }
                    None => {}
                }
                let Expr::Call(name, args) = expr else { return };
                let Some((template, types)) = calls.get(&call_id(args)) else { return };
                let generic = &module.generics[*template];
                let source = generic.source_name(types);
                if source.len() > MAX_NAME {
                    return;
                }
                let target = targets.entry(source.clone()).or_insert_with(|| linker_name(&source)).clone();
                if !module.instances.contains_key(&target) {
                    if module.instances.len() >= MAX_INSTANCES {
                        return;
                    }
                    let instance = generic.instantiate(types, target.clone(), &mut enums, &templates);
                    module.instances.insert(target.clone(), source);
                    added.push((*template, instance));
                }
                *name = target;
            });
        }
        enums.install(module);
        module.enum_instances = enums;
        first = end;
        for (template, mut instance) in added {
            let copies = statement_ids(&mut instance.body);
            // Visiting needs mutable access, but this pass changes nothing.
            let originals = statement_ids(&mut module.generics[template].function.body);
            done.statements.extend(copies.into_iter().zip(originals));
            done.templates.push(template);
            module.functions.push(instance);
        }
    }
    done
}

impl TypeChecker<'_> {
    /// Resolve the signature of a call to a template from its arguments.
    pub(super) fn generic_signature(
        &self,
        name: &str,
        args: &[Expr],
        f: &Function,
        expected: Option<&Type>,
        infer: impl FnMut(usize, Option<&Type>) -> Result<Type>,
    ) -> Result<Option<Signature>> {
        let Some(index) = self.module.generics.iter().position(|g| g.function.name == name) else {
            return Ok(None);
        };
        let generic = &self.module.generics[index];
        if args.len() != generic.function.params.len() {
            return err(format!(
                "type error in {}: {name} expects {} args, got {}",
                f.name, generic.function.params.len(), args.len()
            ));
        }
        let id = call_id(args);
        // Argument inference and the following argument check both visit
        // nested calls. Remember results to keep that work polynomial.
        let templates = &self.module.enum_templates;
        let signature = |types: &[Type]| {
            let mut signature = generic.signature(types);
            let mut instances = self.instances.borrow_mut();
            for typ in signature.params.iter_mut().chain([&mut signature.result]) {
                instances.resolve(typ, templates);
            }
            signature
        };
        if let Some((_, types)) = self.generic_calls.borrow().get(&id) {
            return Ok(Some(signature(types)));
        }
        let types = self.infer_call(generic, args.len(), expected, infer).map_err(|e| match e {
            Uninferred::Conflict(problem) => super::CompileError(format!(
                "type error in {}: call to {} {problem}", f.name, generic.declaration()
            )),
            Uninferred::Argument(e) => e,
        })?;
        let result = signature(&types);
        self.generic_calls.borrow_mut().insert(id, (index, types));
        Ok(Some(result))
    }

    /// Infer type arguments from the call arguments. One that has no type of
    /// its own, such as None, waits for what the others and then the expected
    /// result say about it.
    fn infer_call(
        &self,
        generic: &Generic,
        count: usize,
        expected: Option<&Type>,
        mut infer: impl FnMut(usize, Option<&Type>) -> Result<Type>,
    ) -> std::result::Result<Vec<Type>, Uninferred> {
        let templates = &self.module.enum_templates;
        let mut found = Arguments::new();
        let mut waiting = (0..count).collect::<Vec<_>>();
        let mut result = expected;
        loop {
            let before = waiting.len();
            let mut failure = None;
            for index in std::mem::take(&mut waiting) {
                let param = &generic.function.params[index].typ;
                let known = generic.params.iter().all(|name| found.contains_key(name) || !mentions(param, name));
                let wanted = known.then(|| {
                    let mut typ = param.clone();
                    substitute(&mut typ, &found);
                    self.instances.borrow_mut().resolve(&mut typ, templates);
                    typ
                });
                match infer(index, wanted.as_ref()) {
                    Ok(actual) => {
                        let instances = self.instances.borrow();
                        Unifier { params: &generic.params, templates, instances: &instances }
                            .unify(param, &actual, &mut found)
                            .map_err(Uninferred::Conflict)?;
                    }
                    // Retries are bounded, since nested calls multiply them.
                    Err(e) if e.0.contains(CANNOT_INFER) && self.retries.get() < MAX_INSTANCES => {
                        self.retries.set(self.retries.get() + 1);
                        failure.get_or_insert(e);
                        waiting.push(index);
                    }
                    Err(e) => return Err(Uninferred::Argument(e)),
                }
            }
            let Some(failure) = failure else { break };
            if waiting.len() == before {
                let Some(expected) = result.take() else { return Err(Uninferred::Argument(failure)) };
                let instances = self.instances.borrow();
                let mut hints = Arguments::new();
                let unifier = Unifier { params: &generic.params, templates, instances: &instances };
                if unifier.unify(&generic.function.return_type, expected, &mut hints).is_ok() {
                    hints.into_iter().for_each(|(name, typ)| { found.entry(name).or_insert(typ); });
                }
            }
        }
        generic
            .params
            .iter()
            .map(|name| found.remove(name).ok_or_else(|| Uninferred::Conflict(format!("{CANNOT_INFER} {name}"))))
            .collect()
    }

    pub(super) fn has_enum_instances(&self) -> bool {
        !self.instances.borrow().arguments.is_empty()
    }

    pub(super) fn enum_decl(&self, name: &str) -> Option<std::rc::Rc<EnumDecl>> {
        if let Some(decl) = self.declarations.borrow().get(name) {
            return Some(decl.clone());
        }
        let decl = self
            .enums
            .get(name)
            .cloned()
            .or_else(|| self.instances.borrow().fresh.iter().find(|e| e.name == name).cloned())?;
        let decl = std::rc::Rc::new(decl);
        self.declarations.borrow_mut().insert(name.into(), decl.clone());
        Some(decl)
    }

    pub(super) fn all_enums(&self) -> HashMap<String, EnumDecl> {
        let mut out = self.enums.clone();
        out.extend(self.instances.borrow().fresh.iter().map(|e| (e.name.clone(), e.clone())));
        out
    }

    /// The name an enum has in source, without type arguments.
    pub(super) fn template_name(&self, instance: &str) -> Option<&str> {
        let instances = self.instances.borrow();
        let (index, _) = instances.arguments.get(instance)?;
        Some(&self.module.enum_templates[*index].decl.name)
    }

    /// The type of `Name::Variant` for a generic enum, from the expected type
    /// or else from the payload. The payload type is returned if it was
    /// checked here.
    pub(super) fn generic_construct(
        &self,
        name: &str,
        variant: &str,
        expected: Option<&Type>,
        f: &Function,
        payload: impl FnOnce() -> Result<Option<Type>>,
    ) -> Result<Option<(String, Option<Type>)>> {
        let templates = &self.module.enum_templates;
        let Some(index) = templates.iter().position(|t| t.decl.name == name) else { return Ok(None) };
        if let Some(Type::Enum(instance)) = expected.map(peel_borrow)
            && self.instances.borrow().arguments_of(&Type::Enum(instance.clone()), index).is_some()
        {
            return Ok(Some((instance.clone(), None)));
        }
        let template = &templates[index];
        let Some(declared) = template.decl.variants.iter().find(|v| v.name == variant) else {
            return err(format!("type error in {}: enum {name} has no variant {variant}", f.name));
        };
        let actual = payload()?;
        let instances = self.instances.borrow();
        let unifier = Unifier { params: &template.params, templates, instances: &instances };
        let found = unifier.infer(declared.payload.iter().zip(&actual));
        drop(instances);
        let types = found.map_err(|problem| super::CompileError(format!(
            "type error in {}: {problem} of {name}::{variant}. Give the value a type, for example let value: {name}<{}> = …",
            f.name, vec!["i32"; template.params.len()].join(", ")
        )))?;
        let mut typ = Type::Apply(name.into(), types);
        self.instances.borrow_mut().resolve(&mut typ, templates);
        match typ {
            Type::Enum(instance) => Ok(Some((instance, actual))),
            other => err(format!("type error in {}: the type {} is too large", f.name, short(other.canonical_name()))),
        }
    }

    pub(super) fn resolve_enum(&self, expr: &Expr, found: Resolved) {
        self.resolved.borrow_mut().insert(expr_id(expr), found);
    }

    pub(super) fn readable(&self, message: super::CompileError) -> super::CompileError {
        super::CompileError(replace_names(&self.instances.borrow().sources, message.0))
    }

    /// Expansion rewrites every call it completes.
    pub(super) fn check_expanded(&self) -> Result<()> {
        if let Some((index, types)) = self.generic_calls.borrow().values().min_by_key(|(index, _)| *index) {
            let generic = &self.module.generics[*index];
            let name = short(generic.source_name(types));
            return err(format!(
                "type error: too many generic instances, including {name}. Check for a generic function that calls itself with a larger type"
            ));
        }
        Ok(())
    }

    pub(super) fn check_templates(module: &ModuleAst, functions: &HashMap<String, Signature>, enums: &HashMap<String, EnumDecl>) -> Result<()> {
        let mut names = HashSet::new();
        for EnumTemplate { params, decl, prelude } in &module.enum_templates {
            let name = &decl.name;
            if !names.insert(name) || enums.contains_key(name) || name == super::buffers::TYPE {
                return err(format!("type error: duplicate or reserved enum {name}"));
            }
            let mut variants = HashSet::new();
            if decl.variants.is_empty() || !decl.variants.iter().all(|v| variants.insert(&v.name)) {
                return err(format!("type error: enum {name} needs at least one variant, each with its own name"));
            }
            if !prelude && let Some(param) = params.iter().find(|p| enums.contains_key(*p)) {
                return err(format!("type error in {name}: type parameter {param} conflicts with an enum"));
            }
        }
        names.clear();
        for generic in &module.generics {
            let name = &generic.function.name;
            if !names.insert(name) || functions.contains_key(name) || super::is_intrinsic_function_name(name) {
                return err(format!("type error: duplicate or reserved generic function name {name}"));
            }
            if let Some(param) = generic.params.iter().find(|p| enums.contains_key(*p)) {
                return err(format!("type error in {name}: type parameter {param} conflicts with an enum"));
            }
            if let Some(effect) = generic.function.effects.iter().find(|e| !super::EFFECTS.contains(&e.as_str())) {
                return err(format!("type error in {name}: unknown effect {effect}"));
            }
        }
        Ok(())
    }
}

pub(super) fn short(name: String) -> String {
    if name.len() <= 80 {
        return name;
    }
    format!("{} at a very large type", name.split('<').next().unwrap_or_default())
}

/// Replace generated names in a message with source notation.
pub(super) fn readable(module: &ModuleAst, message: String) -> String {
    replace_names(&module.instances, message)
}

fn replace_names(instances: &HashMap<String, String>, mut message: String) -> String {
    if message.contains('.') {
        let mut names = instances.iter().collect::<Vec<_>>();
        // One name can be a prefix of another. A longer name can also expand
        // to source that contains a shorter one.
        names.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
        for (name, source) in names {
            message = message.replace(name.as_str(), source);
        }
    }
    message
}
