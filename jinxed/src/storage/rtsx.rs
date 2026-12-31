//! Realtek's SD card readers on PCI Express (RTS5209, 5227, 5229, 522A,
//! 5249, 525A and 5260, RTL8402, 8411 and 8411B), in most laptops: how one is started, how a card gets its
//! power and clock, and a command with its data. The registers that matter
//! are inside the chip, reached one at a time through a window or by a list
//! of accesses the chip runs by itself. After OpenBSD's rtsx.c, and
//! FreeBSD's (made from it), which has the voltages, pulls and drivers of each
//! chip:
//!
//! Copyright (c) 2006 Uwe Stuehler <uwe@openbsd.org>
//! Copyright (c) 2020 Henri Hennebert <hlh@restart.be>
//! Copyright (c) 2020 Gary Jennejohn <gj@freebsd.org>
//! Copyright (c) 2020 Jesper Schmitz Mouridsen <jsm@FreeBSD.org>
//! All rights reserved.
//! Copyright (c) 2012 Stefan Sperling <stsp@openbsd.org>
//!
//! Permission to use, copy, modify, and distribute this software for any
//! purpose with or without fee is hereby granted, provided that the above
//! copyright notice and this permission notice appear in all copies.
//!
//! THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
//! WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
//! MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
//! ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
//! WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
//! ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
//! OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
//!
//! FreeBSD's part: THIS SOFTWARE IS PROVIDED BY THE AUTHOR AND CONTRIBUTORS
//! ``AS IS'' AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED
//! TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR
//! PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE AUTHOR OR CONTRIBUTORS BE
//! LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR
//! CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
//! SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
//! INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN
//! CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
//! ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
//! POSSIBILITY OF SUCH DAMAGE.
//!
//! shortcut: 50 MHz at most, as `sdhci`; no saving of power on the link; how
//! strongly the PC's maker wants the lines driven (in the chip's PCI
//! registers) is not read. RTS5228 and 5261 need other steps, which neither
//! of the two has.

use super::sd::{good, Answer, Cmd, STOP};
use super::SECTOR;

/// Its registers in the PC's memory, and the memory it shares with the PC.
pub trait Bus {
    fn r32(&mut self, at: u8) -> u32;
    fn w32(&mut self, at: u8, v: u32);
    fn sleep(&mut self, us: u32);
    /// Entry `i` of the list of accesses (`LIST` at most).
    fn put(&mut self, i: usize, v: u32);
    /// Byte `i` of what the reads and checks of the list gave.
    fn got(&mut self, i: usize) -> u8;
    /// Where the chip finds the list.
    fn list(&self) -> u32;
}

pub const LIST: usize = 64;

/// The chips, a bit each, and those of revision C.
type Set = u16;
const R5209: Set = 1;
const R5227: Set = 2;
const R5229: Set = 4;
const R525A: Set = 8;
/// A 5229 of revision C.
const REV_C: Set = 16;
const R522A: Set = 32;
const R5249: Set = 64;
const R5260: Set = 128;
const R8402: Set = 256;
const R8411: Set = 512;
const R8411B: Set = 1024;
/// An 8411B in its small package, with fewer pins.
const SMALL: Set = 2048;
const ALL: Set = !0;
/// Those before the 5260 but the 5209: their power is switched alike.
const MIDDLE: Set = R5227 | R5229 | R525A | REV_C | R522A | R5249;
const OLD: Set = R5209 | MIDDLE;
/// Beside a network card, in one chip.
const RTL: Set = R8402 | R8411 | R8411B | SMALL;

/// The chip with PCI ids `id`, and the BAR its registers are in.
pub fn chip(id: (u16, u16)) -> Option<(Rtsx, u8)> {
    let (set, bar) = match id {
        (0x10EC, 0x5209) => (R5209, 0),
        (0x10EC, 0x5227) => (R5227, 0),
        (0x10EC, 0x522A) => (R522A, 0),
        (0x10EC, 0x5229) => (R5229, 0),
        (0x10EC, 0x5249) => (R5249, 0),
        (0x10EC, 0x525A) => (R525A, 1),
        (0x10EC, 0x5260) => (R5260, 0),
        (0x10EC, 0x5286) => (R8402, 0),
        (0x10EC, 0x5289) => (R8411, 0),
        (0x10EC, 0x5287) => (R8411B, 0),
        _ => return None,
    };
    Some((Rtsx(set), bar))
}

// The registers in the PC's memory.
const LIST_AT: u8 = 0x00;
const LIST_GO: u8 = 0x04;
const DATA_AT: u8 = 0x08;
const DATA_GO: u8 = 0x0C;
const WINDOW: u8 = 0x10;
const EVENTS: u8 = 0x14;
const EVENTS_ON: u8 = 0x18;

// Events: done, failed, a card came or went, there is one, write-protected.
const OK: u32 = 1 << 29;
const FAILED: u32 = 1 << 28;
const DONE: u32 = 0xF << 28;
const PLUGGED: u32 = 1 << 25;
const PROTECTED: u32 = 1 << 19;
const THERE: u32 = 1 << 16;

// Inside the chip.
const VERSION: u16 = 0xFE90;
const CLOCK: u16 = 0xFC02;
const CLOCK_DIV: u16 = 0xFC03;
const SSC_N: u16 = 0xFC0F;
const SSC_1: u16 = 0xFC11;
const SSC_2: u16 = 0xFC12;
const SOURCES: u16 = 0xFC2E;
const PACKAGE: u16 = 0xFD51;
const CARD_STOP: u16 = 0xFD54;
const DATA_FROM: u16 = 0xFD5B;
const CONFIG_1: u16 = 0xFDA0;
const CONFIG_2: u16 = 0xFDA1;
const SAMPLE: u16 = 0xFDA7;
const PUSH: u16 = 0xFDA8;
const CMD_0: u16 = 0xFDA9;
const BYTES: u16 = 0xFDAF;
const BLOCKS: u16 = 0xFDB1;
const TRANSFER: u16 = 0xFDB3;
const EVENTS_0: u16 = 0xFE21;
const DMA_LEN: u16 = 0xFE28;
const DMA: u16 = 0xFE2C;
const RING: u16 = 0xFE34;
const PHY: u16 = 0xFE3C;
const DMA_5260: u16 = 0xFEBF;
const LONG_ANSWER: u16 = 0xFA00;

