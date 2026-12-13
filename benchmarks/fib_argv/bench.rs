fn fib(n: i32) -> i32 {
    if n < 2 { n } else { fib(n - 1) + fib(n - 2) }
}

fn main() {
    let n = std::env::args().nth(1).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
    std::process::exit(fib(n) & 127);
}
