//! Marvell's Yukon 2 network ports: 88E8021 to 8075 and their kin, in many
//! PCs and laptops from 2004 to 2012, and on SysKonnect's and D-Link's
//! cards. No interrupts: `receive` is called from the timer. Tried on the
//! model in the tests only: QEMU has none.
//!
//! Left out: the first Yukon (88E8001 to 8010, another way to send and
//! receive), those with a fibre (8021X, 8022X, 8061X, 8062X, DGE-550SX and
//! 560SX), and the second port of the cards with two. No frames longer than
//! the usual, no pauses.
//!
//! Written after FreeBSD's and OpenBSD's if_msk.c, if_mskreg.h, if_skreg.h
//! and (for the PHY) e1000phy.c, whose notices are:
//!
//! Copyright (C) Marvell International Ltd. and/or its affiliates
//!
//! The computer program files contained in this folder ("Files")
//! are provided to you under the BSD-type license terms provided
//! below, and any use of such Files and any derivative works
//! thereof created by you shall be governed by the following terms
//! and conditions:
//!
//! - Redistributions of source code must retain the above copyright
//!   notice, this list of conditions and the following disclaimer.
//! - Redistributions in binary form must reproduce the above
//!   copyright notice, this list of conditions and the following
//!   disclaimer in the documentation and/or other materials provided
//!   with the distribution.
//! - Neither the name of Marvell nor the names of its contributors
//!   may be used to endorse or promote products derived from this
//!   software without specific prior written permission.
//!
//! THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
//! "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
//! LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS
//! FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE
//! COPYRIGHT OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT,
//! INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING,
//! BUT NOT LIMITED TO, PROCUREMENT OF  SUBSTITUTE GOODS OR SERVICES;
//! LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
//! HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT,
//! STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
//! ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED
//! OF THE POSSIBILITY OF SUCH DAMAGE.
//!
//! Principal Author: Parag Patel
//! Copyright (c) 2001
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
//!
//! Additional Copyright (c) 2001 by Traakan Software under same licence.
//! Secondary Author: Matthew Jacob
//!
//! Copyright (c) 1997, 1998, 1999, 2000
//! Bill Paul <wpaul@ctr.columbia.edu>.  All rights reserved.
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
//! This product includes software developed by Bill Paul.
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
//!
//! Copyright (c) 2003 Nathan L. Binkert <binkertn@umich.edu>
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

/// Those with a copper port. What is really there, its registers say.
pub fn is_yukon(vendor: u16, device: u16) -> bool {
    match vendor {
        0x11AB => matches!(device, 0x4340..=0x4343 | 0x4350..=0x4357 | 0x435A | 0x4360..=0x436D | 0x4370 | 0x4380..=0x4382),
        0x1148 => matches!(device, 0x9000 | 0x9E00),
        0x1186 => matches!(device, 0x4B00 | 0x4B03),
        _ => false,
    }
}

/// The chip, by the number it gives itself.
const XL: u8 = 0xB3;
const EC_U: u8 = 0xB4;
const EX: u8 = 0xB5;
const EC: u8 = 0xB6;
const FE: u8 = 0xB7;
const FE_P: u8 = 0xB8;
const SUPREME: u8 = 0xB9;
const ULTRA2: u8 = 0xBA;
const OPTIMA: u8 = 0xBC;
/// These two only OpenBSD knows, and treats as an Optima.
const PRIME: u8 = 0xBD;
const OPTIMA2: u8 = 0xBE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Chip {
    id: u8,
    rev: u8,
}

impl Chip {
    /// Whose clocks and line sleep in more ways.
    fn sleeper(self) -> bool {
        matches!(self.id, EC_U | EX) || self.id >= FE_P
    }

    /// Whose bits for the clocks and PHYs are upside down.
    fn upside_down(self) -> bool {
        self.id == XL && self.rev > 1
    }

    /// Its ticks in a microsecond.
    fn clock(self) -> u32 {
        match self.id {
            XL => 156,
            FE => 100,
            FE_P => 50,
            _ => 125,
        }
    }

    /// Its status of a frame is not to be believed.
    fn fe_p_a0(self) -> bool {
        self == Chip { id: FE_P, rev: 0 }
    }
}

