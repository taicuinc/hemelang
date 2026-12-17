/-
The portable PNG writer in lib/png.heme uses the reflected IEEE CRC-32
polynomial. Prove its eight-table update agrees with eight of the original
one-byte updates for every incoming state and every group of bytes. Only
Lean's Init library is needed.
-/
namespace Heme.Crc32

abbrev Word := BitVec 32

def feedback (b : Bool) : Word := if b then 0xedb88320#32 else 0#32
def bitStep (x : Word) : Word := (x >>> 1) ^^^ feedback (x.getLsbD 0)

def bits : Nat → Word → Word
  | 0, x => x
  | n+1, x => bitStep (bits n x)

def entry (x : Word) : Word := bits 8 (x &&& 255#32)
def byteStep (x b : Word) : Word := (x >>> 8) ^^^ entry (x ^^^ b)

def feed : Word → List Word → Word
  | x, [] => x
  | x, b :: bs => feed (byteStep x b) bs

-- Row n is obtained by advancing row n-1 with a zero byte.
def row : Nat → Word → Word
  | 0, i => entry i
  | n+1, i => byteStep (row n i) 0#32

private theorem shiftXor (x y : Word) (n : Nat) :
    (x ^^^ y) >>> n = (x >>> n) ^^^ (y >>> n) := by
  apply BitVec.eq_of_getLsbD_eq
  intro i _
  simp only [BitVec.getLsbD_xor, BitVec.getLsbD_ushiftRight]

private theorem shiftTwice (x : Word) (n m : Nat) :
    (x >>> n) >>> m = x >>> (n + m) := by
  apply BitVec.eq_of_getLsbD_eq
  intro i _
  simp only [BitVec.getLsbD_ushiftRight, Nat.add_assoc]

private theorem maskXor (x y mask : Word) :
    (x ^^^ y) &&& mask = (x &&& mask) ^^^ (y &&& mask) := by
  apply BitVec.eq_of_getLsbD_eq
  intro i _
  simp only [BitVec.getLsbD_and, BitVec.getLsbD_xor]
  cases mask.getLsbD i <;> simp

private theorem exchange (a b c d : Word) :
    (a ^^^ b) ^^^ (c ^^^ d) = (a ^^^ c) ^^^ (b ^^^ d) := by
  rw [BitVec.xor_assoc, ← BitVec.xor_assoc b, BitVec.xor_comm b c,
      BitVec.xor_assoc c, BitVec.xor_assoc]

private theorem feedbackXor (x y : Bool) :
    feedback (x ^^ y) = feedback x ^^^ feedback y := by
  cases x <;> cases y <;> decide

private theorem bitsXor (n : Nat) (x y : Word) :
    bits n (x ^^^ y) = bits n x ^^^ bits n y := by
  induction n with
  | zero => rfl
  | succ n ih =>
    simp only [bits, ih, bitStep, shiftXor, BitVec.getLsbD_xor, feedbackXor]
    exact exchange _ _ _ _

theorem entryXor (x y : Word) : entry (x ^^^ y) = entry x ^^^ entry y := by
  rw [entry, maskXor, bitsXor]
  rfl

theorem splitStep (x y b : Word) :
    byteStep (x ^^^ y) b = byteStep x b ^^^ byteStep y 0#32 := by
  simp only [byteStep, shiftXor, BitVec.xor_zero]
  rw [BitVec.xor_assoc x, BitVec.xor_comm y b, ← BitVec.xor_assoc x, entryXor]
  exact exchange _ _ _ _

private theorem carry (xs : List Word) (x i : Word) (n : Nat) :
    feed (x ^^^ row n i) xs = feed x xs ^^^ row (n + xs.length) i := by
  induction xs generalizing x n with
  | nil => rfl
  | cons b bs ih =>
    simp only [feed, splitStep, List.length_cons]
    rw [← row, ih, Nat.succ_add]
    rfl

theorem peel (x b : Word) (bs : List Word) :
    feed x (b :: bs) = feed (x >>> 8) bs ^^^ row bs.length (x ^^^ b) := by
  have h := carry bs (x >>> 8) (x ^^^ b) 0
  rw [Nat.zero_add, row] at h
  rw [feed, byteStep]
  exact h

def sliced (s a b c d e f g h : Word) : Word :=
  row 0 h ^^^ row 1 g ^^^ row 2 f ^^^ row 3 e ^^^
  row 4 ((s >>> 24) ^^^ d) ^^^ row 5 ((s >>> 16) ^^^ c) ^^^
  row 6 ((s >>> 8) ^^^ b) ^^^ row 7 (s ^^^ a)

theorem eight (s a b c d e f g h : Word) :
    feed s [a,b,c,d,e,f,g,h] = sliced s a b c d e f g h := by
  have gone : s >>> 8 >>> 8 >>> 8 >>> 8 = 0#32 := by
    rw [shiftTwice, shiftTwice, shiftTwice]
    exact BitVec.ushiftRight_eq_zero (by decide)
  simp only [peel, gone, BitVec.zero_ushiftRight, BitVec.zero_xor, List.length_cons,
    List.length_nil, sliced]
  rw [feed, BitVec.zero_xor]
  simp only [shiftTwice]

end Heme.Crc32

-- An optional integration test compares these entries to the actual Heme
-- table on both WebAssembly targets. No generated table is checked in.
open Heme.Crc32 in
def main : IO Unit := do
  for n in [0:8] do
    for i in [0:256] do
      IO.println (row n (BitVec.ofNat 32 i)).toInt
