# LLVM runtime heap: page-level costs

The LLVM backend uses a bump allocator over anonymous mappings. The
process and worker arenas retain objects across calls unless the compiler
proves that a call can safely rewind its allocation mark. Aliases of
mutable slices must remain valid across every reset. The page measurements
below describe the original x86-64 Linux runtime.

Two OS-level costs dominated array-heavy programs:

1. **Zero-fill page faults.** The first touch of each 4 KiB page traps into
   the kernel, which zero-fills the page.
2. **Redundant fills.** `array(n, v)` stored `v` into every element even
   when `v` was zero, which touched (and faulted in) every page up front.

## What the runtime does now

- **Lazy zero init.** `heme_rt_malloc` always returns zeroed bytes (fresh
  `mmap` memory, or scoped-reset memory it re-zeroes, see below), so `array(n, v)` with a scalar `v` (`i32`, `i64`,
  `bool`, `f32`, `f64`) skips its fill loop when the bit pattern of `v` is zero. Floating-point negative zero still requires a fill. A literal `0` was
  already skipped at compile time. Pages the program never touches are never
  faulted in.
- **Transparent huge pages for large allocations.** A request larger than the
  1 MiB chunk size gets its own mapping, rounded up to a multiple of 2 MiB and
  marked `madvise(MADV_HUGEPAGE)`. Each 2 MiB is then one fault instead of 512.
  If THP is disabled the `madvise` result is ignored and normal pages are
  used. The rest of the rounded mapping becomes the current bump chunk, so the
  next small allocations use it instead of mapping a new 1 MiB chunk.

## Scoped reset for calls whose allocations die

`heap_scoped_functions` in `src/compiler.rs` picks functions whose heap
allocations provably cannot outlive the call. Heme has no globals and no field
assignment, so a heap pointer made during a call can only escape through:

1. the return value, or
2. an index store into a mutable array reachable from a parameter.

A function qualifies when all of these hold:

- its return type is `i32`, `i64`, `f32`, `f64`, `bool` or `unit`;
- every parameter type is free of mutable containers that can hold pointers
  (arrays/slices of `i32`/`i64`/`f32`/`f64`/`bool`, strings, and tuples/records/enums
  built only from those);
- it cannot pass a heap address to foreign code directly or through callees (the compiler conservatively excludes all foreign calls),
- it is not `main` and not memoized;
- it allocates, directly or through a callee that is not itself scoped.

Callees need no special check: anything a callee returns or stores into a
caller array is still bounded by the caller's own return and parameter types.

Such a function gets a wrapper that calls `heme_rt_heap_mark`, calls the body
(emitted `noinline`, so none of its memory accesses can be moved past the
reset), then calls `heme_rt_heap_reset`. Both helpers read and write only the
calling thread's allocator slab (`%fs:0`, the same per-thread slot `par_map`
workers use): slot 1 is the chunk base, slot 2 the offset, slot 3 the chunk
end and slot 4 the dirty high-water mark. The reset moves the offset back to
the mark. If the call mapped a new chunk, the reset goes to offset 0 of that
chunk instead, since everything in the chunk was allocated during the call.
Objects allocated before the call are never touched, nested scoped calls reset
to their own, later, marks, and a reset never touches another thread's slab,
so no lock is needed.

Scalar `par_map` bodies that allocate temporary objects also get a mark
on the thread running each element. The caller allocates the result
buffer before dispatch. The worker stores its scalar result there before
rewinding its local heap. Pointer-valued elements keep their storage.
See [the memory reuse tests](../tests/region_tests.rs) for both cases.

The dirty slot records the highest offset reached in the current chunk.
`heme_rt_malloc` zeroes the part of a new allocation below it, so reused
memory reads as zero exactly like fresh `mmap` memory.

`sys_read`, `sys_getdents64` and `sys_getrandom` reserve a dirty buffer
for the full request. After the syscall, `heme_rt_finish_read` writes the
length, terminator and result fields. An error or EOF produces an empty
string. If the buffer still ends at the current allocation offset in the
same chunk, the runtime reclaims the unused tail with `heme_rt_heap_reset`.
It retains the four-byte header, returned bytes and NUL, rounded up to 16
bytes. The original end remains covered by the dirty mark so a later
zero-initialized array cannot expose stale data.

### Scoped calls inside `par_map` workers

A scoped call on a worker resets only memory that worker allocated after the
mark. That memory cannot reach the `par_map` output array or any other
pre-existing object:

- The output array is written only with the body's result value. A scoped
  call returns a scalar, so a result value is never an object allocated inside
  a scoped call.
- `par_map` captures are frozen recursively (`[mut T]` becomes `[T]` at every
  level, mutable borrows are rejected, enums with mutable memory are
  rejected), so worker code cannot store into captured memory at all.
- Storing into memory reachable from a parameter needs an index store
  (`Stmt::IndexAssign`) into an array whose element type holds a pointer.
  Borrow variables cannot be reassigned and there is no field assignment.
  `pointer_store_free` rejects every array/slice whose element is not
  `i32`/`i64`/`f32`/`f64`/`bool`, mutable or not, and recurses through borrows, tuples,
  records and enum payloads, so such a parameter at any nesting depth
  disqualifies the function. Strings are immutable.
- Memo tables are static `i32` arrays, and the runtime keeps no heap pointers
  across calls.

`tests/parallel_tests.rs` checks this both ways: scoped work on workers next to
live `par_map` results, and stores through records, tuples, enums, mutable
borrows, nested arrays and string arrays, which must stay unscoped and keep
their stored arrays.

Example: a Wagner–Fischer `distance(a: str, b: str) -> i32` that allocates
`prev`/`curr` on every call now reuses the same bytes on every call.

Limitations:

- The test is type-based. A function that returns a pointer type, or takes a
  parameter like `[mut [i64]]`, is never scoped, even if it doesn't actually
  leak.
- `main` and ordinary loop bodies keep their allocations. Eligible scalar
  `par_map` bodies can reset after each element.
- Memory abandoned in an old chunk when a scoped call maps a new one is not
  returned.
- A scoped function that runs `par_map` reclaims only the calling thread's
  allocations; what workers allocated for it stays allocated (safe, not
  reclaimed).

## Not done (and why)

- **General freeing.** Outside scoped calls, objects are never freed: doing so
  while an alias could still observe them is unsound, and finer liveness or
  region analysis does not exist yet.
- **`MAP_POPULATE` or pre-faulting chunks.** This zero-fills memory the
  program might never touch, which hurts small one-shot programs. Lazy zero
  init gives most of the benefit without that cost.
