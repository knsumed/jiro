//! DEC's 21140 and 21143, with a PHY on their MII bus: many 100 megabit
//! cards of the 1990s, the old card of Hyper-V's and Virtual PC's machines.
//! shortcut: cards with no such PHY (10 megabit only, or that say in their
//! EEPROM how to set up their plug) are not taken; needs those tables.

use core::sync::atomic::{fence, Ordering};

use jinxed::memory::frames::FrameAllocator;
use jinxed::nic::tulip::{self, rx_len, LAST, OWN, SETUP, SETUP_LEN, WHOLE};
use jinxed::nic::wires;

use super::{delay_us, until, Dma, Regs, BUF};
use crate::pci;

/// Its registers, eight bytes apart: how it uses the bus; look at the ring
/// to send, or to receive; where the rings are; its state; what it does;
/// interrupts; the pins of the EEPROM and of the PHYs.
const BUS: u16 = 0x00;
const TX_LOOK: u16 = 0x08;
const RX_LOOK: u16 = 0x10;
const RX_AT: u16 = 0x18;
const TX_AT: u16 = 0x20;
const STATE: u16 = 0x28;
const MODE: u16 = 0x30;
const INT_MASK: u16 = 0x38;
const PINS: u16 = 0x48;

/// In MODE: receive, send; full duplex; the MII port, with no test of the
/// collision signal; a frame is sent once all of it is in the card; every
/// multicast group (IPv6 is found that way).
const RX_ON: u32 = 1 << 1;
const TX_ON: u32 = 1 << 13;
const FULL_DUPLEX: u32 = 1 << 9;
const MII: u32 = 1 << 25 | 1 << 21 | 1 << 19 | 1 << 18 | 1 << 7;

/// PINS: the EEPROM's select, clock, and wires in and out; a read, of it.
const SELECT: u32 = 1;
const CLOCK: u32 = 1 << 1;
const TO_CHIP: u32 = 1 << 2;
const FROM_CHIP: u32 = 1 << 3;
const EEPROM: u32 = 1 << 11 | 1 << 14;
/// The PHYs' clock and wire, which jinxed listens to rather than drives.
const PHY_CLOCK: u32 = 1 << 16;
const TO_PHY: u32 = 1 << 17;
const PHY_LISTEN: u32 = 1 << 18;
const FROM_PHY: u32 = 1 << 19;

const RX_N: usize = 256;
const TX_N: usize = 64;
/// The longest buffer its descriptors have room for, of whole words.
const LEN: usize = BUF - 4;

pub struct Tulip {
    regs: Regs,
    phy: u8,
    full: bool,
    rx: Dma,
    rx_bufs: Dma,
    rx_next: usize,
    tx: Dma,
    tx_bufs: Dma,
    tx_next: usize,
    mac: [u8; 6],
}

/// `last` for the last descriptor of a ring of `n`.
fn end(i: usize, n: usize) -> u32 {
    if i + 1 == n { LAST } else { 0 }
}

impl Tulip {
    pub fn init(dev: pci::Device, frames: &mut FrameAllocator) -> Option<Tulip> {
        let (vendor, device) = dev.vendor_device();
        if !tulip::known(vendor, device) {
            return None;
        }
        let regs = Regs::Io(dev.io_bar(0)?);
        // The 21143 may sleep: awake.
        dev.write(0x40, dev.read(0x40) & !(0b11 << 30));
        dev.enable_io_and_dma();
        regs.w32(BUS, 1);
        delay_us(100);
        // Bursts of 8 words, and of 16 on their own boundaries.
        regs.w32(BUS, 1 << 15 | 8 << 8);
        regs.w32(INT_MASK, 0);
        let mut words = [0; 13];
        if !eeprom(regs, &mut words) {
            return None;
        }
        let mac = tulip::mac(&words)?;
        regs.w32(MODE, MII);
        let phy = (0..32).find(|&p| mdio(regs, p, wires::BMSR).is_some_and(wires::is_phy))?;
        let mut c = Tulip {
            regs,
            phy,
            full: false,
            rx: Dma::new(frames, RX_N * 16)?,
            rx_bufs: Dma::new(frames, RX_N * BUF)?,
            rx_next: 0,
            tx: Dma::new(frames, TX_N * 16)?,
            tx_bufs: Dma::new(frames, TX_N * BUF)?,
            tx_next: 1,
            mac,
        };
        for i in 0..RX_N {
            c.give(i);
        }
        for i in 0..TX_N {
            c.tx.w32(i * 16 + 8, c.tx_bufs.at(i * BUF));
        }
        // The first thing it "sends" is its addresses, to itself.
        for (k, w) in tulip::setup(mac).into_iter().enumerate() {
            c.tx_bufs.w32(k * 4, w);
        }
        c.tx.w32(4, SETUP | SETUP_LEN as u32);
        fence(Ordering::Release);
        c.tx.w32(0, OWN);
        fence(Ordering::SeqCst);
        regs.w32(RX_AT, c.rx.at(0));
        regs.w32(TX_AT, c.tx.at(0));
        regs.w32(MODE, MII | TX_ON);
        regs.w32(TX_LOOK, 1);
        if !until(|| c.tx.r32(0) & OWN == 0) {
            regs.w32(BUS, 1);
            return None;
        }
        regs.w32(MODE, MII | TX_ON | RX_ON);
        regs.w32(RX_LOOK, 1);
        c.link();
        Some(c)
    }

