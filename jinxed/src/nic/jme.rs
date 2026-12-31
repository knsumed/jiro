//! JMicron's JMC250 (gigabit) and JMC260 (100 Mb/s) network ports, on PC
//! boards and in laptops from 2008 on. No interrupts: `receive` is called
//! from the timer. Tried on the model in the tests only: QEMU has none.
//!
//! No pauses, no frames longer than the usual, no gigabit one way at a time.
//!
//! Written after FreeBSD's and OpenBSD's if_jme.c, if_jmereg.h and (for the
//! PHY) jmphy.c, whose notice is:
//!
//! Copyright (c) 2008, Pyun YongHyeon <yongari@FreeBSD.org>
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

use super::bge::Config;
use super::wires::{self, Speed};
use super::{is_card, Restarts, Stall};
use crate::device::{Dma, Regs};

/// Whether it is one: its PCI ids.
pub fn is_jmc(vendor: u16, device: u16) -> bool {
    vendor == 0x197B && matches!(device, 0x0250 | SLOW)
}

/// The JMC260, without gigabit.
const SLOW: u16 = 0x0260;

// Registers.
const TX_CONTROL: u64 = 0;
const TX_RING: u64 = 4;
const TX_COUNT: u64 = 0xC;
const TX_MAC: u64 = 0x14;
const TX_PAUSES: u64 = 0x18;
const TX_RETRIES: u64 = 0x1C;
const RX_CONTROL: u64 = 0x20;
const RX_RING: u64 = 0x24;
const RX_COUNT: u64 = 0x2C;
const RX_MAC: u64 = 0x34;
const ADDRESS: u64 = 0x38;
const GROUPS: u64 = 0x40;
const MDIO: u64 = 0x50;
const HOST: u64 = 0x54;
const WAKE: u64 = 0x60;
const PHY_POWER: u64 = 0x424;
const EEPROM_STATUS: u64 = 0x440;
const EEPROM: u64 = 0x444;
const GENERAL_0: u64 = 0x808;
const GENERAL_1: u64 = 0x80C;
const INT_STATUS: u64 = 0x820;
const INT_OFF: u64 = 0x82C;
const RX_TIMES: u64 = 0x830;
const TX_TIMES: u64 = 0x840;
const CHIP: u64 = 0x844;
const COPY: u64 = 0x848;
const RX_GAPS: u64 = 0x850;
const TX_GAPS: u64 = 0x858;
const TIMER_1: u64 = 0x870;
const TIMER_2: u64 = 0x874;
const SPREAD: u64 = 0xC00;

// Its PCI registers.
const FUSES: u8 = 0xB8;
const FUSES_2: u8 = 0xBC;
const PCI_POWER: u8 = 0xE4;

/// In RX_CONTROL and TX_CONTROL; then: go on with the ring.
const ON: u32 = 1;
const RX_GO: u32 = 1 << 2;
const TX_GO: u32 = 1 << 8;
/// Of INT_STATUS: no buffer was left.
const RX_EMPTY: u32 = 1 << 12;
const HOST_RESET: u32 = 1 << 30;
/// Of GENERAL_1, for the later chips and the first JMC250 sold.
const RX_CLOCK_OFF: u32 = 1 << 26;
const HALF_FIX: u32 = 1 << 5;
const MDIO_GO: u32 = 1 << 4;
const MDIO_WRITE: u32 = 1 << 5;
const EEPROM_GO: u32 = 1 << 4;
/// The FUSES have the address: loaded, not wrong.
const LOADED: u32 = 1;
const LOAD_BAD: u32 = 1 << 16;
const LOAD_GO: u32 = 1 << 27;

// Descriptors: 4 words.
const OWNED: u32 = 1 << 31;
const WIDE: u32 = 1 << 29;
/// (Without it, it may not tell.)
const TELL: u32 = 1 << 30;
/// Of what came, in the second word: it is there.
const CAME: u32 = 1 << 31;
/// Before each frame that came.
const PAD: usize = 10;

