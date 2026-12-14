# Direct-native runtime heap: scoped reset

The direct-native x86-64 backend uses a fixed 1 GiB static writable heap
reservation at `0x500000`. The first metadata bytes hold argv/argc, the
linear-recursion memo cache, and vDSO cache state; `r15` is the bump pointer
for the object arena. Outside scoped calls this remains a leak-only arena:
objects are never freed because arrays and slices are reference-like mutable
memory and aliases may observe them for the rest of the process.

## Scoped calls

Direct-native uses the same `heap_scoped_functions` type-based escape analysis
as the LLVM backend. A function may be scoped only when:

- it returns `i32`, `i64`, `bool` or `unit`;
- every parameter type is free of mutable containers that could store a heap
  pointer (scalar arrays/slices, strings, and immutable composites made only
  from those are accepted);
- it is not `main`;
- it allocates directly or through an unscoped callee.

The result is deliberately conservative. For example, a function returning an
array, enum, record, tuple, slice or string is never scoped, and neither is a
function whose parameters can reach mutable pointer-containing memory.

A scoped function is always emitted with a frame. Its prologue stores the entry
`r15` bump pointer in a private frame slot. Every generated epilogue, including
epilogues reached by early `return` statements, first updates the heap dirty
high-water qword at `0x504020` and then restores `r15` from that slot. Traps
use `ud2` and do not return, so there is no abandonment path that can leave a
live caller observing reused memory. Marks are naturally LIFO for nested and
recursive synchronous calls: an inner call can reset only bytes allocated after
its later entry mark, while the outer call's earlier objects remain below that
point.

The dirty high-water qword is metadata, not object memory. It records the
highest bump-pointer value observed at a scoped reset. When `array(n, 0)` (or
the false/zero i64/bool forms) allocates memory below that mark, the emitted
allocation code zeroes only the overlapping element bytes with `rep stosb`.
Bytes at or above the high-water mark are first-touch static-heap bytes and are
already zero. This is an allocation-based overapproximation of dirtiness, not a
write precise tracker. Other object constructors initialize every semantically
visible byte they hand out; spare capacity is not visible to Heme code.

`par_map` in the direct-native backend is currently serial, so scoped calls in
its body use the same single `r15` arena in ordinary LIFO order. If direct-native
`par_map` becomes parallel, scoped reset must first gain per-thread heap slabs;
a shared `r15` and shared high-water mark would not be sound across workers.

Direct-native has no general memoization wrapper. Its specialized
linear-recursion memo cache contains raw cache-hit `ret` paths that cannot run
scoped epilogues, so functions with that shape are excluded from heap scoping.
They remain correct but do not reclaim memory.

Artifact emission treats scoped epilogues and zeroing code as ordinary function
bytes. The existing deterministic slot capacity calculation therefore accounts
for them automatically; no artifact padding or range boundary is reused for
object memory.

## Bounded streaming example

After PR #60's scalar `hcat_pump(fd) -> i32` decomposition, each direct-native
`sys_read` chunk and write-copy temporary dies before `hcat_pump` returns. The
helper is heap-scoped on both backends. On this VM, direct-native `hcat`
streaming either 32 MiB or 128 MiB to `/dev/null` peaked at 128 KiB RSS, and a
32 MiB output stream matched the input SHA-256 exactly. The regression test
`direct_native_hcat_streaming_rss_is_bounded` caps a 32 MiB stream at 8 MiB
RSS; unscoped direct-native memory use is proportional to the input size.

## Residual limitations

- The analysis is type-based and conservative. Functions are rejected even when
  a human can prove their objects do not escape.
- Only whole calls are scoped. `main`, loop bodies and smaller blocks are never
  scoped.
- Memory allocated outside scoped calls, and memory whose type may escape one,
  is still never reclaimed. Large programs can still exhaust or pass the fixed
  static heap; most non-syscall allocation sites do not yet have the syscall
  buffer heap guard.
- The high-water mark overapproximates dirty memory. Reused zero-initialized
  arrays pay re-zeroing on every scoped reuse, and the runtime does not attempt
  page-level laziness inside the static reservation.
- Specialized linear-recursion memoized functions are excluded.
- Direct-native `par_map` is serial today. The current design is not a TLS
  design and must not be reused unchanged for a parallel direct-native worker
  pool.
- There is no general freeing, ownership system, or compaction.
