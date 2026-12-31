//! VIA's Velocity gigabit network ports (VT6120, VT6122, VT6130, on PCI and
//! PCI Express): boards with VIA's chips and cards from 2003 on. No
//! interrupts: `receive` is called from the timer. Tried on the model in the
//! tests only: QEMU has none.
//!
//! It looks at its PHY by itself, and takes the speed and the duplex from
//! there. No pauses, no VLANs, no frames longer than the usual.
//!
//! Written after FreeBSD's and OpenBSD's if_vge.c, if_vgereg.h and (for the
//! PHY) ciphy.c, whose notice is:
//!
//! Copyright (c) 2004
//!    Bill Paul <wpaul@windriver.com>.  All rights reserved.
//!
//! Redistribution and use in source and binary forms, with or without
//! modification, are permitted provided that the following conditions
//! are met:
//! 1. Redistributions of source code must retain the above copyright
//!    notice, this list of conditions and the following disclaimer.
//! 2. Redistributions in binary form must reproduce the above copyright
//!    notice, this list of conditions and the following disclaimer in the
//!    documentation and/or other materials provided with the distribution.
//! 3. All advertising materials mentioning features or use of this software
//!    must display the following acknowledgement:
//!    This product includes software developed by Bill Paul.
//! 4. Neither the name of the author nor the names of any co-contributors
//!    may be used to endorse or promote products derived from this software
//!    without specific prior written permission.
//!
//! THIS SOFTWARE IS PROVIDED BY Bill Paul AND CONTRIBUTORS ``AS IS'' AND
//! ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
//! IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
//! ARE DISCLAIMED.  IN NO EVENT SHALL Bill Paul OR THE VOICES IN HIS HEAD
//! BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR
//! CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
//! SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
//! INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN
//! CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
//! ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF
//! THE POSSIBILITY OF SUCH DAMAGE.

use core::sync::atomic::{fence, Ordering};

use super::wires::{self, Speed};
use super::{is_card, Restarts, Stall};
use crate::device::{Dma, Regs};

/// Whether it is one: its PCI ids.
pub fn is_velocity(vendor: u16, device: u16) -> bool {
    (vendor, device) == (0x1106, 0x3119)
}

// Registers. Ones set bits in those of COMMAND and of the queues, and clear
// them in their UNDO.
const ADDRESS: u64 = 0;
const RX_FILTER: u64 = 6;
const COMMAND: u64 = 8;
const COMMAND_1: u64 = 9;
const COMMAND_3: u64 = 0xB;
const UNDO: u64 = 0xC;
const UNDO_2: u64 = 0xE;
const UNDO_3: u64 = 0xF;
const GROUPS: u64 = 0x10;
const RINGS_HIGH: u64 = 0x18;
const INT_STATUS: u64 = 0x24;
const INT_MASK: u64 = 0x28;
const TX_QUEUE: u64 = 0x30;
const RX_QUEUE: u64 = 0x32;
const TX_QUEUE_UNDO: u64 = 0x34;
const RX_QUEUE_UNDO: u64 = 0x36;
const RX_RING: u64 = 0x38;
const TX_RING: u64 = 0x40;
const RX_LAST: u64 = 0x50;
const TX_LAST: u64 = 0x52;
const RX_GIVEN: u64 = 0x5E;
const TABLE_AT: u64 = 0x68;
const TABLE: u64 = 0x69;
const PHY_LOOKS: u64 = 0x6D;
const PHY_STATUS: u64 = 0x6E;
const PHY_COMMAND: u64 = 0x70;
const PHY_REG: u64 = 0x71;
const PHY_DATA: u64 = 0x72;
const CHIP_0: u64 = 0x78;
const CHIP_1: u64 = 0x79;
const DMA: u64 = 0x7C;
const RX_CONFIG: u64 = 0x7E;
const TX_CONFIG: u64 = 0x7F;
const POWER: u64 = 0x83;
const EEPROM: u64 = 0x93;
const CONTROL: u64 = 0x9F;
const WAKE_OFF: u64 = 0xA4;
const WAKE_SEEN: u64 = 0xAC;

