fn main() {
    let arg = std::env::args().nth(1);
    if arg.is_none() { std::process::exit(1); }
    let n: i64 = arg.unwrap().parse().unwrap();
    let mut xs: Vec<i32> = vec![0; n as usize];
    xs[0] = 7;
    xs[(n - 1) as usize] = 9;
    std::process::exit(xs[0] + xs[(n - 1) as usize]);
}
