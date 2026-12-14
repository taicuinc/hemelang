# Heme Syscall & OS Capability Layer Roadmap

This document tracks the incremental PR sequence for Heme's no-libc Linux syscall and OS capability layer, preserving minimal static-ELF startup (`171 B` direct-native `exit42`, `~0.24 ms` wall time) while advancing toward zero-cost typed capabilities, `io_uring`, `aarch64`, and compiler-synthesized sandboxes.

## PR Sequence

### PR 1 (This PR): Typed Syscall / Error-Result Foundation + vDSO Clock + EINTR/Short-I/O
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

### PR 2: Modern Filesystem, Environment & Entropy (`statx`, `openat2`, `auxv`/`envp`, `getrandom`)
- Capture `envp`, `AT_PAGESZ`, and `AT_RANDOM` from `auxv` lazily.
- Add `sys_statx`, `sys_openat2` (`RESOLVE_BENEATH`), `sys_getrandom`, `sys_mkdirat`, `sys_unlinkat`, `sys_renameat2`, `sys_getdents64`, `sys_ftruncate`, `sys_fsync`.
- Enforce `O_CLOEXEC` by default in high-level `os::fs` wrappers.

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

## Integration Boundaries with Concurrent Work (`PR #40`: Structured Parallelism)

To avoid merge conflicts with concurrent LLVM runtime changes in `PR #40` (`devin/1797251601-structured-parallelism`):
1. **Isolated Runtime IR Block:** All new syscall and vDSO LLVM helpers live in a standalone `LLVM_SYSCALL_RUNTIME_IR` constant appended after `LLVM_RUNTIME_IR`, leaving `MAIN_WRAPPER_IR`, `@heme_heap_*`, and `@heme_rt_malloc` untouched.
2. **Zero `_start` Assembly Changes:** Lazy vDSO resolution walks `envp` and `auxv` starting from the existing `@heme_argv + @heme_argc + 1` pointers already saved by `heme_start`.
3. **Thread-Safety Note for PR #40 Integration:** When `par_map` worker threads run concurrently with `clock_*`, `@heme_vdso_probed` and `@heme_vdso_clock_gettime` should either be initialized once on the main thread before spawning workers (recommended: call `@heme_rt_vdso_resolve_clock_gettime()` in `heme_rt_par_init_pool` if present) or use relaxed atomic loads/stores.
