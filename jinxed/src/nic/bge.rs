//! Broadcom's gigabit network ports, BCM57xx and 577xx (NetXtreme and
//! NetLink), and the 100 megabit ones of the family: BCM5901 and 5906. In
//! very many Dells, HPs and Macs from 2003 on. No interrupts: `receive` is
//! called from the timer. Tried on the model in the tests only: QEMU has
//! none.
//!
//! Left out: BCM5700 to 5704, 5714, 5715 and 5780 (old servers, PCI-X) and
//! 5785, which are set up another way; all those with a fibre, or on a
//! server's backplane; BCM4401 and NetXtreme II (5706 on), which are other
//! chips. No frames longer than the usual, no pauses, and the firmware some
//! run to be managed from afar (ASF) is not told that jinxed is there.
//!
//! Written after OpenBSD's and FreeBSD's if_bge.c, if_bgereg.h and (for the
//! PHY) brgphy.c, whose notice is:
//!
//! Copyright (c) 2001 Wind River Systems
//! Copyright (c) 1997, 1998, 1999, 2001
//!      Bill Paul <wpaul@windriver.com>.  All rights reserved.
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
//!      This product includes software developed by Bill Paul.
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

/// The card's own 256 bytes on the PCI bus, by words. They answer when its
/// registers do not yet, and lead to its memory.
pub trait Config {
    fn get(&self, at: u8) -> u32;
    fn set(&self, at: u8, v: u32);
}

/// The chips, the old first: later ones have what those before them do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Asic {
    B5705,
    B5750,
    B5752,
    /// The one of 100 megabit, with a processor of its own to start it.
    B5906,
    B5755,
    B5787,
    B5784,
    B5761,
    B57780,
    B5717,
    B5719,
    B5720,
    B57765,
    B57766,
    B5762,
}

use Asic::*;

/// A chip: its kind, its whole number with the stepping, and the card's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chip {
    asic: Asic,
    id: u32,
    device: u16,
}

/// The later ones say what they are in a register of their own.
const IDS_LATE: [u16; 11] = [0x1655, 0x1656, 0x1665, 0x1657, 0x165F, 0x1643, 0x16F3, 0x1687, 0x1642, 0x1683, 0x1641];
const IDS_57765: [u16; 10] = [0x16B0, 0x1682, 0x16B4, 0x1686, 0x16B1, 0x16B7, 0x16B5, 0x16B3, 0x16B2, 0x16B6];
const IDS: [u16; 44] = [
    0x1653, 0x1654, 0x165D, 0x165E, 0x166E, 0x1696, 0x169C, 0x170D, 0x170E, 0x16FF, // 5705, 5782, 5788, 5901, 5903
    0x1659, 0x1676, 0x1677, 0x167C, 0x167D, 0x167E, 0x16F7, 0x16FD, 0x16FE, 0x16DD, 0x169D, // 5721, 575x, 5781, 5789
    0x1600, 0x1601, 0x167B, 0x1673, // 5752, 5755
    0x165A, 0x167A, 0x1672, 0x1674, 0x169A, 0x169B, 0x1693, 0x167F, // 5722, 5754, 5756, 5786, 5787
    0x165B, 0x1684, 0x1698, 0x1681, 0x1680, 0x1690, 0x1691, 0x1692, 0x1694, // 5723, 5764, 5784, 5761, 577x0
    0x1712, 0x1713, // 5906
];
/// Those of 100 megabit, though the PHY of some says more.
const SLOW: [u16; 11] = [0x170D, 0x170E, 0x166E, 0x167E, 0x16FE, 0x167F, 0x1694, 0x16B2, 0x16B6, 0x1712, 0x1713];

/// The chip of card `device` (vendor 0x14E4), if known.
pub fn chip(device: u16, config: &impl Config) -> Option<Chip> {
    let late = IDS_LATE.contains(&device);
    if !late && !IDS_57765.contains(&device) && !IDS.contains(&device) {
        return None;
    }
    let mut id = config.get(CONTROL) >> 16;
    if id >> 12 == 0xF {
        id = config.get(if late { 0xF4 } else if IDS_57765.contains(&device) { 0xFC } else { 0xBC });
    }
    // The 5717 C is a 5720 inside.
    if id == 0x0571_7200 {
        id = 0x0572_0000;
    }
    let asic = match id >> 12 {
        0x3 => B5705,
        0x4 => B5750,
        0x6 => B5752,
        0xA => B5755,
        0xB => B5787,
        0xC => B5906,
        0x5717 => B5717,
        0x5719 => B5719,
        0x5720 => B5720,
        0x5761 => B5761,
        0x5762 => B5762,
        0x5784 => B5784,
        0x57785 => B57765,
        0x57766 => B57766,
        0x57780 => B57780,
        _ => return None,
    };
    Some(Chip { asic, id, device })
}

impl Chip {
    fn new(self) -> bool {
        self.asic >= B5717
    }

    /// 5717, 5719 and 5720: up to four ports on a chip, for servers.
    fn ports(self) -> bool {
        matches!(self.asic, B5717 | B5719 | B5720)
    }

    fn slow(self) -> bool {
        SLOW.contains(&self.device)
    }

    /// Whether it has a second processor (the APE) for a manager from afar,
    /// with registers behind BAR 2: the card is shared with it.
    pub fn shared(self) -> bool {
        self.ports() || matches!(self.asic, B5761 | B5762)
    }

    /// Its power is seen to by a part of its own.
    fn saves(self) -> bool {
        self.new() || matches!(self.asic, B5784 | B5761 | B57780)
    }
}

/// On the PCI bus: its command, its cache line, how it answers there and
/// what it is, how it reads and writes memory, its state, and the window on
/// its registers and its memory.
const COMMAND: u8 = 0x04;
const CACHE: u8 = 0x0C;
const CONTROL: u8 = 0x68;
/// Words of 64 bits are swapped, not their bytes; no interrupts; the
/// windows are open; (in a reset) its state may be written.
const CONTROL_ALWAYS: u32 = 1 << 1 | 1 << 3 | 1 << 7;
const CONTROL_STATE: u32 = 1 << 4;
const MEMORY: u8 = 0x6C;
const STATE: u8 = 0x70;
const STATE_SHARED: u32 = 0b111 << 16;
const REG_AT: u8 = 0x78;
const REG: u8 = 0x80;
const MEM_AT: u8 = 0x7C;
const MEM: u8 = 0x84;

