//! NVIDIA's nForce network ports (MCP to MCP89), in the chipset of many PCs
//! from 2001 to 2010, for AMD's and Intel's processors. No interrupts:
//! `receive` is called from the timer. Tried on the model in the tests only:
//! QEMU has none.
//!
//! Its PHY is another maker's, which one depends on the board. It is used as
//! the firmware set it up: neither reset nor tuned, as what each board needs
//! is not known here. No pauses, no frames longer than the usual.
//!
//! Written after OpenBSD's and FreeBSD's if_nfe.c and if_nfereg.h, whose
//! notices are:
//!
//! Copyright (c) 2006 Shigeaki Tagashira <shigeaki@se.hiroshima-u.ac.jp>
//! Copyright (c) 2006, 2007 Damien Bergamini <damien.bergamini@free.fr>
//! Copyright (c) 2005, 2006 Jonathan Gray <jsg@openbsd.org>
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

use core::sync::atomic::{fence, Ordering};

use super::wires::{self, Speed};
use super::{is_card, Restarts, Stall};
use crate::device::{Dma, Regs};

/// How it describes a frame: 8 bytes, 8 with other bits, or 16.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ring {
    V1,
    V2,
    V3,
}

#[derive(Clone, Copy, Debug)]
pub struct Chip {
    device: u16,
    rev: u8,
}

/// Whether NVIDIA's PCI id `device` is one of these ports.
pub(super) fn known(device: u16) -> bool {
    matches!(
        device,
        0x01C3 | 0x0066 | 0x00D6 | 0x0086 | 0x008C | 0x00DF | 0x00E6 | 0x0056 | 0x0057 | 0x0037 | 0x0038 | 0x0268 | 0x0269
            | 0x0372 | 0x0373 | 0x03E5 | 0x03E6 | 0x03EE | 0x03EF | 0x0450..=0x0453 | 0x054C..=0x054F | 0x07DC..=0x07DF
            | 0x0760..=0x0763 | 0x0AB0..=0x0AB3 | 0x0D7D
    )
}

/// The chip with NVIDIA's PCI id `device` and this revision, if it is one.
pub fn chip(device: u16, rev: u8) -> Option<Chip> {
    known(device).then_some(Chip { device, rev })
}

impl Chip {
    fn ring(self) -> Ring {
        match self.device {
            0x01C3 | 0x0066 | 0x00D6 => Ring::V1,
            0x0086 | 0x008C | 0x00DF | 0x00E6 => Ring::V2,
            _ => Ring::V3,
        }
    }

    /// The firmware leaves its address back to front (up to the MCP55).
    fn backwards(self) -> bool {
        self.ring() != Ring::V3 || matches!(self.device, 0x0056 | 0x0057 | 0x0037 | 0x0038 | 0x0268 | 0x0269 | 0x0372 | 0x0373)
    }

    /// Parts of it may be asleep (from the MCP51 on).
    fn sleeper(self) -> bool {
        self.ring() == Ring::V3 && !matches!(self.device, 0x0056 | 0x0057 | 0x0037 | 0x0038)
    }

    /// It can send pauses: they have to be turned off.
    fn pauses(self) -> bool {
        matches!(self.device, 0x0372 | 0x0373 | 0x03E5..=0x03EF | 0x0450..=0x0453 | 0x054C..=0x054F | 0x07DC..=0x07DF)
    }
}

