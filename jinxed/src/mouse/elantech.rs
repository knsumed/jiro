//! Elantech's PS/2 touchpads, hardware versions 1 to 4, in their absolute
//! mode: 4 bytes a packet (version 1) or 6. Versions 1 to 3 count the fingers
//! and tell the place of one; version 4 follows five of them, and may have a
//! pointing stick beside it. From OpenBSD's pms.c:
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

use super::gestures::{Contact, MAX};
use super::pad::{Frame, Said};
use super::port::Port;
use super::Packet;
use crate::device::Regs;

/// What versions 2 and 3 send while a finger is not surely there.
const DEBOUNCE: [[u8; 6]; 2] = [[0x84, 0xFF, 0xFF, 2, 0xFF, 0xFF], [0xC4, 0xFF, 0xFF, 2, 0xFF, 0xFF]];
/// Units a pad has at least, each way: fewer, and its answers are nonsense.
const SMALLEST: i32 = 100;

pub struct Elantech {
    pub version: u8,
    pub firmware: u32,
    pub max: (i32, i32),
    /// Version 1 with two buttons more, for up and down.
    rocker: bool,
    /// Version 4 with a stick; 3 and 4 with other fixed bits.
    stick: bool,
    crc: bool,
    bytes: [u8; 6],
    n: usize,
    /// Fingers, and how often their number changed.
    count: usize,
    touch: u32,
    /// Version 1: packets of a touch left out so far, and the rocker.
    first: u8,
    rocked: u8,
    /// Version 2: this packet is of two fingers.
    two: bool,
    /// Version 3: where the finger was.
    old: (i32, i32),
    /// Version 4: where each is.
    fingers: [Option<(i32, i32)>; MAX],
}

/// What is on the port, if it is one of Elantech's: None inside if it does
/// not do as told, and needs a reset.
pub fn find<R: Regs>(p: &Port<R>) -> Option<Option<Elantech>> {
    let knocked = [0xF5, 0xE6, 0xE6, 0xE6].into_iter().all(|b| p.say(b));
    let magic = if knocked { p.status3()? } else { return None };
    matches!(magic, [0x3C, 3, 0xC8 | 0]).then(|| start(p))
}

/// Query `q`, asked as of a Synaptics.
fn ask<R: Regs>(p: &Port<R>, q: u8) -> Option<[u8; 3]> {
    if p.say(0xE6) { p.ask(q) } else { None }
}

fn start<R: Regs>(p: &Port<R>) -> Option<Elantech> {
    let [a, b, c] = ask(p, 1)?;
    let firmware = u32::from_be_bytes([0, a, b, c]);
    let version = match (firmware, firmware >> 16 & 0xF) {
        (..0x2_0030 | 0x2_0600, _) => 1,
        (_, 2 | 4) => 2,
        (_, 5) => 3,
        (_, 6..) => 4,
        _ => return None,
    };
    // What it can do; version 4 is asked later, version 3 is not.
    let caps = if version < 3 { ask(p, 2)? } else { [0; 3] };
    // The bytes of version 1 go as those of a query.
    let v1 = |b: &[u8]| b.iter().all(|&b| p.say(0xE6) && p.say_pad(b));
    let new = |b: &[u8]| b.iter().all(|&b| p.say(0xF8) && p.say(b));
    let tried = match version {
        1 => v1(&[0x11, 0x10, 0x16]) && p.say(0xE6) && v1(&[0x11, 0x11, 0x8F]) && p.say(0xE6),
        2 => {
            let mode = if firmware == 0x2_0030 { 0x54 } else { 0xC4 };
            new(&[0x11, 0x10, mode]) && p.say(0xE6) && new(&[0x11, 0x11, 0x88]) && p.say(0xE6)
        }
        3 => new(&[0, 0x10, 0x0B]) && p.say(0xE6),
        _ => new(&[0, 7, 0, 1]) && p.say(0xE6),
    };
    if !tried {
        return None;
    }
    if version < 4 {
        // Register 0x10 can be read again once it is ready.
        let read = || match version {
            1 => v1(&[0x10, 0x10]),
            2 => new(&[0x10, 0x10]),
            _ => new(&[0, 0x10]),
        };
        let mut mode = None;
        for _ in 0..5 {
            if !read() {
                return None;
            }
            mode = p.status3();
            if mode.is_some() {
                break;
            }
            p.0.delay(2000);
        }
        let mode = mode?;
        if version == 1 && mode[0] & 4 == 0 {
            return None;
        }
    }
    let caps = if version == 4 { ask(p, 2)? } else { caps };
    let edge = |[a, b, c]: [u8; 3]| ((a as i32 & 0xF) << 8 | b as i32, (a as i32 & 0xF0) << 4 | c as i32);
    let max = match (version, firmware) {
        (1, _) => (576, 384),
        (2, 0x2_0800 | 0x2_0B00 | 0x2_0030) => (1152, 768),
        (2, _) => {
            let id = ask(p, 0)?;
            let less = if firmware > 0x2_0800 && firmware < 0x2_0900 { 1 } else { 2 };
            let traces = (caps[1] as i32 - less, caps[2] as i32 - less);
            if firmware >> 16 == 0x14 && id[1] & 0x10 != 0 {
                let each = ask(p, 3)?;
                (traces.0 * each[1] as i32 / 2, traces.1 * each[2] as i32 / 2)
            } else {
                match firmware {
                    0x4_0216 => (819, 405),
                    0x4_0219 | 0x4_0215 => (900, 500),
                    _ => (traces.0 * 64, traces.1 * 64),
                }
            }
        }
        _ => edge(ask(p, 0)?),
    };
    if max.0 < SMALLEST || max.1 < SMALLEST || version == 4 && (caps[1] < 2 || caps[1] as i32 > max.0) {
        return None;
    }
    Some(Elantech {
        // (Later firmwares count the fingers in the same bits.)
        rocker: firmware < 0x2_0000 && caps[0] & 4 != 0,
        stick: version == 4 && caps[0] & 0x80 != 0,
        crc: version >= 3 && firmware & 0x4000 != 0,
        ..Elantech::new(version, firmware, max)
    })
}

