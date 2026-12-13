fn lcg_mix(n: u32) -> u32 {
    let mut state: u32 = 123456789;
    let mut acc: u32 = 0;
    let mut i: u32 = 0;
    while i < n {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        acc ^= state ^ ((state >> 16) & 65535);
        i += 1;
    }
    acc
}

fn main() {
    let n = std::env::args().nth(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    std::process::exit((lcg_mix(n) & 127) as i32);
}
