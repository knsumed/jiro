//! The graphics screen. Either a virtual machine's virtio-gpu (`gpu`), of
//! any size; or the framebuffer the firmware set up (UEFI's GOP, given by
//! arcane-boot in the boot info), of the size it has; or QEMU's and
//! Bochs's display adapter ("BGA", PCI 1234:1111), set to 1280x800 at first.
//! 32 bits a pixel. A framebuffer is mapped at `FB_VIRT`, kernel only, in
//! the part of the address space every task shares. Drawing goes to a back
//! buffer in RAM; `present` shows a rectangle of it.
//!
//! virtio-gpu and Bochs's adapter can have another size while arcane runs:
//! `Next::new` takes what it needs, or changes nothing, and `Next::show`
//! switches to it.

use core::ptr::addr_of_mut;

use jinxed::bootinfo::Framebuffer;
use jinxed::desktop::draw;
use jinxed::desktop::{self, fit_in, H, W};
use jinxed::gfx::{Canvas, Rect};
use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::paging::{PageTables, NO_EXEC, WRITABLE, WRITE_COMBINE};
use jinxed::memory::{device_memory_ok, MemRegion, PAGE};
use jinxed::virtio_gpu::{self, nearest, Modes};
use lang::key;

use crate::arch::{inw, outw};
use crate::pci::{self, Device};
use crate::{gpu, process};

pub const FB_VIRT: u64 = 0x3C00_0000;
/// Room for the framebuffer above `FB_VIRT`, up to 1 GiB.
const FB_SPAN: u64 = 0x400_0000;
const INDEX: u16 = 0x1CE;
const DATA: u16 = 0x1CF;

/// Who shows the pixels.
#[derive(Clone, Copy)]
enum Way {
    Firmware,
    /// The adapter: its memory, and how much of it there is.
    Bga(u64, u64),
    /// The picture's number.
    Virtio(u32),
}

#[derive(Clone, Copy)]
struct Fb {
    front: *mut u32,
    back: *mut u32,
    /// The back buffer's frames.
    pages: u64,
    w: usize,
    h: usize,
    stride: usize,
    rgb: bool,
    way: Way,
}

static mut FB: Option<Fb> = None;
/// As arcane-boot gave it.
static mut GIVEN: Option<Framebuffer> = None;

pub fn given() -> Option<Framebuffer> {
    // SAFETY: written at boot.
    unsafe { GIVEN }
}
/// Pages of the framebuffer mapped so far.
static mut MAPPED: u64 = 0;

fn reg(index: u16, v: u16) {
    unsafe {
        outw(INDEX, index);
        outw(DATA, v);
    }
}

fn read_reg(index: u16) -> u16 {
    unsafe {
        outw(INDEX, index);
        inw(DATA)
    }
}

/// The adapter, if there is one with a believable memory window (a 32-bit
/// memory BAR, large enough for 1280x800, not over RAM): where, and how
/// large.
fn bga(ram: &[MemRegion]) -> Option<(Device, u64, u64)> {
    let dev = pci::find(0x1234, 0x1111)?;
    let (phys, size) = dev.memory_bar_sized(0).filter(|_| dev.read(0x10) & 0b111 == 0)?;
    let size = size.min(FB_SPAN);
    let bytes = (W * H * 4) as u64;
    if size < bytes || !device_memory_ok(ram, phys, size, crate::arch::phys_bits()) || read_reg(0) < 0xB0C0 {
        return None;
    }
    Some((dev, phys, size))
}

/// The adapter shows `w` x `h` from the start of its memory. False if it
/// did not take that size.
fn set_bga(w: usize, h: usize) -> bool {
    reg(4, 0);
    reg(1, w as u16);
    reg(2, h as u16);
    reg(3, 32);
    reg(6, w as u16);
    reg(8, 0);
    reg(9, 0);
    reg(4, 0x41); // enabled, linear framebuffer
    (read_reg(1), read_reg(2), read_reg(6)) == (w as u16, h as u16, w as u16)
}

/// The first `len` bytes of the framebuffer at `phys` are mapped, if they
/// were not.
fn map(frames: &mut FrameAllocator, phys: u64, len: u64) -> bool {
    let mut tables = PageTables::from_root(process::kernel_root());
    // PC firmware leaves the screen's memory uncached: written that way, a
    // full screen takes tens of milliseconds.
    let flags = WRITABLE | NO_EXEC | if crate::arch::write_combining() { WRITE_COMBINE } else { 0 };
    // SAFETY: only used here, by one task at a time.
    let mapped = unsafe { &mut *addr_of_mut!(MAPPED) };
    while *mapped < len.div_ceil(PAGE) {
        let at = *mapped * PAGE;
        if tables.map(&mut process::Identity, frames, FB_VIRT + at, phys + at, flags).is_err() {
            return false;
        }
        *mapped += 1;
    }
    true
}

