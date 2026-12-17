use std::time::Instant;
fn input(size: usize, mut x: i32) -> Vec<f32> {
    (0..size)
        .map(|_| {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            (x >> 16) as f32 / 32767.0
        })
        .collect()
}

fn multiply(a: &[f32], b: &[f32], m: usize, k: usize, n: usize) -> Vec<f32> {
    let mut out = vec![0.0; m * n];
    for (row, left) in out.chunks_exact_mut(n).zip(a.chunks_exact(k)) {
        let mut rights = b.chunks_exact(n);
        let mut groups = left.chunks_exact(4);
        for group in &mut groups {
            let [x0, x1, x2, x3] = group else {
                unreachable!()
            };
            let r0 = rights.next().unwrap();
            let r1 = rights.next().unwrap();
            let r2 = rights.next().unwrap();
            let r3 = rights.next().unwrap();
            for ((((y, z0), z1), z2), z3) in row.iter_mut().zip(r0).zip(r1).zip(r2).zip(r3) {
                *y = (((*y + x0 * z0) + x1 * z1) + x2 * z2) + x3 * z3;
            }
        }
        for (x, right) in groups.remainder().iter().zip(rights) {
            for (y, z) in row.iter_mut().zip(right) {
                *y += x * z;
            }
        }
    }
    out
}

fn main() {
    let mut sizes = std::env::args()
        .skip(1)
        .map(|v| v.parse::<usize>().unwrap());
    let (m, k, n) = (
        sizes.next().unwrap(),
        sizes.next().unwrap(),
        sizes.next().unwrap(),
    );
    assert!([m, k, n].into_iter().all(|x| (1..=4096).contains(&x)));
    let (a, b) = (input(m * k, 29), input(k * n, 71));
    let start = Instant::now();
    let result = multiply(&a, &b, m, k, n);
    let elapsed = start.elapsed().as_nanos();
    let hash = result.iter().fold(0i64, |h, x| {
        h.wrapping_mul(31)
            .wrapping_add(i64::from(x.to_bits() as i32))
    });
    println!("{elapsed} {hash}");
}