const N: usize = 256;
/// A frame to send takes two descriptors.
const TX_BUFS: usize = 64;
/// The most a buffer to send takes, and how far apart they all are.
const BUF: usize = 1536;
const STEP: usize = 2048;
/// The longest frame that is right, with a VLAN's tag.
const LONGEST: usize = 1518;

// The rings, in pages of their own.
const RX_AT: usize = 0;
const TX_AT: usize = 0x1000;
const RINGS: usize = 0x2000;

pub struct Jme<R, C> {
    regs: R,
    config: C,
    /// Its mask: 2 and later have clocks to turn on, 5 and later fuses.
    mask: u8,
    /// The first JMC250 sold, with two faults.
    first: bool,
    gigabit: bool,
    /// TX_CONTROL and RX_CONTROL, off: they are slow to read.
    tx_control: u32,
    rx_control: u32,
    rings: Dma,
    rx_bufs: Dma,
    tx_bufs: Dma,
    /// The next frame to come, the next descriptor to send, and the first
    /// the card has not sent.
    came: usize,
    tx_next: usize,
    tx_sent: usize,
    mac: [u8; 6],
    /// Where its PHY is.
    phy: u32,
    link: Option<Speed>,
    /// It has to be started again: it lost its way.
    lost: bool,
    restarts: Restarts,
    stall: Stall,
}

impl<R: Regs, C: Config> Jme<R, C> {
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

    /// Starts the card. `express` is where its PCI Express capability is (0:
    /// none), `last` the address it had before a sleep, if any. `memory`
    /// gives so many zeroed frames in a row, and `bus_master` lets the card
    /// reach them, once it has forgotten the firmware's.
    pub fn start(
        device: u16,
        regs: R,
        config: C,
        express: u8,
        last: [u8; 6],
        mut memory: impl FnMut(u64) -> Option<u64>,
        bus_master: impl FnOnce(),
    ) -> Option<Jme<R, C>> {
        let chip = regs.r32(CHIP);
        let rev = (chip >> 8) as u8;
        // Taken off the bus, or a prototype.
        if rev == 0xFF || chip >> 16 != 0 {
            return None;
        }
        let mask = rev & 0xF;
        // The most it reads at once, as the bus allows it.
        let reads = if express != 0 { (config.get(express + 8) >> 12 & 7).min(2) + 1 } else { 3 };
        // Of its buffer of 4 KiB, later ones can wait for less.
        let wait = if mask >= 2 { 0 } else { 0x0C00_0000 };
        let mut c = Jme {
            regs,
            config,
            mask,
            first: device != SLOW && rev == 0x11,
            gigabit: device != SLOW,
            tx_control: 0xC0 | reads << 4 | 1 << 2,
            rx_control: 0x3000_0000 | wait | 0x0300_0000 | 0x800,
            rings: Dma::new(&mut memory, RINGS)?,
            rx_bufs: Dma::new(&mut memory, N * STEP)?,
            tx_bufs: Dma::new(&mut memory, TX_BUFS * STEP)?,
            came: 0,
            tx_next: 0,
            tx_sent: 0,
            mac: [0; 6],
            phy: 0,
            link: None,
            lost: false,
            restarts: Restarts::default(),
            stall: Stall::default(),
        };
        c.reset();
        c.mac = c.address(last)?;
        c.phy = c.rd(GENERAL_0) & 0x1F;
        c.phy_reset()?;
        bus_master();
        c.up().then_some(c)
    }

    /// Its address. One in fuses is never written: that would be for good.
    fn address(&self, last: [u8; 6]) -> Option<[u8; 6]> {
        let known = if self.mask >= 5 {
            self.load_fuses();
            None
        } else {
            self.eeprom().filter(|&m| is_card(m))
        };
        let (low, high) = (self.rd(ADDRESS).to_le_bytes(), self.rd(ADDRESS + 4).to_le_bytes());
        let now = [low[0], low[1], low[2], low[3], high[0], high[1]];
        let last = if self.mask >= 5 { [0; 6] } else { last };
        known.or_else(|| [now, last].into_iter().find(|&m| is_card(m)))
    }

