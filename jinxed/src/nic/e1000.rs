//! Intel gigabit network cards: the 8254x ("e1000", QEMU's default and
//! older PCs), the 82574 and I217-I219 ("e1000e", most PCs with an Intel
//! port since 2013; the latter with more in `pch.rs`), the 82576, I210 and I211 ("igb") and the I225 and I226
//! ("igc"). The first two take the legacy descriptors, the others the
//! advanced ones: a receive ring of 256 and a transmit ring of 64,
//! with 2 KiB buffers, in frames; no interrupts: `netdev` asks for frames on
//! every timer tick, so the receive ring holds all that comes in between.
//! The igc cards and the I217-I219 were tried on the model in the tests
//! only: QEMU has none.
//! How they start is as OpenBSD's igc(4) has it (Intel's code, BSD licence).

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, Ordering};

use super::Family;
use crate::device::Regs;
use crate::memory::PAGE;

mod pch;

const CTRL: u64 = 0x0000;
const STATUS: u64 = 0x0008;
const EECD: u64 = 0x0010;
const EERD: u64 = 0x0014;
const CTRL_EXT: u64 = 0x0018;
const MDIC: u64 = 0x0020;
const IMC: u64 = 0x00D8;
const RCTL: u64 = 0x0100;
const TCTL: u64 = 0x0400;
const TIPG: u64 = 0x0410;
/// igc: how its PHY saves power; and who holds the PHY, jinxed or the
/// firmware (`with_phy`).
const PHPM: u64 = 0x0E14;
const SWSM: u64 = 0x5B50;
const SW_FW_SYNC: u64 = 0x5B5C;
// From the start of a queue's registers (`Family::queues`).
const BAL: u64 = 0x00;
const BAH: u64 = 0x04;
const LEN: u64 = 0x08;
/// igb: the receive buffer size and descriptor type.
const SRRCTL: u64 = 0x0C;
const HEAD: u64 = 0x10;
const TAIL: u64 = 0x18;
/// igb: the queue's on bit.
const DCTL: u64 = 0x28;
const DCTL_ENABLE: u32 = 1 << 25;
const SRRCTL_ADVANCED: u32 = 1 << 25;
const MTA: u64 = 0x5200;
const RAL: u64 = 0x5400;
const RAH: u64 = 0x5404;

const CTRL_ASDE: u32 = 1 << 5;
const CTRL_SLU: u32 = 1 << 6;
const CTRL_RST: u32 = 1 << 26;
/// The speed and the duplex are what CTRL says, not what the link found.
const CTRL_FORCED: u32 = 0b11 << 11;
/// In CTRL_EXT: the card has a driver, which the firmware leaves it to.
const DRIVEN: u32 = 1 << 28;
/// In PHPM: the link is off.
const LINK_OFF: u32 = 1 << 5;
/// igc: no more reads and writes of memory, which STATUS says it is done
/// with; the reset of all of the card, and in EECD, its EEPROM read again.
const CTRL_QUIET: u32 = 1 << 2;
const STATUS_BUSY: u32 = 1 << 19;
const CTRL_DEV_RST: u32 = 1 << 29;
const EECD_READ: u32 = 1 << 9;
/// In STATUS: the link is up.
const STATUS_LINK: u32 = 1 << 1;
/// Receive: on, all multicast (IPv6 is found that way), broadcasts, 2 KiB
/// buffers, CRC taken off.
const RCTL_ON: u32 = 1 << 1 | 1 << 4 | 1 << 15 | 1 << 26;
/// Transmit: on, short packets padded, collision values for full duplex.
const TCTL_ON: u32 = 1 << 1 | 1 << 3 | 0x10 << 4 | 0x40 << 12;

/// The PHY's control register: negotiate the speed, and start again.
const BMCR_AUTONEG: u16 = 1 << 12;
const BMCR_OFF: u16 = 1 << 11;
const BMCR_RESTART: u16 = 1 << 9;

/// Descriptors: a page of them to receive (more than a TCP window), and as
/// many to send as `netdev` sends in one tick.
const RX_N: usize = 256;
const TX_N: usize = 64;
const BUF: usize = 2048;
/// Descriptor bits.
const DD: u8 = 1;
const EOP: u8 = 1 << 1;
const CMD_EOP: u8 = 1;
const CMD_IFCS: u8 = 1 << 1;
const CMD_RS: u8 = 1 << 3;
/// An advanced descriptor to send: its kind, and that it is one.
const ADVANCED: u32 = 0b11 << 20 | 1 << 29;

