//! Fingers on a touchpad or a touch screen, made into what a mouse says.
//! A pad: one finger moves the pointer (the faster, the further), two turn
//! the wheels, a tap clicks (two fingers: right, three: middle), a tap and
//! then a finger held drags, and the pad pressed clicks with the button of
//! the corner or of the fingers on it. A screen: a finger is the left
//! button where it is, and two scroll what is under them.
//!
//! The fingers come from the device (`usb::hid`): any number at any place
//! at any time. Lengths are in hundredths of a mm, so that all pads feel
//! the same.

use core::sync::atomic::{AtomicU8, Ordering::Relaxed};

use super::Packet;

/// Fingers followed at once.
pub const MAX: usize = 5;

/// A finger that is on the pad: its number while it stays, and where it is
/// from the top left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Contact {
    pub id: u32,
    pub x: i32,
    pub y: i32,
    /// The device says it is no finger, or it is too large for one.
    pub palm: bool,
}

/// How the owner wants touchpads to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Taste {
    /// The pointer's speed: 0 slow, 1 normal, 2 fast.
    pub speed: u8,
    pub tap: bool,
    /// What is under the fingers follows them.
    pub natural: bool,
}

pub const TASTE: Taste = Taste { speed: 1, tap: true, natural: true };

static NOW: AtomicU8 = AtomicU8::new(TASTE.bits());

impl Taste {
    const fn bits(self) -> u8 {
        self.speed | (self.tap as u8) << 2 | (self.natural as u8) << 3
    }

    /// What it is now, and to change it.
    pub fn now() -> Taste {
        let b = NOW.load(Relaxed);
        Taste { speed: b & 3, tap: b & 4 != 0, natural: b & 8 != 0 }
    }

    pub fn set(self) {
        NOW.store(Taste { speed: self.speed.min(2), ..self }.bits(), Relaxed);
    }

    /// The same as the file that keeps it, `FILE`: a line for each.
    pub fn write(self) -> [u8; LEN] {
        let mut b = *TEXT;
        b[6] = b'0' + self.speed.min(2);
        b[12] = b'0' + self.tap as u8;
        b[22] = b'0' + self.natural as u8;
        b
    }

    /// Anything else in the file is as if it was not there.
    pub fn parse(file: &[u8]) -> Taste {
        let mut t = TASTE;
        for line in file.split(|&b| b == b'\n') {
            match line {
                [b's', b'p', b'e', b'e', b'd', b' ', n @ b'0'..=b'2'] => t.speed = n - b'0',
                [b't', b'a', b'p', b' ', n @ b'0'..=b'1'] => t.tap = *n == b'1',
                [b'n', b'a', b't', b'u', b'r', b'a', b'l', b' ', n @ b'0'..=b'1'] => t.natural = *n == b'1',
                _ => {}
            }
        }
        t
    }
}

pub const FILE: &str = "/arcane/system/touchpad.txt";
const TEXT: &[u8; LEN] = b"speed 1\ntap 1\nnatural 1\n";
const LEN: usize = 24;

/// A tap: shorter than this many ms, and moved less than this.
const TAP_MS: u64 = 200;
const TAP_FAR: i32 = 200;
/// After a tap the button stays down this long: a finger that comes back
/// before drags.
const HOLD_MS: u64 = 180;
/// A finger that lands, or stays when another is lifted, rolls this far
/// before it means to move.
const ROLL: i32 = 50;
/// Pixels (in 256ths) for a mm: from up to `SLOW` mm a second, to `FAST` on.
const NEAR: i32 = 5 * 256;
const FAR: i32 = 20 * 256;
const SLOW: i32 = 30;
const FAST: i32 = 250;
/// Fingers scroll this many pixels for a mm, and one click of a wheel.
const GLIDE: i32 = 8;
const CLICK: i32 = 240;
/// The strip at the bottom that has the buttons, in percent; a thumb rests
/// there.
const STRIP: i32 = 18;
/// A finger on a screen is told of after this many ms: a second one may
/// come, and then they scroll.
const PENDING_MS: u64 = 60;

/// Three fingers that went this far up, in 1/100 mm, show all windows.
const SWIPE: i32 = 1000;

