//! Atheros' (Attansic's, Qualcomm's) network ports on PCI Express, on many
//! boards and laptops from 2009 on: AR8131, 8132, 8151 and 8152, and the
//! later AR8161, 8162, 8171 and 8172 with Killer's E2200, E2400 and E2500.
//! No interrupts: `receive` is called from the timer. Tried on the model in
//! the tests only: QEMU has none.
//!
//! Left out: the older L1, L2 and L1E (AR8121, 8113, 8114), which are other
//! chips. The line to the PC never sleeps, no pauses are offered, and what
//! the reference has for long cables on some chips is not here: a test in it
//! keeps it from ever running.
//!
//! Written after OpenBSD's and FreeBSD's if_alc.c, if_alcreg.h and (for the
//! PHY) atphy.c, whose notice is:
//!
//! Copyright (c) 2009, Pyun YongHyeon <yongari@FreeBSD.org>
//! All rights reserved.
//!
//! Redistribution and use in source and binary forms, with or without
//! modification, are permitted provided that the following conditions
//! are met:
//! 1. Redistributions of source code must retain the above copyright
//!    notice unmodified, this list of conditions, and the following
//!    disclaimer.
//! 2. Redistributions in binary form must reproduce the above copyright
//!    notice, this list of conditions and the following disclaimer in the
//!    documentation and/or other materials provided with the distribution.
//!
//! THIS SOFTWARE IS PROVIDED BY THE AUTHOR AND CONTRIBUTORS ``AS IS'' AND
//! ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
//! IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
//! ARE DISCLAIMED.  IN NO EVENT SHALL THE AUTHOR OR CONTRIBUTORS BE LIABLE
//! FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
//! DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
//! OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
//! HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
//! LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
//! OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
//! SUCH DAMAGE.

use core::sync::atomic::{fence, Ordering};

use super::wires::{self, Speed};
use super::{is_card, Restarts, Stall};
use crate::device::{Dma, Regs};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    /// AR8131 and AR8132.
    L1c,
    L2c,
    /// AR8151, versions 1 and 2.
    L1d,
    L1d2,
    /// AR8152, versions 1.1 and 2.
    L2cB,
    L2cB2,
    /// AR8161 and 8171, 8162 and 8172 (100 megabit), and Killer's.
    Ar8161,
    Ar8171,
    Ar8162,
    Killer,
}

/// A chip and its revision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chip(pub Model, pub u8);

/// The chip of card `device` (vendor 0x1969), revision `rev`, if known.
pub fn chip(device: u16, rev: u8) -> Option<Chip> {
    let model = match device {
        0x1063 => Model::L1c,
        0x1062 => Model::L2c,
        0x1073 => Model::L1d,
        0x1083 => Model::L1d2,
        0x2060 => Model::L2cB,
        0x2062 => Model::L2cB2,
        0x1091 => Model::Ar8161,
        0x10A1 => Model::Ar8171,
        0x1090 | 0x10A0 => Model::Ar8162,
        0xE091 | 0xE0A1 | 0xE0B1 => Model::Killer,
        _ => return None,
    };
    Some(Chip(model, rev))
}

impl Chip {
    pub fn name(self) -> &'static str {
        match self.0 {
            Model::L1c | Model::L2c => "ar813x",
            Model::L1d | Model::L1d2 | Model::L2cB | Model::L2cB2 => "ar815x",
            Model::Ar8161 | Model::Ar8171 | Model::Ar8162 => "ar816x",
            Model::Killer => "killer-e2x00",
        }
    }

    /// The AR816x and AR817x, which start another way.
    fn new(self) -> bool {
        matches!(self.0, Model::Ar8161 | Model::Ar8171 | Model::Ar8162 | Model::Killer)
    }

    /// 100 megabit, though the PHY of some says more.
    fn slow(self) -> bool {
        matches!(self.0, Model::L2c | Model::L2cB | Model::L2cB2 | Model::Ar8162)
    }

    fn ar815x(self) -> bool {
        matches!(self.0, Model::L1d | Model::L1d2 | Model::L2cB | Model::L2cB2)
    }

    /// The stepping of an AR816x: A0, A1, B0, C0.
    fn step(self) -> u8 {
        self.1 >> 3
    }

    /// The first steppings with a card reader inside: their clock.
    fn old_clock(self) -> bool {
        self.step() <= 1 && self.1 & 1 != 0
    }
}

