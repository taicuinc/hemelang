use std::env;
use std::fs;

fn levenshtein_distance(s1: &str, s2: &str) -> i32 {
    let b1 = s1.as_bytes();
    let b2 = s2.as_bytes();
    let (str1, str2) = if b1.len() <= b2.len() { (b1, b2) } else { (b2, b1) };
    let m = str1.len();
    let n = str2.len();
    let mut prev: Vec<i32> = (0..=m as i32).collect();
    let mut curr: Vec<i32> = vec![0; m + 1];
    for i in 1..=n {
        curr[0] = i as i32;
        let c2 = str2[i - 1];
        for j in 1..=m {
            let cost = if str1[j - 1] == c2 { 0 } else { 1 };
            let mut best = prev[j] + 1;
            let ins = curr[j - 1] + 1;
            if ins < best {
                best = ins;
            }
            let sub = prev[j - 1] + cost;
            if sub < best {
                best = sub;
            }
            curr[j] = best;
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[m]
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let passes: usize = args[1].parse().unwrap();
    let content = fs::read_to_string(&args[2]).unwrap();
    let words: Vec<&str> = content.lines().filter(|l| !l.is_empty()).collect();
    let mut last_sum: i64 = 0;
    for _ in 0..passes {
        let mut ds = Vec::with_capacity(words.len() * (words.len() - 1) / 2);
        for i in 0..words.len() {
            for j in (i + 1)..words.len() {
                ds.push(levenshtein_distance(words[i], words[j]));
            }
        }
        last_sum = ds.iter().map(|&x| x as i64).sum();
    }
    println!("{last_sum}");
}
