#[no_mangle]
pub extern "C" fn run(n: i32) -> i32 {
    fn tak(x: i32, y: i32, z: i32) -> i32 {
        if y < x { tak(tak(x - 1, y, z), tak(y - 1, z, x), tak(z - 1, x, y)) } else { z }
    }
    tak(n, n - 8, n - 16) & 127
}