// In COMMAND, COMMAND_1 and COMMAND_3 (and their UNDO).
const START: u8 = 1;
const STOP: u8 = 1 << 1;
const BOTH_ON: u8 = 0b11 << 2;
const NO_LOOKING: u8 = 1 << 3;
const RESET: u8 = 1 << 7;
const INTERRUPTS: u8 = 1 << 1;
const FORCE_STOP: u8 = 1 << 6;
/// In the queues: on, and look at the ring now.
const RUN: u8 = 1;
const GO: u8 = 1 << 2;
// Of INT_STATUS: frames came with no room for them, the link changed, and
// the card's way to the memory is stuck.
const RX_NO_ROOM: u32 = 0b11 << 12;
const LINK_CHANGED: u32 = 1 << 15;
const DMA_STUCK: u32 = 0b11 << 24;
/// Of PHY_LOOKS: the card is not looking at the PHY now.
const IDLE: u8 = 1 << 7;
const PHY_WRITE: u8 = 1 << 5;
const PHY_READ: u8 = 1 << 6;
const PHY_LOOK: u8 = 1 << 7;

// Descriptors: 4 words to receive, 16 to send.
const OWNED: u32 = 1 << 31;
/// Of what came: right; only its TCP sum or its length is not (jinxed looks
/// itself); its CRC is not; a part of a longer one.
const RX_OK: u32 = 1 << 15;
const RX_NEARLY: u32 = 1 << 3 | 1 << 4;
const RX_BAD: u32 = 1 << 1;
const RX_PART: u32 = 0b11 << 8;
/// To send: one buffer (it counts one more), a normal frame, tell of it.
const TX_KIND: u32 = 2 << 28 | 0b11 << 24 | 1 << 23;
/// With a buffer: there is another frame after this one; or, to receive,
/// tell of it.
const MORE: u32 = 1 << 31;

const RX_N: usize = 256;
const TX_N: usize = 64;
/// It takes buffers back by so many only.
const GROUP: usize = 4;
/// How long a buffer is, how far apart they are, and the longest frame that
/// is right, with a VLAN's tag and its CRC.
const BUF: usize = 1536;
const STEP: usize = 2048;
const LONGEST: usize = 1522;

// The rings, in pages of their own.
const RX_AT: usize = 0;
const TX_AT: usize = 0x1000;
const RINGS: usize = 0x2000;

pub struct Vge<R> {
    regs: R,
    rings: Dma,
    rx_bufs: Dma,
    tx_bufs: Dma,
    /// The next frame to come, the next one to send, and the first the card
    /// has not sent.
    came: usize,
    tx_next: usize,
    tx_sent: usize,
    mac: [u8; 6],
    link: Option<Speed>,
    /// It has to be started again: it lost its way.
    lost: bool,
    restarts: Restarts,
    stall: Stall,
}

impl<R: Regs> Vge<R> {
    /// Clears then sets bits of a register.
    fn set(&self, r: u64, clear: u8, set: u8) {
        self.regs.w8(r, self.regs.r8(r) & !clear | set);
    }

    /// Starts the card. `last` is the address it had before a sleep, if any.
    /// `memory` gives so many zeroed frames in a row, and `bus_master` lets
    /// the card reach them, once it has forgotten the firmware's.
    pub fn start(regs: R, last: [u8; 6], mut memory: impl FnMut(u64) -> Option<u64>, bus_master: impl FnOnce()) -> Option<Vge<R>> {
        let mut c = Vge {
            regs,
            rings: Dma::new(&mut memory, RINGS)?,
            rx_bufs: Dma::new(&mut memory, RX_N * STEP)?,
            tx_bufs: Dma::new(&mut memory, TX_N * STEP)?,
            came: 0,
            tx_next: 0,
            tx_sent: 0,
            mac: [0; 6],
            link: None,
            lost: false,
            restarts: Restarts::default(),
            stall: Stall::default(),
        };
        if c.gone() {
            return None;
        }
        c.stop();
        c.reset();
        // Its address from its EEPROM again; that also turns on waking the
        // PC up, which would get in the way.
        c.regs.w8(EEPROM, 1 << 5);
        c.regs.until(50_000, || c.regs.r8(EEPROM) & 1 << 5 == 0);
        c.set(CHIP_0, 1, 0);
        let now = core::array::from_fn(|i| c.regs.r8(ADDRESS + i as u64));
        c.mac = [now, last].into_iter().find(|&m| is_card(m))?;
        c.awake();
        c.phy_reset()?;
        bus_master();
        c.up().then_some(c)
    }

    /// Off the bus, all of it is ones: never so of an address.
    fn gone(&self) -> bool {
        self.regs.r32(ADDRESS) == u32::MAX
    }

    fn stop(&self) {
        self.regs.w8(UNDO_3, INTERRUPTS);
        self.regs.w8(COMMAND, STOP);
        self.regs.w32(INT_STATUS, !0);
        self.regs.w16(TX_QUEUE_UNDO, !0);
        self.regs.w8(RX_QUEUE_UNDO, !0);
        self.regs.w32(RX_RING, 0);
    }

