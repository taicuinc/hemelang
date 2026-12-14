fn now_ns() -> i64 {
    let mut ts = libc_timespec();
    unsafe { clock_gettime_monotonic(&mut ts); }
    ts.0 * 1_000_000_000 + ts.1
}

// Minimal no-dependency CLOCK_MONOTONIC via std: use Instant deltas from a base.
fn libc_timespec() -> (i64, i64) { (0, 0) }
unsafe fn clock_gettime_monotonic(_ts: &mut (i64, i64)) {}

fn main() {
    let arg = std::env::args().nth(1);
    if arg.is_none() { std::process::exit(1); }
    let n: i32 = arg.unwrap().parse().unwrap();
    let mut prev: i64 = 0;
    let mut ok: i32 = 0;
    let base = std::time::Instant::now();
    for _ in 0..n {
        let cur = base.elapsed().as_nanos() as i64;
        if cur >= prev { ok += 1; }
        prev = cur;
    }
    let _ = now_ns();
    std::process::exit(ok & 127);
}
