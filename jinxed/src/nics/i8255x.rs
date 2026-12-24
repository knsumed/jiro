//! Intel's 100 megabit cards, 82557 to 82562: "EtherExpress PRO/100", and
//! the network port of many PCs before 2006. It follows two lists of blocks
//! in memory, 2 KiB each here: four words, then the frame.

use core::sync::atomic::{fence, Ordering};

use jinxed::memory::frames::FrameAllocator;
use jinxed::nic::i8255x::{self, config, rx_len, ADDRESS, CONFIGURE, DONE, END, OK, PAUSE, TRANSMIT};
use jinxed::nic::{is_card, wires, Link};

use super::{delay_us, until, Dma, Regs, BUF};
use crate::pci;

/// The state of its two halves; a command for them (0 once it is taken),
/// and what it is about; no interrupts; reset; the EEPROM's pins; a PHY's
/// registers.
const STATE: u16 = 0x0;
const COMMAND: u16 = 0x2;
const INT_MASK: u16 = 0x3;
const ABOUT: u16 = 0x4;
const PORT: u16 = 0x8;
const EEPROM: u16 = 0xE;
const PHY: u16 = 0x10;

/// Commands: do the list at ABOUT, or go on with it; where all lists start
/// from; the same to receive.
const DO: u8 = 0x10;
const GO_ON: u8 = 0x20;
const BASE: u8 = 0x60;
const RX_DO: u8 = 0x01;
const RX_BASE: u8 = 0x06;
/// In STATE: how the half that receives is, and when it is at work.
const RX_STATE: u8 = 0b1111 << 2;
const RX_READY: u8 = 0b0100 << 2;

const SELECT: u16 = 1 << 1;
const CLOCK: u16 = 1;
const TO_CHIP: u16 = 1 << 2;
const FROM_CHIP: u16 = 1 << 3;

const RX_N: usize = 128;
const TX_N: usize = 64;
const HEAD: usize = 16;
/// No list of buffers: the frame is in the block.
const NONE: u32 = u32::MAX;

pub struct I8255x {
    regs: Regs,
    /// None: a 10 megabit card, which does not say its link.
    phy: Option<u8>,
    rx: Dma,
    rx_next: usize,
    tx: Dma,
    tx_next: usize,
    mac: [u8; 6],
}

impl I8255x {
    pub fn init(dev: pci::Device, frames: &mut FrameAllocator) -> Option<I8255x> {
        let (vendor, device) = dev.vendor_device();
        if vendor != 0x8086 || !i8255x::known(device) {
            return None;
        }
        let regs = Regs::Io(dev.io_bar(1)?);
        dev.enable_io_and_dma();
        // It lets go of the bus first, then all of it is reset.
        for how in [2, 0] {
            regs.w32(PORT, how);
            delay_us(50);
        }
        regs.w8(INT_MASK, 1);
        let mut words = [0; 3];
        if !eeprom(regs, &mut words) {
            return None;
        }
        let mac = core::array::from_fn(|i| words[i / 2].to_le_bytes()[i % 2]);
        if !is_card(mac) {
            return None;
        }
        let mut c = I8255x {
            regs,
            phy: None,
            rx: Dma::new(frames, RX_N * BUF)?,
            rx_next: 0,
            tx: Dma::new(frames, TX_N * BUF)?,
            tx_next: 0,
            mac,
        };
        // Usually 1.
        c.phy = (1..32).chain([0]).find(|&p| wires::is_phy(c.mdio(p, wires::BMSR)));
        // Every address is counted from 0.
        c.command(BASE, 0);
        c.command(RX_BASE, 0);
        if !c.set(CONFIGURE, &config(c.phy.is_some())) || !c.set(ADDRESS, &mac) {
            regs.w32(PORT, 0);
            return None;
        }
        for i in 0..TX_N {
            c.tx.w32(i * BUF, DONE);
            c.tx.w32(i * BUF + 4, c.tx.at((i + 1) % TX_N * BUF));
            c.tx.w32(i * BUF + 8, NONE);
        }
        for i in 0..RX_N {
            c.rx.w32(i * BUF + 4, c.rx.at((i + 1) % RX_N * BUF));
            c.rx.w32(i * BUF + 8, NONE);
            c.give(i);
        }
        c.command(RX_DO, c.rx.at(0));
        Some(c)
    }

