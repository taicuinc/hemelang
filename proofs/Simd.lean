/-
The native float store optimization in src/llvm/simd.rs.
After the runtime range and alias guards, a lane can read the old value at
its own index and immutable inputs. Model its entire scalar expression as
one arbitrary function of those two arguments. No floating point identity
(such as reassociation, or equivalence of fused operations) is assumed.
-/
namespace Heme.Simd

variable {α : Type}

abbrev State (α : Type) := Nat → α
abbrev Op (α : Type) := Nat → α → α

-- Simultaneous store of width consecutive results, all read from xs.
def store (op : Op α) (first width : Nat) (xs : State α) : State α :=
  fun j => if first ≤ j ∧ j < first + width then op j (xs j) else xs j

theorem empty (op : Op α) (i : Nat) (xs : State α) : store op i 0 xs = xs := by
  funext j
  unfold store
  split <;> first | rfl | omega

theorem consecutive (op : Op α) (i a b : Nat) (xs : State α) :
    store op (i+a) b (store op i a xs) = store op i (a+b) xs := by
  funext j
  unfold store
  repeat' first | rfl | omega | split

-- Iterating this loop at width one is the ordinary scalar loop.
def groups (op : Op α) (width : Nat) : Nat → Nat → State α → State α
  | 0, _, xs => xs
  | k+1, i, xs => groups op width k (i+width) (store op i width xs)

theorem groups_correct (op : Op α) (width count first : Nat) (xs : State α) :
    groups op width count first xs = store op first (width*count) xs := by
  induction count generalizing first xs with
  | zero => simp [groups, empty]
  | succ k ih =>
    rw [groups, ih, consecutive, Nat.mul_succ, Nat.add_comm width]

def vectorized (op : Op α) (width n i : Nat) (xs : State α) : State α :=
  let k := n / width
  let bulk := width * k
  let out := groups op width k i xs
  groups op 1 (n - bulk) (i + bulk) out

theorem equivalent (op : Op α) (width n i : Nat) (xs : State α) :
    vectorized op width n i xs = groups op 1 n i xs := by
  have h := Nat.div_add_mod n width
  unfold vectorized
  dsimp only
  rw [groups_correct, groups_correct, Nat.one_mul, consecutive, groups_correct, Nat.one_mul,
      Nat.add_sub_of_le (show width*(n/width) ≤ n by omega)]

-- The emitted loop processes exactly the full groups and passes the first
-- uncovered index to the original checked scalar loop.
theorem full_groups (width n : Nat) (pos : 0 < width) :
    width * (n/width) ≤ n ∧ n - width * (n/width) < width := by
  have h := Nat.div_add_mod n width
  have m := Nat.mod_lt n pos
  omega

-- A versioned access has already passed the signed bounds check for the
-- whole interval. Every active lane and every tail access inherits it.
theorem lane_in_bounds (width n base len group lane : Nat)
    (range : base+n ≤ len) (active : group < n/width) (valid : lane < width) :
    base + width * group + lane < len := by
  have h := Nat.mul_le_mul_left width active
  rw [Nat.mul_succ] at h
  have d := Nat.div_add_mod n width
  omega

end Heme.Simd

def main : IO Unit := do
  for width in [8,16] do
    for n in [0:74] do
      let bulk := width * (n / width)
      IO.println s!"{width} {n} {bulk} {n-bulk}"