// Registers. (Only bits and values are known for many, not what they mean.)
const INT_STATUS: u64 = 0;
const INT_MASK: u64 = 4;
const SETUP_6: u64 = 8;
const INT_TIMER: u64 = 0xC;
const MAC_RESET: u64 = 0x3C;
const MISC: u64 = 0x80;
const TX_CONTROL: u64 = 0x84;
const FILTER: u64 = 0x8C;
const RX_SIZE: u64 = 0x90;
const RX_CONTROL: u64 = 0x94;
const SEED: u64 = 0x9C;
const SETUP_1: u64 = 0xA0;
const SETUP_2: u64 = 0xA4;
const ADDRESS: u64 = 0xA8;
const GROUP: u64 = 0xB0;
const GROUP_MASK: u64 = 0xB8;
const PHY_SIDE: u64 = 0xC0;
const TX_RING: u64 = 0x100;
const RX_RING: u64 = 0x104;
const RING_SIZES: u64 = 0x108;
const ORDER: u64 = 0x10C;
const LINK_SPEED: u64 = 0x110;
const CONTROL: u64 = 0x144;
const TX_RING_HIGH: u64 = 0x148;
const RX_RING_HIGH: u64 = 0x14C;
const TX_PAUSES: u64 = 0x170;
const PHY_STATUS: u64 = 0x180;
const SETUP_4: u64 = 0x184;
const STATUS: u64 = 0x188;
const PHY_CONTROL: u64 = 0x190;
const PHY_DATA: u64 = 0x194;
const WAKE: u64 = 0x200;
const POWER: u64 = 0x26C;
const TAGS: u64 = 0x300;
const POWER_2: u64 = 0x600;

const ON: u32 = 1;

// In CONTROL.
const KICK: u32 = 1;
const GO: u32 = 1 << 1;
const HOLD: u32 = 1 << 2;
const RESET: u32 = 1 << 4;

const PHY_BUSY: u32 = 1 << 15;
const PHY_WRITE: u32 = 1 << 10;
const PHY_ERROR: u32 = 1;

/// The address is not back to front.
const IN_ORDER: u32 = 1 << 15;

// The last word of a descriptor: its length, and above it these.
/// The card has it.
const OWNED: u32 = 1 << 31;
const RX_BAD: u32 = 1 << 30;
/// The frame's last (here: only) one, and one with a frame that came.
const LAST_1: u32 = 1 << 16;
const LAST_2: u32 = 1 << 29;
/// Good after all, with a byte too many.
const RX_FIX_1: u32 = 0x6004 << 16;
const RX_FIX_2: u32 = 0x4300 << 16;

const N: usize = 256;
/// Fewer buffers to send than places: the ring is never full.
const TX_BUFS: usize = 64;
/// The most a buffer takes, and how far apart they are.
const BUF: usize = 1536;
const STEP: usize = 2048;
/// The longest frame that is right, with a VLAN's tag.
const LONGEST: usize = 1518;

// The rings, in pages of their own.
const RX_AT: usize = 0;
const TX_AT: usize = 0x1000;
const RINGS: usize = 0x2000;

pub struct Nfe<R> {
    chip: Chip,
    regs: R,
    rings: Dma,
    rx_bufs: Dma,
    tx_bufs: Dma,
    /// The next frame to come, the next to send, and the first the card has
    /// not sent.
    came: usize,
    tx_next: usize,
    tx_sent: usize,
    mac: [u8; 6],
    /// Where its PHY is.
    phy: u32,
    gigabit: bool,
    link: Option<Speed>,
    /// It has to be started again: it lost its way.
    lost: bool,
    restarts: Restarts,
    stall: Stall,
}

impl<R: Regs> Nfe<R> {
    fn rd(&self, r: u64) -> u32 {
        self.regs.r32(r)
    }

    fn wr(&self, r: u64, v: u32) {
        self.regs.w32(r, v)
    }

    /// Starts the card. `last` is the address it had before a sleep, if any.
    /// `memory` gives so many zeroed frames in a row, and `bus_master` lets
    /// the card reach them, once it has forgotten the firmware's.
    pub fn start(
        chip: Chip,
        regs: R,
        last: [u8; 6],
        mut memory: impl FnMut(u64) -> Option<u64>,
        bus_master: impl FnOnce(),
    ) -> Option<Nfe<R>> {
        let mut c = Nfe {
            chip,
            regs,
            rings: Dma::new(&mut memory, RINGS)?,
            rx_bufs: Dma::new(&mut memory, N * STEP)?,
            tx_bufs: Dma::new(&mut memory, TX_BUFS * STEP)?,
            came: 0,
            tx_next: 0,
            tx_sent: 0,
            mac: [0; 6],
            phy: 0,
            gigabit: false,
            link: None,
            lost: false,
            restarts: Restarts::default(),
            stall: Stall::default(),
        };
        if c.rd(INT_STATUS) == u32::MAX {
            return None;
        }
        c.stop();
        c.power();
        // The last one first: `up` left it in order, where the firmware has
        // it back to front.
        c.mac = [last, c.address()].into_iter().find(|&m| is_card(m))?;
        c.phy = (0..32).find(|&at| c.phy_at(at, 1).is_some_and(wires::is_phy))?;
        c.gigabit = c.phy(1)? & 1 << 8 != 0 && c.phy(15)? & 0b11 << 12 != 0;
        c.reset();
        bus_master();
        c.up().then_some(c)
    }

