//! Realtek's SD card readers on PCI Express (RTS5209, 5227, 5229, 522A,
//! 5249 and 525A), in most laptops: how one is started, how a card gets its
//! power and clock, and a command with its data. The registers that matter
//! are inside the chip, reached one at a time through a window or by a list
//! of accesses the chip runs by itself. After OpenBSD's rtsx.c:
//!
//! Copyright (c) 2006 Uwe Stuehler <uwe@openbsd.org>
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
//! shortcut: 50 MHz at most, as `sdhci`; no saving of power on the link.
//! RTS5260 and later need other steps, which are only told in drivers under
//! the GPL or made from them: add them once there is another source.

use super::sd::{Answer, Cmd, STOP};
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
type Set = u8;
const R5209: Set = 1;
/// 5227 and 522A.
const PLAIN: Set = 2;
/// 5229 and 5249.
const R5229: Set = 4;
const R525A: Set = 8;
const REV_C: Set = 16;
const ALL: Set = !0;

/// The chip with PCI ids `id`, and the BAR its registers are in.
pub fn chip(id: (u16, u16)) -> Option<(Rtsx, u8)> {
    let (set, bar) = match id {
        (0x10EC, 0x5209) => (R5209, 0),
        (0x10EC, 0x5227 | 0x522A) => (PLAIN, 0),
        (0x10EC, 0x5229 | 0x5249) => (R5229, 0),
        (0x10EC, 0x525A) => (R525A, 1),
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
const LONG_ANSWER: u16 = 0xFA00;

/// A register of the chips in the set: the bits changed, and to what.
type Step = (Set, u16, u8, u8);

/// Before `PHYS`: events are cleared by writing; its clock is on.
const FIRST: &[Step] = &[(ALL, 0xFE72, 2, 0), (ALL, 0xFC00, 1, 0)];

/// The link to the PC: register, value.
const PHYS: &[(Set, u8, u16)] = &[(R5209, 0x00, 0xB966), (!R5209, 0x00, 0xBA42)];

#[rustfmt::skip]
const START: &[Step] = &[
    // Sampled late enough; no sleep; no clock to the card; no "delink";
    // the pins driven for 3.3 V.
    (ALL, CLOCK_DIV, 0x07, 0x07), (ALL, 0xFE60, 3, 0), (ALL, 0xFD69, 0x1E, 0), (ALL, 0xFE5B, 0x0E, 0), (ALL, 0xFE5E, 0xFF, 1),
    // Its clock, spread by 4 MHz, and what is around it.
    (ALL, SSC_1, 0xFF, 0x50), (ALL, SSC_2, 0xFF, 0x12), (ALL, 0xFE5B, 0x10, 0x10), (ALL, EVENTS_0, 0x20, 0x20),
    (ALL, 0xFE5C, 0xFF, 0x80), (ALL, 0xFC14, 1, 0), (ALL, 0xFE49, 8, 8),
    // The lamp, and the chip's 3.3 V from the right place.
    (R5209, 0xFD58, 0xFF, 3), (R5209, 0xFD57, 0xFF, 3),
    (!R5209, 0xFC1F, 2, 2), (!R5209, 0xFE78, 3, 0), (!R5209, 0xFE78, 1, 1), (!R5209, 0xFC1E, 2, 2),
];

#[rustfmt::skip]
const POWER_OFF: &[Step] = &[
    (ALL, 0xFD69, 0x1E, 0), (ALL, 0xFDA5, 0x40, 0x40), (ALL, 0xFD55, 0x0E, 0),
    (R5209, 0xFE75, 6, 6), (!R5209, 0xFE75, 6, 0), (ALL, 0xFD50, 3, 3), (ALL, 0xFD50, 0x10, 0),
    // Its pins are let go.
    (ALL, 0xFD60, 0xFF, 0x55), (ALL, 0xFD61, 0xFF, 0x55), (ALL, 0xFD62, 0xFF, 0xD5), (REV_C, 0xFD62, 0xFF, 0xE5),
];

/// In two steps with a pause between: all at once is too much.
#[rustfmt::skip]
const POWER_SOME: &[Step] = &[
    // An SD card, its clock, its pins.
    (R525A, 0xFF73, 7, 7), (ALL, 0xFD5C, 0xFF, 0x02), (ALL, 0xFD52, 0xFF, 0x04), (ALL, 0xFD69, 0x04, 0x04),
    (ALL, 0xFD60, 0xFF, 0xAA), (ALL, 0xFD61, 0xFF, 0xAA), (ALL, 0xFD62, 0xFF, 0xE9), (REV_C, 0xFD62, 0xFF, 0xD9),
    (ALL, 0xFD50, 1, 1), (R5209, 0xFE75, 4, 4), (!R5209, 0xFE75, 2, 2),
];
#[rustfmt::skip]
const POWER_FULL: &[Step] = &[(ALL, 0xFD50, 3, 0), (R5209, 0xFE75, 6, 0), (!R5209, 0xFE75, 4, 4), (ALL, 0xFD55, 0xFF, 0x04)];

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
        self.window(b).map(|_| ())
    }

    fn steps(&self, b: &mut impl Bus, steps: &[Step]) -> Result<(), ()> {
        steps.iter().filter(|s| s.0 & self.0 != 0).try_for_each(|&(_, at, mask, v)| self.write(b, at, mask, v))
    }

    /// Makes it ready, with no power for the card.
    pub fn start(&mut self, b: &mut impl Bus) -> Result<(), ()> {
        self.0 &= !REV_C;
        if self.0 == R5229 && self.read(b, VERSION)? & 0xF == 2 {
            self.0 |= REV_C;
        }
        self.steps(b, FIRST)?;
        b.sleep(200);
        for &(_, at, v) in PHYS.iter().filter(|p| p.0 & self.0 != 0) {
            self.write(b, PHY + 1, 0xFF, v as u8)?;
            self.write(b, PHY + 2, 0xFF, (v >> 8) as u8)?;
            self.write(b, PHY + 3, 0xFF, at)?;
            self.write(b, PHY, 0xFF, 0x81)?;
            let mut n = 0;
            while self.read(b, PHY)? & 0x80 != 0 {
                n += 1;
                if n == 1000 {
                    return Err(());
                }
                b.sleep(10);
            }
        }
        self.steps(b, START)?;
        let events = b.r32(EVENTS);
        b.w32(EVENTS, events);
        b.w32(EVENTS_ON, OK | FAILED | PLUGGED);
        self.power(b, false)
    }

    pub fn power(&self, b: &mut impl Bus, on: bool) -> Result<(), ()> {
        self.steps(b, POWER_OFF)?;
        if on {
            b.sleep(200);
            self.steps(b, POWER_SOME)?;
            b.sleep(200);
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
        // a card is looked for by 128 more.
        let (slow, n, div) = match khz {
            0..25_000 => (0x80, 80, 4),
            25_000..50_000 => (0, 100, 3),
            _ => (0, 100, 2),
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
    /// The answer, as `sd::Host` has it.
    pub fn command(&self, b: &mut impl Bus, c: Cmd, (at, len, write): (u32, usize, bool)) -> Result<[u32; 4], ()> {
        let r = self.answer(b, c).and_then(|r| {
            if len > 0 {
                self.data(b, at, len, write)?;
            }
            if len > SECTOR {
                self.answer(b, STOP)?;
            }
            Ok(r)
        });
        if r.is_err() {
            // It forgets the list and the memory: nothing is written there
            // later.
            b.w32(LIST_GO, 1 << 28);
            b.w32(DATA_GO, 1 << 28);
            let _ = self.steps(b, &[(ALL, DMA, 0x80, 0x80), (ALL, RING, 0x80, 0x80), (ALL, CARD_STOP, 0x44, 0x44)]);
        }
        r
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
    }

    impl Model {
        fn new() -> Model {
            Model { regs: BTreeMap::new(), window: 0, events: THERE, list: [0; LIST], got: vec![], card: (0..8 * 512).map(|i| (i / 512 + i) as u8).collect(), memory: vec![0; 2048], at: 0, data_at: 0, pending: None, sent: vec![], life: u32::MAX, slept: 0 }
        }
        fn reg(&self, at: u16) -> u8 {
            self.regs.get(&at).copied().unwrap_or(0)
        }
        fn set(&mut self, at: u16, mask: u8, v: u8) {
            let mut v = self.reg(at) & !mask | v & mask;
            if at == PHY {
                v &= !0x80;
            }
            self.regs.insert(at, v);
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
            (0..5).for_each(|i| { self.regs.insert(CMD_0 + i, [n, 0, 0, 9, n][i as usize]); });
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
                    }
                    self.window = self.reg(inside) as u32;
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
            assert_eq!(c.command(&mut m, Cmd(13, 0, Answer::Short), (0, 0, false)), Ok([0x90D, 0, 0, 0]));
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
        assert_eq!(chip((0x10EC, 0x5260)), None);
    }

    #[test]
    fn one_that_goes_away() {
        for life in (0..700).step_by(7) {
            let mut m = Model::new();
            m.life = life;
            let (mut c, _) = chip((0x10EC, 0x5249)).unwrap();
            let ok = c.start(&mut m).is_ok() && c.power(&mut m, true).is_ok() && c.clock(&mut m, 400).is_ok() && c.command(&mut m, Cmd(17, 0, Answer::Short), (0x1000, 512, false)).is_ok();
            assert!(!ok || m.life > 0, "{life}");
            assert!(m.slept < 1_000_000, "{life}: {}", m.slept);
        }
    }
}