const CONTROL: u64 = 0x04;
const RESET_ON: u16 = 1 << 0;
const RESET_OFF: u16 = 1 << 1;
const MASTER_RESET_OFF: u16 = 1 << 3;
const LED_ON: u16 = 1 << 9;
const ASF_OFF: u16 = 1 << 12;
const WAKE_ON: u16 = 1 << 15;
const POWER: u64 = 0x07;
const INT_SOURCE: u64 = 0x08;
/// It found something in a ring that is no descriptor.
const LOST: u32 = 1 << 2 | 1 << 0;
const INT_MASK: u64 = 0x0C;
const ERROR_MASK: u64 = 0x14;
const ADDRESS: u64 = 0x100;
const SOCKET: u64 = 0x119;
const REVISION: u64 = 0x11A;
const CHIP: u64 = 0x11B;
const MEMORY: u64 = 0x11C;
const CLOCK_GATE: u64 = 0x11D;
const CLOCK_CONTROL: u64 = 0x120;
const TIMER: u64 = 0x138;
const CONFIG_WRITE: u64 = 0x158;
const PINS: u64 = 0x15C;
const I2C_INT: u64 = 0x168;
const LINE_PHY: u64 = 0x170;
/// Twelve timeouts of its memory's queues, and that memory's reset.
const MEMORY_WAITS: u64 = 0x190;
const MEMORY_RESET: u64 = 0x1A0;
const TX_ARBITER: u64 = 0x210;
/// The queue to receive, and the one to send that waits for no clock (the
/// other one stays in its reset): first of its DMA, then of its descriptors,
/// then of the card's own memory.
const RX: u64 = 0;
const TX: u64 = 0x280;
const TX_SYNC: u64 = 0x200;
const Q_CONTROL: u64 = 0x434;
const Q_RESET: u32 = 1 << 0 | 1 << 4;
const Q_ON: [u32; 3] = [0x16, 0xD28, 0x80];
const Q_STOP: u32 = 1 << 9;
const Q_IDLE: u32 = 1 << 31;
const Q_NO_SUMS: u32 = 1 << 14 | 1 << 12;
const Q_FLAGS: u64 = 0x438;
const Q_MARK: u64 = 0x440;
const Q_ALMOST: u64 = 0x442;
const RING_CONTROL: u64 = 0x450;
const RING_LAST: u64 = 0x454;
const RING_LOW: u64 = 0x458;
const RING_HIGH: u64 = 0x45C;
const RING_FILLED: u64 = 0x464;
const ROOM_START: u64 = 0x800;
const ROOM_END: u64 = 0x804;
const ROOM_WRITE: u64 = 0x808;
const ROOM_READ: u64 = 0x80C;
const ROOM_PAUSE: u64 = 0x810;
const ROOM_GO_ON: u64 = 0x814;
const ROOM_CONTROL: u64 = 0x828;
/// (Named among the registers at 0x400, but used here by the reference.)
const ROOM_LEVEL_SHOWN: u64 = 0x846;
const ROOM_LEVEL: u64 = 0x84A;
/// In the control registers of its many units: in its reset, out of it, and
/// (most of them) running or not.
const ON: u32 = 1 << 3;
const OFF: u32 = 1 << 2;
const OUT: u32 = 1 << 1;
const IN: u32 = 1 << 0;
const RX_FIFO: u64 = 0xC48;
const RX_FIFO_DROP: u64 = 0xC4C;
const RX_FIFO_DROP_FROM: u64 = 0xC50;
const RX_FIFO_PAUSE: u64 = 0xC58;
const RX_FIFO_GO_ON: u64 = 0xC5A;
const TX_FIFO_END: u64 = 0xD40;
const TX_FIFO: u64 = 0xD48;
const POLL_TIMER: u64 = 0xE08;
const CLOCK_STAMPS: u64 = 0xE18;
const WATCHDOG: u64 = 0xE48;
const ASF: u64 = 0xE68;
const STATUS: u64 = 0xE80;
const STATUS_LAST: u64 = 0xE84;
const STATUS_LOW: u64 = 0xE88;
const STATUS_HIGH: u64 = 0xE8C;
const STATUS_TX: u64 = 0xE98;
const STATUS_FIFO: u64 = 0xEAC;
const STATUS_LEVEL_TIMER: u64 = 0xEB8;
const STATUS_TX_TIME: u64 = 0xEC0;
const STATUS_TX_TIMER: u64 = 0xEC8;
const STATUS_TIME: u64 = 0xED0;
const STATUS_TIMER: u64 = 0xED8;
const START: u8 = 1 << 2;
const STOP: u8 = 1 << 1;
const CLEAR: u8 = 1 << 0;
const MAC: u64 = 0xF00;
const PHY: u64 = 0xF04;
const MAC_SOURCE: u64 = 0xF08;
const MAC_MASK: u64 = 0xF0C;
const LINK: u64 = 0xF10;
/// Its PCI registers, seen from inside.
const PCI: u64 = 0x1C00;
/// The MAC's own registers.
const MODE: u64 = 0x2804;
const MODE_ON: u16 = 1 << 12 | 1 << 11;
const TX_CONTROL: u64 = 0x2808;
const RX_CONTROL: u64 = 0x280C;
const TX_PAUSE: u64 = 0x2810;
const TX_TIMES: u64 = 0x2814;
const SERIAL: u64 = 0x2818;
const MAC_IS: u64 = 0x281C;
const GROUPS: u64 = 0x2834;
const COUNT_MASKS: u64 = 0x2850;
const MDIO: u64 = 0x2880;
const MDIO_DATA: u64 = 0x2884;
const COUNTS: u64 = 0x2888;