    /// Nothing goes in or out any more.
    fn stop(&self) {
        self.wr(TX_CONTROL, 0);
        self.wr(RX_CONTROL, 0);
        self.wr(INT_MASK, 0);
        // Nothing says when it is: as long as a frame takes at 10 Mb/s.
        self.regs.delay(1300);
    }

    /// All of it awake.
    fn power(&self) {
        if !self.chip.sleeper() {
            return;
        }
        self.wr(CONTROL, RESET | HOLD);
        self.wr(MAC_RESET, 0xF3);
        self.regs.delay(100);
        self.wr(MAC_RESET, 0);
        self.regs.delay(100);
        self.wr(CONTROL, HOLD);
        let late = matches!(self.chip.device, 0x0268 | 0x0269) && self.chip.rev >= 0xA3;
        self.wr(POWER_2, self.rd(POWER_2) & !0xF11 | late as u32);
    }

    fn address(&self) -> [u8; 6] {
        let (low, high) = (self.rd(ADDRESS).to_le_bytes(), self.rd(ADDRESS + 4).to_le_bytes());
        let m = [low[0], low[1], low[2], low[3], high[0], high[1]];
        if self.chip.backwards() && self.rd(ORDER) & IN_ORDER == 0 {
            let [a, b, c, d, e, f] = m;
            return [f, e, d, c, b, a];
        }
        m
    }

    /// How it reads its rings.
    fn control(&self) -> u32 {
        match self.chip.ring() {
            Ring::V1 => 0,
            Ring::V2 => 0x2100,
            Ring::V3 => 0x2200,
        }
    }

    /// It forgets its rings.
    fn reset(&self) {
        self.wr(ORDER, if self.chip.backwards() { self.rd(ORDER) & IN_ORDER } else { IN_ORDER });
        self.wr(STATUS, 0);
        if self.chip.pauses() {
            self.wr(TX_PAUSES, 0x1FF_0080);
        }
        self.wr(CONTROL, RESET | HOLD | self.control());
        self.regs.delay(10);
        self.wr(CONTROL, HOLD | self.control());
    }

    /// Where the last word of descriptor `i` is.
    fn last(&self, ring: usize, i: usize) -> usize {
        ring + if self.chip.ring() == Ring::V3 { 16 * i + 12 } else { 8 * i + 4 }
    }

    /// Gives the card descriptor `i`: `at` is its buffer.
    fn give(&self, ring: usize, i: usize, at: u64, what: u32) {
        let o = self.last(ring, i);
        if self.chip.ring() == Ring::V3 {
            self.rings.w32(o - 12, (at >> 32) as u32);
            self.rings.w32(o - 8, at as u32);
            // No VLAN's tag.
            self.rings.w32(o - 4, 0);
        } else {
            self.rings.w32(o - 4, at as u32);
        }
        fence(Ordering::SeqCst);
        self.rings.w32(o, OWNED | what);
    }

    fn offer(&self, i: usize) {
        self.give(RX_AT, i, self.rx_bufs.wide(i * STEP), BUF as u32);
    }

