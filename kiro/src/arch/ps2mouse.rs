//! The PS/2 mouse, on the keyboard controller's second port. Its bytes come
//! with IRQ 12 (see `irq`).

use core::sync::atomic::{AtomicBool, Ordering};

use super::{inb, outb};

/// Mouse packets in the queue are 4 bytes (with the wheel), from the PS/2
/// mouse and from USB mice alike.
static FOUR_BYTES: AtomicBool = AtomicBool::new(false);

/// True when mouse packets carry the wheel (4 bytes).
pub fn four_bytes() -> bool {
    FOUR_BYTES.load(Ordering::Relaxed)
}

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

/// IntelliMouse: the sample rates 200, 100, 80 in a row turn the wheel on,
/// and the mouse then says ID 3. Others stay at ID 0 and 3-byte packets.
fn wheel_on() -> bool {
    let rate = |r: u8| to_mouse(0xF3) && to_mouse(r);
    if !(rate(200) && rate(100) && rate(80)) || !to_mouse(0xF2) {
        return false;
    }
    let id = read();
    // Back to the usual 100 a second.
    rate(100);
    id == Some(3)
}

/// Turns the mouse on (defaults, the wheel if it has one, then reporting).
/// False if it does not answer. Call with interrupts off, before IRQ 12 is
/// unmasked. With no PS/2 mouse, packets are 4 bytes: only USB mice send
/// them, and those can always give the wheel.
pub fn init() -> bool {
    let (on, wheel) = start();
    FOUR_BYTES.store(wheel || !on, Ordering::Relaxed);
    on
}

/// (the mouse is on, it has a wheel)
fn start() -> (bool, bool) {
    for _ in 0..32 {
        if unsafe { inb(STATUS) } & 1 == 0 {
            break;
        }
        unsafe { inb(DATA) };
    }
    if !command(0xA8) || !command(0x20) {
        return (false, false);
    }
    let Some(config) = read() else { return (false, false) };
    // IRQ 12 on, second port's clock on.
    if !command(0x60) || !can_write() {
        return (false, false);
    }
    unsafe { outb(DATA, (config | 0x02) & !0x20) };
    let mut wheel = false;
    let on = to_mouse(0xF6) && {
        wheel = wheel_on();
        to_mouse(0xF4)
    };
    // Anything left (a late acknowledgement) is not a packet.
    for _ in 0..1000 {
        if unsafe { inb(STATUS) } & 1 != 0 {
            unsafe { inb(DATA) };
        }
    }
    (on, on && wheel)
}
