//! The memory areas of a Linux program: which addresses it may use, and
//! how. Pages inside an area appear when first touched.

use super::{MMAP_BASE, MMAP_END, PAGE};
use super::elf::{PROT_READ, PROT_WRITE};

pub const MAX_AREAS: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The program's own image (filled at load).
    Image,
    /// `mmap`.
    Anon,
    /// `mmap` with bytes that must stay (shared anonymous memory when jinxed
    /// has no memfd for it): `MADV_DONTNEED` keeps them.
    Kept,
    Stack,
    /// `brk`.
    Brk,
    /// Shared memory (a memfd mapped with `MAP_SHARED`): page `n` of the
    /// memfd is at `base + n * PAGE`, so the pieces of a split area still
    /// agree.
    /// `ro`: mapped from a read-only memfd (`/proc/self/fd/N` opened to
    /// read), never to be written.
    Shared { mem: u8, gen: u16, base: u64, ro: bool },
    /// A memfd mapped with `MAP_PRIVATE` (page `n` at `base + n * PAGE`):
    /// a page shows the memfd, as it changes, until the program writes it;
    /// then the page is a copy of the program's own (Wine's session memory
    /// is read so while its server writes it).
    Private { mem: u8, gen: u16, base: u64 },
    /// A file (`file`, an index of jinxed's mapped files), read a page at a
    /// time when touched: byte `n` of the file is at `base + n`.
    File { file: u16, base: u64 },
}

impl Kind {
    /// The page of the memfd behind `addr`, in a `Shared` area.
    pub fn shared_page(&self, addr: u64) -> Option<(u8, u16, u64)> {
        match *self {
            Kind::Shared { mem, gen, base, .. } => Some((mem, gen, addr.wrapping_sub(base) / PAGE)),
            _ => None,
        }
    }

    /// The page of the memfd behind `addr`, in a `Private` area.
    pub fn private_page(&self, addr: u64) -> Option<(u8, u16, u64)> {
        match *self {
            Kind::Private { mem, gen, base } => Some((mem, gen, addr.wrapping_sub(base) / PAGE)),
            _ => None,
        }
    }

    /// What a `futex` that processes may share waits on at `addr`: the word
    /// of the memfd in a `Shared` area, the same from every program
    /// (bit 0 tells it from page tables, `root`); else this program's.
    pub fn futex_key(&self, root: u64, addr: u64) -> (u64, u64) {
        match *self {
            Kind::Shared { mem, gen, base, .. } => ((mem as u64) << 32 | (gen as u64) << 8 | 1, addr.wrapping_sub(base)),
            _ => (root, addr),
        }
    }

    /// The same for an area `by` bytes further (wrapping).
    pub fn moved(self, by: u64) -> Kind {
        let at = |base: u64| base.wrapping_add(by);
        match self {
            Kind::Shared { mem, gen, base, ro } => Kind::Shared { mem, gen, base: at(base), ro },
            Kind::Private { mem, gen, base } => Kind::Private { mem, gen, base: at(base) },
            Kind::File { file, base } => Kind::File { file, base: at(base) },
            k => k,
        }
    }