    /// Everything after a reset: empty rings, all of the card's settings,
    /// and the PHY looking for a link. False if the PHY does not answer.
    fn up(&mut self) -> bool {
        (self.link, self.lost) = (None, true);
        (self.came, self.tx_next, self.tx_sent) = (0, 0, 0);
        for i in 0..N {
            self.offer(i);
            self.rings.w32(self.last(TX_AT, i), 0);
        }
        fence(Ordering::SeqCst);
        self.wr(TAGS, 0);
        self.wr(SETUP_6, 0);
        let [a, b, c, d, e, f] = self.mac;
        self.wr(ADDRESS + 4, u32::from_le_bytes([e, f, 0, 0]));
        self.wr(ADDRESS, u32::from_le_bytes([a, b, c, d]));
        for (low, high, at) in [(RX_RING, RX_RING_HIGH, RX_AT), (TX_RING, TX_RING_HIGH, TX_AT)] {
            self.wr(high, (self.rings.wide(at) >> 32) as u32);
            self.wr(low, self.rings.at(at));
        }
        self.wr(RING_SIZES, (N as u32 - 1) << 16 | (N as u32 - 1));
        self.wr(RX_SIZE, BUF as u32);
        // Awake.
        self.wr(POWER, self.rd(POWER) | 1 << 15);
        self.regs.delay(10);
        self.wr(POWER, self.rd(POWER) | 1 << 8);
        self.wr(INT_TIMER, 12);
        self.wr(SETUP_1, 0x16_070F);
        self.wr(SETUP_2, 0x16);
        self.wr(SETUP_6, 3);
        self.wr(STATUS, self.phy << 24 | 0x14_0000);
        self.wr(SETUP_4, 8);
        self.wr(WAKE, 0);
        self.wr(CONTROL, self.control());
        self.regs.delay(10);
        self.wr(CONTROL, GO | self.control());
        // Frames to it, and to all groups (IPv6 is found that way).
        for (r, v) in [(GROUP, 1), (GROUP + 4, 0), (GROUP_MASK, 0), (GROUP_MASK + 4, 0), (FILTER, 0x7F_0000 | 1 << 5)] {
            self.wr(r, v);
        }
        self.wr(PHY_STATUS, 0xF);
        self.wr(INT_STATUS, self.rd(INT_STATUS));
        self.lost = self.negotiate().is_none();
        !self.lost
    }

    /// Register `reg` of the PHY at `at`, if there is one that answers.
    fn phy_at(&self, at: u32, reg: u32) -> Option<u16> {
        self.mdio(at << 5 | reg)?;
        (self.rd(PHY_STATUS) & PHY_ERROR == 0).then(|| self.rd(PHY_DATA) as u16)
    }

    fn phy(&self, reg: u32) -> Option<u16> {
        self.phy_at(self.phy, reg)
    }

    fn phy_write(&self, reg: u32, v: u16) -> Option<()> {
        self.wr(PHY_DATA, v as u32);
        self.mdio(PHY_WRITE | self.phy << 5 | reg)
    }

    fn mdio(&self, op: u32) -> Option<()> {
        self.wr(PHY_STATUS, 0xF);
        if self.rd(PHY_CONTROL) & PHY_BUSY != 0 {
            self.wr(PHY_CONTROL, PHY_BUSY);
            self.regs.delay(100);
        }
        self.wr(PHY_CONTROL, op);
        self.regs.delay(100);
        self.regs.until(5000, || self.rd(PHY_CONTROL) & PHY_BUSY == 0).then_some(())
    }

    /// The PHY awake, and offering all the card can do: no gigabit one way
    /// at a time.
    fn negotiate(&self) -> Option<()> {
        self.phy(1)?;
        self.phy_write(4, 0x1E1)?;
        if self.gigabit {
            self.phy_write(9, 1 << 9)?;
        }
        self.phy_write(0, 1 << 12 | 1 << 9)
    }

