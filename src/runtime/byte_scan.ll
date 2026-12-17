; Bounded non-volatile scans of caller-owned memory. No speculative reads
; before the start or past the end, including at an unmapped page boundary.
declare i16 @llvm.cttz.i16(i16, i1)
declare i16 @llvm.vector.reduce.add.v64i16(<64 x i16>)

define internal i1 @heme_rt_valid_scan(i64 %start, i64 %size, i32 %byte) {
  %ok1 = icmp sge i64 %start, 0
  %ok2 = icmp sgt i64 %size, 0
  %end = add i64 %start, %size
  %ok3 = icmp sge i64 %end, 0
  %ok4 = icmp ult i32 %byte, 256
  %a = and i1 %ok1, %ok2
  %b = and i1 %ok3, %ok4
  %valid = and i1 %a, %b
  ret i1 %valid
}

; Check both endpoints against the string header before forming a payload
; address. The shared scanner rejects bytes outside 0..255.
define internal i32 @heme_rt_str_count_byte(i8* %text, i32 %byte, i32 %start, i32 %end) {
entry:
  %header = bitcast i8* %text to i32*
  %len = load i32, i32* %header, align 1
  %ordered = icmp ult i32 %start, %end
  %inside = icmp ule i32 %end, %len
  %valid = and i1 %ordered, %inside
  br i1 %valid, label %scan, label %empty
scan:
  %base = getelementptr i8, i8* %text, i64 4
  %size = sub nuw i32 %end, %start
  %off = zext i32 %start to i64
  %n = zext i32 %size to i64
  %count = call i64 @heme_rt_sys_ptr_count_byte(i8* %base, i64 %off, i64 %n, i32 %byte)
  %result = trunc i64 %count to i32
  ret i32 %result
empty:
  ret i32 0
}

define internal i64 @heme_rt_sys_ptr_count_byte(i8* %address, i64 %start, i64 %size, i32 %byte) {
entry:
  %valid = call i1 @heme_rt_valid_scan(i64 %start, i64 %size, i32 %byte)
  br i1 %valid, label %init, label %empty

empty:
  ret i64 0

init:
  %base = getelementptr i8, i8* %address, i64 %start
  %target = trunc i32 %byte to i8
  %s = insertelement <64 x i8> undef, i8 %target, i32 0
  %needle = shufflevector <64 x i8> %s, <64 x i8> undef, <64 x i32> zeroinitializer
  %limit = and i64 %size, -64
  br label %outer

outer:
  %pos = phi i64 [0, %init], [%next, %reduce]
  %result = phi i64 [0, %init], [%new, %reduce]
  %more = icmp ult i64 %pos, %limit
  br i1 %more, label %batch, label %tail

batch:
  ; Each lane holds at most 255 matches. Widen before collapsing lanes.
  %max = add i64 %pos, 16320
  %full = icmp ule i64 %max, %limit
  %stop = select i1 %full, i64 %max, i64 %limit
  br label %vector

vector:
  %at = phi i64 [%pos, %batch], [%next, %vector]
  %lanes = phi <64 x i8> [zeroinitializer, %batch], [%sums, %vector]
  %p = getelementptr i8, i8* %base, i64 %at
  %v = bitcast i8* %p to <64 x i8>*
  %data = load <64 x i8>, <64 x i8>* %v, align 1
  %hit = icmp eq <64 x i8> %data, %needle
  %one = zext <64 x i1> %hit to <64 x i8>
  %sums = add nuw <64 x i8> %lanes, %one
  %next = add i64 %at, 64
  %again = icmp ult i64 %next, %stop
  br i1 %again, label %vector, label %reduce

reduce:
  %wide = zext <64 x i8> %sums to <64 x i16>
  %n = call i16 @llvm.vector.reduce.add.v64i16(<64 x i16> %wide)
  %inc = zext i16 %n to i64
  %new = add i64 %result, %inc
  br label %outer

tail:
  %i = phi i64 [%pos, %outer], [%step, %scalar]
  %count = phi i64 [%result, %outer], [%total, %scalar]
  %rest = icmp ult i64 %i, %size
  br i1 %rest, label %scalar, label %done

scalar:
  %ptr = getelementptr i8, i8* %base, i64 %i
  %b = load i8, i8* %ptr
  %eq = icmp eq i8 %b, %target
  %delta = zext i1 %eq to i64
  %total = add i64 %count, %delta
  %step = add i64 %i, 1
  br label %tail

done:
  ret i64 %count
}

define internal i64 @heme_rt_sys_ptr_find_byte(i8* %address, i64 %start, i64 %size, i32 %byte) {
entry:
  %valid = call i1 @heme_rt_valid_scan(i64 %start, i64 %size, i32 %byte)
  br i1 %valid, label %init, label %miss

init:
  %end = add i64 %start, %size
  %target = trunc i32 %byte to i8
  %s = insertelement <16 x i8> undef, i8 %target, i32 0
  %needle = shufflevector <16 x i8> %s, <16 x i8> undef, <16 x i32> zeroinitializer
  br label %check

check:
  %at = phi i64 [%start, %init], [%next, %vector]
  %next = add i64 %at, 16
  %fits = icmp ule i64 %next, %end
  br i1 %fits, label %vector, label %tail

vector:
  %p = getelementptr i8, i8* %address, i64 %at
  %v = bitcast i8* %p to <16 x i8>*
  %data = load <16 x i8>, <16 x i8>* %v, align 1
  %equal = icmp eq <16 x i8> %data, %needle
  %bits = bitcast <16 x i1> %equal to i16
  %has = icmp ne i16 %bits, 0
  br i1 %has, label %found, label %check

found:
  %index = call i16 @llvm.cttz.i16(i16 %bits, i1 true)
  %offset = zext i16 %index to i64
  %hit = add i64 %at, %offset
  ret i64 %hit

tail:
  %i = phi i64 [%at, %check], [%step, %scalar]
  %more = icmp ult i64 %i, %end
  br i1 %more, label %scalar, label %miss

scalar:
  %ptr = getelementptr i8, i8* %address, i64 %i
  %b = load i8, i8* %ptr
  %eq = icmp eq i8 %b, %target
  %step = add i64 %i, 1
  br i1 %eq, label %done, label %tail

done:
  ret i64 %i

miss:
  ret i64 -1
}
