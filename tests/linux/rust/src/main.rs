//! A Rust program with std, built for Linux, on arcane. MIT.

use std::collections::HashMap;
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let start = Instant::now();
    let mut words: HashMap<String, usize> = HashMap::new();
    for w in "the quick brown fox jumps over the lazy dog the end".split(' ') {
        *words.entry(w.to_string()).or_default() += 1;
    }
    assert_eq!(words["the"], 3);
    let big: Vec<u64> = (0..1_000_000).map(|i| i * 3).collect();
    let sum: u64 = big.iter().sum();
    assert_eq!(sum, 1_499_998_500_000);
    let path = "/arcane/home/rusty.txt";
    std::fs::write(path, format!("pi is about {:.3}\n", std::f64::consts::PI)).unwrap();
    let back = std::fs::read_to_string(path).unwrap();
    assert_eq!(back, "pi is about 3.142\n");
    let listed = std::fs::read_dir("/arcane/home").unwrap().filter_map(|e| e.ok()).any(|e| e.file_name() == "rusty.txt");
    assert!(listed);
    std::fs::remove_file(path).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    assert!(start.elapsed() >= Duration::from_millis(40));
    println!("rust: ok ({} args, {} words, {:.1} sqrt2)", args.len(), words.len(), 2f64.sqrt());
}
