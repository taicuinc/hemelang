extern "C" { fn print(ptr: i32); }

// Length-prefixed "x" matching Heme's string layout (4-byte LE len header + bytes).
static PRINT_STR: [u8; 5] = [1, 0, 0, 0, b'x'];

#[no_mangle]
pub extern "C" fn run(n: i32) -> i32 {
    let mut i = 0;
    while i < n {
        unsafe { print(PRINT_STR.as_ptr() as i32) };
        i += 1;
    }
    i & 127
}