/// Mailboxes: interrupts off, how far the ring of buffers to receive is
/// filled, how far what came was taken, how far the ring to send is filled.
/// (Those of a 5906 are elsewhere.)
const MBX_QUIET: u64 = 0x204;
const MBX_RX: u64 = 0x26C;
const MBX_RX_LONG: u64 = 0x274;
const MBX_CAME: u64 = 0x284;
const MBX_TX: u64 = 0x304;
const MBX_TX_INSIDE: u64 = 0x384;
const MBX_5906: u64 = 0x5600;

const MAC: u64 = 0x400;
const HALF: u32 = 1 << 1;
const PORT: u32 = 0b11 << 2;
const PORT_SLOW: u32 = 1 << 2;
const PORT_GIGABIT: u32 = 1 << 3;
const MAC_SHARED: u32 = 1 << 27 | 1 << 28;
/// It reads and writes memory, and counts from 0.
const MAC_ALWAYS: u32 = 0b111 << 21 | 0b11 << 11 | 0b11 << 14;
const MAC_STATUS: u64 = 0x404;
const ADDRESS: u64 = 0x410;
const BACKOFF: u64 = 0x438;
const LONGEST: u64 = 0x43C;
const MDIO: u64 = 0x44C;
const MDIO_BUSY: u32 = 1 << 29;
const MDIO_MODE: u64 = 0x454;
/// The 5705 looks at its PHY by itself.
const MDIO_LOOKS: u32 = 1 << 4;
const TX_MODE: u64 = 0x45C;
const GAPS: u64 = 0x464;
const RX_MODE: u64 = 0x468;
const GROUPS: u64 = 0x470;
const RULES: u64 = 0x500;
const RX_LOW: u64 = 0x504;
const FIBRE: u64 = 0x5B4;
/// Its parts, one after the other; bit 1 of each is on.
const ON: u32 = 1 << 1;
const SEND_DATA: u64 = 0xC00;
const SEND_COUNTS: u64 = 0xC08;
const PIPELINE: u64 = 0xC20;
const SEND_DONE: u64 = 0x1000;
const SEND_PICK: u64 = 0x1400;
const SEND_RING: u64 = 0x1800;
const SEND_RING_DONE: u64 = 0x1C00;
const LISTS: u64 = 0x2000;
const LISTS_CFG: u64 = 0x2010;
const LISTS_COUNTS: u64 = 0x2014;
const RX_DATA: u64 = 0x2400;
/// The ring of buffers to receive; the one for long frames is off.
const RX_LONG_RING: u64 = 0x2440;
const RX_RING: u64 = 0x2450;
const RX_DATA_DONE: u64 = 0x2800;
const RX_BUFS_IN: u64 = 0x2C00;
const RX_AHEAD: u64 = 0x2C18;
const RX_LONG_AHEAD: u64 = 0x2C1C;
const RX_LEFT: u64 = 0x2D00;
const RX_BUFS_DONE: u64 = 0x3000;
const CLOCK_OWN: u64 = 0x3624;
const PHY_STRAP: u64 = 0x3664;
const PADS: u64 = 0x3668;
/// It tells how far it is, in memory.
const TELL: u64 = 0x3C00;
const TELL_SHORT: u32 = 1 << 8;
const TELL_NOW: u32 = 1 << 3;
const TELL_AFTER: u64 = 0x3C08;
const TELL_AT: u64 = 0x3C38;
const ARBITER: u64 = 0x4000;
const POOL: u64 = 0x4400;
const POOL_LOW: u64 = 0x4410;
const POOL_RINGS: u64 = 0x4434;
const READER: u64 = 0x4800;
const READER_LIMIT: u64 = 0x4900;
const READER_BURST: u64 = 0x4910;
const READER_LENGTHS: u64 = 0x4BE0;
const WRITER: u64 = 0x4C00;
const CPU_5906: u64 = 0x5100;
const QUEUES_RESET: u64 = 0x5C00;
const MODE: u64 = 0x6800;
const MODE_ALWAYS: u32 = 1 << 2 | 0b11 << 4;
/// The way between a 5720 and its manager.
const MODE_MANAGER: u32 = 0b11 << 6 | 1 << 15 | 1 << 18;
const MODE_THERE: u32 = 1 << 16;
const MISC: u64 = 0x6804;
/// Its timers' clock: 66 MHz, by 65.
const MISC_CLOCK: u32 = 65 << 1;
const LOCAL: u64 = 0x6808;
const CPU_5906_MORE: u64 = 0x6890;
const BOOT_FAST: u64 = 0x6894;
/// Its flash.
const FLASH: u64 = 0x7000;
const FLASH_AT: u64 = 0x700C;
const FLASH_DATA: u64 = 0x7010;
const FLASH_LOCK: u64 = 0x7020;
const FLASH_OPEN: u64 = 0x7024;
/// Undocumented, of its line to the PC.
const LINE: u64 = 0x7C00;
const LINE_OLD: u64 = 0x7E2C;
/// The window on its memory: the rings are described there.
const WINDOW: u64 = 0x8000;

/// In its memory: what is described of the ring to send and of what came;
/// where its firmware says it is there, and what the board is.
const MEM_TX: u32 = 0x100;
const MEM_CAME: u32 = 0x200;
const MEM_COUNTS: core::ops::Range<u32> = 0x300..0xB50;
const MEM_BOOT: u32 = 0xB50;
const MEM_BOARD: u32 = 0xB54;
const MEM_ADDRESS: u32 = 0xC14;
const MAGIC: u32 = 0x4B65_7654;

/// Of the second processor: whether it runs, what we tell it, and its locks.
const APE_EVENT: u64 = 0xC;
const APE_THERE: u64 = 0x4000;
const APE_READY: u64 = 0x400C;
const APE_US: u64 = 0x4200;
const APE_EVENTS: u64 = 0x4300;
const LOCK_RESET: u64 = 1;
const LOCK_MEMORY: u64 = 4;
/// The PHY of each port.
const LOCK_PHY: [u64; 4] = [0, 2, 3, 5];

/// The rings, as long as the card wants them; only so many buffers.
const RING: usize = 512;
const RX_BUFS: usize = 256;
const TX_BUFS: usize = 64;
/// No longer frame is taken.
const BUF: usize = 1536;
const STEP: usize = 2048;

