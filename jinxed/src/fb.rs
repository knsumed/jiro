//! The graphics screen. Either the framebuffer the firmware set up (UEFI's
//! GOP, given by arcane-boot in the boot info), of any size, or QEMU's and
//! Bochs's display adapter ("BGA", PCI 1234:1111) set to 1280x800. 32 bits
//! a pixel. The framebuffer is mapped at `FB_VIRT`, kernel only, in the part
//! of the address space every task shares. Drawing goes to a back buffer in
//! RAM; `present` copies a rectangle of it to the screen.

use core::ptr::addr_of_mut;

use jinxed::bootinfo::Framebuffer;
use jinxed::desktop::{self, fit_in, H, W};
use jinxed::gfx::{Canvas, Rect};
use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::paging::{PageTables, WRITABLE, WRITE_COMBINE};
use jinxed::memory::{device_memory_ok, MemRegion, PAGE};

use crate::arch::{inw, outw};
use crate::pci::{self, Device};
use crate::process;

pub const FB_VIRT: u64 = 0x3C00_0000;
/// Room for the framebuffer above `FB_VIRT`, up to 1 GiB.
const FB_SPAN: u64 = 0x400_0000;
const INDEX: u16 = 0x1CE;
const DATA: u16 = 0x1CF;

#[derive(Clone, Copy)]
struct Fb {
    front: *mut u32,
    back: *mut u32,
    w: usize,
    h: usize,
    stride: usize,
    rgb: bool,
}

static mut FB: Option<Fb> = None;
/// As arcane-boot gave it.
static mut GIVEN: Option<Framebuffer> = None;

pub fn given() -> Option<Framebuffer> {
    // SAFETY: written at boot.
    unsafe { GIVEN }
}

fn reg(index: u16, v: u16) {
    unsafe {
        outw(INDEX, index);
        outw(DATA, v);
    }
}

/// The adapter, if there is one with a believable memory window: a 32-bit
/// memory BAR, large enough for 1280x800, not over RAM.
fn bga(ram: &[MemRegion]) -> Option<(Device, u64)> {
    let dev = pci::find(0x1234, 0x1111)?;
    let bar = dev.read(0x10);
    // Memory space (bit 0 clear), 32-bit (bits 2:1 zero).
    if bar & 0b111 != 0 {
        return None;
    }
    let phys = (bar & !0xF) as u64;
    let bytes = (W * H * 4) as u64;
    // Its size: write all ones and read back, with memory decoding off.
    let command = dev.read(4);
    dev.write(4, command & 0xFFFF & !0b10);
    dev.write(0x10, 0xFFFF_FFFF);
    let size = (!(dev.read(0x10) & !0xF)).wrapping_add(1) as u64;
    dev.write(0x10, bar);
    dev.write(4, command & 0xFFFF);
    if phys == 0 || size < bytes || !device_memory_ok(ram, phys, bytes, crate::arch::phys_bits()) {
        return None;
    }
    unsafe { outw(INDEX, 0) };
    if unsafe { inw(DATA) } < 0xB0C0 {
        return None;
    }
    Some((dev, phys))
}

/// Takes the screen `given` by arcane-boot, or else the adapter. False (no
/// graphics) if there is neither, memory is short, or the screen's memory
/// is not believable (over RAM in `ram`, or larger than jinxed has room for).
pub fn init(frames: &mut FrameAllocator, ram: &[MemRegion], given: Option<Framebuffer>) -> bool {
    let (phys, w, h, stride, rgb, adapter) = match given {
        Some(f) => {
            // At most a quarter of the memory for a copy of the screen.
            let back = frames.free_count() / 4 * PAGE;
            let Some((w, h)) = fit_in(f.w, f.h, f.stride, FB_SPAN - PAGE, back) else { return false };
            (f.phys, w as usize, h as usize, f.stride as usize, f.rgb, None)
        }
        None => {
            let Some((dev, phys)) = bga(ram) else { return false };
            (phys, W as usize, H as usize, W as usize, false, Some(dev))
        }
    };
    // Where it starts in its first page: Apple's firmware leaves a border.
    let into = phys % PAGE;
    let front = into + (stride * h * 4) as u64;
    if phys == 0 || phys % 4 != 0 || front > FB_SPAN || !device_memory_ok(ram, phys, front, crate::arch::phys_bits()) {
        return false;
    }
    let pages = ((w * h * 4) as u64).div_ceil(PAGE);
    let Some(back) = frames.alloc_contiguous(pages) else { return false };
    let mut tables = PageTables::from_root(process::kernel_root());
    // PC firmware leaves the screen's memory uncached: written that way, a
    // full screen takes tens of milliseconds.
    let flags = if crate::arch::write_combining() { WRITABLE | WRITE_COMBINE } else { WRITABLE };
    for k in 0..front.div_ceil(PAGE) {
        if tables.map(&mut process::Identity, frames, FB_VIRT + k * PAGE, phys - into + k * PAGE, flags).is_err() {
            // The pages mapped so far stay (kernel only, never used).
            for j in 0..pages {
                frames.free(back + j * PAGE);
            }
            return false;
        }
    }
    if let Some(dev) = adapter {
        dev.write(4, (dev.read(4) & 0xFFFF) | 0b10);
        reg(4, 0);
        reg(1, W as u16);
        reg(2, H as u16);
        reg(3, 32);
        reg(6, W as u16);
        reg(8, 0);
        reg(9, 0);
        reg(4, 0x41); // enabled, linear framebuffer
    }
    desktop::set_size(w as i32, h as i32);
    unsafe { *addr_of_mut!(GIVEN) = given };
    unsafe { *addr_of_mut!(FB) = Some(Fb { front: (FB_VIRT + into) as *mut u32, back: back as *mut u32, w, h, stride, rgb }) };
    true
}

