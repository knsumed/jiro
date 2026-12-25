//! The PS/2 controller, its keyboard's settings, and the mouse or touchpad on
//! its second port.
//! Its bytes come with IRQ 12 (see `irq`). A touchpad speaks as a mouse
//! does until told otherwise: Synaptics ones are, for two fingers to
//! scroll; the others (ALPS, Elantech...) stay mice.

use core::sync::atomic::{AtomicBool, Ordering::Relaxed};

use jinxed::mouse::{touchpad, touchpad::Touchpad, Decoder, Packet};

use super::clock::until_us;
use super::{inb, irq, outb};

const DATA: u16 = 0x60;
const STATUS: u16 = 0x64;
/// How long the controller, or what is on it, may take (µs). In time, not in
/// looks: where the firmware plays the controller, for USB keyboards, one look
/// takes it up to 100 µs.
const ANSWER_US: u64 = 50_000;
/// All ones: nothing answers at the ports.
const NOTHING: u8 = 0xFF;

/// There is a controller. PCs of today may have none.
static THERE: AtomicBool = AtomicBool::new(false);

pub fn there() -> bool {
    THERE.load(Relaxed)
}

/// What is on the port, and how its bytes read.
pub enum Pointer {
    None,
    Mouse(Decoder),
    Touchpad(Touchpad),
}

impl Pointer {
    /// One byte of its packets, at `now` ms.
    pub fn feed(&mut self, b: u8, now: u64) -> Option<Packet> {
        match self {
            Pointer::None => None,
            Pointer::Mouse(d) => d.feed(b),
            Pointer::Touchpad(t) => t.feed(b, now),
        }
    }

    pub fn is_touchpad(&self) -> bool {
        matches!(self, Pointer::Touchpad(_))
    }

    /// For the boot log.
    pub fn name(&self) -> &'static str {
        match self {
            Pointer::None => "none",
            Pointer::Mouse(d) if d.has_wheel() => "PS/2 with a wheel",
            Pointer::Mouse(_) => "PS/2",
            Pointer::Touchpad(_) => "PS/2 touchpad",
        }
    }
}

fn status() -> u8 {
    // SAFETY: the controller's status; reading it changes nothing.
    unsafe { inb(STATUS) }
}

fn can_write() -> bool {
    status() != NOTHING && until_us(ANSWER_US, || status() & 2 == 0)
}

fn read() -> Option<u8> {
    let full = status() != NOTHING && until_us(ANSWER_US, || status() & 1 != 0);
    full.then(|| unsafe { inb(DATA) })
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

fn rate(r: u8) -> bool {
    to_mouse(0xF3) && to_mouse(r)
}

/// IntelliMouse: the sample rates 200, 100, 80 in a row turn the wheel on,
/// and the mouse then says ID 3; 200, 200, 80 after that, the buttons at
/// the side, and ID 4. Others stay at ID 0 and 3-byte packets.
fn wheel_on() -> u8 {
    let mut id = 0;
    for (middle, wanted) in [(100, 3), (200, 4)] {
        if !(rate(200) && rate(middle) && rate(80)) || !to_mouse(0xF2) || read() != Some(wanted) {
            break;
        }
        id = wanted;
    }
    // Back to the usual 100 a second.
    rate(100);
    id
}

/// A byte for a Synaptics touchpad, as mice are never told: four `E8`,
/// each with two bits of it, the highest first.
fn say(b: u8) -> bool {
    [6, 4, 2, 0].into_iter().all(|at| to_mouse(0xE8) && to_mouse(b >> at & 3))
}

/// Its answer to query `q`.
fn ask(q: u8) -> Option<[u8; 3]> {
    if !say(q) || !to_mouse(0xE9) {
        return None;
    }
    Some([read()?, read()?, read()?])
}

/// Puts a Synaptics touchpad in its absolute mode, if that is what is
/// there and it tells two fingers from one.
fn touchpad_on() -> bool {
    if ask(0).is_none_or(|r| r[1] != touchpad::MAGIC) {
        return false;
    }
    let (good, stick) = ask(2).map_or((false, false), touchpad::can);
    if !good {
        return false;
    }
    if stick {
        // The pointing stick behind it is told to report too: the rate
        // 0x28 passes what was said on.
        let _ = say(0xF4) && rate(0x28);
    }
    say(touchpad::MODE) && rate(0x14)
}

/// Turns the mouse on (defaults, what more it can do, then reporting).
/// Call with interrupts off, before IRQ 12 is unmasked.
pub fn init() -> Pointer {
    if !there() {
        return Pointer::None;
    }
    drain();
    if !command(0xA8) || !command(0x20) {
        return Pointer::None;
    }
    let Some(config) = read() else { return Pointer::None };
    // IRQ 12 on, second port's clock on.
    if !command(0x60) || !can_write() {
        return Pointer::None;
    }
    unsafe { outb(DATA, (config | 0x02) & !0x20) };
    if !to_mouse(0xF6) {
        drain();
        return Pointer::None;
    }
    let found = if touchpad_on() {
        Pointer::Touchpad(Touchpad::new())
    } else {
        // What was asked of a touchpad changed a mouse's resolution.
        to_mouse(0xF6);
        Pointer::Mouse(Decoder::new(wheel_on()))
    };
    let on = to_mouse(0xF4);
    drain();
    if on { found } else { Pointer::None }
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
    let still = command(0xAD) && command(0xA7);
    irq::keys_before();
    let was = if still && command(0x20) { read() } else { None };
    if let Some(was) = was {
        // Its interrupt, its clock, and the scancodes translated to set 1.
        if command(0x60) && can_write() {
            unsafe { outb(DATA, (was | 0x41) & !0x10) };
        }
        let translates = command(0x20) && read().is_some_and(|c| c & 0x40 != 0);
        command(0xAE);
        if !translates {
            let _ = to_keyboard(0xF0) && to_keyboard(1);
        } else if was & 0x40 == 0 {
            let _ = to_keyboard(0xF0) && to_keyboard(2);
        }
    }
    command(0xAE);
    to_keyboard(0xF4);
}

/// How the controller is set, for `keyboard_on` after a sleep.
pub fn config() -> Option<u8> {
    if !there() {
        return None;
    }
    drain();
    if command(0x20) { read() } else { None }
}

/// After a sleep: the controller as it was, and its keyboard on, with the
/// scancodes it had at the start.
pub fn keyboard_on(config: u8) {
    drain();
    if command(0xAE) && command(0x60) && can_write() {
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