const ERRORS: u64 = 0x10C;
/// An AR816x reads its address again from its EEPROM or flash.
const FLASH: u64 = 0x204;
const FLASH_THERE: u32 = 1 << 9 | 1 << 10;
/// The same through its two wires, on all; busy, on an AR816x.
const RELOAD: u64 = 0x218;
const RELOAD_GO: u32 = 1 << 11;
const RELOAD_BUSY: u32 = 1 << 12;
const LINE_PHY: u64 = 0x1000;
const LINE_PHY2: u64 = 0x1004;
const LINE_PLL: u64 = 0x1104;
const EEPROM_THERE: u64 = 0x1108;
const OPTIONS: u64 = 0x12F0;
/// How its line to the PC sleeps (as little as can be, here).
const SLEEP: u64 = 0x12F8;
const SLEEPS: u32 = 1 << 12 | 1 << 3;
const LINE_ID: u64 = 0x12FC;
const MASTER: u64 = 0x1400;
const MASTER_RESET: u32 = 1;
const INT_TIMERS: u64 = 0x1408;
const PHY_POWER: u64 = 0x140C;
/// Which of its parts are at work: the two MACs, the two queues.
const BUSY: u64 = 0x1410;
const MDIO: u64 = 0x1414;
const MDIO_EXT: u64 = 0x1448;
const LOCK: u64 = 0x1424;
const LOW_POWER: u64 = 0x1440;
const IDLE_TIMER: u64 = 0x1474;
const MAC: u64 = 0x1480;
const GAPS: u64 = 0x1484;
/// Its address, the last four bytes and the first two.
const ADDRESS: u64 = 0x1488;
const GROUPS: u64 = 0x1490;
const HALF_DUPLEX: u64 = 0x1498;
const LONGEST: u64 = 0x149C;
const WAKE: u64 = 0x14A0;
const SPREAD: u64 = 0x14E0;
const SRAM: u64 = 0x1500;
const LOAD: u64 = 0x1534;
const RX_HIGH: u64 = 0x1540;
const TX_HIGH: u64 = 0x1544;
const COUNTS_AT: u64 = 0x1548;
/// Four rings of buffers to receive, of which one is used; four for what
/// came.
const RX_RING: u64 = 0x1550;
const RX_COUNT: u64 = 0x1560;
const RX_SIZE: u64 = 0x1564;
const CAME_RING: u64 = 0x1568;
const CAME_COUNT: u64 = 0x1578;
const TX_RING_HIGH: u64 = 0x157C;
const TX_RING: u64 = 0x1580;
const TX_COUNT: u64 = 0x1584;
const TX_DONE_AT: u64 = 0x1588;
const TX_QUEUE: u64 = 0x1590;
const TX_QUEUE_ON: u32 = 1 << 5;
const TX_LONG: u64 = 0x1594;
const TX_MARK: u64 = 0x1598;
const RX_QUEUE: u64 = 0x15A0;
/// The four queues of an AR813x; the first is the only one of an AR816x.
const RX_QUEUES: u32 = 1 << 31 | 0b111 << 4;
const RX_QUEUE_ON: u32 = 1 << 31;
const RX_AHEAD: u64 = 0x15A4;
const RX_DMA: u64 = 0x15AC;
const SPREAD_CPU: u64 = 0x15B8;
const DMA: u64 = 0x15C0;
const COUNTS_TIMER: u64 = 0x15C4;
const TX_DONE_COUNT: u64 = 0x15C8;
const TX_DONE_TIMER: u64 = 0x15CC;
/// How far the ring to receive is filled.
const RX_FILLED: u64 = 0x15E0;
/// How far the ring to send is filled, and how far it was sent: the upper
/// half, which an AR816x has as a register of its own.
const TX_FILLED: u64 = 0x15F0;
const TX_SENT: u64 = 0x15F4;
const INT_STATUS: u64 = 0x1600;
const INT_MASK: u64 = 0x1604;
const INT_AGAIN: u64 = 0x1608;
const SPLIT: u64 = 0x160C;
/// It gave up on reading or writing memory, or on its queue to send.
const LOST: u32 = 1 << 9 | 1 << 10 | 1 << 14;
const INT_OFF: u32 = 1 << 31;
const COUNTS_RX: u64 = 0x1700;
const COUNTS_TX: u64 = 0x1760;
const CLOCKS: u64 = 0x1814;
const MESSAGES: u64 = 0x1920;
const SHARES: u64 = 0x1938;
const BURSTS: u64 = 0x193C;
const MISC: u64 = 0x19C0;
const MISC2: u64 = 0x19C8;
const MISC3: u64 = 0x19CC;