    fn reset(&self) {
        self.regs.w8(COMMAND_1, RESET);
        self.regs.delay(5);
        if !self.regs.until(10_000, || self.regs.r8(COMMAND_1) & RESET == 0) {
            self.regs.w8(COMMAND_3, FORCE_STOP);
            self.regs.delay(2000);
        }
        self.regs.delay(5000);
    }

    /// Out of a sleep another system may have left it in; it wakes nobody
    /// up, and has forgotten why it did.
    fn awake(&self) {
        self.set(POWER, 1 << 4, 0);
        self.set(POWER, 0b11, 0);
        self.set(CONTROL, 1 << 7 | 1 << 4, 0);
        self.regs.w8(WAKE_OFF, !0);
        self.regs.w8(WAKE_OFF + 1, 0x0F);
        self.regs.w8(WAKE_OFF + 3, 0b1011 << 4);
        self.regs.w8(WAKE_SEEN, !0);
        self.regs.w8(WAKE_SEEN + 1, !0);
    }

    /// Everything after a reset: empty rings, all of the card's settings,
    /// and the PHY looking for a link. False if the PHY does not answer.
    fn up(&mut self) -> bool {
        (self.link, self.lost) = (None, true);
        (self.came, self.tx_next, self.tx_sent) = (0, 0, 0);
        for i in 0..RX_N {
            let at = self.rx_bufs.wide(i * STEP);
            self.rings.w32(RX_AT + 16 * i + 4, 0);
            self.rings.w32(RX_AT + 16 * i + 8, at as u32);
            self.rings.w32(RX_AT + 16 * i + 12, MORE | (BUF as u32) << 16 | (at >> 32) as u32);
            self.offer(i);
        }
        for i in 0..TX_N {
            self.rings.w32(TX_AT + 64 * i, 0);
            self.rings.w32(TX_AT + 64 * i + 12, 0);
        }
        fence(Ordering::SeqCst);
        for (i, b) in self.mac.into_iter().enumerate() {
            self.regs.w8(ADDRESS + i as u64, b);
        }
        // To memory from 128 bytes on, VLAN tags left in; 128 words at once
        // on the bus; frames to send do not wait for each other.
        self.set(RX_CONFIG, 0b11 << 4 | 0b11 << 1, 0);
        self.set(DMA, 0b111, 0b100);
        self.set(TX_CONFIG, 0, 1 << 7 | 1 << 1);
        // How long to wait after both ends talked at once.
        self.set(CHIP_1, 0x0F, 1 << 4);
        // What both ends agree on, without a bit some give wrong.
        self.set(CONTROL, 0, 1 << 3);
        self.regs.w32(RINGS_HIGH, (self.rings.wide(0) >> 32) as u32);
        self.regs.w32(TX_RING, self.rings.at(TX_AT));
        self.regs.w16(TX_LAST, TX_N as u16 - 1);
        self.regs.w32(RX_RING, self.rings.at(RX_AT));
        self.regs.w16(RX_LAST, RX_N as u16 - 1);
        self.regs.w16(RX_GIVEN, RX_N as u16);
        self.regs.w8(RX_QUEUE, RUN);
        self.regs.w8(RX_QUEUE, GO);
        self.regs.w16(TX_QUEUE, RUN as u16);
        // No addresses nor VLANs in its table.
        self.set(TABLE, 0b11 << 6, 1 << 6);
        for table in [1 << 7, 1 << 7 | 1 << 6] {
            self.regs.w8(TABLE_AT, table);
            for i in 0..8 {
                self.regs.w8(GROUPS + i, 0);
            }
        }
        self.regs.w8(TABLE_AT, 0);
        self.set(TABLE, 0b11 << 6, 0);
        // Frames to it, to all, and to all groups (IPv6 is found that way);
        // those with a VLAN's tag may be longer.
        self.regs.w32(GROUPS, !0);
        self.regs.w32(GROUPS + 4, !0);
        self.regs.w8(RX_FILTER, 1 << 6 | 1 << 5 | 1 << 3 | 1 << 2);
        // No pauses.
        self.regs.w8(UNDO_2, !0);
        self.regs.w8(UNDO, STOP);
        self.regs.w8(COMMAND_1, NO_LOOKING);
        self.regs.w8(COMMAND, BOTH_ON | START);
        self.regs.w32(INT_MASK, 0);
        self.regs.w32(INT_STATUS, !0);
        // Speed and duplex as the PHY has them, not by hand.
        self.set(CONTROL, 1 << 6 | 1 << 4, 0);
        self.lost = self.negotiate().is_none();
        !self.lost
    }