    /// The speed and the duplex both ends agreed on, if there is a link;
    /// None if the PHY does not answer.
    fn speed(&self) -> Option<Option<Speed>> {
        // It says once that the link was lost, then how it is.
        self.phy(1)?;
        let status = self.phy(1)?;
        if !wires::link(status) || status & 1 << 5 == 0 {
            return Some(None);
        }
        let (ours, theirs) = if self.gigabit { (self.phy(9)?, self.phy(10)?) } else { (0, 0) };
        Some(wires::agreed(self.phy(4)?, self.phy(5)?, ours, theirs))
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
        let gone = self.rd(INT_STATUS) == u32::MAX;
        if self.lost || self.stall.stuck(waits, self.tx_sent) {
            (self.link, self.lost) = (None, true);
            if self.restarts.again() && !gone {
                self.stop();
                self.power();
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
        if waits {
            // In case it missed that there is something to send.
            self.wr(CONTROL, KICK | self.control());
        }
        if now != self.link {
            self.link = now;
            self.wr(TX_CONTROL, 0);
            self.wr(RX_CONTROL, 0);
            if let Some(speed) = now {
                self.follow(speed);
                self.wr(TX_CONTROL, ON);
                self.wr(RX_CONTROL, ON);
            }
        }
        now.is_some()
    }

    /// The card at the PHY's speed.
    fn follow(&self, speed: Speed) {
        let (mut side, seed, link) = match speed.mbit {
            1000 => (1 << 1, 0x7400, 0x32),
            100 => (1 << 0, 0x2D00, 0x64),
            _ => (0, 0x7F00, 0x3E8),
        };
        let mut misc = 0x3B_0F3C;
        if !speed.full {
            side |= 1 << 8;
            misc |= 1 << 1;
        }
        let v = self.rd(PHY_SIDE) & !(1 << 8 | 0b11) | side;
        self.wr(SETUP_1, match speed.mbit {
            _ if v & 1 << 28 == 0 => 0x15_050F,
            1000 => 0x14_050F,
            _ => 0x16_070F,
        });
        self.wr(SEED, self.rd(SEED) & !0x3_FF00 | seed);
        self.wr(PHY_SIDE, v);
        self.wr(MISC, misc);
        self.wr(LINK_SPEED, 1 << 16 | link);
    }

    /// Hands each frame received since the last call to `f`, at most a
    /// ring of them.
    pub fn receive(&mut self, mut f: impl FnMut(&[u8])) {
        if self.lost {
            return;
        }
        for _ in 0..N {
            let what = self.rings.r32(self.last(RX_AT, self.came));
            if what & OWNED != 0 {
                break;
            }
            // The frame is read only after the card says it is there.
            fence(Ordering::Acquire);
            if let Some(len) = self.rx_len(what) {
                f(self.rx_bufs.bytes(self.came * STEP, len));
            }
            self.offer(self.came);
            self.came = (self.came + 1) % N;
        }
    }

    /// The length of the frame, if what came is a good one.
    fn rx_len(&self, what: u32) -> Option<usize> {
        let (last, fix) = if self.chip.ring() == Ring::V1 { (LAST_1, RX_FIX_1) } else { (LAST_2, RX_FIX_2) };
        let fixed = what & fix == fix;
        if what & last == 0 || what & RX_BAD != 0 && !fixed {
            return None;
        }
        let len = (what as usize & 0x3FFF).checked_sub(fixed as usize)?;
        (14..=LONGEST).contains(&len).then_some(len)
    }

    /// Sees what the card has sent.
    fn reap(&mut self) {
        while self.tx_sent != self.tx_next && self.rings.r32(self.last(TX_AT, self.tx_sent)) & OWNED == 0 {
            self.tx_sent = (self.tx_sent + 1) % N;
        }
    }

    pub fn has_room(&mut self) -> bool {
        self.reap();
        !self.lost && (self.tx_next + N - self.tx_sent) % N < TX_BUFS
    }

    /// Queues one frame; false if the ring is full or it is too long.
    pub fn send(&mut self, frame: &[u8]) -> bool {
        if !self.has_room() || frame.len() > BUF || frame.is_empty() {
            return false;
        }
        let buf = self.tx_next % TX_BUFS * STEP;
        self.tx_bufs.put(buf, frame);
        let last = if self.chip.ring() == Ring::V1 { LAST_1 } else { LAST_2 };
        self.give(TX_AT, self.tx_next, self.tx_bufs.wide(buf), last | (frame.len() as u32 - 1));
        fence(Ordering::SeqCst);
        self.tx_next = (self.tx_next + 1) % N;
        self.wr(CONTROL, KICK | self.control());
        true
    }
}

#[cfg(test)]
mod tests;
