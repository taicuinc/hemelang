//! Loops. Each becomes a recursive Lean function over the locals it changes.
//! It returns them with a proof of the invariant, as they were when the
//! condition was last checked. If the loop can end from inside its body, the
//! code after it runs that last iteration once more.
use super::{Lean, Local, Text, Then, join, lean_type, literal, project, quantified, walk};
use crate::compiler::{Expr, FOR_INDEX, FOR_LIMIT, Stmt, Type, contracts, peel_borrow};
use std::collections::HashSet;

/// Stands for the name of a loop until its text is known.
const SELF: &str = "«loop.@»";

/// What the end of a loop body, `break` and `return` mean.
#[derive(Clone, Copy)]
pub(super) enum Mode<'a, 'b> {
    /// Defining the loop: the next iteration, or the result.
    Step { call: &'b str, state: &'b [usize], exit: &'b str },
    /// Saying that an iteration ends the loop.
    Exits,
    /// After the loop, in the iteration that ended it.
    After { rest: &'a [Stmt] },
}

/// Something known where the code runs.
#[derive(Clone)]
pub(super) struct Fact {
    pub name: String,
    pub proof: String,
    pub claim: String,
}

/// The type of code that never produces a value.
pub(super) fn never() -> Type {
    Type::Enum("!".into())
}

/// The locals from outside a block that it assigns to, with each assignment.
fn assigned<'a>(block: &'a [Stmt], out: &mut Vec<(&'a str, &'a Stmt)>) {
    fn inside<'a>(e: &'a Expr, out: &mut Vec<(&'a str, &'a Stmt)>) {
        walk(e, &mut |e| match e {
            // The search inside all or any has a loop of its own.
            _ if quantified(e).is_some() => false,
            Expr::If(_, a, b) => {
                assigned(a, out);
                assigned(b, out);
                false
            }
            Expr::Match(_, arms) => {
                arms.iter().for_each(|arm| assigned(&arm.body, out));
                false
            }
            _ => true,
        });
    }
    let outside = out.len();
    let mut own = Vec::new();
    for stmt in block {
        match stmt {
            Stmt::Let { name, expr, .. } => {
                inside(expr, out);
                own.push((name.as_str(), out.len()));
            }
            Stmt::Assign { name, expr } => {
                out.push((name, stmt));
                inside(expr, out);
            }
            Stmt::IndexAssign { array, .. } => {
                if let Some(name) = root(array) {
                    out.push((name, stmt));
                }
            }
            Stmt::While { body, .. } => assigned(body, out),
            Stmt::Return(expr) | Stmt::ExprStmt(expr) | Stmt::FinalExpr(expr) => inside(expr, out),
            Stmt::Break | Stmt::Continue => {}
        }
    }
    let mut at = 0;
    out.retain(|(name, _)| {
        at += 1;
        at <= outside || !own.iter().any(|(n, from)| n == name && at > *from)
    });
}

fn root(place: &Expr) -> Option<&str> {
    match place {
        Expr::Var(name) => Some(name),
        Expr::Index(base, _) => root(base),
        _ => None,
    }
}

/// True if the body can end its loop by itself.
fn exits(block: &[Stmt], nested: bool) -> bool {
    block.iter().any(|stmt| match stmt {
        Stmt::Break => !nested,
        Stmt::Return(_) => true,
        Stmt::While { body, .. } => exits(body, true),
        Stmt::Let { expr, .. } | Stmt::Assign { expr, .. } | Stmt::ExprStmt(expr) | Stmt::FinalExpr(expr) => match expr {
            Expr::If(_, a, b) if quantified(expr).is_none() => exits(a, nested) || exits(b, nested),
            Expr::Match(_, arms) => arms.iter().any(|arm| exits(&arm.body, nested)),
            _ => false,
        },
        Stmt::Continue | Stmt::IndexAssign { .. } => false,
    })
}

fn conjuncts<'a>(e: &'a Expr, out: &mut Vec<&'a Expr>) {
    match e {
        Expr::Binary(op, a, b) if op == "&&" => {
            conjuncts(a, out);
            conjuncts(b, out);
        }
        e => out.push(e),
    }
}

