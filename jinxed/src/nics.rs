//! What the drivers of network cards share: registers behind I/O ports or
//! in memory, the memory a card reads and writes itself, and waiting. The
//! drivers of the less common cards are below; none uses interrupts:
//! `netdev` asks for frames on every timer tick.

pub mod alc;
pub mod bge;
pub mod i8255x;
pub mod jme;
pub mod msk;
pub mod ne2k;
pub mod nfe;
pub mod pcnet;
pub mod r8139;
pub mod tulip;
pub mod vge;
pub mod vmxnet3;
pub mod vr;

use core::ptr::{addr_of_mut, read_volatile, write_volatile};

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

/// Lets `dev` answer, but not reach the memory: until it is reset, it may
/// still write where the firmware had its rings.
pub fn registers_only(dev: &pci::Device) {
    dev.write(4, dev.read(4) & 0xFFFF & !0b100 | 0b10);
}

/// A card that did not start does not reach the memory it was given.
pub fn started<T>(dev: &pci::Device, card: Option<T>) -> Option<T> {
    if card.is_none() {
        registers_only(dev);
    }
    card
}

/// The address each card had, by its place on the bus.
static mut ADDRESSES: [Option<((u8, u8, u8), [u8; 6])>; 4] = [None; 4];

/// The same as `started`, for a card that may have its address from the
/// firmware alone: a sleep takes it away, so `start` is given the last one
/// (zeros the first time).
pub fn started_with<T>(dev: &pci::Device, mac: fn(&T) -> [u8; 6], start: impl FnOnce([u8; 6]) -> Option<T>) -> Option<T> {
    // SAFETY: cards are started one after the other, by one CPU.
    let all = unsafe { &mut *addr_of_mut!(ADDRESSES) };
    let last = all.iter().flatten().find(|a| a.0 == dev.place()).map(|a| a.1);
    let card = started(dev, start(last.unwrap_or_default()))?;
    if let (None, Some(free)) = (last, all.iter_mut().find(|a| a.is_none())) {
        *free = Some((dev.place(), mac(&card)));
    }
    Some(card)
}

pub use jinxed::device::Dma;

/// `len` bytes of zeros a card reads and writes itself, kept for good.
pub fn dma(frames: &mut FrameAllocator, len: usize) -> Option<Dma> {
    Dma::new(&mut |pages| zeroed(frames, pages), len)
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