    /// The address from its fuses to its registers again.
    fn load_fuses(&self) {
        let loaded = |v: u32| v & (LOADED | LOAD_BAD) == LOADED;
        if !loaded(self.config.get(FUSES)) {
            return;
        }
        let v = self.config.get(FUSES_2);
        self.config.set(FUSES_2, v | 1 << 15);
        self.config.set(FUSES_2, v & !(1 << 15));
        self.config.set(FUSES, self.config.get(FUSES) & !(0b11 << 25) | 1 << 25 | LOAD_GO);
        self.regs.delay(110);
        self.regs.until(200, || {
            let v = self.config.get(FUSES);
            loaded(v) && v & LOAD_GO == 0
        });
    }

    /// The address its EEPROM has: a list of values for its registers.
    fn eeprom(&self) -> Option<[u8; 6]> {
        if self.rd(EEPROM_STATUS) & 1 << 5 == 0 || self.eeprom_byte(0)? != 0x55 || self.eeprom_byte(1)? != 0xAA {
            return None;
        }
        let (mut mac, mut found) = ([0; 6], 0);
        for at in (2..0xFF - 2).step_by(3) {
            let what = self.eeprom_byte(at)?;
            // For this function's registers.
            if what & 0x7F == 1 {
                let i = self.eeprom_byte(at + 1)?.wrapping_sub(ADDRESS as u8) as usize;
                if i < 6 {
                    mac[i] = self.eeprom_byte(at + 2)?;
                    found |= 1 << i;
                }
            }
            if found == 0x3F {
                return Some(mac);
            }
            if what & 0x80 != 0 {
                break;
            }
        }
        None
    }

    fn eeprom_byte(&self, at: u8) -> Option<u8> {
        self.regs.until(1000, || self.rd(EEPROM_STATUS) & 0xF == 0).then_some(())?;
        self.wr(EEPROM, (at as u32) << 8 | 1 << 5 | EEPROM_GO);
        self.regs.until(1000, || self.rd(EEPROM) & EEPROM_GO == 0).then(|| (self.rd(EEPROM) >> 24) as u8)
    }

    /// Nothing goes in or out any more, and it starts from the first
    /// descriptors again.
    fn stop(&self) {
        for r in [RX_CONTROL, TX_CONTROL] {
            if self.rd(r) & ON != 0 {
                self.set(r, ON, 0);
                self.regs.until(1000, || self.rd(r) & ON == 0);
            }
        }
    }

    fn reset(&self) {
        self.wr(INT_OFF, !0);
        self.wr(INT_STATUS, !0);
        // It tells nothing in memory but in the rings.
        self.set(COPY + 4, 1, 0);
        self.stop();
        self.wr(HOST, HOST_RESET);
        self.rd(HOST);
        self.regs.delay(10);
        if self.mask >= 2 {
            // Its clocks to send (HOST) and to receive, in step again: off
            // but for a moment, until there is a link.
            self.set(GENERAL_1, 0, RX_CLOCK_OFF);
            self.rd(GENERAL_1);
            self.wr(HOST, 0);
            self.rd(HOST);
            self.set(GENERAL_1, RX_CLOCK_OFF, 0);
            self.rd(GENERAL_1);
            self.set(GENERAL_1, 0, RX_CLOCK_OFF);
        }
        self.wr(HOST, 0);
        self.rd(HOST);
        self.regs.delay(10);
    }

    /// Empty rings, from the first descriptors on.
    fn empty(&mut self) {
        (self.came, self.tx_next, self.tx_sent) = (0, 0, 0);
        for i in 0..N {
            self.offer(i);
            self.rings.w32(TX_AT + 16 * i, 0);
        }
        fence(Ordering::SeqCst);
    }

    /// Tells the card where the rings are.
    fn show_rings(&self) {
        for (r, at) in [(TX_RING, TX_AT), (RX_RING, RX_AT)] {
            self.wr(r + 4, (self.rings.wide(at) >> 32) as u32);
            self.wr(r, self.rings.at(at));
        }
    }

