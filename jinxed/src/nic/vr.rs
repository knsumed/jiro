//! VIA's Rhine 100 Mb/s network ports, on boards with VIA's chips and on
//! cards such as D-Link's DFE-530TX, from 1997 on. No interrupts: `receive`
//! is called from the timer. Tried on the model in the tests only: QEMU has
//! none.
//!
//! No pauses, no VLANs. A frame waits in the card until all of it is there.
//!
//! Written after FreeBSD's and OpenBSD's if_vr.c and if_vrreg.h, whose
//! notice is:
//!
//! Copyright (c) 1997, 1998
//!    Bill Paul <wpaul@ctr.columbia.edu>.  All rights reserved.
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

use super::bge::Config;
use super::wires;
use super::{is_card, Restarts, Stall};
use crate::device::{Dma, Regs};

/// Whether it is one: its PCI ids. (VIA's, Delta's and Addtron's.)
pub fn is_rhine(vendor: u16, device: u16) -> bool {
    matches!((vendor, device), (0x1106, 0x3043 | 0x6100 | 0x3065 | 0x3106 | 0x3053) | (0x1500 | 0x4033, 0x1320))
}

// Registers.
const ADDRESS: u64 = 0;
const RX_CONFIG: u64 = 6;
const TX_CONFIG: u64 = 7;
const COMMAND: u64 = 8;
const COMMAND_1: u64 = 9;
const INT_STATUS: u64 = 0xC;
const INT_MASK: u64 = 0xE;
const GROUPS: u64 = 0x10;
const RX_RING: u64 = 0x18;
const TX_RING: u64 = 0x1C;
const BUS_0: u64 = 0x6E;
const BUS_1: u64 = 0x6F;
const PHY_COMMAND: u64 = 0x70;
const PHY_REG: u64 = 0x71;
const PHY_DATA: u64 = 0x72;
const EEPROM: u64 = 0x74;
const MISC_0: u64 = 0x80;
const MISC_1: u64 = 0x81;
const POWER: u64 = 0x83;
const PHY_INT_MASK: u64 = 0x86;
const PAUSES: u64 = 0x99;

/// Its PCI register with two bytes of settings, the upper two.
const MODES: u8 = 0x50;

// In COMMAND.
const START: u8 = 1 << 1;
const STOP: u8 = 1 << 2;
const RX_ON: u8 = 1 << 3;
const TX_ON: u8 = 1 << 4;
const TX_GO: u8 = 1 << 5;
const RX_GO: u8 = 1 << 6;
// In COMMAND_1.
const FULL: u8 = 1 << 2;
const NO_LOOKING: u8 = 1 << 3;
const RESET: u8 = 1 << 7;
const PHY_WRITE: u8 = 1 << 5;
const PHY_READ: u8 = 1 << 6;
/// Of INT_STATUS: the bus failed.
const BUS_BAD: u16 = 1 << 6;
/// Of INT_STATUS: no buffer for a frame, or its queue ran over.
const RX_STOPPED: u16 = 1 << 5 | 1 << 10;

// Descriptors: 4 words, each with the address of the next one.
const OWNED: u32 = 1 << 31;
/// Of what came: a whole frame, that is right.
const RX_WHOLE: u32 = 1 << 15 | 0b11 << 8;
const RX_KIND: u32 = 1 << 23 | 1 << 15;
/// Sent whole, by descriptors that follow each other.
const TX_KIND: u32 = 0b11 << 21 | 1 << 15;
/// It did not go out, and the card waits: one end talked too often at once,
/// or it had no more of the frame (which the oldest say with another bit).
const TX_HALTED: u32 = 1 << 8 | 1 << 11 | 1 << 12;
const TX_HALTED_OLD: u32 = 1 << 1;
const TX_BAD: u32 = 1 << 15;

/// The chips' revisions: the VT86C100A, the VT6102 (Rhine II), and the
/// VT6105 (Rhine III).
const VT86C100A: u8 = 0x20;
const VT6102: u8 = 0x40;
const VT6105: u8 = 0x80;