    /// Gives the card buffer `i` and those before it in its group, if it is
    /// the last one. How many that were.
    fn offer(&self, i: usize) -> usize {
        if i % GROUP != GROUP - 1 {
            return 0;
        }
        fence(Ordering::SeqCst);
        for k in 0..GROUP {
            self.rings.w32(RX_AT + 16 * (i - k), OWNED);
        }
        GROUP
    }

    /// The card does not look at the PHY by itself while `f` talks to it.
    fn with_phy(&self, f: impl FnOnce() -> Option<()>) -> Option<()> {
        self.regs.w8(PHY_COMMAND, 0);
        self.regs.delay(1);
        self.regs.until(1000, || self.regs.r8(PHY_LOOKS) & IDLE != 0).then_some(())?;
        f()?;
        self.look().then_some(())
    }

    /// Has the card look at the PHY by itself, and take the speed there:
    /// whether it does.
    fn look(&self) -> bool {
        self.regs.w8(PHY_COMMAND, 0);
        self.regs.w8(PHY_REG, 1 << 7);
        self.regs.delay(1);
        if !self.regs.until(1000, || self.regs.r8(PHY_LOOKS) & IDLE != 0) {
            return false;
        }
        self.regs.w8(PHY_COMMAND, PHY_LOOK);
        self.regs.delay(1);
        // (It may see a change at once, and be idle again.)
        self.regs.until(1000, || self.regs.r8(PHY_LOOKS) & IDLE == 0 || self.regs.r32(INT_STATUS) & LINK_CHANGED != 0)
    }

    /// (Within `with_phy`, as `phy_write`.)
    fn phy(&self, reg: u8) -> Option<u16> {
        self.regs.w8(PHY_REG, reg);
        self.set(PHY_COMMAND, 0, PHY_READ);
        self.regs.delay(1);
        self.regs.until(1000, || self.regs.r8(PHY_COMMAND) & PHY_READ == 0).then(|| self.regs.r16(PHY_DATA))
    }

    fn phy_write(&self, reg: u8, v: u16) -> Option<()> {
        self.regs.w8(PHY_REG, reg);
        self.regs.w16(PHY_DATA, v);
        self.set(PHY_COMMAND, 0, PHY_WRITE);
        self.regs.delay(1);
        self.regs.until(1000, || self.regs.r8(PHY_COMMAND) & PHY_WRITE == 0).then_some(())
    }

    /// None if there is no PHY.
    fn phy_reset(&self) -> Option<()> {
        self.with_phy(|| {
            wires::is_phy(self.phy(1)?).then_some(())?;
            self.phy_write(0, 1 << 15)?;
            for _ in 0..100 {
                self.regs.delay(1000);
                if self.phy(0)? & 1 << 15 == 0 {
                    break;
                }
            }
            self.regs.delay(1000);
            Some(())
        })
    }

    /// The PHY offers all the card can do: no gigabit one way at a time.
    fn negotiate(&self) -> Option<()> {
        self.with_phy(|| {
            self.phy_write(4, 0x1E1)?;
            self.phy_write(9, 1 << 9)?;
            self.phy_write(0, 1 << 12 | 1 << 9)
        })
    }

