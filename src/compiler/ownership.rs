//! Optional affine checking for the bootstrap frontend. Type checking first
//! establishes the type and active loans at every use. This pass then accounts
//! for ownership transfers, including on conditional paths and loop back edges.
//! It does not change layouts or insert a runtime reference count.
use super::{
    Block, BorrowPlace, EnumDecl, Expr, FOR_ITEMS, ModuleAst, PathElem, Signature, Stmt, Type,
    TypeChecker, collect_free_vars_block, diagnostics::stmt_id, peel_borrow, tasks,
    type_contains_mutable_memory,
};
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Policy {
    pub strict: bool,
    pub locked: bool,
    /// None leaves the declared effects unrestricted. Some(empty) requires purity.
    pub allow: Option<BTreeSet<String>>,
}

#[derive(Debug)]
pub struct Issue {
    pub phase: &'static str,
    pub function: Option<usize>,
    pub statement: Option<usize>,
    pub message: String,
}

impl Policy {
    pub fn active(&self) -> bool {
        self.strict || self.locked || self.allow.is_some()
    }

    pub fn permits_linking(&self) -> bool {
        !self.strict
            && self
                .allow
                .as_ref()
                .is_none_or(|allowed| allowed.contains("ffi"))
    }

    /// Validate a module which has already passed the ordinary type checker.
    pub fn check(&self, module: &ModuleAst) -> Result<(), Issue> {
        if !self.active() {
            return Ok(());
        }
        let deny = |function, message| Issue {
            phase: "policy",
            function,
            statement: None,
            message,
        };
        if !self.permits_linking() && !module.foreigns.is_empty() {
            return Err(deny(
                None,
                "foreign declarations require an unrestricted FFI boundary".into(),
            ));
        }
        for (i, f) in module.functions.iter().enumerate() {
            for effect in &f.effects {
                if self.strict && matches!(effect.as_str(), "ffi" | "memory") {
                    return Err(deny(
                        Some(i),
                        format!("strict checking excludes the {effect} effect in {}", f.name),
                    ));
                }
                if self.allow.as_ref().is_some_and(|set| !set.contains(effect)) {
                    return Err(deny(
                        Some(i),
                        format!("effect {effect} is outside the allowed set in {}", f.name),
                    ));
                }
            }
        }
        if !self.strict {
            return Ok(());
        }
        let mut checker = TypeChecker::new(module).map_err(|e| deny(None, e.0))?;
        let shapes = Shapes(&checker.enums);
        for ty in module.aliases.iter().map(|a| &a.typ).chain(
            module
                .enums
                .iter()
                .flat_map(|e| &e.variants)
                .filter_map(|v| v.payload.as_ref()),
        ) {
            if let Some(message) = shapes.invalid(ty) {
                return Err(deny(None, message.into()));
            }
        }
        for (i, f) in module.functions.iter().enumerate() {
            let mut flow = Flow::default();
            flow.scopes.push(HashMap::new());
            for p in &f.params {
                flow.bind(&p.name, shapes.affine(&p.typ));
            }
            for ty in f.params.iter().map(|p| &p.typ).chain([&f.return_type]) {
                if let Some(message) = shapes.invalid(ty) {
                    return Err(deny(Some(i), message.into()));
                }
            }
            checker.uses = Some(Default::default());
            checker.check_function(f).map_err(|e| deny(Some(i), e.0))?;
            let uses = checker.uses.take().unwrap().into_inner();
            let mut pass = Pass {
                shapes,
                signatures: &checker.functions,
                uses: &uses,
                function: i,
                statement: None,
                loops: Vec::new(),
            };
            pass.block(&mut flow, &f.body)?;
        }
        Ok(())
    }
}

pub(super) fn advice(message: &str) -> (&'static str, &'static str) {
    match message.split_whitespace().next() {
        Some("moved") => (
            "H0210",
            "Use the new owner, explicitly reinitialize the old binding, or pass a borrow instead.",
        ),
        Some("borrowed") => (
            "H0211",
            "Keep the owner alive until the loan ends. Use a smaller lexical scope.",
        ),
        Some("loop") => (
            "H0212",
            "Borrow the outer value or create a fresh owner inside each iteration.",
        ),
        Some("repeat") => (
            "H0213",
            "Create independent elements with par_map or an array literal.",
        ),
        Some("escape") => (
            "H0214",
            "Return a scalar or a newly allocated value without a view into borrowed storage.",
        ),
        _ => (
            "H0215",
            "Use a shared view for reading or an exclusive loan for mutation.",
        ),
    }
}

