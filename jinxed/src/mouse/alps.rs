//! ALPS' PS/2 touchpads: the old ones, that tell of one finger and may have
//! a pointing stick, and those of version 7, one button with two fingers
//! followed. An old one cannot scroll with two fingers: a finger that lands
//! at its right edge scrolls. From OpenBSD's pms.c and, for version 7,
//! NetBSD's alps.c:
//!
//! Copyright (c) 1994 Charles M. Hannum.
//! Copyright (c) 1992, 1993 Erik Forsberg.
//! All rights reserved.
//!
//! Redistribution and use in source and binary forms, with or without
//! modification, are permitted provided that the following conditions
//! are met:
//! 1. Redistributions of source code must retain the above copyright
//!    notice, this list of conditions and the following disclaimer.
//!
//! THIS SOFTWARE IS PROVIDED BY ``AS IS'' AND ANY EXPRESS OR IMPLIED
//! WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF
//! MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED.  IN
//! NO EVENT SHALL I BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL,
//! EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO,
//! PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR
//! PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF
//! LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING
//! NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
//! SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//!
//! Copyright (c) 2017 Ryo ONODERA <ryo@tetera.org>
//! Copyright (c) 2008 Jared D. McNeill <jmcneill@invisible.ca>
//! All rights reserved.
//!
//! Redistribution and use in source and binary forms, with or without
//! modification, are permitted provided that the following conditions
//! are met:
//! 1. Redistributions of source code must retain the above copyright
//!    notice, this list of conditions and the following disclaimer.
//! 2. Redistributions in binary form must reproduce the above copyright
//!    notice, this list of conditions and the following disclaimer in the
//!    documentation and/or other materials provided with the distribution.
//!
//! THIS SOFTWARE IS PROVIDED BY THE NETBSD FOUNDATION, INC. AND CONTRIBUTORS
//! ``AS IS'' AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED
//! TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR
//! PURPOSE ARE DISCLAIMED.  IN NO EVENT SHALL THE FOUNDATION OR CONTRIBUTORS
//! BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR
//! CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
//! SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
//! INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN
//! CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
//! ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
//! POSSIBILITY OF SUCH DAMAGE.

use super::gestures::MAX;
use super::pad::{Frame, Said};
use super::port::Port;
use super::touchpad::{OFF, ON};
use super::Packet;
use crate::device::Regs;

/// What an old one can be: it has a stick; the stick is to be left out while
/// it is set up; the stick's packets come inside the pad's.
const STICK: u8 = 1;
const PASS: u8 = 2;
const INSIDE: u8 = 4;

/// The old ones: what they answer, the bits that are set in the first byte
/// of a packet, and what they are.
const OLD: [(u16, u8, u8); 19] = [
    (0x2021, 0xF8, STICK | PASS),
    (0x2221, 0xF8, STICK | PASS),
    (0x2222, 0xFF, STICK | PASS),
    (0x3222, 0xF8, STICK | PASS),
    (0x5212, 0xFF, STICK | PASS | INSIDE),
    (0x5321, 0xF8, 0),
    (0x5322, 0xF8, 0),
    (0x603B, 0xF8, 0),
    (0x6222, 0xCF, STICK | PASS | INSIDE),
    (0x6321, 0xF8, 0),
    (0x6322, 0xF8, 0),
    (0x6323, 0xF8, 0),
    (0x6324, 0x8F, 0),
    (0x6325, 0xEF, 0),
    (0x6326, 0xF8, 0),
    (0x7301, 0xF8, STICK),
    (0x7321, 0xF8, 0),
    (0x7322, 0xF8, 0),
    (0x7325, 0xCF, 0),
];

/// This pressure means that the packet is the stick's.
const Z_STICK: u8 = 127;
/// The two bits of an old one's own judgement: a tap that just ended.
const TAP: u8 = 1;
const DRAG: u8 = 3;
/// A finger that lands from here on, of 1023, scrolls once it moved so far.
const EDGE: i32 = 950;
const SLIDES: i32 = 10;

