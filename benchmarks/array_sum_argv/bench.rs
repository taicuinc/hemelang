fn sum_slice(xs: &[i32]) -> u32 {
    let mut acc: u32 = 0;
    for &v in xs {
        acc = acc.wrapping_add(v as u32);
    }
    acc
}

fn main() {
    let n = std::env::args().nth(1).and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
    let mut xs = vec![0i32; n];
    for i in 0..n {
        xs[i] = ((i as i32) & 7) + 1;
    }
    std::process::exit((sum_slice(&xs) & 127) as i32);
}
