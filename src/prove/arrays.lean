-- An array is its length and what it holds at each index. Every access comes
-- with a proof that the index is in range, so what the function says outside
-- the range never matters.
structure Heme.Arr (T : Type) where
  len : Int32
  at' : Int32 → T
  small : 0 ≤ len
theorem Heme.Arr.nonneg {T : Type} (a : Heme.Arr T) : 0 ≤ a.len := a.small
grind_pattern Heme.Arr.nonneg => a.len
def Heme.Arr.set {T : Type} (a : Heme.Arr T) (i : Int32) (v : T) : Heme.Arr T := ⟨a.len, fun j => if j = i then v else a.at' j, a.small⟩
def Heme.Arr.make {T : Type} (n : Int32) (v : T) (h : 0 ≤ n) : Heme.Arr T := ⟨n, fun _ => v, h⟩
@[simp, grind =] theorem Heme.Arr.len_set {T : Type} (a : Heme.Arr T) (i : Int32) (v : T) : (a.set i v).len = a.len := rfl
@[simp, grind =] theorem Heme.Arr.at_set {T : Type} (a : Heme.Arr T) (i j : Int32) (v : T) : (a.set i v).at' j = if j = i then v else a.at' j := rfl
@[simp, grind =] theorem Heme.Arr.len_make {T : Type} (n : Int32) (v : T) (h : 0 ≤ n) : (Heme.Arr.make n v h).len = n := rfl
@[simp, grind =] theorem Heme.Arr.at_make {T : Type} (n i : Int32) (v : T) (h : 0 ≤ n) : (Heme.Arr.make n v h).at' i = v := rfl
