import Std.Tactic.BVDecide

/-
The native byte counters in src/runtime/byte_scan.ll and src/native.rs.
Model a match as one and a mismatch as zero at the original byte index.
In a batch, each lane adds one comparison per vector before widening and
horizontal reduction. A scalar loop covers any remaining bytes.
-/
namespace Heme.ByteCount

abbrev I32 := BitVec 32

def nonempty (start stop length : I32) : Bool :=
  !(start.slt 0) && start.slt stop && !(length.slt stop)

-- String payload lengths are nonnegative signed i32 values. Signed
-- negative endpoints compare above any such length as unsigned values.
theorem llvm_guard (start stop length : I32) (live : length.slt 0 = false) :
    (start.ult stop && stop.ule length) = nonempty start stop length := by
  unfold nonempty
  bv_decide

-- Direct x86-64 zero-extends both endpoints. The conditional move
-- selects start when stop exceeds length. The shared SSE2 routine
-- accepts only positive 64-bit spans.
def x86_span (start stop length : I32) : BitVec 64 :=
  let last := if length.ult stop then start else stop
  last.zeroExtend 64 - start.zeroExtend 64

theorem x86_guard (start stop length : I32) (live : length.slt 0 = false) :
    ((0#64).slt (x86_span start stop length)) = nonempty start stop length := by
  unfold x86_span nonempty
  bv_decide

theorem llvm_byte (target : I32) :
    target.ult 256 = (!(target.slt 0) && target.sle 255) := by
  bv_decide

def sum (f : Nat → Nat) : Nat → Nat
  | 0 => 0
  | n+1 => sum f n + f n

theorem add_lanes (f g : Nat → Nat) (n : Nat) :
    sum (fun i => f i + g i) n = sum f n + sum g n := by
  induction n with
  | zero => rfl
  | succ n ih => simp only [sum, ih]; omega

theorem sum_bound (f : Nat → Nat) (n : Nat) (h : ∀ i, f i ≤ 1) :
    sum f n ≤ n := by
  induction n with
  | zero => exact Nat.le_refl 0
  | succ n ih => rw [sum]; exact Nat.add_le_add ih (h n)

def scalar (hit : Nat → Nat) (base size : Nat) : Nat :=
  sum (fun i => hit (base + i)) size

theorem adjacent (hit : Nat → Nat) (base a b : Nat) :
    scalar hit base a + scalar hit (base+a) b = scalar hit base (a+b) := by
  unfold scalar
  induction b with
  | zero => simp [sum]
  | succ b ih =>
    simp only [sum]
    rw [← Nat.add_assoc, ih, Nat.add_assoc base]
    rfl

def lane (hit : Nat → Nat) (base width rows j : Nat) : Nat :=
  sum (fun i => hit (base + width*i + j)) rows

def batch (hit : Nat → Nat) (base width rows : Nat) : Nat :=
  sum (lane hit base width rows) width

-- Transposing the two sums preserves every byte comparison, including
-- in a partial batch before the tail.
theorem batch_correct (hit : Nat → Nat) (base width rows : Nat) :
    batch hit base width rows = scalar hit base (width*rows) := by
  induction rows with
  | zero =>
    have zero : ∀ n, sum (fun _ => 0) n = 0 := by
      intro n
      induction n <;> simp_all [sum]
    rw [batch, Nat.mul_zero]
    exact zero width
  | succ rows ih =>
    have step : lane hit base width (rows+1) =
        fun j => lane hit base width rows j + hit (base + width*rows + j) := by
      funext j
      rfl
    rw [batch, step, add_lanes, Nat.mul_succ]
    change batch hit base width rows + scalar hit (base + width*rows) width = _
    rw [ih, adjacent]

def batches (hit : Nat → Nat) (base width capacity : Nat) : Nat → Nat
  | 0 => 0
  | k+1 => batches hit base width capacity k +
      batch hit (base + width*capacity*k) width capacity

theorem batches_correct (hit : Nat → Nat) (base width capacity k : Nat) :
    batches hit base width capacity k = scalar hit base (width*capacity*k) := by
  induction k with
  | zero => simp [batches, scalar, sum]
  | succ k ih => rw [batches, ih, batch_correct, adjacent, Nat.mul_succ]

def vectorized (hit : Nat → Nat) (base size width capacity : Nat) : Nat :=
  let rows := size / width
  let full := rows / capacity
  batches hit base width capacity full +
    batch hit (base + width*capacity*full) width (rows % capacity) +
    scalar hit (base + width*rows) (size % width)

theorem equivalent (hit : Nat → Nat) (base size width capacity : Nat) :
    vectorized hit base size width capacity = scalar hit base size := by
  unfold vectorized
  dsimp only
  rw [batches_correct, batch_correct, adjacent, Nat.mul_assoc, ← Nat.mul_add,
      Nat.div_add_mod, adjacent, Nat.div_add_mod]

def hits (data : Nat → UInt8) (target : UInt8) (i : Nat) : Nat :=
  if data i = target then 1 else 0

theorem one_bit (data : Nat → UInt8) (target : UInt8) (i : Nat) :
    hits data target i ≤ 1 := by
  unfold hits
  split <;> decide

-- LLVM widens after at most 255 vectors of 64 bytes (16,320 bytes).
-- A direct x86-64 SSE2 batch reduces one 16-byte vector immediately.
theorem no_wrap (data : Nat → UInt8) (target : UInt8) (base width rows j : Nat)
    (w : width ≤ 64) (r : rows ≤ 255) :
    lane (hits data target) base width rows j < 256 ∧
    batch (hits data target) base width rows < 65536 := by
  constructor
  · have h : lane (hits data target) base width rows j ≤ rows :=
      sum_bound _ _ (fun _ => one_bit _ _ _)
    omega
  · rw [batch_correct]
    have bound := Nat.mul_le_mul w r
    have h : scalar (hits data target) base (width*rows) ≤ width*rows :=
      sum_bound _ _ (fun _ => one_bit _ _ _)
    omega

theorem result_fits (data : Nat → UInt8) (target : UInt8) (base size width capacity : Nat)
    (valid : base + size ≤ 2147483647) :
    vectorized (hits data target) base size width capacity ≤ 2147483647 := by
  rw [equivalent]
  have h : scalar (hits data target) base size ≤ size :=
    sum_bound _ _ (fun _ => one_bit _ _ _)
  omega

theorem load_in_bounds (base size len width row j : Nat)
    (valid : base + size ≤ len) (full : row < size / width) (active : j < width) :
    base + width*row + j < len := by
  have bound := Nat.mul_le_mul_left width full
  rw [Nat.mul_succ] at bound
  have d := Nat.div_add_mod size width
  omega

theorem tail_in_bounds (base size len width i : Nat)
    (valid : base + size ≤ len) (active : i < size % width) :
    base + width*(size / width) + i < len := by
  have d := Nat.div_add_mod size width
  omega

end Heme.ByteCount

open Heme.ByteCount

-- This deterministic corpus is also compiled as Heme in the integration test.
def sample (i : Nat) : UInt8 :=
  if i % 5 == 0 then 0 else if i % 7 == 0 then 255 else (i*17 + 13).toUInt8

def main : IO Unit := do
  for n in [0,1,15,16,17,63,64,65,127,128,129,16319,16320,16321,16384,32641] do
    for base in [0,3,15] do
      for target in [0,10,128,255] do
        let bit := hits sample target
        let expected := vectorized bit base n 64 255
        if expected != vectorized bit base n 16 1 then
          throw (IO.userError "vector widths disagree")
        IO.println s!"{base} {n} {target} {expected}"