/// In MAC: on, both ways; full duplex; the speed; and for good: CRCs made,
/// short frames filled, the usual preamble, broadcasts and all groups (IPv6
/// is found that way).
const MAC_ON: u32 = 0b11;
const FULL: u32 = 1 << 5;
const SPEED: u32 = 0b11 << 20;
const SPEED_SLOW: u32 = 1 << 20;
const SPEED_GIGABIT: u32 = 1 << 21;
const MAC_ALWAYS: u32 = 1 << 6 | 1 << 7 | 7 << 10 | 1 << 25 | 1 << 26;
/// Later ones hash groups another way, and are told the speed.
const MAC_LATER: u32 = 1 << 29 | 1 << 30;

const RX_N: usize = 256;
/// The ring to send is as long, but never holds more than this.
const TX_N: usize = 256;
const TX_BUFS: usize = 64;
/// The most a buffer may be for the card: no longer frame is taken.
const BUF: usize = 1536;
/// From one buffer to the next.
const STEP: usize = 2048;

/// Where each ring is: to send, what came, buffers to receive; and a page
/// the card may write its counts to.
const TX_AT: usize = 0;
const CAME_AT: usize = 0x1000;
const RX_AT: usize = 0x2000;
const COUNTS: usize = 0x3000;
const RINGS: usize = 0x4000;

/// The length of the frame, without its CRC, if what came is a good one.
fn rx_len(status: u32) -> Option<usize> {
    let len = (status & 0x3FFF) as usize;
    // Bad CRC, bits missing, cut, too short. (Its checksums, and its opinion
    // of a frame's own length, are not asked.)
    let bad = status & 0b1111 << 21 != 0;
    (!bad && (18..=BUF).contains(&len)).then(|| len - 4)
}

pub struct Alc<R> {
    chip: Chip,
    regs: R,
    /// Where its PCI Express registers are, in both of its spaces.
    express: u64,
    /// What it may read and write at once, and the line's read unit.
    bursts: (u32, u32),
    unit: u32,
    rings: Dma,
    rx_bufs: Dma,
    tx_bufs: Dma,
    came: usize,
    tx_next: usize,
    mac: [u8; 6],
    link: Option<Speed>,
    /// It has to be started again: it lost its way.
    lost: bool,
    restarts: Restarts,
    stall: Stall,
}

impl<R: Regs> Alc<R> {
    fn rd(&self, r: u64) -> u32 {
        self.regs.r32(r)
    }

    fn wr(&self, r: u64, v: u32) {
        self.regs.w32(r, v)
    }

    /// Clears then sets bits of a register.
    fn set(&self, r: u64, clear: u32, set: u32) {
        self.wr(r, self.rd(r) & !clear | set);
    }

    /// Starts the card, whose PCI Express capability is at `express` (0:
    /// none), and which had the address `last` before a sleep, if any: some
    /// have it from the firmware alone. `memory` gives so many zeroed frames in a row, and
    /// `bus_master` lets the card reach them, once it has forgotten the
    /// firmware's.
    pub fn start(chip: Chip, regs: R, express: u8, last: [u8; 6], mut memory: impl FnMut(u64) -> Option<u64>, bus_master: impl FnOnce()) -> Option<Alc<R>> {
        let mut c = Alc {
            chip,
            regs,
            express: express as u64,
            bursts: (0, 0),
            unit: 0,
            rings: Dma::new(&mut memory, RINGS)?,
            rx_bufs: Dma::new(&mut memory, RX_N * STEP)?,
            tx_bufs: Dma::new(&mut memory, TX_BUFS * STEP)?,
            came: 0,
            tx_next: 0,
            mac: [0; 6],
            link: None,
            lost: false,
            restarts: Restarts::default(),
            stall: Stall::default(),
        };
        // Taken off the bus, or asleep.
        if c.rd(MASTER) == u32::MAX {
            return None;
        }
        c.wr(INT_MASK, 0);
        if chip.new() {
            c.wr(MESSAGES, 0);
        }
        if express != 0 {
            c.line();
        }
        c.phy_reset();
        c.stop_mac();
        let before = c.address();
        if !c.reset() {
            return None;
        }
        c.reload();
        c.mac = [c.address(), before, last].into_iter().find(|&m| is_card(m))?;
        bus_master();
        c.up().then_some(c)
    }