/// Descriptors: whose they are, and what they say.
const OWNED: u32 = 1 << 31;
const HIGH_HALF: u32 = 0x21 << 24;
const FRAME: u32 = 0x41 << 24;
const LAST: u32 = 1 << 23;
const CAME: u32 = 0x60;
const SENT: u32 = 0x68;

/// Of both rings: a frame takes two, the first for its address' high half.
const N: usize = 512;
/// The ring to receive is never quite full: it would look empty.
const RX_BUFS: usize = N / 2 - 1;
const TX_BUFS: usize = 64;
/// Its reports: more than there can be for both rings.
const REPORTS: usize = 2048;
const BUF: usize = 1536;
const STEP: usize = 2048;
/// In a frame's status: too long, too short, broken, or a pause.
const BAD: u32 = 0x18FB;
/// A frame without its CRC, with a VLAN's tag.
const LONGEST: usize = 1518;

/// Where the rings are, in memory that starts at a multiple of 32 KiB.
const REPORTS_AT: usize = 0;
const RX_AT: usize = 0x4000;
const TX_AT: usize = 0x5000;
const RINGS: usize = 0x6000;
const ALIGN: u64 = 0x8000;

/// The model of a PHY, from its registers 2 and 3.
const E3082: u16 = 0x08;
const E1112: u16 = 0x09;
const E1149: u16 = 0x0B;
const E1111: u16 = 0x0C;
const E1116: u16 = 0x21;
const E1118: u16 = 0x22;
const E1149R: u16 = 0x25;
const E3016: u16 = 0x26;
const PHYG65G: u16 = 0x27;
const E1116R: u16 = 0x29;

pub struct Msk<R> {
    chip: Chip,
    regs: R,
    express: bool,
    /// Where its PCI-X registers are, if it is on one.
    pcix: Option<u8>,
    rings: Dma,
    /// From the start of `rings` to a multiple of `ALIGN`.
    skip: usize,
    rx_bufs: Dma,
    tx_bufs: Dma,
    report: usize,
    rx_next: usize,
    tx_next: usize,
    /// How far the card said it is in the ring to send.
    tx_sent: usize,
    mac: [u8; 6],
    link: Option<Speed>,
    /// It has to be started again: it lost its way.
    lost: bool,
    restarts: Restarts,
    stall: Stall,
}

impl<R: Regs> Msk<R> {
    fn rd(&self, r: u64) -> u32 {
        self.regs.r32(r)
    }

    fn wr(&self, r: u64, v: u32) {
        self.regs.w32(r, v)
    }

    fn wr16(&self, r: u64, v: u16) {
        self.regs.w16(r, v)
    }

    fn wr8(&self, r: u64, v: u8) {
        self.regs.w8(r, v)
    }

    /// Starts the card. `pcix` is where its PCI-X capability is, `last` the
    /// address it had before a sleep, if any. `memory` gives so many zeroed
    /// frames in a row, and `bus_master` lets the card reach them, once it
    /// has forgotten the firmware's.
    pub fn start(
        regs: R,
        express: bool,
        pcix: Option<u8>,
        last: [u8; 6],
        mut memory: impl FnMut(u64) -> Option<u64>,
        bus_master: impl FnOnce(),
    ) -> Option<Msk<R>> {
        // Its clocks on: only then does it say what it is.
        regs.w32(PCI + 0x80, 0);
        regs.w16(CONTROL, RESET_OFF);
        let chip = Chip { id: regs.r8(CHIP), rev: regs.r8(REVISION) >> 4 };
        // Taken off the bus, or one nobody knows; or it has a fibre.
        if !matches!(chip.id, XL..=ULTRA2 | OPTIMA | PRIME | OPTIMA2) || matches!(regs.r8(SOCKET), b'L' | b'S' | b'P') {
            return None;
        }
        let rings = Dma::new(&mut memory, RINGS + ALIGN as usize)?;
        let mut c = Msk {
            chip,
            regs,
            express,
            pcix,
            rings,
            skip: (rings.wide(0).next_multiple_of(ALIGN) - rings.wide(0)) as usize,
            rx_bufs: Dma::new(&mut memory, N / 2 * STEP)?,
            tx_bufs: Dma::new(&mut memory, TX_BUFS * STEP)?,
            report: 0,
            rx_next: 0,
            tx_next: 0,
            tx_sent: 0,
            mac: [0; 6],
            link: None,
            lost: false,
            restarts: Restarts::default(),
            stall: Stall::default(),
        };
        let before = c.address();
        c.reset();
        c.mac = [c.address(), before, last].into_iter().find(|&m| is_card(m))?;
        bus_master();
        c.up().then_some(c)
    }

