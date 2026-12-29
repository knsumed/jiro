//! The PS/2 controller, its keyboard's settings, and the mouse or touchpad on
//! its second port.
//! Its bytes come with IRQ 12 (see `irq`). A touchpad speaks as a mouse
//! does until told otherwise: Synaptics ones are, for two fingers to
//! scroll; the others (ALPS, Elantech...) stay mice (`jinxed::mouse::port`).

use core::sync::atomic::{AtomicBool, Ordering::Relaxed};

pub use jinxed::mouse::port::Pointer;
use jinxed::mouse::port::{self, Port, NOTHING};

use super::clock::until_us;
use super::{inb, irq, outb};
use crate::nics::Regs;

/// There is a controller. PCs of today may have none.
static THERE: AtomicBool = AtomicBool::new(false);

pub fn there() -> bool {
    THERE.load(Relaxed)
}

const PORT: Port<Regs> = Port(Regs::Io(0));
const DATA: u16 = port::DATA as u16;
const STATUS: u16 = port::STATUS as u16;

fn status() -> u8 {
    // SAFETY: the controller's status; reading it changes nothing.
    unsafe { inb(STATUS) }
}

/// Turns the mouse on. Call with interrupts off, before IRQ 12 is unmasked.
pub fn init() -> Pointer {
    if there() { PORT.init(irq::push_scancode) } else { Pointer::None }
}

/// At boot: is there a controller, and is its keyboard on? Firmware that
/// started fast, or read the keyboard without interrupts, leaves it otherwise.
/// Keys typed so far are kept. Call with interrupts off.
pub fn keyboard_first() {
    if status() == NOTHING {
        return;
    }
    THERE.store(true, Relaxed);
    irq::keys_before();
    // Both ports still, so that the next byte is the controller's.
    let still = PORT.command(0xAD) && PORT.command(0xA7);
    irq::keys_before();
    let was = if still && PORT.command(0x20) { PORT.read() } else { None };
    if let Some(was) = was {
        // Its interrupt, its clock, and the scancodes translated to set 1.
        if PORT.command(0x60) && PORT.can_write() {
            unsafe { outb(DATA, (was | 0x41) & !0x10) };
        }
        let translates = PORT.command(0x20) && PORT.read().is_some_and(|c| c & 0x40 != 0);
        PORT.command(0xAE);
        if !translates {
            let _ = to_keyboard(0xF0) && to_keyboard(1);
        } else if was & 0x40 == 0 {
            let _ = to_keyboard(0xF0) && to_keyboard(2);
        }
    }
    PORT.command(0xAE);
    to_keyboard(0xF4);
}

/// How the controller is set, for `keyboard_on` after a sleep.
pub fn config() -> Option<u8> {
    if there() { PORT.config(irq::push_scancode) } else { None }
}

/// After a sleep: the controller as it was, and its keyboard on, with the
/// scancodes it had at the start.
pub fn keyboard_on(config: u8) {
    drain();
    if PORT.command(0xAE) && PORT.command(0x60) && PORT.can_write() {
        // SAFETY: the keyboard controller's own port.
        unsafe { outb(DATA, config) };
        to_keyboard(0xF6);
        to_keyboard(0xF4);
    }
}

/// Anything left (a late acknowledgement) is not a packet.
fn drain() {
    until_us(1000, || {
        if status() & 1 != 0 && status() != NOTHING {
            unsafe { inb(DATA) };
        }
        false
    });
}

/// A byte for the keyboard; whether it took it. A key pressed meanwhile is
/// not lost.
fn to_keyboard(b: u8) -> bool {
    if status() == NOTHING || !until_us(5000, || status() & 2 == 0) {
        return false;
    }
    // SAFETY: the keyboard controller's own ports.
    unsafe { outb(DATA, b) };
    let mut took = false;
    // An answer takes a keyboard up to 10 ms at worst.
    until_us(20_000, || {
        let status = status();
        if status & 1 == 0 {
            return false;
        }
        match unsafe { inb(DATA) } {
            b if status & 0x20 != 0 => irq::push_mouse_byte(b),
            0xFA => {
                took = true;
                return true;
            }
            0xFE => return true,
            b => irq::push_scancode(b),
        }
        false
    });
    took
}

/// The lights of the PS/2 keyboard, one command at a time from the timer:
/// `ED`, then which are on. False if it does not take them.
pub fn lights(on: u8) -> bool {
    there() && to_keyboard(0xED) && to_keyboard(on)
}