/// Every quoted name in a Lean text.
fn names(text: &str) -> impl Iterator<Item = &str> {
    text.match_indices('«').map(|(at, _)| &text[at..at + text[at..].find('»').unwrap() + '»'.len_utf8()])
}

/// Number the generated names by first use, so that equal loops have equal text.
fn canonical(text: &str) -> String {
    let mut seen: Vec<&str> = Vec::new();
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('«') {
        let end = at + rest[at..].find('»').unwrap() + '»'.len_utf8();
        let name = &rest[at..end];
        out.push_str(&rest[..at]);
        match name.trim_end_matches('»').rsplit_once('.') {
            Some((base, number)) if number.bytes().all(|b| b.is_ascii_digit()) && !base.starts_with("«loop.") && !base.starts_with("«enum.") && !base.starts_with("«fn.") => {
                let i = seen.iter().position(|n| *n == name).unwrap_or_else(|| {
                    seen.push(name);
                    seen.len() - 1
                });
                out.push_str(&format!("{base}.{i}»"));
            }
            _ => out.push_str(name),
        }
        rest = &rest[end..];
    }
    out + rest
}

/// Claims that all hold. One that may trap can rely on those before it.
pub(super) fn all_of(claims: &[(String, bool)], name: &mut dyn FnMut() -> String) -> String {
    let Some(((first, _), rest)) = claims.split_first() else { return "True".into() };
    if rest.is_empty() {
        return first.clone();
    }
    let tail = all_of(rest, name);
    if rest.iter().any(|(_, partial)| *partial) { format!("(if {} : {first} then {tail} else False)", name()) } else { format!("({first} ∧ {tail})") }
}

impl<'a> Lean<'a> {
    /// Names of the locals that an expression reads.
    fn stable(&self, e: &Expr, env: &[Local], state: &[usize]) -> bool {
        match e {
            Expr::IntLit(_) | Expr::I64Lit(_) => true,
            Expr::Var(name) => env.iter().rposition(|l| l.heme == *name).is_some_and(|i| !state.contains(&i)),
            // The length of an array never changes.
            Expr::Call(name, args) if name == "len" => matches!(args.as_slice(), [Expr::Var(_)]),
            Expr::Binary(op, a, b) => matches!(op.as_str(), "+" | "-" | "*") && self.stable(a, env, state) && self.stable(b, env, state),
            _ => false,
        }
    }

    /// Claims that hold for every loop of a common shape, so that nobody has
    /// to write them: counters stay in range and arrays keep their length.
    fn obvious(&mut self, cond: &'a Expr, body: &'a [Stmt], env: &[Local], outer: &[Local], state: &[usize]) -> Text<Vec<(String, bool)>> {
        let mut changes = Vec::new();
        assigned(body, &mut changes);
        let mut out = Vec::new();
        for &i in state {
            let local = &env[i];
            let mine = changes.iter().filter(|(name, _)| *name == local.heme).map(|(_, s)| *s).collect::<Vec<_>>();
            if matches!(peel_borrow(&local.typ), Type::MutSlice(_) | Type::Array(..) | Type::Slice(_)) && mine.iter().all(|s| matches!(s, Stmt::IndexAssign { .. })) {
                out.push((format!("{}.len = {}.len", local.text(), outer[i].text()), false));
            }
        }
        let mut tests = Vec::new();
        conjuncts(cond, &mut tests);
        for test in tests {
            let Expr::Binary(op, a, b) = test else { continue };
            let (op, a, b) = match (op.as_str(), &**a, &**b) {
                (op @ ("<" | "<=" | ">" | ">="), a @ Expr::Var(_), b) => (op, a, b),
                ("<", a, b @ Expr::Var(_)) => (">", b, a),
                (">", a, b @ Expr::Var(_)) => ("<", b, a),
                _ => continue,
            };
            let Expr::Var(name) = a else { continue };
            let Some(i) = env.iter().rposition(|l| l.heme == *name).filter(|i| state.contains(i)) else { continue };
            let mine = changes.iter().filter(|(n, _)| n == name).map(|(_, s)| *s).collect::<Vec<_>>();
            // One step of size one, and not inside another loop.
            let step = match mine.as_slice() {
                [Stmt::Assign { expr: Expr::Binary(step, x, y), .. }]
                    if matches!(&**x, Expr::Var(n) if n == name) && matches!(**y, Expr::IntLit(1) | Expr::I64Lit(1)) => step.as_str(),
                _ => continue,
            };
            if repeats(body, name, false) {
                continue;
            }
            let v = env[i].text();
            let inclusive_for = name == FOR_INDEX && op == "<=";
            if !inclusive_for && !self.stable(b, env, state) {
                continue;
            }
            let start = outer[i].text();
            let end = self.value(b, env)?.0;
            match (op, step) {
                ("<", "+") => out.push((format!("({start} ≤ {v} ∧ ({v} ≤ {end} ∨ {v} = {start}))"), false)),
                (">", "-") => out.push((format!("({v} ≤ {start} ∧ ({end} ≤ {v} ∨ {v} = {start}))"), false)),
                ("<=", "+") if inclusive_for => {
                    let j = env.iter().rposition(|l| l.heme == FOR_LIMIT).ok_or("missing loop bound")?;
                    let last = outer[j].text();
                    out.push((format!("({start} ≤ {v} ∧ ({v} = {start} ∨ {v} - 1 ≤ {last}) ∧ ({end} = {last} ∨ ({end} = -2147483648 ∧ {last} = 2147483647)))"), false));
                }
                _ => {}
            }
        }
        Ok(out)
    }