    /// Its line to the PC: how much goes at once, and no sleep.
    fn line(&mut self) {
        let control = self.regs.r16(self.express + 8) as u32;
        // More than 1 KiB at once is more than it can.
        self.bursts = ((control >> 12 & 7).min(3), if self.chip.new() { 0 } else { (control >> 5 & 7).min(3) });
        // Errors in the line's own protocol are no reason to stop the PC.
        self.set(ERRORS, 1 << 4 | 1 << 13, 0);
        if self.chip.new() {
            self.set(LINE_PLL, 1 << 11, 0);
            let clock = 1 << 12;
            let old = self.chip.old_clock();
            self.set(MASTER, if old { 0 } else { clock }, 1 << 5 | if old { clock } else { 0 });
            return;
        }
        self.set(LINE_ID, 1 << 12, 0);
        self.set(LINE_PHY, 0, 1 << 2);
        // AR8152 B, version 1.0.
        if self.chip == Chip(Model::L2cB, 0xC0) {
            self.set(LINE_PHY2, 0xF << 16, 0xF << 16);
        }
        if self.regs.r16(self.express + 0xC) & 0xC00 != 0 {
            self.unit = (self.regs.r16(self.express + 0x10) & 1 << 3) as u32;
            self.set(SLEEP, 0xF << 16 | 1 << 13 | SLEEPS | 1 << 30 | 1 << 6, 1 << 7 | 1 << 5 | 1 << 4);
        }
    }

    /// Whether the PHY did what it was asked; `ext` is a register behind
    /// MDIO_EXT.
    fn mdio(&self, reg: u16, ext: bool, op: u32) -> Option<u16> {
        // An AR816x with a link has its clock slowed down.
        let clock = if self.chip.new() && self.link.is_some() { 7 << 24 } else { 0 };
        let what = if ext { 1 << 30 } else { (reg as u32) << 16 };
        self.wr(MDIO, 1 << 23 | 1 << 22 | clock | what | op);
        let busy = if self.chip.new() { 1 << 27 } else { 1 << 27 | 1 << 23 };
        self.regs.delay(5);
        self.regs.until(5000, || self.rd(MDIO) & busy == 0).then(|| self.rd(MDIO) as u16)
    }

    fn phy(&self, reg: u16) -> u16 {
        self.mdio(reg, false, 1 << 21).unwrap_or(0)
    }

    fn phy_write(&self, reg: u16, v: u16) {
        self.mdio(reg, false, v as u32);
    }

    /// Clears then sets bits of what is behind the PHY's registers 29 and 30.
    fn tune(&self, reg: u16, clear: u16, set: u16) {
        self.phy_write(29, reg);
        let v = if clear == u16::MAX { 0 } else { self.phy(30) };
        self.phy_write(29, reg);
        self.phy_write(30, v & !clear | set);
    }

    /// The same of register `reg` of the PHY's part `part`.
    fn tune_ext(&self, part: u32, reg: u32, clear: u16, set: u16) {
        self.wr(MDIO_EXT, part << 16 | reg);
        let v = if clear == u16::MAX { 0 } else { self.mdio(0, true, 1 << 21).unwrap_or(0) };
        self.wr(MDIO_EXT, part << 16 | reg);
        self.mdio(0, true, (v & !clear | set) as u32);
    }

    /// The PHY awake, and tuned as its maker has it.
    fn phy_reset(&self) {
        const ALL: u16 = u16::MAX;
        if self.chip.new() {
            let v = self.rd(PHY_POWER) & !0x2_6CA5 | 1 << 12;
            self.wr(PHY_POWER, v);
            self.regs.delay(10);
            self.wr(PHY_POWER, v | 1);
            self.regs.delay(800);
            // It does not hibernate, and frames do not wait for its sleep.
            for (r, v) in [(0x29, 0x129D), (0x0B, 0x2C40), (0x3B, 0x7078)] {
                self.tune(r, ALL, v);
            }
            self.set(LOW_POWER, 1, 0);
            self.tune_ext(7, 0x3C, ALL, 0);
            for (r, v) in [(0x12, 0x4C04), (0x05, 0x2C46), (0x36, 0xE12C), (0x00, 0x02EF)] {
                self.tune(r, ALL, v);
            }
            self.tune(0x3D, 1 << 7, 0);
            self.tune_ext(7, 0x8027, ALL, 0x8A05);
            self.tune_ext(7, 0x8023, ALL, 0);
            if self.chip.step() == 0 && matches!(self.chip.0, Model::Ar8161 | Model::Killer) {
                // The first ones keep their link only at full strength.
                self.tune_ext(3, 0x8003, 0, 1 << 15);
                self.tune(0x3D, 0, 1 << 15);
                self.tune_ext(3, 0x8005, 0, 1 << 14);
            }
            return;
        }
        for v in [1 << 12, 1 << 12 | 1] {
            self.regs.w16(PHY_POWER, v);
            self.regs.r16(PHY_POWER);
            self.regs.delay(10_000);
        }
        if self.chip.0 == Model::L2cB {
            self.tune(0x0A, 1 << 13, 0);
        }
        if self.chip.ar815x() {
            self.tune(0x3B, 1 << 3, 0);
            self.regs.delay(20_000);
        }
        match self.chip.0 {
            Model::L1d => self.tune(0x29, ALL, 0x929D),
            Model::L1c | Model::L2c | Model::L1d2 | Model::L2cB2 => self.tune(0x29, ALL, 0xB6DD),
            _ => {}
        }
        // (Two of these values are not what their maker meant, but what the
        // reference has always written.)
        for (r, v) in [(0x12, 0x4C04), (0x05, 0x2C42), (0x36, 0xC02C), (0x04, 0x88BB), (0x00, 0x02E1)] {
            self.tune(r, ALL, v);
        }
        self.regs.delay(1000);
        self.tune(0x29, 1 << 15, 0);
        self.tune(0x0B, 1 << 15, 0);
    }

