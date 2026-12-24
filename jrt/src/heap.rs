//! Memory for Rust programs: a global allocator that frees.
//!
//! jinxed's heap only grows (`alloc`, bump, at most 256 MiB a program), so jrt
//! takes it in big chunks and manages them itself:
//!
//! - small blocks (up to 2 KiB) come in size classes, each with a list of
//!   free blocks; a class with none left carves a 64 KiB slab into blocks;
//! - big blocks carry a header (size, used, previous used) and, while free,
//!   a footer, so that a freed block merges with free neighbours at once;
//!   free big blocks sit in lists by power of two of their size.
//!
//! Chunks that jinxed gives one after another are merged into one arena, so a
//! growing `Vec` can grow in place. Nothing is given back to jinxed (it cannot
//! take memory back), but everything freed is used again.

use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::ptr::null_mut;

/// jinxed's limit on a program's heap.
pub const JINXED_HEAP_MAX: usize = 256 << 20;
/// What jrt takes from jinxed at least, each time it needs more.
const CHUNK: usize = 1 << 20;
const SLAB: usize = 64 << 10;
/// The size classes of small blocks (multiples of 16, so 16-aligned).
const CLASSES: [usize; 24] = [
    16, 32, 48, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 448, 512, 640, 768, 896, 1024, 1280, 1536,
    1792, 2048,
];
const SMALL_MAX: usize = 2048;
/// Every block's alignment; bigger ones go through `alloc_aligned`.
const ALIGN: usize = 16;
const USED: usize = 1;
const PREV_USED: usize = 2;
/// A free big block holds its header, two links and its footer.
const MIN_BIG: usize = 32;
const BINS: usize = 48;

/// Where the memory comes from.
pub trait Source {
    /// `n` (a multiple of 8) more bytes, 8-aligned; null if there are none.
    /// Two chunks that follow each other in memory have 8 bytes between
    /// them (jinxed's length word), and those are the allocator's too.
    fn grow(&mut self, n: usize) -> *mut u8;
}

/// jinxed's `alloc` syscall, kept under its limit: past it jrt says no (and
/// the program gets Rust's "memory allocation failed" panic) rather than
/// being stopped by jinxed with no word.
pub struct Jinxed {
    taken: usize,
}

impl Source for Jinxed {
    fn grow(&mut self, n: usize) -> *mut u8 {
        // Room for the arguments jinxed put first, and its length words.
        if self.taken + n + 8 > JINXED_HEAP_MAX - (64 << 10) {
            return null_mut();
        }
        self.taken += n + 8;
        crate::sys::alloc_raw(n)
    }
}

impl Jinxed {
    pub const fn new() -> Jinxed {
        Jinxed { taken: 0 }
    }
}

impl Default for Jinxed {
    fn default() -> Self {
        Self::new()
    }
}

/// How much memory a program uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Bytes taken from jinxed so far.
    pub from_jinxed: usize,
    /// Bytes the program holds now (as it asked for them).
    pub in_use: usize,
}

fn round_up(n: usize, to: usize) -> usize {
    (n + to - 1) & !(to - 1)
}

fn class_of(n: usize) -> usize {
    CLASSES.iter().position(|&c| c >= n).unwrap_or(CLASSES.len() - 1)
}

fn bin_of(size: usize) -> usize {
    ((usize::BITS - 1 - size.leading_zeros()) as usize).min(BINS - 1)
}

unsafe fn word(at: usize) -> usize {
    *(at as *const usize)
}

unsafe fn set_word(at: usize, v: usize) {
    *(at as *mut usize) = v;
}

pub struct State<S: Source> {
    src: S,
    small: [usize; CLASSES.len()],
    bins: [usize; BINS],
    /// The current arena's end marker (a used block of size 0), and where
    /// the memory of its last chunk ends.
    end: usize,
    chunk_end: usize,
    stats: Stats,
}