pub struct Alps {
    /// As in `OLD`; or 0x7xxx with `seven`.
    pub model: u16,
    pub seven: bool,
    mask: u8,
    flags: u8,
    /// In hundredths of a mm.
    pub size: (i32, i32),
    bytes: [u8; 6],
    n: usize,
    /// Fingers, and how often their number changed.
    count: usize,
    touch: u32,
    /// An old one's last judgement, the stick's buttons, and a finger at the
    /// edge: where it landed.
    judged: u8,
    stick: u8,
    edge: Option<(i32, i32)>,
    slides: bool,
}

/// What is on the port, if it is one of ALPS' that is known here: None inside
/// if it does not do as told, and needs a reset.
pub fn find<R: Regs>(p: &Port<R>) -> Option<Option<Alps>> {
    // Each: one byte three times, then its answer.
    let knock = |b: u8| if p.say(0xE8) && p.say(0) && p.say(b) && p.say(b) && p.say(b) { p.status3() } else { None };
    // (An idle mouse says the same to this one.)
    if !matches!(knock(0xE6)?, [0..=7, 0, 10 | 80 | 100]) {
        return None;
    }
    let [a, b, c] = knock(0xE7)?;
    let model = (a as u16) << 8 | (b as u16) << 4 | (c / 20 + 1) as u16;
    if let Some(&(_, mask, flags)) = OLD.iter().find(|o| o.0 == model) {
        return Some(old(p, flags).then_some(Alps { mask, flags, ..Alps::new(model) }));
    }
    // Asked only of what is not a plain mouse.
    if a != 0x73 {
        return None;
    }
    let command = matches!(knock(0xEC), Some([0x88, 0xB0..=0xBF, _]));
    Some(if command { seven(p, model) } else { None })
}

/// An old one told to say where the finger is, and to judge taps.
fn old<R: Regs>(p: &Port<R>, flags: u8) -> bool {
    let say = |b: &[u8]| b.iter().all(|&b| p.say(b));
    (flags & PASS == 0 || say(&[0xE7, 0xE7, 0xE7, 0xF5]))
        && say(&[0xF5, 0xF5, 0xF3, 0x0A])
        && say(&[0xF5, 0xF5, 0xF5, 0xF5, 0xF4])
        && (flags & PASS == 0 || say(&[0xE6, 0xE6, 0xE6, 0xF5]))
}

/// Four bits for one of version 7, as mice are never told.
fn nibble<R: Regs>(p: &Port<R>, n: u8) -> bool {
    match n & 0xF {
        0 => p.say(0xF0),
        1 => p.say(0xF6),
        2 => p.say(0xE7),
        n @ 3..=9 => p.say(0xF3) && p.say([10, 20, 40, 60, 80, 100, 200][n as usize - 3]),
        // It answers three bytes then.
        10 => {
            let took = p.say(0xF2);
            (0..3).for_each(|_| {
                let _ = p.read();
            });
            took
        }
        n @ 11..=14 => p.say(0xE8) && p.say(n - 11),
        _ => p.say(0xE6),
    }
}

/// Its register `at`, which is then the one that `nibble` writes to.
fn register<R: Regs>(p: &Port<R>, at: u16) -> Option<u8> {
    if !p.say(0xEC) || ![12, 8, 4, 0].into_iter().all(|s| nibble(p, (at >> s) as u8)) {
        return None;
    }
    let [a, b, v] = p.status3()?;
    (u16::from_be_bytes([a, b]) == at).then_some(v)
}