    /// Buffer `i`, for the card to fill.
    fn offer(&self, i: usize) {
        let (o, at) = (RX_AT + 16 * i, self.rx_bufs.wide(i * STEP));
        self.rings.w32(o + 4, STEP as u32);
        self.rings.w32(o + 8, (at >> 32) as u32);
        self.rings.w32(o + 12, at as u32);
        fence(Ordering::SeqCst);
        self.rings.w32(o, OWNED | TELL | WIDE);
    }

    /// Everything after a reset: empty rings, all of the card's settings,
    /// and the PHY looking for a link. False if the PHY does not answer.
    fn up(&mut self) -> bool {
        (self.link, self.lost) = (None, true);
        if self.mask < 5 {
            let [a, b, c, d, e, f] = self.mac;
            self.wr(ADDRESS, u32::from_le_bytes([a, b, c, d]));
            self.wr(ADDRESS + 4, u32::from_le_bytes([e, f, 0, 0]));
        }
        self.wr(TX_CONTROL, self.tx_control);
        self.wr(TX_COUNT, N as u32);
        // The gaps between frames, whole frames only, their CRC, and none
        // too short.
        self.wr(TX_MAC, 0x6000_0000 | 1 << 5 | 0x300 | 0b11);
        self.wr(RX_CONTROL, self.rx_control);
        self.wr(RX_COUNT, N as u32);
        self.empty();
        self.show_rings();
        // Frames to it, to all, and to all groups (IPv6 is found that way);
        // VLAN tags stay in them. PAD bytes before each.
        self.wr(GROUPS, !0);
        self.wr(GROUPS + 4, !0);
        self.wr(RX_MAC, 1 << 10 | 1 << 8 | 1 << 7 | 1 << 1);
        // It wakes nobody up.
        self.set(WAKE, 0xFFFF, 0);
        // Times in microseconds, copies of its state off.
        self.set(GENERAL_0, 0x300 | 1 << 18 | 1 << 5 | 0x1F, 0xFF00_0200 | self.phy);
        self.wr(TX_TIMES, 100 << 16 | 8 << 8 | 1);
        self.wr(RX_TIMES, 100 << 16 | 2 << 8);
        if self.mask >= 5 {
            self.wr(RX_GAPS, 100 << 8 | 100);
            self.wr(TX_GAPS, 100 << 8 | 100);
        }
        for r in [COPY, COPY + 4, TIMER_1, TIMER_2, SPREAD] {
            self.wr(r, 0);
        }
        self.wr(TX_RETRIES, 8192 << 8);
        self.wr(INT_STATUS, !0);
        self.lost = self.negotiate().is_none();
        !self.lost
    }

    fn mdio(&self, op: u32) -> Option<u16> {
        self.wr(MDIO, op | MDIO_GO | self.phy << 6);
        self.regs.delay(1);
        self.regs.until(1000, || self.rd(MDIO) & MDIO_GO == 0).then(|| (self.rd(MDIO) >> 16) as u16)
    }

    fn phy(&self, reg: u32) -> Option<u16> {
        self.mdio(reg << 11)
    }

    fn phy_write(&self, reg: u32, v: u16) -> Option<()> {
        self.mdio((v as u32) << 16 | reg << 11 | MDIO_WRITE).map(|_| ())
    }

