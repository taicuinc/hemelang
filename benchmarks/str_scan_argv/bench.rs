fn build_text() -> String {
    let mut s = String::from("heme-lang-012345");
    for _ in 0..6 {
        let mut next = String::with_capacity(s.len() * 2);
        next.push_str(&s);
        next.push_str(&s);
        s = next;
    }
    s
}

fn scan_passes(n: i32) -> u32 {
    let s = build_text();
    let bytes = s.as_bytes();
    let mut acc: u32 = 0;
    for p in 0..n {
        for &b in bytes {
            acc = acc.wrapping_mul(31).wrapping_add(b as u32);
        }
        if (p & 15) == 0 {
            let sub = s[0..4].to_string();
            if sub == "heme" {
                acc = acc.wrapping_add(1);
            }
        }
    }
    acc
}

fn main() {
    let n = std::env::args().nth(1).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
    std::process::exit((scan_passes(n) & 127) as i32);
}