fn seven<R: Regs>(p: &Port<R>, model: u16) -> Option<Alps> {
    let start = || {
        if ![0xEC; 3].into_iter().all(|b| p.say(b)) || !matches!(p.status3()?, [0x88, 0xB0..=0xBF, _]) {
            return None;
        }
        register(p, 0xC2D9)?;
        // How far its wires are apart, in tenths of a mm, and how many.
        let (pitch, wires) = (register(p, 0xC397)? as i32, register(p, 0xC398)? as i32);
        let size = (((pitch >> 4) * 2 + 50) * ((wires >> 4) + 16) * 10, ((pitch & 0xF) * 2 + 36) * ((wires & 0xF) + 12) * 10);
        let write = |at: u16, v: u8| p.say(0xEC) && [at >> 12, at >> 8, at >> 4, at].into_iter().all(|n| nibble(p, n as u8)) && nibble(p, v >> 4) && nibble(p, v);
        if !write(0xC2C9, 0x64) {
            return None;
        }
        // Where the fingers are; its address is not said again.
        let mode = register(p, 0xC2C4)? | 2;
        (nibble(p, mode >> 4) && nibble(p, mode)).then_some(Alps { seven: true, size, ..Alps::new(model) })
    };
    let a = start();
    // Out of this way of speaking, in any case.
    if p.say(0xEA) { a } else { None }
}

impl Alps {
    /// shortcut: how wide the old ones usually are, taken without one at hand.
    const fn new(model: u16) -> Alps {
        Alps {
            model,
            seven: false,
            mask: 0,
            flags: 0,
            size: (6500, 4870),
            bytes: [0; 6],
            n: 0,
            count: 0,
            touch: 0,
            judged: 0,
            stick: 0,
            edge: None,
            slides: false,
        }
    }

    pub fn max(&self) -> (i32, i32) {
        if self.seven { (0xFFF, 0x7FF) } else { (1023, 767) }
    }

    /// One byte; `paused`: it is the first after a while.
    pub fn feed(&mut self, b: u8, paused: bool) -> Said {
        if paused {
            self.n = 0;
        }
        self.bytes[self.n] = b;
        self.n += 1;
        if self.seven {
            // Which bits of a packet are fixed is not known: one that lost a
            // byte is found again after a pause.
            if self.n < 6 {
                return Said::Nothing;
            }
            self.n = 0;
            return self.packet_7();
        }
        let sticks = self.flags & STICK != 0;
        if sticks && self.bytes[0] & 0xC8 == 8 {
            if self.n < 3 {
                return Said::Nothing;
            }
            self.n = 0;
            self.stick = self.bytes[0] & 7;
            return self.moved(0);
        }
        let fits = match self.n {
            1 => b & self.mask == self.mask,
            5 | 6 if self.flags & INSIDE != 0 => true,
            _ => b & 0x80 == 0,
        };
        if !fits {
            self.n = 0;
        }
        if self.n < 6 {
            return Said::Nothing;
        }
        if sticks && self.bytes[3] & 0xCF == 0x0F {
            // The stick's, inside of the pad's, whose rest is still to come.
            self.n = 3;
            return self.moved(3);
        }
        self.n = 0;
        self.packet_old()
    }

    /// What the stick says in the three bytes at `at`.
    fn moved(&self, at: usize) -> Said {
        let [a, x, y] = [0, 1, 2].map(|i| self.bytes[at + i] as i16);
        let mut p = Packet { dx: x - ((a & 0x10) << 4), dy: ((a & 0x20) << 3) - y, ..Packet::default() };
        p.set_buttons(self.stick);
        Said::Stick(p)
    }

    /// `n` fingers from now on: a change is another touch.
    fn counts(&mut self, n: usize) {
        if n != self.count {
            (self.count, self.touch) = (n, self.touch.wrapping_add(1));
        }
    }

