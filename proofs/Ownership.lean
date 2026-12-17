/-
Projection rules of src/compiler/ownership.rs. A path starts at one live
binding and extends through uniquely named fields or tuple components.
The type checker chooses bindings, types, scopes and projections. This
model assumes those choices and the set of reachable branches are correct.
-/
namespace Heme.Ownership

abbrev Path := List Nat
abbrev Moves := List Path

def overlap (p q : Path) : Bool :=
  p.isPrefixOf q || q.isPrefixOf p

def blocked (paths : Moves) (p : Path) : Bool :=
  paths.any (overlap p)

def restores (entry after : Moves) : Bool :=
  after.all fun p => entry.any fun ancestor => ancestor.isPrefixOf p

theorem overlap_iff (p q : Path) :
    overlap p q = true ↔ p <+: q ∨ q <+: p := by
  simp only [overlap, Bool.or_eq_true, List.isPrefixOf_iff_prefix]

-- A move prevents another move of that value, an ancestor or a descendant.
theorem move_blocks (p q : Path) (steps : Moves) (h : p <+: q ∨ q <+: p) :
    blocked (p :: steps) q = true := by
  exact List.any_eq_true.mpr ⟨p, by simp, (overlap_iff q p).mpr h.symm⟩

-- Every path below a different sibling stays independent of this move.
theorem siblings (a b : Nat) (ha : a ≠ b) (p q : Path) (steps : Moves) :
    blocked ((a :: p) :: steps) (b :: q) = blocked steps (b :: q) := by
  have disjoint : overlap (b :: q) (a :: p) ≠ true := by
    intro h
    rcases (overlap_iff _ _).mp h with ⟨s, hs⟩ | ⟨s, hs⟩
    · exact ha (List.cons.inj hs).1.symm
    · exact ha (List.cons.inj hs).1
  simp [blocked, disjoint]

-- Union of the moved paths on two reachable exits. The same disjunction
-- accounts for existing moves and outstanding reader loans before a write.
theorem join (left right : Moves) (p : Path) :
    blocked (left ++ right) p = (blocked left p || blocked right p) := by
  exact List.any_append

theorem both_available (left right : Moves) (p : Path) :
    blocked (left ++ right) p = false ↔
    blocked left p = false ∧ blocked right p = false := by
  simp [join]

-- No value from a branch ending in return can reach the next statement.
-- Break and continue traverse a separate edge to the exit or loop head.
def merge : Option Moves → Option Moves → Option Moves
  | none, ys => ys
  | xs, none => xs
  | some xs, some ys => some (xs ++ ys)

def available (exit : Option Moves) (p : Path) : Bool :=
  !(blocked (exit.getD []) p)

theorem reachable_exits (left right : Option Moves) (p : Path) :
    available (merge left right) p = (available left p && available right p) := by
  cases left <;> cases right <;> simp [available, merge, blocked, List.any_append]

-- A loop may restore a whole value and move a smaller part of it.
-- On a checked back edge, every path usable at entry remains usable.
theorem loop_preserves (entry after : Moves) (p : Path)
    (edge : restores entry after = true) (usable : blocked entry p = false) :
    blocked after p = false := by
  cases hit : blocked after p
  · rfl
  obtain ⟨q, member, clash⟩ := List.any_eq_true.mp hit
  obtain ⟨a, saved, ancestor⟩ := List.any_eq_true.mp (List.all_eq_true.mp edge q member)
  have before := List.isPrefixOf_iff_prefix.mp ancestor
  have earlier : overlap p a = true := by
    apply (overlap_iff p a).mpr
    rcases (overlap_iff p q).mp clash with h | h
    · exact List.prefix_or_prefix_of_prefix h before
    · exact Or.inr (before.trans h)
  have : blocked entry p = true := List.any_eq_true.mpr ⟨a, saved, earlier⟩
  simp [usable] at this

-- Induction covers zero or arbitrarily many successful iterations.
inductive Iterations : Moves → Moves → Prop where
  | zero (s : Moves) : Iterations s s
  | step {s t u : Moves} : Iterations s t → restores t u = true → Iterations s u

theorem any_iterations {s u : Moves} (loop : Iterations s u) (p : Path)
    (available : blocked s p = false) : blocked u p = false := by
  induction loop with
  | zero => exact available
  | step _ edge ih => exact loop_preserves _ _ p edge ih

-- Six paths in a record with a nested tuple, including the whole owner.
def places : List Path := [[], [0], [1], [1, 0], [1, 1], [2]]

end Heme.Ownership

open Heme.Ownership in
def main : IO Unit := do
  for (a, left) in places.zipIdx do
    for (b, right) in places.zipIdx do
      for (p, path) in places.zipIdx do
        let canTake := available (merge (some [a]) (some [b])) p
        let fallsThrough := available (merge none (some [b])) p
        IO.println s!"{left} {right} {path} {canTake} {restores [a] [b]} {!(overlap a b)} {fallsThrough}"
