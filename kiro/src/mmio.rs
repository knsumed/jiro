//! A window of kernel addresses for device registers, just below the
//! framebuffer: what `map` gives stays mapped (uncached) for ever.

use core::ptr::addr_of_mut;

use kiro::memory::frames::FrameAllocator;
use kiro::memory::paging::{PageTables, NO_CACHE, WRITABLE};
use kiro::memory::PAGE;

use crate::{arch, process};

pub const MMIO_VIRT: u64 = 0x3B00_0000;
const SPAN: u64 = 0x100_0000;

static mut NEXT: u64 = MMIO_VIRT;

/// Maps `len` bytes of device memory at `phys`; the kernel address of
/// `phys`, or None if the window is full or a table cannot be made.
pub fn map(frames: &mut FrameAllocator, phys: u64, len: u64) -> Option<u64> {
    let start = phys & !(PAGE - 1);
    let pages = (phys - start + len).div_ceil(PAGE);
    let next = unsafe { &mut *addr_of_mut!(NEXT) };
    if *next + pages * PAGE > MMIO_VIRT + SPAN {
        return None;
    }
    let mut tables = PageTables::from_root(process::kernel_root());
    for k in 0..pages {
        tables
            .map(&mut process::Identity, frames, *next + k * PAGE, start + k * PAGE, WRITABLE | NO_CACHE)
            .ok()?;
    }
    let virt = *next + (phys - start);
    *next += pages * PAGE;
    Some(virt)
}

/// `f` on the `len` bytes at `phys`, mapped only for it.
pub fn peek<R>(frames: &mut FrameAllocator, phys: u64, len: u64, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
    if len > SPAN || phys.checked_add(len)? > 1 << arch::phys_bits() {
        return None;
    }
    let next = unsafe { *addr_of_mut!(NEXT) };
    // SAFETY: mapped just now, `len` bytes from there.
    let r = map(frames, phys, len).map(|v| f(unsafe { core::slice::from_raw_parts(v as *const u8, len as usize) }));
    let mut tables = PageTables::from_root(process::kernel_root());
    let mut page = next;
    while page < (next + (phys % PAGE + len).div_ceil(PAGE) * PAGE).min(MMIO_VIRT + SPAN) {
        tables.unmap(&mut process::Identity, page);
        arch::invlpg(page);
        page += PAGE;
    }
    unsafe { *addr_of_mut!(NEXT) = next };
    r
}
