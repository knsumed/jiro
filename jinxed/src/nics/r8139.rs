//! The RTL8139 of most cheap cards from 1999 to 2010 or so, before the
//! 8139C+ (that one is `r8169.rs`'s): what comes goes into one ring of
//! bytes, and four frames at a time are sent from four pairs of registers.

use core::sync::atomic::{fence, Ordering};

use jinxed::memory::frames::FrameAllocator;
use jinxed::nic::r8139::{self, Next, RING, SPILL};
use jinxed::nic::{is_card, wires};

use super::{until, Dma, Regs, BUF};
use crate::pci;

/// The state of each frame sent, and where it is.
const TX_STATE: u16 = 0x10;
const TX_AT: u16 = 0x20;
const RX_AT: u16 = 0x30;
const COMMAND: u16 = 0x37;
const RESET: u8 = 1 << 4;
const RX_TX_ON: u8 = 1 << 3 | 1 << 2;
/// In COMMAND: nothing has come.
const RX_EMPTY: u8 = 1;
/// How far jinxed has read, less 16.
const RX_READ: u16 = 0x38;
const INT_MASK: u16 = 0x3C;
const INT_STATUS: u16 = 0x3E;
/// In INT_STATUS: it gave up on a frame.
const TX_ERROR: u16 = 1 << 3;
const TX_CONFIG: u16 = 0x40;
const RX_CONFIG: u16 = 0x44;
/// Which multicast groups it takes, a bit for each hash: all, for IPv6.
const GROUPS: u16 = 0x08;
/// Bursts of 1 KiB, the usual gap between frames.
const TX_SETUP: u32 = 3 << 24 | 6 << 8;
/// It gave up after 16 collisions, and sends nothing more until told this:
/// it tries that frame again, then goes on.
const TX_AGAIN: u32 = 1;
const PHY_STATUS: u16 = 0x64;

const TX_N: usize = 4;
/// In TX_STATE: the card has read the frame; it gave up on it.
const TX_READ: u32 = 1 << 13;
const TX_LOST: u32 = 1 << 30;
/// The frame is sent once all of it is in the card.
const TX_WHOLE: u32 = 63 << 16;

pub struct R8139 {
    regs: Regs,
    rx: Dma,
    rx_at: usize,
    tx: Dma,
    tx_next: usize,
    mac: [u8; 6],
}

impl R8139 {
    /// Takes the card, resets it and starts it. In jinxed's `old-8139` test
    /// build a C+ card too: it works both ways, and QEMU has no other.
    pub fn init(dev: pci::Device, frames: &mut FrameAllocator) -> Option<R8139> {
        let old = (dev.read(8) as u8) < 0x20 || cfg!(feature = "old-8139");
        if dev.vendor_device() != (0x10EC, 0x8139) || !old {
            return None;
        }
        let regs = Regs::Io(dev.io_bar(0)?);
        dev.enable_io_and_dma();
        let mac = core::array::from_fn(|i| regs.r8(i as u16));
        if !is_card(mac) {
            return None;
        }
        let (rx, tx) = (Dma::new(frames, RING + SPILL)?, Dma::new(frames, TX_N * BUF)?);
        let mut c = R8139 { regs, rx, rx_at: 0, tx, tx_next: 0, mac };
        c.start().then_some(c)
    }

    fn start(&mut self) -> bool {
        let r = self.regs;
        r.w8(COMMAND, RESET);
        if !until(|| r.r8(COMMAND) & RESET == 0) {
            return false;
        }
        (self.rx_at, self.tx_next) = (0, 0);
        r.w16(INT_MASK, 0);
        r.w32(RX_AT, self.rx.at(0));
        for i in 0..TX_N as u16 {
            r.w32(TX_AT + 4 * i, self.tx.at(i as usize * BUF));
        }
        // The two configurations only stay once it is on: bursts of 1 KiB;
        // whole frames, for this card and for all, 32 KiB of them, and a
        // frame at the ring's end goes on past it.
        r.w8(COMMAND, RX_TX_ON);
        r.w32(TX_CONFIG, TX_SETUP);
        r.w32(GROUPS, !0);
        r.w32(GROUPS + 4, !0);
        r.w32(RX_CONFIG, 7 << 13 | 2 << 11 | 6 << 8 | 1 << 7 | 1 << 3 | 1 << 2 | 1 << 1);
        true
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    pub fn link(&self) -> bool {
        wires::link(self.regs.r16(PHY_STATUS))
    }

    pub fn receive(&mut self, mut f: impl FnMut(&[u8])) {
        // At most what the ring holds, of the shortest frames.
        for _ in 0..RING / 68 {
            if self.regs.r8(COMMAND) & RX_EMPTY != 0 {
                break;
            }
            fence(Ordering::Acquire);
            match r8139::next(self.rx.r32(self.rx_at), self.rx_at) {
                Next::Wait => break,
                Next::Frame { at, len, next } => {
                    f(self.rx.bytes(at, len));
                    self.rx_at = next;
                    self.regs.w16(RX_READ, (next as u16).wrapping_sub(16));
                }
                Next::Broken => {
                    self.start();
                    break;
                }
            }
        }
        let said = self.regs.r16(INT_STATUS);
        if said & TX_ERROR != 0 {
            self.regs.w32(TX_CONFIG, TX_SETUP | TX_AGAIN);
        }
        // What it had to say, of that or of a full ring, is over.
        self.regs.w16(INT_STATUS, said);
    }

    pub fn has_room(&self) -> bool {
        self.regs.r32(TX_STATE + 4 * self.tx_next as u16) & (TX_READ | TX_LOST) != 0
    }

    /// Queues one frame; false if there is no room or it is too long.
    pub fn send(&mut self, frame: &[u8]) -> bool {
        if !self.has_room() || frame.len() > BUF || frame.is_empty() {
            return false;
        }
        let i = self.tx_next;
        self.tx.put(i * BUF, frame);
        fence(Ordering::Release);
        self.regs.w32(TX_STATE + 4 * i as u16, TX_WHOLE | frame.len() as u32);
        self.tx_next = (i + 1) % TX_N;
        true
    }
}