impl<S: Source> State<S> {
    pub const fn new(src: S) -> State<S> {
        State { src, small: [0; CLASSES.len()], bins: [0; BINS], end: 0, chunk_end: 0, stats: Stats { from_jinxed: 0, in_use: 0 } }
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    // Big blocks. `b` is a block's address (≡ 8 mod 16); its payload is
    // at b + 8. Free blocks: next at b + 8, previous at b + 16 (0 = none).

    unsafe fn size(b: usize) -> usize {
        word(b) & !15
    }

    unsafe fn unlink(&mut self, b: usize) {
        let (next, prev) = (word(b + 8), word(b + 16));
        if prev != 0 {
            set_word(prev + 8, next);
        } else {
            self.bins[bin_of(Self::size(b))] = next;
        }
        if next != 0 {
            set_word(next + 16, prev);
        }
    }

    unsafe fn link(&mut self, b: usize) {
        let bin = bin_of(Self::size(b));
        let head = self.bins[bin];
        set_word(b + 8, head);
        set_word(b + 16, 0);
        if head != 0 {
            set_word(head + 16, b);
        }
        self.bins[bin] = b;
    }

    /// Makes `b` (a used block) free, merged with its free neighbours.
    unsafe fn release(&mut self, mut b: usize) {
        let mut size = Self::size(b);
        let next = b + size;
        if word(next) & USED == 0 {
            self.unlink(next);
            size += Self::size(next);
        }
        if word(b) & PREV_USED == 0 {
            let before = word(b - 8);
            b -= before;
            self.unlink(b);
            size += before;
        }
        // Two free blocks are never neighbours: the one before is used.
        set_word(b, size | PREV_USED);
        set_word(b + size - 8, size);
        let after = b + size;
        set_word(after, word(after) & !PREV_USED);
        self.link(b);
    }

    /// Marks `b` used as a block of `need` bytes; what is left over (if a
    /// block's worth) is freed.
    unsafe fn take(&mut self, b: usize, need: usize) {
        let size = Self::size(b);
        let prev = word(b) & PREV_USED;
        if size - need >= MIN_BIG {
            set_word(b, need | USED | prev);
            let rest = b + need;
            set_word(rest, (size - need) | USED | PREV_USED);
            self.release(rest);
        } else {
            set_word(b, size | USED | prev);
            let after = b + size;
            set_word(after, word(after) | PREV_USED);
        }
    }

    /// A free block of at least `need` bytes, out of its list.
    unsafe fn find(&mut self, need: usize) -> usize {
        let first = bin_of(need);
        let mut b = self.bins[first];
        while b != 0 {
            if Self::size(b) >= need {
                self.unlink(b);
                return b;
            }
            b = word(b + 8);
        }
        for bin in first + 1..BINS {
            let b = self.bins[bin];
            if b != 0 {
                self.unlink(b);
                return b;
            }
        }
        0
    }

    /// More memory from the source for a block of `need` bytes.
    unsafe fn more(&mut self, need: usize) -> bool {
        let mut ask = round_up((need + 64).max(CHUNK), 64 << 10);
        let mut p = self.src.grow(ask);
        if p.is_null() {
            ask = round_up(need + 64, 16);
            p = self.src.grow(ask);
            if p.is_null() {
                return false;
            }
        }
        let p = p as usize;
        self.stats.from_jinxed += ask;
        // After the arena's last chunk: the new memory starts at its end
        // marker. Else a new arena, its first block ≡ 8 mod 16.
        let joined = self.end != 0 && p == self.chunk_end + 8;
        let b = if joined { self.end } else { round_up(p + 8, 16) - 8 };
        let prev = if joined { word(self.end) & PREV_USED } else { PREV_USED };
        let end = b + (p + ask - 8 - b) / 16 * 16;
        set_word(b, (end - b) | USED | prev);
        set_word(end, USED | PREV_USED);
        self.end = end;
        self.chunk_end = p + ask;
        self.release(b);
        true
    }

    unsafe fn alloc_big(&mut self, n: usize) -> *mut u8 {
        let Some(need) = n.checked_add(8 + 15).map(|v| (v & !15).max(MIN_BIG)) else { return null_mut() };
        let mut b = self.find(need);
        if b == 0 {
            if !self.more(need) {
                return null_mut();
            }
            b = self.find(need);
            if b == 0 {
                return null_mut();
            }
        }
        self.take(b, need);
        (b + 8) as *mut u8
    }

    unsafe fn free_big(&mut self, p: *mut u8) {
        self.release(p as usize - 8);
    }

    /// Grows or shrinks a big block where it is; false if it cannot.
    unsafe fn resize_big(&mut self, p: *mut u8, n: usize) -> bool {
        let b = p as usize - 8;
        let size = Self::size(b);
        let need = (round_up(n + 8, 16)).max(MIN_BIG);
        if need <= size {
            if size - need >= MIN_BIG {
                let prev = word(b) & PREV_USED;
                set_word(b, need | USED | prev);
                let rest = b + need;
                set_word(rest, (size - need) | USED | PREV_USED);
                self.release(rest);
            }
            return true;
        }
        let next = b + size;
        // The last block of the arena (or the last but a free one) grows
        // with new memory after it.
        let free_after = if word(next) & USED == 0 { Self::size(next) } else { 0 };
        if next + free_after == self.end && size + free_after < need && !self.more(need - size - free_after) {
            return false;
        }
        if word(next) & USED != 0 || size + Self::size(next) < need {
            return false;
        }
        self.unlink(next);
        let prev = word(b) & PREV_USED;
        set_word(b, (size + Self::size(next)) | USED | prev);
        // `take` keeps what it needs and frees the rest.
        let total = Self::size(b);
        if total - need >= MIN_BIG {
            set_word(b, need | USED | prev);
            let rest = b + need;
            set_word(rest, (total - need) | USED | PREV_USED);
            self.release(rest);
        } else {
            let after = b + total;
            set_word(after, word(after) | PREV_USED);
        }
        true
    }

    // Small blocks: no header; the class comes from the size the program
    // gives back with them.

    unsafe fn alloc_small(&mut self, n: usize) -> *mut u8 {
        let c = class_of(n);
        if self.small[c] == 0 {
            let size = CLASSES[c];
            let slab = self.alloc_big(SLAB - 16);
            if slab.is_null() {
                return null_mut();
            }
            let slab = slab as usize;
            for k in (0..(SLAB - 16) / size).rev() {
                let at = slab + k * size;
                set_word(at, self.small[c]);
                self.small[c] = at;
            }
        }
        let at = self.small[c];
        self.small[c] = word(at);
        at as *mut u8
    }

    unsafe fn free_small(&mut self, p: *mut u8, n: usize) {
        let c = class_of(n);
        set_word(p as usize, self.small[c]);
        self.small[c] = p as usize;
    }

    /// Alignment over 16: a block big enough to hold an aligned one, the
    /// block's own address kept just before it.
    unsafe fn alloc_aligned(&mut self, l: Layout) -> *mut u8 {
        let Some(n) = l.size().checked_add(l.align() + 8) else { return null_mut() };
        let raw = self.alloc_big(n.max(SMALL_MAX + 1));
        if raw.is_null() {
            return raw;
        }
        let at = round_up(raw as usize + 8, l.align());
        set_word(at - 8, raw as usize);
        at as *mut u8
    }

    pub unsafe fn alloc(&mut self, l: Layout) -> *mut u8 {
        let n = l.size().max(1);
        let p = if l.align() > ALIGN {
            self.alloc_aligned(l)
        } else if n <= SMALL_MAX {
            self.alloc_small(n)
        } else {
            self.alloc_big(n)
        };
        if !p.is_null() {
            self.stats.in_use += l.size();
        }
        p
    }

    pub unsafe fn dealloc(&mut self, p: *mut u8, l: Layout) {
        let n = l.size().max(1);
        if l.align() > ALIGN {
            self.free_big(word(p as usize - 8) as *mut u8);
        } else if n <= SMALL_MAX {
            self.free_small(p, n);
        } else {
            self.free_big(p);
        }
        self.stats.in_use -= l.size();
    }

    pub unsafe fn realloc(&mut self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        let (old, new) = (l.size().max(1), n.max(1));
        if l.align() <= ALIGN {
            let same = if old <= SMALL_MAX {
                new <= SMALL_MAX && class_of(old) == class_of(new)
            } else {
                new > SMALL_MAX && self.resize_big(p, new)
            };
            if same {
                self.stats.in_use = self.stats.in_use - l.size() + n;
                return p;
            }
        }
        let Ok(nl) = Layout::from_size_align(n, l.align()) else { return null_mut() };
        let q = self.alloc(nl);
        if !q.is_null() {
            core::ptr::copy_nonoverlapping(p, q, l.size().min(n));
            self.dealloc(p, l);
        }
        q
    }
}

/// The allocator itself: arcane programs run on one thread and nothing
/// interrupts them to allocate, so the state needs no lock.
pub struct Heap<S: Source> {
    state: UnsafeCell<State<S>>,
}

// SAFETY: one thread per program (see above).
unsafe impl<S: Source> Sync for Heap<S> {}

impl<S: Source> Heap<S> {
    pub const fn new(src: S) -> Heap<S> {
        Heap { state: UnsafeCell::new(State::new(src)) }
    }

    pub fn stats(&self) -> Stats {
        // SAFETY: one thread; a copy is read.
        unsafe { (*self.state.get()).stats() }
    }
}

unsafe impl<S: Source> GlobalAlloc for Heap<S> {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        (*self.state.get()).alloc(l)
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        (*self.state.get()).dealloc(p, l)
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        (*self.state.get()).realloc(p, l, n)
    }
}

#[cfg(target_os = "none")]
#[global_allocator]
static HEAP: Heap<Jinxed> = Heap::new(Jinxed::new());

/// The program's memory use.
#[cfg(target_os = "none")]
pub fn stats() -> Stats {
    HEAP.stats()
}

#[cfg(test)]
mod tests;
