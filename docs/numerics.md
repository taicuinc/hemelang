# Numerical and image computing in Heme

The bootstrap compiler embeds these modules. A project can import them
without a checkout. Use `heme std matrix --json` to get signatures and the
payload types of every result variant.

```sh
heme test examples/matrix.heme --json
heme test examples/image.heme --json
heme test examples/gpu.heme --json
```

These run the Heme reference implementations in fresh Wasm32 instances.
Use `heme run examples/matrix.heme --backend llvm --strict` for a native run.

## Vectors and matrices

| Module | Operations |
| --- | --- |
| `std:vector` | `dot32`, `dot64`, `norm32`, `norm64`, `axpy32`, `axpy64` |
| `std:matrix` | `matrix`, `identity`, `transpose`, `matadd` and `matmul` with suffix 32 or 64, plus `solve64` |
| `std:math` | Double-precision scalar operations including logarithms, exponentials and trigonometry |
| `std:gpu` | Single-precision element kernels for scaled addition, transpose and multiplication |
| `std:image` | Pure RGBA8 packing and PNG encoding |
| `std:png_stream` | Stream an RGBA8 PNG to an open descriptor with `fs,buffer` |

```heme
import "std:vector";

fn test_scale() -> bool {
  let mut y = [1.0, 2.0];
  let x = [3.0, 4.0];
  axpy64(&mut y, 2.0, x) && y[0] == 7.0 && y[1] == 10.0
}
```

Scaled addition writes `y[i] + a * x[i]` to each position. Unequal lengths
return false before any write. The dot product returns `Dot32::Value(x)` or
`Dot32::LengthMismatch` and similarly for double precision. Norms scale their
inputs before squaring to avoid unnecessary overflow and underflow.

Matrices use immutable row-major storage. Element `(r,c)` is at
`data[r * cols + c]`. All operations validate shapes even for manually
constructed records. Dimensions must be positive and their product must equal
the length. Large output sizes are checked in `i64` before allocation.
Allocation can still fail if the host or Wasm instance runs out of memory.

```heme
import "std:matrix";

fn test_product() -> bool {
  let a: Matrix32 = { rows: 1, cols: 2, data: [3f32, 4f32] };
  let b: Matrix32 = { rows: 2, cols: 1, data: [6f32, 6f32] };
  match matmul32(a, b) {
    Matrix32Result::Ok(c) => { c.data[0] == 42f32 }
    Matrix32Result::Err(e) => { false }
  }
}
```

`solve64(a, b)` solves `A X = B` with partial pivoting for one or more
right-hand sides. The inputs are preserved. Errors distinguish invalid
shapes, incompatible dimensions, oversized results, zero pivots and
non-finite inputs or solutions. Near-singular systems can yield inaccurate
answers even when the solve succeeds. Check the residual against the scale
of your input. See [matrix.heme](../examples/matrix.heme).

## SIMD

The LLVM backend recognizes an independent, contiguous float store followed
by an increment of one. For example, a loop body can update a row with
`out[dst + j] = out[dst + j] + a * x[src + j]`. The range check must cover
every memory access. A read at a different offset on the same array uses the
original scalar loop. After a full-width prefix, the scalar loop handles
the remaining columns. Each vector batch covers 16 single-precision or 8
double-precision values. LLVM chooses the target registers.

Matrix multiplication reuses each output vector for four consecutive terms
in the original order. The compiler requests separate multiplication and
addition and preserves reduction order. [Simd.lean](../proofs/Simd.lean)
proves the partition, lane bounds and equivalence for independent updates.
It assumes the range and independence conditions. Compiler recognition,
pointer comparisons and hardware float behavior need separate tests.
[Affine.lean](../proofs/Affine.lean) covers wrapping integer recurrences,
linear sums and sums of squares.

In a source checkout, run `python3 benchmarks/matrix/measure.py --rounds 21`
for a single-threaded f32 comparison with the matching optimized Rust loop.
The harness times allocation and multiplication, alternates process order
and checks a digest over every result bit pattern outside the timed region.
Use `--json` for individual timings and `--before PATH` to measure a previous
compiler on the same Heme source. This comparison covers one CPU algorithm.

## WebGPU

The same [example](../examples/gpu.heme) can run on the CPU with `par_map`
or supply a function to the WebGPU compiler.

