# LLVM runtime heap: page-level costs

The LLVM backend's `heme_rt_malloc` is a bump allocator over anonymous `mmap`
chunks. It never frees or reuses memory, so every object stays valid for the
whole process. Arrays and slices are reference-like mutable memory, so this
lifetime rule is what makes aliasing safe. The changes described here leave it
unchanged: no byte is ever handed out twice.

Two OS-level costs dominated array-heavy programs:

1. **Zero-fill page faults.** The first touch of each 4 KiB page traps into
   the kernel, which zero-fills the page.
2. **Redundant fills.** `array(n, v)` stored `v` into every element even
   when `v` was zero, which touched (and faulted in) every page up front.

## What the runtime does now

- **Lazy zero init.** `heme_rt_malloc` always returns zeroed bytes (fresh
  `mmap` memory, or scoped-reset memory it re-zeroes, see below), so `array(n, v)` with a scalar `v` (`i32`, `i64`,
  `bool`) skips its fill loop when `v == 0` at runtime. A literal `0` was
  already skipped at compile time. Pages the program never touches are never
  faulted in.
- **Transparent huge pages for large allocations.** A request larger than the
  1 MiB chunk size gets its own mapping, rounded up to a multiple of 2 MiB and
  marked `madvise(MADV_HUGEPAGE)`. Each 2 MiB is then one fault instead of 512.
  If THP is disabled the `madvise` result is ignored and normal pages are
  used. The rest of the rounded mapping becomes the current bump chunk, so the
  next small allocations use it instead of mapping a new 1 MiB chunk.

## Scoped reset for calls whose allocations die

`heap_scoped_functions` in `src/llvm.rs` picks functions whose heap
allocations provably cannot outlive the call. Heme has no globals and no field
assignment, so a heap pointer made during a call can only escape through:

1. the return value, or
2. an index store into a mutable array reachable from a parameter.

A function qualifies when all of these hold:

- its return type is `i32`, `i64`, `bool` or `unit`;
- every parameter type is free of mutable containers that can hold pointers
  (arrays/slices of `i32`/`i64`/`bool`, strings, and tuples/records/enums
  built only from those);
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

The dirty slot records the highest offset reached in the current chunk.
`heme_rt_malloc` zeroes the part of a new allocation below it, so reused
memory reads as zero exactly like fresh `mmap` memory.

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
  `i32`/`i64`/`bool`, mutable or not, and recurses through borrows, tuples,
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
- `main` is never scoped, and neither are loop bodies or blocks inside a
  function. Only whole calls are.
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
