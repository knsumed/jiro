//! Ensoniq's and Creative's AudioPCI: the ES1370 (QEMU's), and the ES1371
//! and ES1373 (VMware's, and the Sound Blaster PCI 128) with their kin. Sound
//! out and the microphone, 16-bit, left and right.
//!
//! The card plays a ring in memory by itself, and says where it is; it never
//! stops: what it played is made silent, so that a late jinxed is heard as
//! silence, not as an echo. The microphone fills a ring of its own, only
//! while a program listens.
//!
//! Written after OpenBSD's eap.c and eapreg.h, whose notice is:
//!
//! Copyright (c) 1998, 1999 The NetBSD Foundation, Inc.
//! All rights reserved.
//!
//! This code is derived from software contributed to The NetBSD Foundation
//! by Lennart Augustsson <augustss@netbsd.org> and Charles M. Hannum.
//!
//! Redistribution and use in source and binary forms, with or without
//! modification, are permitted provided that the following conditions
//! are met:
//! 1. Redistributions of source code must retain the above copyright
//! notice, this list of conditions and the following disclaimer.
//! 2. Redistributions in binary form must reproduce the above copyright
//! notice, this list of conditions and the following disclaimer in the
//! documentation and/or other materials provided with the distribution.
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

use crate::device::Regs;
use crate::mixer::OUT_RATE;
use crate::usb::audio::Resample;

#[cfg(test)]
mod tests;

/// Frames in each ring, and its bytes.
pub const LEN: usize = 16384;
pub const BYTES: u64 = LEN as u64 * 4;
/// Frames mixed at a time: 10 ms.
const BLOCK: usize = 480;
/// Frames kept ready beyond the one that plays, and those the card may have
/// read already.
const AHEAD: usize = 4 * BLOCK;
const GUARD: usize = 96;

const CONTROL: u64 = 0x00;
const CODEC_ON: u32 = 1 << 1;
const ADC_ON: u32 = 1 << 4;
const DAC2_ON: u32 = 1 << 5;
const SYNC_RESET: u32 = 1 << 14;
const STATUS: u64 = 0x04;
const CODEC_BUSY: u32 = 1 << 8;
const CT5880_RESET: u32 = 1 << 29;
const PAGE: u64 = 0x0C;
const DAC_PAGE: u32 = 0xC;
const ADC_PAGE: u32 = 0xD;
/// The ES1370's codec; the others' rate converter is there.
const OLD_CODEC: u64 = 0x10;
const SRC: u64 = 0x10;
const SRC_WRITE: u32 = 1 << 24;
const SRC_BUSY: u32 = 1 << 23;
const SRC_OFF: u32 = 1 << 22;
const SRC_CONTROL: u32 = 0xF << 19;
const SRC_STATE: u32 = 0x87 << 16;
const SRC_OK: u32 = 1 << 16;
const CODEC: u64 = 0x14;
const CODEC_WIP: u32 = 1 << 30;
const LEGACY: u64 = 0x18;
const SERIAL: u64 = 0x20;
/// 16 bits, two channels, two bytes a step, round and round: for the second
/// converter to sound, and for the microphone's. No interrupts.
const SHAPE: u32 = 0b11 << 2 | 0b11 << 4 | 2 << 19;
const DAC2_COUNT: u64 = 0x28;
const ADC_COUNT: u64 = 0x2C;
const DAC2_ADDR: u64 = 0x38;
const DAC2_SIZE: u64 = 0x3C;
const ADC_ADDR: u64 = 0x30;
const ADC_SIZE: u64 = 0x34;

/// How long the codec and the rate converter may take, in µs.
const WAIT_US: u32 = 5000;

/// The ES1370 counts from 1 411 200 Hz: 44 100 is a whole part of it, 48 000
/// is not.
const OLD_RATE: u32 = 44_100;
const OLD_DIVIDER: u32 = 1_411_200 / OLD_RATE - 2;

/// What the ES1370's codec (AK4531) is told: out of reset, its clock, the
/// master volume, the two converters and the microphone (+12 dB) not muted;
/// heard are the converters, recorded is the microphone.
const AK4531: [(u32, u32); 17] = [
    (0x16, 0b10), (0x16, 0b11), (0x17, 0),
    (0x00, 0), (0x01, 0), (0x02, 6), (0x03, 6), (0x04, 6), (0x05, 6), (0x0E, 0),
    (0x10, 0x60), (0x11, 0x0C),
    (0x12, 0), (0x13, 0), (0x14, 0x80), (0x15, 0x80),
    (0x19, 0),
];