#[derive(Clone, Copy)]
struct Finger {
    on: bool,
    now: Contact,
    /// Where it landed.
    from: (i32, i32),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Doing {
    Nothing,
    /// A finger on a screen that may be the first of two.
    Pending,
    /// The left button is down for a finger on a screen.
    Pressed,
    /// Two fingers; `Scrolling` once they move, and which way.
    Two,
    Scrolling { across: bool },
    /// Three fingers, and how far up they went (their sum).
    Three(i32),
}

/// One pad or screen. All zeros when new, but for `Doing::Nothing`, which
/// is too.
pub struct Touch {
    fingers: [Finger; MAX],
    doing: Doing,
    /// Fingers on it that are no palms.
    n: usize,
    /// This touch, from the first finger to the last: since when, the most
    /// fingers, and that it can be no tap any more.
    since: u64,
    most: usize,
    moved: bool,
    /// Moved since a finger came or went, until it is more than a roll.
    roll: (i32, i32),
    rolling: bool,
    /// Moved and not yet told of: the pointer, the glide, the wheel.
    rest: (i32, i32),
    glide: (i32, i32),
    wheel: (i32, i32),
    /// Where the first finger landed on a screen.
    first: (u16, u16),
    /// Buttons down: the pad's own, as its corners say; those beside it;
    /// and the left one of a tap, until `hold` or, when 0, the touch ends.
    pressed: u8,
    beside: u8,
    tapped: bool,
    hold: u64,
    /// What it last said is down.
    told: u8,
}

const LEFT: u8 = 1;
const RIGHT: u8 = 2;
const MIDDLE: u8 = 4;

impl Default for Touch {
    fn default() -> Self {
        Self::new()
    }
}

impl Touch {
    pub const fn new() -> Touch {
        Touch {
            fingers: [Finger { on: false, now: Contact { id: 0, x: 0, y: 0, palm: false }, from: (0, 0) }; MAX],
            doing: Doing::Nothing,
            n: 0,
            since: 0,
            most: 0,
            moved: false,
            roll: (0, 0),
            rolling: false,
            rest: (0, 0),
            glide: (0, 0),
            wheel: (0, 0),
            first: (0, 0),
            pressed: 0,
            beside: 0,
            tapped: false,
            hold: 0,
            told: 0,
        }
    }

    /// The fingers of a new frame take the place of the last one's: how far
    /// each that stays has moved. A palm is one until it is lifted.
    fn follow(&mut self, contacts: &[Contact]) -> [(i32, i32); MAX] {
        let old = self.fingers;
        let mut far = [(0, 0); MAX];
        for (i, f) in self.fingers.iter_mut().enumerate() {
            let Some(&c) = contacts.get(i) else {
                f.on = false;
                continue;
            };
            *f = Finger { on: true, now: c, from: (c.x, c.y) };
            if let Some(o) = old.iter().find(|o| o.on && o.now.id == c.id) {
                far[i] = if c.palm || o.now.palm { (0, 0) } else { (c.x - o.now.x, c.y - o.now.y) };
                f.from = o.from;
                // What turns out to be one was no tap.
                self.moved |= c.palm;
                f.now.palm |= o.now.palm;
            }
        }
        far
    }

    fn live(&self) -> impl Iterator<Item = &Finger> {
        self.fingers.iter().filter(|f| f.on && !f.now.palm)
    }

    /// Counts the fingers: true if one came or went.
    fn count(&mut self, now: u64) -> bool {
        let n = self.live().count();
        let far = self.live().any(|f| (f.now.x - f.from.0).abs().max((f.now.y - f.from.1).abs()) > TAP_FAR);
        self.moved |= far;
        let was = core::mem::replace(&mut self.n, n);
        if was == 0 && n > 0 {
            (self.since, self.most, self.moved) = (now, 0, false);
        }
        self.most = self.most.max(n);
        if n != was {
            (self.roll, self.rolling) = ((0, 0), true);
        }
        n != was
    }

    /// Whether moving by `d` is more than the fingers' rolling by now.
    fn rolled(&mut self, d: (i32, i32)) -> bool {
        if self.rolling {
            self.roll = (self.roll.0 + d.0, self.roll.1 + d.1);
            self.rolling = self.roll.0.abs().max(self.roll.1.abs()) < ROLL;
            return false;
        }
        true
    }

    /// Two fingers moved by `d` (their mean): a packet of it. `natural`:
    /// what is under them follows.
    fn scroll(&mut self, d: (i32, i32), natural: bool) -> Option<Packet> {
        if self.doing == Doing::Two {
            if !self.rolled(d) && self.rolling {
                return None;
            }
            // One way until a finger is lifted.
            self.doing = Doing::Scrolling { across: self.roll.0.abs() > self.roll.1.abs() };
            (self.glide, self.wheel) = ((0, 0), (0, 0));
        }
        let Doing::Scrolling { across } = self.doing else { return None };
        let sign = if natural { -1 } else { 1 };
        let d = if across { (d.0 * sign, 0) } else { (0, d.1 * sign) };
        let glide = (take(&mut self.glide.0, d.0 * GLIDE, 100), take(&mut self.glide.1, d.1 * GLIDE, 100));
        let clicks = (take(&mut self.wheel.0, d.0, CLICK), take(&mut self.wheel.1, d.1, CLICK));
        let small = |v: i32| v.clamp(-127, 127) as i8;
        (glide != (0, 0) || clicks != (0, 0)).then(|| Packet {
            dh: small(clicks.0),
            dz: small(clicks.1),
            glide: Some((short(glide.0), short(glide.1))),
            ..Packet::default()
        })
    }