    /// The PHY finds the link's speed again, offering all it has. False if it
    /// does not answer.
    fn negotiate(&self) -> bool {
        if self.mdio(1, false, 1 << 21).is_none() {
            return false;
        }
        self.tune(0x29, u16::MAX, 0);
        // Crossed cables and swapped wires are fine; not off with the MAC.
        self.phy_write(16, self.phy(16) & !(1 << 3) | 1 << 11 | 0b11 << 5 | 1 << 1);
        self.phy_write(4, 0x1E1);
        self.phy_write(9, if self.chip.slow() { 0 } else { 0b11 << 8 });
        self.phy_write(0, 1 << 15 | 1 << 12 | 1 << 9);
        self.regs.until(1000, || self.phy(0) & 1 << 15 == 0);
        true
    }

    /// The speed and the duplex both ends agreed on, if there is a link;
    /// None if the PHY does not answer.
    fn speed(&self) -> Option<Option<Speed>> {
        // It says once that the link was lost, then how it is.
        self.mdio(1, false, 1 << 21)?;
        if !wires::link(self.phy(1)) {
            return Some(None);
        }
        Some(wires::speed_of_17(self.phy(17)).filter(|s| s.mbit < 1000 || !self.chip.slow()))
    }

    /// Nothing goes in or out any more.
    fn stop_mac(&self) {
        self.set(RX_QUEUE, if self.chip.new() { RX_QUEUE_ON } else { RX_QUEUES }, 0);
        self.set(TX_QUEUE, TX_QUEUE_ON, 0);
        self.regs.delay(40);
        self.regs.until(10_000, || self.rd(BUSY) & 0b1100 == 0);
        self.set(MAC, MAC_ON, 0);
        self.regs.until(10_000, || self.rd(BUSY) & 0b11 == 0);
    }

    fn reset(&self) -> bool {
        let (new, old_clock) = (self.chip.new(), self.chip.old_clock());
        let mut slept = 0;
        if new {
            // Seen to be 0 again once the reset is over.
            self.wr(RX_FILLED, 1);
            if old_clock {
                slept = self.rd(SLEEP);
                self.wr(SLEEP, slept & !SLEEPS);
            }
        }
        self.set(MASTER, 0, 1 << 6 | MASTER_RESET);
        self.regs.delay(10);
        let mut over = !new || self.regs.until(1000, || self.rd(RX_FILLED) == 0);
        over &= self.regs.until(1000, || self.rd(MASTER) & MASTER_RESET == 0);
        over &= self.regs.until(1000, || self.rd(BUSY) & 0b1111 == 0);
        if !over {
            return false;
        }
        if new {
            if old_clock {
                self.set(MASTER, 0, 1 << 12);
                if slept & SLEEPS != 0 {
                    self.wr(SLEEP, slept);
                }
            }
            self.clock();
        }
        if new || matches!(self.chip.0, Model::L2cB | Model::L2cB2) {
            self.set(LOCK, 0, 0b11 << 17);
        }
        true
    }

    /// An AR816x's own clock, measured again after a reset.
    fn clock(&self) {
        const OPEN: u32 = 1 << 3;
        // Before B0, cut off from the PHY.
        let cut = if self.chip.step() <= 1 { 1 << 12 } else { 0 };
        self.set(MISC3, 1 << 1, 1);
        let v = self.rd(MISC);
        if self.chip.step() >= 2 {
            let v = v & !OPEN | 7 << 21;
            self.wr(MISC, v);
            self.wr(MISC, v | OPEN);
            self.set(MISC2, 1, 0);
            self.set(MISC2, 0, 1);
        } else {
            let v = v & !(OPEN | cut);
            self.wr(MISC, v | OPEN);
            self.wr(MISC, v);
        }
        self.regs.delay(20);
        self.set(MISC3, 1 << 1, 1);
        self.set(MISC, OPEN | cut, 0);
        self.regs.delay(20);
    }

