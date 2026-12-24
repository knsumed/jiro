//! Feature `big-jinxed`, for the boot tests alone: a jinxed of 8 MiB more, which
//! says at boot whether arcane-boot loaded all of it.

use core::fmt::Write;

mod numbers;

static DATA: &[u8; 8 << 20] = include_bytes!(concat!(env!("OUT_DIR"), "/big.bin"));

pub fn check(log: &mut dyn Write) {
    let whole = DATA.chunks_exact(8).zip(numbers::numbers()).all(|(b, n)| b == n.to_le_bytes());
    let _ = writeln!(log, "big-jinxed: {}", if whole { "8 MiB as built" } else { "DAMAGED" });
}
