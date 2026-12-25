//! Where jinxed keeps its messages (`jinxed::klog`): a fixed place below the
//! programs' `WINDOW` that jinxed never gives out, so that the next start
//! finds them there if the memory kept its power.

use core::fmt::Write;
use core::ptr::{addr_of, addr_of_mut};

use jinxed::klog::{self, End, Head, Lines, HALF, LINE};
use jinxed::memory::{inside, MemRegion, USABLE};

use crate::arch::clock;

const AT: u64 = 0x20_0000;
/// What arcane-boot left for jinxed may be there.
const BOOT_PAGES: u64 = 4 * 4096;

struct Kept {
    half: usize,
    head: Head,
    /// When this start began, in CPU cycles.
    since: u64,
    /// The start before this one, if its lines are still there.
    last: Option<(usize, Head)>,
}

static mut KEPT: Option<Kept> = None;
static mut LINES: Lines = Lines::NEW;

fn kept() -> Option<&'static mut Kept> {
    // SAFETY: jinxed runs one thing at a time with interrupts off.
    unsafe { (*addr_of_mut!(KEPT)).as_mut() }
}

fn half(i: usize) -> &'static mut [u8; HALF] {
    // SAFETY: `init` found memory there, which nothing else uses; mapped by
    // arcane-boot and by jinxed at its own address.
    unsafe { &mut *((AT + (i * HALF) as u64) as *mut [u8; HALF]) }
}

/// First thing at boot. Without memory at `AT` nothing is kept.
pub fn init(regions: &[MemRegion], boot_info: u64) {
    if !inside(regions, USABLE, AT, 2 * HALF as u64) || (boot_info < AT + 2 * HALF as u64 && AT < boot_info + BOOT_PAGES) {
        return;
    }
    let heads = [0, 1].map(|i| Head::read(half(i)));
    let (at, last, start) = klog::next(heads[0], heads[1]);
    let head = Head { start, written: 0, end: End::None };
    head.write(half(at));
    flush(at, 0, 64);
    let last = last.and_then(|i| Some((i, heads[i]?)));
    unsafe { *addr_of_mut!(KEPT) = Some(Kept { half: at, head, since: crate::rng::tsc(), last }) };
}

/// Out of the CPU's caches: a reset loses what is in them.
fn flush(i: usize, from: usize, len: usize) {
    let at = half(i).as_ptr() as u64 + from as u64;
    for line in (at & !63..at + len as u64).step_by(64) {
        // SAFETY: in the half.
        unsafe { core::arch::asm!("clflush [{}]", in(reg) line, options(nostack, preserves_flags)) };
    }
}

/// A line's text, and when it came.
struct Text {
    buf: [u8; LINE],
    n: usize,
}

impl Write for Text {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let k = s.len().min(LINE - 1 - self.n);
        self.buf[self.n..self.n + k].copy_from_slice(&s.as_bytes()[..k]);
        self.n += k;
        Ok(())
    }
}

/// jinxed says `s`: a line is kept once it ends.
pub fn write(s: &str) {
    let Some(k) = kept() else { return };
    // SAFETY: as in `kept`.
    unsafe { &mut *addr_of_mut!(LINES) }.feed(s, |line| {
        let mut t = Text { buf: [0; LINE], n: 0 };
        let ms = clock::us_since(k.since) / 1000;
        let _ = write!(t, "[{:4}.{:03}] ", ms / 1000, ms % 1000);
        let _ = klog::scrub(line, &mut t);
        t.buf[t.n] = b'\n';
        let from = k.head.place();
        k.head.add(half(k.half), &t.buf[..=t.n]);
        let to = k.head.place();
        flush(k.half, 0, 64);
        if to > from {
            flush(k.half, from, to - from);
        } else {
            flush(k.half, from, HALF - from);
            flush(k.half, 64, to - 64);
        }
    });
}

/// This start ends, and how.
pub fn end(how: End) {
    if let Some(k) = kept() {
        k.head.end = how;
        k.head.write(half(k.half));
        flush(k.half, 0, 64);
    }
}

/// How the start before this one ended, if its lines are there.
pub fn last() -> Option<End> {
    kept()?.last.map(|(_, h)| h.end)
}

/// What the last start left was told: the next one does not tell it again.
pub fn told() {
    if let Some((i, mut h)) = kept().and_then(|k| k.last) {
        h.end = End::Clean;
        h.write(half(i));
        flush(i, 0, 64);
    }
}

/// The lines of the start before this one, or of this one.
pub fn lines(before: bool, f: impl FnMut(&str)) {
    let Some(k) = (unsafe { (*addr_of!(KEPT)).as_ref() }) else { return };
    match k.last {
        Some((i, h)) if before => h.lines(half(i), f),
        None if before => {}
        _ => k.head.lines(half(k.half), f),
    }
}