/// Where each is: how far the card is, the ring to send, the one of buffers
/// to receive, and what came.
const TOLD: usize = 0;
const TX_AT: usize = 0x1000;
const RX_AT: usize = 0x3000;
const CAME_AT: usize = 0x7000;
const RINGS: usize = CAME_AT + 1024 * 32;

pub struct Bge<R, C> {
    chip: Chip,
    regs: R,
    config: C,
    /// The second processor's registers, if it runs.
    ape: Option<R>,
    /// Which port of the chip it is.
    port: u8,
    /// Its PCI Express capability; 0: on plain PCI.
    express: u8,
    phy: u32,
    rings: Dma,
    rx_bufs: Dma,
    tx_bufs: Dma,
    /// The last place filled with a buffer, and the next of what comes.
    rx_last: usize,
    came: usize,
    tx_next: usize,
    mac: [u8; 6],
    link: Option<Speed>,
    /// It is held back until some frames were sent: a fault of the 5719 and
    /// 5720.
    held: bool,
    /// Told to say how far it is.
    now: bool,
    lost: bool,
    /// It was started: from here on the timer calls, and stops the whole PC
    /// while it waits.
    timer: bool,
    /// Reset, but not ready yet: what the reset took from it, and for how
    /// many looks.
    resetting: Option<(Kept, u8)>,
    /// How many times in a row its PHY could not be asked.
    refused: u8,
    restarts: Restarts,
    stall: Stall,
}

/// What a reset takes: the MAC's bits, then two PCI registers.
#[derive(Clone, Copy)]
struct Kept {
    mac: u32,
    cache: u32,
    command: u32,
}

impl<R: Regs, C: Config> Bge<R, C> {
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

    fn mailbox(&self, r: u64, v: usize) {
        self.wr(r + if self.chip.asic == B5906 { MBX_5906 } else { 0 }, v as u32);
    }

    /// The 5906 has no memory there.
    fn hole(&self, at: u32) -> bool {
        self.chip.asic == B5906 && (MEM_COUNTS.start..0x4000).contains(&at)
    }

    fn mem(&self, at: u32) -> u32 {
        if self.hole(at) {
            return 0;
        }
        self.config.set(MEM_AT, at);
        let v = self.config.get(MEM);
        self.config.set(MEM_AT, 0);
        v
    }

    fn mem_write(&self, at: u32, v: u32) {
        if !self.hole(at) {
            self.config.set(MEM_AT, at);
            self.config.set(MEM, v);
            self.config.set(MEM_AT, 0);
        }
    }