```sh
heme gpu examples/gpu.heme --fn gpu_matmul32 --json
heme gpu examples/gpu.heme --fn gpu_matmul32 -o product.wgsl
heme gpu examples/gpu.heme --fn gpu_matmul32 --js -o product.mjs
```

In a WebGPU-enabled host, use the generated module as follows.

```js
import {run} from "./product.mjs";
const adapter = await navigator.gpu.requestAdapter();
if (!adapter) throw new Error("A WebGPU adapter is required");
const device = await adapter.requestDevice();
try {
  const a = Float32Array.of(1, 2, 3, 4, 5, 6);
  const b = Float32Array.of(1, 4, 2, 5, 3, 6);
  const values = await run(device, 4, a, b, 3, 2);
  console.log(values); // Float32Array [14, 32, 32, 77]
} finally {
  device.destroy();
}
```

For matrix multiplication the caller supplies `rows * cols` as the output
count, followed by `a`, `b`, `inner` and `cols`. Check the input shapes
before dispatch. The GPU functions implement individual elements. Use
`std:matrix` when you need high-level dimension validation.

- The first kernel parameter is an implicit `i32` index. A kernel returns one
  `i32` or `f32`. It can take up to six further inputs, each a scalar or
  read-only slice of those types. Use `Int32Array` or `Float32Array` for
  slices. Nonempty launches require nonempty input buffers.
- Supported bodies include local scalar bindings, arithmetic, comparisons,
  conditionals, loops, `len`, checked input loads, `f32(i)` and `f32_sqrt`.
  Calls to user functions, effects, writable inputs and allocation are
  rejected. Keep floating-point inputs and intermediate results finite.
  Compare GPU results with a tolerance appropriate to the computation.
  [WGSL floating-point evaluation](https://www.w3.org/TR/WGSL/#floating-point-evaluation)
  permits rounding differences.
- The JavaScript runner caches a pipeline per device, validates the dispatch
  against [WebGPU device limits](https://www.w3.org/TR/webgpu/#limits),
  uploads input snapshots and copies results back. It checks [WebGPU error scopes](https://www.w3.org/TR/webgpu/#error-scopes)
  for validation, memory and internal errors. Failed pipeline creation can be retried.
  Upload and readback cost can
  dominate small workloads. It never selects a fallback device itself.
- For direct use of WGSL, bind a writable output array at 0, a zeroed
  atomic `u32` at 1 and consecutive read-only inputs starting at 2, all
  in group 0. Launch `ceil(count / 64)` workgroups along X. Discard all
  output if the status is nonzero. Bits 1, 2, 4 and 8 flag invalid indexing,
  integer division by zero, exceeding 65,536 total loop iterations per
  invocation and invalid float division or square root, respectively.

To run the [device test](../tests/webgpu.mjs) with a WebGPU-capable Deno
installation, generate one or more example modules first.

```sh
heme gpu examples/gpu.heme --fn gpu_axpy32 --js -o axpy.mjs
heme gpu examples/gpu.heme --fn gpu_matmul32 --js -o product.mjs
heme gpu examples/gpu.heme --fn gpu_transpose32 --js -o transpose.mjs
heme gpu examples/gpu.heme --fn transform --js -o transform.mjs
deno run --unstable-webgpu --allow-read=. tests/webgpu.mjs axpy.mjs product.mjs transpose.mjs transform.mjs
```

Node can run `node tests/webgpu.mjs axpy.mjs` to test host argument handling,
retry behavior and buffer cleanup under injected failures without a device.

## PNG encoding

`image_png(width, height, pixels)` accepts row-major `0xAABBGGRR` words.
`image_rgba(r,g,b,a)` packs the low eight bits of each channel. Match on
`ImagePng::Ok(bytes)`, `ImagePng::InvalidShape` or `ImagePng::TooLarge`.
Encoding is pure and uses stored DEFLATE blocks. Writing the byte string
with `write_file` requires the `fs` effect.

The portable encoder uses four bytes of temporary array storage per output
byte, in addition to its input and final byte string. See
[image.heme](../examples/image.heme) for a pure example.

For strict streaming, import `std:png_stream` and call
`png_stream(fd, width, height, pixels)` with effects `fs,buffer`.
It writes a PNG with a 65,560-byte block buffer and returns zero or a
positive errno. The caller owns and closes the descriptor. The encoder
updates CRC-32 and Adler-32 as it writes each block. The earlier
`std:png` interface remains available with the legacy memory profile.