    /// Has the card read its address again: the reset lost it.
    fn reload(&self) {
        if self.chip.new() {
            let again = |r: u64, busy: u32, go: u32| {
                self.regs.until(100_000, || self.rd(r) & (busy | go) == 0) && {
                    self.set(r, 0, go);
                    self.regs.delay(1000);
                    self.regs.until(100_000, || self.rd(r) & go == 0)
                }
            };
            if !again(RELOAD, RELOAD_BUSY, RELOAD_GO) && self.rd(FLASH) & FLASH_THERE != 0 {
                again(FLASH, 1 << 5, 1);
            }
            return;
        }
        if self.rd(MASTER) >> 31 == 0 || self.rd(EEPROM_THERE) & 1 << 29 == 0 {
            return;
        }
        // A clock for the EEPROM, or its voltage.
        let power = |on: bool| {
            if self.chip.ar815x() {
                self.tune(0, 1 << 7, if on { 0 } else { 1 << 7 });
                self.tune(0x3B, 1 << 3, if on { 1 << 3 } else { 0 });
                self.regs.delay(20);
            } else {
                self.set(OPTIONS, 1 << 1, (on as u32) << 1);
                self.rd(OPTIONS);
                self.regs.delay(1000);
            }
        };
        power(true);
        self.set(LINE_ID, 1 << 12, 0);
        self.wr(WAKE, 0);
        self.rd(WAKE);
        self.set(RELOAD, 0, RELOAD_GO);
        self.regs.delay(1000);
        self.regs.until(100_000, || self.rd(RELOAD) & RELOAD_GO == 0);
        power(false);
    }

    fn address(&self) -> [u8; 6] {
        let ([a, b, ..], [c, d, e, f]) = (self.rd(ADDRESS + 4).to_le_bytes(), self.rd(ADDRESS).to_le_bytes());
        [b, a, f, e, d, c]
    }

