use std::io::{self, Read};

fn main() -> io::Result<()> {
    let memchr = std::env::args().nth(1).as_deref() == Some("memchr");
    let mut input = io::stdin().lock();
    let mut data = vec![0u8; 262_144];
    let mut sum = 0u64;
    loop {
        let n = match input.read(&mut data) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        let bytes = &data[..n];
        for target in [
            0, 10, 255, 32, 97, 13, 127, 128, 65, 8, 99, 90, 9, 1, 240, 44,
        ] {
            let hits = if memchr {
                memchr::memchr_iter(target, bytes).count()
            } else {
                bytes.iter().filter(|&&byte| byte == target).count()
            };
            sum += hits as u64 * (u64::from(target) + 1);
        }
    }
    println!("{sum}");
    Ok(())
}
