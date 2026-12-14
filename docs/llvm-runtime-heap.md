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

- **Lazy zero init.** Fresh `mmap` memory is already zero, and the allocator
  never reuses bytes, so `array(n, v)` with a scalar `v` (`i32`, `i64`,
  `bool`) skips its fill loop when `v == 0` at runtime. A literal `0` was
  already skipped at compile time. Pages the program never touches are never
  faulted in.
- **Transparent huge pages for large allocations.** A request larger than the
  1 MiB chunk size gets its own mapping, rounded up to a multiple of 2 MiB and
  marked `madvise(MADV_HUGEPAGE)`. Each 2 MiB is then one fault instead of 512.
  If THP is disabled the `madvise` result is ignored and normal pages are
  used. The rest of the rounded mapping becomes the current bump chunk, so the
  next small allocations use it instead of mapping a new 1 MiB chunk.

## Not done (and why)

- **Freeing or reusing objects.** Reclaiming memory while an alias could still
  observe it is unsound. Scope-, liveness-, or region-based reclamation needs
  compiler escape analysis or an ownership discipline. None exists yet, so
  repeated workloads still map fresh pages on every run.
- **`MAP_POPULATE` or pre-faulting chunks.** This zero-fills memory the
  program might never touch, which hurts small one-shot programs. Lazy zero
  init gives most of the benefit without that cost.
