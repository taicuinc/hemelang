use std::io::Write;

fn main() {
    let arg = std::env::args().nth(1);
    if arg.is_none() { std::process::exit(1); }
    let n: i32 = arg.unwrap().parse().unwrap();
    let stdout = std::io::stdout();
    for _ in 0..n {
        let _ = stdout.lock().write_all(b"x");
    }
    std::process::exit(n & 127);
}