/// A receive or transmit descriptor (the legacy layout): the buffer, its
/// length, and the bits the card and jinxed hand each other.
#[repr(C)]
#[derive(Clone, Copy)]
struct Desc {
    addr: u64,
    len: u16,
    /// receive: checksum; transmit: checksum offset and command
    a: u8,
    b: u8,
    status: u8,
    errors: u8,
    special: u16,
}

pub struct E1000<R> {
    family: Family,
    regs: R,
    /// Where receive queue 0's registers and transmit queue 0's are.
    rq: u64,
    tq: u64,
    rx: u64,
    rx_bufs: u64,
    rx_next: usize,
    tx: u64,
    tx_bufs: u64,
    tx_next: usize,
    mac: [u8; 6],
    /// The link was up, and is set up for its speed.
    up: bool,
}

impl<R: Regs> E1000<R> {
    fn rd(&self, r: u64) -> u32 {
        self.regs.r32(r)
    }

    fn wr(&self, r: u64, v: u32) {
        self.regs.w32(r, v)
    }

    fn desc(ring: u64, i: usize) -> *mut Desc {
        (ring + (i * 16) as u64) as *mut Desc
    }

    /// Resets the card and starts both rings. `memory` gives so many zeroed
    /// frames in a row.
    pub fn start(family: Family, regs: R, mut memory: impl FnMut(u64) -> Option<u64>) -> Option<E1000<R>> {
        let rx = memory(1)?;
        let rx_bufs = memory((RX_N * BUF) as u64 / PAGE)?;
        let tx = memory(1)?;
        let tx_bufs = memory((TX_N * BUF) as u64 / PAGE)?;
        let (rq, tq) = family.queues();
        let mut card = E1000 { family, regs, rq, tq, rx, rx_bufs, rx_next: 0, tx, tx_bufs, tx_next: 0, mac: [0; 6], up: false };

        card.wr(IMC, u32::MAX);
        let igc = family == Family::Igc;
        let (pch, spt) = (family.pch(), matches!(family, Family::PchSpt | Family::PchNew));
        let mut reset = if igc { CTRL_DEV_RST } else { CTRL_RST };
        if igc || pch {
            card.wr(CTRL, card.rd(CTRL) | CTRL_QUIET);
            regs.until(80_000, || card.rd(STATUS) & STATUS_BUSY == 0);
            // What the firmware had going ends first.
            card.wr(RCTL, 0);
            card.wr(TCTL, 1 << 3);
            regs.delay(10_000);
        }
        if pch {
            reset = card.pch_before_reset(spt)?;
        }
        card.wr(CTRL, card.rd(CTRL) | reset);
        // One in a chipset hangs the PC if it is read too soon.
        regs.delay(if pch { 20_000 } else { 2000 });
        if !regs.until(100_000, || card.rd(CTRL) & reset & !pch::CTRL_PHY_RST == 0) {
            return None;
        }
        if igc {
            regs.until(20_000, || card.rd(EECD) & EECD_READ != 0);
        }
        card.wr(IMC, u32::MAX);
        let ctrl = card.rd(CTRL) & !(reset | CTRL_QUIET) | CTRL_SLU;
        card.wr(CTRL, if igc { ctrl & !CTRL_FORCED } else { ctrl | CTRL_ASDE });
        match family {
            // The reset may take the link down: the PHY negotiates again.
            Family::Igb => _ = card.phy_write(1, 0, BMCR_AUTONEG | BMCR_RESTART),
            Family::Igc => {
                card.wr(CTRL_EXT, card.rd(CTRL_EXT) | DRIVEN);
                card.wr(PHPM, card.rd(PHPM) & !LINK_OFF);
                card.with_phy(Self::igc_phy);
            }
            _ if pch => card.pch_after_reset(reset, spt, family == Family::PchSpt),
            _ => {}
        }
        card.mac = card.read_mac()?;
        for k in 0..128 {
            card.wr(MTA + 4 * k, 0);
        }

        for i in 0..RX_N {
            let d = Desc { addr: rx_bufs + (i * BUF) as u64, len: 0, a: 0, b: 0, status: 0, errors: 0, special: 0 };
            unsafe { write_volatile(Self::desc(rx, i), d) };
        }
        card.wr(rq + BAL, rx as u32);
        card.wr(rq + BAH, (rx >> 32) as u32);
        card.wr(rq + LEN, (RX_N * 16) as u32);
        card.wr(rq + HEAD, 0);
        if family.advanced() {
            // 2 KiB buffers, advanced descriptors of one buffer; then the
            // queue is turned on before its tail moves.
            card.wr(rq + SRRCTL, 2 | SRRCTL_ADVANCED);
            card.enable(rq + DCTL);
        }
        card.wr(rq + TAIL, RX_N as u32 - 1);
        card.wr(RCTL, RCTL_ON);

        for i in 0..TX_N {
            // Marked done, so that every slot is free at the start.
            let d = Desc { addr: tx_bufs + (i * BUF) as u64, len: 0, a: 0, b: 0, status: DD, errors: 0, special: 0 };
            unsafe { write_volatile(Self::desc(tx, i), d) };
        }
        card.wr(tq + BAL, tx as u32);
        card.wr(tq + BAH, (tx >> 32) as u32);
        card.wr(tq + LEN, (TX_N * 16) as u32);
        card.wr(tq + HEAD, 0);
        card.wr(tq + TAIL, 0);
        if family.advanced() {
            card.enable(tq + DCTL);
        }
        card.wr(TCTL, TCTL_ON);
        card.wr(TIPG, 0x0060_200A);
        let _ = card.rd(STATUS);
        Some(card)
    }