    fn packet_old(&mut self) -> Said {
        let [_, a, b, c, d, z] = self.bytes;
        let (x, y) = (a as i32 | (b as i32 & 0x78) << 4, d as i32 | (c as i32 & 0x70) << 3);
        let buttons = (c & 7) << 1;
        if self.flags & STICK != 0 && z == Z_STICK {
            let far = |v: i32, all: i32| (if v > all / 2 { v - all } else { v }) as i16;
            let mut p = Packet { dx: far(x, 768), dy: -far(y, 512), ..Packet::default() };
            p.set_buttons(c & 7);
            return Said::Stick(p);
        }
        let judged = b & 3;
        let was = self.judged;
        if was != DRAG || judged != TAP {
            self.judged = judged;
        }
        if judged == TAP {
            self.counts(0);
            // Once for each.
            if was == TAP || was == DRAG {
                return Said::Fingers(Frame::same(0, 0, 0, 0, buttons));
            }
            return Said::Tap(Frame::same(1, self.touch, x, y, buttons));
        }
        let (mut n, mut at) = ((z >= if self.count > 0 { OFF } else { ON }) as usize, (x, y));
        if n == 0 || self.count == 0 {
            (self.edge, self.slides) = ((n > 0 && x >= EDGE).then_some(at), false);
        }
        if let Some(landed) = self.edge {
            self.slides |= (x - landed.0).abs().max((y - landed.1).abs()) > SLIDES;
            // As two fingers, once it is no tap.
            (n, at) = if self.slides { (2, at) } else { (1, landed) };
        }
        self.counts(n);
        Said::Fingers(Frame::same(n, self.touch, at.0, at.1, buttons))
    }

    fn packet_7(&mut self) -> Said {
        let p = self.bytes.map(|b| b as i32);
        if p[0] == 0x48 && p[4] & 0x47 == 6 {
            let x = (p[2] & 0xBF | (p[3] & 0x10) << 2) as u8 as i8;
            let y = (p[3] & 7 | p[4] & 0xB8 | (p[3] & 0x20) << 1) as u8 as i8;
            let mut s = Packet { dx: x as i16, dy: -(y as i16), ..Packet::default() };
            s.set_buttons(p[1] as u8 & 7);
            return Said::Stick(s);
        }
        let pressed = (p[0] >> 7) as u8;
        let two = p[4] & 0x40 != 0;
        if !two && p[4] & 1 == 0 {
            if p[0] & 0x10 != 0 && p[4] & 2 == 0 {
                // Its fingers have other places from here on.
                self.touch = self.touch.wrapping_add(1);
            } else if p[1] == 0 && p[4] == 0 {
                // Nothing on it.
                self.counts(0);
                return Said::Fingers(Frame { buttons: pressed, ..Frame::default() });
            }
            return Said::Nothing;
        }
        let first = ((p[2] & 0x80) << 4 | (p[2] & 0x3F) << 5 | (p[3] & 0x30) >> 1 | p[3] & 7, p[1] << 3 | p[0] & 7);
        let mut other = ((p[3] & 0x80) << 4 | (p[4] & 0x80) << 3 | (p[4] & 0x3F) << 4, (p[5] & 0x80) << 3 | (p[5] & 0x3F) << 4 | 0xF);
        if !two {
            other = (other.0 & !0x3F, other.1 & !0x20 | (p[4] & 2) << 4 | 0x1F);
        }
        // Counted from the bottom; one that is not there is at the top left.
        let at = [first, other].map(|(x, y)| (x, 0x7FF - y));
        let there = at.map(|a| a != (0, 0));
        let n = if two { there[0] as usize + there[1] as usize } else { 3 + (p[5] as usize & 3) };
        self.counts(n);
        let (first, second) = if there[0] { (at[0], at[1]) } else { (at[1], at[0]) };
        let mut f = Frame::same(n.min(MAX), self.touch, first.0, first.1, pressed);
        if n > 1 && there[1] {
            (f.fingers[1].x, f.fingers[1].y) = second;
        }
        Said::Fingers(f)
    }
}

#[cfg(test)]
mod tests {
    use super::super::pad::tests::{buttons, feed, garbage, rest, way, wheel};
    use super::super::pad::{Kind, Pad};
    use super::super::port::tests::{with, Model, Shared};
    use super::super::port::Pointer;
    use super::*;
    use std::boxed::Box;
    use std::vec::Vec;

    /// A pad's own program.
    struct Firmware {
        model: [u8; 3],
        seven: bool,
        /// The last command (the byte after it is still to come), and how
        /// often it came in a row.
        last: u8,
        run: (u8, u32),
        /// Version 7 is spoken to in fours of bits: those since `EC`.
        command: bool,
        said: Vec<u8>,
        regs: std::collections::BTreeMap<u16, u8>,
        /// Told to say where fingers are; what is told passes the pad by.
        absolute: bool,
        pass: bool,
        /// Bytes it takes before it refuses all but a reset.
        left: usize,
    }

