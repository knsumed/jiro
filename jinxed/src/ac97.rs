//! The Intel 82801AA AC'97 sound card (QEMU `-device AC97`): sound out and
//! the microphone, 48 000 frames a second, 16-bit, left and right.
//!
//! The card plays a ring of 32 buffers of 10 ms each, by itself (DMA). jinxed
//! fills the next ones from the timer, a few buffers ahead of the one it
//! plays, so it needs no interrupt of its own. If jinxed could not keep up,
//! the card stops at the last buffer it was given; the next tick starts it
//! again. The microphone is the same the other way round, and goes only
//! while a program listens.

use crate::arch::{inb, inl, inw, outb, outl, outw};
use crate::pci;
use jinxed::memory::frames::FrameAllocator;

pub const VENDOR: u16 = 0x8086;
pub const DEVICE: u16 = 0x2415;

const BUFFERS: u8 = 32;
/// Frames in one buffer: 10 ms.
const FRAMES: usize = 480;
const BUFFER_BYTES: u64 = FRAMES as u64 * 4;
/// Buffers given to the card beyond the one it plays.
const AHEAD: u8 = 4;

// Mixer registers (BAR 0).
const RESET: u16 = 0x00;
const MASTER_VOLUME: u16 = 0x02;
const PCM_VOLUME: u16 = 0x18;
const RECORD_SELECT: u16 = 0x1A;
const RECORD_GAIN: u16 = 0x1C;
// Bus master registers (BAR 1): PCM in, PCM out, then global ones.
const PI_LIST: u16 = 0x00;
const PI_CURRENT: u16 = 0x04;
const PI_LAST: u16 = 0x05;
const PI_STATUS: u16 = 0x06;
const PI_CONTROL: u16 = 0x0B;
const PO_LIST: u16 = 0x10;
const PO_CURRENT: u16 = 0x14;
const PO_LAST: u16 = 0x15;
const PO_STATUS: u16 = 0x16;
const PO_CONTROL: u16 = 0x1B;
const GLOBAL_CONTROL: u16 = 0x2C;
const GLOBAL_STATUS: u16 = 0x30;

const CONTROL_RUN: u8 = 1;
const CONTROL_RESET: u8 = 2;
const STATUS_HALTED: u16 = 1;
const STATUS_CLEAR: u16 = 0b1_1100;
const CODEC_READY: u32 = 1 << 8;

pub struct Ac97 {
    nabm: u16,
    /// Physical (= virtual) address of the buffer list, the buffers after it.
    base: u64,
    /// The next buffer to fill.
    next: u8,
    /// The same as `base` for what is recorded, and the next buffer to read;
    /// None: it does not record now.
    heard: u64,
    read: Option<u8>,
}

/// The list of 32 buffers at `base`, and the buffers after it.
fn list(base: u64) {
    let list = base as *mut u32;
    for i in 0..BUFFERS as usize {
        // SAFETY: in the 16 pages the card was given.
        unsafe {
            *list.add(2 * i) = (base + 4096 + i as u64 * BUFFER_BYTES) as u32;
            *list.add(2 * i + 1) = (FRAMES * 2) as u32; // samples; no flags
        }
    }
}

impl Ac97 {
    /// Finds the card on PCI and sets it up. `None` if there is none, or it
    /// does not answer.
    pub fn init(frames: &mut FrameAllocator) -> Option<Ac97> {
        let dev = pci::find(VENDOR, DEVICE)?;
        dev.enable_io_and_dma();
        let (nam, nabm) = (dev.io_bar(0)?, dev.io_bar(1)?);
        // 4 KiB for the list, then the buffers: 16 pages in a row.
        let (base, heard) = (frames.alloc_contiguous(16)?, frames.alloc_contiguous(16)?);
        unsafe {
            core::ptr::write_bytes(base as *mut u8, 0, 16 * 4096);
            outl(nabm + GLOBAL_CONTROL, 0b10); // out of cold reset
            if !(0..1_000_000).any(|_| inl(nabm + GLOBAL_STATUS) & CODEC_READY != 0) {
                return None;
            }
            outw(nam + RESET, 0);
            outw(nam + MASTER_VOLUME, 0x0000); // 0 dB, not muted
            outw(nam + PCM_VOLUME, 0x0808); // 0 dB
            outw(nam + RECORD_SELECT, 0); // the microphone, both sides
            outw(nam + RECORD_GAIN, 0x0808); // +12 dB (for QEMU, 0 is silence)
            outb(nabm + PO_CONTROL, CONTROL_RESET);
            if !(0..1_000_000).any(|_| inb(nabm + PO_CONTROL) & CONTROL_RESET == 0) {
                return None;
            }
            list(base);
            list(heard);
            outl(nabm + PO_LIST, base as u32);
        }
        Some(Ac97 { nabm, base, next: 0, heard, read: None })
    }

    /// Every timer tick: `hear` gets what the microphone heard since the
    /// last one, if a program listens.
    pub fn record(&mut self, listen: bool, mut hear: impl FnMut(&[i16])) {
        unsafe {
            if !listen || self.read.is_none() {
                if listen || self.read.is_some() {
                    outb(self.nabm + PI_CONTROL, CONTROL_RESET);
                    (0..100_000).any(|_| inb(self.nabm + PI_CONTROL) & CONTROL_RESET == 0);
                    self.read = None;
                }
                if listen {
                    outl(self.nabm + PI_LIST, self.heard as u32);
                    outb(self.nabm + PI_LAST, BUFFERS - 1);
                    outb(self.nabm + PI_CONTROL, CONTROL_RUN);
                    self.read = Some(0);
                }
                return;
            }
            let halted = inw(self.nabm + PI_STATUS) & STATUS_HALTED != 0;
            let current = inb(self.nabm + PI_CURRENT) % BUFFERS;
            let mut next = self.read.unwrap_or(0);
            while next != current {
                hear(Ac97::buffer(self.heard, next));
                next = (next + 1) % BUFFERS;
            }
            self.read = Some(next);
            // Up to the one before what it fills now. If it had no more
            // room, it starts again.
            outb(self.nabm + PI_LAST, (current + BUFFERS - 1) % BUFFERS);
            if halted {
                outw(self.nabm + PI_STATUS, STATUS_CLEAR);
                outb(self.nabm + PI_CONTROL, CONTROL_RUN);
            }
        }
    }

    fn buffer(base: u64, i: u8) -> &'static mut [i16] {
        let at = base + 4096 + i as u64 * BUFFER_BYTES;
        // SAFETY: one of our buffers, which the card does not use now.
        unsafe { core::slice::from_raw_parts_mut(at as *mut i16, FRAMES * 2) }
    }

    /// Fills the buffers the card will play next with `mix`, and keeps it
    /// playing. Called on every timer tick.
    pub fn tick(&mut self, mut mix: impl FnMut(&mut [i16])) {
        unsafe {
            let status = inw(self.nabm + PO_STATUS);
            let current = inb(self.nabm + PO_CURRENT) % BUFFERS;
            let halted = status & STATUS_HALTED != 0;
            if halted {
                // It played all it had (or never started): go on after it.
                self.next = (current + 1) % BUFFERS;
            }
            while (self.next + BUFFERS - current) % BUFFERS <= AHEAD {
                mix(Ac97::buffer(self.base, self.next));
                self.next = (self.next + 1) % BUFFERS;
            }
            outb(self.nabm + PO_LAST, (self.next + BUFFERS - 1) % BUFFERS);
            if halted {
                outw(self.nabm + PO_STATUS, STATUS_CLEAR);
                outb(self.nabm + PO_CONTROL, CONTROL_RUN);
            }
        }
    }
}
