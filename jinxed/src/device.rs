//! A device's registers, as the drivers whose code is here reach them: the
//! real ones in jinxed, a model of the device in the tests. And the memory
//! both the device and its driver use.

use core::ptr::{read_volatile, write_volatile};

use crate::memory::PAGE;

pub trait Regs: Copy {
    fn r8(&self, at: u64) -> u8;
    fn w8(&self, at: u64, v: u8);
    fn r16(&self, at: u64) -> u16;
    fn w16(&self, at: u64, v: u16);
    fn r32(&self, at: u64) -> u32;
    fn w32(&self, at: u64, v: u32);

    /// Waits about `us` microseconds.
    fn delay(&self, us: u32);

    /// Waits for `done`, `us` microseconds at most: whether it came.
    fn until(&self, us: u32, mut done: impl FnMut() -> bool) -> bool {
        for _ in 0..us {
            if done() {
                return true;
            }
            self.delay(1);
        }
        done()
    }
}

/// Memory the card reads and writes itself: whole pages, below 4 GiB as
/// jinxed's all are, at the same address for jinxed and for the card.
#[derive(Clone, Copy)]
pub struct Dma {
    at: u64,
    len: usize,
}

impl Dma {
    /// At least `len` bytes, from `memory`, which gives so many zeroed
    /// frames in a row, for good.
    pub fn new(memory: &mut impl FnMut(u64) -> Option<u64>, len: usize) -> Option<Dma> {
        memory((len as u64).div_ceil(PAGE)).map(|at| Dma { at, len })
    }

    /// Where byte `o` is, for the card.
    pub fn at(self, o: usize) -> u32 {
        self.wide(o) as u32
    }

    /// The same for a card that takes 64 bits.
    pub fn wide(self, o: usize) -> u64 {
        self.at + o as u64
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