    /// Everything from a reset on: empty rings, all of the card's settings,
    /// and the PHY looking for a link. False if it does not come back.
    fn up(&mut self) -> bool {
        let new = self.chip.new();
        (self.link, self.lost) = (None, true);
        // The card's counts are never asked for in memory.
        self.set(DMA, 0b11 << 20, 1 << 24);
        self.regs.delay(1000);
        self.stop_mac();
        self.set(SLEEP, SLEEPS, 0);
        if !self.reset() {
            return false;
        }
        for i in 0..RX_N {
            let at = self.rx_bufs.wide(i * STEP);
            self.rings.w32(RX_AT + i * 8, at as u32);
            self.rings.w32(RX_AT + i * 8 + 4, (at >> 32) as u32);
            self.rings.w32(CAME_AT + i * 16 + 12, 0);
        }
        (self.came, self.tx_next) = (0, 0);
        fence(Ordering::SeqCst);
        // All but one: a full ring looks like an empty one.
        self.wr(RX_FILLED, RX_N as u32 - 1);

        self.wr(CLOCKS, if new { 0x3F } else { 0 });
        if new && self.chip.step() >= 2 {
            self.wr(IDLE_TIMER, 0x400);
        }
        let [a, b, c, d, e, f] = self.mac;
        self.wr(ADDRESS, u32::from_be_bytes([c, d, e, f]));
        self.wr(ADDRESS + 4, u32::from_be_bytes([0, 0, a, b]));
        // It would wake the PC, and hears nothing else then.
        self.rd(WAKE);
        self.wr(WAKE, 0);

        let high = |o| (self.rings.wide(o) >> 32) as u32;
        let low = |o| self.rings.wide(o) as u32;
        self.wr(TX_HIGH, high(TX_AT));
        self.wr(TX_RING, low(TX_AT));
        self.wr(TX_RING_HIGH, 0);
        self.wr(TX_COUNT, TX_N as u32);
        self.wr(RX_HIGH, high(RX_AT));
        self.wr(RX_RING, low(RX_AT));
        self.wr(RX_COUNT, RX_N as u32);
        self.wr(RX_SIZE, BUF as u32);
        self.wr(CAME_RING, low(CAME_AT));
        if !new {
            for k in 1..4 {
                self.wr(RX_RING + 4 * k, 0);
                self.wr(CAME_RING + 4 * k, 0);
            }
        }
        self.wr(CAME_COUNT, RX_N as u32);
        self.wr(TX_DONE_AT, low(COUNTS));
        self.wr(COUNTS_AT, high(COUNTS));
        self.wr(COUNTS_AT + 4, low(COUNTS + 0x100));
        if self.chip.0 == Model::L2cB {
            // Its memory shared out as its maker has it.
            for (r, v) in [(0x24, 0x2A0), (0x2C, 0x100), (0x20, 0x029F_0000), (0, 0x02BF_02A0), (0x28, 0x03BF_02C0), (0x18, 0x03DF_03C0)] {
                self.wr(SRAM + r, v);
            }
            self.wr(TX_MARK, 0);
            self.wr(RX_DMA, 0);
        }
        self.wr(LOAD, 1);

        // Its timers, though it never interrupts.
        self.wr(INT_TIMERS, 50 << 16 | if new { 0 } else { 500 });
        self.set(MASTER, 0b11 << 10, 1 << 7 | 1 << 11 | if new { 0 } else { 1 << 10 });
        self.wr(INT_AGAIN, 0);
        if new {
            self.wr(TX_DONE_COUNT, TX_N as u32 / 3);
        }
        self.wr(TX_DONE_TIMER, if new { 500 } else { 0 });
        self.wr(COUNTS_TIMER, 0);
        // Reading its counts empties them.
        for r in (COUNTS_RX..COUNTS_RX + 24 * 4).chain(COUNTS_TX..COUNTS_TX + 25 * 4).step_by(4) {
            self.rd(r);
        }
        self.wr(LONGEST, BUF as u32);
        if !new {
            self.wr(SPLIT, 0);
            self.wr(GAPS, 0x6040_5060);
            self.wr(HALF_DUPLEX, 0x37 | 0xF << 12 | 1 << 16 | 0xA << 20 | 7 << 24);
        }
        self.wr(TX_LONG, BUF as u32 / 8 | if new { 1 << 11 } else { 0 });
        let burst = (128 << self.bursts.0) >> matches!(self.chip.0, Model::L2cB | Model::L2cB2) as u32;
        self.wr(TX_QUEUE, burst << 16 | 0b1101 << 4 | 5);
        if new {
            self.wr(BURSTS, 1 << 31 | 0x555);
            self.wr(SHARES, 0b11 << 29 | 0x0404_0404);
        } else {
            self.wr(RX_AHEAD, 8 << 6 | 16);
            self.wr(SPREAD, 0);
            self.wr(SPREAD_CPU, 0);
        }
        let limit = if self.chip.slow() || self.chip.0 == Model::L1d2 { 0 } else { 0b11 };
        self.wr(RX_QUEUE, 8 << 20 | limit | if new { 0x100 << 8 } else { 0 });
        let channels = match self.chip.step() {
            _ if !new => 0,
            0 | 1 => 1 << 26,
            _ => 0b11 << 26,
        };
        self.wr(DMA, 1 << 2 | 1 << 10 | self.unit | self.bursts.0 << 4 | self.bursts.1 << 7 | 15 << 11 | 4 << 16 | 1 << 24 | channels);
        let later = new || matches!(self.chip.0, Model::L1d | Model::L1d2 | Model::L2cB2);
        let speed = if self.chip.slow() { SPEED_SLOW } else { SPEED_GIGABIT };
        self.wr(GROUPS, !0);
        self.wr(GROUPS + 4, !0);
        self.wr(MAC, MAC_ALWAYS | FULL | speed | if later { MAC_LATER } else { 0 });
        self.wr(INT_MASK, 0);
        self.wr(INT_STATUS, !0);
        self.wr(INT_STATUS, INT_OFF);
        self.lost = !self.negotiate();
        !self.lost
    }

    /// How its line sleeps: not at all, but some of this counts awake too.
    fn sleep(&self) {
        let v = self.rd(SLEEP);
        if self.chip.new() {
            let v = v & !(0b111 << 16 | 0xFF << 20 | 1 << 11 | 1 << 19 | SLEEPS | 0b111 << 4 | 1 << 7 | 0b111 << 29);
            let old = if self.chip.old_clock() { 0b11 << 4 } else { 0 };
            // (The reference means its three times for bits 16 on, but
            // writes them to the lowest four: what was tried is kept.)
            self.wr(SLEEP, v | 0b111 | 1 << 6 | 1 << 13 | 1 << 15 | old);
            return;
        }
        let mut v = v & !(1 << 6 | 0xF << 16 | 0xF << 24 | SLEEPS) | 1 << 30 | 12 << 24;
        let up = self.link.is_some();
        let serdes = 0b11 << 4 | 1 << 7;
        if self.chip.ar815x() {
            if self.express != 0 {
                let at = self.express + 0x10;
                let long = if self.chip == Chip(Model::L2cB, 0xC0) { 1 << 7 } else { 0 };
                self.regs.w16(at, self.regs.r16(at) & !(1 << 7) | long);
            }
            let after = match self.chip.0 {
                _ if self.link.is_none_or(|s| s.mbit == 10) => 1,
                Model::L2cB => 7,
                Model::L1d2 | Model::L2cB2 => 4,
                _ => 15,
            };
            v = v & !(0b11 << 28 | 1 << 31 | 0xF << 20) | after << 16 | 12 << 20 | 1 << 6 | 1 << 15;
        }
        v = if up && !self.chip.ar815x() { v & !(1 << 13) | serdes } else { v & !serdes | 1 << 13 };
        self.wr(SLEEP, v);
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    pub fn name(&self) -> &'static str {
        self.chip.name()
    }