    /// Has the PHY at `phy` read or write a register, waiting up to 10 ms.
    fn mdic(&self, phy: u32, reg: u32, op: u32) -> Option<u16> {
        self.wr(MDIC, op | reg << 16 | phy << 21);
        self.regs.until(10_000, || self.rd(MDIC) & (1 << 28 | 1 << 30) != 0);
        let v = self.rd(MDIC);
        (v & (1 << 28 | 1 << 30) == 1 << 28).then_some(v as u16)
    }

    fn phy_write(&self, phy: u32, reg: u32, v: u16) -> Option<u16> {
        self.mdic(phy, reg, 1 << 26 | v as u32)
    }

    fn phy_read(&self, phy: u32, reg: u32) -> Option<u16> {
        self.mdic(phy, reg, 1 << 27)
    }

    /// Calls `f` while the firmware leaves the PHY alone; not at all if it
    /// does not give it up in some 20 ms: its settings are kept then.
    fn with_phy(&self, f: impl FnOnce(&Self) -> Option<()>) {
        const PHY: u32 = 1 << 1;
        let mut held = false;
        for _ in 0..20 {
            // The word that says who has what is itself held to be written.
            let ours = self.regs.until(1000, || self.rd(SWSM) & 1 == 0)
                && self.regs.until(1000, || {
                    self.wr(SWSM, self.rd(SWSM) | 0b10);
                    self.rd(SWSM) & 0b10 != 0
                });
            let sync = self.rd(SW_FW_SYNC);
            held = ours && sync & (PHY | PHY << 16) == 0;
            if held {
                self.wr(SW_FW_SYNC, sync | PHY);
            }
            self.wr(SWSM, self.rd(SWSM) & !0b11);
            if held {
                break;
            }
            self.regs.delay(1000);
        }
        if held {
            f(self);
            self.wr(SW_FW_SYNC, self.rd(SW_FW_SYNC) & !PHY);
        }
    }

    /// The PHY of an I225 or I226: on, offering 2.5 gigabit; the link stays
    /// up if both were so.
    fn igc_phy(&self) -> Option<()> {
        // Its register 7.32, behind two others.
        const OFFERS: u16 = 1 << 7;
        self.phy_write(0, 13, 7)?;
        self.phy_write(0, 14, 0x20)?;
        self.phy_write(0, 13, 0x4000 | 7)?;
        let offers = self.phy_read(0, 14)?;
        if offers & OFFERS == 0 {
            self.phy_write(0, 14, offers | OFFERS)?;
        }
        self.phy_write(0, 13, 0)?;
        let control = self.phy_read(0, 0)?;
        if offers & OFFERS == 0 || control & (BMCR_OFF | BMCR_AUTONEG) != BMCR_AUTONEG {
            self.phy_write(0, 0, control & !BMCR_OFF | BMCR_AUTONEG | BMCR_RESTART)?;
        }
        Some(())
    }

    /// Turns on a queue (igb, igc), and waits up to 10 ms for the card to say so.
    fn enable(&self, dctl: u64) {
        self.wr(dctl, self.rd(dctl) | DCTL_ENABLE);
        self.regs.until(10_000, || self.rd(dctl) & DCTL_ENABLE != 0);
    }