    fn address(&self) -> [u8; 6] {
        core::array::from_fn(|i| self.regs.r8(ADDRESS + i as u64))
    }

    /// The whole card but its rings, as after power came: it reaches no
    /// memory until `up`.
    fn reset(&self) {
        let chip = self.chip;
        let macsec = matches!(chip.id, EX | SUPREME);
        // The firmware's own processor, for those who manage PCs from afar.
        if chip.id <= SUPREME {
            if macsec {
                self.wr(WATCHDOG, 0);
                self.wr16(ASF, self.regs.r16(ASF) & !0x31B);
                self.wr(WATCHDOG, 0);
            } else {
                self.wr8(ASF, 1 << 3);
            }
            self.wr16(CONTROL, ASF_OFF);
        }
        self.wr16(CONTROL, RESET_ON);
        self.regs.delay(1000);
        self.wr16(CONTROL, RESET_OFF);
        self.wr8(CONFIG_WRITE, 1 << 1);
        // Its errors on the bus until now: a one clears.
        self.wr16(PCI + 6, self.regs.r16(PCI + 6) | 0xF100);
        self.wr16(CONTROL, MASTER_RESET_OFF);
        if self.express {
            self.wr(PCI + 0x104, !0);
        } else if self.regs.r8(PCI + 0xC) == 0 {
            self.wr8(PCI + 0xC, 2);
        }
        if let Some(at) = self.pcix {
            self.wr(PCI + 0x40, self.rd(PCI + 0x40) | 1 << 3);
            // One read at a time, or what it reports may come too early.
            let at = PCI + at as u64 + 2;
            self.wr16(at, self.regs.r16(at) & !0x70);
        }
        self.power();
        self.wr8(PHY, IN as u8);
        self.regs.delay(1000);
        self.wr8(PHY, OUT as u8);
        self.reset_mac();
        if chip.id == SUPREME && chip.rev > 1 {
            self.wr(PCI + 0x80, 1 << 17);
        }
        if chip == (Chip { id: OPTIMA, rev: 0 }) {
            // The line's PHY stays awake.
            self.wr(LINE_PHY, 0x80_0080);
        }
        self.wr8(CONFIG_WRITE, 1 << 0);
        self.wr16(CONTROL, LED_ON);

        // All of its clocks and timers that nobody asked for.
        self.wr(I2C_INT, 1);
        self.wr8(TIMER, STOP);
        self.wr8(TIMER, CLEAR);
        self.wr8(POLL_TIMER, 1);
        self.wr8(CLOCK_STAMPS, STOP);
        self.wr8(CLOCK_STAMPS, CLEAR);
        if matches!(chip.id, XL | EC | FE) {
            self.wr16(MEMORY_RESET, IN as u16);
            self.wr16(MEMORY_RESET, OUT as u16);
            for i in 0..12 {
                self.wr8(MEMORY_WAITS + i, 36);
            }
        }
        for r in [ERROR_MASK, INT_MASK] {
            self.wr(r, 0);
            self.rd(r);
        }
    }

    /// Power and clocks to all of it, and no sleep.
    fn power(&self) {
        self.wr8(POWER, 0xA6);
        self.wr(CLOCK_CONTROL, 1);
        self.wr8(CLOCK_GATE, if self.chip.upside_down() { 0x77 } else { 0 });
        // The PHYs on, and (upside down, too) not in their coma.
        let v = self.rd(PCI + 0x40) & !(0b1111 << 26);
        let phys = if self.chip.upside_down() { v | 0b11 << 28 } else { v };
        if self.chip.sleeper() {
            self.wr(PCI + 0x84, self.rd(PCI + 0x84) & 0xF000);
            self.wr(PCI + 0x88, self.rd(PCI + 0x88) & 0b11 << 27);
            self.wr(PCI + 0x94, 0);
            self.wr16(CONTROL, WAKE_ON);
            // What it reports could come before what it reports on.
            self.wr(PINS, self.rd(PINS) | 1 << 13);
            self.rd(PINS);
        }
        self.wr(PCI + 0x40, phys);
        self.wr16(LINK, IN as u16);
        self.wr16(LINK, OUT as u16);
    }

