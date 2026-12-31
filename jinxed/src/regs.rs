//! What the disk drivers of virtual machines, servers and card readers
//! share: device registers (or memory shared with a device) read and
//! written by offset, and waiting with a limit.

use core::sync::atomic::Ordering::Relaxed;
use core::ptr::{read_volatile, write_volatile};

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{device_memory_ok, MemRegion, PAGE};

use crate::arch::{clock, phys_bits};
use crate::{mmio, pci};

/// Where a device's registers, or frames shared with it, start.
#[derive(Clone, Copy)]
pub struct Regs(pub u64);

macro_rules! access {
    ($($r:ident $w:ident $t:ty),*) => {$(
        pub fn $r(&self, at: u64) -> $t {
            // SAFETY: mapped registers or frames; the drivers' offsets are inside.
            unsafe { read_volatile((self.0 + at) as *const $t) }
        }

        pub fn $w(&self, at: u64, v: $t) {
            // SAFETY: as above.
            unsafe { write_volatile((self.0 + at) as *mut $t, v) }
        }
    )*};
}

impl Regs {
    access!(r8 w8 u8, r16 w16 u16, r32 w32 u32);

    /// The `len` bytes from `at` on in memory BAR `bar` of `dev`, if the BAR
    /// holds them and is not over the PC's memory.
    pub fn map(dev: &pci::Device, bar: u8, at: u64, len: u64, frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<Regs> {
        let (phys, size) = dev.memory_bar_sized(bar)?;
        let fits = at.checked_add(len)? <= size && device_memory_ok(ram, phys, size, phys_bits());
        fits.then(|| mmio::map(frames, phys + at, len).map(Regs))?
    }

    /// `pages` zeroed frames in a row.
    pub fn frames(frames: &mut FrameAllocator, pages: u64) -> Option<Regs> {
        let r = Regs(frames.alloc_contiguous(pages)?);
        r.zero(0, pages * PAGE);
        Some(r)
    }

    pub fn zero(&self, at: u64, len: u64) {
        // SAFETY: only for frames, and inside them.
        unsafe { core::ptr::write_bytes((self.0 + at) as *mut u8, 0, len as usize) }
    }

    /// Writes `words` from `at` on.
    pub fn put(&self, at: u64, words: &[u32]) {
        for (i, w) in words.iter().enumerate() {
            self.w32(at + 4 * i as u64, *w);
        }
    }

    pub fn put_bytes(&self, at: u64, bytes: &[u8]) {
        for (i, b) in bytes.iter().enumerate() {
            self.w8(at + i as u64, *b);
        }
    }

    pub fn words<const N: usize>(&self, at: u64) -> [u32; N] {
        core::array::from_fn(|i| self.r32(at + 4 * i as u64))
    }

    pub fn bytes<const N: usize>(&self, at: u64) -> [u8; N] {
        core::array::from_fn(|i| self.r8(at + i as u64))
    }
}

/// About `us` microseconds, for a disk (`block::WAITED`).
pub fn delay_us(us: u32) {
    clock::delay_us(us);
    crate::block::WAITED.fetch_add(us as u64, Relaxed);
}

macro_rules! by_trait {
    ($($r:ident $w:ident $t:ty),*) => {$(
        fn $r(&self, at: u64) -> $t {
            Regs::$r(self, at)
        }

        fn $w(&self, at: u64, v: $t) {
            Regs::$w(self, at, v)
        }
    )*};
}

impl jinxed::device::Regs for Regs {
    by_trait!(r8 w8 u8, r16 w16 u16, r32 w32 u32);

    fn delay(&self, us: u32) {
        delay_us(us);
    }
}

/// Asks `f` every microsecond, for `us` of them at most; its answer, or None.
pub fn wait<T>(us: u32, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let start = crate::rng::tsc();
    let mut got = None;
    clock::until_us(us as u64, || {
        got = f();
        got.is_some() || {
            clock::delay_us(1);
            false
        }
    });
    crate::block::WAITED.fetch_add(clock::us_since(start), Relaxed);
    got
}

/// The time `f` waits is a disk's (`block::WAITED`).
pub fn counted<T>(f: impl FnOnce() -> T) -> T {
    let start = crate::rng::tsc();
    let r = f();
    crate::block::WAITED.fetch_add(clock::us_since(start), Relaxed);
    r
}

/// `wait` for something to be so.
pub fn until(us: u32, mut f: impl FnMut() -> bool) -> bool {
    wait(us, || f().then_some(())).is_some()
}
