//! AMD's PCnet-PCI II and later: VMware's and VirtualBox's card for old
//! systems, and AMD's own of the 1990s. Two rings of 32-bit descriptors.

use core::sync::atomic::{fence, Ordering};

use jinxed::memory::frames::FrameAllocator;
use jinxed::nic::is_card;
use jinxed::nic::pcnet::{init_block, length, rx_len, OWN, WHOLE};

use super::{delay_us, until, Dma, Regs, BUF};
use crate::pci;

/// The card's numbered registers are written and read through these, once
/// it takes 32 bits at a time: the number, then a control register or a
/// bus one.
const CONTROL: u16 = 0x10;
const NUMBER: u16 = 0x14;
const BUS: u16 = 0x1C;
/// Control register 0: start by reading the first block; go; stop; look at
/// the ring to send; the first block is read.
const INIT: u32 = 1;
const START: u32 = 1 << 1;
const STOP: u32 = 1 << 2;
const LOOK: u32 = 1 << 3;
const READ: u32 = 1 << 8;

/// The rings are powers of two.
const RX_BITS: u32 = 8;
const TX_BITS: u32 = 6;
const RX_N: usize = 1 << RX_BITS;
const TX_N: usize = 1 << TX_BITS;

pub struct Pcnet {
    regs: Regs,
    rx: Dma,
    rx_bufs: Dma,
    rx_next: usize,
    tx: Dma,
    tx_bufs: Dma,
    tx_next: usize,
    mac: [u8; 6],
}

impl Pcnet {
    pub fn init(dev: pci::Device, frames: &mut FrameAllocator) -> Option<Pcnet> {
        if dev.vendor_device() != (0x1022, 0x2000) {
            return None;
        }
        let regs = Regs::Io(dev.io_bar(0)?);
        // Its registers answer, even if the firmware left it off; no DMA
        // before the reset.
        dev.write(4, dev.read(4) & 0xFFFF & !0b100 | 1);
        let mac = core::array::from_fn(|i| regs.r8(i as u16));
        if !is_card(mac) {
            return None;
        }
        // Reading here resets it, in 32-bit mode or in 16-bit mode; then a
        // 32-bit write puts it in 32-bit mode for good.
        regs.r32(0x18);
        regs.r16(0x14);
        delay_us(10);
        regs.w32(CONTROL, 0);
        let c = Pcnet {
            regs,
            rx: Dma::new(frames, RX_N * 16)?,
            rx_bufs: Dma::new(frames, RX_N * BUF)?,
            rx_next: 0,
            tx: Dma::new(frames, TX_N * 16)?,
            tx_bufs: Dma::new(frames, TX_N * BUF)?,
            tx_next: 0,
            mac,
        };
        dev.enable_io_and_dma();
        c.control(0, STOP);
        if c.r_control(0) & 0xFFFF != STOP {
            return None;
        }
        // 32-bit descriptors of the PCnet-PCI kind; the link on whichever
        // plug has a cable, and shown by the first light; a frame sent too
        // slowly does not stop it.
        c.bus(20, 2);
        c.bus(2, c.r_bus(2) | 1 << 1);
        c.bus(4, 0xC0);
        c.control(3, 1 << 6);
        for i in 0..RX_N {
            c.give(i);
        }
        for i in 0..TX_N {
            c.tx.w32(i * 16, c.tx_bufs.at(i * BUF));
        }
        let first = Dma::new(frames, 28)?;
        for (i, w) in init_block(mac, (RX_BITS, c.rx.at(0)), (TX_BITS, c.tx.at(0))).into_iter().enumerate() {
            first.w32(i * 4, w);
        }
        fence(Ordering::SeqCst);
        c.control(1, first.at(0) & 0xFFFF);
        c.control(2, first.at(0) >> 16);
        c.control(0, INIT);
        if !until(|| c.r_control(0) & READ != 0) {
            c.control(0, STOP);
            return None;
        }
        c.control(0, START);
        Some(c)
    }

    fn control(&self, n: u32, v: u32) {
        self.regs.w32(NUMBER, n);
        self.regs.w32(CONTROL, v);
    }

    fn r_control(&self, n: u32) -> u32 {
        self.regs.w32(NUMBER, n);
        self.regs.r32(CONTROL)
    }

    fn bus(&self, n: u32, v: u32) {
        self.regs.w32(NUMBER, n);
        self.regs.w32(BUS, v);
    }

    fn r_bus(&self, n: u32) -> u32 {
        self.regs.w32(NUMBER, n);
        self.regs.r32(BUS) & 0xFFFF
    }

    /// Hands receive buffer `i` to the card.
    fn give(&self, i: usize) {
        self.rx.w32(i * 16, self.rx_bufs.at(i * BUF));
        self.rx.w32(i * 16 + 8, 0);
        fence(Ordering::Release);
        self.rx.w32(i * 16 + 4, OWN | length(BUF));
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    pub fn link(&self) -> bool {
        self.r_bus(4) & 1 << 15 != 0
    }

    pub fn receive(&mut self, mut f: impl FnMut(&[u8])) {
        for _ in 0..RX_N {
            let i = self.rx_next;
            let bits = self.rx.r32(i * 16 + 4);
            if bits & OWN != 0 {
                break;
            }
            fence(Ordering::Acquire);
            if let Some(len) = rx_len(bits, self.rx.r32(i * 16 + 8)) {
                f(self.rx_bufs.bytes(i * BUF, len.min(BUF)));
            }
            self.give(i);
            self.rx_next = (i + 1) % RX_N;
        }
    }

    pub fn has_room(&self) -> bool {
        self.tx.r32(self.tx_next * 16 + 4) & OWN == 0
    }

    /// Queues one frame; false if the ring is full or it is too long.
    pub fn send(&mut self, frame: &[u8]) -> bool {
        if !self.has_room() || frame.len() > BUF || frame.is_empty() {
            return false;
        }
        let i = self.tx_next;
        self.tx_bufs.put(i * BUF, frame);
        self.tx.w32(i * 16 + 8, 0);
        fence(Ordering::Release);
        self.tx.w32(i * 16 + 4, OWN | WHOLE | length(frame.len()));
        fence(Ordering::SeqCst);
        self.tx_next = (i + 1) % TX_N;
        self.control(0, LOOK);
        true
    }
}