/// A register of the chips in the set: the bits changed, and to what.
type Step = (Set, u16, u8, u8);

/// Before `PHYS`: events are cleared by writing; its clock is on.
const FIRST: &[Step] = &[(ALL, 0xFE72, 2, 0), (ALL, 0xFC00, 1, 0)];

/// A register of the chip's analog half: the bits kept, and the others.
type Phy = (Set, u8, u16, u16);
/// The link to the PC.
const PHYS: &[Phy] = &[(R5209, 0x00, 0, 0xB966), (MIDDLE, 0x00, 0, 0xBA42)];
/// The card's lines at 3.3 V: a system before this one may have left them at
/// 1.8 V, for a fast card.
const VOLTS: &[Phy] = &[(R5209 | R5227 | R5229, 0x08, 0, 0x4FE4), (R522A, 0x08, 0, 0x57E4), (R5249, 0x08, 0xFC3F, 0x03C0)];
/// The same, and how strongly they are driven: what FreeBSD takes when the
/// PC's maker says nothing. (OpenBSD writes 0xFE5E, another register.)
#[rustfmt::skip]
const LINES: &[Step] = &[
    (R525A, 0xFF71, 7, 7), (R525A, 0xFDA6, 0x80, 0),
    (R5260, 0xFF71, 4, 4), (R5260, 0xFF70, 0x70, 0x70), (R5260, 0xFDA6, 0x80, 0),
    (R5260, 0xFD5A, 0xFF, 0x33), (R5260, 0xFD5E, 0xFF, 0x33), (R5260, 0xFD5F, 0xFF, 0x33),
    (R5209 | R5229 | RTL, 0xFD5E, 7, 1),
    (R8402, 0xFC1E, 0xE4, 0xE4), (R8411 | R8411B | SMALL, 0xFC1E, 0x74, 0x74),
    (R5227 | R522A | R5249 | R525A, 0xFD5A, 0xFF, 0x96), (R5227 | R522A | R5249 | R525A, 0xFD5E, 0xFF, 0x96), (R5227 | R522A | R5249 | R525A, 0xFD5F, 0xFF, 0x96),
];

#[rustfmt::skip]
const START: &[Step] = &[
    // Sampled late enough; no sleep; no clock to the card; no "delink".
    (ALL, CLOCK_DIV, 0x07, 0x07), (ALL, 0xFE60, 3, 0), (ALL, 0xFD69, 0x1E, 0), (ALL, 0xFE5B, 0x0E, 0),
    // Its clock, spread by 4 MHz, and what is around it.
    (ALL, SSC_1, 0xFF, 0x50), (ALL, SSC_2, 0xFF, 0x12), (ALL, 0xFE5B, 0x10, 0x10), (ALL, EVENTS_0, 0x20, 0x20),
    (ALL, 0xFE5C, 0xFF, 0x80), (ALL, 0xFC14, 1, 0), (OLD, 0xFE49, 8, 8),
    // The lamp, and the chip's 3.3 V from the right place.
    (R5209, 0xFD58, 0xFF, 3), (R5209, 0xFD57, 0xFF, 3),
    (MIDDLE, 0xFC1F, 2, 2), (MIDDLE, 0xFE78, 3, 0), (MIDDLE, 0xFE78, 1, 1), (MIDDLE, 0xFC1E, 2, 2),
    // No watch over the current; how strongly the chip drives its pins.
    (R5260 | RTL, 0xFC00, 2, 2), (R5260, 0xFD53, 0xFF, 0x41), (RTL, 0xFD53, 0xFF, 0x54),
    // Its clocks, 3.3 V from its own regulator, and its half of the link to
    // the PC kept awake.
    (R5260, 0xFE58, 1, 1), (R5260, SSC_N, 0xFF, 0x5D), (R5260, 0xFF7F, 0xFF, 0x8A), (R5260, 0xFF72, 0x70, 0x70),
    (R5260, 0xFE55, 0x20, 0x20), (R5260, 0xFE8D, 1, 0), (R5260, 0xFE8F, 0xFF, 0), (R5260, 0xFE76, 0xFF, 0xFF),
    (R5260, 0xFE75, 1, 1), (R5260, 0xFE97, 0x10, 0x10), (R5260, RING, 0x20, 0), (R5260, 0xFF03, 0xB0, 0x80),
    (R5260, 0xFE4C, 3, 0), (R5260, 0xFF73, 0x84, 0), (R5260, 0xFF7E, 0x10, 0),
    // Whether there is a card is looked at.
    (SMALL, 0xFD62, 0xFF, 0xF5), (RTL, 0xFD5E, 0xFF, 1), (RTL, 0xFD73, 0x47, 0), (R8411B | SMALL, 0xFE59, 6, 0),
];