    /// Hands receive buffer `i` to the card.
    fn give(&self, i: usize) {
        self.rx.w32(i * 16 + 4, end(i, RX_N) | LEN as u32);
        self.rx.w32(i * 16 + 8, self.rx_bufs.at(i * BUF));
        fence(Ordering::Release);
        self.rx.w32(i * 16, OWN);
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    /// The PHY's link; the card is told how both ends agreed to talk.
    pub fn link(&mut self) -> bool {
        let r = |reg| mdio(self.regs, self.phy, reg).unwrap_or(0);
        if !wires::link(r(wires::BMSR)) {
            return false;
        }
        let full = wires::full_duplex(r(4), r(5));
        if full != self.full {
            self.full = full;
            // Only while it does nothing: both of its halves stopped.
            self.regs.w32(MODE, MII);
            until(|| self.regs.r32(STATE) & (0b111 << 17 | 0b111 << 20) == 0);
            let mode = MII | if full { FULL_DUPLEX } else { 0 };
            self.regs.w32(MODE, mode);
            self.regs.w32(MODE, mode | TX_ON | RX_ON);
            self.regs.w32(RX_LOOK, 1);
            self.regs.w32(TX_LOOK, 1);
        }
        true
    }

    pub fn receive(&mut self, mut f: impl FnMut(&[u8])) {
        let mut any = false;
        for _ in 0..RX_N {
            let i = self.rx_next;
            let status = self.rx.r32(i * 16);
            if status & OWN != 0 {
                break;
            }
            fence(Ordering::Acquire);
            if let Some(len) = rx_len(status) {
                f(self.rx_bufs.bytes(i * BUF, len.min(LEN)));
            }
            self.give(i);
            self.rx_next = (i + 1) % RX_N;
            any = true;
        }
        if any {
            // It may have stopped at a full ring.
            fence(Ordering::SeqCst);
            self.regs.w32(RX_LOOK, 1);
        }
    }

    pub fn has_room(&self) -> bool {
        self.tx.r32(self.tx_next * 16) & OWN == 0
    }

    /// Queues one frame; false if the ring is full or it is too long.
    pub fn send(&mut self, frame: &[u8]) -> bool {
        if !self.has_room() || frame.len() > LEN || frame.is_empty() {
            return false;
        }
        let i = self.tx_next;
        self.tx_bufs.put(i * BUF, frame);
        self.tx.w32(i * 16 + 4, WHOLE | end(i, TX_N) | frame.len() as u32);
        fence(Ordering::Release);
        self.tx.w32(i * 16, OWN);
        fence(Ordering::SeqCst);
        self.tx_next = (i + 1) % TX_N;
        self.regs.w32(TX_LOOK, 1);
        true
    }
}

fn eeprom(regs: Regs, out: &mut [u16]) -> bool {
    let pins = |v: u32| {
        regs.w32(PINS, v);
        delay_us(2);
    };
    let select = |on| {
        pins(EEPROM);
        pins(if on { EEPROM | SELECT } else { EEPROM });
    };
    let clock = |b| {
        let v = EEPROM | SELECT | if b { TO_CHIP } else { 0 };
        pins(v);
        pins(v | CLOCK);
        let said = regs.r32(PINS) & FROM_CHIP != 0;
        pins(v);
        said
    };
    let there = wires::eeprom(out, select, clock);
    pins(0);
    there
}

fn mdio(regs: Regs, phy: u8, reg: u8) -> Option<u16> {
    let pins = |v: u32| {
        regs.w32(PINS, v);
        delay_us(1);
    };
    let out = |b| {
        let v = if b { TO_PHY } else { 0 };
        pins(v);
        pins(v | PHY_CLOCK);
    };
    let input = || {
        pins(PHY_LISTEN);
        let said = regs.r32(PINS) & FROM_PHY != 0;
        pins(PHY_LISTEN | PHY_CLOCK);
        said
    };
    wires::mdio(phy, reg, out, input)
}
