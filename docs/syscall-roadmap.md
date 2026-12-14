# Heme Syscall & OS Capability Layer Roadmap

This document tracks the incremental PR sequence for Heme's no-libc Linux syscall and OS capability layer, preserving minimal static-ELF startup (`283 B` direct-native `exit42`, `~0.24 ms` wall time) while advancing toward zero-cost typed capabilities, `io_uring`, `aarch64`, and compiler-synthesized sandboxes.

## PR Sequence

### PR 1 (Merged): Typed Syscall / Error-Result Foundation + vDSO Clock + EINTR/Short-I/O
- **Pure error decoders:** `sys_is_err(rc: i64) -> bool` and `sys_errno(rc: i64) -> i32` implementing Linux's `-4095..-1` unsigned range check in registers with zero heap allocation.
- **Typed non-trapping syscall primitives** across direct-native (`src/native.rs`) and LLVM (`src/llvm.rs`), plus typechecker/comptime/WASM-import parity:
  - `sys_openat(dirfd, path, flags, mode) -> i64` (`with fs`, retries `EINTR`)
  - `sys_close(fd) -> i64` (`with fs`, never retries `EINTR` per Linux `close(2)` semantics)
  - `sys_read(fd, max_bytes) -> { data: str, errno: i32 }` (`with fs`, single `read(2)` with `EINTR` retry, `EINVAL` on negative `max_bytes`)
  - `sys_write(fd, data) -> i64` (`with fs`, full short-write loop with `EINTR` retry)
  - `sys_lseek(fd, offset, whence) -> i64` (`with fs`)
  - `sys_fstat_size(fd) -> i64` (`with fs`)
  - `sys_clock_gettime_ns(clock_id) -> i64` (`with clock`, lazy `auxv` `AT_SYSINFO_EHDR` vDSO `__vdso_clock_gettime` with seamless `SYS_clock_gettime(228)` fallback)
- **Hardening of existing builtins:**
  - `clock_monotonic_ns()` upgraded to vDSO fast path in both backends.
  - `print`, `read_file`, `write_file` hardened with `EINTR` retry loops.
  - `llvm.rs` `heme_rt_read_file` switched from `lseek(SEEK_END)` to `fstat(5)` + minimum capacity, enabling `/proc` and pipe reads consistently across backends.
  - `native.rs` `_start` exits via `SYS_exit_group(231)` instead of `SYS_exit(60)`.

### PR 2 (This PR): Modern Filesystem, Environment & Entropy (`statx`, `openat2`, `auxv`/`envp`, `getrandom`)
- **Modern typed filesystem primitives** across the typechecker, direct-native backend, LLVM backend, WASM import surface, and self-hosted typechecker/comptime effect exclusions:
  - `sys_statx(dirfd, path, flags, mask) -> { errno, gid, ino, mode, mtime_ns, nlink, size, uid }` using Linux `statx(332)` with the positive errno magnitude decoded from Linux `-errno` results in `errno` and zeroed metadata on failure.
  - `sys_openat2(dirfd, path, flags, mode, resolve) -> i64` using Linux `openat2(437)` and supporting `RESOLVE_BENEATH`/`RESOLVE_IN_ROOT` resolution policies, with `EINTR` retry.
  - `sys_mkdirat`, `sys_unlinkat`, `sys_renameat2`, `sys_ftruncate`, and `sys_fsync` returning exact raw syscall results without lossy trapping.
  - `sys_getdents64(fd, max_bytes) -> { data, errno }` using the same length-prefixed byte-string result contract as `sys_read`.
- **Environment and entropy capabilities:** new granular `env` and `entropy` effects. `sys_envp_count`/`sys_envp(index)` expose copied process environment strings; `sys_auxv(key)` lazily walks the initial process stack after `envp` and exposes dynamic vector entries including `AT_PAGESZ` and `AT_RANDOM`; `sys_getrandom(max_bytes)` returns `{ data, errno }`, validates negative lengths as `EINVAL`, retries `EINTR`, and preserves partial success byte counts exactly.
- **`O_CLOEXEC` hardening:** high-level `read_file`/`write_file` opens now include `O_CLOEXEC` in both native backends. Raw `sys_*` primitives continue to expose exactly the flags callers request.
- **Runtime invariants:** LLVM heap results use only the existing per-thread TLS bump allocator; direct-native emits syscall code only when the corresponding builtin is used, so the static no-libc `exit42` ELF remains exactly `283 B`. No libc, dynamic linker, or global mutable cache is introduced for `envp`/`auxv` access.