    /// The fingers no longer scroll: what follows them is told so.
    fn stop(&mut self) -> Option<Packet> {
        let was = core::mem::replace(&mut self.doing, Doing::Nothing);
        matches!(was, Doing::Scrolling { .. }).then_some(Packet { glide: Some((0, 0)), ..Packet::default() })
    }

    /// Tells `p`, with the buttons that are down now, if there is any news.
    fn tell(&mut self, p: Option<Packet>, out: &mut impl FnMut(Packet)) {
        let down = self.pressed | self.beside | if self.tapped { LEFT } else { 0 };
        if p.is_some() || down != self.told {
            let mut p = p.unwrap_or_default();
            p.set_buttons(down);
            self.told = down;
            out(p);
        }
    }

    /// The fingers on a pad of `size` and its buttons (1: the pad itself,
    /// 2, 4 and 8: left, right and middle beside it), at `now` ms, `dt` tenths of a ms
    /// after the last ones.
    pub fn pad(&mut self, (contacts, size): (&[Contact], (i32, i32)), buttons: u8, now: u64, dt: u32, taste: Taste, out: &mut impl FnMut(Packet)) {
        let far = self.follow(contacts);
        if self.count(now) {
            // It comes back after a tap: the button stays down for one
            // finger, not for more.
            if self.tapped && self.hold != 0 {
                self.tapped = self.n < 2;
                self.hold = if self.n == 1 { 0 } else { self.hold };
            }
            if let Some(p) = self.stop() {
                self.tell(Some(p), out);
            }
            if self.n == 2 && self.pressed == 0 && !self.tapped {
                self.doing = Doing::Two;
            }
            if self.n == 3 && self.pressed == 0 && !self.tapped {
                self.doing = Doing::Three(0);
            }
        }
        self.beside = buttons >> 1 & (LEFT | RIGHT | MIDDLE);
        if buttons & 1 == 0 {
            self.pressed = 0;
        } else if self.pressed == 0 {
            self.pressed = self.button(size);
            // No tap; and pressing moves the finger a little.
            (self.moved, self.roll, self.rolling) = (true, (0, 0), true);
            let end = self.stop();
            self.tell(end, out);
        }
        if self.n == 0 {
            self.lifted(taste.tap, now, out);
        }
        self.tell(None, out);
        let d = match self.doing {
            Doing::Two | Doing::Scrolling { .. } => {
                let sum = far.iter().fold((0, 0), |s, d| (s.0 + d.0, s.1 + d.1));
                let p = self.scroll((sum.0 / 2, sum.1 / 2), taste.natural);
                return if p.is_some() { self.tell(p, out) };
            }
            Doing::Three(up) => {
                let up = up - far.iter().map(|d| d.1).sum::<i32>();
                self.doing = Doing::Three(up);
                if up > 3 * SWIPE {
                    // Once.
                    (self.doing, self.moved) = (Doing::Nothing, true);
                    self.tell(Some(Packet { up: true, ..Packet::default() }), out);
                }
                return;
            }
            // While a button is down another finger may do the moving.
            _ if self.n == 1 || self.pressed != 0 || self.tapped => far.into_iter().max_by_key(|d| d.0.abs() + d.1.abs()).unwrap_or((0, 0)),
            _ => return,
        };
        if d == (0, 0) || !self.rolled(d) {
            return;
        }
        // Hundredths of a mm in tenths of a ms: mm in a second.
        let speed = ((d.0.abs().max(d.1.abs()) as i64 * 100 / dt.clamp(20, 500) as i64) as i32).clamp(SLOW, FAST);
        let gain = NEAR + (speed - SLOW) * (FAR - NEAR) / (FAST - SLOW);
        let gain = gain * [5, 8, 12][taste.speed.min(2) as usize] / 8;
        let (dx, dy) = (take(&mut self.rest.0, d.0 * gain, 25600), take(&mut self.rest.1, d.1 * gain, 25600));
        if (dx, dy) != (0, 0) {
            self.tell(Some(Packet { dx: short(dx), dy: short(dy), ..Packet::default() }), out);
        }
    }

    /// The pad was pressed: with three fingers the middle button, with two
    /// the right one; with one, or a thumb at the bottom beside another
    /// finger, the side of the strip it is on.
    fn button(&self, size: (i32, i32)) -> u8 {
        let strip = size.1 - size.1 / 100 * STRIP;
        let low = self.live().find(|f| f.now.y > strip);
        match (self.n, low) {
            (3.., _) => MIDDLE,
            (2, None) => RIGHT,
            (_, Some(f)) if f.now.x > size.0 / 2 => RIGHT,
            _ => LEFT,
        }
    }