    fn reset_mac(&self) {
        self.wr(MAC, IN);
        self.wr(MAC, OUT);
        self.wr(MAC, 1 << 4);
        if matches!(self.chip.id, EX | SUPREME) {
            self.wr(MAC, 1 << 13 | 1 << 11 | 1 << 9);
        }
    }

    /// Everything from the PHY on: empty rings, all of the card's settings,
    /// and the PHY looking for a link. False if the PHY does not answer.
    fn up(&mut self) -> bool {
        let chip = self.chip;
        (self.link, self.lost) = (None, true);
        (self.report, self.rx_next, self.tx_next, self.tx_sent) = (0, 0, 0, 0);
        self.reports();
        let Some(gigabit) = self.phy_reset() else { return false };

        self.reset_mac();
        self.wr16(MODE, 0);
        self.regs.r8(MAC_SOURCE);
        // Its counts at nothing.
        let v = self.regs.r16(COUNTS);
        self.wr16(COUNTS, v | 1 << 5);
        self.wr16(COUNTS, v & !(1 << 5));
        self.wr16(TX_CONTROL, 4 << 10);
        self.wr16(TX_PAUSE, 0xFFFF);
        self.wr16(TX_TIMES, 3 << 14 | 0xB << 9 | 0x1C << 4 | 4);
        self.wr16(SERIAL, 4 << 11 | 1 << 9 | 0x1E);
        for (i, w) in self.mac.chunks(2).enumerate() {
            let w = u16::from_le_bytes([w[0], w[1]]);
            self.wr16(MAC_IS + 4 * i as u64, w);
            self.wr16(MAC_IS + 12 + 4 * i as u64, w);
        }
        for i in 0..3 {
            self.wr16(COUNT_MASKS + 4 * i, 0);
        }
        self.wr(RX_FIFO, IN);
        self.wr(RX_FIFO, OUT);
        self.wr(RX_FIFO, ON | 1 << 7 | if matches!(chip.id, FE_P | EX) { 1 << 19 } else { 0 });
        // Without the CRC; frames to it, and to all groups (IPv6 is found
        // that way).
        for i in 0..4 {
            self.wr16(GROUPS + 4 * i, 0xFFFF);
        }
        self.wr16(RX_CONTROL, 1 << 15 | 1 << 14 | 1 << 13);
        // Bad frames go no further, but on an XL, which drops good ones too.
        self.wr(RX_FIFO_DROP, if chip.id == XL { 0 } else { BAD });
        self.wr16(RX_FIFO_DROP_FROM, if chip.fe_p_a0() { 0x178 } else { 0xB });
        self.wr(TX_FIFO, IN);
        self.wr(TX_FIFO, OUT);
        self.wr(TX_FIFO, ON);
        // VLAN tags stay in their frames.
        self.wr(RX_FIFO, 1 << 24);
        self.wr(TX_FIFO, 1 << 24);
        let room = self.regs.r8(MEMORY) as u32 * 4096;
        if room == 0 {
            self.wr16(RX_FIFO_GO_ON, 0x60);
            self.wr16(RX_FIFO_PAUSE, 0x80);
            // Frames to send go out whole.
            self.wr(TX_FIFO, 1 << 30);
        }
        if chip.fe_p_a0() {
            self.wr(TX_FIFO_END, self.rd(TX_FIFO_END) & !0b11);
        }
        self.wr8(TX_ARBITER, 1 << 6 | 1 << 4 | 1 << 2);
        self.wr8(TX_ARBITER, 1 << 1);
        if room != 0 {
            self.share(room);
        }
        self.wr8(ROOM_CONTROL + TX_SYNC, IN as u8);

        self.queue(TX, TX_AT);
        match chip {
            Chip { id: EC_U, rev: 1 } => self.wr16(Q_ALMOST + TX, 0x1A0),
            Chip { id: EX, rev: 2 } => self.wr(Q_FLAGS + TX, 1 << 31),
            _ => {}
        }
        for i in 0..N / 2 {
            self.offer(i);
        }
        fence(Ordering::SeqCst);
        self.queue(RX, RX_AT);
        if chip.id == EC_U && chip.rev >= 2 {
            self.wr(Q_FLAGS + RX, 1 << 24);
        }
        self.wr(Q_CONTROL + RX, Q_NO_SUMS);
        self.wr16(RING_FILLED + RX, 2 * RX_BUFS as u16);
        if matches!(chip.id, EX | SUPREME) {
            self.wr(RX_FIFO, 1 << 22);
        }
        self.negotiate(gigabit);
        self.lost = false;
        true
    }