/// What the others' (AC'97) is told: reset, both volumes at 0 dB, the
/// microphone, +12 dB.
const AC97: [(u32, u32); 5] = [(0x00, 0), (0x02, 0), (0x18, 0x0808), (0x1A, 0), (0x1C, 0x0808)];

/// The rate converter of the others, which cannot be left out: 48 000 to
/// 48 000 for all three streams.
const CONVERTER: [(u32, u32); 15] = [
    (0x78, 16 << 4), (0x79, 16 << 10), (0x7B, 0), (0x6C, 16 << 8), (0x6D, 16 << 8),
    (0x74, 16 << 4), (0x75, 16 << 10), (0x77, 0), (0x7C, 1 << 12), (0x7D, 1 << 12),
    (0x70, 16 << 4), (0x71, 16 << 10), (0x73, 0), (0x7E, 1 << 12), (0x7F, 1 << 12),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chip {
    Es1370,
    Es1371,
    /// Its codec has a reset of its own.
    Ct5880,
}

impl Chip {
    pub fn of(id: (u16, u16), revision: u8) -> Option<Chip> {
        match (id, revision) {
            ((0x1274, 0x5000), _) => Some(Chip::Es1370),
            ((0x1274, 0x5880), _) | ((0x1274, 0x1371), 7 | 8) => Some(Chip::Ct5880),
            ((0x1274, 0x1371) | (0x1102, 0x8938), _) => Some(Chip::Es1371),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        if self == Chip::Es1370 { "ES1370" } else { "ES1371" }
    }
}

/// A ring the card reads or fills, `LEN` frames, and where it is for the card.
#[derive(Clone, Copy)]
pub struct Ring {
    pub at: u32,
    pub frames: *mut [i16; 2],
}

impl Ring {
    fn put(&self, i: usize, x: [i16; 2]) {
        // SAFETY: `Card::new` was given `LEN` frames.
        unsafe { self.frames.add(i % LEN).write_volatile(x) }
    }

    fn get(&self, i: usize) -> [i16; 2] {
        // SAFETY: as above.
        unsafe { self.frames.add(i % LEN).read_volatile() }
    }
}

pub struct Card<R> {
    regs: R,
    pub chip: Chip,
    out: Ring,
    heard: Ring,
    down: Resample,
    up: Resample,
    /// The next frame to fill, and the first one played but not silent yet.
    next: usize,
    played: usize,
    /// The next frame to read of the microphone's; None: it is off.
    read: Option<usize>,
}

impl<R: Regs> Card<R> {
    /// Sets the card up, which plays silence until `tick`.
    ///
    /// # Safety
    /// Both rings are `LEN` frames of memory, zeroed, the card's from now on.
    pub unsafe fn new(regs: R, chip: Chip, out: Ring, heard: Ring) -> Option<Card<R>> {
        let rate = if chip == Chip::Es1370 { OLD_RATE } else { OUT_RATE as u32 };
        let c = Card {
            regs,
            chip,
            out,
            heard,
            down: Resample::new(OUT_RATE as u32, rate),
            up: Resample::new(rate, OUT_RATE as u32),
            next: GUARD,
            played: 0,
            read: None,
        };
        regs.w32(SERIAL, 0);
        regs.w32(CONTROL, 0);
        if chip == Chip::Es1370 {
            regs.w32(CONTROL, CODEC_ON | OLD_DIVIDER << 16);
            for (at, v) in AK4531 {
                if !regs.until(WAIT_US, || regs.r32(STATUS) & CODEC_BUSY == 0) {
                    return None;
                }
                regs.w32(OLD_CODEC, at << 8 | v);
            }
        } else {
            c.start_new()?;
        }
        regs.w32(SERIAL, SHAPE);
        regs.w32(DAC2_COUNT, BLOCK as u32 - 1);
        c.ring(DAC_PAGE, DAC2_ADDR, DAC2_SIZE, out);
        regs.w32(CONTROL, regs.r32(CONTROL) | DAC2_ON);
        Some(c)
    }

    /// The ES1371 and later: the codec, then the rate converter.
    fn start_new(&self) -> Option<()> {
        let r = self.regs;
        r.w32(LEGACY, 0);
        if self.chip == Chip::Ct5880 {
            r.w32(STATUS, CT5880_RESET);
            r.delay(20_000);
        }
        r.w32(CONTROL, SYNC_RESET);
        r.delay(20);
        r.w32(CONTROL, 0);
        r.w32(SRC, SRC_OFF);
        for (at, v) in (0..0x80).map(|at| (at, 0)).chain(CONVERTER) {
            let now = self.converter()? & SRC_CONTROL;
            r.w32(SRC, now | SRC_WRITE | at << 25 | v);
        }
        self.converter()?;
        r.w32(SRC, 0);
        for (at, v) in AC97 {
            self.codec(at, v)?;
            if at == 0 {
                r.delay(10_000);
            }
        }
        Some(())
    }

    /// The converter's register, once it is not busy.
    fn converter(&self) -> Option<u32> {
        let mut v = 0;
        self.regs.until(WAIT_US, || {
            v = self.regs.r32(SRC);
            v & SRC_BUSY == 0
        }).then_some(v)
    }

    /// Writes to the AC'97 codec: at the one moment of the converter's round
    /// when both can be written to.
    fn codec(&self, at: u32, v: u32) -> Option<()> {
        let r = self.regs;
        let until = |done: &dyn Fn() -> bool| r.until(WAIT_US, done).then_some(());
        until(&|| r.r32(CODEC) & CODEC_WIP == 0)?;
        let kept = self.converter()? & SRC_CONTROL;
        r.w32(SRC, kept | SRC_OK);
        // Not all are seen there in time; it is written all the same.
        let _ = until(&|| r.r32(SRC) & SRC_STATE == 0);
        let _ = until(&|| r.r32(SRC) & SRC_STATE == SRC_OK);
        r.w32(CODEC, at << 16 | v);
        self.converter()?;
        r.w32(SRC, kept);
        Some(())
    }

    fn ring(&self, page: u32, at: u64, size: u64, ring: Ring) {
        self.regs.w32(PAGE, page);
        self.regs.w32(at, ring.at);
        self.regs.w32(size, LEN as u32 - 1);
    }

    /// The frame the card is at.
    fn place(&self, page: u32, size: u64) -> usize {
        self.regs.w32(PAGE, page);
        (self.regs.r32(size) >> 16) as usize % LEN
    }

    /// Called on every timer tick: silence behind what plays, `mix` before.
    pub fn tick(&mut self, mut mix: impl FnMut(&mut [i16])) {
        let now = self.place(DAC_PAGE, DAC2_SIZE);
        while self.played != now {
            self.out.put(self.played, [0; 2]);
            self.played = (self.played + 1) % LEN;
        }
        let ahead = |next: usize| (next + LEN - now) % LEN;
        // Too late, the card has passed it.
        if !(GUARD..=AHEAD + 2 * BLOCK).contains(&ahead(self.next)) {
            self.next = (now + GUARD) % LEN;
        }
        while ahead(self.next) < AHEAD {
            let mut block = [0i16; 2 * BLOCK];
            mix(&mut block);
            for x in block.chunks_exact(2) {
                self.down.push([x[0], x[1]], |x| {
                    self.out.put(self.next, x);
                    self.next = (self.next + 1) % LEN;
                });
            }
        }
    }

    /// Every timer tick: `hear` gets what the microphone heard since the
    /// last one, if a program listens.
    pub fn record(&mut self, listen: bool, mut hear: impl FnMut(&[i16])) {
        let r = self.regs;
        let Some(mut read) = self.read.filter(|_| listen) else {
            if listen {
                r.w32(ADC_COUNT, BLOCK as u32 - 1);
                self.ring(ADC_PAGE, ADC_ADDR, ADC_SIZE, self.heard);
                r.w32(CONTROL, r.r32(CONTROL) | ADC_ON);
                self.read = Some(0);
            } else if self.read.take().is_some() {
                r.w32(CONTROL, r.r32(CONTROL) & !ADC_ON);
            }
            return;
        };
        let now = self.place(ADC_PAGE, ADC_SIZE);
        let mut block = [0i16; 2 * BLOCK];
        let mut n = 0;
        while read != now {
            self.up.push(self.heard.get(read), |x| {
                block[n..n + 2].copy_from_slice(&x);
                n += 2;
                if n == block.len() {
                    hear(&block);
                    n = 0;
                }
            });
            read = (read + 1) % LEN;
        }
        if n > 0 {
            hear(&block[..n]);
        }
        self.read = Some(read);
    }
}