    /// The PHY awake, and set up as its maker has it; None if it does not
    /// answer.
    fn phy_reset(&self) -> Option<()> {
        self.phy_write(0, self.phy(0)? & !(1 << 11))?;
        if self.mask >= 5 {
            self.set(PHY_POWER, 0xF, 0);
            self.config.set(PCI_POWER, self.config.get(PCI_POWER) & !0xC000);
        }
        // No sleep.
        self.phy_write(26, self.phy(26)? & !(1 << 12))?;
        self.phy_write(0, 1 << 15 | 1 << 12)?;
        self.regs.until(1000, || self.phy(0).is_none_or(|v| v & 1 << 15 == 0));
        if self.mask >= 5 {
            // It measures its own parts, in a test mode.
            let part = |clear: u16, set: u16| {
                self.phy_write(30, 0x4032)?;
                self.phy_write(31, self.phy(31)? & !clear | set)?;
                self.phy_write(30, 0x8032)
            };
            let v = self.phy(9)? & !0xE000;
            self.phy_write(9, v | 0x2000)?;
            part(1 << 1, 1 << 4 | 1)?;
            self.regs.delay(20_000);
            part(1 << 4 | 0b11, 0)?;
            self.phy_write(9, v)?;
        }
        wires::is_phy(self.phy(1)?).then_some(())
    }

    /// Offers all it can do to the other end, but pauses and a gigabit one
    /// way at a time.
    fn negotiate(&self) -> Option<()> {
        let v = self.phy(0)?;
        if self.gigabit {
            self.phy_write(9, 1 << 9)?;
        }
        self.phy_write(4, 0x1E1)?;
        self.phy_write(0, v | 1 << 12 | 1 << 9)
    }