// Expression addresses are transient keys while the original AST is live.
// No pointer is dereferenced or stored in an emitted artifact.
type Projection = Vec<PathElem>;

struct Access {
    typ: Type,
    place: Option<(BorrowPlace, bool)>,
}

#[derive(Default)]
pub(super) struct Uses(HashMap<usize, Access>);

impl Uses {
    pub(super) fn record(&mut self, expr: &Expr, typ: &Type, place: Option<(BorrowPlace, bool)>) {
        self.0.insert(
            std::ptr::from_ref(expr).addr(),
            Access {
                typ: typ.clone(),
                place,
            },
        );
    }

    fn get(&self, expr: &Expr) -> &Access {
        &self.0[&std::ptr::from_ref(expr).addr()]
    }

    fn projection(&self, expr: &Expr) -> Projection {
        self.get(expr)
            .place
            .as_ref()
            .map_or_else(Vec::new, |(p, _)| p.path.clone())
    }
}

#[derive(Clone, Copy)]
struct Shapes<'a>(&'a HashMap<String, EnumDecl>);

impl Shapes<'_> {
    fn affine(self, typ: &Type) -> bool {
        type_contains_mutable_memory(typ, self.0, &mut HashSet::new())
    }

    fn contains(
        self,
        typ: &Type,
        predicate: &impl Fn(&Type) -> bool,
        seen: &mut HashSet<String>,
    ) -> bool {
        if predicate(typ) {
            return true;
        }
        let mut child = |t: &Type| self.contains(t, predicate, seen);
        match typ {
            Type::MutSlice(t)
            | Type::Array(t, _)
            | Type::Slice(t)
            | Type::Borrow { elem: t, .. } => child(t),
            Type::Tuple(items) => items.iter().any(child),
            Type::Record(fields) => fields.iter().any(|(_, t)| child(t)),
            Type::Enum(name) if seen.insert(name.clone()) => self.0.get(name).is_some_and(|e| {
                e.variants
                    .iter()
                    .filter_map(|v| v.payload.as_ref())
                    .any(|t| self.contains(t, predicate, seen))
            }),
            _ => false,
        }
    }

    fn has_view(self, typ: &Type) -> bool {
        self.contains(typ, &|t| matches!(t, Type::Slice(_)), &mut HashSet::new())
    }

    fn invalid(self, typ: &Type) -> Option<&'static str> {
        if self.contains(typ, &|t| *t == Type::Ptr, &mut HashSet::new()) {
            Some("strict checking excludes raw pointers")
        } else if self.contains(
            typ,
            &|t| matches!(t, Type::Slice(inner) if self.affine(inner)),
            &mut HashSet::new(),
        ) {
            Some("a shared slice cannot expose writable elements in strict mode")
        } else {
            None
        }
    }

    // An implicit call-site loan of a writable buffer is limited to a
    // read-only slice that cannot be returned or saved through another input.
    fn ephemeral(self, sig: &Signature) -> bool {
        !self.has_view(&sig.result)
            && !sig
                .params
                .iter()
                .any(|p| self.affine(p) && self.has_view(p))
    }
}

#[derive(Clone, Default)]
struct Binding {
    affine: bool,
    // The empty path denotes the entire value. Moving a member makes its
    // ancestors and descendants inaccessible, but leaves siblings usable.
    moved: BTreeSet<Projection>,
    readers: Vec<Projection>,
}

fn overlaps(a: &[PathElem], b: &[PathElem]) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

#[derive(Clone, Default)]
struct Flow {
    scopes: Vec<HashMap<String, Binding>>,
    diverged: bool,
}

impl Flow {
    fn bind(&mut self, name: &str, affine: bool) {
        self.scopes.last_mut().unwrap().insert(
            name.into(),
            Binding {
                affine,
                ..Default::default()
            },
        );
    }

    fn depth(&self, name: &str) -> usize {
        self.scopes
            .iter()
            .rposition(|s| s.contains_key(name))
            .expect("checked binding")
    }

    fn binding(&mut self, name: &str) -> &mut Binding {
        let depth = self.depth(name);
        self.scopes[depth].get_mut(name).unwrap()
    }