    /// A number that falls with each iteration, judging by the condition.
    fn falls(&mut self, cond: &'a Expr, body: &'a [Stmt], env: &[Local], state: &[usize]) -> Text<Option<String>> {
        let mut tests = Vec::new();
        conjuncts(cond, &mut tests);
        let changes = |e: &Expr| {
            let mut found = false;
            walk(e, &mut |e| {
                found |= matches!(e, Expr::Var(n) if env.iter().rposition(|l| l.heme == *n).is_some_and(|i| state.contains(&i)));
                !matches!(e, Expr::Call(name, _) if name == "len")
            });
            found
        };
        for test in &tests {
            if let Expr::Binary(op, a, b) = test
                && matches!(op.as_str(), "<" | "<=" | ">" | ">=")
                && (changes(a) || changes(b))
                && !self.conditional(test)
            {
                let ((a, typ), (b, _)) = (self.value(a, env)?, self.value(b, env)?);
                if matches!(peel_borrow(&typ), Type::I32 | Type::I64) {
                    let (low, high) = if op.starts_with('<') { (a, b) } else { (b, a) };
                    let more = if op.len() == 2 { " + 1" } else { "" };
                    return Ok(Some(format!("({high}.toInt - {low}.toInt{more}).toNat")));
                }
            }
        }
        let mut steps = Vec::new();
        assigned(body, &mut steps);
        // A test such as b != 0 on something that is divided or reduced.
        Ok(tests.iter().find_map(|test| match test {
            Expr::Binary(op, a, b) if op == "!=" && literal_or_zero(b) => match &**a {
                Expr::Var(n) => env.iter().rposition(|l| l.heme == *n).filter(|i| state.contains(i)).map(|i| format!("{}.toInt.natAbs", env[i].text())),
                _ => None,
            },
            _ => None,
        }))
    }