### PR 3: Process & Pipe Primitives
- `pipe2(O_CLOEXEC)`, `dup3`, `fcntl`, `clone3`/`execveat`/`waitid`, `pidfd_open`, `pidfd_send_signal`, `rt_sigaction`/`rt_sigprocmask`.

### PR 4: Networking & Readiness Multiplexing
- `socket(..., SOCK_CLOEXEC)`, `bind`, `listen`, `accept4`, `connect`, `sendto`/`recvfrom`, `setsockopt`/`getsockopt`.
- `epoll_create1`, `epoll_ctl`, `epoll_pwait2`, `eventfd2`, `timerfd_*`.
- Native `/etc/resolv.conf` UDP/TCP DNS resolver so static Linux networking stays libc-free.

### PR 5: `io_uring` Completion Capability (`RingCap`)
- `io_uring_setup` (`SINGLE_ISSUER | DEFER_TASKRUN | COOP_TASKRUN`), `io_uring_enter`, `io_uring_register`.
- Completion-oriented API paired with affine buffer ownership for cancellation safety; automatic `epoll_pwait2` fallback in containers that block `io_uring_setup`.

### PR 6: `aarch64` Linux ABI & Compiler-Synthesized Sandboxes (`seccomp-bpf` + Landlock)
- Target-parameterized syscall tables (`asm-generic/unistd.h` + `svc #0` on `aarch64`, dynamic `AT_PAGESZ`).
- Emit static `seccomp-bpf` allowlists + `PR_SET_NO_NEW_PRIVS` and Landlock rulesets derived directly from the transitive effect graph already recorded in `.heme.artifact`.
- Static-PIE (`ET_DYN`) + guard pages for direct-native ELF hardening.

## Integration Boundaries with PR #40 (Structured Parallelism — Merged)

PR #40 (`0206230`) introduced a no-libc LLVM worker pool (`clone`/`futex`/`arch_prctl`), TLS-per-thread heap slabs (`%fs:0` → `@heme_tls_slabs`), and thread-safe write-once atomic memoization. PR #45 integrates with it explicitly:
1. **Isolated Runtime IR Block:** All syscall and vDSO LLVM helpers live in `LLVM_SYSCALL_RUNTIME_IR` appended after `LLVM_RUNTIME_IR`, leaving `MAIN_WRAPPER_IR`, `@heme_tls_slabs`, `@heme_rt_par_*`, and `@heme_rt_malloc` untouched.
2. **TLS-Per-Thread Allocation & Scoped Heap Reset:** `heme_rt_sys_read` and `heme_rt_read_file` allocate exclusively through `@heme_rt_malloc` (per-thread `%fs:0` slab) in LLVM and return the allocated string/record to the caller so escape analysis preserves them across scoped heap reset. `heme_rt_sys_clock_gettime_ns` performs zero heap allocations. Until ownership/freeing or a reusable mutable byte-buffer syscall exists, repeated `sys_read` allocations are retained outside scoped calls. The `hcat` example avoids extra write copies and is bounded-memory on both LLVM and direct-native because its scalar `hcat_pump(fd)` helper is heap-scoped; see `docs/direct-native-runtime-heap.md` for the direct-native fixed-arena design and residual limitations.
3. **Worker Pool & `_start` Compatibility:** `heme_start` preserves `@heme_argc` and `@heme_argv` after `arch_prctl(ARCH_SET_FS)`. Lazy vDSO resolution walks `@heme_argv + @heme_argc + 1` and works identically before and after `par_map` initializes worker threads.
4. **Thread-Safe Write-Once vDSO Memoization (Both Backends):** Both LLVM (`@heme_vdso_probed` + `@heme_vdso_clock_gettime` via `cmpxchg acq_rel acquire` + `store atomic ... release`) and direct-native (`[0x500018]` + `[0x500010]` via `lock cmpxchg` + x86-64 TSO acquire/release) implement the same 3-state protocol (`0 = unprobed`, `1 = probing`, `2 = ready`), matching PR #40's memoization protocol with zero lock overhead after resolution.
