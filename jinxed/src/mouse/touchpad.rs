//! Synaptics touchpads in their absolute mode with finger widths (Synaptics
//! PS/2 TouchPad Interfacing Guide): where the finger is, 80 times a
//! second, in 6 bytes. jinxed makes of it what a mouse says: one finger moves
//! the pointer, two turn the wheels, and a tap is a click (with two
//! fingers, the right button's). The stick turns the wheels while its middle
//! button is held, as on a ThinkPad; that button alone clicks.

use super::gestures::Taste;
use super::{Decoder, Packet};

/// What `E8`, four times 0, then `E9` gives in the second byte.
pub const MAGIC: u8 = 0x47;
/// Absolute, 80 packets a second, with widths.
pub const MODE: u8 = 0xC1;

/// A finger is on the pad from this pressure on, and off it below the other.
pub(super) const ON: u8 = 30;
pub(super) const OFF: u8 = 25;
/// Units (about 85 a mm) for one pixel (slow, normal, fast), and for one
/// click of a wheel.
const PIXEL: [i32; 3] = [6, 4, 3];
const CLICK: i32 = 200;
/// The same for the stick with its middle button held.
/// shortcut: chosen without a real stick, tune it on one.
const STICK_CLICK: i32 = 60;
const MIDDLE: u8 = 4;
/// A tap: shorter than this many ms, and within this many units.
const TAP_MS: u64 = 200;
const TAP_FAR: i32 = 200;

/// The answers to the queries for what it can do: finger widths and two
/// fingers at once; and a pointing stick behind it. (The second byte is not
/// always `MAGIC` here: newer ones say more of their model in it.)
pub fn can(caps: [u8; 3]) -> (bool, bool) {
    let extended = caps[0] & 0x80 != 0;
    (extended && caps[2] & 2 != 0, extended && caps[2] & 0x80 != 0)
}

/// The buttons of a pointing stick beside a pad, which turns the wheels while
/// its middle one is held.
#[derive(Default)]
pub struct Stick {
    pub buttons: u8,
    /// Its middle button is down: what the stick moved since the last click
    /// of a wheel, and whether it turned one.
    held: Option<(i32, i32, bool)>,
    /// The middle button clicked: it is still to be let go of.
    clicked: bool,
}

impl Stick {
    const fn new() -> Stick {
        Stick { buttons: 0, held: None, clicked: false }
    }

    /// What packet `p` of its own comes to, with the buttons `others` that
    /// are down beside it.
    pub fn packet(&mut self, mut p: Packet, others: u8) -> Packet {
        self.buttons = p.buttons() & !MIDDLE;
        if p.middle {
            let (x, y, turned) = self.held.get_or_insert((0, 0, false));
            (*x, *y) = (*x + p.dx as i32, *y + p.dy as i32);
            (p.dh, p.dz) = ((*x / STICK_CLICK) as i8, (*y / STICK_CLICK) as i8);
            (*x, *y) = (*x % STICK_CLICK, *y % STICK_CLICK);
            *turned |= p.dh != 0 || p.dz != 0;
            (p.dx, p.dy) = (0, 0);
        } else {
            self.clicked = self.held.take().is_some_and(|h| !h.2);
        }
        p.set_buttons(self.buttons | others | if self.clicked { MIDDLE } else { 0 });
        p
    }

    /// The end of a click that no byte tells of, once there are no more bytes.
    pub fn owed(&mut self, others: u8) -> Option<Packet> {
        let mut p = Packet::default();
        p.set_buttons(self.buttons | others);
        core::mem::take(&mut self.clicked).then_some(p)
    }
}

pub struct Touchpad {
    bytes: [u8; 6],
    pub(super) n: usize,
    /// Fingers on it (2: two or more), and where the first is.
    fingers: u8,
    at: (i32, i32),
    /// Units moved and not yet told of.
    rest: (i32, i32),
    /// This touch: since when, how far in all, and the most fingers.
    since: u64,
    far: i32,
    most: u8,
    /// The pointing stick behind it, its buttons, and the pad's own.
    decoder: Decoder,
    stick: Stick,
    pad_buttons: u8,
}

impl Touchpad {
    pub const fn new() -> Touchpad {
        Touchpad {
            bytes: [0; 6],
            n: 0,
            fingers: 0,
            at: (0, 0),
            rest: (0, 0),
            since: 0,
            far: 0,
            most: 0,
            decoder: Decoder::new(0),
            stick: Stick::new(),
            pad_buttons: 0,
        }
    }