    fn firmware(model: [u8; 3], seven: bool) -> Firmware {
        let regs = [(0xC2D9, 1), (0xC397, 0x34), (0xC398, 0x32), (0xC2C9, 0), (0xC2C4, 0xA1)].into();
        Firmware { model, seven, last: 0, run: (0, 0), command: false, said: vec![], regs, absolute: false, pass: false, left: usize::MAX }
    }

    impl Model for Firmware {
        fn byte(&mut self, b: u8) -> Vec<u8> {
            if b == 0xFF {
                *self = firmware([0x10, 0, 100], false);
                return vec![0xFA, 0xAA, 0];
            }
            self.left = self.left.saturating_sub(1);
            if self.left == 0 {
                return vec![0xFC];
            }
            let mut answer = vec![0xFA];
            let last = std::mem::replace(&mut self.last, 0);
            if last == 0 && matches!(b, 0xE8 | 0xF3) {
                self.last = b;
                return answer;
            }
            let run = self.run;
            self.run = if run.0 == b { (b, run.1 + 1) } else { (b, 1) };
            if self.command {
                match (last, b) {
                    (0xF3, r) => self.said.push(3 + [10, 20, 40, 60, 80, 100, 200].iter().position(|&x| x == r).unwrap() as u8),
                    (0xE8, r) => self.said.push(11 + r),
                    (_, 0xF0) => self.said.push(0),
                    (_, 0xF6) => self.said.push(1),
                    (_, 0xE7) => self.said.push(2),
                    (_, 0xE6) => self.said.push(15),
                    (_, 0xF2) => {
                        self.said.push(10);
                        answer.extend([0, 0, 0]);
                    }
                    (_, 0xEC) => self.said.clear(),
                    (_, 0xE9) if self.said.is_empty() => answer.extend([0x88, 0xB6, 0]),
                    (_, 0xE9) => {
                        let at = self.said.iter().fold(0, |a, &n| a << 4 | n as u16);
                        answer.extend([(at >> 8) as u8, at as u8, self.regs[&at]]);
                    }
                    (_, 0xEA) => self.command = false,
                    b => panic!("{b:x?}"),
                }
                if self.said.len() == 6 {
                    let at = self.said[..4].iter().fold(0, |a, &n| a << 4 | n as u16);
                    let v = self.said[4] << 4 | self.said[5];
                    self.said.truncate(4);
                    self.regs.insert(at, v);
                    self.absolute |= at == 0xC2C4 && v == 0xA3;
                }
                return answer;
            }
            match (run, b) {
                ((0xE7, 3), 0xF5) => self.pass = true,
                ((0xE6, 3), 0xF5) => self.pass = false,
                ((0xE6, 3), 0xE9) => answer.extend([0, 0, 100]),
                ((0xE7, 3), 0xE9) => answer.extend(self.model),
                ((0xEC, 3), 0xE9) if self.seven => {
                    self.command = true;
                    answer.extend([0x88, 0xB6, 0]);
                }
                (_, 0xE9) => answer.extend([0, 0, 100]),
                (_, 0xF2) if last == 0 => answer.push(0),
                ((0xF5, 4..), 0xF4) => self.absolute = true,
                _ => {}
            }
            answer
        }
    }

    fn pad(model: u16) -> Pad {
        let &(_, mask, flags) = OLD.iter().find(|o| o.0 == model).unwrap();
        Pad::new(Kind::Alps(Alps { mask, flags, ..Alps::new(model) }))
    }