    /// Starts the card, port `port` of its chip, whose PCI Express
    /// capability is at `express` (0: none). `ape` are the registers behind
    /// BAR 2, if it is `shared`, and `last` the address it had before a
    /// sleep, if any. `memory` gives so many zeroed frames in a
    /// row, and `bus_master` lets the card reach them, once it has forgotten
    /// the firmware's.
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        chip: Chip,
        regs: R,
        ape: Option<R>,
        config: C,
        port: u8,
        express: u8,
        last: [u8; 6],
        mut memory: impl FnMut(u64) -> Option<u64>,
        bus_master: impl FnOnce(),
    ) -> Option<Bge<R, C>> {
        if port > 3 || chip.shared() != ape.is_some() {
            return None;
        }
        let mut c = Bge {
            chip,
            regs,
            config,
            ape,
            port,
            express,
            phy: 1,
            rings: Dma::new(&mut memory, RINGS)?,
            rx_bufs: Dma::new(&mut memory, RX_BUFS * STEP)?,
            tx_bufs: Dma::new(&mut memory, TX_BUFS * STEP)?,
            rx_last: 0,
            came: 0,
            tx_next: 0,
            mac: [0; 6],
            link: None,
            held: false,
            now: false,
            lost: true,
            timer: false,
            resetting: None,
            refused: 0,
            restarts: Restarts::default(),
            stall: Stall::default(),
        };
        // How its registers read, before any is.
        c.config.set(CONTROL, CONTROL_ALWAYS | 1);
        if c.rd(MODE) == u32::MAX {
            return None;
        }
        if chip.ports() {
            let fibre = if chip.id == 0x0571_7000 { c.rd(PHY_STRAP) & 1 << 5 } else { c.rd(FIBRE) & 1 << 8 };
            if fibre != 0 {
                return None;
            }
            c.phy = port as u32 + 1;
        }
        // Asked again and again, a 5788 does something else.
        c.now = !(chip.asic == B5705 && matches!(c.rd(MISC) & 0x1_E000, 0x1_0000 | 0x1_8000));
        if chip.shared() {
            c.share();
        }
        let before = c.address();
        let kept = c.reset();
        c.regs.delay(if chip.id == 0x4000 { 600_000 } else if express != 0 { 100_000 } else { 1000 });
        c.back(kept);
        // Its firmware is done; there is none on some boards.
        if !c.regs.until(1_000_000, || c.ready()) && chip.asic == B5906 {
            return None;
        }
        if chip.id == 0x5778_5000 {
            c.regs.delay(10_000);
        }
        if !c.prepare() {
            return None;
        }
        // A fibre, by what the board says.
        if c.mem(MEM_BOARD) == MAGIC && c.mem(MEM_BOARD + 4) & 0x30 == 0x20 {
            return None;
        }
        c.mac = [c.address_kept(), before, last].into_iter().find(|&m| is_card(m))?;
        bus_master();
        let up = c.up();
        c.timer = true;
        up.then_some(c)
    }

    /// Waits for `done`, up to `us`, or for a millisecond in the timer.
    fn wait(&self, us: u32, done: impl FnMut() -> bool) -> bool {
        self.regs.until(if self.timer { us.min(1000) } else { us }, done)
    }

    /// The address its firmware left in its memory, or the 5906's flash has.
    fn address_kept(&self) -> [u8; 6] {
        let (first, rest) = if self.chip.asic == B5906 {
            (self.flash(0x10), self.flash(0x14))
        } else {
            (self.mem(MEM_ADDRESS), self.mem(MEM_ADDRESS + 4))
        };
        // It says "HK" before it.
        if self.chip.asic != B5906 && first >> 16 != 0x484B {
            return [0; 6];
        }
        let ([_, _, a, b], [c, d, e, f]) = (first.to_be_bytes(), rest.to_be_bytes());
        [a, b, c, d, e, f]
    }

    fn address(&self) -> [u8; 6] {
        let ([_, _, a, b], [c, d, e, f]) = (self.rd(ADDRESS).to_be_bytes(), self.rd(ADDRESS + 4).to_be_bytes());
        [a, b, c, d, e, f]
    }

    /// Its flash for us, not for its own firmware.
    fn flash_lock(&self) -> bool {
        self.wr(FLASH_LOCK, 1 << 1);
        self.wait(160_000, || self.rd(FLASH_LOCK) & 1 << 9 != 0)
    }

    /// A word of its flash, 0 if it does not answer.
    fn flash(&self, at: u32) -> u32 {
        const DONE: u32 = 1 << 3;
        if !self.flash_lock() {
            return 0;
        }
        let open = self.rd(FLASH_OPEN);
        self.wr(FLASH_OPEN, open | 1);
        self.wr(FLASH_AT, at);
        self.wr(FLASH, DONE | 1 << 4 | 0b11 << 7);
        self.regs.delay(10);
        let done = self.regs.until(100_000, || self.rd(FLASH) & DONE != 0);
        self.regs.delay(10);
        let v = if done { self.rd(FLASH_DATA) } else { 0 };
        self.wr(FLASH_OPEN, open);
        self.wr(FLASH_LOCK, 1 << 5);
        self.rd(FLASH_LOCK);
        v
    }

    /// Meets the second processor: old locks opened, and whether it runs.
    fn share(&mut self) {
        let Some(ape) = self.ape else { return };
        self.config.set(STATE, self.config.get(STATE) | STATE_SHARED);
        for lock in 0..8 {
            ape.w32(self.ape_locks().1 + 4 * lock, self.ape_us(lock));
        }
        if ape.r32(APE_THERE) != 0x4150_4521 || ape.r32(APE_READY) & 1 << 8 == 0 {
            self.ape = None;
        }
    }

    /// Where a lock is asked for, and where it is given.
    fn ape_locks(&self) -> (u64, u64) {
        if self.chip.asic == B5761 { (0x2C, 0x4C) } else { (0x8400, 0x8420) }
    }

    /// The bit that is us in lock `lock`.
    fn ape_us(&self, lock: u64) -> u32 {
        if self.port == 0 || LOCK_PHY.contains(&lock) { 1 << 12 } else { 1 << self.port }
    }

    fn ape_open(&self, lock: u64) {
        if let Some(ape) = self.ape {
            ape.w32(self.ape_locks().1 + 4 * lock, self.ape_us(lock));
        }
    }

    /// Whether what `lock` is for is not in the other processor's hands, but
    /// ours until `ape_open`.
    fn lock(&self, lock: u64) -> bool {
        let Some(ape) = self.ape else { return true };
        let (ask, given) = self.ape_locks();
        ape.w32(ask + 4 * lock, self.ape_us(lock));
        let ours = self.wait(100_000, || ape.r32(given + 4 * lock) == self.ape_us(lock));
        if !ours {
            self.ape_open(lock);
        }
        ours
    }

    /// `f` with `lock`. If the other processor does not let go of it, `f` is
    /// not run.
    fn locked<T>(&self, lock: u64, f: impl FnOnce() -> T) -> Option<T> {
        if !self.lock(lock) {
            return None;
        }
        let got = f();
        self.ape_open(lock);
        Some(got)
    }

    /// The second processor is told that a driver starts.
    fn ape_started(&self) {
        let Some(ape) = self.ape else { return };
        const HOST: u32 = 0x484F_5354;
        let times = if ape.r32(APE_US) == HOST { ape.r32(APE_US + 8).wrapping_add(1) } else { 0 };
        ape.w32(APE_US + 8, times);
        ape.w32(APE_US, HOST);
        ape.w32(APE_US + 4, 0x20);
        // Which driver: the reference's number, as there is none for ours.
        ape.w32(APE_US + 0xC, 0xF601_0000);
        ape.w32(APE_US + 0x10, 1);
        // No heartbeat will come.
        ape.w32(APE_US + 0x14, 0);
        ape.w32(APE_US + 0x1C, 1);
        const WAITING: u32 = 1 << 31;
        self.regs.until(1000, || {
            self.locked(LOCK_MEMORY, || {
                let free = ape.r32(APE_EVENTS) & WAITING == 0;
                if free {
                    ape.w32(APE_EVENTS, WAITING | 1 << 16 | 0x500 | 1 << 4);
                }
                free
            })
            // No lock: no use to wait more.
            .is_none_or(|free| {
                if free {
                    ape.w32(APE_EVENT, 1);
                }
                free
            })
        });
    }

    /// Everything in it stops, but what it reads and writes is not over at
    /// once.
    fn stop(&self) {
        for part in [
            RX_MODE, RX_BUFS_IN, LISTS, RX_DATA, RX_DATA_DONE, RX_BUFS_DONE, SEND_PICK, SEND_RING, SEND_DATA, READER, SEND_DONE,
            SEND_RING_DONE, TELL, WRITER,
        ] {
            self.set(part, ON, 0);
            self.wait(10_000, || self.rd(part) & ON == 0);
        }
        self.wr(QUEUES_RESET, !0);
        self.wr(QUEUES_RESET, 0);
    }

    /// What of the MAC's mode a reset leaves as it was.
    fn mac_kept(&self) -> u32 {
        HALF | PORT | if self.ape.is_some() { MAC_SHARED } else { 0 }
    }

    /// Starts a reset. It cannot be spoken to for 100 ms (on PCI Express;
    /// the first 5750 600), then `back` has to come.
    fn reset(&self) -> Kept {
        let (asic, express, id) = (self.chip.asic, self.express != 0, self.chip.id);
        self.stop();
        self.ape_started();
        let mac = self.rd(MAC) & self.mac_kept();
        // Not while its firmware reads its flash.
        self.flash_lock();
        // If it is not given: as the reference, all the same.
        self.lock(LOCK_RESET);
        let kept = Kept { mac, cache: self.config.get(CACHE), command: self.config.get(COMMAND) };
        self.config.set(CONTROL, CONTROL_ALWAYS | CONTROL_STATE);
        if asic == B5752 || asic >= B5755 {
            self.wr(BOOT_FAST, 0);
        }
        self.mem_write(MEM_BOOT, MAGIC);
        let mut reset = MISC_CLOCK | 1;
        if express {
            if !self.chip.new() && self.rd(LINE_OLD) == 0x60 {
                self.wr(LINE_OLD, 0x20);
            }
            if id != 0x4000 {
                // Its line to the PC is not negotiated again.
                self.wr(MISC, 1 << 29);
                reset |= 1 << 29;
            }
        }
        if asic == B5906 {
            self.set(CPU_5906, 0, 1 << 27);
            self.set(CPU_5906_MORE, 1 << 22, 0);
        }
        if !self.chip.saves() {
            // The PHY stays awake.
            reset |= 1 << 26;
        }
        if matches!(asic, B5705 | B5906) {
            self.config.set(REG_AT, MISC as u32);
            self.config.set(REG, reset);
        } else if express {
            self.wr(MISC, reset);
        } else {
            self.mem_write(MISC as u32, reset);
        }
        kept
    }

    /// What a reset took from the PCI bus given back.
    fn back(&self, kept: Kept) {
        let asic = self.chip.asic;
        if self.express != 0 {
            if self.chip.id == 0x4000 {
                self.config.set(0xC4, self.config.get(0xC4) | 1 << 15);
            }
            // In its writes, order and the cache matter; the most it may
            // read at once; and old errors go.
            let at = self.express + 8;
            let most = if matches!(asic, B5719 | B5720) { 4 } else { 5 };
            self.config.set(at, self.config.get(at) & 0xFFFF & !(1 << 4 | 1 << 11 | 7 << 12) | most << 12 | 0xF << 16);
        }
        self.config.set(CONTROL, CONTROL_ALWAYS | CONTROL_STATE);
        self.config.set(STATE, 0b11 << 5 | if self.ape.is_some() { STATE_SHARED } else { 0 });
        self.config.set(CACHE, kept.cache);
        self.config.set(COMMAND, kept.command);
        self.wr(ARBITER, ON);
        self.wr(MODE, self.swaps());
        self.set(MAC, self.mac_kept(), kept.mac);
        self.regs.delay(40);
        self.ape_open(LOCK_RESET);
    }

    /// Whether its own firmware is done after a reset.
    fn ready(&self) -> bool {
        if self.chip.asic == B5906 { self.rd(CPU_5906) & 1 << 26 != 0 } else { self.mem(MEM_BOOT) == !MAGIC }
    }

    /// How words and bytes are swapped on their way: on a PC, frames only.
    fn swaps(&self) -> u32 {
        MODE_ALWAYS | if self.chip.asic == B5720 { MODE_MANAGER } else { 0 }
    }

    /// After a reset: how it is on the PCI bus, and its modes. False if it is
    /// not there any more.
    fn prepare(&self) -> bool {
        let asic = self.chip.asic;
        if self.express != 0 && !self.chip.new() && self.chip.id != 0x4000 {
            self.set(LINE, 0, 1 << 25);
        }
        if asic == B5720 {
            self.set(CLOCK_OWN, 1 << 31, 0);
        }
        if self.rd(MODE) == u32::MAX {
            return false;
        }
        self.config.set(CONTROL, CONTROL_ALWAYS | 1);
        for at in MEM_COUNTS.step_by(4) {
            self.mem_write(at, 0);
        }
        // Or it hangs as it sends.
        if asic == B57766 || asic == B57765 && self.chip.id >> 8 != 0x57_7850 {
            self.set(PADS, 0, 1 << 18);
        }
        let marks = if self.express == 0 {
            // Plain PCI.
            7 << 16 | 7 << 19 | if matches!(asic, B5705 | B5750) { 0 } else { 0xF }
        } else if self.config.get(self.express + 4) & 7 != 0 {
            7 << 19
        } else {
            3 << 19
        };
        let tagged = if matches!(asic, B5719 | B5720) { 1 << 7 } else { 0 };
        self.config.set(MEMORY, 6 << 24 | 7 << 28 | marks | tagged);
        let manager = if matches!(asic, B5720 | B5762) { self.rd(MODE) & MODE_MANAGER } else { 0 };
        self.wr(MODE, self.swaps() | manager | 1 << 26 | 1 << 17 | 1 << 20);
        // It does not do "write and invalidate" right.
        self.config.set(COMMAND, self.config.get(COMMAND) & 0xFFFF & !(1 << 4));
        self.wr(MISC, MISC_CLOCK);
        if asic == B5906 {
            self.regs.delay(40);
            self.set(MISC, 1 << 21, 0);
            self.rd(MISC);
            self.regs.delay(40);
        }
        true
    }

    /// Describes a ring in its memory: where it is, how long (or bit 1: off),
    /// and where the card keeps its part of it.
    fn describe(&self, at: u32, ring: u64, len: u32, inside: u32) {
        let at = WINDOW + at as u64;
        self.wr(at, (ring >> 32) as u32);
        self.wr(at + 4, ring as u32);
        self.wr(at + 12, inside);
        self.wr(at + 8, len);
    }

    /// How long the ring of what came is.
    fn came_n(&self) -> usize {
        if self.chip.new() { 1024 } else { 512 }
    }

    /// Starts it again, a step at each look: the timer cannot wait for it.
    fn again(&mut self) {
        self.link = None;
        let Some((kept, looks)) = self.resetting else {
            // Off the bus, all of it is ones.
            if self.restarts.again() && self.rd(MODE) != u32::MAX {
                self.resetting = Some((self.reset(), 0));
            }
            return;
        };
        // Half a second a look at least (`Looks`). (And two for the first 5750's 600 ms.)
        self.resetting = Some((kept, looks + 1));
        let first = if self.chip.id == 0x4000 { 1 } else { 0 };
        if looks < first {
            return;
        }
        if looks == first {
            self.back(kept);
        }
        let ready = self.ready();
        if !ready && looks < first + 2 {
            return;
        }
        self.resetting = None;
        if (ready || self.chip.asic != B5906) && self.prepare() {
            self.up();
        }
    }

    /// Everything after a reset: empty rings, all of the card's settings,
    /// and the PHY looking for a link. False if it does not do as told.
    fn up(&mut self) -> bool {
        (self.link, self.lost, self.refused) = (None, true, 0);
        for w in 0..8 {
            self.rings.w32(TOLD + 4 * w, 0);
        }
        for i in 0..RX_BUFS {
            self.offer(i, i);
        }
        (self.rx_last, self.came, self.tx_next) = (RX_BUFS - 1, 0, 0);
        fence(Ordering::SeqCst);
        if !self.blocks() {
            return false;
        }

        self.wr(LONGEST, 1522);
        let [a, b, c, d, e, f] = self.mac;
        self.wr(ADDRESS, u32::from_be_bytes([0, 0, a, b]));
        self.wr(ADDRESS + 4, u32::from_be_bytes([c, d, e, f]));
        // All groups (IPv6 is found that way), and VLAN tags left in.
        for k in 0..4 {
            self.wr(GROUPS + 4 * k, !0);
        }
        self.set(RX_MODE, 1 << 8, 1 << 10);
        self.mailbox(MBX_RX, self.rx_last);
        if self.chip.id == 0x3000 {
            // The first 5705 needs time to read its first buffer.
            self.regs.until(200, || self.mem(0x6008) == BUF as u32);
        }
        self.mailbox(MBX_TX, 0);
        self.mailbox(MBX_TX_INSIDE, 0);
        // It would lock up as it sends.
        let fix = if self.chip.asic >= B5906 { 1 << 8 } else { 0 };
        self.set(TX_MODE, 0, fix | ON);
        self.regs.delay(100);
        let ipv6 = if self.chip.asic >= B5755 { 1 << 24 } else { 0 };
        let parts = if self.chip.asic == B5762 { 1 << 25 } else { 0 };
        self.set(RX_MODE, 0, ipv6 | parts | ON);
        self.regs.delay(10);
        self.wr(RX_LOW, if self.chip.asic >= B57765 { 1 } else { 2 });
        self.set(MODE, 0, MODE_THERE);
        self.mailbox(MBX_QUIET, 1);
        if self.locked(LOCK_PHY[self.port as usize], || self.negotiate()) != Some(true) {
            return false;
        }
        self.lost = false;
        true
    }

    /// Each part of the card, set up and turned on in the order it wants.
    fn blocks(&mut self) -> bool {
        let (asic, new, ports) = (self.chip.asic, self.chip.new(), self.chip.ports());
        self.wr(MEM_AT as u64, 0);
        let (low, high) = match asic {
            _ if new => (0x2A, 0xA0),
            B5906 => (0x04, 0x10),
            _ => (0x10, 0x60),
        };
        self.wr(POOL_LOW, 0);
        self.wr(POOL_LOW + 4, low);
        self.wr(POOL_LOW + 8, high);
        self.wr(POOL_RINGS, 5);
        self.wr(POOL_RINGS + 4, 10);
        self.wr(POOL, ON | 1 << 4 | if asic == B5719 { 1 << 31 } else { 0 });
        if !self.regs.until(20_000, || self.rd(POOL) & ON != 0) {
            return false;
        }
        self.wr(QUEUES_RESET, !0);
        self.wr(QUEUES_RESET, 0);
        if !self.regs.until(20_000, || self.rd(QUEUES_RESET) == 0) {
            return false;
        }

        let at = self.rings.wide(RX_AT);
        self.wr(RX_RING, (at >> 32) as u32);
        self.wr(RX_RING + 4, at as u32);
        // (The later ones are told the longest frame here too.)
        self.wr(RX_RING + 8, (RING as u32) << 16 | if new { (BUF as u32) << 2 } else { 0 });
        self.wr(RX_RING + 12, if ports { 0x4_0000 } else { 0x6000 });
        self.mailbox(MBX_RX, 0);
        if new && self.chip.id != 0x0571_9000 {
            self.wr(RX_LONG_RING, 0);
            self.wr(RX_LONG_RING + 4, 0);
            self.wr(RX_LONG_RING + 8, 0b11);
            self.wr(RX_LONG_RING + 12, if ports { 0x4_4400 } else { 0x7000 });
            self.mailbox(MBX_RX_LONG, 0);
            self.wr(RX_LONG_AHEAD, 8);
        }
        if matches!(self.chip.id, 0xC000..=0xC002) {
            self.set(PIPELINE, 0b11, 0b10);
        }
        self.wr(RX_AHEAD, 8);
        if new {
            self.wr(RX_LEFT, 4);
            self.wr(RX_LEFT + 4, 4);
        }

        const OFF: u32 = 1 << 1;
        let sends = if ports { 4 } else if new { 2 } else { 1 };
        for n in 0..sends {
            self.describe(MEM_TX + 16 * n, 0, OFF, 0);
        }
        self.describe(MEM_TX, self.rings.wide(TX_AT), (RING as u32) << 16, 0x4000);
        let came = if ports { 16 } else if new || asic == B5755 { 4 } else { 1 };
        let len = (self.came_n() as u32) << 16;
        for n in 0..came {
            self.describe(MEM_CAME + 16 * n, 0, len | OFF, 0);
            self.mailbox(MBX_CAME + 8 * n as u64, 0);
        }
        self.describe(MEM_CAME, self.rings.wide(CAME_AT), len, 0);

        self.wr(BACKOFF, self.mac.iter().map(|&b| b as u32).sum::<u32>() & 0x3FF);
        let manager = if matches!(asic, B5720 | B5762) { self.rd(GAPS) & 0xFFFF_0000 } else { 0 };
        self.wr(GAPS, 0x2620 | manager);
        self.wr(RULES, 8);
        self.wr(LISTS_CFG, 0x181);
        self.wr(LISTS_COUNTS + 4, 0x7B_FFFF);
        self.wr(LISTS_COUNTS, 1);

        self.wr(TELL, 0);
        if !self.regs.until(20_000, || self.rd(TELL) & ON == 0) {
            return false;
        }
        // It tells how far it is 150 µs after a frame, or after so many.
        for (k, v) in [150, 300, 64, 400].into_iter().enumerate() {
            self.wr(TELL_AFTER + 4 * k as u64, v);
        }
        self.wr(TELL_AFTER + 0x18, 0);
        self.wr(TELL_AFTER + 0x1C, 0);
        let at = self.rings.wide(TOLD);
        self.wr(TELL_AT, (at >> 32) as u32);
        self.wr(TELL_AT + 4, at as u32);
        self.wr(TELL, TELL_SHORT | ON);

        self.wr(RX_BUFS_DONE, ON | 1 << 2);
        self.wr(LISTS, ON);
        self.wr(MAC, MAC_ALWAYS | PORT_SLOW | if self.ape.is_some() { MAC_SHARED } else { 0 });
        self.regs.delay(40);
        self.set(LOCAL, 0, 1 << 3);
        const TROUBLE: u32 = 0x3FC;
        self.wr(WRITER, ON | TROUBLE | if asic >= B5755 { 1 << 29 } else { 0 });
        self.regs.delay(40);
        self.reader(ON | TROUBLE);

        self.wr(RX_DATA_DONE, ON);
        self.wr(RX_BUFS_IN, ON);
        self.wr(RX_DATA, ON);
        self.wr(SEND_RING_DONE, ON);
        self.wr(SEND_DONE, ON | if asic == B5761 { 1 << 4 } else { 0 });
        self.wr(SEND_DATA, ON);
        self.wr(SEND_RING, ON);
        self.wr(SEND_PICK, ON);
        self.wr(SEND_COUNTS + 4, 0x7B_FFFF);
        self.wr(SEND_COUNTS, 0b11);

        // Old changes of the link are no news.
        const NEWS: u32 = 0b11 << 3 | 1 << 12 | 1 << 22;
        self.wr(MAC_STATUS, NEWS);
        let clock = if self.chip.saves() { 1 << 15 } else { 0xC_0000 };
        self.wr(MDIO_MODE, clock | self.phy << 5 | if asic == B5705 { MDIO_LOOKS } else { 0 });
        self.wr(MAC_STATUS, NEWS);
        true
    }

    /// The part that reads frames to send from memory: most of what goes
    /// wrong in these chips is there.
    fn reader(&mut self, mut mode: u32) {
        let asic = self.chip.asic;
        if asic == B5717 {
            mode |= 1 << 24;
        }
        if matches!(asic, B5784 | B57780) {
            mode |= 0b111 << 11;
        }
        if self.express != 0 {
            mode |= 0b11 << 16;
        }
        if matches!(asic, B5720 | B5762) {
            mode |= self.rd(READER) & 1 << 29;
        }
        // The last one has these two elsewhere.
        let (limit, burst) = if asic == B5762 { (0x4890, 0x48A0) } else { (READER_LIMIT, READER_BURST) };
        if self.chip.new() || matches!(asic, B5761 | B5784 | B57780) {
            let mut v = self.rd(limit);
            if self.chip.id == 0x0571_9000 || asic == B5762 {
                v = v & !(0xFF << 4 | 0xFF << 12 | 0x7FF << 21) | 0xC00 | 0xC_0000 | 0x2800_0000;
            }
            self.wr(limit, v | 1 << 2);
        }
        match asic {
            B5719 | B5762 => self.set(burst, 0, 0b11 << 16 | 0b11 << 18),
            B5720 => self.set(burst, 0, 1 << 17 | 0b11 << 18),
            _ => {}
        }
        self.wr(READER, mode);
        self.regs.delay(40);
        if matches!(asic, B5719 | B5720) {
            // It thinks there is no room if it woke up with a long frame in.
            let long = |v: u32| v & 0xFFFF > 1518 || v >> 16 > 1518;
            self.held = (0..2).any(|k| long(self.rd(READER_LENGTHS + 4 * k)));
            if self.held {
                self.set(READER_BURST, 0, self.hold());
            }
        }
    }

    fn hold(&self) -> u32 {
        if self.chip.asic == B5719 { 1 << 25 } else { 1 << 21 }
    }

    /// Whether the PHY did what it was asked, and what it said.
    fn mdio(&self, reg: u16, op: u32) -> Option<u16> {
        // Not while the card looks at it itself.
        let looks = self.rd(MDIO_MODE) & MDIO_LOOKS;
        if looks != 0 {
            self.set(MDIO_MODE, MDIO_LOOKS, 0);
            self.regs.delay(80);
        }
        self.wr(MDIO, op | MDIO_BUSY | self.phy << 21 | (reg as u32) << 16);
        self.rd(MDIO);
        let done = self.regs.until(2200, || self.rd(MDIO) & MDIO_BUSY == 0);
        let v = self.rd(MDIO);
        if looks != 0 {
            self.set(MDIO_MODE, 0, MDIO_LOOKS);
            self.regs.delay(80);
        }
        (done && v & 1 << 28 == 0).then_some(v as u16)
    }

    fn phy(&self, reg: u16) -> u16 {
        self.mdio(reg, 1 << 27).unwrap_or(0)
    }

    fn phy_write(&self, reg: u16, v: u16) {
        // The 5906 has not got these.
        if self.chip.asic != B5906 || !matches!(reg, 9 | 0x18) {
            self.mdio(reg, 1 << 26 | v as u32);
        }
    }

    /// The PHY reset, what is wrong in it set right, and looking for a link
    /// with all it has to offer. False if it does not answer.
    fn negotiate(&self) -> bool {
        if self.status().is_none() {
            return false;
        }
        self.phy_write(0, 1 << 15);
        self.regs.until(if self.timer { 10_000 } else { 100_000 }, || self.phy(0) & 1 << 15 == 0);
        let asic = self.chip.asic;
        // Values its maker gives, for its signal processor.
        let tune = |list: &[(u16, u16)]| {
            self.phy_write(0x18, 0x0C00);
            for &(reg, v) in list {
                self.phy_write(reg, v);
            }
            self.phy_write(0x18, 0x0400);
        };
        match asic {
            B5705 | B5750 | B5752 => tune(&[(0x17, 0x000A), (0x15, 0x310B), (0x17, 0x201F), (0x15, 0x9506), (0x17, 0x401F), (0x15, 0x14E2)]),
            B5906 => self.phy_write(0x17, 0x12),
            B5755 | B5787 | B5784 | B5761 => {
                if self.chip.device == 0x1673 {
                    tune(&[(0x17, 0x000A), (0x15, 0x110B), (0x1E, 0x0014)]);
                }
                // 5722 and 5756 are fine as they are.
                if !matches!(self.chip.device, 0x165A | 0x1674) {
                    tune(&[(0x17, 0x000A), (0x15, 0x010B)]);
                }
            }
            _ => {}
        }
        // On a cable with broken pairs, a slower link.
        if !self.chip.new() && asic != B5906 && (asic != B5705 || self.chip.id <= 0x3001) {
            self.phy_write(0x18, 0x7007);
            self.phy_write(0x18, self.phy(0x18) & 0x7FF8 | 0x8017);
        }
        self.phy_write(4, 0x1E1);
        self.phy_write(9, if self.chip.slow() { 0 } else { 0b11 << 8 });
        self.phy(9);
        self.phy_write(0, 1 << 12 | 1 << 9);
        self.phy_write(0x1B, 0xFF00);
        true
    }

    /// The PHY's status; None if it cannot be asked.
    fn status(&self) -> Option<u16> {
        // It says once that the link was lost, then how it is.
        self.mdio(1, 1 << 27)?;
        self.mdio(1, 1 << 27)
    }

    /// The speed and the duplex both ends agreed on, if there is a link.
    fn speed(&self, status: u16) -> Option<Speed> {
        if !wires::link(status) || status & 1 << 5 == 0 {
            return None;
        }
        let v = self.phy(0x19);
        let (mbit, full) = match v >> 8 & 7 {
            7 => (1000, true),
            6 => (1000, false),
            5 => (100, true),
            4 | 3 => (100, false),
            2 => (10, true),
            1 => (10, false),
            _ if self.chip.asic == B5906 => (if v & 1 << 3 != 0 { 100 } else { 10 }, v & 1 != 0),
            _ => return None,
        };
        Some(Speed { mbit, full }).filter(|s| s.mbit < 1000 || !self.chip.slow())
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    /// Whether there is a link; the card follows it, and is started again if
    /// it lost its way.
    pub fn link(&mut self) -> bool {
        let sent = self.sent();
        let waits = sent.is_some_and(|s| s != self.tx_next);
        if self.lost || self.stall.stuck(self.link.is_some() && waits, sent.unwrap_or(0)) {
            self.lost = true;
            self.again();
            return false;
        }
        if self.rd(MODE) == u32::MAX {
            (self.link, self.lost) = (None, true);
            return false;
        }
        if self.held && sent.is_some_and(|s| s > 4) {
            self.set(READER_BURST, self.hold(), 0);
            self.held = false;
        }
        let asked = self.locked(LOCK_PHY[self.port as usize], || self.status().map(|status| self.speed(status)));
        let Some(now) = asked.flatten() else {
            // The other processor may have it for a while, not for good.
            self.refused += 1;
            self.lost = self.refused == 4;
            return self.link.is_some() && !self.lost;
        };
        self.refused = 0;
        self.restarts.fine();
        if now != self.link {
            self.link = now;
            if let Some(s) = now {
                let v = if s.mbit == 1000 { PORT_GIGABIT } else { PORT_SLOW } | if s.full { 0 } else { HALF };
                self.set(MAC, PORT | HALF, v);
                self.regs.delay(40);
            }
        }
        now.is_some()
    }

    /// Buffer `buf` for the card, in place `at` of its ring.
    fn offer(&self, at: usize, buf: usize) {
        let to = self.rx_bufs.wide(buf * STEP);
        let words = [(to >> 32) as u32, to as u32, BUF as u32 | (buf as u32) << 16, 1 << 2, 0, 0, 0, 0];
        for (k, v) in words.into_iter().enumerate() {
            self.rings.w32(RX_AT + at * 32 + 4 * k, v);
        }
    }

    /// Hands each frame received since the last call to `f`, at most a
    /// ring of them.
    pub fn receive(&mut self, mut f: impl FnMut(&[u8])) {
        if self.lost {
            return;
        }
        let (first, n) = (self.came, self.came_n());
        let until = (self.rings.r32(TOLD + 16) & 0xFFFF) as usize;
        if until >= n {
            self.lost = true;
            return;
        }
        // What came is read only after the card says it is there.
        fence(Ordering::Acquire);
        while self.came != until {
            let o = CAME_AT + self.came * 32;
            let (len, flags) = (self.rings.r32(o + 8), self.rings.r32(o + 12));
            let (len, buf) = ((len & 0xFFFF) as usize, (len >> 16) as usize);
            // Of the ring for long frames, or a buffer there is not.
            if flags & 1 << 5 != 0 || buf >= RX_BUFS {
                self.lost = true;
                return;
            }
            // Bit 10: it is broken. The CRC is still there.
            if flags & 1 << 10 == 0 && (18..=BUF).contains(&len) {
                f(self.rx_bufs.bytes(buf * STEP, len - 4));
            }
            self.rx_last = (self.rx_last + 1) % RING;
            self.offer(self.rx_last, buf);
            self.came = (self.came + 1) % n;
        }
        if self.came != first {
            fence(Ordering::SeqCst);
            self.mailbox(MBX_CAME, self.came);
            self.mailbox(MBX_RX, self.rx_last);
        }
        if self.now {
            // For the next call: it does not depend on interrupts then.
            self.wr(TELL, TELL_SHORT | ON | TELL_NOW);
        }
    }

    /// How far the card is in the ring to send; None: nowhere it can be.
    fn sent(&self) -> Option<usize> {
        Some((self.rings.r32(TOLD + 16) >> 16) as usize).filter(|&s| s < RING)
    }

    pub fn has_room(&self) -> bool {
        !self.lost && self.sent().is_some_and(|s| (self.tx_next + RING - s) % RING < TX_BUFS)
    }

    /// Queues one frame; false if the ring is full, or it is too long or too
    /// short to be one.
    pub fn send(&mut self, frame: &[u8]) -> bool {
        if !self.has_room() || !(14..=1518).contains(&frame.len()) {
            return false;
        }
        let (o, buf) = (TX_AT + self.tx_next * 16, self.tx_next % TX_BUFS * STEP);
        self.tx_bufs.put(buf, frame);
        let at = self.tx_bufs.wide(buf);
        for (k, v) in [(at >> 32) as u32, at as u32, (frame.len() as u32) << 16 | 1 << 2, 0].into_iter().enumerate() {
            self.rings.w32(o + 4 * k, v);
        }
        fence(Ordering::SeqCst);
        self.tx_next = (self.tx_next + 1) % RING;
        self.mailbox(MBX_TX, self.tx_next);
        true
    }
}

#[cfg(test)]
mod tests;
