//! The I217, I218 and I219: a MAC inside Intel's chipset and a PHY beside it,
//! which the Management Engine (ME) uses too. After FreeBSD's
//! e1000_ich8lan.c and e1000_phy.c, and the start of the send queue after
//! OpenBSD's if_em.c, all Intel's code:
//!
//! Copyright (c) 2001-2020, Intel Corporation. All rights reserved.
//!
//! Redistribution and use in source and binary forms, with or without
//! modification, are permitted provided that the following conditions are met:
//!
//! 1. Redistributions of source code must retain the above copyright notice,
//!    this list of conditions and the following disclaimer.
//! 2. Redistributions in binary form must reproduce the above copyright
//!    notice, this list of conditions and the following disclaimer in the
//!    documentation and/or other materials provided with the distribution.
//! 3. Neither the name of the Intel Corporation nor the names of its
//!    contributors may be used to endorse or promote products derived from
//!    this software without specific prior written permission.
//!
//! THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
//! AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
//! IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
//! ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER OR CONTRIBUTORS BE
//! LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR
//! CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
//! SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
//! INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN
//! CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
//! ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
//! POSSIBILITY OF SUCH DAMAGE.
//!
//! shortcut: what a firmware that started from the network left in the rings
//! of an I219 is not flushed (that wants its PCI registers): the card may
//! stay silent until the PC is turned off; add it when a PC does.

use super::*;

pub(super) const FEXTNVM3: u64 = 0x003C;
const FEXTNVM4: u64 = 0x0024;
const FEXTNVM6: u64 = 0x0010;
const FEXTNVM7: u64 = 0x00E4;
pub(super) const FEXTNVM11: u64 = 0x5BBC;
pub(super) const EXTCNF: u64 = 0x0F00;
const IOSFPC: u64 = 0x0F28;
const PBA: u64 = 0x1000;
const PBECCSTS: u64 = 0x100C;
const KABGTXD: u64 = 0x3004;
pub(super) const TARC: u64 = 0x3840;
const RFCTL: u64 = 0x5008;
pub(super) const H2ME: u64 = 0x5B50;
pub(super) const FWSM: u64 = 0x5B54;

/// In EXTCNF: the PHY is jinxed's. The ME may have it instead.
pub(super) const OURS: u32 = 1 << 5;
/// In FWSM: an ME runs; it has set the PHY's deep sleep (ULP) as asked; it
/// lets jinxed reset the PHY.
pub(super) const ME: u32 = 1 << 15;
pub(super) const ASLEEP: u32 = 1 << 10;
pub(super) const MAY_RESET: u32 = 1 << 6;
/// In H2ME: the PHY is to sleep, and "do it now".
pub(super) const SLEEP: u32 = 1 << 11;
pub(super) const ENFORCE: u32 = 1 << 12;
pub(super) const CTRL_PHY_RST: u32 = 1 << 31;
/// In STATUS: the PHY has its settings again after a reset; it was reset.
pub(super) const INIT_DONE: u32 = 1 << 9;
const PHY_WAS_RESET: u32 = 1 << 10;
/// In CTRL: the wire that gives the PHY its power, held low; in CTRL_EXT:
/// the power is back.
const LANPHYPC: u32 = 1 << 16;
const LANPHYPC_ON: u32 = 1 << 17;
const POWERED: u32 = 1 << 2;
const CTRL_ECC: u32 = 1 << 19;
/// In CTRL_EXT: MAC and PHY talk over the slow bus.
const SLOW_BUS: u32 = 1 << 11;

impl<R: Regs> E1000<R> {
    fn set(&self, r: u64, clear: u32, set: u32) {
        self.wr(r, self.rd(r) & !clear | set);
    }

    /// The PHY is jinxed's, within `us` microseconds, twice at most.
    pub(super) fn hold(&self, us: u32) -> bool {
        let regs = self.regs;
        if !regs.until(us, || self.rd(EXTCNF) & OURS == 0) {
            return false;
        }
        self.set(EXTCNF, 0, OURS);
        let held = regs.until(us, || self.rd(EXTCNF) & OURS != 0);
        if !held {
            self.release();
        }
        held
    }

    pub(super) fn release(&self) {
        self.set(EXTCNF, OURS, 0);
    }

    /// Register `reg` of a page of the PHY's: read, changed and written.
    fn phy_change(&self, page: u16, reg: u32, f: impl FnOnce(u16) -> u16) -> Option<()> {
        let phy = if page >= 768 { 1 } else { 2 };
        self.phy_write(1, 31, page << 5)?;
        let had = self.phy_read(phy, reg)?;
        let v = f(had);
        if v != had {
            self.phy_write(phy, reg, v)?;
        }
        Some(())
    }

