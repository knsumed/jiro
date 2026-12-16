//! The CMOS clock (ports 0x70 / 0x71).

use crate::arch::{inb, outb};
use kiro::clock::{self, DateTime};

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
    kiro::region::local(kiro::region::zone(), utc())
}

/// Now, as the CMOS clock says: UTC.
pub fn utc() -> DateTime {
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