#[rustfmt::skip]
const POWER_OFF: &[Step] = &[
    (ALL, 0xFD69, 0x1E, 0), (ALL, 0xFDA5, 0x40, 0x40), (ALL, 0xFD55, 0x0E, 0),
    (R5209, 0xFE75, 6, 6), (MIDDLE, 0xFE75, 6, 0), (OLD, 0xFD50, 3, 3), (OLD, 0xFD50, 0x10, 0),
    (R5260, 0xFF73, 8, 0), (R5260, 0xFF71, 8, 0),
    (RTL, 0xFD50, 0x0F, 0x0F), (RTL, 0xFC1E, 3, 2),
    // Its pins are let go.
    (OLD, 0xFD60, 0xFF, 0x55), (ALL, 0xFD61, 0xFF, 0x55), (OLD | R5260, 0xFD62, 0xFF, 0xD5), (REV_C, 0xFD62, 0xFF, 0xE5),
    (R5249 | R525A | R5260, 0xFD60, 0xFF, 0x66), (R5249 | R525A | R5260, 0xFD63, 0xFF, 0x55),
    (R8402 | R8411, 0xFD60, 0xFF, 0x65), (R8402 | R8411, 0xFD62, 0xFF, 0x95), (R8402 | R8411, 0xFD63, 0xFF, 0x09),
    (R8402 | R8411, 0xFD64, 0xFF, 0x05), (R8402 | R8411, 0xFD65, 0xFF, 0x04),
    (R8411B, 0xFD60, 0xFF, 0x65), (R8411B, 0xFD62, 0xFF, 0xD5), (R8411B, 0xFD63, 0xFF, 0x59), (R8411B, 0xFD64, 0xFF, 0x55),
    (SMALL, 0xFD62, 0xFF, 0xF5), (R8411B | SMALL, 0xFD65, 0xFF, 0x15),
];

/// In two steps with a pause between: all at once is too much.
#[rustfmt::skip]
const POWER_SOME: &[Step] = &[
    // An SD card, its clock, its pins.
    (R525A, 0xFF73, 7, 7), (ALL, 0xFD5C, 0xFF, 0x02), (ALL, 0xFD52, 0xFF, 0x04), (ALL, 0xFD69, 0x04, 0x04),
    (OLD, 0xFD60, 0xFF, 0xAA), (ALL, 0xFD61, 0xFF, 0xAA), (OLD | R5260, 0xFD62, 0xFF, 0xE9), (REV_C, 0xFD62, 0xFF, 0xD9),
    (R5249 | R525A | R5260, 0xFD60, 0xFF, 0x66), (R5249 | R525A | R5260, 0xFD63, 0xFF, 0xAA),
    (R8402 | R8411, 0xFD60, 0xFF, 0xAA), (R8402 | R8411, 0xFD62, 0xFF, 0xA9), (R8402 | R8411, 0xFD63, 0xFF, 0x09),
    (R8402 | R8411, 0xFD64, 0xFF, 0x09), (R8402 | R8411, 0xFD65, 0xFF, 0x04),
    (R8411B, 0xFD60, 0xFF, 0xAA), (R8411B, 0xFD62, 0xFF, 0xD9), (R8411B, 0xFD63, 0xFF, 0x59), (R8411B, 0xFD64, 0xFF, 0x55),
    (R8411B, 0xFD65, 0xFF, 0x15), (SMALL, 0xFD62, 0xFF, 0xF9), (SMALL, 0xFD65, 0xFF, 0x19),
    // Both bits: 3 and 6 are "off", and 1 bit set alone leaves them so.
    (OLD, 0xFD50, 3, 1), (R5209, 0xFE75, 6, 4), (MIDDLE, 0xFE75, 6, 2),
    // The 5260 has one step, and time to get there.
    (R5260, 0xFF72, 0x70, 0x70), (R5260, 0xFF73, 8, 8), (R5260, 0xFF71, 8, 8),
];
/// Beside a network card: a twentieth, a tenth, 15 % and all of it.
const POWER_RTL: [u8; 4] = [0x0E, 0x0C, 0x08, 0];
#[rustfmt::skip]
const POWER_FULL: &[Step] = &[
    (OLD, 0xFD50, 3, 0), (R5209, 0xFE75, 6, 0), (MIDDLE, 0xFE75, 6, 6), (RTL, 0xFC1E, 3, 0),
    // Slow and simple, whatever it did for a card before; what went wrong is forgotten.
    (R5260, CONFIG_1, 0xFF, 0x80), (R5260, SAMPLE, 0xFF, 0), (R5260, PUSH, 0xFF, 0), (R5260, CARD_STOP, 0x44, 0x44),
    (R5260, 0xFDA2, 0x10, 0), (R5260, 0xFDB8, 7, 0), (R5260, 0xFD70, 1, 0),
    (ALL, 0xFD55, 0xFF, 0x04),
];

/// How long a command, and its data or a busy card, may take, in µs.
const COMMAND_US: u32 = 1_000_000;
const DATA_US: u32 = 5_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rtsx(Set);

#[allow(clippy::result_unit_err)]
impl Rtsx {
    fn read(&self, b: &mut impl Bus, at: u16) -> Result<u8, ()> {
        b.w32(WINDOW, 1 << 31 | (at as u32 & 0x3FFF) << 16);
        self.window(b)
    }

    fn window(&self, b: &mut impl Bus) -> Result<u8, ()> {
        (0..1024).map(|_| b.r32(WINDOW)).find(|v| v >> 31 == 0).map(|v| v as u8).ok_or(())
    }

    /// Changes the bits of `mask` to `v`.
    fn write(&self, b: &mut impl Bus, at: u16, mask: u8, v: u8) -> Result<(), ()> {
        b.w32(WINDOW, 0b11 << 30 | (at as u32 & 0x3FFF) << 16 | (mask as u32) << 8 | v as u32);
        // What it took it says again.
        if self.window(b)? == v { Ok(()) } else { Err(()) }
    }

    fn steps(&self, b: &mut impl Bus, steps: &[Step]) -> Result<(), ()> {
        steps.iter().filter(|s| s.0 & self.0 != 0).try_for_each(|&(_, at, mask, v)| self.write(b, at, mask, v))
    }

    /// Reads (0x80) or writes (0x81) register `at` of the analog half.
    fn turn(&self, b: &mut impl Bus, at: u8, how: u8) -> Result<(), ()> {
        self.write(b, PHY + 3, 0xFF, at)?;
        self.write(b, PHY, 0xFF, how)?;
        for _ in 0..1000 {
            if self.read(b, PHY)? & 0x80 == 0 {
                return Ok(());
            }
            b.sleep(10);
        }
        Err(())
    }