    /// Some of Cicada's PHYs do not go with this card at 100 or 10 Mb/s with
    /// both ends talking at once, unless told not to echo what it sends.
    fn quiet(&self, speed: Speed) -> Option<()> {
        self.with_phy(|| {
            let model = self.phy(3)? >> 4 & 0x3F;
            if self.phy(2)? != 0x000F || !matches!(model, 0x01 | 0x04 | 0x20 | 0x21) {
                return Some(());
            }
            if model < 0x20 {
                self.phy_write(28, self.phy(28)? | 1 << 2)?;
            }
            let echo = if speed.full && speed.mbit < 1000 { 1 << 13 } else { 0 };
            self.phy_write(22, self.phy(22)? & !(1 << 13) | echo)
        })
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    /// Whether there is a link; the card is started again if it lost its
    /// way.
    pub fn link(&mut self) -> bool {
        self.reap();
        let waits = self.link.is_some() && self.tx_sent != self.tx_next;
        let gone = self.gone();
        if self.lost || self.stall.stuck(waits, self.tx_sent) {
            (self.link, self.lost) = (None, true);
            if self.restarts.again() && !gone {
                self.stop();
                self.reset();
                self.up();
            }
            return false;
        }
        let v = self.regs.r8(PHY_STATUS);
        // (Not while it is reset.)
        let now = (v & 1 << 7 == 0 && v & 1 << 6 != 0).then_some(Speed {
            mbit: if v & 1 << 3 != 0 { 1000 } else if v & 1 << 2 != 0 { 10 } else { 100 },
            full: v & 1 << 4 != 0,
        });
        let changed = now != self.link || self.regs.r32(INT_STATUS) & LINK_CHANGED != 0;
        // It stops looking after each change: told first that this one was
        // seen, or the next would be missed.
        if changed {
            self.regs.w32(INT_STATUS, LINK_CHANGED);
        }
        let fine = !gone && (!changed || now.map_or_else(|| self.look(), |speed| self.quiet(speed).is_some()));
        if !fine {
            (self.link, self.lost) = (None, true);
            return false;
        }
        self.restarts.fine();
        self.link = now;
        if waits || changed {
            // In case it missed that there is something to send.
            self.regs.w16(TX_QUEUE, GO as u16);
        }
        now.is_some()
    }

    /// Hands each frame received since the last call to `f`, at most a
    /// ring of them.
    pub fn receive(&mut self, mut f: impl FnMut(&[u8])) {
        let status = self.regs.r32(INT_STATUS);
        if self.lost || status == u32::MAX {
            return;
        }
        self.regs.w32(INT_STATUS, status & !LINK_CHANGED);
        if status & DMA_STUCK != 0 {
            self.lost = true;
            return;
        }
        let mut given = 0;
        for _ in 0..RX_N {
            let v = self.rings.r32(RX_AT + 16 * self.came);
            if v & OWNED != 0 {
                break;
            }
            // The rest is read only after the card says it is there.
            fence(Ordering::Acquire);
            let len = (v >> 16 & 0x3FFF) as usize;
            if v & (RX_OK | RX_NEARLY) != 0 && v & (RX_BAD | RX_PART) == 0 && (18..=LONGEST).contains(&len) {
                f(self.rx_bufs.bytes(self.came * STEP, len - 4));
            }
            given += self.offer(self.came);
            self.came = (self.came + 1) % RX_N;
        }
        if given > 0 {
            fence(Ordering::SeqCst);
            self.regs.w16(RX_GIVEN, given as u16);
        }
        // (Maybe it does not say so with its interrupts off.)
        if status & RX_NO_ROOM != 0 || given == RX_N {
            self.regs.w8(RX_QUEUE, RUN);
            self.regs.w8(RX_QUEUE, GO);
        }
    }

    /// Sees what the card has sent.
    fn reap(&mut self) {
        while self.tx_sent != self.tx_next && self.rings.r32(TX_AT + 64 * self.tx_sent) & OWNED == 0 {
            self.rings.w32(TX_AT + 64 * self.tx_sent + 12, 0);
            self.tx_sent = (self.tx_sent + 1) % TX_N;
        }
    }

    pub fn has_room(&mut self) -> bool {
        self.reap();
        !self.lost && self.link.is_some() && (self.tx_next + 1) % TX_N != self.tx_sent
    }

    /// Queues one frame; false if the ring is full or it is too long.
    pub fn send(&mut self, frame: &[u8]) -> bool {
        if !self.has_room() || frame.len() > BUF || frame.is_empty() {
            return false;
        }
        let (o, buf) = (TX_AT + 64 * self.tx_next, self.tx_next * STEP);
        // It does not make short ones longer by itself.
        self.tx_bufs.put(buf, &[0; 60]);
        self.tx_bufs.put(buf, frame);
        let (at, len) = (self.tx_bufs.wide(buf), frame.len().max(60) as u32);
        self.rings.w32(o + 4, TX_KIND);
        self.rings.w32(o + 8, at as u32);
        self.rings.w32(o + 12, len << 16 | (at >> 32) as u32);
        fence(Ordering::SeqCst);
        self.rings.w32(o, OWNED | len << 16);
        // The one before says that there is another.
        let before = TX_AT + 64 * ((self.tx_next + TX_N - 1) % TX_N) + 12;
        self.rings.w32(before, self.rings.r32(before) | MORE);
        fence(Ordering::SeqCst);
        self.tx_next = (self.tx_next + 1) % TX_N;
        self.regs.w16(TX_QUEUE, GO as u16);
        true
    }
}

#[cfg(test)]
mod tests;
