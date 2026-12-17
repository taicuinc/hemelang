/-
Arithmetic used by the Heme bootstrap compiler in src/compiler/affine.rs.
Only Lean's Init library is needed. All accumulator operations wrap, including
the intermediate products used to compose two steps.
-/
namespace Heme.Affine

variable {w : Nat}

def step (a b x : BitVec w) : BitVec w := x * a + b

def scalar (a b : BitVec w) : Nat → BitVec w → BitVec w
  | 0, x => x
  | n + 1, x => scalar a b n (step a b x)

theorem square (a b x : BitVec w) :
    step (a * a) (b * a + b) x = step a b (step a b x) := by
  simp only [step, BitVec.add_mul, BitVec.mul_assoc, BitVec.add_assoc]

theorem pairs (a b : BitVec w) (n : Nat) (x : BitVec w) :
    scalar (a * a) (b * a + b) n x = scalar a b (2 * n) x := by
  induction n generalizing x with
  | zero => rfl
  | succ n ih =>
    rw [Nat.mul_succ, scalar, square, ih]
    rfl

theorem additive (b x : BitVec w) (n : Nat) :
    scalar 1 b n x = x + b * BitVec.ofNat w n := by
  induction n generalizing x with
  | zero => simp [scalar]
  | succ n ih =>
    rw [scalar, ih, BitVec.ofNat_add, BitVec.mul_add]
    simp only [step, BitVec.ofNat_eq_ofNat, BitVec.mul_one, BitVec.add_assoc]
    rw [BitVec.add_comm b]

private theorem half (n : BitVec 32) : (n >>> 1).toNat = n.toNat / 2 := by
  rw [BitVec.toNat_ushiftRight, Nat.shiftRight_eq_div_pow]

-- The loop also has a data-independent upper bound on the number of rounds.
def finishesIn : Nat → BitVec 32 → Prop
  | 0, n => n = 0#32
  | k + 1, n => n = 0#32 ∨ finishesIn k (n >>> 1)

theorem jump_budget (n : BitVec 32) : finishesIn 32 n := by
  have fits (k : Nat) (v : BitVec 32) (h : v.toNat < 2^k) : finishesIn k v := by
    induction k generalizing v with
    | zero =>
      rw [finishesIn, BitVec.toNat_eq, BitVec.toNat_zero]
      omega
    | succ k ih =>
      rw [finishesIn]
      right
      apply ih
      rw [half]
      rw [Nat.pow_succ] at h
      omega
  exact fits 32 n n.isLt