    #[test]
    fn the_known_ones_are_found() {
        for (model, _, flags) in OLD {
            let m = Shared::new(firmware([(model >> 8) as u8, (model >> 4) as u8 & 0xF, (model as u8 & 0xF) * 20 - 20], false).into());
            let (p, config, ms) = with(Box::new(m.clone()));
            let Pointer::Pad(p) = p else { panic!("{model:x}: {p}") };
            let Kind::Alps(a) = &p.kind else { panic!() };
            assert_eq!((a.model, a.flags, a.seven, config), (model, flags, false, 0x47));
            assert!(m.borrow().absolute && !m.borrow().pass && ms < 50);
        }
        let kept = Shared::new(firmware([0x73, 3, 10], true).into());
        let (p, ..) = with(Box::new(kept.clone()));
        assert_eq!(std::format!("{p}"), "PS/2 touchpad (ALPS), model 7331, version 7");
        let Pointer::Pad(p) = p else { panic!() };
        let Kind::Alps(a) = &p.kind else { panic!() };
        // 19 wires of 5.6 mm less one, by 14 of 4.4.
        assert_eq!(a.size, (56 * 19 * 10, 44 * 14 * 10));
        let m = kept.borrow();
        assert!(m.absolute && !m.command && m.regs[&0xC2C9] == 0x64);
        drop(m);
        // After a sleep that it slept through too, or not.
        assert!(with(Box::new(kept.clone())).0.is_touchpad());
        *kept.borrow_mut() = firmware([0x73, 3, 10], true);
        assert!(with(Box::new(kept.clone())).0.is_touchpad() && kept.borrow().absolute);
    }

    #[test]
    fn others_are_mice() {
        // One not known, one of version 3, and a mouse.
        for model in [[0x63, 3, 200], [0x73, 2, 100], [0x10, 0, 100]] {
            let (p, config, ms) = with(Box::new(firmware(model, false)));
            assert_eq!((p.name(), config), ("PS/2", 0x47), "{model:x?}");
            assert!(ms < 50, "{ms}");
        }
        for (model, seven) in [([0x73, 3, 10], true), ([0x52, 1, 20], false)] {
            let mut pads = 0;
            for left in 30..200 {
                let (p, config, ms) = with(Box::new(Firmware { left, ..firmware(model, seven) }));
                pads += p.is_touchpad() as u32;
                assert!(config == 0x47 && ms < 1500, "{ms}");
                assert!(p.is_touchpad() || matches!(p.name(), "PS/2" | "none"));
            }
            assert!(pads > 0);
        }
        // It reads another register than asked.
        let mut m = firmware([0x73, 3, 10], true);
        m.regs.insert(0xC397, 0xFF);
        assert!(with(Box::new(m)).0.is_touchpad());
    }

    /// A packet of an old one: the finger at (x, y), from the top left.
    fn old(mask: u8, x: i32, y: i32, z: u8, judged: u8, b: u8) -> [u8; 6] {
        [mask, x as u8 & 0x7F, (x >> 4) as u8 & 0x78 | judged, (y >> 3) as u8 & 0x70 | b, y as u8 & 0x7F, z]
    }