    /// One byte from the pad, at `now` ms; a packet once six have come and
    /// say something. Bytes 0 and 3 have bits that are always the same:
    /// they find the start of a packet again after a lost byte.
    pub fn feed(&mut self, b: u8, now: u64) -> Option<Packet> {
        let fits = match self.n {
            0 => b & 0xC8 == 0x80,
            3 => b & 0xC8 == 0xC0,
            _ => true,
        };
        if !fits {
            self.n = 0;
            return None;
        }
        self.bytes[self.n] = b;
        self.n += 1;
        if self.n < 6 {
            return None;
        }
        self.n = 0;
        let b = self.bytes;
        let w = (b[0] & 0x30) >> 2 | (b[0] & 4) >> 1 | (b[3] & 4) >> 2;
        if w == 3 {
            // A packet of the stick's, in three of the six.
            let p = [b[1], b[4], b[5]].into_iter().filter_map(|b| self.decoder.feed(b)).last()?;
            return Some(self.stick.packet(p, self.pad_buttons));
        }
        if w == 2 {
            // Of an extended kind, not asked for: no place of a finger.
            return None;
        }
        let x = b[4] as i32 | (b[1] as i32 & 0x0F) << 8 | (b[3] as i32 & 0x10) << 8;
        let y = b[5] as i32 | (b[1] as i32 & 0xF0) << 4 | (b[3] as i32 & 0x20) << 7;
        let z = b[2];
        // A pad that is one large button says so as a middle one.
        let mut buttons = b[0] & 3 | (b[0] ^ b[3]) & 1;
        let fingers = match (z, self.fingers) {
            (0..OFF, _) | (OFF..ON, 0) => 0,
            // Widths 0 and 1 are two fingers, and three or more.
            _ => 1 + (w < 2) as u8,
        };
        let mut p = Packet::default();
        let taste = Taste::now();
        if fingers != self.fingers {
            if self.fingers == 0 {
                (self.since, self.far, self.most) = (now, 0, 0);
            } else if taste.tap && fingers == 0 && now.saturating_sub(self.since) < TAP_MS && self.far < TAP_FAR {
                // Let go of by the next packet: they go on for a second.
                buttons |= self.most;
            }
            // The place jumps to another finger: no move.
            self.fingers = fingers;
            self.most = self.most.max(fingers);
            self.rest = (0, 0);
        } else if fingers > 0 {
            let (dx, dy) = (x - self.at.0, self.at.1 - y);
            self.far += dx.abs() + dy.abs();
            let unit = if fingers == 1 { PIXEL[taste.speed.min(2) as usize] } else { CLICK };
            let take = |rest: &mut i32, d: i32| {
                *rest += d;
                let n = *rest / unit;
                *rest -= n * unit;
                n
            };
            let (mx, my) = (take(&mut self.rest.0, dx), take(&mut self.rest.1, dy));
            if fingers == 1 {
                (p.dx, p.dy) = (mx as i16, my as i16);
            } else {
                // What is under the fingers follows them, or the other way.
                let sign = if taste.natural { -1 } else { 1 };
                (p.dh, p.dz) = ((mx * sign) as i8, (my * sign) as i8);
            }
        }
        self.at = (x, y);
        let same = buttons == self.pad_buttons;
        self.pad_buttons = buttons;
        p.set_buttons(self.buttons());
        (!same || p.dx != 0 || p.dy != 0 || p.dz != 0 || p.dh != 0).then_some(p)
    }
}

impl Touchpad {
    fn buttons(&self) -> u8 {
        self.pad_buttons | self.stick.buttons
    }

    /// The end of a click of the stick's.
    pub fn owed(&mut self) -> Option<Packet> {
        self.stick.owed(self.pad_buttons)
    }
}

impl Default for Touchpad {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A packet of the pad: fingers at (x, y), pressure z, width w.
    fn packet(x: u32, y: u32, z: u8, w: u8, buttons: u8) -> [u8; 6] {
        [
            0x80 | (w & 0xC) << 2 | (w & 2) << 1 | buttons,
            (y >> 4 & 0xF0) as u8 | (x >> 8 & 0xF) as u8,
            z,
            0xC0 | (y >> 7 & 0x20) as u8 | (x >> 8 & 0x10) as u8 | (w & 1) << 2 | buttons,
            x as u8,
            y as u8,
        ]
    }

    fn feed(t: &mut Touchpad, b: &[u8], now: u64) -> Option<Packet> {
        b.iter().filter_map(|&b| t.feed(b, now)).last()
    }

    #[test]
    fn a_finger_moves_the_pointer() {
        let mut t = Touchpad::new();
        assert_eq!(feed(&mut t, &packet(4100, 3000, 60, 5, 0), 0), None, "where it lands is no move");
        let p = feed(&mut t, &packet(4141, 2979, 60, 5, 0), 300).unwrap();
        assert_eq!((p.dx, p.dy), (10, 5));
        assert_eq!(feed(&mut t, &packet(4144, 2979, 60, 5, 0), 312).unwrap().dx, 1, "what was left counts");
        assert_eq!(feed(&mut t, &packet(1000, 1000, 0, 0, 0), 330), None, "lifted after 330 ms: no tap");
        assert_eq!(feed(&mut t, &packet(9, 9, 28, 5, 0), 340), None, "a light touch");
    }

