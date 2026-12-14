#[no_mangle]
pub extern "C" fn run(n: i32) -> i32 {
    let mut state: i32 = 123456789;
    let mut acc: i32 = 0;
    let mut i: i32 = 0;
    while i < n {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        acc ^= state ^ ((state >> 16) & 65535);
        i += 1;
    }
    acc & 127
}