-- The high bit of the trip count is data. The shift must be logical even
-- when the signed representation of the difference is negative.
def jump (a b x : BitVec w) (n : BitVec 32) : BitVec w :=
  if n = 0#32 then x else
    jump (a * a) (b * a + b) (if n &&& 1#32 = 0#32 then x else step a b x) (n >>> 1)
termination_by n.toNat
decreasing_by
  rename_i h
  rw [half]
  rw [BitVec.toNat_eq, BitVec.toNat_zero] at h
  omega

theorem jump_correct (a b x : BitVec w) (n : BitVec 32) :
    jump a b x n = scalar a b n.toNat x := by
  rw [jump]
  split
  · subst n
    rfl
  · rw [jump_correct, pairs, half]
    split
    · rename_i even
      rw [BitVec.toNat_eq, BitVec.toNat_and, BitVec.toNat_one (by decide),
          Nat.and_one_is_mod, BitVec.toNat_zero] at even
      rw [show 2 * (n.toNat / 2) = n.toNat by omega]
    · rename_i odd
      rw [BitVec.toNat_eq, BitVec.toNat_and, BitVec.toNat_one (by decide),
          Nat.and_one_is_mod, BitVec.toNat_zero] at odd
      rw [← scalar, show (2 * (n.toNat / 2)).succ = n.toNat by omega]
termination_by n.toNat
decreasing_by
  rename_i h
  rw [half]
  rw [BitVec.toNat_eq, BitVec.toNat_zero] at h
  omega

theorem trip_count (i stop : BitVec 32) (h : i.toInt < stop.toInt) :
    (stop - i).toNat = (stop.toInt - i.toInt).toNat := by
  rw [BitVec.toNat_sub]
  have hi := i.isLt
  have hs := stop.isLt
  simp only [BitVec.toInt_eq_toNat_cond] at *
  split <;> split <;> omega

theorem increment (i stop : BitVec 32) (h : i.toInt < stop.toInt) :
    (i + 1).toInt = i.toInt + 1 := by
  have hi := BitVec.le_toInt i
  have hs := BitVec.toInt_lt (x := stop)
  rw [BitVec.toInt_add, show (1 : BitVec 32).toInt = 1 by decide, Int.bmod_eq_of_le] <;> omega

-- Execution rules for "while i < stop { x = x * a + b; i += 1; }".
-- The outcome includes the counter, which the next statement may read.
inductive Runs (a b : BitVec w) (stop : BitVec 32) :
    BitVec 32 → BitVec w → (BitVec 32 × BitVec w) → Prop where
  | done {i x} : ¬i.toInt < stop.toInt → Runs a b stop i x (i, x)
  | more {i x out} : i.toInt < stop.toInt →
      Runs a b stop (i + 1) (step a b x) out → Runs a b stop i x out

theorem run_scalar (a b x : BitVec w) (i stop : BitVec 32) (n : Nat)
    (h : i.toInt + ↑n = stop.toInt) :
    Runs a b stop i x (stop, scalar a b n x) := by
  induction n generalizing i x with
  | zero =>
    have eq : i = stop := BitVec.toInt_inj.mp (by omega)
    subst i
    exact .done (by omega)
  | succ n ih =>
    have lt : i.toInt < stop.toInt := by omega
    apply Runs.more lt
    apply ih
    rw [increment i stop lt]
    omega

def fast (a b x : BitVec w) (i stop : BitVec 32) : BitVec 32 × BitVec w :=
  if i.toInt < stop.toInt then
    let n := stop - i
    (stop, if a = 1 then x + b * BitVec.ofNat w n.toNat else jump a b x n)
  else (i, x)

theorem fast_correct (a b x : BitVec w) (i stop : BitVec 32) :
    Runs a b stop i x (fast a b x i stop) := by
  unfold fast
  split
  · rename_i h
    have count := trip_count i stop h
    have result := run_scalar a b x i stop (stop - i).toNat (by omega)
    dsimp only
    split
    · subst a
      rw [← additive]
      exact result
    · rw [jump_correct]
      exact result
  · exact .done (by assumption)

-- For a 64-bit additive accumulator, widen both signed endpoints *before*
-- subtraction. Widening their wrapped difference would sign-extend it.
theorem wide_count (i stop : BitVec 32) (h : i.toInt < stop.toInt) :
    BitVec.ofInt 64 stop.toInt - BitVec.ofInt 64 i.toInt =
      BitVec.ofNat 64 (stop - i).toNat := by
  rw [trip_count i stop h, ← BitVec.ofInt_natCast, Int.toNat_of_nonneg (by omega),
      BitVec.sub_eq_add_neg, Int.sub_eq_add_neg, BitVec.ofInt_add, BitVec.ofInt_neg]

-- A sum over consecutive counters can use one multiplication for the
-- triangular term. Its product can exceed signed i64, so halve it with >>>.
def series (first : BitVec w) : Nat → BitVec w
  | 0 => 0
  | n + 1 => first + series (first + 1) n

theorem series_correct (first : BitVec w) (n : Nat) :
    series first n =
      first * BitVec.ofNat w n + BitVec.ofNat w (n * (n - 1) / 2) := by
  induction n generalizing first with
  | zero => simp [series]
  | succ n ih =>
    have mul : n * n = n * (n - 1) + n := by
      cases n with
      | zero => rfl
      | succ k => rw [Nat.succ_sub_one, ← Nat.mul_succ]
    have tri : (n + 1) * (n + 1 - 1) / 2 = n + n * (n - 1) / 2 := by
      rw [Nat.succ_sub_one, Nat.succ_mul, mul]
      omega
    rw [series, ih, tri, BitVec.ofNat_add, BitVec.ofNat_add,
        BitVec.add_mul, BitVec.mul_add]
    simp only [BitVec.ofNat_eq_ofNat, BitVec.mul_one, BitVec.one_mul, BitVec.add_assoc]
    rw [← BitVec.add_assoc first, BitVec.add_comm first, BitVec.add_assoc]

theorem triangle (n : Nat) (pos : 0 < n) (lt : n < 2^32) :
    (BitVec.ofNat 64 n * (BitVec.ofNat 64 n - 1)) >>> 1 =
      BitVec.ofNat 64 (n * (n - 1) / 2) := by
  have bound : n * (n-1) < 2^64 :=
    Nat.mul_lt_mul_of_lt_of_lt (c := 2^32) (d := 2^32) lt (by omega)
  have prev : (BitVec.ofNat 64 n - 1).toNat = n - 1 := by
    rw [BitVec.toNat_sub, BitVec.toNat_ofNat, show (1 : BitVec 64).toNat = 1 by decide]
    omega
  rw [BitVec.toNat_eq, BitVec.toNat_ushiftRight, Nat.shiftRight_eq_div_pow,
      BitVec.toNat_mul, prev, BitVec.toNat_ofNat, BitVec.toNat_ofNat,
      Nat.mod_eq_of_lt (show n < 2^64 by omega), Nat.mod_eq_of_lt bound]
  omega

theorem narrow_series (i : BitVec 64) (n : Nat) :
    (series i n).setWidth 32 = series (i.setWidth 32) n := by
  induction n generalizing i with
  | zero => rfl
  | succ n ih =>
    rw [series, BitVec.setWidth_add _ _ (by decide), ih, series,
        BitVec.setWidth_add _ _ (by decide)]
    rfl

def rangeSum (i stop : BitVec 32) : BitVec 64 :=
  if i.toInt < stop.toInt then
    let start := BitVec.ofInt 64 i.toInt
    let n := BitVec.ofInt 64 stop.toInt - start
    start * n + ((n * (n - 1)) >>> 1)
  else 0

theorem range_sum_correct (i stop : BitVec 32) :
    rangeSum i stop = series (BitVec.ofInt 64 i.toInt) (stop.toInt - i.toInt).toNat ∧
    (rangeSum i stop).setWidth 32 = series i (stop.toInt - i.toInt).toNat := by
  have cast : (BitVec.ofInt 64 i.toInt).setWidth 32 = i := by
    rw [BitVec.toNat_eq, BitVec.toNat_setWidth, BitVec.toNat_ofInt, BitVec.toInt_eq_toNat_cond]
    have hx := i.isLt
    split <;> omega
  suffices h : rangeSum i stop =
      series (BitVec.ofInt 64 i.toInt) (stop.toInt - i.toInt).toNat from
    ⟨h, by rw [h, narrow_series, cast]⟩
  unfold rangeSum
  split
  · rename_i lt
    have count := trip_count i stop lt
    dsimp only
    rw [wide_count i stop lt, ← count, series_correct,
        triangle (stop-i).toNat (by omega) (stop-i).isLt]
  · rw [show (stop.toInt - i.toInt).toNat = 0 by omega]
    rfl

-- Integrate a linear expression in the induction variable. The multiplier,
-- bias and initial accumulator may be arbitrary runtime bit patterns.
def accumulate (subtract : Bool) (x t : BitVec w) :=
  if subtract then x - t else x + t

def successive (subtract : Bool) (a b : BitVec w) : Nat → BitVec w → BitVec w → BitVec w
  | 0, _, x => x
  | n+1, i, x => successive subtract a b n (i+1) (accumulate subtract x (i*a+b))

theorem linear_sum (subtract : Bool) (a b i x : BitVec w) (n : Nat) :
    successive subtract a b n i x =
      accumulate subtract x (series i n * a + BitVec.ofNat w n * b) := by
  have combine (y p q : BitVec w) :
      accumulate subtract (accumulate subtract y p) q = accumulate subtract y (p+q) := by
    cases subtract
    · exact BitVec.add_assoc y p q
    · exact BitVec.sub_sub y p q
  induction n generalizing i x with
  | zero => cases subtract <;> simp [successive, series, accumulate]
  | succ n ih =>
    rw [successive, ih, combine, series, BitVec.add_mul, BitVec.ofNat_add,
        BitVec.add_mul, ← BitVec.ofNat_eq_ofNat, BitVec.one_mul]
    have swap (p q : BitVec w) : b + (p + q) = p + (q + b) := by
      rw [BitVec.add_comm b, BitVec.add_assoc]
    simp only [BitVec.add_assoc, swap]

def linear32 (subtract : Bool) (i stop x a b : BitVec 32) :=
  if i.toInt < stop.toInt then
    let count := BitVec.ofInt 64 stop.toInt - BitVec.ofInt 64 i.toInt
    accumulate subtract x ((rangeSum i stop).setWidth 32 * a + count.setWidth 32 * b)
  else x

def linear64 (subtract : Bool) (i stop : BitVec 32) (x a b : BitVec 64) :=
  if i.toInt < stop.toInt then
    let count := BitVec.ofInt 64 stop.toInt - BitVec.ofInt 64 i.toInt
    accumulate subtract x (rangeSum i stop * a + count * b)
  else x

theorem linear32_correct (subtract : Bool) (i stop x a b : BitVec 32) :
    linear32 subtract i stop x a b =
      successive subtract a b (stop.toInt - i.toInt).toNat i x := by
  unfold linear32
  split
  · rename_i h
    dsimp only
    rw [wide_count i stop h, BitVec.setWidth_ofNat_of_le (by decide),
        trip_count i stop h, (range_sum_correct i stop).2, linear_sum]
  · rw [show (stop.toInt - i.toInt).toNat = 0 by omega]
    rfl

theorem linear64_correct (subtract : Bool) (i stop : BitVec 32) (x a b : BitVec 64) :
    linear64 subtract i stop x a b =
      successive subtract a b (stop.toInt - i.toInt).toNat (BitVec.ofInt 64 i.toInt) x := by
  unfold linear64
  split
  · rename_i h
    dsimp only
    rw [wide_count i stop h, trip_count i stop h, (range_sum_correct i stop).1, linear_sum]
  · rw [show (stop.toInt - i.toInt).toNat = 0 by omega]
    rfl

-- The discrete difference of a cube is 1 + 3*(i + i*i). Odd 3 has
-- an inverse modulo 2^64, so the wrap of all intermediate cubes is harmless.
def cube (x : BitVec w) := x*x*x

def three : BitVec w := 1+1+1

def squares (first : BitVec w) : Nat → BitVec w
  | 0 => 0
  | n+1 => first*first + squares (first+1) n

theorem cube_step (x : BitVec w) :
    cube (x+1) = cube x + 1 + (x + x*x)*three := by
  simp only [cube, three, BitVec.add_mul, BitVec.mul_add, BitVec.ofNat_eq_ofNat,
    BitVec.one_mul, BitVec.mul_one]
  ac_rfl

theorem telescope (i : BitVec w) (n : Nat) :
    cube (i + BitVec.ofNat w n) =
      ((squares i n + series i n)*three + BitVec.ofNat w n) + cube i := by
  induction n generalizing i with
  | zero => simp [squares, series]
  | succ n ih =>
    have nx : i + BitVec.ofNat w (n + 1) = i + 1 + BitVec.ofNat w n := by
      rw [BitVec.ofNat_add, BitVec.add_comm (BitVec.ofNat w n), BitVec.add_assoc]
      rfl
    rw [nx, ih, cube_step, squares, series, BitVec.ofNat_add]
    simp only [BitVec.ofNat_eq_ofNat, BitVec.add_mul]
    ac_rfl

def inverse : BitVec 64 := 0xaaaaaaaaaaaaaaab

theorem square_formula (i : BitVec 64) (n : Nat) :
    ((cube (i + BitVec.ofNat 64 n) - cube i - BitVec.ofNat 64 n) * inverse) -
      series i n = squares i n := by
  rw [telescope, BitVec.add_sub_cancel, BitVec.add_sub_cancel, BitVec.mul_assoc,
      show (three : BitVec 64)*inverse = 1#64 by decide, BitVec.mul_one, BitVec.add_sub_cancel]

theorem narrow_squares (i : BitVec 64) (n : Nat) :
    (squares i n).setWidth 32 = squares (i.setWidth 32) n := by
  induction n generalizing i with
  | zero => rfl
  | succ n ih =>
    rw [squares, BitVec.setWidth_add _ _ (by decide), BitVec.setWidth_mul _ _ (by decide),
        ih, squares, BitVec.setWidth_add _ _ (by decide)]
    rfl

def squareSum (i stop : BitVec 32) : BitVec 64 :=
  if i.toInt < stop.toInt then
    let first := BitVec.ofInt 64 i.toInt
    let last := BitVec.ofInt 64 stop.toInt
    let count := last - first
    (cube last - cube first - count) * inverse - rangeSum i stop
  else 0

theorem square_sum_correct (i stop : BitVec 32) :
    squareSum i stop = squares (BitVec.ofInt 64 i.toInt) (stop.toInt - i.toInt).toNat ∧
    (squareSum i stop).setWidth 32 = squares i (stop.toInt - i.toInt).toNat := by
  have cast : (BitVec.ofInt 64 i.toInt).setWidth 32 = i := by
    rw [BitVec.toNat_eq, BitVec.toNat_setWidth, BitVec.toNat_ofInt, BitVec.toInt_eq_toNat_cond]
    have hx := i.isLt
    split <;> omega
  suffices h : squareSum i stop =
      squares (BitVec.ofInt 64 i.toInt) (stop.toInt - i.toInt).toNat from
    ⟨h, by rw [h, narrow_squares, cast]⟩
  unfold squareSum
  split
  · rename_i lt
    dsimp only
    have sum := square_formula (BitVec.ofInt 64 i.toInt) (stop.toInt - i.toInt).toNat
    rw [← (range_sum_correct i stop).1, ← trip_count i stop lt,
        ← wide_count i stop lt, BitVec.add_comm (BitVec.ofInt 64 i.toInt),
        BitVec.sub_add_cancel, trip_count i stop lt] at sum
    exact sum
  · rw [show (stop.toInt - i.toInt).toNat = 0 by omega]
    rfl

-- Eight consecutive inputs, in source order. The coefficients are computed
-- at compile time. The independent terms can be evaluated in parallel.
def batch (a x b0 b1 b2 b3 b4 b5 b6 b7 : BitVec w) :=
  x * a^8 + (((b0 * a^7 + b1 * a^6) + (b2 * a^5 + b3 * a^4)) +
             ((b4 * a^3 + b5 * a^2) + (b6 * a + b7)))

theorem batch_correct (a x b0 b1 b2 b3 b4 b5 b6 b7 : BitVec w)
    (tail : List (BitVec w)) :
    ([b0, b1, b2, b3, b4, b5, b6, b7] ++ tail).foldl (fun v b => step a b v) x =
      tail.foldl (fun v b => step a b v) (batch a x b0 b1 b2 b3 b4 b5 b6 b7) := by
  rw [List.foldl_append]
  congr 1
  simp only [List.foldl_cons, List.foldl_nil, batch, step, BitVec.pow_succ,
             BitVec.pow_zero, BitVec.one_mul, BitVec.add_mul, BitVec.mul_assoc,
             BitVec.add_assoc]

-- LLVM keeps independent lanes across groups. At the end each lane is
-- weighted once by the power corresponding to its position in the group.
def weighted (a : BitVec w) : List (BitVec w) → BitVec w
  | [] => 0
  | x :: xs => x * a^xs.length + weighted a xs

theorem fold_weighted (a x : BitVec w) (xs : List (BitVec w)) :
    xs.foldl (fun v b => step a b v) x = x * a^xs.length + weighted a xs := by
  induction xs generalizing x with
  | nil => simp [weighted]
  | cons b bs ih =>
    rw [List.foldl_cons, ih, weighted, List.length_cons, BitVec.pow_succ, step,
        BitVec.add_mul, BitVec.mul_assoc, BitVec.mul_comm a (a ^ bs.length), BitVec.add_assoc]

theorem seed (a x : BitVec w) (n : Nat) :
    weighted a (List.replicate n 0 ++ [x]) = x := by
  induction n with
  | zero => simp [weighted]
  | succ n ih =>
    simp [List.replicate_succ, weighted]
    exact ih

def update (scale : BitVec w) (lanes input : List (BitVec w)) :=
  List.zipWith (fun x b => x * scale + b) lanes input

theorem weighted_update (a scale : BitVec w) (lanes input : List (BitVec w))
    (len : lanes.length = input.length) :
    weighted a (update scale lanes input) =
    weighted a lanes * scale + weighted a input := by
  induction lanes generalizing input with
  | nil =>
    have : input = [] := by simpa using len.symm
    subst input
    simp [weighted, update]
  | cons x xs ih =>
    cases input with
    | nil => simp at len
    | cons b bs =>
      simp only [List.length_cons, Nat.succ.injEq] at len
      have size : (update scale xs bs).length = bs.length := by simp [update, len]
      change weighted a ((x * scale + b) :: update scale xs bs) = _
      rw [weighted, size, ih bs len, weighted, weighted, len,
          BitVec.add_mul, BitVec.add_mul, BitVec.mul_assoc,
          BitVec.mul_comm scale (a ^ bs.length), ← BitVec.mul_assoc]
      simp only [BitVec.add_assoc]
      rw [← BitVec.add_assoc (b * a ^ bs.length),
          BitVec.add_comm (b * a ^ bs.length) (weighted a xs * scale), BitVec.add_assoc]

-- A group can be replaced in front of any suffix, including another group.
theorem lanes_correct (a : BitVec w) (lanes input tail : List (BitVec w))
    (len : lanes.length = input.length) :
    (input ++ tail).foldl (fun v b => step a b v) (weighted a lanes) =
    tail.foldl (fun v b => step a b v) (weighted a (update (a^input.length) lanes input)) := by
  rw [List.foldl_append, fold_weighted a (weighted a lanes) input, weighted_update a _ _ _ len]

theorem groups_correct (a : BitVec w) (width : Nat) (lanes : List (BitVec w))
    (groups : List (List (BitVec w))) (tail : List (BitVec w))
    (size : lanes.length = width) (full : ∀ g ∈ groups, g.length = width) :
    (groups.flatten ++ tail).foldl (fun v b => step a b v) (weighted a lanes) =
      tail.foldl (fun v b => step a b v)
        (weighted a (groups.foldl (update (a^width)) lanes)) := by
  induction groups generalizing lanes with
  | nil => rfl
  | cons g gs ih =>
    have len := full g (by simp)
    rw [List.flatten_cons, List.append_assoc, lanes_correct a lanes g _
        (size.trans len.symm), len, List.foldl_cons]
    exact ih _ (by simp [update, size, len]) (fun t h => full t (by simp [h]))

-- Includes the first group (where only the last lane holds x), every
-- complete group after it, and the scalar remainder.
theorem vector_correct (a x : BitVec w) (n : Nat)
    (groups : List (List (BitVec w))) (tail : List (BitVec w))
    (full : ∀ g ∈ groups, g.length = n + 1) :
    (groups.flatten ++ tail).foldl (fun v b => step a b v) x =
      tail.foldl (fun v b => step a b v)
        (weighted a (groups.foldl (update (a^(n+1))) (List.replicate n 0 ++ [x]))) := by
  rw [← groups_correct a (n+1) _ groups tail (by simp) full, seed]

-- A group can only start in a nonempty signed range that fits the collection.
-- Both the group end and every actual i32 subscript are representable.
theorem batch_bounds (i stop len width lane : BitVec 32)
    (lo : 0 ≤ i.toInt) (entered : i.toInt < stop.toInt)
    (hi : stop.toInt ≤ len.toInt) (full : i.toInt ≤ (stop - width).toInt)
    (start : 0 ≤ lane.toInt) (offset : lane.toInt < width.toInt) :
    0 ≤ (i + lane).toInt ∧ (i + lane).toInt < len.toInt ∧
    (i + width).toInt = i.toInt + width.toInt ∧ (i + width).toInt ≤ stop.toInt := by
  have hs := BitVec.toInt_lt (x := stop)
  have hw := BitVec.toInt_lt (x := width)
  rw [BitVec.toInt_sub, Int.bmod_eq_of_le] at full
  · rw [BitVec.toInt_add, Int.bmod_eq_of_le, BitVec.toInt_add, Int.bmod_eq_of_le] <;> omega
  · omega
  · omega

end Heme.Affine

-- The integration test runs these same inputs in both WebAssembly targets.
-- A normal compiler build has no Lean dependency.
open Heme.Affine in
def main : IO Unit := do
  let endpoints : List (Int × Int) := [
    (0, 0), (9, -3), (-8, -7), (-32, 37), (-2147483648, -1),
    (-2147483648, 0), (-2147483648, 2147483646), (-2147483648, 2147483647)]
  let cases : List (Int × Int × Int) := [
    (11, 1664525, 1013904223), (10009, 0, -1), (-7, 1, 7),
    (2147483647, -1, -2147483648), (-2147483648, -101, 2147483647),
    (9223372036854775807, 6364136223846793005, -9223372036854775808)]
  for (lo, hi) in endpoints do
    for (x, a, b) in cases do
      let i := BitVec.ofInt 32 lo
      let stop := BitVec.ofInt 32 hi
      let expected (w : Nat) :=
        (fast (BitVec.ofInt w a) (BitVec.ofInt w b) (BitVec.ofInt w x) i stop).2.toInt
      let sum := fast 1 (BitVec.ofInt 64 b) (BitVec.ofInt 64 x) i stop
      let add := linear32 false i stop (BitVec.ofInt 32 x) (BitVec.ofInt 32 a) (BitVec.ofInt 32 b)
      let sub := linear64 true i stop (BitVec.ofInt 64 x) (BitVec.ofInt 64 a) (BitVec.ofInt 64 b)
      IO.println s!"{lo} {hi} {x} {a} {b} {expected 32} {expected 64} {sum.2.toInt} {sum.1.toInt} {(rangeSum i stop).toInt} {add.toInt} {sub.toInt} {(squareSum i stop).toInt}"
  -- Compare grouped loads with the source-order recurrence, including every
  -- width-eight and width-32 tail and both zero and non-ASCII input bytes.
  for n in [0:103] do
    let bytes := (List.range n).map (fun i => BitVec.ofNat 32 ((i * 127) % 256))
    let digest := bytes.foldl (fun x b => step 31 b x) (-83)
    IO.println s!"{n} {digest.toInt}"