    /// Whether there is a link; the card follows it, and is started again if
    /// it lost its way.
    pub fn link(&mut self) -> bool {
        let sent = self.sent();
        if self.lost || self.stall.stuck(self.link.is_some() && sent != self.tx_next, sent) {
            (self.link, self.lost) = (None, true);
            // Off the bus, all of it is ones.
            if self.restarts.again() && self.rd(MASTER) != u32::MAX {
                self.up();
            }
            return false;
        }
        let Some(now) = self.speed().filter(|_| self.rd(MASTER) != u32::MAX) else {
            (self.link, self.lost) = (None, true);
            return false;
        };
        self.restarts.fine();
        if now != self.link {
            self.link = now;
            self.stop_mac();
            if let Some(speed) = now {
                self.set(RX_QUEUE, if self.chip.new() { 0 } else { RX_QUEUES }, RX_QUEUE_ON);
                self.set(TX_QUEUE, 0, TX_QUEUE_ON);
                let v = if speed.mbit == 1000 { SPEED_GIGABIT } else { SPEED_SLOW } | if speed.full { FULL } else { 0 };
                self.set(MAC, FULL | SPEED, v);
                self.set(MAC, 0, MAC_ON);
            }
            self.sleep();
        }
        now.is_some()
    }

    /// Hands each frame received since the last call to `f`, at most a
    /// ring of them.
    pub fn receive(&mut self, mut f: impl FnMut(&[u8])) {
        let status = self.rd(INT_STATUS);
        if self.lost || status == u32::MAX {
            return;
        }
        self.wr(INT_STATUS, status | INT_OFF);
        if status & LOST != 0 {
            self.lost = true;
            return;
        }
        let first = self.came;
        for _ in 0..RX_N {
            let o = CAME_AT + self.came * 16;
            let status = self.rings.r32(o + 12);
            if status >> 31 == 0 {
                break;
            }
            // The rest is read only after the card says it is there.
            fence(Ordering::Acquire);
            let info = self.rings.r32(o);
            // One buffer each, of the ring: or none of it is right.
            let buf = (info >> 20) as usize;
            if info >> 16 & 0xF != 1 || buf >= RX_N {
                self.lost = true;
                break;
            }
            if let Some(len) = rx_len(status) {
                f(self.rx_bufs.bytes(buf * STEP, len));
            }
            self.rings.w32(o + 12, 0);
            self.came = (self.came + 1) % RX_N;
        }
        if self.came != first {
            fence(Ordering::SeqCst);
            let filled = (self.came + RX_N - 1) % RX_N;
            if self.chip.new() {
                self.regs.w16(RX_FILLED, filled as u16);
            } else {
                self.wr(RX_FILLED, filled as u32);
            }
        }
    }

    /// How far the card is in the ring to send.
    fn sent(&self) -> usize {
        let at = if self.chip.new() { self.regs.r16(TX_SENT + 2) as u32 } else { self.rd(TX_SENT) >> 16 };
        at as usize % TX_N
    }

    pub fn has_room(&self) -> bool {
        !self.lost && (self.tx_next + TX_N - self.sent()) % TX_N < TX_BUFS
    }

    /// Queues one frame; false if the ring is full or it is too long.
    pub fn send(&mut self, frame: &[u8]) -> bool {
        if !self.has_room() || frame.len() > BUF || frame.is_empty() {
            return false;
        }
        let (o, buf) = (TX_AT + self.tx_next * 16, self.tx_next % TX_BUFS * STEP);
        self.tx_bufs.put(buf, frame);
        let at = self.tx_bufs.wide(buf);
        for (k, v) in [frame.len() as u32, 1 << 31, at as u32, (at >> 32) as u32].into_iter().enumerate() {
            self.rings.w32(o + 4 * k, v);
        }
        fence(Ordering::SeqCst);
        self.tx_next = (self.tx_next + 1) % TX_N;
        if self.chip.new() {
            self.regs.w16(TX_FILLED + 2, self.tx_next as u16);
        } else {
            self.wr(TX_FILLED, (self.tx_next as u32) << 16);
        }
        true
    }
}

#[cfg(test)]
mod tests;