const RX_N: usize = 256;
const TX_N: usize = 64;
/// How long a buffer is, how far apart they are, and the longest frame that
/// is right, with a VLAN's tag and its CRC.
const BUF: usize = 1536;
const STEP: usize = 2048;
const LONGEST: usize = 1522;

// The rings, in pages of their own.
const RX_AT: usize = 0;
const TX_AT: usize = 0x1000;
const RINGS: usize = 0x2000;

pub struct Vr<R> {
    regs: R,
    rev: u8,
    rings: Dma,
    rx_bufs: Dma,
    tx_bufs: Dma,
    /// The next frame to come, the next one to send, and the first the card
    /// has not sent.
    came: usize,
    tx_next: usize,
    tx_sent: usize,
    mac: [u8; 6],
    /// If there is a link, whether both ends may talk at once.
    link: Option<bool>,
    /// It has to be started again: it lost its way.
    lost: bool,
    restarts: Restarts,
    stall: Stall,
}

impl<R: Regs> Vr<R> {
    /// Clears then sets bits of a register.
    fn set(&self, r: u64, clear: u8, set: u8) {
        self.regs.w8(r, self.regs.r8(r) & !clear | set);
    }

    /// Starts the card of revision `rev`. `last` is the address it had
    /// before a sleep, if any. `memory` gives so many zeroed frames in a
    /// row, and `bus_master` lets the card reach them, once it has forgotten
    /// the firmware's.
    pub fn start(
        regs: R,
        config: impl Config,
        rev: u8,
        last: [u8; 6],
        mut memory: impl FnMut(u64) -> Option<u64>,
        bus_master: impl FnOnce(),
    ) -> Option<Vr<R>> {
        let mut c = Vr {
            regs,
            rev,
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
        if rev >= VT6102 {
            // Another system may have left it asleep.
            c.set(POWER, 0b11, 0);
        }
        // Its address from its EEPROM again.
        c.set(EEPROM, 0, 1 << 5);
        c.regs.until(1000, || c.regs.r8(EEPROM) & 1 << 5 == 0);
        let now = core::array::from_fn(|i| c.regs.r8(ADDRESS + i as u64));
        c.mac = [now, last].into_iter().find(|&m| is_card(m))?;
        c.stop();
        c.reset().then_some(())?;
        config.set(MODES, config.get(MODES) | modes(rev));
        // No looking at the PHY by itself.
        c.set(PHY_COMMAND, 1 << 7, 0);
        wires::is_phy(c.phy(1)?).then_some(())?;
        bus_master();
        c.up().then_some(c)
    }

    /// Off the bus, all of it is ones: never so of an address.
    fn gone(&self) -> bool {
        self.regs.r32(ADDRESS) == u32::MAX
    }

    /// Stops one or both ways: whether they did.
    fn off(&self, ways: u8) -> bool {
        self.set(COMMAND, ways, 0);
        self.regs.until(5000, || self.regs.r8(COMMAND) & ways == 0)
    }

    fn stop(&self) {
        self.regs.w8(COMMAND, STOP);
        self.off(RX_ON | TX_ON);
        self.regs.w16(INT_STATUS, !0);
        self.regs.w16(INT_MASK, 0);
        self.regs.w32(TX_RING, 0);
        self.regs.w32(RX_RING, 0);
    }

    fn reset(&self) -> bool {
        self.regs.w8(COMMAND_1, RESET);
        // The older ones need it.
        self.regs.delay(100);
        if self.regs.until(10_000, || self.regs.r8(COMMAND_1) & RESET == 0) {
            return true;
        }
        if self.rev >= VT6102 {
            // By force.
            self.set(MISC_1, 0, 1 << 6);
            self.regs.delay(2000);
        }
        self.rev >= VT6102
    }

    /// Everything after a reset: empty rings, all of the card's settings,
    /// and the PHY looking for a link. False if the PHY does not answer.
    fn up(&mut self) -> bool {
        (self.link, self.lost) = (None, true);
        (self.came, self.tx_next, self.tx_sent) = (0, 0, 0);
        for i in 0..RX_N {
            self.rings.w32(RX_AT + 16 * i + 12, self.rings.at(RX_AT + 16 * ((i + 1) % RX_N)));
            self.offer(i);
        }
        for i in 0..TX_N {
            self.rings.w32(TX_AT + 16 * i, 0);
            self.rings.w32(TX_AT + 16 * i + 12, self.rings.at(TX_AT + 16 * ((i + 1) % TX_N)));
        }
        fence(Ordering::SeqCst);
        for (i, b) in self.mac.into_iter().enumerate() {
            self.regs.w8(ADDRESS + i as u64, b);
        }
        // As much at once on the bus as there is; the card starts to write a
        // frame at 128 bytes, and to send one when it has it all.
        self.set(BUS_0, 0x3F, 0x17);
        self.set(BUS_1, 0x38, 0x38);
        // Frames to it, to all, and to all groups (IPv6 is found that way).
        self.set(RX_CONFIG, 0xFF, 0x40 | 1 << 3 | 1 << 2);
        self.set(TX_CONFIG, 0xE0, 0xE0);
        self.regs.w32(GROUPS, !0);
        self.regs.w32(GROUPS + 4, !0);
        self.regs.w8(COMMAND_1, FULL | NO_LOOKING);
        self.regs.w8(COMMAND, START);
        self.regs.w16(INT_STATUS, !0);
        self.regs.w16(INT_MASK, 0);
        if self.rev >= VT6102 {
            self.regs.w16(PHY_INT_MASK, 0);
        }
        self.lost = self.negotiate().is_none();
        !self.lost
    }

    /// Buffer `i`, for the card to fill.
    fn offer(&self, i: usize) {
        let o = RX_AT + 16 * i;
        self.rings.w32(o + 4, RX_KIND | BUF as u32);
        self.rings.w32(o + 8, self.rx_bufs.at(i * STEP));
        fence(Ordering::SeqCst);
        self.rings.w32(o, OWNED);
    }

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

    /// The PHY awake, and offering all it can do.
    fn negotiate(&self) -> Option<()> {
        self.phy_write(4, 0x1E1)?;
        self.phy_write(0, 1 << 12 | 1 << 9)
    }

    /// If there is a link, whether both ends may talk at once; None if the
    /// PHY does not answer.
    fn duplex(&self) -> Option<Option<bool>> {
        // It says once that the link was lost, then how it is.
        self.phy(1)?;
        let status = self.phy(1)?;
        if !wires::link(status) || status & 1 << 5 == 0 {
            return Some(None);
        }
        Some(wires::agreed(self.phy(4)?, self.phy(5)?, 0, 0).map(|s| s.full))
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    /// Whether there is a link; the card follows it, and is started again if
    /// it lost its way.
    pub fn link(&mut self) -> bool {
        self.reap();
        let waits = self.link.is_some() && self.tx_sent != self.tx_next;
        if self.lost || self.stall.stuck(waits, self.tx_sent) {
            (self.link, self.lost) = (None, true);
            if self.restarts.again() && !self.gone() {
                self.stop();
                if self.reset() {
                    self.up();
                }
            }
            return false;
        }
        let Some(now) = self.duplex().filter(|_| !self.gone()) else {
            (self.link, self.lost) = (None, true);
            return false;
        };
        self.restarts.fine();
        if now != self.link {
            self.link = now;
            if !self.off(RX_ON | TX_ON) {
                (self.link, self.lost) = (None, true);
                return false;
            }
            if let Some(full) = now {
                self.follow(full);
            }
        } else if waits {
            // In case it missed that there is something to send.
            self.set(COMMAND, 0, TX_GO);
        }
        now.is_some()
    }

    /// Both ways on, where they stopped. (The speed it takes from the PHY.)
    fn follow(&self, full: bool) {
        self.regs.w8(COMMAND_1, NO_LOOKING | if full { FULL } else { 0 });
        // No pauses.
        if self.rev >= VT6105 {
            self.set(PAUSES, 0b110, 0);
        } else if self.rev >= VT6102 {
            self.set(MISC_0, 1 << 3, 0);
        }
        self.regs.w32(RX_RING, self.rings.at(RX_AT + 16 * self.came));
        self.set(COMMAND, 0, RX_ON);
        self.set(COMMAND, 0, RX_GO);
        self.send_on();
    }

    /// On with the first frame that was not sent.
    fn send_on(&self) {
        self.regs.w32(TX_RING, self.rings.at(TX_AT + 16 * self.tx_sent));
        self.set(COMMAND, 0, TX_ON);
        if self.tx_sent != self.tx_next {
            self.set(COMMAND, 0, TX_GO);
        }
    }

    /// Hands each frame received since the last call to `f`, at most a
    /// ring of them.
    pub fn receive(&mut self, mut f: impl FnMut(&[u8])) {
        let status = self.regs.r16(INT_STATUS);
        if self.lost || self.link.is_none() || status == u16::MAX {
            return;
        }
        self.regs.w16(INT_STATUS, status);
        if status & BUS_BAD != 0 {
            self.lost = true;
            return;
        }
        let mut n = 0;
        while n < RX_N {
            let v = self.rings.r32(RX_AT + 16 * self.came);
            if v & OWNED != 0 {
                break;
            }
            // The rest is read only after the card says it is there.
            fence(Ordering::Acquire);
            let len = (v >> 16) as usize;
            if v & RX_WHOLE == RX_WHOLE && (18..=LONGEST).contains(&len) {
                f(self.rx_bufs.bytes(self.came * STEP, len - 4));
            }
            self.offer(self.came);
            self.came = (self.came + 1) % RX_N;
            n += 1;
        }
        if n > 0 || status & RX_STOPPED != 0 {
            // It waits when it finds no buffer, or is even off then.
            fence(Ordering::SeqCst);
            if self.regs.r8(COMMAND) & RX_ON == 0 {
                self.regs.w32(RX_RING, self.rings.at(RX_AT + 16 * self.came));
                self.set(COMMAND, 0, RX_ON);
            }
            self.set(COMMAND, 0, RX_GO);
        }
    }

    /// Sees what the card has sent, and has it go on after a frame that did
    /// not go out: that one is lost, as on any wire.
    fn reap(&mut self) {
        let halted = TX_HALTED | if self.rev < VT86C100A { TX_HALTED_OLD } else { 0 };
        while self.tx_sent != self.tx_next {
            let v = self.rings.r32(TX_AT + 16 * self.tx_sent);
            if v & OWNED != 0 {
                return;
            }
            self.tx_sent = (self.tx_sent + 1) % TX_N;
            if v & TX_BAD != 0 && v & halted != 0 && self.link.is_some() && !self.lost {
                if self.off(TX_ON) {
                    self.send_on();
                } else {
                    self.lost = true;
                }
                return;
            }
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
        let (o, buf) = (TX_AT + 16 * self.tx_next, self.tx_next * STEP);
        // It does not make short ones longer by itself.
        self.tx_bufs.put(buf, &[0; 60]);
        self.tx_bufs.put(buf, frame);
        self.rings.w32(o + 4, TX_KIND | frame.len().max(60) as u32);
        self.rings.w32(o + 8, self.tx_bufs.at(buf));
        fence(Ordering::SeqCst);
        self.rings.w32(o, OWNED);
        fence(Ordering::SeqCst);
        self.tx_next = (self.tx_next + 1) % TX_N;
        self.set(COMMAND, 0, TX_GO);
        true
    }
}

/// What to set in MODES: for the oldest and the VT6105's on boards, 10 Mb/s
/// done right; for the others, errors on the bus told, not tried again for
/// ever, and errors of the PHY seen; for some, longer reads.
fn modes(rev: u8) -> u32 {
    const TEN: u32 = 1 << 17;
    if rev < VT6102 {
        return TEN;
    }
    let ten = if (0x8A..0x90).contains(&rev) { TEN } else { 0 };
    let long = if (0x8D..0x90).contains(&rev) { 1 << 19 } else { 0 };
    1 << 23 | 1 << 26 | ten | long
}

#[cfg(test)]
mod tests;
