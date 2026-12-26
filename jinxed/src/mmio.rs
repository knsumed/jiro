//! A window of kernel addresses for device registers, just below the
//! framebuffer: what `map` gives stays mapped (uncached) for ever.

use core::ptr::addr_of_mut;

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::paging::{PageTables, NO_CACHE, NO_EXEC, WRITABLE};
use jinxed::memory::PAGE;

use crate::{arch, cpus, process};

pub const MMIO_VIRT: u64 = 0x3B00_0000;
const SPAN: u64 = 0x100_0000;

static mut NEXT: u64 = MMIO_VIRT;

/// What `map` gave: the first page, how many, and where they are. A driver
/// started again (after a sleep) gets the same.
static mut MAPPED: [(u64, u64, u64); 96] = [(0, 0, 0); 96];

/// Maps `len` bytes of device memory at `phys`; the kernel address of
/// `phys`, or None if the CPU has no such address, the window is full or a
/// table cannot be made.
pub fn map(frames: &mut FrameAllocator, phys: u64, len: u64) -> Option<u64> {
    let start = phys & !(PAGE - 1);
    let pages = (phys - start).checked_add(len)?.div_ceil(PAGE);
    // SAFETY: jinxed runs one thing at a time.
    let mapped = unsafe { &mut *addr_of_mut!(MAPPED) };
    if let Some(m) = mapped.iter().find(|m| (m.0, m.1) == (start, pages) && pages > 0) {
        return Some(m.2 + (phys - start));
    }
    let virt = map_as(frames, phys, len, WRITABLE | NO_CACHE)?;
    // Another CPU may have seen what `briefly` had there for a moment.
    cpus::flush_all();
    if let Some(m) = mapped.iter_mut().find(|m| m.1 == 0) {
        *m = (start, pages, virt - (phys - start));
    }
    Some(virt)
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
    // The tables' own frames stay theirs: not the driver's that asks.
    let kept = frames.keep(false);
    let done = (0..pages).all(|k| tables.map(&mut process::Identity, frames, *next + k * PAGE, start + k * PAGE, flags | NO_EXEC).is_ok());
    frames.keep(kept);
    if !done {
        return None;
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
