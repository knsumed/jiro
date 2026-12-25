//! The PS/2 mouse or touchpad, on the keyboard controller's second port.
//! Its bytes come with IRQ 12 (see `irq`). A touchpad speaks as a mouse
//! does until told otherwise: Synaptics ones are, for two fingers to
//! scroll; the others (ALPS, Elantech...) stay mice.

use jinxed::mouse::{touchpad, touchpad::Touchpad, Decoder, Packet};

use super::{inb, outb};

const DATA: u16 = 0x60;
const STATUS: u16 = 0x64;
/// Polls of the status port before giving up (well over 50 ms).
const TRIES: u32 = 200_000;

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
    for _ in 0..32 {
        if unsafe { inb(STATUS) } & 1 == 0 {
            break;
        }
        unsafe { inb(DATA) };
    }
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

/// How the controller is set, for `keyboard_on` after a sleep.
pub fn config() -> Option<u8> {
    drain();
    if command(0x20) { read() } else { None }
}

/// After a sleep: the controller as it was, and its keyboard on, with the
/// scancodes it had at the start.
pub fn keyboard_on(config: u8) {
    drain();
    if command(0xAE) && command(0x60) && can_write() {
        // SAFETY: the keyboard controller's own ports.
        unsafe {
            outb(DATA, config);
            for b in [0xF6, 0xF4] {
                if can_write() {
                    outb(DATA, b);
                    // Its answer, or nothing without a keyboard.
                    (0..20_000).any(|_| inb(STATUS) & 1 != 0);
                    if inb(STATUS) & 1 != 0 {
                        inb(DATA);
                    }
                }
            }
        }
    }
}

/// Anything left (a late acknowledgement) is not a packet.
fn drain() {
    for _ in 0..1000 {
        if unsafe { inb(STATUS) } & 1 != 0 {
            unsafe { inb(DATA) };
        }
    }
}

/// The lights of the PS/2 keyboard, one command at a time from the timer:
/// `ED`, then which are on. False if it does not take them. A key pressed
/// meanwhile is not lost.
pub fn lights(on: u8) -> bool {
    let to_keyboard = |b: u8| {
        // SAFETY: the keyboard controller's own ports.
        if !(0..2000).any(|_| unsafe { inb(STATUS) } & 2 == 0) {
            return false;
        }
        unsafe { outb(DATA, b) };
        // An answer takes a keyboard up to 10 ms at worst.
        for _ in 0..20_000 {
            let status = unsafe { inb(STATUS) };
            if status & 1 == 0 {
                continue;
            }
            match unsafe { inb(DATA) } {
                b if status & 0x20 != 0 => super::irq::push_mouse_byte(b),
                0xFA => return true,
                0xFE => return false,
                b => super::irq::push_scancode(b),
            }
        }
        false
    };
    to_keyboard(0xED) && to_keyboard(on)
}
