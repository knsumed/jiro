//! The 8253/8254 timer (PIT), channel 0: an interrupt every 4 ms
//! (a frame of a 60 Hz screen is 16 ms).

use super::outb;

pub const HZ: u64 = 250;
const INPUT_HZ: u64 = 1_193_182;

pub fn init() {
    let divisor = (INPUT_HZ / HZ) as u16;
    unsafe {
        outb(0x43, 0x34); // channel 0, low then high byte, rate generator
        outb(0x40, divisor as u8);
        outb(0x40, (divisor >> 8) as u8);
    }
}