    /// The ring it reports in.
    fn reports(&self) {
        for i in 0..REPORTS * 2 {
            self.rings.w32(self.skip + REPORTS_AT + 4 * i, 0);
        }
        fence(Ordering::SeqCst);
        self.wr(STATUS, IN);
        self.wr(STATUS, OUT);
        let at = self.rings.wide(self.skip + REPORTS_AT);
        self.wr(STATUS_LOW, at as u32);
        self.wr(STATUS_HIGH, (at >> 32) as u32);
        self.wr16(STATUS_LAST, REPORTS as u16 - 1);
        if self.chip == (Chip { id: EC, rev: 0 }) {
            // Faults of the first ones.
            self.wr16(STATUS_TX, 0xFFF);
            self.wr8(STATUS_FIFO, 0x21);
            self.wr8(STATUS_FIFO + 1, 7);
        } else {
            self.wr16(STATUS_TX, 10);
            self.wr8(STATUS_FIFO, 0x10);
            self.wr8(STATUS_FIFO + 1, if self.chip == (Chip { id: XL, rev: 0 }) { 4 } else { 0x10 });
            self.wr(STATUS_TIME, 0x190);
        }
        self.wr(STATUS_TX_TIME, 1000 * self.chip.clock());
        self.wr(STATUS, ON);
        for timer in [STATUS_TX_TIMER, STATUS_LEVEL_TIMER, STATUS_TIMER] {
            self.wr8(timer, START);
        }
    }

    /// Splits its `room` bytes of memory: two thirds to receive.
    fn share(&self, room: u32) {
        let rx = room * 2 / 3 / 1024 * 1024;
        for (q, start, end) in [(RX, 0, rx), (TX, rx, room)] {
            self.wr8(ROOM_CONTROL + q, OUT as u8);
            self.wr(ROOM_START + q, start / 8);
            self.wr(ROOM_END + q, (end - 1) / 8);
            self.wr(ROOM_WRITE + q, start / 8);
            self.wr(ROOM_READ + q, start / 8);
            if q == RX {
                self.wr(ROOM_PAUSE + q, rx.saturating_sub(8 << 10) / 8);
                self.wr(ROOM_GO_ON + q, rx.saturating_sub(16 << 10) / 8);
            } else {
                // Frames go out whole.
                self.wr8(ROOM_CONTROL + q, 1 << 5);
            }
            self.wr8(ROOM_CONTROL + q, ON as u8);
            self.regs.r8(ROOM_CONTROL + q);
        }
    }

    /// Turns on queue `q`, with its ring at `at`, empty.
    fn queue(&self, q: u64, at: usize) {
        for v in Q_ON {
            self.wr(Q_CONTROL + q, v);
        }
        self.wr16(Q_MARK + q, 0x600);
        self.wr(RING_CONTROL + q, IN);
        self.wr(RING_CONTROL + q, OUT);
        let at = self.rings.wide(self.skip + at);
        self.wr(RING_LOW + q, at as u32);
        self.wr(RING_HIGH + q, (at >> 32) as u32);
        self.wr16(RING_LAST + q, N as u16 - 1);
        self.wr(RING_CONTROL + q, ON);
        self.rd(RING_CONTROL + q);
    }

    /// Two descriptors, for `len` bytes at `at`, from place `i` of a ring on.
    fn describe(&self, ring: usize, i: usize, at: u64, what: u32) {
        let o = self.skip + ring + 8 * i;
        self.rings.w32(o, (at >> 32) as u32);
        self.rings.w32(o + 4, OWNED | HIGH_HALF);
        self.rings.w32(o + 8, at as u32);
        self.rings.w32(o + 12, OWNED | FRAME | what);
    }

    /// Buffer `i`, for the card to fill.
    fn offer(&self, i: usize) {
        self.describe(RX_AT, 2 * i, self.rx_bufs.wide(i * STEP), BUF as u32);
    }

    /// Both ways off, in an order that leaves no DMA under way.
    fn stop(&self) {
        self.wr16(MODE, self.regs.r16(MODE) & !MODE_ON);
        self.regs.r16(MODE);
        self.wr(Q_CONTROL + TX, Q_STOP);
        self.regs.until(1000, || {
            let idle = self.rd(Q_CONTROL + TX) & (Q_STOP | Q_IDLE) != 0;
            if !idle {
                self.wr(Q_CONTROL + TX, Q_STOP);
            }
            idle
        });
        self.wr8(ROOM_CONTROL + TX, (IN | OFF) as u8);
        self.wr8(MAC_MASK, 0);
        self.wr8(TX_ARBITER, 1);
        self.wr(Q_CONTROL + TX, Q_RESET);
        self.wr(RING_CONTROL + TX, IN);
        self.wr8(ROOM_CONTROL + TX, IN as u8);
        self.wr(TX_FIFO, IN);
        self.wr(MAC, 1 << 2);
        // Told to stop, the queue to receive would wait for a frame's end:
        // nothing more reaches it, then what it has goes out.
        self.wr8(ROOM_CONTROL + RX, OFF as u8);
        self.regs.until(1000, || self.regs.r8(ROOM_LEVEL_SHOWN + RX) == self.regs.r8(ROOM_LEVEL + RX));
        self.wr(Q_CONTROL + RX, Q_RESET);
        self.wr(RING_CONTROL + RX, IN);
        self.wr8(ROOM_CONTROL + RX, IN as u8);
        self.wr(RX_FIFO, IN);
    }

