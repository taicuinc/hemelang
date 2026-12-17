import Std.Tactic.BVDecide

/- The bitwise expressions below mirror examples/lib/byte_scan.heme.
   bv_decide checks all possible 64-bit inputs, including malformed bytes,
   carries from adjacent lanes, and arbitrary values in the upper half. -/
namespace Heme.ByteScan
abbrev Word := BitVec 64
abbrev Byte := BitVec 8

def four (word : Word) : Word :=
  let digits := (word &&& 0xffffffff) ^^^ 0x30303030
  if ((digits ||| (digits + 0x06060606)) &&& 0xf0f0f0f0) != 0 then -1
  else
    let pairs := (digits * 10 + (digits >>> 8)) &&& 0x00ff00ff
    (pairs * 100 + (pairs >>> 16)) &&& 65535

def valid (c : Byte) : Bool := (48#8).ule c && c.ule 57
def digit (c : Byte) : Word := (c.zeroExtend 64) - 48

set_option maxHeartbeats 4000000 in
theorem four_digits (x : Word) :
    four x = (
      let a := x.extractLsb' 0 8
      let b := x.extractLsb' 8 8
      let c := x.extractLsb' 16 8
      let d := x.extractLsb' 24 8
      if valid a && valid b && valid c && valid d then
        ((digit a * 10 + digit b) * 10 + digit c) * 10 + digit d
      else -1) := by
  unfold four valid digit
  bv_decide

def ones : Word := 0x0101010101010101#64
def high : Word := ones <<< 7
def repeated (b : Byte) : Word := b.zeroExtend 64 * ones
def zeroMask (d : Word) : Word := (d - ones) &&& (d ^^^ high) &&& high
-- scan_first is used only for nonzero masks. A zero mask skips the word.
def first (mask : Word) : Word :=
  if mask == 0 then 8 else ((((mask - 1) &&& ones) * ones) >>> 56) - 1
def scalar (x : Word) (f : Byte → Bool) : Word :=
  if f (x.extractLsb' 0 8) then 0 else
  if f (x.extractLsb' 8 8) then 1 else
  if f (x.extractLsb' 16 8) then 2 else
  if f (x.extractLsb' 24 8) then 3 else
  if f (x.extractLsb' 32 8) then 4 else
  if f (x.extractLsb' 40 8) then 5 else
  if f (x.extractLsb' 48 8) then 6 else
  if f (x.extractLsb' 56 8) then 7 else 8

set_option maxHeartbeats 4000000 in
theorem delimiters (x : Word) (a b : Byte) :
    first (zeroMask (x ^^^ repeated a) ||| zeroMask (x ^^^ repeated b)) =
    scalar x (fun c => c == a || c == b) := by
  unfold first zeroMask repeated high ones scalar
  bv_decide

-- hgrep only asks whether any byte is zero. The higher bits of the
-- mask may include false positives when subtraction borrows across lanes.
theorem has_zero (x : Word) :
    (zeroMask x != 0) =
    (x.extractLsb' 0 8 == 0 || x.extractLsb' 8 8 == 0 ||
     x.extractLsb' 16 8 == 0 || x.extractLsb' 24 8 == 0 ||
     x.extractLsb' 32 8 == 0 || x.extractLsb' 40 8 == 0 ||
     x.extractLsb' 48 8 == 0 || x.extractLsb' 56 8 == 0) := by
  unfold zeroMask high ones
  bv_decide

end Heme.ByteScan

namespace Heme.Buffer

-- Model the signed checks in src/runtime/buffer.heme in evaluation order.
-- A zero capacity denotes a failed allocation or a closed handle.
def accepted (capacity offset size : Int) : Prop :=
  0 < capacity ∧ 0 ≤ offset ∧ 0 ≤ size ∧ size ≤ capacity ∧ offset ≤ capacity - size

theorem range_correct (capacity offset size : Int) :
    accepted capacity offset size ↔
      0 < capacity ∧ 0 ≤ offset ∧ 0 ≤ size ∧ offset + size ≤ capacity := by
  unfold accepted
  omega

theorem closed (offset size : Int) : ¬accepted 0 offset size := by
  unfold accepted
  omega

-- Subtract only after checking both operands. Every accepted end offset
-- and the intermediate subtraction fit in a signed machine integer.
theorem range_safe (capacity offset size : Int)
    (cap : capacity < 2^63) (h : accepted capacity offset size) :
    0 ≤ capacity - size ∧ capacity - size < 2^63 ∧
    0 ≤ offset + size ∧ offset + size < 2^63 := by
  unfold accepted at h
  omega

-- The common single-byte and unaligned eight-byte operations have shorter
-- guards. The subtraction is representable even for a closed handle.
theorem fast_guards (capacity offset : Int)
    (cap : 0 ≤ capacity) (limit : capacity < 2^63) :
    (accepted capacity offset 1 ↔ 0 ≤ offset ∧ offset < capacity) ∧
    (accepted capacity offset 8 ↔ 0 ≤ offset ∧ offset ≤ capacity - 8) ∧
    -(2^63) ≤ capacity - 8 ∧ capacity - 8 < 2^63 := by
  unfold accepted
  omega

end Heme.Buffer

namespace Heme.LinePartition

-- hgrep_big_boundary distributes the remainder across the first workers.
def boundary (size workers i : Nat) : Nat :=
  size / workers * i + min i (size % workers)

theorem endpoints (size workers : Nat) (h : 0 < workers) :
    boundary size workers 0 = 0 ∧ boundary size workers workers = size := by
  constructor
  · simp [boundary]
  · unfold boundary
    have hmod := Nat.mod_lt size h
    rw [Nat.min_eq_right (Nat.le_of_lt hmod), Nat.mul_comm, Nat.add_comm]
    exact Nat.mod_add_div size workers

theorem width (size workers i : Nat) :
    boundary size workers (i+1) = boundary size workers i +
      size / workers + if i < size % workers then 1 else 0 := by
  unfold boundary
  rw [Nat.mul_add, Nat.mul_one]
  split <;> omega

theorem bounded (size workers i : Nat) :
    boundary size workers i ≤ boundary size workers (i+1) ∧
    boundary size workers (i+1) - boundary size workers i ≤ boundary size workers 1 := by
  unfold boundary
  generalize size / workers = q
  generalize size % workers = r
  simp only [Nat.mul_add, Nat.mul_one]
  omega

-- A line start in the file belongs to exactly one worker. A line may
-- extend over several ranges without adding a second start.
theorem unique_owner (size workers pos : Nat) (hw : 0 < workers) (hp : pos < size) :
    ∃ i, i < workers ∧ boundary size workers i ≤ pos ∧ pos < boundary size workers (i+1) ∧
      ∀ j, boundary size workers j ≤ pos → pos < boundary size workers (j+1) → j = i := by
  let edge := boundary size workers
  have mono : ∀ i j, i ≤ j → edge i ≤ edge j := by
    intro i j le
    induction le with
    | refl => exact Nat.le_refl _
    | step _ ih => exact Nat.le_trans ih (bounded size workers _).1
  have find : ∀ t, pos < edge t → ∃ i, i < t ∧ edge i ≤ pos ∧ pos < edge (i+1) := by
    intro t
    induction t with
    | zero =>
        have eq : edge 0 = 0 := (endpoints size workers hw).1
        omega
    | succ t ih =>
        intro top
        by_cases h : pos < edge t
        · obtain ⟨i, lt, lo, hi⟩ := ih h
          exact ⟨i, by omega, lo, hi⟩
        · exact ⟨t, by omega, by omega, top⟩
  have he : edge workers = size := (endpoints size workers hw).2
  obtain ⟨i, valid, lo, hi⟩ := find workers (by omega)
  refine ⟨i, valid, lo, hi, ?_⟩
  intro j
  change edge j ≤ pos → pos < edge (j+1) → j = i
  intro lj hj
  by_cases order : j < i
  · have := mono (j+1) i order
    omega
  · by_cases reverse : i < j
    · have := mono (i+1) j reverse
      omega
    · omega

-- A matched line contributes its content and one LF. Only the last line
-- can lack an input LF. A numbered or prefixed record instead needs eight
-- bytes of metadata, and each selected line has a distinct starting byte.
theorem output_fits (payload matchesCount input starts : Nat)
    (h : payload + matchesCount ≤ input + 1) (count : matchesCount ≤ starts) :
    16 + payload + matchesCount ≤ 17 + input ∧
    16 + payload + 8 * matchesCount ≤ 17 + input + 7 * starts := by
  omega

-- The low half of a record stores the relative line number. The high
-- half stores its byte length. Both round-trip without overlap.
theorem record_fields (n line : BitVec 32) :
    let packed := (n.zeroExtend 64 <<< 32) ||| line.zeroExtend 64
    packed.extractLsb' 32 32 = n ∧ packed.extractLsb' 0 32 = line := by
  bv_decide

end Heme.LinePartition