    /// The last finger left the pad: a tap, or the end of a drag.
    fn lifted(&mut self, taps: bool, now: u64, out: &mut impl FnMut(Packet)) {
        let most = core::mem::replace(&mut self.most, 0);
        if most == 0 {
            return;
        }
        let tap = taps && !self.moved && now.saturating_sub(self.since) < TAP_MS;
        // The tap before this one is over.
        self.tapped = false;
        self.tell(None, out);
        if !tap {
            return;
        }
        match most {
            1 => (self.tapped, self.hold) = (true, now + HOLD_MS),
            n => {
                self.pressed = if n == 2 { RIGHT } else { MIDDLE };
                self.tell(None, out);
                self.pressed = 0;
            }
        }
    }

    /// The fingers on a screen of `size`, at `now` ms.
    pub fn screen(&mut self, contacts: &[Contact], size: (i32, i32), now: u64, out: &mut impl FnMut(Packet)) {
        let far = self.follow(contacts);
        let first = self.live().next().map_or(self.first, |f| place(f.from, size));
        self.first = first;
        let changed = self.count(now);
        let press = |at| Some(Packet { at: Some(at), ..Packet::default() });
        match self.doing {
            Doing::Nothing if self.n == 1 && changed => self.doing = Doing::Pending,
            Doing::Nothing | Doing::Pending if self.n >= 2 => {
                // The pointer goes there: what is under it scrolls.
                self.doing = Doing::Two;
                self.tell(press(first), out);
            }
            Doing::Pending if self.n == 0 || self.moved || now.saturating_sub(self.since) >= PENDING_MS => {
                self.pressed = LEFT;
                self.tell(press(first), out);
                self.doing = Doing::Pressed;
            }
            _ => {}
        }
        match self.doing {
            Doing::Pressed if self.n == 0 => {
                (self.pressed, self.doing) = (0, Doing::Nothing);
                self.tell(None, out);
            }
            Doing::Pressed => {
                let now = self.live().next().map(|f| place((f.now.x, f.now.y), size));
                self.tell(now.and_then(press), out);
            }
            Doing::Two | Doing::Scrolling { .. } if self.n == 0 => {
                if let Some(p) = self.stop() {
                    self.tell(Some(p), out);
                }
            }
            Doing::Two | Doing::Scrolling { .. } => {
                let moving = far.iter().filter(|&&d| d != (0, 0)).count().max(1) as i32;
                let sum = far.iter().fold((0, 0), |s, d| (s.0 + d.0, s.1 + d.1));
                let p = self.scroll((sum.0 / moving, sum.1 / moving), true);
                if p.is_some() {
                    self.tell(p, out);
                }
            }
            _ => {}
        }
    }

    /// From the timer: what happens when no finger does anything.
    pub fn tick(&mut self, now: u64, out: &mut impl FnMut(Packet)) -> bool {
        if self.tapped && self.hold != 0 && now >= self.hold {
            self.tapped = false;
        } else if self.doing == Doing::Pending && now.saturating_sub(self.since) >= PENDING_MS {
            (self.pressed, self.doing) = (LEFT, Doing::Pressed);
            let at = Some(self.first);
            self.tell(Some(Packet { at, ..Packet::default() }), out);
            return true;
        } else {
            return false;
        }
        self.tell(None, out);
        true
    }

    /// When `tick` has something to do.
    pub fn due(&self) -> Option<u64> {
        (self.tapped && self.hold != 0).then_some(self.hold)
    }

    /// It is gone, or went silent: no finger is on it, no button is down.
    pub fn release(&mut self, out: &mut impl FnMut(Packet)) {
        let end = self.stop();
        let told = self.told;
        *self = Touch::new();
        self.told = told;
        self.tell(end, out);
    }
}

/// Adds `d` to `rest` and takes the whole `unit`s out of it.
fn take(rest: &mut i32, d: i32, unit: i32) -> i32 {
    *rest += d;
    let n = *rest / unit;
    *rest -= n * unit;
    n
}

fn short(v: i32) -> i16 {
    v.clamp(-0x7FFF, 0x7FFF) as i16
}

/// The place `p` on a screen of `size`, as a tablet says it.
fn place(p: (i32, i32), size: (i32, i32)) -> (u16, u16) {
    let part = |v: i32, size: i32| (v.clamp(0, size) as i64 * 0xFFFF / size.max(1) as i64) as u16;
    (part(p.0, size.0), part(p.1, size.1))
}

#[cfg(test)]
mod tests;
