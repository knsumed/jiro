//! The 8253/8254 timer (PIT), channel 0: an interrupt every 10 ms.

use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::{inb, outb};
use crate::rng::tsc;

pub const HZ: u64 = 100;
const INPUT_HZ: u64 = 1_193_182;
const DIVISOR: u64 = INPUT_HZ / HZ;

/// The CPU's own counter in a millisecond, measured by `init`: a clock for
/// where interrupts are off. Until then, that of a fast CPU.
static CYCLES: AtomicU64 = AtomicU64::new(3_000_000);

pub fn cycles_per_ms() -> u64 {
    CYCLES.load(Relaxed)
}

/// What is left of the 10 ms, which it counts down.
fn left() -> u64 {
    // SAFETY: the timer's own ports, with interrupts off.
    unsafe {
        outb(0x43, 0); // keep channel 0's count, to be read
        let low = inb(0x40);
        (u16::from_le_bytes([low, inb(0x40)]) as u64).min(DIVISOR)
    }
}

pub fn init() {
    unsafe {
        outb(0x43, 0x34); // channel 0, low then high byte, rate generator
        outb(0x40, DIVISOR as u8);
        outb(0x40, (DIVISOR >> 8) as u8);
    }
    // About 2 ms, three times: one of them may have been held up (a virtual
    // PC). A timer that does not count leaves what was there.
    let least = (0..3).filter_map(|_| {
        let (from, start) = (left(), tsc());
        let gone = (0..100_000).map(|_| (from + DIVISOR - left()) % DIVISOR).find(|&n| n > INPUT_HZ / 500)?;
        Some((tsc() - start) * INPUT_HZ / (gone * 1000))
    });
    if let Some(n) = least.min().filter(|&n| n > 0) {
        CYCLES.store(n, Relaxed);
    }
}