/// Takes virtio-gpu's screen, or the one `given` by arcane-boot, or else
/// the adapter's. False (no graphics) if there is none of them, memory is
/// short, or the screen's memory is not believable (over RAM in `ram`, or
/// larger than jinxed has room for).
pub fn init(frames: &mut FrameAllocator, ram: &[MemRegion], given: Option<Framebuffer>) -> bool {
    if let Some((w, h)) = gpu::init(frames, ram).map(nearest) {
        if let Ok(next) = Next::new(Way::Virtio(0), w as usize, h as usize) {
            if next.show().is_ok() {
                desktop::set_size(w as i32, h as i32);
                return true;
            }
        }
    }
    let adapter = bga(ram);
    let (phys, w, h, stride, rgb, way) = match (given, &adapter) {
        (Some(f), a) => {
            // At most a quarter of the memory for a copy of the screen.
            let back = frames.free_count() / 4 * PAGE;
            let Some((w, h)) = fit_in(f.w, f.h, f.stride, FB_SPAN - PAGE, back) else { return false };
            // The firmware's may be the adapter's.
            let way = a.as_ref().filter(|a| a.1 == f.phys).map_or(Way::Firmware, |a| Way::Bga(a.1, a.2));
            (f.phys, w as usize, h as usize, f.stride as usize, f.rgb, way)
        }
        (None, Some(a)) => (a.1, W as usize, H as usize, W as usize, false, Way::Bga(a.1, a.2)),
        (None, None) => return false,
    };
    // Where it starts in its first page: Apple's firmware leaves a border.
    let into = phys % PAGE;
    let front = into + (stride * h * 4) as u64;
    if phys == 0 || phys % 4 != 0 || front > FB_SPAN || !device_memory_ok(ram, phys, front, crate::arch::phys_bits()) {
        return false;
    }
    let pages = pages(w, h);
    let Some(back) = frames.alloc_contiguous(pages) else { return false };
    if !map(frames, phys - into, front) {
        // The pages mapped so far stay (kernel only, never used).
        frames.free_contiguous(back, pages);
        return false;
    }
    if let (Some((dev, ..)), None) = (adapter, given) {
        dev.write(4, (dev.read(4) & 0xFFFF) | 0b10);
        set_bga(w, h);
    }
    desktop::set_size(w as i32, h as i32);
    unsafe { *addr_of_mut!(GIVEN) = given };
    unsafe { *addr_of_mut!(FB) = Some(Fb { front: (FB_VIRT + into) as *mut u32, back: back as *mut u32, pages, w, h, stride, rgb, way }) };
    true
}

/// These ports set what the adapter shows, which no firmware does again
/// after a sleep.
fn is_bga() -> bool {
    active() && matches!(fb().way, Way::Bga(..))
}

/// Whether the screen shows something again after a sleep.
// shortcut: on other adapters the firmware must set the mode again, and most
// do not: real PCs need a driver of their own for each kind of adapter.
pub fn comes_back() -> bool {
    !active() || !matches!(fb().way, Way::Firmware)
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
    if active() && matches!(fb().way, Way::Virtio(_)) {
        gpu::stop();
    }
    unsafe { SAVED = is_bga().then(|| (MODE.map(get), get(4))) };
}

/// After it: the mode as it was. What it showed must be drawn again.
pub fn restore() {
    if let Some((regs, on)) = unsafe { SAVED } {
        reg(4, 0);
        MODE.iter().zip(regs).for_each(|(&i, v)| reg(i, v));
        reg(4, on);
        crate::vga::on();
    }
    if active() && matches!(fb().way, Way::Virtio(_)) {
        gpu::woken(fb().back as u64);
        crate::lx::drm::slept();
        if is_blank() {
            gpu::blank(true);
        }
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
    } else if let Way::Virtio(_) = fb().way {
        gpu::blank(on);
    } else if on {
        front().fill(Rect::new(0, 0, fb().w as i32, fb().h as i32), 0);
    }
    true
}

pub fn is_blank() -> bool {
    BLANK.load(core::sync::atomic::Ordering::Relaxed)
}

fn pages(w: usize, h: usize) -> u64 {
    ((w * h * 4) as u64).div_ceil(PAGE)
}

fn fb() -> Fb {
    // SAFETY: written by `init`, before anything draws, and by `Next::show`.
    unsafe { (*addr_of_mut!(FB)).expect("no graphics screen") }
}

/// Another size for the screen, with all it needs taken. Dropped, it is
/// given back.
pub struct Next(Option<Fb>);