impl Elantech {
    const fn new(version: u8, firmware: u32, max: (i32, i32)) -> Elantech {
        Elantech {
            version,
            firmware,
            max,
            rocker: false,
            stick: false,
            crc: false,
            bytes: [0; 6],
            n: 0,
            count: 0,
            touch: 0,
            first: 0,
            rocked: 0,
            two: false,
            old: (0, 0),
            fingers: [None; MAX],
        }
    }

    /// In hundredths of a mm.
    /// shortcut: how wide such pads usually are, taken without one at hand
    /// (OpenBSD does not ask them either); its units are taken as square.
    pub fn size(&self) -> (i32, i32) {
        let wide = [6500, 6500, 8000, 10000][self.version.clamp(1, 4) as usize - 1];
        (wide, (wide * self.max.1 / self.max.0.max(1)).clamp(1000, wide))
    }

    /// One byte; `paused`: it is the first after a while.
    pub fn feed(&mut self, b: u8, paused: bool) -> Said {
        if paused {
            self.n = 0;
        }
        self.bytes[self.n] = b;
        let fits = match self.version {
            1 => self.fits_1(b),
            2 => self.fits_2(b),
            3 => self.fits_3(b),
            _ => self.fits_4(b),
        };
        if !fits {
            self.n = 0;
            return Said::Nothing;
        }
        self.n += 1;
        if self.n < if self.version == 1 { 4 } else { 6 } {
            return Said::Nothing;
        }
        self.n = 0;
        match self.version {
            1 => self.packet_1(),
            4 => self.packet_4(),
            _ if DEBOUNCE.contains(&self.bytes) => Said::Nothing,
            2 => self.packet_2(),
            _ => self.packet_3(),
        }
    }

    /// Each byte after the first has a bit in that one, for its parity.
    fn fits_1(&self, b: u8) -> bool {
        let bit = match (self.n, self.firmware < 0x2_0000) {
            (0, _) => return true,
            (1, true) | (2, false) => 5,
            (1, false) | (2, true) => 4,
            _ => 2,
        };
        // One firmware has them the other way round until it slept once.
        self.firmware == 0x2_0022 || (b.count_ones() % 2 == 0) == (self.bytes[0] & 1 << bit != 0)
    }

    fn fits_2(&mut self, b: u8) -> bool {
        if self.firmware >= 0x2_0800 {
            return match self.n {
                0 => b & 0x0C == 4,
                3 => b & 0x0F == 2,
                _ => true,
            };
        }
        if self.n == 0 {
            self.two = b & 0xC0 == 0x80;
        }
        match (self.n, self.two) {
            (0, true) => b & 0x0C == 0x0C,
            (0, false) => b & 0x3C == 0x3C,
            (1 | 4, false) => b & 0xF0 == 0,
            (3, true) => b & 0x0E == 8,
            (3, false) => b & 0x3E == 0x38,
            _ => true,
        }
    }

