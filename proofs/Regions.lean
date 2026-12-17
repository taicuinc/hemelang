/-
Scoped WebAssembly allocation in src/compiler.rs. The saved cursor marks
the end of the live prefix. The type and escape checks must establish that
no reference into [mark, top) survives. This model proves the interval
arithmetic and what the bulk clear preserves, given that precondition.
The final section models the direct ELF heap guards in src/native.rs.
-/
namespace Heme.Regions

abbrev Memory := Nat → UInt8

def release (mark top : Nat) (m : Memory) : Memory :=
  fun i => if mark ≤ i ∧ i < top then 0 else m i

theorem live_prefix (mark top i : Nat) (m : Memory) (live : i < mark) :
    release mark top m i = m i := by
  simp [release, Nat.not_le_of_lt live]

theorem zero_after_release (mark top : Nat) (m : Memory)
    (clean : ∀ i, top ≤ i → m i = 0) :
    ∀ i, mark ≤ i → release mark top m i = 0 := by
  intro i h
  by_cases previous : i < top
  · simp [release, previous, h]
  · simp [release, previous, clean i (by omega)]

-- Clearing an inner frame and then the outer one has the same effect as
-- a single clear of their union. No alignment or page-size assumptions.
theorem nested (a b c : Nat) (m : Memory) (ab : a ≤ b) (bc : b ≤ c) :
    release a b (release b c m) = release a c m := by
  funext i
  unfold release
  repeat' first | rfl | omega | split

-- The Wasm address-width subtraction is exact on a growing arena.
theorem clear_size (mark top : BitVec w) (h : mark.toNat ≤ top.toNat) :
    mark.toNat + (top - mark).toNat = top.toNat := by
  have bound := top.isLt
  rw [BitVec.toNat_sub]
  rw [show 2^w - mark.toNat + top.toNat = 2^w + (top.toNat - mark.toNat) by omega]
  rw [Nat.add_mod_left, Nat.mod_eq_of_lt (by omega)]
  omega

-- A capped linear memory may have more space than the logical heap.
theorem within_memory (mark top : BitVec w) (size : Nat)
    (ordered : mark.toNat ≤ top.toNat) (fits : top.toNat ≤ size) :
    mark.toNat + (top - mark).toNat ≤ size := by
  rw [clear_size mark top ordered]
  exact fits

-- Direct ELF checks the carry from the 64-bit addition before comparing
-- the exclusive end with the writable segment limit. An exact fit is legal.
def fits (cursor bytes limit : BitVec 64) : Bool :=
  !cursor.uaddOverflow bytes && (cursor + bytes).ule limit

theorem fits_iff (cursor bytes limit : BitVec 64) :
    fits cursor bytes limit = true ↔ cursor.toNat + bytes.toNat ≤ limit.toNat := by
  have bound := limit.isLt
  simp only [fits, Bool.and_eq_true, BitVec.ule_iff_toNat_le]
  constructor
  · rintro ⟨safe, fitsEnd⟩
    simp [BitVec.uaddOverflow] at safe
    rw [BitVec.toNat_add_of_lt (by omega)] at fitsEnd
    exact fitsEnd
  · intro h
    refine ⟨by simp [BitVec.uaddOverflow]; omega, ?_⟩
    rw [BitVec.toNat_add_of_lt (by omega)]
    exact h

-- For fixed reservations both operands are bounded by positive signed
-- 32-bit immediates. Omitting the carry branch preserves the decision.
theorem fixed_guard (cursor bytes limit : BitVec 64)
    (hc : cursor.toNat < 2^31) (hb : bytes.toNat < 2^31) :
    (cursor + bytes).ule limit = fits cursor bytes limit := by
  have small : cursor.toNat + bytes.toNat < 2^64 := by omega
  simp [fits, BitVec.uaddOverflow, Nat.not_le_of_lt small]

-- A valid offset within an accepted reservation stays inside the segment.
theorem access_in_bounds (base cursor bytes limit offset : BitVec 64)
    (start : base.toNat ≤ cursor.toNat)
    (ok : fits cursor bytes limit = true) (index : offset.toNat < bytes.toNat) :
    base.toNat ≤ (cursor + offset).toNat ∧ (cursor + offset).toNat < limit.toNat := by
  have h := (fits_iff _ _ _).mp ok
  have bound := limit.isLt
  rw [BitVec.toNat_add_of_lt (by omega)]
  omega

end Heme.Regions

def main : IO Unit := do
  for width in [32, 64] do
    for cells in [0, 1, 2, 3, 4, 15, 16, 4095, 16382, 16383, 16384, 16385, 65535, 262144] do
      let bytes := cells * 4
      let mark := BitVec.ofNat width 16
      let n := if width == 64 then ((4 + bytes + 7) / 8) * 8 else 4 + bytes
      let top := mark + BitVec.ofNat width n
      IO.println s!"{width} {cells} {(top - mark).toNat}"
