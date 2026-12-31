//! The second port of the PS/2 controller (i8042), and finding out what is on
//! it: a mouse, or a touchpad. The keyboard is still meanwhile, so that all
//! that comes is the port's: a key pressed at the wrong moment must not be
//! taken for how the controller is set, nor a finger on the pad for an answer.

use super::pad::{self, Kind, Pad};
use super::{alps, elantech, touchpad, touchpad::Touchpad, Decoder, Packet};
use crate::device::Regs;

pub const DATA: u64 = 0x60;
pub const STATUS: u64 = 0x64;
/// How long the controller, or what is on it, may take (µs).
const ANSWER_US: u32 = 200_000;
/// All ones: nothing answers at the ports.
pub const NOTHING: u8 = 0xFF;

/// What is on the port, and how its bytes read.
pub enum Pointer {
    None,
    Mouse(Decoder, Again),
    /// Synaptics'.
    Touchpad(Touchpad, Again),
    /// Elantech's or ALPS'.
    Pad(Pad),
}

/// Whether a device just got its power back and is still: it says `AA 00`,
/// then nothing. Both can be in the middle of a packet too, or end one; but
/// neither starts one, so only those that no packet took count, and a hand
/// at work never comes to this.
#[derive(Default)]
pub struct Again {
    /// How many of the two came, and when the last did.
    n: u8,
    at: u64,
}

impl Again {
    fn hear(&mut self, b: u8, now: u64, stray: bool) {
        self.n = match (stray, b, self.n) {
            (true, 0xAA, _) => 1,
            (true, 0, 1) => 2,
            _ => 0,
        };
        self.at = now;
    }

    fn due(&self) -> Option<u64> {
        (self.n == 2).then_some(self.at + pad::SILENT_MS)
    }
}

impl Pointer {
    /// One byte of its packets, at `now` ms; `paused`: after a silence of
    /// `pad::SILENT_MS`.
    pub fn feed(&mut self, b: u8, now: u64, paused: bool) -> Option<Packet> {
        match self {
            Pointer::None => None,
            Pointer::Mouse(d, again) => {
                let first = d.n == 0;
                let p = d.feed(b);
                again.hear(b, now, first && d.n == 0);
                p
            }
            Pointer::Touchpad(t, again) => {
                let first = t.n == 0;
                let p = t.feed(b, now);
                again.hear(b, now, first && t.n == 0);
                p
            }
            Pointer::Pad(p) => p.feed(b, now, paused),
        }
    }

    /// What is still to be told once there are no more bytes, at `now` ms.
    pub fn owed(&mut self, now: u64) -> Option<Packet> {
        match self {
            Pointer::Touchpad(t, _) => t.owed(),
            Pointer::Pad(p) => p.owed(now),
            _ => None,
        }
    }

    /// When `owed` or `restarted` will have something, with no byte before.
    pub fn due(&self) -> Option<u64> {
        match self {
            Pointer::None => None,
            Pointer::Mouse(_, again) | Pointer::Touchpad(_, again) => again.due(),
            Pointer::Pad(p) => p.due(),
        }
    }

    /// It started again by itself and needs `Port::init`.
    pub fn restarted(&self, now: u64) -> bool {
        match self {
            Pointer::None => false,
            Pointer::Mouse(_, again) | Pointer::Touchpad(_, again) => again.due().is_some_and(|at| now >= at),
            Pointer::Pad(p) => p.restarted(now),
        }
    }

    pub fn is_touchpad(&self) -> bool {
        matches!(self, Pointer::Touchpad(..) | Pointer::Pad(_))
    }

    /// For the boot log.
    pub fn name(&self) -> &'static str {
        match self {
            Pointer::None => "none",
            Pointer::Mouse(d, _) if d.has_wheel() => "PS/2 with a wheel",
            Pointer::Mouse(..) => "PS/2",
            Pointer::Touchpad(..) => "PS/2 touchpad",
            Pointer::Pad(p) => match p.kind() {
                Kind::Elantech(_) => "PS/2 touchpad (Elantech)",
                Kind::Alps(_) => "PS/2 touchpad (ALPS)",
            },
        }
    }
}

/// For the hardware report: its name, and what tells its kin apart.
impl core::fmt::Display for Pointer {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        f.write_str(self.name())?;
        match self {
            Pointer::Pad(p) => match p.kind() {
                Kind::Elantech(e) => write!(f, ", version {}, firmware {:06x}, {} by {}", e.version, e.firmware, e.max.0, e.max.1),
                Kind::Alps(a) => write!(f, ", model {:04x}{}", a.model, if a.seven { ", version 7" } else { "" }),
            },
            _ => Ok(()),
        }
    }
}

