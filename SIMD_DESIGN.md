# Heme Portable SIMD Vector Type Design (`i64x4` and Fixed-Width Integer Vectors)

This document specifies a general, portable fixed-width SIMD vector type layer for Heme, motivated by exact bit-parallel dynamic programming (Myers Levenshtein wavefront), parsing, hashing, and numeric workloads listed in `LANGUAGE_SPEC.md`. It introduces no benchmark-specific primitives.

## 1. Motivation & Empirical Basis

Research on exact arbitrary-input banded Myers Levenshtein (`benchmarks/levenshtein_bitparallel_argv/research_simd_myers.c`) evaluated four AVX2 formulations against PR #33's scalar baseline (`gcc -O3 -march=native`, Intel Xeon Skylake, 15-round medians, verified against an exact `O(n^2)` DP oracle on 400+ randomized and adversarial carry-cascade tests):

| Formulation | `bench_4096` (`d=348`, 8.5%) | `med_4096` (`d=1374`, 35%) | `high_4096` (`d=3607`, 75%) | `big_16384` (`d=1572`, 10%) |
|---|---:|---:|---:|---:|
| PR #33 scalar Myers | 96.3 us (1.00x) | 298.8 us (1.00x) | 845.1 us (1.00x) | 1523.9 us (1.00x) |
| 1-block 4-state carry-select (`v1_1b4s`) | 100.4 us (0.96x) | 310.4 us (0.96x) | 843.6 us (1.00x) | 1544.9 us (0.99x) |
| 4-block same-column carry-lookahead (`v2/v3`) | 106.9 us (0.90x) | 362.3 us (0.82x) | 750.4 us (1.13x) | 1508.2 us (1.01x) |
| 4-column anti-diagonal wavefront (`W4p`) | 69.0 us (1.40x) | 168.3 us (1.78x) | 437.1 us (1.93x) | 827.7 us (1.84x) |
| **Dual-band 8-block tiled wavefront (`TB8`)** | **47.9 us (2.01x)** | **130.7 us (2.29x)** | **351.4 us (2.41x)** | **645.3 us (2.36x)** |

Key algorithmic findings:
1. **Algebraic carry reduction**: In Myers' recurrence, `hp_in` never enters `d0`, `hp`, `hn`, `hp_out`, or `hn_out` — only `hn_in` (1 bit) carries across 64-bit blocks. Even so, same-column carry-lookahead across 4 blocks pays ~35-40 cycles of vector-to-GPR `movemask -> scalar prefix -> LUT -> blend` latency per 4-block step and loses to scalar on narrow bands.
2. **Anti-diagonal tiled wavefront (`TB8`)**: Assigning each of 4 vector lanes to a fixed 64-bit block staggered by 1 column (`lane L -> (blk + L, j - L)`) eliminates carry speculation, LUTs, and branches completely. `vp`, `vn`, and `score` stay in vector registers across an entire 64-column tile (`T = 64`), and interleaving two 4-lane bands (`blk..blk+3` and `blk+4..blk+7`) hides the 11-cycle `vp` recurrence latency for 2.01x-2.41x compute speedup across all edit-distance regimes.
3. **End-to-end 1-shot impact**: At `n = 4096`, C 1-shot wall time is ~0.72 ms (~0.65 ms is OS process launch + dynamic linker), so saving 48 us of compute is inside startup noise. On larger or higher-distance inputs (`n = 16384`, high-distance `n = 4096`), compute dominates and `TB8` delivers >2x end-to-end wins.

## 2. General Heme Vector Type System

Add a family of immutable value-typed fixed-width SIMD vectors to `Type` in `src/compiler.rs`:

```rust
pub enum Type {
    // ... existing variants ...
    Simd { elem: SimdElem, lanes: u8 }, // e.g. i64x4, i64x2, i32x4, i32x8, i16x16, i8x32
}

pub enum SimdElem {
    I8,
    I16,
    I32,
    I64,
}
```

