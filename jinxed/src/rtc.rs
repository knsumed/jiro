//! The CMOS clock (ports 0x70 / 0x71), and how far it is from the time the
//! network gave (`net::ntp`). The CMOS itself is never written.

use core::sync::atomic::{AtomicI64, Ordering::Relaxed};

use crate::arch::{inb, outb};
use jinxed::clock::{self, DateTime};

fn read(reg: u8) -> u8 {
    unsafe {
        outb(0x70, reg);
        inb(0x71)
    }
}

fn snapshot() -> [u8; 6] {
    // Wait out an update in progress (it lasts under 2 ms).
    for _ in 0..10_000 {
        if read(0x0A) & 0x80 == 0 {
            break;
        }
    }
    [read(0), read(2), read(4), read(7), read(8), read(9)]
}

/// Now, in the time zone chosen (region.txt).
pub fn now() -> DateTime {
    jinxed::region::local(jinxed::region::zone(), utc())
}

/// Seconds to add to the CMOS clock.
static SHIFT: AtomicI64 = AtomicI64::new(0);

/// Now, UTC.
pub fn utc() -> DateTime {
    match SHIFT.load(Relaxed) {
        0 => cmos(),
        s => DateTime::from_unix(cmos().unix() + s),
    }
}

/// Moves every clock of arcane `s` seconds from the CMOS one (0: back to it).
/// Nothing for a second more or less: the CMOS only counts whole ones.
pub fn set_shift(s: i64) {
    if s == 0 || (s - SHIFT.load(Relaxed)).abs() > 1 {
        SHIFT.store(s, Relaxed);
        crate::lx::misc::clock_moved();
    }
}

/// Now, as the CMOS clock says: UTC.
pub fn cmos() -> DateTime {
    // Read until two reads agree, so no update falls in the middle.
    let mut regs = snapshot();
    for _ in 0..4 {
        let again = snapshot();
        if again == regs {
            break;
        }
        regs = again;
    }
    clock::from_cmos(regs, read(0x0B))
}