    #[test]
    fn an_old_one() {
        let mut p = pad(0x6321);
        let mut now = 1000;
        let mut put = |p: &mut Pad, x, y, z, judged, b| {
            now += 10;
            feed(p, &old(0xF8, x, y, z, judged, b), now)
        };
        put(&mut p, 500, 400, 20, 2, 0);
        let v: Vec<Packet> = (0..30).flat_map(|i| put(&mut p, 500 + 3 * i, 400 + 3 * i, 60, 2, 0)).collect();
        assert!(way(&v).0 > 10 && (way(&v).0 - way(&v).1).abs() < 2, "{:?}", way(&v));
        assert_eq!(put(&mut p, 0, 0, 0, 0, 0), []);
        assert_eq!(buttons(&put(&mut p, 0, 0, 0, 0, 4)), [4]);
        assert_eq!(buttons(&put(&mut p, 0, 0, 0, 0, 0)), [0]);
        // A tap that it tells of by itself, and one it judges after it was
        // seen here: one click for each; then a drag.
        for seen in [false, true] {
            if seen {
                put(&mut p, 500, 400, 60, 2, 0);
            }
            let mut v: Vec<Packet> = (0..3).flat_map(|_| put(&mut p, 500, 400, 60, 1, 0)).collect();
            assert_eq!(buttons(&v), [1]);
            v.extend(rest(&mut p, 20_000));
            assert_eq!(buttons(&v), [1, 0], "seen: {seen}");
            put(&mut p, 0, 0, 0, 0, 0);
        }
        put(&mut p, 500, 400, 60, 1, 0);
        let v: Vec<Packet> = (0..30).flat_map(|i| put(&mut p, 500 + 3 * i, 400, 60, 3, 0)).collect();
        assert!(way(&v).0 > 10 && buttons(&v) == [1]);
        let v = put(&mut p, 0, 0, 0, 1, 0);
        assert_eq!(buttons(&v), [0], "its end is no other tap");
        put(&mut p, 0, 0, 0, 0, 0);
        // At the right edge: a tap is a tap, moves scroll.
        put(&mut p, 1000, 400, 60, 2, 0);
        assert_eq!(buttons(&put(&mut p, 0, 0, 0, 0, 0)), [1]);
        rest(&mut p, 30_000);
        let v: Vec<Packet> = (0..40).flat_map(|i| put(&mut p, 1000, 300 + 6 * i, 60, 2, 0)).collect();
        assert!(wheel(&v).1 < 0 && way(&v) == (0, 0), "{:?}", wheel(&v));
        put(&mut p, 0, 0, 0, 0, 0);
        // Cut short, it starts again at the next first byte.
        feed(&mut p, &old(0xF8, 500, 400, 60, 2, 0)[..4], 40_000);
        feed(&mut p, &old(0xF8, 500, 400, 60, 2, 0), 40_010);
        let v: Vec<Packet> = (0..30).flat_map(|i| feed(&mut p, &old(0xF8, 500 + 3 * i, 400, 60, 2, 0), 40_020 + 10 * i as u64)).collect();
        assert!(way(&v).0 > 10 && way(&v).1 == 0);
    }

    #[test]
    fn the_sticks_of_old_ones() {
        let mut p = pad(0x6222);
        let v = feed(&mut p, &[0x19, 0xFD, 5], 10);
        assert_eq!(v, [Packet { dx: -3, dy: -5, left: true, ..Packet::default() }]);
        // In the middle of the pad's own packet, which goes on after it.
        feed(&mut p, &old(0xCF, 500, 400, 60, 2, 0), 20);
        let own = old(0xCF, 500, 400, 60, 2, 0);
        let v = feed(&mut p, &[own[0], own[1], own[2], 0x2F, 7, 0xFF, own[3], own[4], own[5]], 30);
        assert_eq!(v, [Packet { dx: 7, dy: 1, left: true, ..Packet::default() }], "with the button as last said");
        let Kind::Alps(a) = &p.kind else { panic!() };
        assert_eq!((a.n, a.count), (0, 1));
        // One whose packets look like the pad's.
        let mut p = pad(0x7301);
        let v = feed(&mut p, &old(0xF8, 768 - 9, 4, Z_STICK, 0, 2), 10);
        assert_eq!(v, [Packet { dx: -9, dy: -4, right: true, ..Packet::default() }]);
    }

    /// A packet of version 7: up to two fingers, from the bottom left.
    fn seven_says(a: Option<(i32, i32)>, b: Option<(i32, i32)>, pressed: bool) -> [u8; 6] {
        let ((x, y), (u, v)) = (a.unwrap_or((0, 0x7FF)), b.unwrap_or((0, 0x7FF)));
        [
            0x48 | (pressed as u8) << 7 | y as u8 & 7,
            (y >> 3) as u8,
            0x40 | (x >> 4 & 0x80) as u8 | (x >> 5 & 0x3F) as u8,
            0x48 | (u >> 4 & 0x80) as u8 | (x << 1 & 0x30) as u8 | x as u8 & 7,
            0x40 | (u >> 3 & 0x80) as u8 | (u >> 4 & 0x3F) as u8,
            (v >> 3 & 0x80) as u8 | (v >> 4 & 0x3F) as u8,
        ]
    }

    const IDLE: [u8; 6] = [0x48, 0, 0x40, 0x48, 0, 0];

