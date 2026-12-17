/-
A stored DEFLATE block is at most 65535 bytes. lib/adler32.heme reads
eight bytes at a time, packing the even and odd bytes into separate
groups of four 16-bit lanes. Extract the high lane of two wrapping
64-bit products to obtain the two Adler-32 increments.
-/
namespace Heme.Adler32

def lanes (a b c d : Int) := a + 65536*b + 4294967296*c + 281474976710656*d
def high (x : Int) := (x % 18446744073709551616) / 281474976710656

def plain (lo hi : Int) := high ((lo + hi) * 0x0001000100010001)
def weighted (lo hi : Int) :=
  high ((lo + hi) * 0x0008000600040002 - hi * 0x0001000100010001)

private theorem high_eq (x y k : Int)
    (bounds : 0 ≤ y ∧ y < 65536)
    (low : 0 ≤ x - 18446744073709551616*k - 281474976710656*y)
    (limit : x - 18446744073709551616*k - 281474976710656*y < 281474976710656) :
    high x = y := by
  unfold high
  have eq : x % 18446744073709551616 = x - 18446744073709551616*k := by
    conv => lhs; arg 1; rw [← Int.sub_add_cancel x (18446744073709551616*k)]
    rw [Int.add_mul_emod_self_left]
    exact Int.emod_eq_of_lt (by omega) (by omega)
  rw [eq]
  omega

theorem sums (a b c d e f g h : Fin 256) :
    let lo := lanes a.val c.val e.val g.val
    let hi := lanes b.val d.val f.val h.val
    plain lo hi = a.val + (b.val : Int) + c.val + d.val + e.val + f.val + g.val + h.val ∧
    weighted lo hi = 8*(a.val : Int) + 7*b.val + 6*c.val + 5*d.val +
                     4*e.val + 3*f.val + 2*g.val + h.val := by
  simp only [plain, weighted, lanes]
  constructor
  · apply high_eq _ _ ((c.val : Int) + d.val + e.val + f.val + g.val + h.val +
      65536*((e.val : Int) + f.val + g.val + h.val) + 4294967296*((g.val : Int) + h.val)) <;> omega
  · apply high_eq _ _ (8*(c.val : Int) + 7*d.val + 6*e.val + 5*f.val + 4*g.val + 3*h.val +
      65536*(8*(e.val : Int) + 7*f.val + 6*g.val + 5*h.val) +
      4294967296*(8*(g.val : Int) + 7*h.val)) <;> omega

def step (s : Int × Int) (v : Fin 256) : Int × Int :=
  let a := s.1 + v.val
  (a, s.2 + a)

-- The encoder reduces both accumulators modulo 65521 once at the end
-- of a block. The equality already holds before this reduction.
theorem eight (x y : Int) (a b c d e f g h : Fin 256) :
    let lo := lanes a.val c.val e.val g.val
    let hi := lanes b.val d.val f.val h.val
    [a,b,c,d,e,f,g,h].foldl step (x, y) =
    (x + plain lo hi, y + 8*x + weighted lo hi) := by
  have eq := sums a b c d e f g h
  simp only [List.foldl, step, Prod.mk.injEq]
  constructor <;> omega

-- A starts below 65521 and increases by at most 255 per byte. B adds
-- at most the largest A each time. Both fit in signed i64.
theorem block_fits (n : Nat) (h : n ≤ 65535) :
    65520 + n * 255 < 2^63 ∧ 65520 + n * (65520 + n * 255) < 2^63 := by
  have bound := Nat.mul_le_mul h (show 65520 + n * 255 ≤ 65520 + 65535 * 255 by omega)
  omega

end Heme.Adler32

-- Emit expected sums for each byte position independently. Use these
-- 2048 values to check a compiled implementation of adler32_word.
open Heme.Adler32 in
def main : IO Unit := do
  for pos in [0:8] do
    for n in [0:256] do
      let byte := fun i : Nat => if i = pos then (n : Int) else 0
      let lo := lanes (byte 0) (byte 2) (byte 4) (byte 6)
      let hi := lanes (byte 1) (byte 3) (byte 5) (byte 7)
      IO.println (plain lo hi + 65536 * weighted lo hi)
