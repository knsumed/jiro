//! VMware's vmxnet3, the card of its virtual machines. Each way has a ring
//! of descriptors the card reads and one it writes when it is done.

use core::sync::atomic::{fence, Ordering};

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::MemRegion;
use jinxed::nic::is_card;
use jinxed::nic::vmxnet3::{done, rx_len, rx_word, shared, tx_words, Rings, RX2_N, RX_DONE_N, RX_N, SHARED, TX_N};

use super::{map, until, Dma, Regs, BUF};
use crate::pci;

/// In the first BAR: no interrupts; how far each ring is filled.
const INT_MASK: u16 = 0;
const TX_FILLED: u16 = 0x600;
const RX_FILLED: u16 = 0x800;
/// In the second: which revisions of the card and of its registers it can
/// be, and which one it is from now on; the shared page; commands, whose
/// answer is read back; the address.
const REVISION: u16 = 0x00;
const REGISTERS: u16 = 0x08;
const SHARED_AT: u16 = 0x10;
const COMMAND: u16 = 0x20;
const MAC: u16 = 0x28;

const ACTIVATE: u32 = 0xCAFE_0000;
const RESET: u32 = 0xCAFE_0002;
const LINK: u32 = 0xF00D_0002;

/// How far jinxed is in a ring, and the generation bit of this lap.
struct At {
    next: usize,
    gen: bool,
}

impl At {
    const START: At = At { next: 0, gen: true };

    fn step(&mut self, n: usize) {
        self.next = (self.next + 1) % n;
        self.gen ^= self.next == 0;
    }
}

pub struct Vmxnet3 {
    /// The rings' registers, and the others.
    data: Regs,
    regs: Regs,
    rx: Dma,
    rx_bufs: Dma,
    /// The next descriptor to fill; the one after it is the next the card
    /// says it is done with.
    rx_fill: At,
    rx_done: Dma,
    rx_seen: At,
    tx: Dma,
    tx_bufs: Dma,
    tx_fill: At,
    tx_done: Dma,
    tx_seen: At,
    /// Frames the card has not said it sent.
    tx_busy: usize,
    mac: [u8; 6],
}

impl Vmxnet3 {
    pub fn init(dev: pci::Device, frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<Vmxnet3> {
        if dev.vendor_device() != (0x15AD, 0x07B0) {
            return None;
        }
        let data = Regs::Mem(map(&dev, 0, 0x1000, frames, ram)?);
        let regs = Regs::Mem(map(&dev, 1, 0x1000, frames, ram)?);
        dev.enable_memory_and_dma();
        regs.w32(COMMAND, RESET);
        // The first revision of each is all jinxed needs.
        if regs.r32(REVISION) & 1 == 0 || regs.r32(REGISTERS) & 1 == 0 {
            return None;
        }
        regs.w32(REVISION, 1);
        regs.w32(REGISTERS, 1);
        let ([a, b, c, d], [e, f, ..]) = (regs.r32(MAC).to_le_bytes(), regs.r32(MAC + 8).to_le_bytes());
        let mac = [a, b, c, d, e, f];
        if !is_card(mac) {
            return None;
        }
        let mut c = Vmxnet3 {
            data,
            regs,
            rx: Dma::new(frames, RX_N * 16)?,
            rx_bufs: Dma::new(frames, RX_N * BUF)?,
            rx_fill: At::START,
            rx_done: Dma::new(frames, RX_DONE_N * 16)?,
            rx_seen: At::START,
            tx: Dma::new(frames, TX_N * 16)?,
            tx_bufs: Dma::new(frames, TX_N * BUF)?,
            tx_fill: At::START,
            tx_done: Dma::new(frames, TX_N * 16)?,
            tx_seen: At::START,
            tx_busy: 0,
            mac,
        };
        let rx2 = Dma::new(frames, RX2_N * 16)?;
        let rings = Rings {
            rx: c.rx.at(0) as u64,
            rx2: rx2.at(0) as u64,
            rx_done: c.rx_done.at(0) as u64,
            tx: c.tx.at(0) as u64,
            tx_done: c.tx_done.at(0) as u64,
        };
        let page = Dma::new(frames, SHARED)?;
        let mut b = [0; SHARED];
        shared(&mut b, page.at(0) as u64, &rings);
        page.put(0, &b);
        fence(Ordering::SeqCst);
        regs.w32(SHARED_AT, page.at(0));
        regs.w32(SHARED_AT + 8, 0);
        data.w32(INT_MASK, 1);
        regs.w32(COMMAND, ACTIVATE);
        // 0: it did.
        if !until(|| regs.r32(COMMAND) == 0) {
            regs.w32(COMMAND, RESET);
            return None;
        }
        // All but one: a full ring looks like an empty one.
        for _ in 0..RX_N - 1 {
            c.give();
        }
        c.data.w32(RX_FILLED, c.rx_fill.next as u32);
        Some(c)
    }

    /// Hands the next receive buffer to the card (it is told by RX_FILLED).
    fn give(&mut self) {
        let (i, gen) = (self.rx_fill.next, self.rx_fill.gen);
        self.rx.w32(i * 16, self.rx_bufs.at(i * BUF));
        fence(Ordering::Release);
        self.rx.w32(i * 16 + 8, rx_word(BUF, gen));
        self.rx_fill.step(RX_N);
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    pub fn link(&self) -> bool {
        self.regs.w32(COMMAND, LINK);
        self.regs.r32(COMMAND) & 1 != 0
    }

    pub fn receive(&mut self, mut f: impl FnMut(&[u8])) {
        let mut any = false;
        for _ in 0..RX_N {
            let o = self.rx_seen.next * 16;
            if !done(self.rx_done.r32(o + 12), self.rx_seen.gen) {
                break;
            }
            fence(Ordering::Acquire);
            let words = core::array::from_fn(|k| self.rx_done.r32(o + 4 * k));
            // Frames come in the buffers' order.
            let i = (self.rx_fill.next + 1) % RX_N;
            if let Some(len) = rx_len(words, i) {
                f(self.rx_bufs.bytes(i * BUF, len.min(BUF)));
            }
            self.rx_seen.step(RX_DONE_N);
            self.give();
            any = true;
        }
        if any {
            self.data.w32(RX_FILLED, self.rx_fill.next as u32);
        }
    }

    pub fn has_room(&mut self) -> bool {
        while self.tx_busy > 0 && done(self.tx_done.r32(self.tx_seen.next * 16 + 12), self.tx_seen.gen) {
            self.tx_seen.step(TX_N);
            self.tx_busy -= 1;
        }
        self.tx_busy < TX_N - 1
    }

    /// Queues one frame; false if the ring is full or it is too long.
    pub fn send(&mut self, frame: &[u8]) -> bool {
        if !self.has_room() || frame.len() > BUF || frame.is_empty() {
            return false;
        }
        let i = self.tx_fill.next;
        self.tx_bufs.put(i * BUF, frame);
        let (len, flags) = tx_words(frame.len(), self.tx_fill.gen);
        self.tx.w32(i * 16, self.tx_bufs.at(i * BUF));
        self.tx.w32(i * 16 + 12, flags);
        fence(Ordering::Release);
        self.tx.w32(i * 16 + 8, len);
        fence(Ordering::SeqCst);
        self.tx_fill.step(TX_N);
        self.tx_busy += 1;
        self.data.w32(TX_FILLED, self.tx_fill.next as u32);
        true
    }
}
