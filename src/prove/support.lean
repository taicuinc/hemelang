-- Facts about machine integers that `heme prove` gives to Lean's automation.
-- INT, HALF, BITS and ROOT are replaced to make an Int32 and an Int64 copy.
-- Everything here is proved. Nothing is assumed.
theorem INT.heme_ne {a b : INT} : a ≠ b ↔ a.toInt ≠ b.toInt := by rw [Ne, ← INT.toInt_inj]
theorem INT.heme_range (a : INT) : -HALF ≤ a.toInt ∧ a.toInt < HALF :=
  ⟨INT.le_toInt a, by have := INT.toInt_lt a; omega⟩
theorem INT.heme_mod_abs (a b : INT) (h : b ≠ 0) : (a % b).toInt.natAbs < b.toInt.natAbs := by
  have : b.toInt ≠ 0 := by intro h2; exact h (INT.toInt_inj.mp h2)
  rw [INT.toInt_mod, Int.natAbs_tmod]
  exact Nat.mod_lt _ (by omega)
theorem INT.heme_mod_lt (a b : INT) (h : 0 < b) : a % b < b := by
  have h1 := INT.lt_iff_toInt_lt.mp h
  rw [INT.lt_iff_toInt_lt, INT.toInt_mod]
  exact Int.tmod_lt_of_pos _ h1
theorem INT.heme_mod_gt (a b : INT) (h : 0 < b) : -b < a % b := by
  have h1 := INT.lt_iff_toInt_lt.mp h
  have h2 := INT.heme_range b
  have h3 := Int.lt_tmod_of_pos a.toInt h1
  have h4 : (0 : INT).toInt = 0 := rfl
  rw [INT.lt_iff_toInt_lt, INT.toInt_mod, INT.toInt_neg, Int.bmod_eq_of_le (by omega) (by omega)]
  exact h3
theorem INT.heme_mod_nonneg (a b : INT) (h : 0 ≤ a) : 0 ≤ a % b := by
  have h1 := INT.le_iff_toInt_le.mp h
  rw [INT.le_iff_toInt_le, INT.toInt_mod]
  exact Int.tmod_nonneg _ h1
theorem INT.heme_div_mod (a b : INT) : a / b * b + a % b = a := by
  rw [← INT.toInt_inj, INT.toInt_add, INT.toInt_mul, INT.toInt_div, INT.toInt_mod]
  simp only [Int.bmod_mul_bmod, Int.bmod_add_bmod, Int.bmod_mul_bmod]
  rw [Int.tdiv_mul_add_tmod]
  have := INT.heme_range a
  exact Int.bmod_eq_of_le (by omega) (by omega)
theorem INT.heme_div_toInt (a b : INT) (h : 1 < b) : (a / b).toInt = a.toInt.tdiv b.toInt := by
  have h1 := INT.lt_iff_toInt_lt.mp h
  have h2 := INT.heme_range a
  have h3 := Int.natAbs_tdiv_le_natAbs a.toInt b.toInt
  have h4 : (1 : INT).toInt = 1 := rfl
  rw [INT.toInt_div]
  by_cases h5 : a.toInt = -HALF
  · have h6 : (a.toInt.tdiv b.toInt).natAbs < a.toInt.natAbs := by
      rw [Int.natAbs_tdiv]; exact Nat.div_lt_self (by omega) (by omega)
    exact Int.bmod_eq_of_le (by omega) (by omega)
  · exact Int.bmod_eq_of_le (by omega) (by omega)
theorem INT.heme_div_abs (a b : INT) (h : 1 < b) (h0 : a ≠ 0) : (a / b).toInt.natAbs < a.toInt.natAbs := by
  have h1 := INT.lt_iff_toInt_lt.mp h
  have h2 : a.toInt ≠ 0 := by intro h2; exact h0 (INT.toInt_inj.mp h2)
  have h4 : (1 : INT).toInt = 1 := rfl
  rw [INT.heme_div_toInt a b h, Int.natAbs_tdiv]
  exact Nat.div_lt_self (by omega) (by omega)
theorem INT.heme_sub_abs (a b : INT) (h : 0 < b) (h0 : b ≤ a) : (a - b).toInt.natAbs < a.toInt.natAbs := by
  have h1 := INT.lt_iff_toInt_lt.mp h
  have h2 := INT.le_iff_toInt_le.mp h0
  have h3 := INT.heme_range a
  have h4 : (0 : INT).toInt = 0 := rfl
  rw [INT.toInt_sub, Int.bmod_eq_of_le (by omega) (by omega)]
  omega
theorem INT.heme_mod_facts (a b : INT) :
    (b ≤ 0 ∨ (a % b < b ∧ -b < a % b)) ∧ (a < 0 ∨ 0 ≤ a % b) := by
  constructor
  · by_cases h : 0 < b
    · exact Or.inr ⟨INT.heme_mod_lt a b h, INT.heme_mod_gt a b h⟩
    · exact Or.inl (INT.not_lt.mp h)
  · by_cases h : 0 ≤ a
    · exact Or.inr (INT.heme_mod_nonneg a b h)
    · exact Or.inl (INT.not_le.mp h)
