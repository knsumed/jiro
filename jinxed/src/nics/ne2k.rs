//! NE2000 cards on PCI (Realtek's RTL8029 and its like, 10 megabit): the
//! card keeps the frames in memory of its own, which jinxed reads and writes
//! two bytes at a time.

use jinxed::memory::frames::FrameAllocator;
use jinxed::nic::ne2k::{self, next, END, RX, TX};
use jinxed::nic::{is_card, Link};

use super::{delay_us, until, zeroed, Regs, BUF};
use crate::pci;

/// Its command: stop, go, send; its memory is read, written, or left alone;
/// the registers of the second page.
const COMMAND: u16 = 0x00;
const STOP: u8 = 1;
const GO: u8 = 1 << 1;
const SEND: u8 = 1 << 2;
const READ: u8 = 1 << 3;
const WRITE: u8 = 1 << 4;
const LEAVE: u8 = 1 << 5;
const PAGE1: u8 = 1 << 6;
/// The ring, and the last page jinxed has read; the frame to send.
const RX_START: u16 = 0x1;
const RX_END: u16 = 0x2;
const RX_READ: u16 = 0x3;
const TX_PAGE: u16 = 0x4;
const TX_LEN: u16 = 0x5;
/// What happened: written back to be forgotten.
const EVENTS: u16 = 0x7;
const OVERFLOW: u8 = 1 << 4;
const MOVED: u8 = 1 << 6;
/// What is read or written of its memory: where, and how much.
const AT: u16 = 0x8;
const LEN: u16 = 0xA;
const RX_CONFIG: u16 = 0xC;
const TX_CONFIG: u16 = 0xD;
const DATA_CONFIG: u16 = 0xE;
const INT_MASK: u16 = 0xF;
/// On the second page: its address, the page it writes next, and the
/// groups it listens to.
const MAC: u16 = 0x1;
const RX_NOW: u16 = 0x7;
const GROUPS: u16 = 0x8;
const DATA: u16 = 0x10;
const RESET: u16 = 0x1F;

pub struct Ne2k {
    regs: Regs,
    /// The page of the next frame to come.
    page: u8,
    /// Which of its two frames is filled next, and how long the one that
    /// waits for the other to be gone is.
    tx: usize,
    waits: Option<u16>,
    /// A frame, out of the card.
    buf: &'static mut [u8; BUF],
    mac: [u8; 6],
}

impl Ne2k {
    pub fn init(dev: pci::Device, frames: &mut FrameAllocator) -> Option<Ne2k> {
        let (vendor, device) = dev.vendor_device();
        if !ne2k::known(vendor, device) {
            return None;
        }
        let regs = Regs::Io(dev.io_bar(0)?);
        dev.enable_io_and_dma();
        // SAFETY: a page of its own, kept for good.
        let buf = unsafe { &mut *(zeroed(frames, 1)? as *mut [u8; BUF]) };
        let mut c = Ne2k { regs, page: RX + 1, tx: 0, waits: None, buf, mac: [0; 6] };
        regs.w8(RESET, regs.r8(RESET));
        if !until(|| regs.r8(EVENTS) & 1 << 7 != 0) {
            return None;
        }
        c.start();
        // Its address, each byte twice.
        c.read(0, 12);
        c.mac = core::array::from_fn(|i| c.buf[2 * i]);
        if !is_card(c.mac) {
            return None;
        }
        c.start();
        Some(c)
    }

    /// Starts the card with nothing received.
    fn start(&mut self) {
        let r = self.regs;
        r.w8(COMMAND, STOP | LEAVE);
        // Time to end the frame it is in, at 10 Mb/s.
        delay_us(1600);
        // Two bytes at a time, small ones first, bursts of 8.
        r.w8(DATA_CONFIG, 1 << 6 | 1 << 3 | 1);
        r.w8(LEN, 0);
        r.w8(LEN + 1, 0);
        // Nothing comes in, and what goes out stays inside, until it is on.
        r.w8(RX_CONFIG, 1 << 5);
        r.w8(TX_CONFIG, 1 << 1);
        r.w8(RX_START, RX);
        r.w8(RX_END, END);
        r.w8(RX_READ, RX);
        r.w8(EVENTS, 0xFF);
        r.w8(INT_MASK, 0);
        r.w8(COMMAND, STOP | LEAVE | PAGE1);
        for i in 0..6 {
            r.w8(MAC + i, self.mac[i as usize]);
        }
        for i in 0..8 {
            r.w8(GROUPS + i, 0xFF);
        }
        r.w8(RX_NOW, RX + 1);
        r.w8(COMMAND, GO | LEAVE);
        r.w8(TX_CONFIG, 0);
        // Frames for this card, for all, and for groups (IPv6).
        r.w8(RX_CONFIG, 1 << 3 | 1 << 2);
        (self.page, self.tx, self.waits) = (RX + 1, 0, None);
    }