    #[test]
    fn version_seven() {
        let mut p = Pad::new(Kind::Alps(Alps { seven: true, size: (10640, 6160), ..Alps::new(0x7331) }));
        let mut now = 1000;
        let mut put = |p: &mut Pad, b: [u8; 6]| {
            now += 10;
            feed(p, &b, now)
        };
        let v: Vec<Packet> = (0..30).flat_map(|i| put(&mut p, seven_says(Some((2000 + 12 * i, 1000 - 12 * i)), None, false))).collect();
        assert!(way(&v).0 > 20 && way(&v).1 > 20, "{:?}", way(&v));
        // The other finger alone, and what it says of new places: no move.
        put(&mut p, [0x58, 5, 0x40, 0x48, 0, 0]);
        assert_eq!(way(&put(&mut p, seven_says(None, Some((3000, 1000)), false))), (0, 0));
        assert_eq!(way(&put(&mut p, IDLE)), (0, 0));
        let v: Vec<Packet> = (0..40).flat_map(|i| put(&mut p, seven_says(Some((1000, 500 + 16 * i)), Some((2000, 500 + 16 * i)), false))).collect();
        assert!(wheel(&v).1 > 3 && wheel(&v).0 == 0 && way(&v) == (0, 0), "{:?}", wheel(&v));
        put(&mut p, IDLE);
        for (n, b) in [(1, 1), (2, 2), (3, 4)] {
            let mut said = seven_says(Some((1000, 500)), (n > 1).then_some((2000, 1500)), false);
            if n == 3 {
                (said[4], said[5]) = (1, 0);
            }
            put(&mut p, said);
            let mut v = put(&mut p, IDLE);
            v.extend(rest(&mut p, 1_000_000));
            assert_eq!(buttons(&v), [b, 0], "{n} fingers");
        }
        // Pressed at the bottom, left and right.
        for (x, b) in [(500, 1), (3900, 2)] {
            put(&mut p, seven_says(Some((x, 100)), None, false));
            assert_eq!(buttons(&put(&mut p, seven_says(Some((x, 100)), None, true))), [b]);
            assert_eq!(buttons(&put(&mut p, seven_says(Some((x, 100)), None, false))), [0]);
            put(&mut p, IDLE);
        }
        let v = put(&mut p, [0x48, 1, 0x3D, 0x30, 0xBE, 0]);
        assert_eq!(v, [Packet { dx: 0x7D, dy: 8, left: true, ..Packet::default() }], "the stick");
        // jinxed was busy in the middle of a packet: that is no pause.
        let said = seven_says(Some((1000, 500)), None, false);
        for (i, b) in said.into_iter().enumerate() {
            p.feed(b, 1_900_000 + 500 * (i as u64 / 3), false);
        }
        assert_eq!(p.n_fingers(), 1);
        put(&mut p, IDLE);
        // Its power was gone for a moment.
        rest(&mut p, 1_940_000);
        assert_eq!((p.due(), p.restarted(u64::MAX)), (None, false));
        feed(&mut p, &[0xAA, 0], 1_950_000);
        assert_eq!(p.due(), Some(1_950_100));
        assert!(!p.restarted(1_950_099) && p.restarted(1_950_100));
        feed(&mut p, &IDLE, 1_950_050);
        assert!(!p.restarted(u64::MAX), "it was a finger");
        // One byte short, and found again after a pause.
        feed(&mut p, &IDLE[..5], 2_000_000);
        feed(&mut p, &seven_says(Some((1000, 500)), None, false), 2_000_200);
        assert_eq!(p.n_fingers(), 1);
    }

    #[test]
    fn any_bytes() {
        let mut pads: Vec<Pad> = [0x6222, 0x5212, 0x7301, 0x6321].map(pad).into();
        pads.push(Pad::new(Kind::Alps(Alps { seven: true, size: (24800, 17820), ..Alps::new(0x7331) })));
        for p in &mut pads {
            let Kind::Alps(a) = &p.kind else { panic!() };
            let mask = a.mask;
            garbage(p, |i, b| if i == 0 { b | mask } else { b & 0x7F });
        }
    }
}