    /// Gives the card a command, once it took the last one: some
    /// microseconds.
    fn command(&self, what: u8, about: u32) {
        for _ in 0..100 {
            if self.regs.r8(COMMAND) == 0 {
                break;
            }
            delay_us(1);
        }
        self.regs.w32(ABOUT, about);
        self.regs.w8(COMMAND, what);
    }

    /// Does one block of `what` with `data`, and waits for its end.
    fn set(&self, what: u32, data: &[u8]) -> bool {
        self.tx.put(8, data);
        self.tx.w32(4, self.tx.at(0));
        self.tx.w32(0, what | END);
        fence(Ordering::SeqCst);
        self.command(DO, self.tx.at(0));
        until(|| self.tx.r32(0) & (DONE | OK) == DONE | OK)
    }

    fn mdio(&self, phy: u8, reg: u8) -> u16 {
        self.regs.w32(PHY, 0b10 << 26 | (phy as u32) << 21 | (reg as u32) << 16);
        // 64 bits at 2.5 MHz.
        for _ in 0..100 {
            let v = self.regs.r32(PHY);
            if v & 1 << 28 != 0 {
                return v as u16;
            }
            delay_us(1);
        }
        0
    }

    /// Hands receive block `i` to the card, as the last it may fill: the
    /// one before it no longer is.
    fn give(&self, i: usize) {
        self.rx.w32(i * BUF + 12, ((BUF - HEAD) as u32) << 16);
        self.rx.w32(i * BUF, END);
        fence(Ordering::SeqCst);
        let last = (i + RX_N - 1) % RX_N * BUF;
        // Its status may be the card's by now: only the half with the bit.
        self.rx.w16(last + 2, 0);
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    pub fn link(&self) -> Link {
        self.phy.map_or(Link::Unknown, |p| wires::link(self.mdio(p, wires::BMSR)).into())
    }

    pub fn receive(&mut self, mut f: impl FnMut(&[u8])) {
        // Looked at first: if it had stopped, all it did is seen below.
        let ready = self.regs.r8(STATE) & RX_STATE == RX_READY;
        for _ in 0..RX_N {
            let (i, o) = (self.rx_next, self.rx_next * BUF);
            let status = self.rx.r32(o);
            if status & DONE == 0 {
                break;
            }
            fence(Ordering::Acquire);
            if let Some(len) = rx_len(status, self.rx.r32(o + 12)) {
                f(self.rx.bytes(o + HEAD, len.min(BUF - HEAD)));
            }
            self.give(i);
            self.rx_next = (i + 1) % RX_N;
        }
        if !ready {
            self.command(RX_DO, self.rx.at(self.rx_next * BUF));
        }
    }

    pub fn has_room(&self) -> bool {
        self.tx.r32(self.tx_next * BUF) & DONE != 0
    }

    /// Queues one frame; false if the list is full or it is too long.
    pub fn send(&mut self, frame: &[u8]) -> bool {
        if !self.has_room() || frame.len() > BUF - HEAD || frame.is_empty() {
            return false;
        }
        let (i, o) = (self.tx_next, self.tx_next * BUF);
        self.tx.put(o + HEAD, frame);
        // Sent once all of it is in the card; it is all here.
        self.tx.w32(o + 12, 0xE0 << 16 | 1 << 15 | frame.len() as u32);
        // It pauses after this block, and no longer after the last one.
        self.tx.w32(o, TRANSMIT | PAUSE);
        fence(Ordering::SeqCst);
        self.tx.w16((i + TX_N - 1) % TX_N * BUF + 2, (TRANSMIT >> 16) as u16);
        fence(Ordering::SeqCst);
        self.tx_next = (i + 1) % TX_N;
        // Idle, it has no list to go on with.
        if self.regs.r8(STATE) >> 6 == 0 {
            self.command(DO, self.tx.at(o));
        } else {
            self.command(GO_ON, 0);
        }
        true
    }
}

fn eeprom(regs: Regs, out: &mut [u16]) -> bool {
    let pins = |v: u16| {
        regs.w16(EEPROM, v);
        delay_us(4);
    };
    let clock = |b| {
        let v = SELECT | if b { TO_CHIP } else { 0 };
        pins(v);
        pins(v | CLOCK);
        let said = regs.r16(EEPROM) & FROM_CHIP != 0;
        pins(v);
        said
    };
    wires::eeprom(out, |on| pins(if on { SELECT } else { 0 }), clock)
}