pub struct Port<R>(pub R);

impl<R: Regs> Port<R> {
    fn status(&self) -> u8 {
        self.0.r8(STATUS)
    }

    pub fn can_write(&self) -> bool {
        self.status() != NOTHING && self.0.until(ANSWER_US, || self.status() & 2 == 0)
    }

    pub fn read(&self) -> Option<u8> {
        let full = self.status() != NOTHING && self.0.until(ANSWER_US, || self.status() & 1 != 0);
        full.then(|| self.0.r8(DATA))
    }

    pub fn command(&self, c: u8) -> bool {
        let can = self.can_write();
        if can {
            self.0.w8(STATUS, c);
        }
        can
    }

    fn write(&self, b: u8) -> bool {
        let can = self.can_write();
        if can {
            self.0.w8(DATA, b);
        }
        can
    }

    /// Both ports still, and what they sent before taken, the keyboard's by
    /// `key`: the next byte is the controller's.
    fn still(&self, mut key: impl FnMut(u8)) -> bool {
        let still = self.command(0xAD) && self.command(0xA7);
        self.0.until(1000, || {
            let s = self.status();
            if s != NOTHING && s & 1 != 0 {
                let b = self.0.r8(DATA);
                if s & 0x20 == 0 {
                    key(b);
                }
            }
            false
        });
        still
    }

    /// How the controller is set.
    pub fn config(&self, key: impl FnMut(u8)) -> Option<u8> {
        let was = if self.still(key) && self.command(0x20) { self.read() } else { None };
        self.command(0xA8);
        self.command(0xAE);
        // (Not the two bits that kept the ports still.)
        was.map(|c| c & !0x30)
    }

    /// A byte for the mouse; whether it took it. What it sends by itself (the
    /// firmware left it on, and it is touched) is no answer.
    pub(super) fn say(&self, b: u8) -> bool {
        for _ in 0..3 {
            if !self.command(0xD4) || !self.write(b) {
                return false;
            }
            let mut answer = 0;
            self.0.until(ANSWER_US, || {
                if self.status() & 1 != 0 {
                    answer = self.0.r8(DATA);
                }
                matches!(answer, 0xFA | 0xFE)
            });
            // FE: again, please.
            if answer != 0xFE {
                return answer == 0xFA;
            }
        }
        false
    }

    fn rate(&self, r: u8) -> bool {
        self.say(0xF3) && self.say(r)
    }

    /// IntelliMouse: the sample rates 200, 100, 80 in a row turn the wheel on,
    /// and the mouse then says ID 3; 200, 200, 80 after that, the buttons at
    /// the side, and ID 4. Others stay at ID 0 and 3-byte packets.
    fn wheel_on(&self) -> u8 {
        let mut id = 0;
        for (middle, wanted) in [(100, 3), (200, 4)] {
            if !(self.rate(200) && self.rate(middle) && self.rate(80)) || !self.say(0xF2) || self.read() != Some(wanted) {
                break;
            }
            id = wanted;
        }
        // Back to the usual 100 a second.
        self.rate(100);
        id
    }

    /// A byte for a Synaptics touchpad, as mice are never told: four `E8`,
    /// each with two bits of it, the highest first.
    pub(super) fn say_pad(&self, b: u8) -> bool {
        [6, 4, 2, 0].into_iter().all(|at| self.say(0xE8) && self.say(b >> at & 3))
    }

    /// The three bytes that `E9` asks for.
    pub(super) fn status3(&self) -> Option<[u8; 3]> {
        if !self.say(0xE9) {
            return None;
        }
        Some([self.read()?, self.read()?, self.read()?])
    }

    /// Its answer to query `q`.
    pub(super) fn ask(&self, q: u8) -> Option<[u8; 3]> {
        if self.say_pad(q) { self.status3() } else { None }
    }

    /// Puts a Synaptics touchpad in its absolute mode, if it tells two
    /// fingers from one. None: what is there is not one of Synaptics'.
    fn touchpad_on(&self) -> Option<bool> {
        self.ask(0).filter(|r| r[1] == touchpad::MAGIC)?;
        let (good, stick) = self.ask(2).map_or((false, false), touchpad::can);
        if !good {
            return Some(false);
        }
        if stick {
            // The pointing stick behind it is told to report too: the rate
            // 0x28 passes what was said on.
            let _ = self.say_pad(0xF4) && self.rate(0x28);
        }
        let on = self.say_pad(touchpad::MODE) && self.rate(0x14);
        // Told to report before it is done, it refuses (as OpenBSD's pms(4)
        // has it).
        self.0.delay(10_000);
        Some(on)
    }