    pub(super) fn looped(&mut self, cond: &'a Expr, body: &'a [Stmt], rest: &'a [Stmt], env: Vec<Local>, then: &Then<'a, '_>) -> Text<(String, Type)> {
        let mut changes = Vec::new();
        assigned(body, &mut changes);
        let mut state = changes.iter().filter_map(|(name, _)| env.iter().rposition(|l| l.heme == *name)).collect::<Vec<_>>();
        state.sort();
        state.dedup();
        if let Some(i) = state.iter().find(|i| self.operand.is_some_and(|outer| **i < outer)) {
            return Err(format!("a loop that changes {} inside an operand cannot be translated yet. Bind its result with let first", env[*i].heme));
        }
        let from_for = matches!(cond, Expr::Binary(_, a, _) if matches!(&**a, Expr::Var(n) if n == FOR_INDEX));
        let claims = body[if from_for { 2 } else { 0 }..].iter().map_while(contracts::claim).collect::<Vec<_>>();
        let leaves = exits(body, false);

        // The definition has its own names for what changes. The rest keeps
        // its names, so facts from outside still apply.
        let mut inner = env.clone();
        for &i in &state {
            let typ = lean_type(&env[i].typ)?;
            let lean = self.name(&env[i].heme);
            self.types.insert(lean.clone(), typ);
            inner[i].lean = vec![lean];
        }
        let values = |env: &[Local]| state.iter().map(|i| env[*i].text()).collect::<Vec<_>>();
        let states = values(&inner);

        let mut invariant = self.obvious(cond, body, &inner, &env, &state)?;
        // Claims can use the loop variable of a range.
        let mut said = inner.clone();
        if from_for && let Stmt::Let { name, expr, .. } = &body[0] && matches!(expr, Expr::Var(_)) {
            let at = inner.iter().rposition(|l| l.heme == FOR_INDEX).ok_or("missing loop variable")?;
            said.push(Local { heme: name.clone(), ..inner[at].clone() });
        }
        let mut measure = None;
        for (kind, e) in &claims {
            let explain = |e: String| if e.starts_with("unknown variable") { format!("{e} in a loop claim. It holds before each iteration, so it can use only what exists there") } else { e };
            if *kind == contracts::DECREASES {
                measure = Some(format!("{}.toInt.toNat", self.value(e, &said).map_err(explain)?.0));
            } else {
                invariant.push((self.cond(e, &said).map_err(explain)?, self.conditional(e)));
            }
        }
        let invariant = all_of(&invariant, &mut || self.name("h"));
        let test = self.cond(cond, &inner)?;
        let (inv, h) = (self.name("inv"), self.name("h"));

        // Facts that the loop cannot change, and the locals they mention.
        let facts = self.facts.iter().filter(|f| f.claim.len() < 4000 && !names(&f.claim).any(|n| states.iter().any(|s| s == n))).cloned().collect::<Vec<_>>();
        let outside = std::mem::replace(&mut self.facts, facts.iter().map(|f| Fact { proof: f.name.clone(), ..f.clone() }).collect());
        self.facts.push(Fact { name: inv.clone(), proof: inv.clone(), claim: invariant.clone() });
        self.facts.push(Fact { name: h.clone(), proof: h.clone(), claim: test.clone() });
        let depth = env.len();
        let mark = self.facts.len();

        let claim = std::mem::replace(&mut self.claim, false);
        let ended = if leaves {
            let end = self.statements(body, inner.clone(), &Then::Body { mode: Mode::Exits, depth, next: then })?.0;
            format!("(∀ ({inv} : {invariant}), if {h} : {test} then {end} else True)")
        } else if self.conditional(cond) {
            format!("(∀ ({inv} : {invariant}), ¬ {test})")
        } else {
            format!("(¬ {test})")
        };
        self.facts.truncate(mark);
        // The call lists its arguments once the text shows what it needs.
        const FIXED: &str = "@fixed@";
        let tuple = |items: &[String]| if items.len() == 1 { items[0].clone() } else { format!("({})", items.join(", ")) };
        let finished = format!("⟨{}, {inv}, {}⟩", tuple(&states), self.proof("exit"));
        let call = format!("«loop.@.steps»{FIXED}");
        let step = self.statements(body, inner.clone(), &Then::Body { mode: Mode::Step { call: &call, state: &state, exit: &finished }, depth, next: then })?.0;
        self.facts = outside;
        self.claim = claim;
        let measure = match measure {
            Some(m) => Some(m),
            None => self.falls(cond, body, &inner, &state)?,
        };

        let whole = format!("{invariant}{test}{ended}{step}{}{}", measure.as_deref().unwrap_or(""), facts.iter().map(|f| f.claim.as_str()).collect::<String>());
        // A name from outside was known before this loop was translated.
        let outer = outer_names(&env, &self.facts);
        let mut fixed = Vec::new();
        for name in names(&whole) {
            if outer.contains(name) && self.types.contains_key(name) && !fixed.iter().any(|n| n == name) {
                fixed.push(name.to_string());
            }
        }
        let mut params = String::new();
        for name in &fixed {
            params += &format!(" ({name} : {})", self.types[name]);
        }
        facts.iter().for_each(|f| params += &format!(" ({} : {})", f.name, f.claim));
        let given = |fact: &dyn Fn(&Fact) -> String| fixed.iter().cloned().chain(facts.iter().map(fact)).map(|a| format!(" {a}")).collect::<String>();
        let own = given(&|f| f.name.clone());
        let mut args = own.clone();
        for (name, &i) in states.iter().zip(&state) {
            params += &format!(" ({name} : {})", lean_type(&env[i].typ)?);
            args += &format!(" {name}");
        }
        let types = join(state.iter().map(|i| lean_type(&env[*i].typ)), " × ")?;
        let types = if state.is_empty() { "Unit".into() } else { types };
        let result = self.name("s");
        let rename = |text: &str, value: &dyn Fn(usize) -> String| states.iter().enumerate().fold(text.to_string(), |t, (i, name)| t.replace(name.as_str(), &value(i)));
        let promise = format!("({invariant} ∧ {ended})");
        let less = self.less();
        let kind = format!("{{{result} : {types} // {}}}", rename(&promise, &|i| project(&result, i, states.len())));
        // Nothing needs to see inside a loop once Lean has checked it, and
        // the kernel would try to run one that it can unfold.
        let text = format!(
            "def «loop.@.steps»{params} ({inv} : {invariant}) : {kind} :=\n  if {h} : {test} then {} else {finished}\n{}opaque {SELF}{params} ({inv} : {invariant}) : {kind} := «loop.@.steps»{args} {inv}\ntheorem «loop.@.spec»{params} ({inv} : {invariant}) : type_of% ({SELF}{args} {inv}).2 := ({SELF}{args} {inv}).2\ngrind_pattern «loop.@.spec» => {SELF}{args} {inv}\n",
            step.replace(FIXED, &own),
            measure.map_or_else(String::new, |m| format!("termination_by {m}\ndecreasing_by all_goals {less}\n")),
        );
        let text = canonical(&self.sized(text)?);
        let name = match self.loops.get(&text) {
            Some(name) => name.clone(),
            None => {
                let name = format!("«loop.{}.{}»", self.current, self.loops.len() + 1);
                self.defs.push(text.replace("«loop.@", name.trim_end_matches('»')));
                self.loops.insert(text, name.clone());
                name
            }
        };

        // The code after the loop.
        let mut after = env.clone();
        // The kernel would unfold the whole loop to look at a part of its
        // result, so the code after it takes the result as an argument.
        let (begin, promised) = (self.name("begin"), self.name("promise"));
        let starts = values(&env);
        let call = format!("{name}{}{} {begin}", given(&|f| f.proof.clone()), starts.iter().map(|v| format!(" {v}")).collect::<String>());
        // Out here a fact goes by its proof.
        let outside = |text: &str| facts.iter().fold(text.to_string(), |t, f| t.replace(f.name.as_str(), &f.proof));
        let (invariant, test, promise) = (outside(&invariant), outside(&test), outside(&promise));
        let first = rename(&invariant, &|i| starts[i].clone());
        let mut text = format!("(have {begin} : {first} := {}; Heme.after ({call}) (fun ({result} : {types}) {promised} => ", self.proof("start"));
        let mut fresh = Vec::new();
        for (n, &i) in state.iter().enumerate() {
            let lean = self.name(&env[i].heme);
            self.types.insert(lean.clone(), lean_type(&env[i].typ)?);
            text += &format!("let {lean} := {}; ", project(&result, n, state.len()));
            after[i].lean = vec![lean.clone()];
            fresh.push(lean);
        }
        let known = self.name("known");
        let promise = rename(&promise, &|i| fresh[i].clone());
        text += &format!("have {known} : {promise} := {promised}; ");
        let mark = self.facts.len();
        // What ended an outer loop may mention an inner one, with proofs that
        // hold only here. Later loops then learn just the invariant.
        let shorter = self.name("known");
        self.facts.push(if ended.contains("«loop.") {
            Fact { name: shorter, proof: format!("{known}.1"), claim: rename(&invariant, &|i| fresh[i].clone()) }
        } else {
            Fact { name: known.clone(), proof: known, claim: promise }
        });
        let typ = if leaves {
            let test = rename(&test, &|i| fresh[i].clone());
            let h = self.name("h");
            self.facts.push(Fact { name: h.clone(), proof: h.clone(), claim: test.clone() });
            let (last, typ) = self.statements(body, after.clone(), &Then::Body { mode: Mode::After { rest }, depth, next: then })?;
            self.facts.truncate(mark + 1);
            if matches!(cond, Expr::BoolLit(true)) {
                text += &format!("have {h} : {test} := trivial; {last}))");
                typ
            } else {
                let (next, other) = self.statements(rest, after, then)?;
                text += &format!("if {h} : {test} then {last} else {next}))");
                if typ == never() { other } else { typ }
            }
        } else {
            let (next, typ) = self.statements(rest, after, then)?;
            text += &next;
            text += "))";
            typ
        };
        self.facts.truncate(mark);
        Ok((self.sized(text)?, typ))
    }

