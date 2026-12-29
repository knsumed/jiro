//! What the drivers of network cards share: registers behind I/O ports or
//! in memory, the memory a card reads and writes itself, and waiting. The
//! drivers of the less common cards are below; none uses interrupts:
//! `netdev` asks for frames on every timer tick.

pub mod i8255x;
pub mod ne2k;
pub mod pcnet;
pub mod r8139;
pub mod tulip;
pub mod vmxnet3;

use core::ptr::{read_volatile, write_volatile};

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{device_memory_ok, MemRegion, PAGE};

use crate::arch::clock::until_us;
use crate::arch::{inb, inl, inw, outb, outl, outw};
use crate::{mmio, pci};

/// The buffers of a card, one frame each.
pub const BUF: usize = 2048;

/// A card's registers, from the start of one of its BARs.
#[derive(Clone, Copy)]
pub enum Regs {
    Io(u16),
    Mem(u64),
}

// SAFETY (all six): registers of the card's own BAR, `r` within it.
impl Regs {
    pub fn r8(self, r: u16) -> u8 {
        match self {
            Regs::Io(io) => unsafe { inb(io.wrapping_add(r)) },
            Regs::Mem(m) => unsafe { read_volatile((m + r as u64) as *const u8) },
        }
    }
    pub fn w8(self, r: u16, v: u8) {
        match self {
            Regs::Io(io) => unsafe { outb(io.wrapping_add(r), v) },
            Regs::Mem(m) => unsafe { write_volatile((m + r as u64) as *mut u8, v) },
        }
    }
    pub fn r16(self, r: u16) -> u16 {
        match self {
            Regs::Io(io) => unsafe { inw(io.wrapping_add(r)) },
            Regs::Mem(m) => unsafe { read_volatile((m + r as u64) as *const u16) },
        }
    }
    pub fn w16(self, r: u16, v: u16) {
        match self {
            Regs::Io(io) => unsafe { outw(io.wrapping_add(r), v) },
            Regs::Mem(m) => unsafe { write_volatile((m + r as u64) as *mut u16, v) },
        }
    }
    pub fn r32(self, r: u16) -> u32 {
        match self {
            Regs::Io(io) => unsafe { inl(io.wrapping_add(r)) },
            Regs::Mem(m) => unsafe { read_volatile((m + r as u64) as *const u32) },
        }
    }
    pub fn w32(self, r: u16, v: u32) {
        match self {
            Regs::Io(io) => unsafe { outl(io.wrapping_add(r), v) },
            Regs::Mem(m) => unsafe { write_volatile((m + r as u64) as *mut u32, v) },
        }
    }
}

/// (Offsets of ports and of the cards' registers fit in 16 bits.)
macro_rules! by_trait {
    ($($r:ident $w:ident $t:ty),*) => {$(
        fn $r(&self, at: u64) -> $t {
            Regs::$r(*self, at as u16)
        }

        fn $w(&self, at: u64, v: $t) {
            Regs::$w(*self, at as u16, v)
        }
    )*};
}

impl jinxed::device::Regs for Regs {
    by_trait!(r8 w8 u8, r16 w16 u16, r32 w32 u32);

    fn delay(&self, us: u32) {
        delay_us(us);
    }

    /// In time, not in looks: where the firmware plays the device, one look
    /// may take 100 µs.
    fn until(&self, us: u32, done: impl FnMut() -> bool) -> bool {
        until_us(us as u64, done)
    }
}

/// Maps the first `len` bytes of memory BAR `bar`, if it has as many and is
/// not laid over the PC's memory.
pub fn map(dev: &pci::Device, bar: u8, len: u64, frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<u64> {
    let (phys, size) = dev.memory_bar_sized(bar)?;
    if size < len || !device_memory_ok(ram, phys, size, crate::arch::phys_bits()) {
        return None;
    }
    mmio::map(frames, phys, len)
}

/// Memory the card reads and writes itself: whole pages, below 4 GiB as
/// jinxed's all are, at the same address for jinxed and for the card.
#[derive(Clone, Copy)]
pub struct Dma {
    at: u64,
    len: usize,
}

impl Dma {
    /// `len` bytes of zeros, kept for good.
    pub fn new(frames: &mut FrameAllocator, len: usize) -> Option<Dma> {
        zeroed(frames, (len as u64).div_ceil(PAGE)).map(|at| Dma { at, len })
    }

    /// Where byte `o` is, for the card.
    pub fn at(self, o: usize) -> u32 {
        (self.at + o as u64) as u32
    }

    // SAFETY (the next five): `o` and the length are cut to the pages of
    // `new`.
    pub fn r32(self, o: usize) -> u32 {
        unsafe { read_volatile((self.at + o.min(self.len - 4) as u64) as *const u32) }
    }

    pub fn w32(self, o: usize, v: u32) {
        unsafe { write_volatile((self.at + o.min(self.len - 4) as u64) as *mut u32, v) }
    }

    pub fn w16(self, o: usize, v: u16) {
        unsafe { write_volatile((self.at + o.min(self.len - 2) as u64) as *mut u16, v) }
    }

    pub fn bytes(&self, o: usize, len: usize) -> &[u8] {
        let o = o.min(self.len);
        unsafe { core::slice::from_raw_parts((self.at + o as u64) as *const u8, len.min(self.len - o)) }
    }

    pub fn put(self, o: usize, b: &[u8]) {
        let o = o.min(self.len);
        let n = b.len().min(self.len - o);
        unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), (self.at + o as u64) as *mut u8, n) };
    }
}

/// `pages` pages of zeros in a row.
pub fn zeroed(frames: &mut FrameAllocator, pages: u64) -> Option<u64> {
    let at = frames.alloc_contiguous(pages)?;
    unsafe { core::ptr::write_bytes(at as *mut u8, 0, (pages * PAGE) as usize) };
    Some(at)
}

pub use crate::arch::clock::delay_us;

/// Waits up to about 20 ms for `f`.
pub fn until(mut f: impl FnMut() -> bool) -> bool {
    until_us(20_000, || {
        f() || {
            delay_us(10);
            false
        }
    })
}
