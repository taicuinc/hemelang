fn concat_work(n: i32) -> u32 {
    let mut acc: u32 = 0;
    for i in 0..n {
        let suffix = if (i & 1) == 0 { "bench-even" } else { "bench-odd!" };
        let mut joined = String::with_capacity(6 + suffix.len());
        joined.push_str("heme::");
        joined.push_str(suffix);
        let mid = joined[6..11].to_string();
        if mid == "bench" {
            acc = acc.wrapping_add(joined.as_bytes()[(i & 15) as usize] as u32);
        }
    }
    acc
}

fn main() {
    let n = std::env::args().nth(1).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
    std::process::exit((concat_work(n) & 127) as i32);
}
