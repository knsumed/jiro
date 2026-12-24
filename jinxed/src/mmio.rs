//! A window of kernel addresses for device registers, just below the
//! framebuffer: what `map` gives stays mapped (uncached) for ever.

use core::ptr::addr_of_mut;

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::paging::{PageTables, NO_CACHE, WRITABLE};
use jinxed::memory::PAGE;

use crate::{arch, process};

pub const MMIO_VIRT: u64 = 0x3B00_0000;
const SPAN: u64 = 0x100_0000;

static mut NEXT: u64 = MMIO_VIRT;

/// Maps `len` bytes of device memory at `phys`; the kernel address of
/// `phys`, or None if the CPU has no such address, the window is full or a
/// table cannot be made.
pub fn map(frames: &mut FrameAllocator, phys: u64, len: u64) -> Option<u64> {
    map_as(frames, phys, len, WRITABLE | NO_CACHE)
}

fn map_as(frames: &mut FrameAllocator, phys: u64, len: u64, flags: u64) -> Option<u64> {
    if phys.checked_add(len)? > 1 << arch::phys_bits() {
        return None;
    }
    let start = phys & !(PAGE - 1);
    let pages = (phys - start + len).div_ceil(PAGE);
    let next = unsafe { &mut *addr_of_mut!(NEXT) };
    if *next + pages * PAGE > MMIO_VIRT + SPAN {
        return None;
    }
    let mut tables = PageTables::from_root(process::kernel_root());
    for k in 0..pages {
        tables
            .map(&mut process::Identity, frames, *next + k * PAGE, start + k * PAGE, flags)
            .ok()?;
    }
    let virt = *next + (phys - start);
    *next += pages * PAGE;
    Some(virt)
}

/// `f` on the `len` bytes at `phys`, mapped only for it. They are memory, so
/// cached: a megabyte of tables read byte by byte uncached is felt at boot.
pub fn peek<R>(frames: &mut FrameAllocator, phys: u64, len: u64, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
    // SAFETY: mapped just now, `len` bytes from there.
    briefly(frames, phys, len, 0, |v| f(unsafe { core::slice::from_raw_parts(v as *const u8, len as usize) }))
}

/// The same with where they are mapped, to write there too. What the
/// firmware set decides if they are cached: device registers are not.
pub fn poke<R>(frames: &mut FrameAllocator, phys: u64, len: u64, f: impl FnOnce(u64) -> R) -> Option<R> {
    briefly(frames, phys, len, WRITABLE, f)
}

fn briefly<R>(frames: &mut FrameAllocator, phys: u64, len: u64, flags: u64, f: impl FnOnce(u64) -> R) -> Option<R> {
    let next = unsafe { *addr_of_mut!(NEXT) };
    let r = map_as(frames, phys, len, flags).map(f);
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
