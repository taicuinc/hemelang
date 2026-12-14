#[no_mangle]
pub extern "C" fn run(n: i32) -> i32 {
    let mut xs = vec![0i32; n as usize];
    let mut i = 0i32;
    while i < n {
        xs[i as usize] = (i & 7) + 1;
        i += 1;
    }
    let mut acc = 0i32;
    let mut j = 0i32;
    while j < n {
        acc = acc.wrapping_add(xs[j as usize]);
        j += 1;
    }
    acc & 127
}
