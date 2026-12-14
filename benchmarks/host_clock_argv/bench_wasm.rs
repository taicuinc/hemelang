extern "C" { fn clock_monotonic_ns() -> i64; }

#[no_mangle]
pub extern "C" fn run(n: i32) -> i32 {
    let mut i = 0;
    let mut prev: i64 = 0;
    let mut ok: i32 = 0;
    while i < n {
        let cur = unsafe { clock_monotonic_ns() };
        if cur >= prev { ok += 1; }
        prev = cur;
        i += 1;
    }
    ok & 127
}
