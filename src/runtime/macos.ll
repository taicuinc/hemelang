; Native Darwin entry point. The thread-local slab has the same fields as
; the Linux worker slab, without installing a custom thread pointer.
@heme_argc = internal global i32 0
@heme_argv = internal global i8** null
@heme_envp = internal global i8** null
@heme_tls = internal thread_local global [8 x i64] zeroinitializer, align 64

define i32 @main(i32 %argc, i8** %argv, i8** %envp) {
  store i32 %argc, i32* @heme_argc
  store i8** %argv, i8*** @heme_argv
  store i8** %envp, i8*** @heme_envp
  %result = call i32 @heme.entry()
  ret i32 %result
}

define internal i8** @heme_rt_env_base() {
  %envp = load i8**, i8*** @heme_envp
  ret i8** %envp
}

define internal i64* @heme_rt_slab() alwaysinline {
  %slab = getelementptr [8 x i64], [8 x i64]* @heme_tls, i64 0, i64 0
  ret i64* %slab
}

; Heme's checked runtime failures have a defined process exit code. Use
; _exit so children do not run their parent's atexit handlers after fork.
declare void @_exit(i32) noreturn
define internal void @abort() noreturn {
  call void @_exit(i32 134)
  unreachable
}
declare void @llvm.trap() noreturn
declare i8* @memset(i8*, i32, i64)
declare i64 @heme_rt_syscall(i64, i64, i64, i64, i64, i64, i64)
declare i64 @heme_rt_sys_clock_gettime_ns(i32)
declare i64 @heme_rt_sys_auxv(i64)
declare i32 @heme_rt_detect_cpus()
declare void @heme_rt_par_dispatch(i32, i32, void (i32, i32, i8*)*, i8*)
declare i32 @heme_rt_str_find_byte(i8*, i32, i32)
declare i32 @heme_rt_str_find(i8*, i8*, i32)
; LLVM can expand short comparisons when it sees the library names.
declare i32 @memcmp(i8*, i8*, i64)
declare i64 @strlen(i8*)
define internal i32 @heme_rt_memcmp(i8* %a, i8* %b, i64 %len) alwaysinline {
  %order = call i32 @memcmp(i8* %a, i8* %b, i64 %len)
  ret i32 %order
}
define internal i64 @heme_rt_strlen(i8* %text) alwaysinline {
  %len = call i64 @strlen(i8* %text)
  ret i64 %len
}

define internal void @heme_rt_trap() noreturn {
  call void @llvm.trap()
  unreachable
}

define internal void @heme_rt_memcpy(i8* %dst, i8* %src, i64 %len) {
  call void @llvm.memcpy.p0i8.p0i8.i64(i8* %dst, i8* %src, i64 %len, i1 false)
  ret void
}