    #[test]
    fn taps_and_buttons() {
        let mut t = Touchpad::new();
        for (w, button) in [(5, 1), (0, 2)] {
            feed(&mut t, &packet(3000, 3000, 60, w, 0), 1000);
            assert_eq!(feed(&mut t, &packet(0, 0, 0, 0, 0), 1100).unwrap().buttons(), button);
            assert_eq!(feed(&mut t, &packet(0, 0, 0, 0, 0), 1112).unwrap().buttons(), 0);
        }
        assert_eq!(feed(&mut t, &packet(0, 0, 0, 0, 2), 1200).unwrap().buttons(), 2);
        // The pad itself pressed: the bit differs in the two bytes.
        let mut b = packet(0, 0, 0, 0, 0);
        b[3] |= 1;
        assert_eq!(feed(&mut t, &b, 1300).unwrap().buttons(), 1);
    }

    #[test]
    fn two_fingers_scroll() {
        let mut t = Touchpad::new();
        feed(&mut t, &packet(3000, 3000, 60, 5, 0), 0);
        assert_eq!(feed(&mut t, &packet(4000, 2000, 60, 0, 0), 12), None, "the other finger's place");
        let p = feed(&mut t, &packet(4000, 2450, 60, 0, 0), 24).unwrap();
        assert_eq!((p.dz, p.dh, p.dx, p.dy), (2, 0, 0, 0), "fingers up: further down the page");
        let p = feed(&mut t, &packet(4210, 2450, 60, 0, 0), 36).unwrap();
        assert_eq!((p.dz, p.dh), (0, -1));
    }

    #[test]
    fn the_stick_and_lost_bytes() {
        let mut t = Touchpad::new();
        assert_eq!(feed(&mut t, &[0x84, 0x09, 0, 0xC4, 3, 4], 0), Some(Packet { left: true, dx: 3, dy: -4, ..Packet::default() }));
        assert_eq!(feed(&mut t, &packet(0, 0, 0, 0, 2), 5).unwrap().buttons(), 3, "both");
        assert_eq!(feed(&mut t, &packet(100, 100, 60, 2, 0), 6), None, "of another kind");
        t.feed(0x80, 0);
        t.feed(0, 0);
        // Two bytes short: found again at the next first byte.
        feed(&mut t, &packet(3000, 3000, 60, 5, 0), 100);
        feed(&mut t, &packet(3000, 3000, 60, 5, 0), 112);
        assert_eq!(feed(&mut t, &packet(3040, 3000, 60, 5, 0), 400).unwrap().dx, 10);
    }

    #[test]
    fn the_stick_scrolls_with_its_middle_button() {
        let mut t = Touchpad::new();
        // A packet of the stick's: the middle button or none, moved up by `up`.
        let stick = |middle: u8, up: u8| [0x84, 0x08 | middle << 2, 0, 0xC4, 0, up];
        assert_eq!(feed(&mut t, &stick(1, 40), 0), Some(Packet::default()), "no pointer moves, no button yet");
        assert_eq!(feed(&mut t, &stick(1, 40), 10), Some(Packet { dz: -1, ..Packet::default() }));
        assert_eq!(feed(&mut t, &stick(0, 0), 20), Some(Packet::default()), "it scrolled: no click");
        assert_eq!(t.owed(), None);
        feed(&mut t, &stick(1, 3), 30);
        assert_eq!(feed(&mut t, &stick(0, 0), 40).unwrap().buttons(), MIDDLE);
        assert_eq!(t.owed(), Some(Packet::default()));
        assert_eq!(t.owed(), None);
        assert_eq!(feed(&mut t, &stick(0, 5), 50).unwrap().dy, -5);
    }

    #[test]
    fn what_it_can_do() {
        assert_eq!(can([0x80, 0x47, 0x82]), (true, true));
        assert_eq!(can([0x80, 0x47, 0x00]), (false, false));
        assert_eq!(can([0x00, 0x47, 0x82]), (false, false), "none of it without the first bit");
        assert_eq!(can([0xF0, 0x16, 0xA3]), (true, true), "a ThinkPad T480's");
    }

    #[test]
    fn any_bytes() {
        let mut t = Touchpad::new();
        let mut seed = 7u32;
        for i in 0..200_000 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            t.feed((seed >> 24) as u8, i);
        }
    }
}
