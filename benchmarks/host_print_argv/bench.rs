use std::io::Write;

fn main() {
    let arg = std::env::args().nth(1);
    if arg.is_none() { std::process::exit(1); }
    let n: i32 = arg.unwrap().parse().unwrap();
    // Unbuffered: each write_all is a real write(2) syscall, matching the C reference.
    let mut sink = std::fs::OpenOptions::new().write(true).open("/dev/null").unwrap();
    for _ in 0..n {
        let _ = sink.write_all(b"x");
    }
    std::process::exit(n & 127);
}