    fn fits_3(&self, b: u8) -> bool {
        match (self.n, self.crc) {
            (0, false) => b & 4 != 0,
            (3, true) => b & 8 != 0,
            (3, false) => b & 0xCF == 2 || b & 0xCE == 0x0C,
            _ => true,
        }
    }

    /// Whether the packet whose fourth byte is `b` is the stick's.
    fn of_stick(&self, b: u8) -> bool {
        self.stick && b & 0xF == 6
    }

    fn fits_4(&self, b: u8) -> bool {
        let p = &self.bytes;
        match self.n {
            0 => b & 8 == 0,
            3 if self.of_stick(b) => p[0] & 0xC8 == 0 && p[1] == (b & 0x10) << 3 && p[2] == (b & 0x20) << 2 && b ^ p[0] & 0x30 == 0x36,
            3 if b & 3 == 3 => false,
            3 if self.crc => b & 8 == 0,
            3 => b & 0x1C == 0x10,
            _ => true,
        }
    }

    /// `n` fingers, one of them at (x, y) from the bottom left.
    fn frame(&mut self, n: usize, x: i32, y: i32) -> Frame {
        if n != self.count {
            (self.count, self.touch) = (n, self.touch.wrapping_add(1));
        }
        Frame::same(n, self.touch, x, self.max.1 - y, (self.bytes[0] & 3) << 1)
    }

    fn packet_1(&mut self) -> Said {
        let [a, b, x, y, ..] = self.bytes;
        let n = if self.firmware < 0x2_0000 { (b >> 7) + (b >> 4 & 3) } else { a >> 6 };
        // Two firmwares place the finger wrongly in the first two packets.
        if matches!(self.firmware, 0x2_0022 | 0x2_0600) {
            if n != 1 {
                self.first = 0;
            } else if self.first < 2 {
                self.first += 1;
                return Said::Nothing;
            }
        }
        let mut f = self.frame(n as usize, (b as i32 & 0x0C) << 6 | x as i32, (b as i32 & 3) << 8 | y as i32);
        if self.rocker {
            // Up and down: a click of a wheel when pressed.
            let news = a & 0xC0 & !self.rocked;
            self.rocked = a & 0xC0;
            f.dz = (news >> 7) as i8 - (news >> 6 & 1) as i8;
        }
        Said::Fingers(f)
    }

    fn packet_2(&mut self) -> Said {
        let [a, b, c, _, d, e] = self.bytes.map(|b| b as i32);
        let n = a >> 6;
        let (x, y) = if n == 2 { (((a & 0x10) << 4 | b) << 2, ((a & 0x20) << 3 | c) << 2) } else { ((b & 0xF) << 8 | c, (d & 0xF) << 8 | e) };
        Said::Fingers(self.frame(n as usize, x, y))
    }

    fn packet_3(&mut self) -> Said {
        let [a, b, c, kind, d, e] = self.bytes.map(|b| b as i32);
        let n = a >> 6;
        // Two fingers are two packets: the first has the place.
        let head = if self.crc { kind & 9 == 8 } else { a & 0x0C == 4 || kind & 0xCF == 2 };
        if n == 2 && !head {
            return Said::Nothing;
        }
        let (x, y) = ((b & 0xF) << 8 | c, (d & 0xF) << 8 | e);
        // At the very edge is where it says a finger is that it lost.
        if n != 0 && x != 0 && y != 0 && x != self.max.0 && y != self.max.1 {
            self.old = (x, y);
        } else if n != 0 && n as usize != self.count {
            // Its buttons count all the same.
            return Said::Fingers(self.frame(self.count, self.old.0, self.old.1));
        }
        Said::Fingers(self.frame(n as usize, self.old.0, self.old.1))
    }