    fn phys(&self, b: &mut impl Bus, all: &[Phy]) -> Result<(), ()> {
        for &(_, at, kept, v) in all.iter().filter(|p| p.0 & self.0 != 0) {
            let mut v = v;
            if kept != 0 {
                self.turn(b, at, 0x80)?;
                v |= u16::from_le_bytes([self.read(b, PHY + 1)?, self.read(b, PHY + 2)?]) & kept;
            }
            self.write(b, PHY + 1, 0xFF, v as u8)?;
            self.write(b, PHY + 2, 0xFF, (v >> 8) as u8)?;
            self.turn(b, at, 0x81)?;
        }
        Ok(())
    }

    /// Makes it ready, with no power for the card.
    pub fn start(&mut self, b: &mut impl Bus) -> Result<(), ()> {
        self.0 &= !REV_C;
        if self.0 == R5229 {
            match self.read(b, VERSION)? & 0xF {
                0 | 1 | 3 => {}
                2 => self.0 |= REV_C,
                // Its pins may be others.
                _ => return Err(()),
            }
        }
        if self.0 == R8411B && self.read(b, PACKAGE)? & 2 != 0 {
            self.0 = SMALL;
        }
        self.steps(b, FIRST)?;
        b.sleep(200);
        self.phys(b, PHYS)?;
        self.steps(b, START)?;
        let events = b.r32(EVENTS);
        b.w32(EVENTS, events);
        b.w32(EVENTS_ON, OK | FAILED | PLUGGED);
        self.power(b, false)
    }

    pub fn power(&self, b: &mut impl Bus, on: bool) -> Result<(), ()> {
        if self.0 == R5260 {
            self.stop(b);
        }
        self.steps(b, POWER_OFF)?;
        if on {
            self.phys(b, VOLTS)?;
            self.steps(b, LINES)?;
            b.sleep(300);
            self.steps(b, POWER_SOME)?;
            // As long as the slowest of them needs.
            b.sleep(20_000);
            if self.0 & RTL != 0 {
                for v in POWER_RTL {
                    self.write(b, 0xFD50, 0x0F, v)?;
                    b.sleep(150);
                }
            }
            self.steps(b, POWER_FULL)?;
            b.sleep(200);
        }
        Ok(())
    }

    pub fn there(&self, b: &mut impl Bus) -> bool {
        let v = b.r32(EVENTS);
        v & THERE != 0 && v != !0
    }

    pub fn protected(&self, b: &mut impl Bus) -> bool {
        b.r32(EVENTS) & PROTECTED != 0
    }

    /// Whether a card came or went since `clear`.
    pub fn plugged(&self, b: &mut impl Bus, clear: bool) -> bool {
        let is = b.r32(EVENTS) & PLUGGED != 0;
        if is && clear {
            b.w32(EVENTS, PLUGGED);
        }
        is
    }

    /// The card's clock, at most `khz` and 50 MHz.
    pub fn clock(&self, b: &mut impl Bus, khz: u32) -> Result<(), ()> {
        // The chip's own runs at n + 2 MHz, divided by a power of two; while
        // a card is looked for by 128 more. Beside a network card: at 5/4 of
        // that.
        let rtl = self.0 & RTL != 0;
        let (slow, n, div) = match khz {
            0..25_000 => (0x80, if rtl { 94 } else { 80 }, 4),
            25_000..50_000 => (0, if rtl { 158 } else { 100 }, if rtl { 4 } else { 3 }),
            _ => (0, if rtl { 158 } else { 100 }, if rtl { 3 } else { 2 }),
        };
        self.steps(b, &[
            (ALL, CONFIG_1, 0xCC, slow),
            (ALL, CLOCK, 1, 1),
            (ALL, SOURCES, 0xFF, 0x24),
            (ALL, SAMPLE, 0x08, 0),
            (ALL, PUSH, 0xFF, 0),
            (ALL, CLOCK_DIV, 0xFF, div << 4 | 7),
            (ALL, SSC_1, 0x80, 0),
            (ALL, SSC_2, 7, 0),
            (ALL, SSC_N, 0xFF, n),
            (ALL, SSC_1, 0x80, 0x80),
        ])?;
        b.sleep(100);
        self.write(b, CLOCK, 1, 0)?;
        // 74 clocks and more before the first command.
        b.sleep(1000);
        Ok(())
    }

    /// Data lines: 1 or 4.
    pub fn width(&self, b: &mut impl Bus, lines: u8) -> Result<(), ()> {
        self.write(b, CONFIG_1, 3, (lines == 4) as u8)
    }

    /// Runs the list of writes, then of reads after the wait for the bits
    /// `end` of the transfer; `data`: what goes with it (`DATA_GO`), and
    /// where.
    fn run(&self, b: &mut impl Bus, writes: &[(u16, u8, u8)], end: u8, reads: impl Iterator<Item = u16>, data: Option<(u32, u32)>, us: u32) -> Result<(), ()> {
        let mut n = 0;
        let mut add = |b: &mut _, kind: u32, at: u16, mask: u8, v: u8| {
            Bus::put(b, n, kind << 30 | (at as u32 & 0x3FFF) << 16 | (mask as u32) << 8 | v as u32);
            n += 1;
        };
        writes.iter().for_each(|w| add(b, 1, w.0, w.1, w.2));
        add(b, 2, TRANSFER, end, end);
        reads.take(LIST - 1 - writes.len()).for_each(|at| add(b, 0, at, 0, 0));
        b.w32(EVENTS, DONE);
        let list = b.list();
        b.w32(LIST_AT, list);
        b.w32(LIST_GO, 4 * n as u32 | 0b11 << 30);
        if let Some((go, at)) = data {
            b.w32(DATA_AT, at);
            b.w32(DATA_GO, go);
        }
        for i in 0..us / 10 {
            let e = b.r32(EVENTS);
            if e & FAILED != 0 || e & THERE == 0 && i % 128 == 127 {
                return Err(());
            }
            if e & OK != 0 {
                return Ok(());
            }
            b.sleep(10);
        }
        Err(())
    }

