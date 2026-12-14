#[no_mangle]
pub extern "C" fn run(n: i32) -> i32 {
    let mut acc: i32 = 0;
    let mut i: i32 = 0;
    while i < n {
        acc = acc.wrapping_add(i);
        i += 1;
    }
    acc & 127
}