    /// The address in the receive filter (the card fills it from its
    /// EEPROM at reset), else the EEPROM's first three words.
    fn read_mac(&self) -> Option<[u8; 6]> {
        let (lo, hi) = (self.rd(RAL), self.rd(RAH));
        if hi & 1 << 31 != 0 && (lo != 0 || hi & 0xFFFF != 0) {
            let [a, b, c, d] = lo.to_le_bytes();
            let [e, f, _, _] = hi.to_le_bytes();
            return Some([a, b, c, d, e, f]);
        }
        let mut mac = [0u8; 6];
        for w in 0..3u8 {
            self.wr(EERD, self.family.eerd(w));
            let mut v = None;
            self.regs.until(10_000, || {
                v = self.family.eerd_done(self.rd(EERD));
                v.is_some()
            });
            let [x, y] = v?.to_le_bytes();
            mac[2 * w as usize] = x;
            mac[2 * w as usize + 1] = y;
        }
        self.wr(RAL, u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]));
        self.wr(RAH, u32::from_le_bytes([mac[4], mac[5], 0, 0]) | 1 << 31);
        Some(mac)
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    pub fn name(&self) -> &'static str {
        self.family.name()
    }

    pub fn link(&self) -> bool {
        self.rd(STATUS) & STATUS_LINK != 0
    }

    /// Hands each frame received since the last call to `f`, at most `RX_N`.
    pub fn receive(&mut self, mut f: impl FnMut(&[u8])) {
        if self.family.pch() {
            let up = self.link();
            self.up = up && (self.up || self.pch_link_up(self.family != Family::Pch));
        }
        for _ in 0..RX_N {
            let p = Self::desc(self.rx, self.rx_next);
            let buf = self.rx_bufs + (self.rx_next * BUF) as u64;
            let (done, len, ok) = if self.family.advanced() {
                // Written back: status and errors, then the length.
                let w = unsafe { read_volatile((p as u64 + 8) as *const u64) };
                let (staterr, len) = (w as u32, (w >> 32) as u16);
                (staterr & DD as u32 != 0, len, staterr & EOP as u32 != 0 && staterr >> 20 == 0)
            } else {
                let d = unsafe { read_volatile(p) };
                (d.status & DD != 0, d.len, d.status & EOP != 0 && d.errors == 0)
            };
            if !done {
                return;
            }
            // The frame is read only after the card says it is there.
            fence(Ordering::Acquire);
            if ok {
                let len = (len as usize).min(BUF);
                // SAFETY: our own buffer, `len` within it.
                f(unsafe { core::slice::from_raw_parts(buf as *const u8, len) });
            }
            // The buffer again, and nothing done (for advanced descriptors,
            // no header buffer).
            unsafe { write_volatile(p, Desc { addr: buf, len: 0, a: 0, b: 0, status: 0, errors: 0, special: 0 }) };
            self.wr(self.rq + TAIL, self.rx_next as u32);
            self.rx_next = (self.rx_next + 1) % RX_N;
        }
    }

    pub fn has_room(&self) -> bool {
        // The slot after the next one stays free: with the tail on the head,
        // a full ring is an empty one to the card, which would then never
        // send again (with no cable, the ring does fill up).
        // SAFETY: a descriptor of our own ring.
        unsafe { read_volatile(Self::desc(self.tx, (self.tx_next + 1) % TX_N)) }.status & DD != 0
    }

    /// Queues one frame; false if the ring is full or it is too long.
    pub fn send(&mut self, frame: &[u8]) -> bool {
        let p = Self::desc(self.tx, self.tx_next);
        if !self.has_room() || frame.len() > BUF || frame.is_empty() {
            return false;
        }
        let next = (self.tx_next + 1) % TX_N;
        let buf = self.tx_bufs + (self.tx_next * BUF) as u64;
        // SAFETY: our own buffer, the frame fits.
        unsafe { core::ptr::copy_nonoverlapping(frame.as_ptr(), buf as *mut u8, frame.len()) };
        // The address is jinxed's again: what the card wrote back is not used.
        let command = CMD_EOP | CMD_IFCS | CMD_RS;
        if self.family.advanced() {
            let (len, status) = (frame.len() as u32, (p as u64 + 12) as *mut u32);
            unsafe {
                write_volatile(p as *mut u64, buf);
                write_volatile((p as u64 + 8) as *mut u32, (command as u32) << 24 | ADVANCED | len);
                write_volatile(status, len << 14);
            }
        } else {
            let d = Desc { addr: buf, len: frame.len() as u16, a: 0, b: command, status: 0, errors: 0, special: 0 };
            unsafe { write_volatile(p, d) };
        }
        self.tx_next = next;
        self.wr(self.tq + TAIL, self.tx_next as u32);
        true
    }
}

#[cfg(test)]
mod tests;
