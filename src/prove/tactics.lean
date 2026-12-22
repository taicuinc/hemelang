-- What follows a loop, given its result and what is known about it.
universe u
def Heme.after {S : Type} {P : S → Prop} {R : Sort u} (s : {x : S // P x}) (next : (x : S) → P x → R) : R := next s.1 s.2
@[simp, grind =] theorem Heme.after_eq {S : Type} {P : S → Prop} {R : Sort u} (s : {x : S // P x}) (next : (x : S) → P x → R) : Heme.after s next = next s.1 s.2 := rfl
-- Division needs a nonzero divisor, because the program traps on zero.
macro "heme_divisor" : tactic => `(tactic| first
  | decide | assumption | grind | (simp_all; done) | bv_decide
  | fail "heme: divisor")
-- Recursion must reach its end. Each kind of step has a lemma. The last
-- attempt works out the exact integers, given the range of each parameter.
macro "heme_ends" : tactic => `(tactic| first
  | with_reducible exact Int32.heme_mod_abs _ _ (by first | assumption | grind)
  | with_reducible exact Int64.heme_mod_abs _ _ (by first | assumption | grind)
  | with_reducible exact Int32.heme_div_abs _ _ (by first | decide | grind) (by grind)
  | with_reducible exact Int64.heme_div_abs _ _ (by first | decide | grind) (by grind)
  | with_reducible exact Int32.heme_sub_abs _ _ (by first | decide | grind) (by grind)
  | with_reducible exact Int64.heme_sub_abs _ _ (by first | decide | grind) (by grind)
  | (simp [Int32.lt_iff_toInt_lt, Int32.le_iff_toInt_le, ← Int32.toInt_inj, Int32.toInt_add, Int32.toInt_sub,
      Int64.lt_iff_toInt_lt, Int64.le_iff_toInt_le, ← Int64.toInt_inj, Int64.toInt_add, Int64.toInt_sub, Int.bmod_def] at *
     omega)
  | grind
  | fail "heme: ends")
open Lean Elab Tactic in
-- Run one proof attempt with its own budget. Running out of it, like any
-- other failure, moves on to the next attempt. Some tactics log an error and
-- carry on, which is a failure too.
def Heme.attempt (budget : Nat) (t : Lean.TSyntax `Lean.Parser.Tactic.tacticSeq) : Lean.Elab.Tactic.TacticM Unit := do
  let saved ← saveState
  let log ← Core.getMessageLog
  Core.setMessageLog {}
  let solved ← tryCatchRuntimeEx
    (withCurrHeartbeats <| withTheReader Core.Context (fun c => { c with maxHeartbeats := budget * 1000 }) <|
      Tactic.withoutRecover do evalTactic t; return (← getUnsolvedGoals).isEmpty && !(← Core.getMessageLog).hasErrors)
    (fun _ => return false)
  unless solved do
    saved.restore
    Core.setMessageLog log
    throwError "attempt failed"
  Core.setMessageLog (log ++ (← Core.getMessageLog))
elab "attempt " t:tacticSeq : tactic => Heme.attempt 200000 t
-- One that contains attempts, each with a budget of its own.
elab "attempts " t:tacticSeq : tactic => Heme.attempt 0 t
elab "quickly " t:tacticSeq : tactic => Heme.attempt 60000 t
open Lean Elab Tactic Meta in
-- A SAT solver cannot divide by a wide variable. Replace each remainder by a
-- fresh number of which only its range is known.
elab "heme_remainders" : tactic => do
  let mut again := true
  let mut changed := false
  while again do
    again := false
    let found ← withMainContext do
      let mut types := #[← instantiateMVars (← getMainTarget)]
      for decl in ← getLCtx do
        unless decl.isImplementationDetail do types := types.push (← instantiateMVars decl.type)
      return types.findSome? fun type => type.find? fun e =>
        e.isAppOfArity ``HMod.hMod 6 && !e.hasLooseBVars && e.appArg!.isFVar
          && ((e.getArg! 0).isConstOf ``Int32 || (e.getArg! 0).isConstOf ``Int64)
    if let some e := found then
      let facts := if (e.getArg! 0).isConstOf ``Int32 then `Int32.heme_mod_facts else `Int64.heme_mod_facts
      withMainContext do
        let term ← Term.exprToSyntax e
        let proof ← Term.exprToSyntax (mkApp2 (mkConst facts) (e.getArg! 4) e.appArg!)
        evalTactic (← `(tactic| (have := $proof; generalize $term = r at *)))
      again := true
      changed := true
  unless changed do throwError "no remainders"
open Lean Elab Tactic Meta in
-- State facts about each term with the given operator, if its parts are in
-- the range that the facts need. Then name it, so that arithmetic sees a
-- plain number.
def Heme.state (operator lemma32 lemma64 : Name) (quotient : Bool) : TacticM Unit := do
  let mut again := true
  let mut seen : Array Expr := #[]
  while again do
    again := false
    let found ← withMainContext do
      let mut types := #[← instantiateMVars (← getMainTarget)]
      for decl in ← getLCtx do
        unless decl.isImplementationDetail do types := types.push (← instantiateMVars decl.type)
      return types.findSome? fun type => type.find? fun e =>
        e.isAppOfArity operator 6 && !e.hasLooseBVars && !seen.contains e
          && ((e.getArg! 0).isConstOf ``Int32 || (e.getArg! 0).isConstOf ``Int64)
    if let some e := found then
      again := true
      seen := seen.push e
      let facts := mkIdent (if (e.getArg! 0).isConstOf ``Int32 then lemma32 else lemma64)
      withMainContext do
        let term ← Term.exprToSyntax e
        let a ← Term.exprToSyntax (e.getArg! 4)
        let b ← Term.exprToSyntax (e.getArg! 5)
        if quotient then
          evalTactic (← `(tactic| try (have := $facts $a $b (by grind) (by first | decide | grind); generalize $term = q at *)))
        else
          evalTactic (← `(tactic| try (have := $facts $a $b (by grind) (by grind) (by grind) (by grind); generalize $term = p at *)))
elab "heme_quotients" : tactic => Heme.state ``HDiv.hDiv `Int32.heme_quotient `Int64.heme_quotient true
elab "heme_products" : tactic => Heme.state ``HMul.hMul `Int32.heme_product `Int64.heme_product false
-- Replace each let by its value, which a lemma of its own would not know.
macro "heme_values" : tactic => `(tactic| (intros; (try simp +zetaDelta only [dite_else_false] at *)))
theorem Heme.both {A : Prop} {B : A → Prop} (a : A) (b : B a) : ∃ h, B h := ⟨a, b⟩
open Lean Elab Tactic Meta in
-- Take apart every hypothesis that is a conjunction, also one whose second
-- part depends on the first.
elab "heme_open" : tactic => do
  let mut again := true
  while again do
    again := false
    let found ← withMainContext do
      for d in ← getLCtx do
        if !d.isImplementationDetail then
          let type ← instantiateMVars d.type
          if type.isAppOfArity ``And 2 then return some d.fvarId
          if type.isAppOfArity ``Exists 2 then
            if ← isProp type.appFn!.appArg! then return some d.fvarId
      return none
    if let some id := found then
      let goals ← (← getMainGoal).cases id
      replaceMainGoal (goals.map (·.mvarId)).toList
      again := true
open Lean Elab Tactic Meta in
-- Forget products of two unknowns, which slow down plain arithmetic.
elab "heme_linear" : tactic => withMainContext do
  let mut goal ← getMainGoal
  let mut cleared := false
  for decl in (← getLCtx).decls.toList.reverse.reduceOption do
    let hard := (decl.type.find? fun e => e.isAppOfArity ``HMul.hMul 6 && ((e.getArg! 4).hasFVar && (e.getArg! 5).hasFVar)).isSome
    if hard && !decl.isImplementationDetail then
      let next ← goal.tryClear decl.fvarId
      cleared := cleared || next != goal
      goal := next
  unless cleared do throwError "nothing to forget"
  replaceMainGoal [goal]
-- Look at each case of the goal by itself.
macro "heme_cases" : tactic => `(tactic| ((repeat' first | apply And.intro | split) <;> (try heme_products)))
macro "heme_facts" : tactic => `(tactic| (heme_open; (try heme_quotients); (repeat' first | apply And.intro | apply Heme.both) <;> intros))
open Lean Elab Tactic Meta in
-- Two calls of one function are equal if their arguments are. Look for pairs
-- of calls whose arguments arithmetic can show to be equal.
elab "heme_same" : tactic => do
  let calls ← withMainContext do
    let mut types := #[← instantiateMVars (← getMainTarget)]
    for decl in ← getLCtx do
      unless decl.isImplementationDetail do types := types.push (← instantiateMVars decl.type)
    let found ← IO.mkRef (#[] : Array Expr)
    for type in types do
      type.forEach fun e => do
        if let .const (.str .anonymous s) _ := e.getAppFn then
          if s.startsWith "fn." && e.getAppNumArgs > 0 && !e.hasLooseBVars && !(← found.get).contains e then found.modify (·.push e)
    return (← found.get)[:8].toArray
  let mut tried : Array (Expr × Expr) := #[]
  for a in calls do
    for b in calls do
      if a.getAppFn == b.getAppFn && a != b && a.getAppNumArgs == b.getAppNumArgs then
        for (x, y) in a.getAppArgs.zip b.getAppArgs do
          if x != y && !tried.contains (x, y) && tried.size < 12 then
            tried := (tried.push (x, y)).push (y, x)
            withMainContext do
              let type ← inferType x
              if type.isConstOf ``Int32 || type.isConstOf ``Int64 then
                let x ← Term.exprToSyntax x
                let y ← Term.exprToSyntax y
                evalTactic (← `(tactic| try (have : $x = $y := by attempt grind)))
open Lean Elab Tactic Meta in
-- State what each loop guarantees, and name its result.
elab "heme_loops" : tactic => do
  let mut again := true
  while again do
    again := false
    let found ← withMainContext do
      return (← instantiateMVars (← getMainTarget)).find? fun e =>
        !e.hasLooseBVars && match e.getAppFn with
          | .const (.str .anonymous s) _ => s.startsWith "loop." && e.isApp
          | _ => false
    if let some e := found then
      let .const (.str .anonymous s) _ := e.getAppFn | throwError "no loop"
      again := true
      withMainContext do
        let term ← Term.exprToSyntax e
        let spec ← Term.exprToSyntax (mkAppN (mkConst (.str .anonymous (s ++ ".spec"))) e.getAppArgs)
        evalTactic (← `(tactic| (have := $spec; generalize $term = r at *)))
open Lean Elab Tactic Meta in
-- Two indices may name the same element. Look at both cases.
elab "heme_meet" : tactic => do
  let pairs ← withMainContext do
    let indices := fun (type : Expr) => do
      let found ← IO.mkRef (#[] : Array Expr)
      type.forEach fun e => do
        if e.isAppOfArity ``Heme.Arr.at' 3 && e.appArg!.isFVar && !(← found.get).contains e.appArg! then found.modify (·.push e.appArg!)
      found.get
    let goal ← indices (← instantiateMVars (← getMainTarget))
    let mut known := goal
    for decl in ← getLCtx do
      unless decl.isImplementationDetail do
        for i in ← indices (← instantiateMVars decl.type) do
          unless known.contains i do known := known.push i
    let mut pairs := #[]
    for i in [0:goal.size] do
      for j in [i+1:known.size] do
        if pairs.size < 3 then pairs := pairs.push (goal[i]!, known[j]!)
    return pairs
  if pairs.isEmpty then throwError "no indices"
  for (x, y) in pairs do
    evalTactic (← `(tactic| all_goals by_cases $(← withMainContext <| Term.exprToSyntax x) = $(← withMainContext <| Term.exprToSyntax y)))
