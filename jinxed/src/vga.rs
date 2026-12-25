//! The VGA text screen through a sleep: no firmware sets it again. Its
//! registers, its letters and what it shows are kept in memory.

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::PAGE;

use crate::arch::{inb, outb};

const MISC_READ: u16 = 0x3CC;
const MISC_WRITE: u16 = 0x3C2;
const SEQ: u16 = 0x3C4;
const GFX: u16 = 0x3CE;
const CRTC: u16 = 0x3D4;
const ATTR: u16 = 0x3C0;
/// Reading it makes the next write to `ATTR` choose a register.
const STATUS: u16 = 0x3DA;
const DAC_READ: u16 = 0x3C7;
const DAC_WRITE: u16 = 0x3C8;
const DAC: u16 = 0x3C9;

const FONT: u64 = 0xA0000;
const FONT_LEN: usize = 256 * 32;
const TEXT: u64 = 0xB8000;
const TEXT_LEN: usize = 80 * 25 * 2;
const PALETTE_LEN: usize = 768;
const PAGES: u64 = ((FONT_LEN + TEXT_LEN + PALETTE_LEN) as u64).div_ceil(PAGE);

pub struct Saved {
    misc: u8,
    seq: [u8; 5],
    gfx: [u8; 9],
    crtc: [u8; 25],
    attr: [u8; 21],
    /// The letters, the text, the colours.
    at: u64,
}

fn get(port: u16, i: u8) -> u8 {
    // SAFETY: a VGA register, chosen by its number.
    unsafe {
        outb(port, i);
        inb(port + 1)
    }
}

fn put(port: u16, i: u8, v: u8) {
    // SAFETY: as in `get`.
    unsafe {
        outb(port, i);
        outb(port + 1, v);
    }
}

fn copy(from: u64, to: u64, len: usize) {
    for i in 0..len as u64 {
        // SAFETY: the VGA's memory, identity-mapped, or the frames of `Saved`.
        unsafe { ((to + i) as *mut u8).write_volatile(((from + i) as *const u8).read_volatile()) };
    }
}

/// The letters are in the third plane: `f` with it alone at 0xA0000.
fn with_font(f: impl FnOnce()) {
    let regs = [(SEQ, 2, 4), (SEQ, 4, 6), (GFX, 4, 2), (GFX, 5, 0), (GFX, 6, 4)];
    let were = regs.map(|(p, i, _)| get(p, i));
    regs.iter().for_each(|&(p, i, v)| put(p, i, v));
    f();
    regs.iter().zip(were).for_each(|(&(p, i, _), v)| put(p, i, v));
}

impl Saved {
    /// None without memory for it.
    pub fn new(frames: &mut FrameAllocator) -> Option<Saved> {
        let at = frames.alloc_contiguous(PAGES)?;
        let attr = core::array::from_fn(|i| {
            // SAFETY: VGA registers; 0x20 leaves the screen on.
            unsafe {
                inb(STATUS);
                outb(ATTR, i as u8 | 0x20);
                inb(ATTR + 1)
            }
        });
        let s = Saved {
            // SAFETY: a VGA register.
            misc: unsafe { inb(MISC_READ) },
            seq: core::array::from_fn(|i| get(SEQ, i as u8)),
            gfx: core::array::from_fn(|i| get(GFX, i as u8)),
            crtc: core::array::from_fn(|i| get(CRTC, i as u8)),
            attr,
            at,
        };
        with_font(|| copy(FONT, at, FONT_LEN));
        copy(TEXT, at + FONT_LEN as u64, TEXT_LEN);
        // SAFETY: the VGA's colours, into the frames.
        unsafe {
            outb(DAC_READ, 0);
            for i in 0..PALETTE_LEN {
                ((at as usize + FONT_LEN + TEXT_LEN + i) as *mut u8).write(inb(DAC));
            }
        }
        Some(s)
    }

    /// Sets the screen as it was, and gives the memory back.
    pub fn restore(self, frames: &mut FrameAllocator) {
        // SAFETY: the VGA's registers, with what they had.
        unsafe {
            outb(MISC_WRITE, self.misc);
            put(SEQ, 0, 1);
            (1..5).for_each(|i| put(SEQ, i, self.seq[i as usize]));
            put(SEQ, 0, 3);
            // Its first registers are locked by the top bit of 0x11.
            put(CRTC, 0x11, self.crtc[0x11] & 0x7F);
            (0..25).for_each(|i| put(CRTC, i, self.crtc[i as usize]));
            (0..9).for_each(|i| put(GFX, i, self.gfx[i as usize]));
            with_font(|| copy(self.at, FONT, FONT_LEN));
            copy(self.at + FONT_LEN as u64, TEXT, TEXT_LEN);
            outb(DAC_WRITE, 0);
            for i in 0..PALETTE_LEN {
                outb(DAC, ((self.at as usize + FONT_LEN + TEXT_LEN + i) as *const u8).read());
            }
            for (i, v) in self.attr.iter().enumerate() {
                inb(STATUS);
                outb(ATTR, i as u8);
                outb(ATTR, *v);
            }
        }
        on();
        frames.free_contiguous(self.at, PAGES);
    }
}

/// The colours go to the screen again.
pub fn on() {
    // SAFETY: VGA registers.
    unsafe {
        inb(STATUS);
        outb(ATTR, 0x20);
    }
}

/// Turns the screen off, or on: what it shows stays.
pub fn blank(off: bool) {
    put(SEQ, 1, get(SEQ, 1) & !0x20 | (off as u8) << 5);
}