grind_pattern INT.heme_div_mod => a / b
grind_pattern INT.heme_div_mod => a % b
grind_pattern INT.heme_mod_lt => a % b
grind_pattern INT.heme_mod_gt => a % b
grind_pattern INT.heme_mod_nonneg => a % b
theorem INT.heme_down {a b : INT} (h : 0 ≤ a) (h2 : a < b) : a.toInt.natAbs < b.toInt.natAbs := by
  have h1 := INT.le_iff_toInt_le.mp h
  have h3 := INT.lt_iff_toInt_lt.mp h2
  have h4 : (0 : INT).toInt = 0 := rfl
  omega
theorem INT.heme_gap {a b c d : INT} (h : c < d) (h1 : c ≤ a) (h2 : b ≤ d) (h3 : c < a ∨ b < d) : (b.toInt - a.toInt).toNat < (d.toInt - c.toInt).toNat := by
  have h := INT.lt_iff_toInt_lt.mp h
  have h1 := INT.le_iff_toInt_le.mp h1
  have h2 := INT.le_iff_toInt_le.mp h2
  have h3 : c.toInt < a.toInt ∨ b.toInt < d.toInt := h3.imp INT.lt_iff_toInt_lt.mp INT.lt_iff_toInt_lt.mp
  omega
theorem INT.heme_gap1 {a b c d : INT} (h : c ≤ d) (h1 : c ≤ a) (h2 : b ≤ d) (h3 : c < a ∨ b < d) : (b.toInt - a.toInt + 1).toNat < (d.toInt - c.toInt + 1).toNat := by
  have h := INT.le_iff_toInt_le.mp h
  have h1 := INT.le_iff_toInt_le.mp h1
  have h2 := INT.le_iff_toInt_le.mp h2
  have h3 : c.toInt < a.toInt ∨ b.toInt < d.toInt := h3.imp INT.lt_iff_toInt_lt.mp INT.lt_iff_toInt_lt.mp
  omega
theorem INT.heme_div_nonneg (a b : INT) (h : 0 ≤ a) (h1 : 0 < b) : (a / b).toInt = a.toInt / b.toInt := by
  have h2 := INT.le_iff_toInt_le.mp h
  have h3 := INT.lt_iff_toInt_lt.mp h1
  have h4 := INT.heme_range a
  have h5 : (0 : INT).toInt = 0 := rfl
  have h6 := Int.ediv_le_self b.toInt (a := a.toInt) (by omega)
  have h7 : 0 ≤ a.toInt / b.toInt := Int.ediv_nonneg (by omega) (by omega)
  rw [INT.toInt_div, Int.tdiv_eq_ediv_of_nonneg (by omega)]
  exact Int.bmod_eq_of_le (by omega) (by omega)
theorem INT.heme_div_down (a b : INT) (h : 0 ≤ a) (h1 : 0 < b) : 0 ≤ a / b ∧ a / b ≤ a ∧ (1 < b → 0 < a → a / b < a) := by
  have h2 := INT.le_iff_toInt_le.mp h
  have h3 := INT.lt_iff_toInt_lt.mp h1
  have h5 : (0 : INT).toInt = 0 := rfl
  have h8 : (1 : INT).toInt = 1 := rfl
  have h6 := Int.ediv_le_self b.toInt (a := a.toInt) (by omega)
  have h7 : 0 ≤ a.toInt / b.toInt := Int.ediv_nonneg (by omega) (by omega)
  rw [INT.le_iff_toInt_le, INT.le_iff_toInt_le, INT.lt_iff_toInt_lt, INT.lt_iff_toInt_lt, INT.lt_iff_toInt_lt, INT.heme_div_nonneg a b h h1]
  refine ⟨by omega, h6, fun h9 h10 => Int.ediv_lt_self_of_pos_of_ne_one (by omega) (by omega)⟩