    /// Sends `c`, then moves `len` bytes from or to the memory at `at`
    /// (`write`: to the card), and stops the card if they are many blocks.
    /// The answer, as `sd::Host` has it. After an Err the chip may still be at
    /// work: `stop` it.
    pub fn command(&self, b: &mut impl Bus, c: Cmd, (at, len, write): (u32, usize, bool)) -> Result<[u32; 4], ()> {
        let r = self.answer(b, c)?;
        if len > 0 {
            self.data(b, at, len, write)?;
        }
        if len > SECTOR {
            // What went wrong in the blocks is told here, and only once. A
            // read up to the card's end also says "past the end".
            let [r, ..] = self.answer(b, STOP)?;
            good([if write { r } else { r & !(1 << 31) }, 0, 0, 0])?;
        }
        Ok(r)
    }

    /// Makes it forget the list and the memory it was given. False: it may
    /// still write there.
    pub fn stop(&self, b: &mut impl Bus) -> bool {
        b.w32(LIST_GO, 1 << 28);
        b.w32(DATA_GO, 1 << 28);
        let dma = if self.0 == R5260 { (DMA_5260, 0xC0) } else { (DMA, 0x80) };
        for (at, v) in [dma, (RING, 0x80), (CARD_STOP, 0x44)] {
            let _ = self.write(b, at, v, v);
        }
        for _ in 0..1000 {
            match self.read(b, DMA) {
                Ok(v) if v & 4 == 0 => return true,
                Ok(_) => b.sleep(10),
                Err(()) => return false,
            }
        }
        false
    }

    fn answer(&self, b: &mut impl Bus, Cmd(n, arg, answer): Cmd) -> Result<[u32; 4], ()> {
        let kind = match answer {
            Answer::None => 0x04,
            Answer::Short => 0x01,
            Answer::Busy => 0x09,
            Answer::Long => 0x02,
            Answer::Plain => 0x05,
        };
        let [a, b1, c, d] = arg.to_be_bytes();
        let writes = [
            (CMD_0, 0xFF, 0x40 | n), (CMD_0 + 1, 0xFF, a), (CMD_0 + 2, 0xFF, b1), (CMD_0 + 3, 0xFF, c), (CMD_0 + 4, 0xFF, d),
            (CONFIG_2, 0xFF, kind), (DATA_FROM, 1, 1), (TRANSFER, 0xFF, 0x88),
        ];
        let long = answer == Answer::Long;
        // A long answer from its last byte but one to its first.
        let (first, how_many) = if long { (LONG_ANSWER + 15, 15) } else if answer == Answer::None { (0, 0) } else { (CMD_0, 5) };
        let reads = (0..how_many).map(|i| if long { first - i } else { first + i });
        self.run(b, &writes, 0x60, reads, None, if answer == Answer::Busy { DATA_US } else { COMMAND_US })?;
        // The first byte is the check's.
        let mut r = [0; 16];
        r.iter_mut().zip(1..=how_many as usize).for_each(|(r, i)| *r = b.got(i));
        Ok(match answer {
            Answer::None => [0; 4],
            Answer::Long => core::array::from_fn(|i| u32::from_le_bytes([r[4 * i], r[4 * i + 1], r[4 * i + 2], r[4 * i + 3]])),
            _ => [u32::from_be_bytes([r[1], r[2], r[3], r[4]]), 0, 0, 0],
        })
    }