    /// A touchpad of another maker, told to say where the fingers are. One
    /// that does not do as told is a mouse again. Each question is one that a
    /// mouse answers too, and what they changed the defaults put right.
    fn other_pad(&self) -> Option<Pad> {
        self.say(0xF6);
        let mut found = alps::find(self).map(|a| a.map(Kind::Alps));
        if found.is_none() {
            self.say(0xF6);
            found = elantech::find(self).map(|e| e.map(Kind::Elantech));
        }
        let kind = found?;
        if kind.is_none() {
            self.reset();
        }
        kind.map(Pad::new)
    }

    /// All it was told is forgotten; it is still after that. It says `AA 00`
    /// once it is done.
    fn reset(&self) {
        if self.say(0xFF) && (0..5).any(|_| self.read() == Some(0xAA)) {
            self.read();
        }
    }

    /// Turns the mouse on (defaults, what more it can do, then reporting).
    /// Keys typed meanwhile go to `key`, or wait in the keyboard.
    pub fn init(&self, key: impl FnMut(u8)) -> Pointer {
        let config = if self.still(key) && self.command(0x20) { self.read() } else { None };
        let found = config.and_then(|config| {
            // IRQ 12 on, the second port's clock on, the keyboard's still off.
            let set = self.command(0x60) && self.write((config | 0x12) & !0x20) && self.command(0xA8);
            if !set || !self.say(0xF5) || !self.say(0xF6) {
                return None;
            }
            let synaptics = self.touchpad_on();
            let found = if synaptics == Some(true) {
                Pointer::Touchpad(Touchpad::new(), Again::default())
            } else if let Some(pad) = if synaptics.is_none() { self.other_pad() } else { None } {
                Pointer::Pad(pad)
            } else {
                // What was asked of a touchpad changed a mouse's resolution.
                self.say(0xF6);
                Pointer::Mouse(Decoder::new(self.wheel_on()), Again::default())
            };
            self.say(0xF4).then_some(found)
        });
        self.command(0xAE);
        found.unwrap_or(Pointer::None)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::boxed::Box;
    use std::collections::VecDeque;
    use std::vec::Vec;

    /// Another device on the port: what it says to a byte.
    pub trait Model {
        fn byte(&mut self, b: u8) -> Vec<u8>;
    }

    /// One that is looked at later, or that goes through another start.
    pub type Shared<M> = std::rc::Rc<RefCell<M>>;

    impl<M: Model> Model for Shared<M> {
        fn byte(&mut self, b: u8) -> Vec<u8> {
            self.borrow_mut().byte(b)
        }
    }

    /// What is found when `m` is on the port, how the port was left, and
    /// how many ms went by.
    pub fn with(m: Box<dyn Model>) -> (Pointer, u8, u64) {
        let p = pc(None);
        p.borrow_mut().other = Some(m);
        let found = Port(Io(&p)).init(|_| {});
        let p = p.borrow();
        (found, p.config, p.waited / 1000)
    }

    /// The controller, and what is on its second port.
    struct Pc {
        other: Option<Box<dyn Model>>,
        waited: u64,
        config: u8,
        /// What the next byte at DATA is for, and what comes out: whether
        /// from the second port, and the byte.
        next: u8,
        out: VecDeque<(bool, u8)>,
        /// Keys and the pad's own bytes that come at any time.
        typing: bool,
        touched: bool,
        reports: bool,
        /// The byte before, the rates, and the bits said with E8.
        last: u8,
        rates: Vec<u8>,
        bits: u8,
        caps: Option<[u8; 3]>,
        stick: bool,
        absolute: bool,
        busy: u32,
        refusals: u32,
        time: u32,
    }

    #[derive(Clone, Copy)]
    struct Io<'a>(&'a RefCell<Pc>);

    fn pc(caps: Option<[u8; 3]>) -> RefCell<Pc> {
        RefCell::new(Pc {
            other: None,
            waited: 0,
            config: 0x65,
            next: 0,
            out: VecDeque::new(),
            typing: false,
            touched: false,
            reports: false,
            last: 0,
            rates: vec![],
            bits: 0,
            caps,
            stick: false,
            absolute: false,
            busy: 0,
            refusals: 0,
            time: 0,
        })
    }