    /// Windows, or the firmware, puts the PHY into a deep sleep (ULP) when
    /// there is no cable or the PC is off: it finds no link then.
    fn wake_phy(&self) {
        let regs = self.regs;
        if self.rd(FWSM) & ME != 0 {
            self.set(H2ME, SLEEP, ENFORCE);
            regs.until(2_500_000, || self.rd(FWSM) & ASLEEP == 0);
            self.set(H2ME, ENFORCE, 0);
            return;
        }
        if !self.hold(1_000_000) {
            return;
        }
        // Its power off and on, with 50 ms to take its settings.
        self.set(FEXTNVM3, 0b11 << 26, 0b10 << 26);
        self.set(CTRL, LANPHYPC_ON, LANPHYPC);
        regs.delay(1000);
        self.set(CTRL, LANPHYPC, 0);
        regs.until(100_000, || self.rd(CTRL_EXT) & POWERED != 0);
        regs.delay(30_000);
        // Off the slow bus, on both ends.
        if self.phy_change(769, 23, |v| v & !1).is_none() {
            self.set(CTRL_EXT, 0, SLOW_BUS);
            regs.delay(50_000);
            let _ = self.phy_change(769, 23, |v| v & !1);
        }
        self.set(CTRL_EXT, SLOW_BUS, 0);
        let _ = self.phy_change(770, 17, |v| v | 1 << 14).and_then(|()| {
            const ULP: u16 = 0x1D74;
            self.phy_change(779, 16, |v| v & !ULP)?;
            self.phy_change(779, 16, |v| v | 1)
        });
        self.set(FEXTNVM7, 1 << 5, 0);
        self.release();
        regs.delay(50_000);
    }

    /// Before the reset, once nothing is sent or received: the bits to reset.
    /// None if the card is gone.
    pub(super) fn pch_before_reset(&self, spt: bool) -> Option<u32> {
        if self.rd(FWSM) == u32::MAX {
            return None;
        }
        if spt {
            // Else a send queue that is not empty can hang the I219.
            self.set(FEXTNVM11, 0, 1 << 13);
            self.wake_phy();
        }
        // The PHY goes with the MAC, unless the ME needs it now.
        let both = self.regs.until(300_000, || self.rd(FWSM) & MAY_RESET != 0);
        self.hold(1_000_000);
        // A read of the register before, still under way, hangs the PC.
        self.regs.delay(1000);
        Some(if both { CTRL_RST | CTRL_PHY_RST } else { CTRL_RST })
    }

    /// After it, once the card may be read again.
    pub(super) fn pch_after_reset(&self, reset: u32, spt: bool, errata: bool) {
        if reset & CTRL_PHY_RST != 0 {
            self.regs.delay(10_000);
            self.regs.until(150_000, || self.rd(STATUS) & INIT_DONE != 0);
            self.set(STATUS, INIT_DONE | PHY_WAS_RESET, 0);
        }
        // The reset may have given the PHY back, or not.
        self.release();
        if self.hold(100_000) {
            // Turned off, or told a speed, by whoever had it before.
            let _ = self.phy_read(2, 0).filter(|v| v & (BMCR_OFF | BMCR_AUTONEG) != BMCR_AUTONEG).map(|v| {
                self.phy_write(2, 0, v & !BMCR_OFF | BMCR_AUTONEG | BMCR_RESTART)
            });
            self.release();
        }
        self.set(KABGTXD, 0, 0x50000);
        self.set(CTRL_EXT, 0, DRIVEN | 1 << 22 | 1 << 20 | 1 << 17);
        // What is sent is said to be sent at once; 31 descriptors read ahead.
        self.set(self.tq + DCTL, 0x3F_003F, 0x0141_001F);
        self.set(TARC, 0, 0b1101_1 << 23);
        self.set(TARC + 0x100, 0, 1 << 24 | 1 << 26 | 1 << 28 | 1 << 30);
        self.set(RFCTL, 0, 0b11 << 6);
        self.set(PBECCSTS, 0, 1 << 16);
        self.set(CTRL, 0, CTRL_ECC);
        self.set(FEXTNVM4, 0, 0b111);
        self.wr(PBA, 26);
        if spt {
            // The clock is never turned off between two frames (K1).
            self.set(FEXTNVM6, 1 << 31, 0);
        }
        if errata {
            // Sunrise Point's: what is sent could be damaged.
            self.set(IOSFPC, 0, 1 << 16);
            self.set(TARC, 0b11 << 28, 0b10 << 28);
        }
    }

    /// The link is up: what its speed wants. False if the ME has the PHY.
    pub(super) fn pch_link_up(&self, spt: bool) -> bool {
        let status = self.rd(STATUS);
        let (full, gigabit) = (status & 1 != 0, status & 1 << 7 != 0);
        let slowest = status & 0b11 << 6 == 0 && !full;
        self.set(TIPG, 0x3FF, if slowest { 0xFF } else if spt && full && !gigabit { 0xC } else { 8 });
        if !self.hold(200) {
            return false;
        }
        let _ = self.phy_write(1, 31, 0).and_then(|_| {
            self.phy_write(2, 16, 0xB20C)?;
            self.phy_write(2, 17, !slowest as u16)?;
            self.phy_change(772, 28, |v| v & !0x7FF | if gigabit { 0xFA } else { 0x3E8 })?;
            if gigabit {
                self.phy_change(770, 17, |v| v | 1 << 9)?;
            }
            if spt {
                self.phy_change(776, 20, |v| match (gigabit, v >> 2 & 0x3FF) {
                    (false, _) => 0xC023,
                    (true, ..0x18) => v & !(0x3FF << 2) | 0x18 << 2,
                    _ => v,
                })?;
            }
            Some(())
        });
        self.release();
        true
    }
}