impl Next {
    /// A screen of `w` x `h` like the one there is. What it says no with
    /// is for the user.
    pub fn of(w: usize, h: usize) -> Result<Next, &'static str> {
        Next::new(fb().way, w, h)
    }

    fn new(way: Way, w: usize, h: usize) -> Result<Next, &'static str> {
        let refused = key!("the screen does not take that size");
        let no_room = key!("not enough memory for that size");
        if !virtio_gpu::possible(w as u32, h as u32) {
            return Err(refused);
        }
        let frames = process::frames();
        if let Way::Bga(phys, size) = way {
            let front = (w * h * 4) as u64;
            if front > size || w % 8 != 0 {
                return Err(refused);
            }
            if !map(frames, phys, front) {
                return Err(no_room);
            }
        }
        let pages = pages(w, h);
        let back = frames.alloc_contiguous(pages).ok_or(no_room)?;
        // SAFETY: frames just taken.
        unsafe { core::ptr::write_bytes(back as *mut u8, 0, (pages * PAGE) as usize) };
        let mut next = Fb { front: FB_VIRT as *mut u32, back: back as *mut u32, pages, w, h, stride: w, rgb: false, way };
        match way {
            Way::Firmware => {
                give_back(&next);
                return Err(refused);
            }
            Way::Bga(..) => {}
            Way::Virtio(_) => match gpu::screen(back, w, h) {
                Ok(id) => next.way = Way::Virtio(id),
                Err(why) => {
                    // Not if the device may still read them.
                    if gpu::alive() {
                        frames.free_contiguous(back, pages);
                    }
                    return Err(if why == virtio_gpu::Refused::NoMemory { no_room } else { refused });
                }
            },
        }
        Ok(Next(Some(next)))
    }

    /// The screen has this size from now on, black until it is drawn. An
    /// error leaves it as it was.
    pub fn show(mut self) -> Result<(), &'static str> {
        let refused = key!("the screen does not take that size");
        let Some(next) = self.0 else { return Err(refused) };
        // SAFETY: jinxed runs one task at a time, and no one keeps a canvas
        // of the screen while it changes.
        let now = unsafe { &mut *addr_of_mut!(FB) };
        let took = match next.way {
            Way::Virtio(id) => gpu::show(id, next.w, next.h).is_ok(),
            _ => set_bga(next.w, next.h),
        };
        if !took {
            if let (Some(old), Way::Bga(..)) = (now, next.way) {
                set_bga(old.w, old.h);
            }
            return Err(refused);
        }
        self.0 = None;
        if let Some(old) = now.replace(next) {
            give_back(&old);
        }
        Ok(())
    }
}

impl Drop for Next {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            give_back(&f);
        }
    }
}

/// The back buffer's frames, once no device reads them.
fn give_back(f: &Fb) {
    let free = match f.way {
        Way::Virtio(id) => gpu::forget(id),
        _ => true,
    };
    if free {
        process::frames().free_contiguous(f.back as u64, f.pages);
    }
}

/// The sizes the screen can be given; none if only the firmware could.
pub fn modes() -> Modes {
    let now = (fb().w as u32, fb().h as u32);
    match fb().way {
        Way::Firmware => Modes::NONE,
        Way::Bga(_, size) => Modes::new([now; 2], |w, h| (w * h * 4) as u64 <= size),
        Way::Virtio(_) => Modes::new([now, gpu::monitor().best], |_, _| true),
    }
}

/// Its driver, for the settings.
pub fn driver() -> &'static str {
    match fb().way {
        Way::Firmware => "GOP framebuffer",
        Way::Bga(..) => "Bochs display",
        Way::Virtio(_) => "virtio-gpu",
    }
}

pub fn active() -> bool {
    unsafe { (*addr_of_mut!(FB)).is_some() }
}

/// The back buffer.
pub fn back() -> Canvas<'static> {
    let f = fb();
    // SAFETY: frames that stay until `Next::show`; only jsh's task draws.
    Canvas::new(unsafe { core::slice::from_raw_parts_mut(f.back, f.w * f.h) }, f.w, f.h)
}

/// The framebuffer.
fn front() -> Canvas<'static> {
    let f = fb();
    // SAFETY: mapped in `init`, in every address space.
    let px = unsafe { core::slice::from_raw_parts_mut(f.front, f.stride * f.h) };
    Canvas::with_stride(px, f.w, f.h, f.stride)
}

/// Shows `r` of the back buffer.
pub fn present(r: Rect) {
    if is_blank() {
        return;
    }
    let back = back();
    if let Way::Virtio(_) = fb().way {
        gpu::present(r.intersect(back.bounds()));
    } else if fb().rgb {
        front().copy_from_rgb(&back, r);
    } else {
        front().copy_from(&back, r);
    }
}

/// The pointer's place now: drawn on the screen, over the back buffer, or
/// by the device itself (true).
pub fn pointer(at: Option<(i32, i32)>) -> bool {
    if let Way::Virtio(_) = fb().way {
        gpu::pointer(at);
        return true;
    }
    if let Some((x, y)) = at.filter(|_| !is_blank()) {
        draw::pointer(&mut front(), x, y);
    }
    false
}
