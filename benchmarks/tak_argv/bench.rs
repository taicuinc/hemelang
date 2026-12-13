fn tak(x: i32, y: i32, z: i32) -> i32 {
    if y < x {
        tak(tak(x - 1, y, z), tak(y - 1, z, x), tak(z - 1, x, y))
    } else {
        z
    }
}

fn main() {
    let n = std::env::args().nth(1).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
    std::process::exit(tak(n, n - 8, n - 16) & 127);
}