    /// The speed and the duplex both ends agreed on, if there is a link;
    /// None if the PHY does not answer.
    fn speed(&self) -> Option<Option<Speed>> {
        let v = self.phy(17)?;
        let up = v & 1 << 10 != 0;
        Some(wires::speed_of_17(v).filter(|s| up && (s.mbit < 1000 || self.gigabit)))
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    /// Whether there is a link; the card follows it, and is started again if
    /// it lost its way.
    pub fn link(&mut self) -> bool {
        self.reap();
        let waits = self.link.is_some() && self.tx_sent != self.tx_next;
        // Off the bus, all of it is ones.
        let gone = self.rd(CHIP) == u32::MAX;
        if self.lost || self.stall.stuck(waits, self.tx_sent) {
            (self.link, self.lost) = (None, true);
            if self.restarts.again() && !gone {
                self.reset();
                self.up();
            }
            return false;
        }
        let Some(now) = self.speed().filter(|_| !gone) else {
            (self.link, self.lost) = (None, true);
            return false;
        };
        self.restarts.fine();
        if now != self.link {
            self.link = now;
            // It starts from the first descriptors after this: so do we.
            self.stop();
            self.empty();
            if let Some(speed) = now {
                self.follow(speed);
            }
        } else if waits {
            // In case it missed that there is something to send.
            self.wr(TX_CONTROL, self.tx_control | ON | TX_GO);
        }
        now.is_some()
    }

    /// The card at the PHY's speed, and on.
    fn follow(&self, speed: Speed) {
        self.wr(HOST, HOST_RESET);
        self.regs.delay(10);
        self.wr(HOST, 0);
        // The speed, then clocks for it.
        let (mut host, clocks) = match speed.mbit {
            1000 => (0b11 << 4, 1 << 22 | 1 << 20),
            100 => (0b10 << 4, 1 << 23 | 1 << 21),
            _ => (0b01 << 4, 1 << 23 | 1 << 21),
        };
        if self.mask >= 2 {
            host |= clocks;
        }
        // When both ends talk at once: noticed, and tried again.
        const TX_BOTH: u32 = 0b111 << 2;
        const RX_BOTH: u32 = 1 << 5;
        const RETRIES: u32 = 1 << 31 | 1 << 7;
        let half = |bits| if speed.full { (bits, 0) } else { (0, bits) };
        if speed.full {
            host |= 1 << 6;
        }
        let (clear, set) = half(RETRIES);
        self.set(TX_RETRIES, clear, set);
        if self.first {
            let (clear, set) = half(HALF_FIX);
            self.set(GENERAL_1, clear, set);
            // More room on the way to the PHY, or CRCs go wrong.
            self.phy_write(27, if speed.mbit == 100 { 0 } else { 4 });
        }
        self.wr(HOST, host);
        let (clear, set) = half(RX_BOTH);
        self.set(RX_MAC, clear | 1 << 3, set);
        let (clear, set) = half(TX_BOTH);
        self.set(TX_MAC, clear | 0b11 << 6, set);
        self.set(TX_PAUSES, 1, 0);
        self.wr(RX_CONTROL, self.rx_control);
        self.wr(TX_CONTROL, self.tx_control);
        // The rings again: the reset may have forgotten them.
        self.show_rings();
        self.wr(RX_CONTROL, self.rx_control | ON | RX_GO);
        self.wr(TX_CONTROL, self.tx_control | ON);
        if self.mask >= 2 {
            self.set(GENERAL_1, RX_CLOCK_OFF, 0);
        }
    }

    /// Hands each frame received since the last call to `f`, at most a
    /// ring of them.
    pub fn receive(&mut self, mut f: impl FnMut(&[u8])) {
        if self.lost || self.link.is_none() {
            return;
        }
        let status = self.rd(INT_STATUS);
        if status == u32::MAX {
            return;
        }
        self.wr(INT_STATUS, status);
        let mut left = N;
        while left > 0 {
            let o = RX_AT + 16 * self.came;
            if self.rings.r32(o) & OWNED != 0 {
                break;
            }
            // The rest is read only after the card says it is there.
            fence(Ordering::Acquire);
            let what = self.rings.r32(o + 4);
            // A longer one takes more buffers. If the two do not agree, it is
            // still writing.
            let n = (what >> 24 & 0x7F) as usize;
            if what & CAME == 0 || n == 0 || n > left || n != (what as usize & 0xFFFF).div_ceil(STEP) {
                break;
            }
            // (Both with PAD.)
            let len = (what as usize & 0xFFFF).wrapping_sub(PAD);
            if n == 1 && what & 0xFF_0000 == 0 && (14..=LONGEST).contains(&len) {
                f(self.rx_bufs.bytes(self.came * STEP + PAD, len));
            }
            for _ in 0..n {
                self.offer(self.came);
                self.came = (self.came + 1) % N;
            }
            left -= n;
        }
        // (Maybe it does not say so with its interrupts off.)
        if status & RX_EMPTY != 0 || left == 0 {
            fence(Ordering::SeqCst);
            self.wr(RX_CONTROL, self.rx_control | ON | RX_GO);
        }
    }

    /// Sees what the card has sent: it only says so in a frame's first
    /// descriptor.
    fn reap(&mut self) {
        while self.tx_sent != self.tx_next && self.rings.r32(TX_AT + 16 * self.tx_sent) & OWNED == 0 {
            self.rings.w32(TX_AT + 16 * (self.tx_sent + 1), 0);
            self.tx_sent = (self.tx_sent + 2) % N;
        }
    }

    /// (With no link its rings are not on, and are emptied before they are.)
    pub fn has_room(&mut self) -> bool {
        self.reap();
        !self.lost && self.link.is_some() && (self.tx_next + N - self.tx_sent) % N < 2 * TX_BUFS
    }

    /// Queues one frame; false if the ring is full or it is too long.
    pub fn send(&mut self, frame: &[u8]) -> bool {
        if !self.has_room() || frame.len() > BUF || frame.is_empty() {
            return false;
        }
        let (o, buf) = (TX_AT + 16 * self.tx_next, self.tx_next / 2 % TX_BUFS * STEP);
        self.tx_bufs.put(buf, frame);
        let (at, len) = (self.tx_bufs.wide(buf), frame.len() as u32);
        for (k, v) in [(4, 0), (8, len), (12, 0), (20, len), (24, (at >> 32) as u32), (28, at as u32), (16, OWNED | WIDE)] {
            self.rings.w32(o + k, v);
        }
        fence(Ordering::SeqCst);
        self.rings.w32(o, OWNED | TELL);
        fence(Ordering::SeqCst);
        self.tx_next = (self.tx_next + 2) % N;
        self.wr(TX_CONTROL, self.tx_control | ON | TX_GO);
        true
    }
}

#[cfg(test)]
mod tests;
