# Heme syscall and OS capabilities

## Supported host paths

The direct machine-code backend emits Linux x86-64 syscalls. LLVM defaults to a freestanding runtime on Linux and uses the Darwin runtime on Mac arm64 and x86-64. The compiler embeds [macos.ll](../src/runtime/macos.ll) and [macos.c](../src/runtime/macos.c) and links the latter through Clang. The resulting Mac executable uses libSystem. The adapter translates supported Linux flag bits, directory-relative descriptors and errno values. Unknown syscalls return `-ENOSYS`. Unsupported options can return `-ENOTSUP`.

Use `heme llvm app.heme --target linux-x86_64-libc` on Linux when a C library requires ordinary startup, thread-local state or exit handlers. The [hosted entry point](../src/runtime/linux_libc.ll) receives `argc` and `argv` from the C runtime and leaves its thread pointer intact. It shares [POSIX workers](../src/runtime/posix_threads.c) with macOS. When linking output from `llvm-ir` manually, compile that worker source alongside the IR and link with `-pthread`. The explicit `linux-x86_64` target retains freestanding startup and raw system calls.

- Darwin maps directory entries to the Linux record layout used by Heme. The high-level walk can request bulk attributes with a plain-directory fallback. File identity includes both device fields and the inode. Ignore-file rules apply to directory-relative paths.
- `sys_openat2` on Darwin supports the no-symlink constraint when `O_NOFOLLOW_ANY` is available. Beneath-only resolution needs `O_RESOLVE_BENEATH` and macOS 26 or newer. The adapter rejects unavailable constraints before opening a file.
- Atomic close-on-exec `pipe2` and `dup3` need the macOS 27 SDK and runtime. Older configurations support the ordinary operations and reject an unavailable atomic close-on-exec request. Plain `dup3` uses `dup2` after rejecting equal descriptors.
- Darwin uses platform clocks, random bytes, conventional process arguments and environment pointers, pthread workers, and thread-local slab metadata. Its auxiliary vector is limited to the values the adapter can supply. Linux-specific interfaces such as `/proc` and vDSO introspection stay Linux-only.
- `sys_parallelism() -> i32` requires `process`. It returns the native worker pool's sizing hint in the range 1–32. Linux counts CPUs in the calling thread's affinity mask. Darwin asks for the number of online CPUs. A failed query returns 1. Linux CPU time quotas and workloads on other processes can reduce throughput further. On Wasm, the host supplies the import.
- `sys_read_ptr(fd: i32, address: ptr, offset: i64, count: i64) -> i64` requires `fs` and `memory`. It writes directly into a caller-provided writable range. Keep the mapping alive and check the result for short reads, zero at EOF and negative errno. An opaque pointer carries no bounds information. For checked byte streams, see [io](../lib/io.heme) and [hcat](../examples/hcat.heme).

Tests in [syscall_tests](../tests/syscall_tests.rs) and [host_tests](../tests/host_tests.rs) cover target-specific behavior. The original Linux roadmap and its historical measurements follow.

## Linux roadmap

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
  - `sys_statx(dirfd, path, flags, mask) -> { blocks, dev_major, dev_minor, errno, gid, ino, mode, mtime_ns, nlink, size, uid }` using Linux `statx(332)` with the positive errno magnitude decoded from Linux `-errno` results in `errno` and zeroed metadata on failure.
  - `sys_openat2(dirfd, path, flags, mode, resolve) -> i64` using Linux `openat2(437)` and supporting `RESOLVE_BENEATH`/`RESOLVE_IN_ROOT` resolution policies, with `EINTR` retry.
  - `sys_mkdirat`, `sys_unlinkat`, `sys_renameat2`, `sys_ftruncate`, and `sys_fsync` returning exact raw syscall results without lossy trapping.
  - `sys_getdents64(fd, max_bytes) -> { data, errno }` using the same length-prefixed byte-string result contract as `sys_read`.
  - `sys_statx_ptr`, `sys_openat_ptr`, and `sys_openat2_ptr` are the raw-pointer forms for hot directory traversal: the caller supplies an already NUL-terminated byte address (for example inside a `getdents64` buffer), avoiding per-entry string copies and embedded-NUL rescans. These are low-level `memory`+`fs` primitives; unlike the string forms they cannot validate the logical string boundary.
