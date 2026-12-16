//! The graphics screen: the display adapter of QEMU and Bochs ("BGA", PCI
//! 1234:1111), set to 1280x800, 32 bits a pixel. Its framebuffer is mapped
//! at `FB_VIRT`, kernel only, in the part of the address space every task
//! shares. Drawing goes to a back buffer in RAM; `present` copies a
//! rectangle of it to the screen.

use core::ptr::addr_of_mut;

use kiro::desktop::{H, W};
use kiro::gfx::{Canvas, Rect};
use kiro::memory::frames::FrameAllocator;
use kiro::memory::paging::{PageTables, WRITABLE};
use kiro::memory::PAGE;

use crate::arch::{inw, outw};
use crate::{pci, process};

pub const FB_VIRT: u64 = 0x3C00_0000;
const INDEX: u16 = 0x1CE;
const DATA: u16 = 0x1CF;
const PIXELS: usize = (W * H) as usize;

static mut BACK: *mut u32 = core::ptr::null_mut();
static mut ACTIVE: bool = false;

fn reg(index: u16, v: u16) {
    unsafe {
        outw(INDEX, index);
        outw(DATA, v);
    }
}

/// Finds the adapter and switches to 1280x800. False (text mode stays) if
/// there is none or memory is short.
pub fn init(frames: &mut FrameAllocator) -> bool {
    let Some(dev) = pci::find(0x1234, 0x1111) else { return false };
    let bar = dev.read(0x10);
    let phys = (bar & !0xF) as u64;
    if bar & 1 != 0 || phys == 0 {
        return false;
    }
    unsafe { outw(INDEX, 0) };
    if unsafe { inw(DATA) } < 0xB0C0 {
        return false;
    }
    let bytes = (PIXELS * 4) as u64;
    let pages = bytes.div_ceil(PAGE);
    let Some(back) = frames.alloc_contiguous(pages) else { return false };
    let mut tables = PageTables::from_root(process::kernel_root());
    for k in 0..pages {
        if tables.map(&mut process::Identity, frames, FB_VIRT + k * PAGE, phys + k * PAGE, WRITABLE).is_err() {
            return false;
        }
    }
    dev.write(4, (dev.read(4) & 0xFFFF) | 0b10);
    reg(4, 0);
    reg(1, W as u16);
    reg(2, H as u16);
    reg(3, 32);
    reg(6, W as u16);
    reg(8, 0);
    reg(9, 0);
    reg(4, 0x41); // enabled, linear framebuffer
    unsafe {
        BACK = back as *mut u32;
        *addr_of_mut!(ACTIVE) = true;
    }
    true
}

pub fn active() -> bool {
    unsafe { ACTIVE }
}

/// The back buffer.
pub fn back() -> Canvas<'static> {
    assert!(active());
    // SAFETY: frames taken in `init` for ever; only jsh's task draws.
    Canvas::new(unsafe { core::slice::from_raw_parts_mut(BACK, PIXELS) }, W as usize, H as usize)
}

/// The screen itself.
pub fn front() -> Canvas<'static> {
    assert!(active());
    // SAFETY: mapped in `init`, in every address space.
    Canvas::new(unsafe { core::slice::from_raw_parts_mut(FB_VIRT as *mut u32, PIXELS) }, W as usize, H as usize)
}

/// Copies `r` of the back buffer to the screen.
pub fn present(r: Rect) {
    let back = back();
    front().copy_from(&back, r);
}