    fn phy(&self, reg: u16) -> Option<u16> {
        self.wr16(MDIO, reg << 6 | 1 << 5);
        self.regs.until(1000, || self.regs.r16(MDIO) & 1 << 4 != 0).then(|| self.regs.r16(MDIO_DATA))
    }

    fn phy_write(&self, reg: u16, v: u16) {
        self.wr16(MDIO_DATA, v);
        self.wr16(MDIO, reg << 6);
        self.regs.until(1000, || self.regs.r16(MDIO) & 1 << 3 == 0);
    }

    /// The PHY awake and set up for its model; None if there is none, else
    /// whether it can do a gigabit.
    fn phy_reset(&self) -> Option<bool> {
        // An 8055 may start with its registers on another page.
        self.phy_write(22, 0);
        if !wires::is_phy(self.phy(1)?) {
            return None;
        }
        let model = self.phy(3)? >> 4 & 0x3F;
        self.phy_write(0, self.phy(0)? & !(1 << 10 | 1 << 11));

        // The cable's pairs found, no sleep while there is none, polarity
        // put right.
        let v = self.phy(16)?;
        let v = match model {
            E1111 | E1112 | E1116 | E1116R | E1118 | E1149 | E1149R | PHYG65G => {
                let v = v & !0x302 | 0x60 | 1 << 11;
                if matches!(model, E1116 | E1116R) { v & !(1 << 2) } else { v }
            }
            E3082 => v & !0b10 | 0x30 | 1 << 11,
            E3016 => {
                self.phy_write(0x1C, self.phy(0x1C)? | 1);
                v & !(1 << 14 | 1 << 9) | 0x30 | 1 << 12
            }
            _ => v & !0x62 | 1 << 11,
        };
        self.phy_write(16, v);
        if matches!(model, E1116 | E1116R | E1149 | E1149R) {
            self.phy_write(22, 2);
            self.phy_write(16, self.phy(16)? | 1 << 3);
            self.phy_write(22, 0);
        }
        match model {
            E3082 | E1112 | E1118 | E1116 | E1116R => {}
            E3016 => {
                // Its lights, then a fault of its calibration.
                self.phy_write(0x16, 0xB54);
                self.phy_write(0x1D, 17);
                self.phy_write(0x1E, 0x3F60);
            }
            _ => self.phy_write(20, self.phy(20)? | 0x70),
        }
        self.phy_write(0, self.phy(0)? | 1 << 15);
        self.regs.until(1000, || self.phy(0).is_none_or(|v| v & 1 << 15 == 0));
        let more = self.phy(1)? & 1 << 8 != 0;
        Some(more && self.phy(15)? & 0b11 << 12 != 0 && !matches!(self.chip.id, FE | FE_P))
    }

    /// Offers all it can do to the other end, but pauses.
    fn negotiate(&self, gigabit: bool) {
        self.phy_write(4, 0x1E1);
        if gigabit {
            self.phy_write(9, 0x300);
        }
        self.phy_write(0, 1 << 12 | 1 << 9);
    }