    fn packet_4(&mut self) -> Said {
        let p = self.bytes;
        if self.of_stick(p[3]) {
            // Past 127 either way it is nonsense, and the sign is there twice.
            if p[4] == 0x80 || p[5] == 0x80 || p[1] >> 7 == p[4] >> 7 || p[2] >> 7 == p[5] >> 7 {
                return Said::Nothing;
            }
            let mut s = Packet { dx: p[4] as i8 as i16, dy: -(p[5] as i8 as i16), ..Packet::default() };
            s.set_buttons(p[0] & 7);
            return Said::Stick(s);
        }
        let which = |b: u8| (b as usize >> 5).checked_sub(1).filter(|&i| i < MAX);
        match p[3] & 3 {
            // Which fingers are there.
            0 => {
                for (i, f) in self.fingers.iter_mut().enumerate() {
                    f.take_if(|_| p[1] & 1 << i == 0);
                }
            }
            // Where one is.
            1 => {
                if let Some(i) = which(p[3]) {
                    let (x, y) = ((p[1] as i32 & 0xF) << 8 | p[2] as i32, (p[4] as i32 & 0xF) << 8 | p[5] as i32);
                    self.fingers[i] = Some((x.min(self.max.0), y.min(self.max.1)));
                }
            }
            // How far two of them went.
            2 => {
                let weight = if p[0] & 0x10 != 0 { 5 } else { 1 };
                for m in p.chunks(3) {
                    if let Some((x, y)) = which(m[0]).and_then(|i| self.fingers[i].as_mut()) {
                        *x = (*x + weight * m[1] as i8 as i32).clamp(0, self.max.0);
                        *y = (*y + weight * m[2] as i8 as i32).clamp(0, self.max.1);
                    }
                }
            }
            _ => return Said::Nothing,
        }
        // A pad that is one button, or one with buttons beside it.
        let clickpad = self.firmware & 0x1000 != 0;
        let buttons = if clickpad { (p[0] & 3 != 0) as u8 } else { (p[0] & 3) << 1 };
        let mut f = Frame { buttons, ..Frame::default() };
        for (i, at) in self.fingers.iter().enumerate() {
            if let Some((x, y)) = *at {
                f.fingers[f.n] = Contact { id: i as u32, x, y: self.max.1 - y, palm: false };
                f.n += 1;
            }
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

    /// A pad's own program: what it was told, two bits or a byte at a time.
    struct Firmware {
        firmware: u32,
        caps: [u8; 3],
        id: [u8; 3],
        /// It is a plain mouse until a byte is one of its commands.
        last: u8,
        bits: (u8, u8),
        said: Vec<u8>,
        ones: u32,
        regs: [u8; 256],
        /// Bytes it takes before it refuses all, or says nothing, until a
        /// reset.
        left: usize,
        silent: bool,
    }

    impl Model for Firmware {
        fn byte(&mut self, b: u8) -> Vec<u8> {
            if b == 0xFF && !self.silent {
                (self.said, self.left, self.firmware) = (vec![], usize::MAX, 0);
                return vec![0xFA, 0xAA, 0];
            }
            self.left = self.left.saturating_sub(1);
            if self.left == 0 {
                return if self.silent { vec![] } else { vec![0xFC] };
            }
            let last = std::mem::replace(&mut self.last, 0);
            let mut answer = vec![0xFA];
            let ones = std::mem::replace(&mut self.ones, 0);
            if last != 0xE8 && b != 0xE8 {
                self.bits = (0, 0);
            }
            match (last, b) {
                (0xF3, _) => {}
                (0xF8, b) => self.said.push(b),
                (0xE8, two) => {
                    self.bits = (self.bits.0 + 1, self.bits.1 << 2 | two);
                    if self.bits.0 == 4 {
                        self.said.push(self.bits.1);
                        self.bits = (0, 0);
                    }
                }
                (_, 0xE8 | 0xF3 | 0xF8) => {
                    assert!(b != 0xF8 || self.firmware >= 0x2_0030, "its first ones do not know that");
                    self.last = b;
                }
                (_, 0xE6) => {
                    self.ones = ones + 1;
                    match self.said[..] {
                        [0x11 | 0, at, v] | [0, at, 0, v] => {
                            self.regs[at as usize] = v;
                            self.said.clear();
                        }
                        _ => {}
                    }
                }
                (_, 0xE9) => {
                    let f = self.firmware.to_be_bytes();
                    answer.extend(match (ones, &self.said[..]) {
                        _ if self.firmware == 0 => [0, 0, 100],
                        (3.., _) => [0x3C, 3, 0xC8],
                        (_, [0]) => self.id,
                        (_, [1]) => [f[1], f[2], f[3]],
                        (_, [2]) => self.caps,
                        (_, [3]) => [0, 8, 8],
                        (_, [0x10 | 0, at]) => [self.regs[*at as usize], 0, 0],
                        _ => [0, 0, 100],
                    });
                    self.said.clear();
                }
                (_, 0xF2) => answer.push(0),
                (_, 0xF5 | 0xF6) => self.said.clear(),
                _ => {}
            }
            answer
        }
    }

    fn firmware(firmware: u32, caps: [u8; 3], id: [u8; 3]) -> Firmware {
        Firmware { firmware, caps, id, last: 0, bits: (0, 0), said: vec![], ones: 0, regs: [0; 256], left: usize::MAX, silent: false }
    }

    fn found(f: Firmware) -> Elantech {
        match with(Box::new(f)).0 {
            Pointer::Pad(p) => match p.kind {
                Kind::Elantech(e) => e,
                _ => panic!("ALPS"),
            },
            other => panic!("{other}"),
        }
    }

    fn pad(version: u8, firmware: u32, max: (i32, i32)) -> Pad {
        Pad::new(Kind::Elantech(Elantech::new(version, firmware, max)))
    }

    const V4: (u32, [u8; 3], [u8; 3]) = (0x38_1F00, [0x90, 20, 10], [0x7B, 0x80, 0x10]);

    #[test]
    fn each_version_is_found() {
        let id = [0x54, 0x60, 0x10];
        for (fw, caps, version, max) in [
            (0x1_0C00, [4, 0, 0], 1, (576, 384)),
            (0x2_0022, [0, 0, 0], 1, (576, 384)),
            (0x2_0600, [4, 0, 0], 1, (576, 384)),
            (0x2_0030, [0, 0, 0], 2, (1152, 768)),
            (0x2_0B00, [0, 0, 0], 2, (1152, 768)),
            (0x2_0801, [0, 25, 15], 2, (24 * 64, 14 * 64)),
            (0x4_0216, [0, 25, 15], 2, (819, 405)),
            (0x14_0A00, [0, 40, 30], 2, (38 * 64, 28 * 64)),
            (0x15_0F00, [0, 0, 0], 3, (0x460, 0x510)),
            (0x15_4F00, [0, 0, 0], 3, (0x460, 0x510)),
            (0x36_1F00, [0x90, 20, 10], 4, (0x460, 0x510)),
        ] {
            let e = found(firmware(fw, caps, id));
            assert_eq!((e.version, e.firmware, e.max), (version, fw, max), "{fw:x}");
            assert_eq!((e.rocker, e.stick, e.crc), (fw == 0x1_0C00, caps[0] == 0x90, fw & 0x4000 != 0), "{fw:x}");
        }
        // Traces that are a fixed number of units apart.
        assert_eq!(found(firmware(0x14_0A00, [0, 40, 30], [0, 0x10, 0])).max, (38 * 4, 28 * 4));
        let mut text = std::string::String::new();
        let p = with(Box::new(firmware(V4.0, V4.1, V4.2)));
        let _ = core::fmt::Write::write_fmt(&mut text, format_args!("{}", p.0));
        assert_eq!((text.as_str(), p.1, p.0.is_touchpad()), ("PS/2 touchpad (Elantech), version 4, firmware 381f00, 2944 by 1808", 0x47, true));
        assert!(p.2 < 50, "{} ms", p.2);
        // Again after a sleep, whether it lost what it was told or not.
        let kept = Shared::new(firmware(V4.0, V4.1, V4.2).into());
        for lost in [false, true, false] {
            if lost {
                *kept.borrow_mut() = firmware(V4.0, V4.1, V4.2);
            }
            assert!(with(Box::new(kept.clone())).0.is_touchpad());
            assert_eq!(kept.borrow().regs[7], 1, "it says where the fingers are");
        }
    }

    /// Whatever goes wrong at any byte: a mouse again, or, of one that no
    /// longer answers, nothing, and soon.
    #[test]
    fn one_that_does_not_do_as_told_is_a_mouse() {
        for fw in [0x1_0C00, 0x2_0030, 0x4_0A00, 0x15_0F00, V4.0] {
            let mut pads = 0;
            // (The last ones are `F6` and what turns the pad on.)
            for left in 30..160 {
                for silent in [false, true] {
                    let (p, config, ms) = with(Box::new(Firmware { left, silent, ..firmware(fw, V4.1, V4.2) }));
                    match p {
                        Pointer::Pad(_) => pads += 1,
                        Pointer::Mouse(..) => assert!(!silent, "{fw:x} {left}"),
                        Pointer::None => {}
                        Pointer::Touchpad(..) => panic!(),
                    }
                    assert!(config == 0x47 && ms < 1500, "{ms} ms");
                }
            }
            assert!(pads > 0);
        }
        // Of no version, or no size.
        for (fw, id) in [(0x3_0000, [0x7B, 0x80, 0x10]), (V4.0, [0; 3]), (V4.0, [0, 10, 200])] {
            assert_eq!(with(Box::new(firmware(fw, V4.1, id))).0.name(), "PS/2", "{fw:x}");
        }
    }

    /// `n` fingers at (x, y), the buttons `b`.
    fn v1(n: u8, x: u16, y: u16, b: u8, old: bool) -> [u8; 4] {
        let odd = |v: u8| (v.count_ones() + 1) as u8 & 1;
        let mut p = [b | 8, (x >> 6 & 0x0C) as u8 | (y >> 8) as u8, x as u8, y as u8];
        if old { p[1] |= n << 4 } else { p[0] |= n << 6 }
        let (first, second) = if old { (5, 4) } else { (4, 5) };
        p[0] |= odd(p[1]) << first | odd(p[2]) << second | odd(p[3]) << 2;
        p
    }

    fn v2(n: u8, x: u16, y: u16, b: u8, pressure: bool) -> [u8; 6] {
        let (head, third) = if pressure { (4, 2) } else if n == 2 { (0x0C, 8) } else { (0x3C, 0x38) };
        if n == 2 {
            let (x, y) = (x >> 2, y >> 2);
            return [0x80 | head | b | (x >> 4 & 0x10) as u8 | (y >> 3 & 0x20) as u8, x as u8, y as u8, third, 0, 0];
        }
        let z = if pressure { 0x30 } else { 0 };
        [n << 6 | head | b, z | (x >> 8) as u8, x as u8, third, z | (y >> 8) as u8, y as u8]
    }

    fn v3(n: u8, x: u16, y: u16, b: u8, crc: bool) -> [u8; 6] {
        [n << 6 | 4 | b, 0x30 | (x >> 8) as u8, x as u8, if crc { 8 } else { 2 }, 0x30 | (y >> 8) as u8, y as u8]
    }

    /// What all four versions do: one finger moves, two scroll, taps click,
    /// buttons press, and a lost byte is made up for.
    fn works(p: &mut Pad, say: impl Fn(u8, u16, u16, u8) -> Vec<u8>, wide: u16) {
        let mut now = 1000;
        let mut put = |p: &mut Pad, n: u8, x: u16, y: u16, b: u8| {
            now += 10;
            feed(p, &say(n, x, y, b), now)
        };
        let mid = wide / 4;
        for _ in 0..30 {
            // (It may leave the first ones of a touch out.)
            put(p, 1, mid, mid, 0);
        }
        let mut v = vec![];
        for i in 1..=20 {
            v.extend(put(p, 1, mid + i * 4, mid + i * 4, 0));
        }
        let (x, y) = way(&v);
        assert!(x > 10 && (x + y).abs() <= 1, "right and up: {x} {y}");
        assert_eq!(way(&put(p, 0, 0, 0, 0)), (0, 0));
        // Two fingers up: with what is under them, down.
        put(p, 2, mid, mid, 0);
        let mut v = vec![];
        for i in 1..=30 {
            v.extend(put(p, 2, mid, mid + i * 4, 0));
        }
        assert!(wheel(&v).1 > 0 && wheel(&v).0 == 0 && way(&v) == (0, 0), "{:?}", wheel(&v));
        put(p, 0, 0, 0, 0);
        // Taps: of one finger the button stays down for a while.
        for (n, b) in [(1, 1), (2, 2), (3, 4)] {
            for _ in 0..4 {
                put(p, n, mid, mid, 0);
            }
            let mut v = put(p, 0, 0, 0, 0);
            assert_eq!(buttons(&v)[0], b, "{n} fingers");
            let at = p.due();
            assert_eq!(at.is_some(), n == 1);
            v.extend(rest(p, at.unwrap_or(0)));
            assert_eq!(buttons(&v), [b, 0], "{n} fingers");
        }
        assert_eq!(buttons(&put(p, 0, 0, 0, 1)), [1]);
        assert_eq!(buttons(&put(p, 0, 0, 0, 2)), [2]);
        assert_eq!(buttons(&put(p, 0, 0, 0, 0)), [0]);
        // Two bytes lost: found again, after a pause at the latest.
        let cut = say(1, mid, mid, 0);
        feed(p, &cut[..cut.len() - 2], 5000);
        for i in 0..30 {
            feed(p, &say(1, mid, mid, 0), 5200 + i * 10);
        }
        let v: Vec<Packet> = (1..=10).flat_map(|i| feed(p, &say(1, mid + i as u16 * 6, mid, 0), 5500 + i * 10)).collect();
        assert!(way(&v).0 > 5 && way(&v).1 == 0);
    }

    #[test]
    fn versions_one_to_three() {
        for (fw, old) in [(0x1_0C00, true), (0x2_0022, false), (0x2_0600, false)] {
            works(&mut pad(1, fw, (576, 384)), |n, x, y, b| v1(n, x, y, b, old).to_vec(), 576);
        }
        for (fw, pressure) in [(0x2_0030, false), (0x2_0800, true)] {
            works(&mut pad(2, fw, (1152, 768)), |n, x, y, b| v2(n, x, y, b, pressure).to_vec(), 1152);
        }
        for crc in [false, true] {
            let mut p = pad(3, 0x15_0F00, (1120, 720));
            let Kind::Elantech(e) = &mut p.kind else { unreachable!() };
            e.crc = crc;
            let tail = |x: u16| [0x80 | 0x0C, (x >> 8) as u8, x as u8, if crc { 9 } else { 0x0C }, 1, 1];
            // The tail of two fingers' has the other one's place.
            let say = |n, x, y, b| if n == 2 { [v3(n, x, y, b, crc), tail(x + 300)].concat() } else { v3(n, x, y, b, crc).to_vec() };
            works(&mut p, say, 1120);
            assert_eq!(feed(&mut p, &DEBOUNCE[1], 9000), []);
            // Garbage at the edge moves nothing.
            feed(&mut p, &v3(1, 500, 500, 0, crc), 9010);
            assert_eq!(way(&feed(&mut p, &v3(1, 0, 500, 0, crc), 9020)), (0, 0));
            // Landed there, and a second one: the buttons work.
            feed(&mut p, &v3(0, 0, 0, 0, crc), 9030);
            assert_eq!(buttons(&feed(&mut p, &v3(1, 500, 0, 1, crc), 9040)), [1]);
            assert_eq!(p.n_fingers(), 0);
            feed(&mut p, &v3(1, 500, 500, 1, crc), 9050);
            assert_eq!(buttons(&feed(&mut p, &v3(2, 500, 720, 0, crc), 9060)), [0]);
        }
    }

    #[test]
    fn the_rocker_of_version_one() {
        let mut p = pad(1, 0x1_0C00, (576, 384));
        let Kind::Elantech(e) = &mut p.kind else { unreachable!() };
        e.rocker = true;
        let v: Vec<Packet> = [0x80, 0x80, 0, 0x40, 0].into_iter().flat_map(|r| feed(&mut p, &v1(0, 0, 0, r, true), 10)).collect();
        assert_eq!(v.iter().map(|p| p.dz).collect::<Vec<_>>(), [1, -1]);
    }

    /// Version 4: which fingers are there; one's place; how two moved.
    fn status(mask: u8, b: u8) -> [u8; 6] {
        [b, mask, 0, 0x10, 0, 0]
    }

    fn head(i: u8, x: u16, y: u16, b: u8) -> [u8; 6] {
        [b, 0x30 | (x >> 8) as u8, x as u8, 0x11 | (i + 1) << 5, 0x30 | (y >> 8) as u8, y as u8]
    }

    fn motion(a: (u8, i8, i8), b: (u8, i8, i8), far: bool) -> [u8; 6] {
        [(a.0 + 1) << 5 | (far as u8) << 4, a.1 as u8, a.2 as u8, (b.0 + 1) << 5 | 0x12, b.1 as u8, b.2 as u8]
    }

    #[test]
    fn version_four() {
        let mut p = pad(4, V4.0, (2944, 1808));
        let mut now = 1000;
        let mut put = |p: &mut Pad, b: &[u8]| {
            now += 10;
            feed(p, b, now)
        };
        put(&mut p, &status(1, 0));
        assert_eq!(put(&mut p, &motion((0, 9, 9), (6, 0, 0), true)), [], "nobody knows where it is");
        put(&mut p, &head(0, 1000, 1000, 0));
        let v: Vec<Packet> = (0..20).flat_map(|_| put(&mut p, &motion((0, 5, -5), (6, 0, 0), true))).collect();
        let (x, y) = way(&v);
        assert!(x > 50 && y > 50 && (x - y).abs() < 3, "{x} {y}");
        put(&mut p, &status(3, 0));
        put(&mut p, &head(1, 1500, 1000, 0));
        let v: Vec<Packet> = (0..30).flat_map(|_| put(&mut p, &motion((0, 0, 20), (1, 0, 20), false))).collect();
        assert!(wheel(&v).1 > 3 && way(&v) == (0, 0));
        // It is one large button: with two fingers, the right one's.
        assert_eq!(buttons(&put(&mut p, &status(3, 1))).last(), Some(&2));
        assert_eq!(buttons(&put(&mut p, &status(0, 0))).last(), Some(&0));
        // Three up.
        put(&mut p, &status(7, 0));
        for i in 0..3 {
            put(&mut p, &head(i, 500 + 500 * i as u16, 200, 0));
        }
        let v: Vec<Packet> = (0..45).flat_map(|k| (0..3).map(move |i| head(i, 500 + 500 * i as u16, 200 + 20 * k, 0))).flat_map(|b| put(&mut p, &b)).collect();
        assert_eq!(v.iter().filter(|p| p.up).count(), 1);
        put(&mut p, &status(0, 0));
        // One with buttons beside it.
        let mut p = pad(4, 0x36_0F00, (2944, 1808));
        assert_eq!(buttons(&feed(&mut p, &status(0, 2), 10)), [2]);
        assert_eq!(buttons(&feed(&mut p, &status(0, 0), 20)), [0]);
    }

    #[test]
    fn the_stick_of_version_four() {
        let mut p = pad(4, V4.0, (2944, 1808));
        let stick = |dx: i16, dy: i16, b: u8| {
            let (x, y) = ((dx >= 0) as u8, (dy >= 0) as u8);
            let first = b | 0x30 & !(x << 4 | y << 5);
            [first, x << 7, y << 7, first & 0x30 ^ 0x36, dx as u8, dy as u8]
        };
        assert_eq!(feed(&mut p, &stick(3, 4, 0), 10), [], "it has none");
        let Kind::Elantech(e) = &mut p.kind else { unreachable!() };
        (e.stick, e.n) = (true, 0);
        for (dx, dy, b) in [(3, 4, 0), (-3, 100, 1), (120, -120, 2)] {
            let v = feed(&mut p, &stick(dx, dy, b), 20);
            assert_eq!((v.len(), v[0].dx, v[0].dy, v[0].buttons()), (1, dx, -dy, b));
        }
        // Its button and the pad's, both down.
        assert_eq!(buttons(&feed(&mut p, &status(0, 1), 30)), [3]);
        assert_eq!(buttons(&feed(&mut p, &stick(0, 0, 0), 40)), [1]);
        // With its middle button it turns the wheel.
        assert_eq!(wheel(&feed(&mut p, &stick(0, -100, 4), 50)).1, 1);
        assert_eq!(buttons(&feed(&mut p, &stick(0, 0, 0), 60)), [1], "no click: it turned");
        // Its sign is there twice.
        let mut bad = stick(5, 5, 0);
        bad[4] = 0x85;
        assert_eq!(feed(&mut p, &bad, 70), []);
    }

    #[test]
    fn any_bytes() {
        for (version, fw) in [(1, 0x1_0C00), (1, 0x2_0022), (2, 0x2_0030), (2, 0x2_0800), (3, 0x15_0F00), (3, 0x15_4F00), (4, V4.0), (4, 0x36_4F00)] {
            let mut p = pad(version, fw, if version == 4 { (100, 4095) } else { (32_385, 100) });
            let Kind::Elantech(e) = &mut p.kind else { unreachable!() };
            (e.rocker, e.stick, e.crc) = (true, true, fw & 0x4000 != 0);
            garbage(&mut p, |i, b| match (version, i) {
                (4, 0) => b & !8,
                (4, 3) => b & 0xE3 | 0x10,
                (2 | 3, 0) => b & 0xC3 | 4,
                (2 | 3, 3) => 2,
                _ => b,
            });
        }
    }
}