Surface type syntax (matching Heme's scalar names `i32`/`i64` and `LANGUAGE_SPEC.md`):
- `i64x4` (256-bit, 4 lanes of `i64`) — primary type needed for 64-bit bit-parallel Myers wavefront.
- `i64x2`, `i32x4`, `i32x8`, `i16x16` — natural siblings (e.g. `i16x16` vectorizes the `q=2` bigram L1 discrepancy sum).

Semantics:
- Pure value types (no aliasing, no heap allocation, copied by value like `i64`).
- Wrapping two's-complement integer arithmetic (matching Heme `i32`/`i64`).
- No target-specific intrinsics in user code; target width legalization is handled by the backend.

## 3. Minimal General Operations

Every operation below is standard across LLVM IR, WASM SIMD, x86 AVX2/SSE2, and ARM64 NEON:

### Elementwise operators (standard Heme syntax on identical vector types)
- Arithmetic: `+`, `-` (wrapping per lane)
- Bitwise: `&`, `|`, `^`
- Shifts: `<<`, `>>>` (logical right shift), `>>` (arithmetic right shift) — accepting either a vector of counts or a uniform scalar shift amount.

### Portable vector builtins
| Builtin | Signature (shown for `i64x4`) | Purpose |
|---|---|---|
| `i64x4_splat` | `(i64) -> i64x4` | Broadcast scalar to all lanes |
| `i64x4_new` | `(i64, i64, i64, i64) -> i64x4` | Construct from 4 scalars |
| `i64x4_load` | `([i64], i32) -> i64x4` | Bounds-checked load of 4 contiguous elements (`idx + 4 <= len(arr)`) |
| `i64x4_store` | `([mut i64], i32, i64x4) -> unit` | Bounds-checked store of 4 contiguous elements |
| `i64x4_extract` | `(i64x4, const i32) -> i64` | Extract constant lane `0..3` |
| `i64x4_replace` | `(i64x4, const i32, i64) -> i64x4` | Replace constant lane `0..3` |
| `i64x4_shuffle` | `(i64x4, i64x4, const i32, const i32, const i32, const i32) -> i64x4` | Static lane permutation across two vectors (`0..7`) |
| `i64x4_select` | `(i64x4, i64x4, i64x4) -> i64x4` | Bitwise `(mask & a) \| (~mask & b)` |
| `i64x4_signmask` | `(i64x4) -> i32` | Bit `k` = sign bit (bit 63) of lane `k` (`0..15`) |

## 4. Expressing `TB8` Myers Wavefront in Heme

With only the general operations above, the entire Myers wavefront step and inter-band carry shift are pure Heme code:

```heme
fn shift_insert0(v: i64x4, x: i64) -> i64x4 {
  i64x4_replace(i64x4_shuffle(v, v, 0, 0, 1, 2), 0, x)
}

fn shift_carry3(v: i64x4, prev: i64x4) -> i64x4 {
  i64x4_shuffle(v, prev, 7, 0, 1, 2)
}

# Inside the steady-state 8-block dual-band tile loop:
let eq_or_hn = eq | hn_in;
let xv = eq | vnb;
let d0 = (((eq_or_hn & vpb) + vpb) ^ vpb) | eq_or_hn | vnb;
let hp = vnb | ((d0 | vpb) ^ all1);
let hn = vpb & d0;
let hp_out = hp >>> 63;
let hn_out = hn >>> 63;
let hp_s = (hp << 1) | hp_in;
let hn_s = (hn << 1) | hn_in;
vpb = hn_s | ((xv | hp_s) ^ all1);
vnb = hp_s & xv;
sc_acc = sc_acc + (hp_out - hn_out);
# Carry bit out of lane 3 for next 8-block band (no port-5 extract):
let hp_bit = (i64x4_signmask(hp) >> 3) & 1;
```

## 5. Deterministic Non-AVX2 Fallback Semantics & Implementation Status

The first implementation slice (`Type::I64x4` + `i64x4_*` builtins) is implemented in the Heme frontend (`src/compiler.rs`) and LLVM backend (`src/llvm.rs`), with CLI target selection `heme llvm <input.heme> [--cpu native] [-o output]`.

### Deterministic fallback semantics on non-AVX2 targets
Every `i64x4` operation has bit-identical, target-independent semantics regardless of whether the target CPU has AVX2:
- **Arithmetic (`+`, `-`)**: Wrapping two's-complement 64-bit integer arithmetic per lane.
- **Bitwise (`&`, `|`, `^`) & `i64x4_select(mask, a, b)`**: Pure bitwise `(mask & a) | (~mask & b)` per lane (no target-dependent top-bit-only blend ambiguity).
- **Shifts (`<<`, `>>`, `>>>`)**: Shift counts (scalar `i64` or per-lane `i64x4`) are masked with `& 63` per lane before shifting, avoiding LLVM poison/UB on shift counts `>= 64` or `< 0`.
- **Memory (`i64x4_load`, `i64x4_store`)**: Bounds-checked `idx >= 0 && idx + 4 <= len` (64-bit range check, aborts on violation) with `align 8` unaligned `<4 x i64>` access.
- **`i64x4_signmask(v)`**: Always returns a 4-bit `i32` (`0..15`) where bit `k` is bit 63 of lane `k`.
- **Target lowering**:
  - Default (`heme llvm`, no `--cpu`): emits portable LLVM IR `<4 x i64>` compiled with baseline x86-64 (`clang -O3`), which LLVM deterministically legalizes to 2× 128-bit SSE2 operations (0 AVX2 instructions emitted).
  - Native (`heme llvm --cpu native`): passes `-march=native` to `clang`, lowering `<4 x i64>` directly to 256-bit AVX2 (`vpaddq`, `vpermq`, `vpblendd`, `vmovmskpd`, `vpsrlq`, `vpsllq`).
  - ARM64 / non-x86 LLVM targets: LLVM automatically legalizes `<4 x i64>` to 2× NEON or scalar `i64` with identical semantics.
- **WASM and direct native x86-64 ELF backends**: Not yet implemented in this slice; both backends explicitly reject modules using `i64x4` with a clear compile error pointing to the LLVM backend.

### General Sound Loop Range-Versioning BCE (`src/llvm.rs`)

To eliminate inner-loop bounds-check overhead generally (without any benchmark-specific hack), `src/llvm.rs` implements:
- **`!invariant.load !0` on array length headers** and single-branch unsigned bounds checks (`icmp ult i64 %wide, %len` for scalar, `len >= w && (u64)wide <= (u64)(len - w)` for `i64x4_load`/`i64x4_store`).
- **General counted-loop range versioning (`try_compile_range_versioned_while`)**:
  - For any `while iv < limit` (or `<=`) loop incrementing `iv` by `+1` at loop end with no top-level `continue` and loop-invariant `limit`, collects:
    1. Direct affine accesses `arr[iv + c]` (scalar and `i64x4_load`/`i64x4_store`),
    2. Direct loop-invariant accesses `arr[inv]`, and
    3. Indirect flat-table accesses `table[idx_arr[iv + c] + inv_terms...]` (scalar and `i64x4_load`/`i64x4_store`) where `idx_arr` is content-invariant in the loop.
  - Emits a sound pre-loop guard (direct range + `i32` no-overflow checks, followed by a vectorized `min`/`max` scan over the proven-in-bounds `idx_arr` slice checking both `i32` intermediate-sum no-overflow and `table` bounds) dispatching to a **fast loop** (omitting proven-safe checks) or the **slow loop** (original per-element checked body, preserving exact OOB abort semantics and conditional-branch non-trapping).

### Heme TB8 vs C Prototype Measurements (Intel Xeon AVX2)

Ported `levenshtein_myers_tb8` (`benchmarks/levenshtein_bitparallel_argv/bench_simd_tb8.heme`) uses only general `i64x4` operations, including a contiguous `i64x4_load` rolling-window anti-diagonal gather (2 contiguous 256-bit loads + 4 `vpblendd` shuffles per step instead of 8 scalar gathers), and is oracle-verified against classical `O(n^2)` DP on both baseline SSE2 and native AVX2 (`tests/simd_i64x4.rs`).

Repeated in-process compute (median `us/call`, same-machine apples-to-apples after range-versioning BCE + contiguous `i64x4_load`):

| Workload | Heme PR #33 LLVM | Heme TB8 SSE2 (fallback) | Heme TB8 AVX2 (`--cpu native`) | C PR #33 | C TB8 AVX2 |
|---|---:|---:|---:|---:|---:|
| `bench_4096` (`d=348`, 8.5%) | 81.63 us | 68.32 us (1.19x) | **55.62 us (1.47x)** | 76.02 us | 41.23 us (1.84x) |
| `med_4096` (~35% edits) | 190.37 us | 141.11 us (1.35x) | **106.49 us (1.79x)** | 188.40 us | 88.59 us (2.13x) |
| `high_4096` (~75% edits) | 542.50 us | 394.40 us (1.38x) | **286.28 us (1.89x)** | 570.15 us | 250.95 us (2.27x) |
| `big_16384` (~8.5% edits) | 729.66 us | 546.37 us (1.34x) | **416.34 us (1.75x)** | 737.98 us | 343.59 us (2.15x) |

1-shot end-to-end process latency (`n = 4096`, 31-round median):
- Heme PR #33 LLVM (`--cpu native`): `0.246 ms` (min `0.228 ms`)
- Heme TB8 LLVM (baseline SSE2): `0.227 ms` (min `0.200 ms`)
- Heme TB8 LLVM (`--cpu native` AVX2): `0.220 ms` (min `0.195 ms`)

Takeaways:
- **General BCE + contiguous `i64x4_load` closed most of the Heme-vs-C gap**: Heme PR #33 scalar improved from `128.9 us` to `81.6 us` (matching C PR #33 scalar across all 4 workloads), and Heme TB8 AVX2 improved from `85.7 us` to **`55.6 us`** on `bench_4096` (`286.3 us` vs `251.0 us` on `high_4096`, within 14–35% of hand-tuned C AVX2).
- **Compute win, not a startup win**: At `n = 4096`, OS process launch (~0.17 ms static Heme) still dominates 1-shot wall time, so the ~26 us compute saving yields only a modest ~0.026 ms 1-shot improvement (`0.246 ms` -> `0.220 ms`), while larger or higher-distance inputs see the full **1.47x–1.89x** compute speedup.

## 6. Future Backend Lowering Plan

### WASM backend (`src/compiler.rs`)
- Stage 1 (bootstrap correctness): scalarize `i64x4` into 4 `i64` locals/stack slots (zero WASM feature requirement, passes `wasmi` immediately).
- Stage 2 (WASM SIMD): lower `i64x4` to 2x `v128` (`i64x2.*`, `v128.bitselect`, `i64x2.bitmask`).

### Direct native x86-64 ELF backend (`src/native.rs`)
- Stage 1: scalarize `i64x4` into 4 stack/register `i64` values so all backends share identical semantics.
- Stage 2: emit VEX-encoded AVX2 (`ymm0`–`ymm15`) gated behind a target CPU feature profile (`--cpu avx2` / runtime CPUID check).