    /// The end of a loop body.
    pub(super) fn next_iteration(&mut self, mode: Mode<'a, '_>, env: &[Local]) -> (String, Type) {
        let text = match mode {
            Mode::Step { call, state, .. } => {
                let values = state.iter().map(|i| format!(" {}", env[*i].text())).collect::<String>();
                format!("({call}{values} {})", self.proof("invariant"))
            }
            Mode::Exits => "False".into(),
            // The loop had ended, so its last iteration cannot get here.
            Mode::After { .. } => format!("(False.elim {})", self.proof("never")),
        };
        (text, never())
    }

    pub(super) fn leave(&mut self, then: &Then<'a, '_>, mut env: Vec<Local>) -> Text<(String, Type)> {
        match then {
            Then::Done => Err("break inside an operand cannot be translated yet".into()),
            Then::Leave { next, .. } | Then::Bind { next, .. } => self.leave(next, env),
            Then::Body { mode, depth, next } => match mode {
                Mode::Step { exit, .. } => Ok((exit.to_string(), never())),
                Mode::Exits => Ok(("True".into(), never())),
                Mode::After { rest } => {
                    env.truncate(*depth);
                    self.statements(rest, env, next)
                }
            },
        }
    }

    pub(super) fn again(&mut self, then: &Then<'a, '_>, env: Vec<Local>) -> Text<(String, Type)> {
        match then {
            Then::Done => Err("continue inside an operand cannot be translated yet".into()),
            Then::Leave { next, .. } | Then::Bind { next, .. } => self.again(next, env),
            Then::Body { mode, .. } => Ok(self.next_iteration(*mode, &env)),
        }
    }

