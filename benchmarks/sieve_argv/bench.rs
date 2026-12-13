fn count_primes(n: usize) -> i32 {
    if n < 2 {
        return 0;
    }
    let mut is_prime = vec![1i32; n];
    is_prime[0] = 0;
    is_prime[1] = 0;
    let mut p = 2usize;
    while p * p < n {
        if is_prime[p] == 1 {
            let mut m = p * p;
            while m < n {
                is_prime[m] = 0;
                m += p;
            }
        }
        p += 1;
    }
    let mut count: i32 = 0;
    let mut i = 2usize;
    while i < n {
        count = count.wrapping_add(is_prime[i]);
        i += 1;
    }
    count
}

fn main() {
    let n = std::env::args().nth(1).and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
    std::process::exit(count_primes(n) & 127);
}
