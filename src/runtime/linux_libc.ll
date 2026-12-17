; Hosted x86-64 Linux entry. The C runtime owns process startup, the
; thread pointer and process termination (including registered exit hooks).
@heme_argc = internal global i32 0
@heme_argv = internal global i8** null
@heme_tls = internal thread_local global [8 x i64] zeroinitializer, align 64

define i32 @main(i32 %argc, i8** %argv) {
entry:
  store i32 %argc, i32* @heme_argc
  store i8** %argv, i8*** @heme_argv
  %status = call i32 @heme.entry()
  ret i32 %status
}

define internal i64* @heme_rt_slab() alwaysinline {
  %slab = getelementptr [8 x i64], [8 x i64]* @heme_tls, i64 0, i64 0
  ret i64* %slab
}

declare i8* @memset(i8*, i32, i64)
declare i32 @heme_rt_detect_cpus()
declare void @heme_rt_par_dispatch(i32, i32, void (i32, i32, i8*)*, i8*)