    /// The loop definition that a `return` ends, if one is being translated.
    pub(super) fn returns(then: &Then<'a, '_>) -> Option<String> {
        match then {
            Then::Done => None,
            Then::Leave { next, .. } | Then::Bind { next, .. } => Self::returns(next),
            Then::Body { mode, next, .. } => match mode {
                Mode::Step { exit, .. } => Some(exit.to_string()),
                Mode::Exits => Some("True".into()),
                Mode::After { .. } => Self::returns(next),
            },
        }
    }
}

fn outer_names(env: &[Local], facts: &[Fact]) -> HashSet<String> {
    env.iter().flat_map(|l| l.lean.iter().cloned())
        .chain(facts.iter().flat_map(|f| names(&f.claim).map(str::to_string)))
        .filter(|n| !n.starts_with("«fn.") && !n.starts_with("«loop.") && !n.starts_with("«enum."))
        .collect()
}

fn literal_or_zero(e: &Expr) -> bool {
    literal(e) || matches!(e, Expr::IntLit(0) | Expr::I64Lit(0))
}

/// True if an inner loop assigns to the name.
fn repeats(block: &[Stmt], name: &str, inside: bool) -> bool {
    if block.iter().any(|s| matches!(s, Stmt::Let { name: n, .. } if n == name)) {
        return false;
    }
    block.iter().any(|stmt| match stmt {
        Stmt::Assign { name: n, .. } => inside && n == name,
        Stmt::While { body, .. } => repeats(body, name, true),
        Stmt::ExprStmt(e) | Stmt::FinalExpr(e) | Stmt::Let { expr: e, .. } => match e {
            Expr::If(_, a, b) => repeats(a, name, inside) || repeats(b, name, inside),
            Expr::Match(_, arms) => arms.iter().any(|arm| repeats(&arm.body, name, inside)),
            _ => false,
        },
        _ => false,
    })
}