    impl Pc {
        fn mouse(&mut self, b: u8) {
            let mut say = vec![0xFA];
            let last = std::mem::replace(&mut self.last, 0);
            if self.refusals > 0 {
                self.refusals -= 1;
                self.last = last;
                self.out.push_back((true, 0xFE));
                return;
            }
            match (last, b) {
                (0xF3, r) => {
                    match (r, self.caps) {
                        (0x14, Some(_)) => (self.absolute, self.busy) = (self.bits == touchpad::MODE, 5000),
                        (0x28, Some(_)) => self.stick = self.bits == 0xF4,
                        _ => {}
                    }
                    self.rates.push(r);
                }
                (0xE8, n) => self.bits = self.bits << 2 | n,
                (_, 0xF3 | 0xE8) => self.last = b,
                (_, 0xE9) => say.extend(match (self.bits, self.caps) {
                    (0, Some(_)) => [0x08, 0x47, 0x18],
                    (2, Some(c)) => c,
                    _ => [0, 0, 100],
                }),
                (_, 0xF2) => say.push(if self.caps.is_none() && self.rates.ends_with(&[200, 100, 80]) { 3 } else { 0 }),
                (_, 0xF4) if self.busy > 0 => say = vec![0xFC],
                (_, 0xF4) => self.reports = true,
                (_, 0xF5 | 0xF6) => (self.reports, self.absolute) = (false, false),
                _ => {}
            }
            self.out.extend(say.into_iter().map(|b| (true, b)));
        }
    }