    /// The memfd this area shows, shared or private.
    pub fn memfd(&self) -> Option<(u8, u16)> {
        match *self {
            Kind::Shared { mem, gen, .. } | Kind::Private { mem, gen, .. } => Some((mem, gen)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Vma {
    pub start: u64,
    pub end: u64,
    pub prot: u8,
    pub kind: Kind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VmaError {
    /// Not page-aligned, empty or wrapping.
    Bad,
    Overlap,
    Full,
    /// Part of the range is not in any area.
    NotMapped,
}

pub struct Vmas {
    areas: [Vma; MAX_AREAS],
    n: usize,
    /// Where `free_range` looks: `MMAP_BASE..MMAP_END`, or below 4 GiB
    /// for an i386 program.
    lo: u64,
    hi: u64,
    /// Where it looks first: nobody can tell where in there a program has
    /// its memory (0: from `lo`).
    from: u64,
}

fn range(start: u64, len: u64) -> Result<u64, VmaError> {
    if start % PAGE != 0 || len == 0 || len % PAGE != 0 {
        return Err(VmaError::Bad);
    }
    start.checked_add(len).ok_or(VmaError::Bad)
}

impl Default for Vmas {
    fn default() -> Self {
        Self::new()
    }
}

impl Vmas {
    pub const fn new() -> Vmas {
        Vmas { areas: [Vma { start: 0, end: 0, prot: 0, kind: Kind::Anon }; MAX_AREAS], n: 0, lo: MMAP_BASE, hi: MMAP_END, from: 0 }
    }

    /// `new`, in place: 80 KiB are too much for the kernel stack.
    ///
    /// # Safety
    /// `at` is memory for a `Vmas` nobody else uses.
    pub unsafe fn make(at: *mut Vmas) {
        for i in 0..MAX_AREAS {
            core::ptr::addr_of_mut!((*at).areas[i]).write(Vma { start: 0, end: 0, prot: 0, kind: Kind::Anon });
        }
        core::ptr::addr_of_mut!((*at).n).write(0);
        core::ptr::addr_of_mut!((*at).lo).write(MMAP_BASE);
        core::ptr::addr_of_mut!((*at).hi).write(MMAP_END);
        core::ptr::addr_of_mut!((*at).from).write(0);
    }

    /// `mmap` puts things in `[lo, hi)` from now on.
    pub fn set_window(&mut self, lo: u64, hi: u64) {
        (self.lo, self.hi) = (lo, hi);
    }

    pub fn all(&self) -> &[Vma] {
        &self.areas[..self.n]
    }

    pub fn clear(&mut self) {
        self.n = 0;
    }

    fn insert(&mut self, i: usize, v: Vma) {
        self.areas.copy_within(i..self.n, i + 1);
        self.areas[i] = v;
        self.n += 1;
    }

    fn delete(&mut self, i: usize) {
        self.areas.copy_within(i + 1..self.n, i);
        self.n -= 1;
    }

    /// Joins area `i` with its neighbours when they touch and match.
    fn merge_at(&mut self, mut i: usize) {
        let same = |a: &Vma, b: &Vma| a.end == b.start && a.prot == b.prot && a.kind == b.kind && a.kind != Kind::Image;
        if i > 0 && same(&self.areas[i - 1], &self.areas[i]) {
            self.areas[i - 1].end = self.areas[i].end;
            self.delete(i);
            i -= 1;
        }
        if i + 1 < self.n && same(&self.areas[i], &self.areas[i + 1]) {
            self.areas[i].end = self.areas[i + 1].end;
            self.delete(i + 1);
        }
    }

    pub fn add(&mut self, start: u64, len: u64, prot: u8, kind: Kind) -> Result<(), VmaError> {
        let end = range(start, len)?;
        let i = self.areas[..self.n].iter().position(|a| a.start >= end).unwrap_or(self.n);
        if i > 0 && self.areas[i - 1].end > start {
            return Err(VmaError::Overlap);
        }
        if self.n == MAX_AREAS {
            return Err(VmaError::Full);
        }
        self.insert(i, Vma { start, end, prot, kind });
        self.merge_at(i);
        Ok(())
    }

    /// The first free `len` bytes where `mmap` puts things.
    pub fn free_range(&self, len: u64) -> Option<u64> {
        if len == 0 || len % PAGE != 0 {
            return None;
        }
        let after = |mut at: u64| {
            for a in self.all() {
                if a.end <= at {
                    continue;
                }
                if a.start >= at && a.start - at >= len {
                    break;
                }
                at = at.max(a.end);
            }
            (at.checked_add(len)? <= self.hi).then_some(at)
        };
        after(self.lo.max(self.from)).or_else(|| after(self.lo))
    }

    /// `free_range` looks from `from` on first.
    pub fn look_from(&mut self, from: u64) {
        self.from = from;
    }

    /// Splits the area holding `a` (strictly inside) in two.
    fn split_at(&mut self, a: u64) {
        if let Some(i) = self.areas[..self.n].iter().position(|v| v.start < a && a < v.end) {
            let mut right = self.areas[i];
            right.start = a;
            self.areas[i].end = a;
            self.insert(i + 1, right);
        }
    }

    fn splits_needed(&self, start: u64, end: u64) -> usize {
        self.all().iter().filter(|v| v.start < start && start < v.end).count()
            + self.all().iter().filter(|v| v.start < end && end < v.end).count()
    }

    /// Takes `[start, start + len)` out of every area, calling `f(start,
    /// len)` for each piece taken (to free its pages).
    pub fn remove(&mut self, start: u64, len: u64, mut f: impl FnMut(u64, u64)) -> Result<(), VmaError> {
        let end = range(start, len)?;
        // One area around the whole range becomes two.
        let around = self.all().iter().any(|v| v.start < start && end < v.end);
        if around && self.n == MAX_AREAS {
            return Err(VmaError::Full);
        }
        let mut i = 0;
        while i < self.n {
            let v = self.areas[i];
            if v.end <= start || v.start >= end {
                i += 1;
                continue;
            }
            let (s, e) = (v.start.max(start), v.end.min(end));
            f(s, e - s);
            if v.start < start && v.end > end {
                self.areas[i].end = start;
                self.insert(i + 1, Vma { start: end, ..v });
                i += 2;
            } else if v.start < start {
                self.areas[i].end = start;
                i += 1;
            } else if v.end > end {
                self.areas[i].start = end;
                i += 1;
            } else {
                self.delete(i);
            }
        }
        Ok(())
    }

    /// Changes the rights of `[start, start + len)`, which must all be in
    /// areas.
    pub fn protect(&mut self, start: u64, len: u64, prot: u8) -> Result<(), VmaError> {
        let end = range(start, len)?;
        if !self.covered(start, end) {
            return Err(VmaError::NotMapped);
        }
        if self.n + self.splits_needed(start, end) > MAX_AREAS {
            return Err(VmaError::Full);
        }
        self.split_at(start);
        self.split_at(end);
        let mut i = 0;
        while i < self.n {
            if self.areas[i].start >= start && self.areas[i].end <= end {
                self.areas[i].prot = prot;
            }
            i += 1;
        }
        // Join what now matches again.
        let mut i = 0;
        while i < self.n {
            let before = self.n;
            self.merge_at(i);
            if self.n == before {
                i += 1;
            }
        }
        Ok(())
    }

    pub fn find(&self, addr: u64) -> Option<Vma> {
        self.all().iter().find(|v| v.start <= addr && addr < v.end).copied()
    }

    /// Is every byte of `[start, end)` in some area?
    fn covered(&self, start: u64, end: u64) -> bool {
        let mut at = start;
        for v in self.all() {
            if v.end <= at {
                continue;
            }
            if v.start > at {
                return false;
            }
            at = v.end;
            if at >= end {
                return true;
            }
        }
        at >= end
    }

    /// May the program read (or write) `len` bytes at `addr`?
    pub fn covers(&self, addr: u64, len: u64, write: bool) -> bool {
        if len == 0 {
            return true;
        }
        let Some(end) = addr.checked_add(len) else { return false };
        let need = PROT_READ | if write { PROT_WRITE } else { 0 };
        let mut at = addr;
        for v in self.all() {
            if v.end <= at {
                continue;
            }
            if v.start > at || v.prot & need != need {
                return false;
            }
            at = v.end;
            if at >= end {
                return true;
            }
        }
        false
    }
}