    /// What it agreed on with the other end, if there is a link; None if the
    /// PHY does not answer.
    fn speed(&self) -> Option<Option<Speed>> {
        // It says once that the link was lost, then how it is.
        self.phy(1)?;
        if !wires::link(self.phy(1)?) {
            return Some(None);
        }
        Some(wires::speed_of_17(self.phy(17)?))
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    /// Whether there is a link; the card follows it, and is started again if
    /// it lost its way.
    pub fn link(&mut self) -> bool {
        // While another card is used nobody reads what this one reports: it
        // may well have sent them.
        let told = || {
            (0..REPORTS)
                .map(|i| self.skip + REPORTS_AT + 8 * ((self.report + i) % REPORTS))
                .take_while(|o| self.rings.r32(o + 4) & OWNED != 0)
                .any(|o| self.rings.r32(o + 4) >> 24 & 0x7F == SENT)
        };
        let waits = self.link.is_some() && self.tx_sent != self.tx_next && !told();
        if self.lost || self.stall.stuck(waits, self.tx_sent) {
            (self.link, self.lost) = (None, true);
            // Off the bus, all of it is ones.
            if self.restarts.again() && self.regs.r8(CHIP) == self.chip.id {
                self.stop();
                self.reset();
                self.up();
            }
            return false;
        }
        let Some(now) = self.speed().filter(|_| self.regs.r8(CHIP) == self.chip.id) else {
            (self.link, self.lost) = (None, true);
            return false;
        };
        self.restarts.fine();
        if now != self.link {
            self.link = now;
            match now {
                Some(speed) => {
                    // No pauses, and nothing found out by the MAC itself.
                    let v = match speed.mbit {
                        1000 => 1 << 7 | 1 << 3,
                        100 => 1 << 3,
                        _ => 0,
                    } | if speed.full { 1 << 5 } else { 0 };
                    self.wr16(MODE, v | 0b111 | 1 << 13 | 1 << 4 | MODE_ON);
                    self.regs.r16(MODE);
                    self.wr(MAC, 1 << 2);
                }
                None => self.wr16(MODE, self.regs.r16(MODE) & !MODE_ON),
            }
        }
        now.is_some()
    }

    /// Hands each frame received since the last call to `f`, at most a
    /// ring of them.
    pub fn receive(&mut self, mut f: impl FnMut(&[u8])) {
        let source = self.rd(INT_SOURCE);
        if self.lost || source == u32::MAX {
            return;
        }
        if source & LOST != 0 {
            self.lost = true;
            return;
        }
        // A queue of its MAC ran over, or dry, and stays shut until told.
        let mac = self.regs.r8(MAC_SOURCE);
        if mac & 1 << 1 != 0 {
            self.wr(RX_FIFO, 1 << 5);
        }
        if mac & 1 << 3 != 0 {
            self.wr(TX_FIFO, 1 << 6);
        }
        let (first, before) = (self.report, self.rx_next);
        for _ in 0..REPORTS {
            let o = self.skip + REPORTS_AT + 8 * self.report;
            let what = self.rings.r32(o + 4);
            if what & OWNED == 0 {
                break;
            }
            // The rest is read only after the card says it is there.
            fence(Ordering::Acquire);
            let v = self.rings.r32(o);
            self.rings.w32(o + 4, 0);
            self.report = (self.report + 1) % REPORTS;
            match what >> 24 & 0x7F {
                CAME => {
                    let i = self.rx_next;
                    if let Some(len) = self.rx_len(v, what as u16) {
                        f(self.rx_bufs.bytes(i * STEP, len));
                    }
                    self.offer(i);
                    self.rx_next = (i + 1) % (N / 2);
                    if self.rx_next == (before + RX_BUFS) % (N / 2) {
                        break;
                    }
                }
                SENT => {
                    // Not past what it was given.
                    let at = v as usize & 0xFFF;
                    let ahead = |to: usize| (to + N - self.tx_sent) % N;
                    if at >= N || ahead(at) > ahead(self.tx_next) {
                        self.lost = true;
                        return;
                    }
                    self.tx_sent = at;
                }
                _ => {}
            }
        }
        if self.rx_next != before {
            fence(Ordering::SeqCst);
            self.wr16(RING_FILLED + RX, (2 * (self.rx_next + RX_BUFS) % N) as u16);
        }
        if self.report != first {
            self.wr(STATUS, 1 << 4);
        }
    }

    /// The length of the frame, if what came is a good one.
    fn rx_len(&self, status: u32, len: u16) -> Option<usize> {
        let good = self.chip.fe_p_a0() || status & BAD == 0 && status & 1 << 8 != 0 && status >> 16 == len as u32;
        Some(len as usize).filter(|len| good && (14..=LONGEST).contains(len))
    }

    pub fn has_room(&self) -> bool {
        !self.lost && (self.tx_next + N - self.tx_sent) % N <= 2 * (TX_BUFS - 1)
    }

    /// Queues one frame; false if the ring is full or it is too long.
    pub fn send(&mut self, frame: &[u8]) -> bool {
        if !self.has_room() || frame.len() > BUF || frame.is_empty() {
            return false;
        }
        let buf = self.tx_next / 2 % TX_BUFS * STEP;
        self.tx_bufs.put(buf, frame);
        self.describe(TX_AT, self.tx_next, self.tx_bufs.wide(buf), LAST | frame.len() as u32);
        fence(Ordering::SeqCst);
        self.tx_next = (self.tx_next + 2) % N;
        self.wr16(RING_FILLED + TX, self.tx_next as u16);
        true
    }
}

#[cfg(test)]
mod tests;
