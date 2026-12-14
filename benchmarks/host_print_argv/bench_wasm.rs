extern "C" { fn print(ptr: i32); }

#[no_mangle]
pub extern "C" fn run(n: i32) -> i32 {
    let mut i = 0;
    while i < n {
        unsafe { print(0) };
        i += 1;
    }
    i & 127
}