/// Bochs's display adapter, or QEMU's: these ports set what it shows, which
/// no firmware does again after a sleep.
fn is_bga() -> bool {
    use core::sync::atomic::{AtomicU8, Ordering::Relaxed};
    static KNOWN: AtomicU8 = AtomicU8::new(0);
    if KNOWN.load(Relaxed) == 0 {
        // SAFETY: the adapter's ports; nothing else is there on a PC.
        let id = unsafe {
            outw(INDEX, 0);
            inw(DATA)
        };
        KNOWN.store(1 + (id & 0xFFF0 == 0xB0C0 && pci::find(0x1234, 0x1111).is_some()) as u8, Relaxed);
    }
    KNOWN.load(Relaxed) == 2
}

/// Whether the screen shows something again after a sleep.
// shortcut: on other adapters the firmware must set the mode again, and most
// do not: real PCs need a driver of their own for each kind of adapter.
pub fn comes_back() -> bool {
    !active() || is_bga()
}

/// The registers of the adapter that hold its mode; 4 turns it on.
const MODE: [u16; 8] = [1, 2, 3, 5, 6, 7, 8, 9];
static mut SAVED: Option<([u16; 8], u16)> = None;

/// Before a sleep.
pub fn save() {
    let get = |i| unsafe {
        outw(INDEX, i);
        inw(DATA)
    };
    unsafe { SAVED = (active() && is_bga()).then(|| (MODE.map(get), get(4))) };
}

/// After it: the mode as it was. What it showed must be drawn again.
pub fn restore() {
    if let Some((regs, on)) = unsafe { SAVED } {
        reg(4, 0);
        MODE.iter().zip(regs).for_each(|(&i, v)| reg(i, v));
        reg(4, on);
        crate::vga::on();
    }
}

static BLANK: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Turns the screen black, or no more. True if that changed something: what
/// it showed must be drawn again then.
pub fn blank(on: bool) -> bool {
    use core::sync::atomic::Ordering::Relaxed;
    if BLANK.swap(on, Relaxed) == on {
        return false;
    }
    if !active() {
        crate::vga::blank(on);
    } else if on {
        front().fill(Rect::new(0, 0, fb().w as i32, fb().h as i32), 0);
    }
    true
}

pub fn is_blank() -> bool {
    BLANK.load(core::sync::atomic::Ordering::Relaxed)
}

fn fb() -> Fb {
    // SAFETY: written once by `init`, before anything draws.
    unsafe { (*addr_of_mut!(FB)).expect("no graphics screen") }
}

pub fn active() -> bool {
    unsafe { (*addr_of_mut!(FB)).is_some() }
}

/// The back buffer.
pub fn back() -> Canvas<'static> {
    let f = fb();
    // SAFETY: frames taken in `init` for ever; only jsh's task draws.
    Canvas::new(unsafe { core::slice::from_raw_parts_mut(f.back, f.w * f.h) }, f.w, f.h)
}

/// The screen itself.
pub fn front() -> Canvas<'static> {
    let f = fb();
    // SAFETY: mapped in `init`, in every address space.
    let px = unsafe { core::slice::from_raw_parts_mut(f.front, f.stride * f.h) };
    Canvas::with_stride(px, f.w, f.h, f.stride)
}

/// Copies `r` of the back buffer to the screen.
pub fn present(r: Rect) {
    if is_blank() {
        return;
    }
    let back = back();
    if fb().rgb {
        front().copy_from_rgb(&back, r);
    } else {
        front().copy_from(&back, r);
    }
}