theorem INT.heme_shift (a b : INT) (h : 0 ≤ a) : 0 ≤ a >>> b ∧ a >>> b ≤ a := by
  have h1 := INT.le_iff_toInt_le.mp h
  have h5 : (0 : INT).toInt = 0 := rfl
  have h2 : (a >>> b).toInt = a.toInt / ((2 ^ (b.toBitVec.smod BITS).toNat : Nat) : Int) := by
    rw [← INT.toInt_toBitVec, INT.toBitVec_shiftRight, BitVec.sshiftRight', BitVec.toInt_sshiftRight, Int.shiftRight_eq_div_pow, INT.toInt_toBitVec]
  rw [INT.le_iff_toInt_le, INT.le_iff_toInt_le, h2]
  exact ⟨by rw [h5]; exact Int.ediv_nonneg (by omega) (Int.natCast_nonneg _), Int.ediv_le_self _ (by omega)⟩
theorem INT.heme_shift_one (a : INT) (h : 0 ≤ a) : a >>> 1 = a / 2 := by
  have h1 := INT.le_iff_toInt_le.mp h
  rw [← INT.toInt_inj, INT.heme_div_nonneg a 2 h (by decide), ← INT.toInt_toBitVec, INT.toBitVec_shiftRight, BitVec.sshiftRight', BitVec.toInt_sshiftRight, Int.shiftRight_eq_div_pow, INT.toInt_toBitVec]
  rfl
theorem INT.heme_and_one (a : INT) (h : 0 ≤ a) : a &&& 1 = a % 2 := by
  have h1 := INT.le_iff_toInt_le.mp h
  have h5 : (0 : INT).toInt = 0 := rfl
  have h6 : (2 : INT).toInt = 2 := rfl
  have h7 : (1 : INT).toBitVec.toNat = 1 := rfl
  have h2 := INT.toInt_toBitVec a
  rw [BitVec.toInt_eq_toNat_cond] at h2
  have h3 := a.toBitVec.isLt
  have h4 : 2 * a.toBitVec.toNat < 2 ^ BITS := by split at h2 <;> omega
  rw [if_pos h4] at h2
  rw [← INT.toInt_inj, INT.toInt_mod, ← INT.toInt_toBitVec (a &&& 1), INT.toBitVec_and, h6, BitVec.toInt_eq_toNat_cond, BitVec.toNat_and, h7, Nat.and_one_is_mod, Int.tmod_eq_emod_of_nonneg (by omega)]
  have : 2 * (a.toBitVec.toNat % 2) < 2 ^ BITS := by omega
  rw [if_pos this]
  omega
theorem INT.heme_quotient (a b : INT) (h : 0 ≤ a) (h1 : 0 < b) : 0 ≤ a / b ∧ a / b ≤ a ∧ (b ≤ 1 ∨ a ≤ 0 ∨ a / b < a) ∧ (a / b).toInt = a.toInt / b.toInt := by
  have h2 := INT.heme_div_down a b h h1
  refine ⟨h2.1, h2.2.1, ?_, INT.heme_div_nonneg a b h h1⟩
  by_cases h3 : 1 < b
  · by_cases h4 : 0 < a
    · exact Or.inr (Or.inr (h2.2.2 h3 h4))
    · exact Or.inr (Or.inl (INT.not_lt.mp h4))
  · exact Or.inl (INT.not_lt.mp h3)
theorem INT.heme_product (a b : INT) (h : 0 ≤ a) (h1 : a ≤ ROOT) (h2 : 0 ≤ b) (h3 : b ≤ ROOT) :
    (a * b).toInt = a.toInt * b.toInt ∧ 0 ≤ a * b ∧ (b ≤ 0 ∨ a ≤ a * b) ∧ (a ≤ 0 ∨ b ≤ a * b) := by
  have h := INT.le_iff_toInt_le.mp h
  have h1 := INT.le_iff_toInt_le.mp h1
  have h2 := INT.le_iff_toInt_le.mp h2
  have h3 := INT.le_iff_toInt_le.mp h3
  have h4 : (0 : INT).toInt = 0 := rfl
  have h5 : (ROOT : INT).toInt = ROOT := rfl
  rw [h4] at h h2
  rw [h5] at h1 h3
  have h6 : a.toInt * b.toInt ≤ ROOT * ROOT := Int.mul_le_mul h1 h3 h2 (by decide)
  have h7 : 0 ≤ a.toInt * b.toInt := Int.mul_nonneg h h2
  have h8 : (a * b).toInt = a.toInt * b.toInt := by
    rw [INT.toInt_mul]; exact Int.bmod_eq_of_le (by omega) (by omega)
  refine ⟨h8, by rw [INT.le_iff_toInt_le, h8, h4]; exact h7, ?_, ?_⟩
  · rw [INT.le_iff_toInt_le, INT.le_iff_toInt_le, h8, h4]
    by_cases h9 : b.toInt ≤ 0
    · exact Or.inl h9
    · have := Int.mul_le_mul_of_nonneg_left (show 1 ≤ b.toInt by omega) h
      exact Or.inr (by omega)
  · rw [INT.le_iff_toInt_le, INT.le_iff_toInt_le, h8, h4]
    by_cases h9 : a.toInt ≤ 0
    · exact Or.inl h9
    · have := Int.mul_le_mul_of_nonneg_right (show 1 ≤ a.toInt by omega) h2
      exact Or.inr (by omega)
theorem INT.heme_falls {a b : INT} (h : 0 < b) (h1 : a < b) : a.toInt.toNat < b.toInt.toNat := by
  have h := INT.lt_iff_toInt_lt.mp h
  have h1 := INT.lt_iff_toInt_lt.mp h1
  have h2 : (0 : INT).toInt = 0 := rfl
  omega
grind_pattern INT.heme_shift => a >>> b
grind_pattern INT.heme_shift_one => a >>> 1
grind_pattern INT.heme_and_one => a &&& 1