    impl Regs for Io<'_> {
        fn r8(&self, at: u64) -> u8 {
            let mut p = self.0.borrow_mut();
            if at == STATUS {
                p.time += 1;
                // Behind what is there already.
                if p.typing && p.config & 0x10 == 0 && p.time % 3 == 0 {
                    p.out.push_back((false, 0x1E));
                }
                if p.touched && p.reports && p.config & 0x20 == 0 && p.out.len() < 4 {
                    p.out.push_back((true, 0x08));
                }
                return p.out.front().map_or(0, |o| 1 | (o.0 as u8) << 5);
            }
            p.out.pop_front().unwrap().1
        }
        fn w8(&self, at: u64, v: u8) {
            let mut p = self.0.borrow_mut();
            if at == STATUS {
                match v {
                    0xAD => p.config |= 0x10,
                    0xAE => p.config &= !0x10,
                    0xA7 => p.config |= 0x20,
                    0xA8 => p.config &= !0x20,
                    0x20 => {
                        let c = p.config;
                        p.out.push_back((false, c));
                    }
                    _ => p.next = v,
                }
                return;
            }
            match std::mem::replace(&mut p.next, 0) {
                0x60 => p.config = v,
                0xD4 => match p.other.as_mut().map(|m| m.byte(v)) {
                    Some(answer) => p.out.extend(answer.into_iter().map(|b| (true, b))),
                    None => p.mouse(v),
                },
                _ => panic!("for the keyboard"),
            }
        }
        fn r16(&self, _: u64) -> u16 {
            unreachable!()
        }
        fn w16(&self, _: u64, _: u16) {
            unreachable!()
        }
        fn r32(&self, _: u64) -> u32 {
            unreachable!()
        }
        fn w32(&self, _: u64, _: u32) {
            unreachable!()
        }
        fn delay(&self, us: u32) {
            let mut p = self.0.borrow_mut();
            p.waited += us as u64;
            p.busy = p.busy.saturating_sub(us);
        }
    }

    /// As a ThinkPad T480 says it.
    const T480: [u8; 3] = [0xF0, 0x16, 0xA3];

    #[test]
    fn the_pad_and_the_stick_of_a_thinkpad() {
        let p = pc(Some(T480));
        assert!(Port(Io(&p)).init(|_| {}).is_touchpad());
        let p = p.borrow();
        assert!(p.stick && p.absolute && p.reports);
        assert_eq!(p.config, 0x47);
    }

    /// Its power was gone for a moment: it is set up again, once it is still.
    #[test]
    fn set_up_again() {
        for caps in [None, Some(T480)] {
            let p = pc(caps);
            let mut m = Port(Io(&p)).init(|_| {});
            let packet: &[u8] = if caps.is_some() { &[0x90, 0x22, 60, 0xC0, 9, 9] } else { &[8, 1, 1, 0] };
            for (before, after) in [(0, 1), (3, 1), (2, 0)] {
                (0..before).for_each(|_| packet.iter().for_each(|&b| _ = m.feed(b, 900, false)));
                assert_eq!(m.due(), None);
                m.feed(0xAA, 1000, true);
                assert_eq!(m.due(), None);
                m.feed(0, 1001, false);
                assert!(m.due() == Some(1101) && !m.restarted(1100) && m.restarted(1101));
                // More follows: it was none.
                (0..after).for_each(|_| packet.iter().for_each(|&b| _ = m.feed(b, 1050, false)));
                assert_eq!(m.restarted(u64::MAX), after == 0);
            }
            m.feed(0xAA, 2000, true);
            m.feed(0, 2000, false);
            assert!(m.restarted(3000));
            p.borrow_mut().reports = false;
            m = Port(Io(&p)).init(|_| {});
            assert!(p.borrow().reports && p.borrow().absolute == caps.is_some() && m.due().is_none());
        }
    }

    /// Whatever fingers, the stick and mice say in whole packets, `AA 00` in
    /// them too, never sets them up again.
    #[test]
    fn no_hand_sets_it_up_again() {
        let bytes = [0, 0xAA, 0x08, 0xFF];
        for i in 0..4usize.pow(5) {
            let [a, b, c, d, e] = core::array::from_fn(|n| bytes[i >> (2 * n) & 3]);
            let packets: [(Pointer, &[u8]); 5] = [
                (Pointer::Mouse(Decoder::new(0), Again::default()), &[a & 0x37 | 8, b, c]),
                (Pointer::Mouse(Decoder::new(3), Again::default()), &[a & 0x37 | 8, b, c, d]),
                (Pointer::Touchpad(Touchpad::new(), Again::default()), &[0x80 | a & 0x37, b, c, 0xC0 | d & 0x37, e, a]),
                (Pointer::Touchpad(Touchpad::new(), Again::default()), &[0x80 | a & 0x37, b, c, 0xC0 | d & 0x37, 0xAA, 0]),
                // The stick behind the pad.
                (Pointer::Touchpad(Touchpad::new(), Again::default()), &[0x84, 8 | a & 0x37, 0, 0xC4 | b & 3, 0xAA, 0]),
            ];
            for (mut m, packet) in packets {
                for &b in packet.iter().chain(packet) {
                    m.feed(b, 1000, false);
                    assert!(m.due().is_none() && !m.restarted(u64::MAX), "{packet:x?}");
                }
            }
        }
    }

    #[test]
    fn a_mouse_and_nothing() {
        let p = pc(None);
        assert_eq!(Port(Io(&p)).init(|_| {}).name(), "PS/2 with a wheel");
        struct None_;
        impl Clone for None_ {
            fn clone(&self) -> Self {
                *self
            }
        }
        impl Copy for None_ {}
        impl Regs for None_ {
            fn r8(&self, _: u64) -> u8 {
                NOTHING
            }
            fn w8(&self, _: u64, _: u8) {}
            fn r16(&self, _: u64) -> u16 {
                0
            }
            fn w16(&self, _: u64, _: u16) {}
            fn r32(&self, _: u64) -> u32 {
                0
            }
            fn w32(&self, _: u64, _: u32) {}
            fn delay(&self, _: u32) {}
        }
        assert_eq!(Port(None_).init(|_| panic!("no key")).name(), "none");
        assert_eq!(Port(None_).config(|_| panic!("no key")), None);
    }

    #[test]
    fn keys_and_fingers_at_the_wrong_moment() {
        let p = pc(Some(T480));
        (p.borrow_mut().typing, p.borrow_mut().touched, p.borrow_mut().reports) = (true, true, true);
        p.borrow_mut().refusals = 2;
        p.borrow_mut().out.extend([(false, 0x1E), (true, 8), (false, 0x9E)]);
        let mut keys = vec![];
        assert!(Port(Io(&p)).init(|k| keys.push(k)).is_touchpad());
        assert!(keys.starts_with(&[0x1E]) && keys.contains(&0x9E) && !keys.contains(&8), "{keys:x?}");
        // Not a key taken for it, which would turn the keyboard off.
        assert_eq!(p.borrow().config, 0x47);
        p.borrow_mut().reports = false;
        assert_eq!(Port(Io(&p)).config(|_| {}), Some(0x47));
        assert_eq!(p.borrow().config & 0x30, 0);
    }
}