    fn data(&self, b: &mut impl Bus, at: u32, len: usize, write: bool) -> Result<(), ()> {
        let (size, count) = if len < SECTOR { (len, 1) } else { (SECTOR, len / SECTOR) };
        let [l0, l1, l2, l3] = (len as u32).to_le_bytes();
        // The command is sent already, and so will the stop: only the data.
        let (config, dir, mode) = if write { (0x20 | 0x80 | 0x04, 0, 0x01) } else { (0x20, 2, 0x05) };
        let writes = [
            (CONFIG_2, 0xFF, config),
            (BYTES, 0xFF, size as u8), (BYTES + 1, 0xFF, (size >> 8) as u8), (BLOCKS, 0xFF, count as u8), (BLOCKS + 1, 0xFF, (count >> 8) as u8),
            (DATA_FROM, 1, 0), (EVENTS_0, 0x80, 0x80),
            (DMA_LEN + 3, 0xFF, l3), (DMA_LEN + 2, 0xFF, l2), (DMA_LEN + 1, 0xFF, l1), (DMA_LEN, 0xFF, l0),
            (DMA, 0x33, 0x21 | dir), (TRANSFER, 0xFF, 0x80 | mode),
        ];
        let go = 1 << 31 | (!write as u32) << 29 | len as u32 & 0xFF_FFFF;
        self.run(b, &writes, 0x40, core::iter::empty(), Some((go, at)), DATA_US)?;
        // The last bytes are in the memory once it is not at work.
        for _ in 0..1000 {
            if self.read(b, DMA)? & 4 == 0 {
                return Ok(());
            }
            b.sleep(10);
        }
        Err(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// The chip's registers, a card of 8 blocks, and a memory of 4 more at
    /// 0x1000.
    struct Model {
        regs: BTreeMap<u16, u8>,
        window: u32,
        events: u32,
        list: [u32; LIST],
        got: Vec<u8>,
        card: Vec<u8>,
        memory: Vec<u8>,
        at: usize,
        data_at: u32,
        pending: Option<(usize, bool)>,
        sent: Vec<u8>,
        /// Answers no more once it was asked so often.
        life: u32,
        slept: u64,
        phy: BTreeMap<u8, u16>,
        /// Each change of the power's two registers, and when.
        power: Vec<(u64, u8, u8)>,
        /// A register that says something else than what it was given.
        deaf: Option<u16>,
        /// What the card answers to a stop.
        stopped: u32,
    }

    impl Model {
        fn new() -> Model {
            Model { regs: BTreeMap::new(), window: 0, events: THERE, list: [0; LIST], got: vec![], card: (0..8 * 512).map(|i| (i / 512 + i) as u8).collect(), memory: vec![0; 2048], at: 0, data_at: 0, pending: None, sent: vec![], life: u32::MAX, slept: 0, phy: BTreeMap::from([(8, 0xFFFF)]), power: vec![], deaf: None, stopped: 9 << 8 }
        }
        fn reg(&self, at: u16) -> u8 {
            self.regs.get(&at).copied().unwrap_or(0)
        }
        fn set(&mut self, at: u16, mask: u8, v: u8) {
            let mut v = self.reg(at) & !mask | v & mask;
            if at == PHY {
                let n = self.reg(PHY + 3);
                if v & 1 != 0 {
                    self.phy.insert(n, u16::from_le_bytes([self.reg(PHY + 1), self.reg(PHY + 2)]));
                } else {
                    let [a, b] = self.phy[&n].to_le_bytes();
                    self.regs.extend([(PHY + 1, a), (PHY + 2, b)]);
                }
                v &= !0x80;
            }
            self.regs.insert(at, v);
            if at == 0xFD50 || at == 0xFE75 {
                self.power.push((self.slept, self.reg(0xFD50) & 3, self.reg(0xFE75) & 6));
            }
            if at == TRANSFER && v & 0x80 != 0 {
                self.regs.insert(at, 0x60);
                match v & 0xF {
                    8 => self.command(),
                    m => {
                        let n = (self.reg(BYTES) as usize | (self.reg(BYTES + 1) as usize) << 8) * (self.reg(BLOCKS) as usize | (self.reg(BLOCKS + 1) as usize) << 8);
                        self.pending = Some((n, m == 1));
                    }
                }
            }
        }
        fn command(&mut self) {
            let n = self.reg(CMD_0) & 0x3F;
            self.sent.push(n);
            let arg = u32::from_be_bytes([1, 2, 3, 4].map(|i| self.reg(CMD_0 + i)));
            if n == 5 {
                self.events |= FAILED;
            }
            if n == 17 || n == 18 || n == 25 {
                self.at = arg as usize * 512;
            }
            let [a, b, c, d] = if n == 12 { self.stopped } else { 9 << 8 }.to_be_bytes();
            (0..5).for_each(|i| { self.regs.insert(CMD_0 + i, [n, a, b, c, d][i as usize]); });
            (0..16).for_each(|i| { self.regs.insert(LONG_ANSWER + i, 0x30 + i as u8); });
        }
    }

    impl Bus for Model {
        fn r32(&mut self, at: u8) -> u32 {
            if self.life == 0 {
                return !0;
            }
            self.life -= 1;
            match at { WINDOW => self.window, EVENTS => self.events, _ => 0 }
        }
        fn w32(&mut self, at: u8, v: u32) {
            let inside = 0xC000 | (v >> 16 & 0x3FFF) as u16;
            match at {
                WINDOW => {
                    assert!(v >> 31 == 1);
                    if v >> 30 & 1 != 0 {
                        self.set(inside, (v >> 8) as u8, v as u8);
                        self.window = v as u8 as u32 ^ (self.deaf == Some(inside)) as u32;
                    } else {
                        self.window = self.reg(inside) as u32;
                    }
                }
                EVENTS => self.events &= !(v & !(THERE | PROTECTED)),
                LIST_AT => assert_eq!(v, 0x5000),
                LIST_GO if v >> 30 == 3 => {
                    self.got.clear();
                    for i in 0..(v as usize & 0xFFFFFF) / 4 {
                        let e = self.list[i];
                        let at = 0xC000 | (e >> 16 & 0x3FFF) as u16;
                        match e >> 30 {
                            1 => self.set(at, (e >> 8) as u8, e as u8),
                            _ => self.got.push(self.reg(at)),
                        }
                    }
                    if self.pending.is_none() && self.events & FAILED == 0 {
                        self.events |= OK;
                    }
                }
                DATA_AT => self.data_at = v,
                DATA_GO if v >> 31 == 1 => {
                    let (n, write) = self.pending.take().unwrap();
                    assert_eq!((v & 0xFFFFFF, v >> 29 & 1), (n as u32, !write as u32));
                    let (m, c) = (self.data_at as usize - 0x1000, self.at);
                    if write { self.card[c..c + n].copy_from_slice(&self.memory[m..m + n]) } else { self.memory[m..m + n].copy_from_slice(&self.card[c..c + n]) }
                    self.events |= OK;
                }
                _ => {}
            }
        }
        fn sleep(&mut self, us: u32) {
            self.slept += us as u64;
        }
        fn put(&mut self, i: usize, v: u32) {
            self.list[i] = v;
        }
        fn got(&mut self, i: usize) -> u8 {
            self.got[i]
        }
        fn list(&self) -> u32 {
            0x5000
        }
    }

    const IDS: [u16; 6] = [0x5209, 0x5227, 0x5229, 0x522A, 0x5249, 0x525A];

    #[test]
    fn a_card_read_and_written() {
        for id in IDS {
            let mut m = Model::new();
            let (mut c, bar) = chip((0x10EC, id)).unwrap();
            assert_eq!(bar, (id == 0x525A) as u8);
            c.start(&mut m).unwrap();
            // No power, and its pins let go.
            assert_eq!((m.reg(0xFD55) & 4, m.reg(0xFD61)), (0, 0x55));
            c.power(&mut m, true).unwrap();
            assert_eq!((m.reg(0xFD55), m.reg(0xFD50) & 3, m.reg(0xFD61)), (4, 0, 0xAA));
            c.clock(&mut m, 400).unwrap();
            assert_eq!(m.reg(CONFIG_1) & 0xC0, 0x80);
            c.width(&mut m, 4).unwrap();
            c.clock(&mut m, 50_000).unwrap();
            assert_eq!((m.reg(CONFIG_1) & 0xC3, m.reg(CLOCK), m.reg(CLOCK_DIV), m.reg(SSC_N)), (1, 0, 0x27, 100));
            assert_eq!(c.command(&mut m, Cmd(13, 0, Answer::Short), (0, 0, false)), Ok([0x900, 0, 0, 0]));
            let long = c.command(&mut m, Cmd(9, 0, Answer::Long), (0, 0, false)).unwrap();
            assert_eq!(long, [0x3C3D3E3F, 0x38393A3B, 0x34353637, 0x313233]);
            c.command(&mut m, Cmd(18, 2, Answer::Short), (0x1000, 1024, false)).unwrap();
            assert_eq!(m.memory[..1024], m.card[1024..2048]);
            m.memory[..512].fill(0xAB);
            c.command(&mut m, Cmd(25, 5, Answer::Short), (0x1000, 1024, true)).unwrap();
            assert_eq!((&m.card[2560..3584], m.card[3584]), (&m.memory[..1024], (3584 / 512 + 3584) as u8));
            assert_eq!(m.sent, [13, 9, 18, 12, 25, 12]);
            // A command the card does not know; no card at all.
            assert_eq!(c.command(&mut m, Cmd(5, 0, Answer::Plain), (0, 0, false)), Err(()));
            m.events = 0;
            assert!(!c.there(&mut m));
        }
        assert_eq!(chip((0x10EC, 0x5261)), None);
    }

    /// The values are those of FreeBSD's rtsx_init and rtsx_bus_power_on.
    #[test]
    fn the_5260_and_those_beside_a_network_card() {
        for (id, package) in [(0x5260, 0), (0x5286, 0), (0x5289, 2), (0x5287, 0), (0x5287, 2)] {
            let mut m = Model::new();
            m.regs.extend([(0xFDA6, 0x80), (0xFF73, 0x84), (0xFE59, 7), (PACKAGE, package)]);
            let (mut c, bar) = chip((0x10EC, id)).unwrap();
            // Again after sleep.
            c.start(&mut m).unwrap();
            c.start(&mut m).unwrap();
            assert_eq!((bar, m.phy.contains_key(&0)), (0, false), "the link to the PC is as it was");
            let pulls = |m: &Model| [0xFD60, 0xFD61, 0xFD62, 0xFD63, 0xFD64, 0xFD65].map(|r| m.reg(r));
            let small = (id, package) == (0x5287, 2);
            let (off, on) = match id {
                0x5260 => ([0x66, 0x55, 0xD5, 0x55, 0, 0], [0x66, 0xAA, 0xE9, 0xAA, 0, 0]),
                0x5287 if small => ([0, 0x55, 0xF5, 0, 0, 0x15], [0, 0xAA, 0xF9, 0, 0, 0x19]),
                0x5287 => ([0x65, 0x55, 0xD5, 0x59, 0x55, 0x15], [0xAA, 0xAA, 0xD9, 0x59, 0x55, 0x15]),
                _ => ([0x65, 0x55, 0x95, 0x09, 0x05, 0x04], [0xAA, 0xAA, 0xA9, 0x09, 0x09, 0x04]),
            };
            assert_eq!(pulls(&m), off, "{id:x}");
            let rtl = id != 0x5260;
            assert_eq!((m.reg(0xFD50), m.reg(0xFC1E) & 3), if rtl { (0x0F, 2) } else { (0, 0) });
            m.power.clear();
            c.power(&mut m, true).unwrap();
            assert_eq!((pulls(&m), m.reg(0xFD55)), (on, 4), "{id:x}");
            // The registers of the others' power are other things here.
            assert_eq!((m.reg(0xFE75), m.reg(0xFE78), m.reg(0xFC1F), m.reg(0xFE49)), (!rtl as u8, 0, 0, 0));
            if rtl {
                assert_eq!(m.power.iter().map(|p| p.1).collect::<Vec<_>>(), [3, 2, 0, 0, 0]);
                assert!(m.power.windows(2).skip(1).all(|p| p[1].0 >= p[0].0 + 150));
                assert_eq!((m.reg(0xFD50), m.reg(0xFC1E), m.reg(0xFD5E)), (0, if id == 0x5286 { 0xE4 } else { 0x74 }, 1));
                assert_eq!(m.reg(0xFE59), if id == 0x5287 { 1 } else { 7 });
            } else {
                assert_eq!([0xFF70, 0xFF71, 0xFF72, 0xFF73, 0xFDA6, 0xFD5A, 0xFD5E, 0xFD5F].map(|r| m.reg(r)), [0x70, 0x0C, 0x70, 0x08, 0, 0x33, 0x33, 0x33]);
            }
            // The clock in kHz.
            let clock = |m: &Model| {
                let ssc = (m.reg(SSC_N) as u32 + 2) * if rtl { 1250 } else { 1000 };
                ssc >> (m.reg(CLOCK_DIV) >> 4) - 1 >> if m.reg(CONFIG_1) & 0x80 != 0 { 7 } else { 0 }
            };
            for (khz, least) in [(400, 50), (25_000, 24_000), (50_000, 48_000)] {
                c.clock(&mut m, khz).unwrap();
                assert!((least..=khz * 103 / 100).contains(&clock(&m)), "{id:x} {khz}: {}", clock(&m));
            }
            c.width(&mut m, 4).unwrap();
            c.command(&mut m, Cmd(18, 2, Answer::Short), (0x1000, 1024, false)).unwrap();
            assert_eq!(m.memory[..1024], m.card[1024..2048]);
            m.memory[..512].fill(0xAB);
            c.command(&mut m, Cmd(25, 5, Answer::Short), (0x1000, 1024, true)).unwrap();
            assert_eq!(m.card[2560..3584], m.memory[..1024]);
            m.regs.extend([(DMA, 0), (DMA_5260, 0)]);
            assert!(c.stop(&mut m));
            assert_eq!((m.reg(DMA), m.reg(DMA_5260)), if rtl { (0x80, 0) } else { (0, 0xC0) });
            c.power(&mut m, false).unwrap();
            assert_eq!((pulls(&m), m.reg(0xFD55), m.reg(0xFF73) & 8), (off, 0, if rtl { m.reg(0xFF73) & 8 } else { 0 }));
        }
    }

    /// The values are rtsxreg.h's and rtsx.c's of FreeBSD: SD_PWR_OFF 3,
    /// SD_PARTIAL_PWR_ON 1, SD_PWR_ON 0; LDO3318_OFF 6, _VCC1 2, _VCC2 4.
    #[test]
    fn volts_and_power() {
        for id in IDS {
            let mut m = Model::new();
            // As a system that had a fast card in it left them.
            m.regs.extend([(0xFDA6, 0x80), (0xFF71, 0)]);
            let (mut c, _) = chip((0x10EC, id)).unwrap();
            c.start(&mut m).unwrap();
            m.power.clear();
            m.slept = 0;
            c.power(&mut m, true).unwrap();
            let phy = m.phy[&8];
            match id {
                0x5209 | 0x5227 | 0x5229 => assert_eq!(phy, 0x4FE4),
                0x522A => assert_eq!(phy, 0x57E4),
                0x5249 => assert_eq!(phy, 0xFFFF & 0xFC3F | 0x03C0),
                _ => assert_eq!((m.reg(0xFDA6), m.reg(0xFF71), m.reg(0xFF73) & 7), (0, 7, 7)),
            }
            let lines = [0xFD5A, 0xFD5E, 0xFD5F].map(|r| m.reg(r));
            assert_eq!(lines, if matches!(id, 0x5209 | 0x5229) { [0, 1, 0] } else { [0x96; 3] }, "{id:x}");
            let pulls = [0xFD60, 0xFD61, 0xFD62, 0xFD63].map(|r| m.reg(r));
            assert_eq!(pulls, if matches!(id, 0x5249 | 0x525A) { [0x66, 0xAA, 0xE9, 0xAA] } else { [0xAA, 0xAA, 0xE9, 0] }, "{id:x}");
            // Off, some, a pause, all.
            let (off, some, full) = if id == 0x5209 { (6, 4, 0) } else { (0, 2, 6) };
            let at = m.power.iter().position(|p| (p.1, p.2) == (1, some)).unwrap();
            assert!(m.power[..at - 1].iter().any(|p| (p.1, p.2) == (3, off)));
            assert_eq!(m.power.last().map(|p| (p.1, p.2)), Some((0, full)));
            assert!(m.power[at + 1].0 >= m.power[at].0 + 20_000);
        }
    }

    #[test]
    fn what_is_not_trusted() {
        // The four versions of a 5229 there are; another chip has none.
        for (version, id, ok, pull) in [(0, 0x5229, true, 0xD5), (2, 0x5229, true, 0xE5), (3, 0x5229, true, 0xD5), (4, 0x5229, false, 0), (2, 0x5249, true, 0xD5)] {
            let mut m = Model::new();
            m.regs.insert(VERSION, version);
            assert_eq!(chip((0x10EC, id)).unwrap().0.start(&mut m).is_ok(), ok);
            assert_eq!(m.reg(0xFD62), pull);
        }
        let start = |m: &mut Model| {
            let (mut c, _) = chip((0x10EC, 0x5227)).unwrap();
            c.start(m).and_then(|()| c.power(m, true)).map(|()| c)
        };
        // One that did not take the voltage.
        let mut m = Model::new();
        m.deaf = Some(PHY + 1);
        assert_eq!(start(&mut m), Err(()));
        assert_eq!(m.reg(0xFD55), 0);
        // The errors of the blocks, told by the answer to the stop: a write
        // past the end (31), to a protected one (26). A read at the end is good.
        for (error, write, ok) in [(1 << 31, true, false), (1 << 26, true, false), (1 << 21, false, false), (1 << 31, false, true), (0, true, true)] {
            let mut m = Model::new();
            let c = start(&mut m).unwrap();
            m.stopped = 9 << 8 | error;
            assert_eq!(c.command(&mut m, Cmd(if write { 25 } else { 18 }, 2, Answer::Short), (0x1000, 1024, write)).is_ok(), ok);
        }
        // Still at work on the memory; stopped; gone.
        let mut m = Model::new();
        let c = start(&mut m).unwrap();
        assert!(c.stop(&mut m));
        m.regs.insert(DMA, 4);
        assert!(!c.stop(&mut m));
        m.life = 0;
        assert!(!c.stop(&mut m));
    }

    #[test]
    fn one_that_goes_away() {
        for (life, id) in (0..900).step_by(7).flat_map(|l| [(l, 0x5249), (l, 0x5260), (l, 0x5287)]) {
            let mut m = Model::new();
            m.life = life;
            let (mut c, _) = chip((0x10EC, id)).unwrap();
            let ok = c.start(&mut m).is_ok() && c.power(&mut m, true).is_ok() && c.clock(&mut m, 400).is_ok() && c.command(&mut m, Cmd(17, 0, Answer::Short), (0x1000, 512, false)).is_ok();
            assert!(!ok || m.life > 0, "{life}");
            assert!(m.slept < 1_000_000, "{life}: {}", m.slept);
        }
    }
}
