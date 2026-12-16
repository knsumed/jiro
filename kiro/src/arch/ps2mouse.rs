//! The PS/2 mouse, on the keyboard controller's second port. Its bytes come
//! with IRQ 12 (see `irq`).

use super::{inb, outb};

const DATA: u16 = 0x60;
const STATUS: u16 = 0x64;
/// Polls of the status port before giving up (well over 50 ms).
const TRIES: u32 = 200_000;

fn can_write() -> bool {
    (0..TRIES).any(|_| unsafe { inb(STATUS) } & 2 == 0)
}

fn read() -> Option<u8> {
    for _ in 0..TRIES {
        if unsafe { inb(STATUS) } & 1 != 0 {
            return Some(unsafe { inb(DATA) });
        }
    }
    None
}

fn command(c: u8) -> bool {
    can_write() && {
        unsafe { outb(STATUS, c) };
        true
    }
}

fn to_mouse(b: u8) -> bool {
    command(0xD4)
        && can_write()
        && {
            unsafe { outb(DATA, b) };
            read() == Some(0xFA)
        }
}

/// Turns the mouse on (defaults, then reporting). False if it does not
/// answer. Call with interrupts off, before IRQ 12 is unmasked.
pub fn init() -> bool {
    for _ in 0..32 {
        if unsafe { inb(STATUS) } & 1 == 0 {
            break;
        }
        unsafe { inb(DATA) };
    }
    if !command(0xA8) || !command(0x20) {
        return false;
    }
    let Some(config) = read() else { return false };
    // IRQ 12 on, second port's clock on.
    if !command(0x60) || !can_write() {
        return false;
    }
    unsafe { outb(DATA, (config | 0x02) & !0x20) };
    let on = to_mouse(0xF6) && to_mouse(0xF4);
    // Anything left (a late acknowledgement) is not a packet.
    for _ in 0..1000 {
        if unsafe { inb(STATUS) } & 1 != 0 {
            unsafe { inb(DATA) };
        }
    }
    on
}
