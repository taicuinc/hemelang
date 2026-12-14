#[no_mangle]
pub extern "C" fn run(n: i32) -> i32 {
    if n < 2 { return 0; }
    let mut is_prime = vec![1i32; n as usize];
    is_prime[0] = 0;
    is_prime[1] = 0;
    let mut p = 2i32;
    while p * p < n {
        if is_prime[p as usize] == 1 {
            let mut m = p * p;
            while m < n {
                is_prime[m as usize] = 0;
                m += p;
            }
        }
        p += 1;
    }
    let mut count = 0i32;
    let mut i = 2i32;
    while i < n {
        count += is_prime[i as usize];
        i += 1;
    }
    count & 127
}