    /// Sets up `len` bytes at `at` of the card's memory to be moved.
    fn moving(&self, at: u16, len: u16, how: u8) {
        let r = self.regs;
        r.w8(EVENTS, MOVED);
        for (reg, v) in [(LEN, len), (AT, at)] {
            let [lo, hi] = v.to_le_bytes();
            r.w8(reg, lo);
            r.w8(reg + 1, hi);
        }
        r.w8(COMMAND, GO | how);
    }

    /// Reads `len` bytes at `at` of the card's memory into `buf`; past the
    /// end of the ring it goes on at its start by itself.
    fn read(&mut self, at: u16, len: usize) {
        self.moving(at, len.next_multiple_of(2) as u16, READ);
        for two in self.buf[..len.next_multiple_of(2)].chunks_exact_mut(2) {
            two.copy_from_slice(&self.regs.r16(DATA).to_le_bytes());
        }
        self.regs.w8(COMMAND, GO | LEAVE);
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    /// It says nothing of its link.
    pub fn link(&self) -> Link {
        Link::Unknown
    }

    pub fn receive(&mut self, mut f: impl FnMut(&[u8])) {
        self.push();
        let r = self.regs;
        let full = r.r8(EVENTS) & OVERFLOW != 0;
        // At most what the ring holds, of frames of one page.
        for _ in RX..END {
            r.w8(COMMAND, GO | LEAVE | PAGE1);
            let now = r.r8(RX_NOW);
            r.w8(COMMAND, GO | LEAVE);
            if now == self.page {
                break;
            }
            let at = (self.page as u16) << 8;
            self.read(at, 4);
            let Some((len, to)) = next([self.buf[0], self.buf[1], self.buf[2], self.buf[3]], self.page) else {
                self.start();
                return;
            };
            self.read(at + 4, len);
            f(&self.buf[..len]);
            self.page = to;
            r.w8(RX_READ, if to == RX { END - 1 } else { to - 1 });
        }
        if full {
            // It stopped, and only starts from nothing.
            self.start();
        }
    }

    /// Sends the frame that waits, if the one before it is gone.
    fn push(&mut self) {
        if self.regs.r8(COMMAND) & SEND != 0 {
            return;
        }
        if let Some(len) = self.waits.take() {
            let [lo, hi] = len.to_le_bytes();
            self.regs.w8(TX_PAGE, TX[self.tx ^ 1]);
            self.regs.w8(TX_LEN, lo);
            self.regs.w8(TX_LEN + 1, hi);
            self.regs.w8(COMMAND, GO | LEAVE | SEND);
        }
    }

    pub fn has_room(&mut self) -> bool {
        self.push();
        self.waits.is_none()
    }

    /// Queues one frame; false if there is no room or it is too long.
    pub fn send(&mut self, frame: &[u8]) -> bool {
        if !self.has_room() || frame.len() > 1514 || frame.is_empty() {
            return false;
        }
        let len = frame.len().next_multiple_of(2) as u16;
        self.moving((TX[self.tx] as u16) << 8, len, WRITE);
        for two in frame.chunks(2) {
            self.regs.w16(DATA, u16::from_le_bytes([two[0], *two.get(1).unwrap_or(&0)]));
        }
        // It is on its way into the card's memory.
        for _ in 0..200 {
            if self.regs.r8(EVENTS) & MOVED != 0 {
                break;
            }
            delay_us(1);
        }
        self.regs.w8(COMMAND, GO | LEAVE);
        self.tx ^= 1;
        self.waits = Some(frame.len() as u16);
        self.push();
        true
    }
}