- **Environment and entropy capabilities:** new granular `env` and `entropy` effects. `sys_envp_count`/`sys_envp(index)` expose copied process environment strings; `sys_auxv(key)` lazily walks the initial process stack after `envp` and exposes dynamic vector entries including `AT_PAGESZ` and `AT_RANDOM`; `sys_getrandom(max_bytes)` returns `{ data, errno }`, validates negative lengths as `EINVAL`, retries `EINTR`, and preserves partial success byte counts exactly.
- **`O_CLOEXEC` hardening:** high-level `read_file`/`write_file` opens now include `O_CLOEXEC` in both native backends. Raw `sys_*` primitives continue to expose exactly the flags callers request.
- **Runtime invariants:** LLVM heap results use only the existing per-thread TLS bump allocator; direct-native emits syscall code only when the corresponding builtin is used, so the static no-libc `exit42` ELF remains exactly `283 B`. No libc, dynamic linker, or global mutable cache is introduced for `envp`/`auxv` access.

### PR 3 (This PR): Process & Pipe Primitives
- **Pipe and descriptor capabilities:** new granular `pipe` effect covering `sys_pipe2(flags) -> { errno, read_fd, write_fd }` through Linux `pipe2(293)`, `sys_dup(oldfd) -> i64` through `dup(32)`, and `sys_dup3(oldfd, newfd, flags) -> i64` through `dup3(292)`. These operations are atomic descriptor-table operations rather than short-I/O operations; scalar results are exact Linux raw values. `dup3` intentionally exposes Linux's atomic close-and-reuse behavior for an already-open `newfd`: after success the caller owns exactly one new descriptor at `newfd`, while the original `oldfd` remains independently owned and must still be closed separately. `sys_pipe2` zeroes both result fds on failure and reports the positive errno magnitude in the typed record.
- **Process capabilities:** new granular `process` effect covering exact Linux x86-64 `sys_fork() -> i64` (`fork(57)`), `sys_execve(path, argv, envp) -> i64` (`execve(59)`), and `sys_wait4(pid, options) -> { errno, pid, status }` (`wait4(61)` with a null rusage pointer). `fork` returns the child pid in the parent, zero in the child, or raw `-errno`; `execve` returns only on failure; `wait4` preserves the raw Linux wait-status word so callers can decode exit status, signal termination, and stop/continue bits themselves.
- **CString and argv/envp boundary hardening:** `execve` scans `path` and every element of the read-only `[str]` argv/envp vectors before entering the kernel. Any embedded NUL returns `-EINVAL` before the syscall; valid Heme strings reuse their existing trailing-NUL byte representation without silent truncation. The backend materializes NULL-terminated x86-64 pointer vectors exactly as required by the kernel ABI.
- **Fork/runtime contract:** Linux `fork` duplicates only the calling thread. Heme does not yet have a machine-enforced fork-safe runtime epoch, so the documented child-side contract is narrow: perform direct descriptor syscalls and `execve` promptly, without depending on allocator, parallel-worker, memoization, or other higher-level runtime state. This is an explicit low-level capability boundary rather than a safe high-level spawn API. The executable integration test follows that contract and verifies parent/child pipe composition plus a nonzero child exit status in both backends.
- **WASM/component honesty:** wasm32/wasm64 core modules declare validated `pipe`/`process` host imports with pointer-width-correct signatures, and WIT generation describes those interfaces (including `list<list<u8>>` argv/envp). No WASM host implementation or process execution is claimed; binary component encoding remains honestly unsupported for these composite/list capability signatures until canonical-ABI lowering/lifting catches up.
- **Not in this slice:** `clone3`/`execveat`/`waitid`, pidfds, signal installation or delivery control, `fcntl`, shell-style PATH resolution, and a safe high-level spawn API. Signal primitives remain out because exposing them honestly requires an interruption/cancellation design rather than merely adding syscall numbers.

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
2. **Per-thread allocation and scoped reset.** The LLVM runtime allocates read results in the calling thread's heap. The result stays alive after a read. When the surrounding helper returns a scalar and no reference can escape, the compiler resets the heap to its entry mark. In [hcat](../examples/hcat.heme), each call to `hcat_stream(fd)` handles one chunk so the space can be reused even during a long transfer. Repeated reads outside scoped calls retain their storage. See the direct-native runtime notes in the source distribution for the fixed arena and bounds checks.
3. **Worker Pool & `_start` Compatibility:** `heme_start` preserves `@heme_argc` and `@heme_argv` after `arch_prctl(ARCH_SET_FS)`. Lazy vDSO resolution walks `@heme_argv + @heme_argc + 1` and works identically before and after `par_map` initializes worker threads.
4. **Thread-Safe Write-Once vDSO Memoization (Both Backends):** Both LLVM (`@heme_vdso_probed` + `@heme_vdso_clock_gettime` via `cmpxchg acq_rel acquire` + `store atomic ... release`) and direct-native (`[0x500018]` + `[0x500010]` via `lock cmpxchg` + x86-64 TSO acquire/release) implement the same 3-state protocol (`0 = unprobed`, `1 = probing`, `2 = ready`), matching PR #40's memoization protocol with zero lock overhead after resolution.