    fn join(&mut self, other: &Self) {
        if other.diverged {
            return;
        }
        if self.diverged {
            self.diverged = false;
            for scope in &mut self.scopes {
                for v in scope.values_mut() {
                    v.moved.clear();
                }
            }
        }
        for (a, b) in self.scopes.iter_mut().zip(&other.scopes) {
            for (name, binding) in a {
                binding.moved.extend(b[name].moved.iter().cloned());
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Use {
    Read,
    Write,
    Take,
}

fn root(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Var(name) => Some(name),
        Expr::Field(base, _)
        | Expr::TupleIndex(base, _)
        | Expr::Index(base, _)
        | Expr::Borrow { target: base, .. } => root(base),
        _ => None,
    }
}

struct Pass<'a> {
    shapes: Shapes<'a>,
    signatures: &'a HashMap<String, Signature>,
    uses: &'a Uses,
    function: usize,
    statement: Option<usize>,
    loops: Vec<(Flow, Flow)>,
}

impl Pass<'_> {
    fn error(&self, message: impl Into<String>) -> Issue {
        Issue {
            phase: "ownership",
            function: Some(self.function),
            statement: self.statement,
            message: message.into(),
        }
    }

    fn typ(&self, expr: &Expr) -> &Type {
        &self.uses.get(expr).typ
    }

    // Reassigning an owner is legal, e.g. buf = transform(buf). Every path
    // back to the condition must re-establish the entry invariant. Paths
    // leaving the loop join the condition's false branch instead.
    fn back_edge(&self, flow: &Flow) -> Result<(), Issue> {
        if flow.diverged {
            return Ok(());
        }
        let Some((entry, _)) = self.loops.last() else {
            return Ok(());
        };
        for (before, after) in entry.scopes.iter().zip(&flow.scopes) {
            if let Some(name) = before
                .keys()
                .filter(|n| {
                    after[*n]
                        .moved
                        .iter()
                        .any(|path| !before[*n].moved.iter().any(|old| path.starts_with(old)))
                })
                .min()
            {
                return Err(self.error(format!(
                    "loop must restore owner {name} before the next iteration"
                )));
            }
        }
        Ok(())
    }

    fn block(&mut self, flow: &mut Flow, block: &Block) -> Result<(), Issue> {
        flow.scopes.push(HashMap::new());
        let outer = self.statement;
        let mut iteration = None;
        let mut pending: HashMap<&str, Vec<(usize, String)>> = HashMap::new();
        for stmt in block {
            self.statement = Some(stmt_id(stmt));
            if let Some(task) = tasks::join_statement(stmt)
                && let Some(loans) = pending.remove(task)
            {
                for (depth, name) in loans {
                    flow.scopes[depth].get_mut(&name).unwrap().readers.pop();
                }
            }
            match stmt {
                Stmt::Let {
                    name, typ, expr, ..
                } => {
                    if name == FOR_ITEMS {
                        // The temporary introduced by "for x in xs" is a
                        // shared loan lasting exactly as long as the loop.
                        self.expr(flow, expr, Use::Read)?;
                        if let Some(owner) = root(expr) {
                            let depth = flow.depth(owner);
                            flow.binding(owner).readers.push(self.uses.projection(expr));
                            iteration = Some((depth, owner));
                        }
                    } else {
                        self.expr(flow, expr, Use::Take)?;
                    }
                    if let Some(task) = name.strip_prefix(tasks::TASK)
                        && let Expr::ParMap { var, body, .. } = expr
                    {
                        // Values are copied at spawn, while owned buffers are
                        // shared read-only until this task's unconditional join.
                        let mut captures = Vec::new();
                        collect_free_vars_block(body, &HashSet::from([var.clone()]), &mut captures);
                        for capture in captures {
                            if flow.binding(&capture).affine {
                                let depth = flow.depth(&capture);
                                flow.binding(&capture).readers.push(Vec::new());
                                pending.entry(task).or_default().push((depth, capture));
                            }
                        }
                    }
                    let resolved = typ.as_ref().unwrap_or_else(|| self.typ(expr));
                    if let Some(problem) = self.shapes.invalid(resolved) {
                        return Err(self.error(problem));
                    }
                    flow.bind(name, self.shapes.affine(resolved));
                }
                Stmt::Assign { name, expr } => {
                    if !flow.binding(name).readers.is_empty() {
                        return Err(self.error(format!("borrowed value {name} cannot be replaced")));
                    }
                    self.expr(flow, expr, Use::Take)?;
                    flow.binding(name).moved.clear();
                }
                Stmt::FinalExpr(e) => self.expr(flow, e, Use::Take)?,
                Stmt::Return(e) => {
                    self.expr(flow, e, Use::Take)?;
                    flow.diverged = true;
                }
                Stmt::ExprStmt(e) => self.expr(flow, e, Use::Read)?,
                Stmt::While { cond, body } => {
                    let before = flow.clone();
                    self.expr(flow, cond, Use::Read)?;
                    self.loops.push((before, flow.clone()));
                    self.block(flow, body)?;
                    self.back_edge(flow)?;
                    *flow = self.loops.pop().unwrap().1;
                }
                Stmt::IndexAssign { array, index, expr } => {
                    self.expr(flow, array, Use::Write)?;
                    let owner = root(array);
                    if let Some(name) = owner {
                        flow.binding(name).readers.push(self.uses.projection(array));
                    }
                    self.expr(flow, index, Use::Read)?;
                    self.expr(flow, expr, Use::Take)?;
                    if let Some(name) = owner {
                        flow.binding(name).readers.pop();
                    }
                }
                Stmt::Break => {
                    if let Some((_, exits)) = self.loops.last_mut() {
                        exits.join(flow);
                    }
                    flow.diverged = true;
                }
                Stmt::Continue => {
                    self.back_edge(flow)?;
                    flow.diverged = true;
                }
            }
        }
        if let Some((depth, name)) = iteration {
            flow.scopes[depth].get_mut(name).unwrap().readers.pop();
        }
        self.statement = outer;
        flow.scopes.pop();
        Ok(())
    }

    fn expr(&mut self, flow: &mut Flow, e: &Expr, usage: Use) -> Result<(), Issue> {
        let Access { typ, place } = self.uses.get(e);
        if let Some(problem) = self.shapes.invalid(typ) {
            return Err(self.error(problem));
        }
        let take =
            usage == Use::Take && !matches!(typ, Type::Borrow { .. }) && self.shapes.affine(typ);
        if let Some((place, borrowed)) = place {
            let binding = flow.binding(&place.root);
            if binding.moved.iter().any(|p| overlaps(p, &place.path)) {
                return Err(self.error(format!(
                    "moved value {} cannot be used again",
                    place.display_name()
                )));
            }
            if (take && *borrowed)
                || ((take || usage == Use::Write)
                    && binding.readers.iter().any(|p| overlaps(p, &place.path)))
            {
                return Err(self.error(format!(
                    "borrowed value {} cannot be moved or written",
                    place.display_name()
                )));
            }
            if take {
                binding.moved.insert(place.path.clone());
            }
            return Ok(());
        }
        match e {
            Expr::Var(_) => unreachable!("typechecked variable without a binding"),
            Expr::Borrow { target, mutable } => {
                self.expr(flow, target, if *mutable { Use::Write } else { Use::Read })?;
            }
            Expr::Field(base, _) | Expr::TupleIndex(base, _) => {
                if take && matches!(self.typ(base), Type::Borrow { .. }) {
                    return Err(
                        self.error("borrowed aggregate cannot give up ownership of its field")
                    );
                }
                self.expr(
                    flow,
                    base,
                    if take {
                        Use::Take
                    } else if usage == Use::Write {
                        Use::Write
                    } else {
                        Use::Read
                    },
                )?;
            }
            Expr::Index(base, index) => {
                if take {
                    // The compiler-created one-element result has exactly one
                    // syntactic consumer and is never a user-indexable array.
                    if tasks::joined(e).is_some() {
                        return self.expr(flow, base, Use::Take);
                    }
                    return Err(
                        self.error("cannot move a writable value out of an indexed collection")
                    );
                }
                self.expr(
                    flow,
                    base,
                    if usage == Use::Write {
                        Use::Write
                    } else {
                        Use::Read
                    },
                )?;
                if let Some(name) = root(base) {
                    flow.binding(name).readers.push(self.uses.projection(base));
                }
                self.expr(flow, index, Use::Read)?;
                if let Some(name) = root(base) {
                    flow.binding(name).readers.pop();
                }
            }
            Expr::Unary(_, x) => self.expr(flow, x, Use::Read)?,
            Expr::Binary(op, a, b) => {
                self.expr(flow, a, Use::Read)?;
                let skip = matches!(op.as_str(), "&&" | "||").then(|| flow.clone());
                self.expr(flow, b, Use::Read)?;
                if let Some(skip) = skip {
                    flow.join(&skip);
                }
            }
            Expr::ArrayLit(xs) => {
                for x in xs {
                    self.expr(flow, x, Use::Take)?;
                }
            }
            Expr::RecordLit(fields) => {
                for (_, x) in fields {
                    self.expr(flow, x, Use::Take)?;
                }
            }
            Expr::EnumConstruct { payload, .. } => {
                if let Some(x) = payload {
                    self.expr(flow, x, Use::Take)?;
                }
            }
            Expr::Call(name, args) => {
                if name == "array" && self.shapes.affine(self.typ(&args[1])) {
                    return Err(self.error("repeat initialization would share a writable element"));
                }
                let sig = self.signatures.get(name);
                let mut loans = vec![];
                for (i, arg) in args.iter().enumerate() {
                    let read = matches!(name.as_str(), "len" | "bytepack")
                        || sig.is_some_and(|s| {
                            matches!(s.params.get(i), Some(Type::Slice(_)))
                                && self.shapes.ephemeral(s)
                        });
                    self.expr(flow, arg, if read { Use::Read } else { Use::Take })?;
                    if read && let Some(owner) = root(arg) {
                        flow.binding(owner).readers.push(self.uses.projection(arg));
                        loans.push(owner);
                    }
                }
                for owner in loans {
                    flow.binding(owner).readers.pop();
                }
            }
            Expr::If(cond, yes, no) => {
                self.expr(flow, cond, Use::Read)?;
                if super::surface::is_block(cond, no) {
                    return self.block(flow, yes);
                }
                let mut other = flow.clone();
                self.block(flow, yes)?;
                self.block(&mut other, no)?;
                flow.join(&other);
            }
            Expr::Match(scrutinee, arms) => {
                if matches!(self.typ(scrutinee), Type::Borrow { .. })
                    && self.shapes.affine(peel_borrow(self.typ(scrutinee)))
                {
                    return Err(self.error("borrowed enum cannot give up ownership of its payload"));
                }
                self.expr(flow, scrutinee, Use::Take)?;
                let before = flow.clone();
                for (i, arm) in arms.iter().enumerate() {
                    let mut path = before.clone();
                    path.scopes.push(HashMap::new());
                    if let Some(name) = &arm.binding {
                        let payload = self.shapes.0[&arm.enum_name]
                            .variants
                            .iter()
                            .find(|v| v.name == arm.variant)
                            .and_then(|v| v.payload.as_ref());
                        path.bind(name, payload.is_some_and(|t| self.shapes.affine(t)));
                    }
                    self.block(&mut path, &arm.body)?;
                    path.scopes.pop();
                    if i == 0 {
                        *flow = path;
                    } else {
                        flow.join(&path);
                    }
                }
            }
            Expr::ParMap {
                var,
                start,
                end,
                body,
            } => {
                self.expr(flow, start, Use::Read)?;
                self.expr(flow, end, Use::Read)?;
                // The base checker freezes captures to read-only views.
                // Returning such a view would extend a loan past the join.
                let mut captures = Vec::new();
                collect_free_vars_block(body, &HashSet::from([var.clone()]), &mut captures);
                for name in captures {
                    let binding = flow.binding(&name);
                    if !binding.moved.is_empty() {
                        return Err(self.error(format!("moved value {name} cannot be captured")));
                    }
                    if binding.affine && self.shapes.has_view(typ) {
                        return Err(
                            self.error(format!("escape of a possible view into capture {name}"))
                        );
                    }
                }
                let mut child = flow.clone();
                child.scopes.push(HashMap::new());
                child.bind(var, false);
                self.block(&mut child, body)?;
            }
            Expr::IntLit(_)
            | Expr::I64Lit(_)
            | Expr::F32Lit(_)
            | Expr::F64Lit(_)
            | Expr::StringLit(_)
            | Expr::BoolLit(_) => {}
        }
        Ok(())
    }
}
