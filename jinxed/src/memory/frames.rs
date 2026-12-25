//! Physical frame allocator built from the boot memory map.

use super::{align_down, align_up, MemRegion, PAGE, USABLE};

const MAX_RANGES: usize = 64;
/// End of the free list.
const NONE: u64 = u64::MAX;

/// Hands out 4 KiB physical frames, lowest address first. Freed frames form a
/// list kept inside the frames themselves (their first 8 bytes hold the next
/// one), so any number of them can be given back.
pub struct FrameAllocator {
    /// Free ranges `[start, end)`, page-aligned, sorted, non-overlapping.
    ranges: [(u64, u64); MAX_RANGES],
    count: usize,
    /// Index of the range being handed out and the next frame in it.
    cur: usize,
    next: u64,
    max_phys: u64,
    freed: u64,
    freed_count: usize,
    /// Frames it had at the start.
    total: u64,
    /// Memory outside jinxed's identity map, for programs' pages only.
    high: Option<High>,
    /// By frame number: how many programs hold the frame besides the first
    /// (`fork` shares pages until one writes). Empty: no frame is shared.
    shares: &'static mut [u8],
    /// The runs the drivers took when they started, and whether what is
    /// taken now is for them (`keep`).
    kept: &'static mut [Run],
    keeping: bool,
}

/// `n` frames in a row (0: an empty place) a driver has, or had before it is
/// started again.
#[derive(Clone, Copy, Default)]
pub struct Run {
    at: u64,
    n: u32,
    used: bool,
}

/// Frames jinxed reaches at `frame + offset` (its map of all memory), not
/// through the identity map: only programs' pages come from here.
#[derive(Clone, Copy)]
struct High {
    ranges: [(u64, u64); MAX_RANGES],
    count: usize,
    cur: usize,
    next: u64,
    freed: u64,
    freed_count: u64,
    offset: u64,
    /// jinxed's identity map: the frames outside it are its own.
    jinxed: (u64, u64),
    total: u64,
    /// The end of the last range at the start.
    top: u64,
}

impl High {
    fn has(&self, frame: u64) -> bool {
        !(self.jinxed.0..self.jinxed.1).contains(&frame)
    }

    fn alloc(&mut self) -> Option<u64> {
        if self.freed != NONE {
            let f = self.freed;
            self.freed = link::take(f + self.offset);
            self.freed_count -= 1;
            return Some(f);
        }
        while self.cur < self.count {
            if self.next < self.ranges[self.cur].1 {
                let f = self.next;
                self.next += PAGE;
                return Some(f);
            }
            self.cur += 1;
            if self.cur < self.count {
                self.next = self.ranges[self.cur].0;
            }
        }
        None
    }

    /// `size` bytes in a row, from the end of a range.
    fn alloc_run(&mut self, size: u64) -> Option<u64> {
        let (cur, next) = (self.cur, self.next);
        let from = |i: usize, start: u64| if i == cur { next } else { start };
        let i = (cur..self.count).find(|&i| self.ranges[i].1 - from(i, self.ranges[i].0) >= size)?;
        self.ranges[i].1 -= size;
        Some(self.ranges[i].1)
    }

    /// As `FrameAllocator::gather`: programs gave most of it back page by
    /// page.
    fn gather(&mut self, n: u64, map: &mut [u64]) -> bool {
        if self.top / PAGE > map.len() as u64 * 64 || n > self.free_count() {
            return false;
        }
        while let Some(f) = self.alloc() {
            map[(f / PAGE / 64) as usize] |= 1 << (f / PAGE % 64);
        }
        self.cur = 0;
        let (mut ranges, mut count) = (self.ranges, 0);
        runs(map, n, &mut ranges, &mut count, |f| self.free(f));
        (self.ranges, self.count, self.next) = (ranges, count, ranges[0].0);
        count > 0
    }

    /// `size` bytes from `alloc_run` go back whole, if they were the last
    /// taken from their range.
    fn free_run(&mut self, at: u64, size: u64) -> bool {
        let r = self.ranges[..self.count].iter_mut().skip(self.cur).find(|r| r.1 == at);
        r.map(|r| r.1 += size).is_some()
    }

    fn free(&mut self, frame: u64) {
        link::set(frame + self.offset, self.freed);
        self.freed = frame;
        self.freed_count += 1;
    }

    fn free_count(&self) -> u64 {
        let mut n = self.freed_count;
        if self.cur < self.count {
            n += (self.ranges[self.cur].1 - self.next) / PAGE;
            for &(s, e) in &self.ranges[self.cur + 1..self.count] {
                n += (e - s) / PAGE;
            }
        }
        n
    }
}

/// The runs of at least `n` frames of `map` (a bit each, left all 0) go in
/// `ranges`, `count` of them; the other frames to `free`.
fn runs(map: &mut [u64], n: u64, ranges: &mut [(u64, u64); MAX_RANGES], count: &mut usize, mut free: impl FnMut(u64)) {
    let bits = map.len() as u64 * 64;
    let mut at = 0;
    while at < bits {
        if map[(at / 64) as usize] == 0 {
            at = (at / 64 + 1) * 64;
            continue;
        }
        let start = at;
        while at < bits && map[(at / 64) as usize] & 1 << (at % 64) != 0 {
            map[(at / 64) as usize] &= !(1 << (at % 64));
            at += 1;
        }
        if at - start >= n && *count < MAX_RANGES {
            ranges[*count] = (start * PAGE, at * PAGE);
            *count += 1;
        } else {
            (start..at).for_each(|f| free(f * PAGE));
        }
        at += 1;
    }
}

impl FrameAllocator {
    /// Builds the allocator from the memory map. Only frames inside
    /// `[floor, ceiling)` are handed out. Reserved entries win over usable ones
    /// that overlap them.
    pub fn new(regions: &[MemRegion], floor: u64, ceiling: u64) -> FrameAllocator {
        let mut fa = FrameAllocator {
            ranges: [(0, 0); MAX_RANGES],
            count: 0,
            cur: 0,
            next: 0,
            max_phys: 0,
            freed: NONE,
            freed_count: 0,
            total: 0,
            high: None,
            shares: &mut [],
            kept: &mut [],
            keeping: false,
        };

        // 1. Usable entries, clipped to the floor and aligned inward.
        for r in regions.iter().filter(|r| r.kind == USABLE) {
            let end_raw = r.base.saturating_add(r.len);
            fa.max_phys = fa.max_phys.max(end_raw);
            let start = align_up(r.base.max(floor));
            let end = align_down(end_raw.min(ceiling));
            if start < end && fa.count < MAX_RANGES {
                fa.ranges[fa.count] = (start, end);
                fa.count += 1;
            }
        }

        // 2. Sort and merge, so overlapping usable entries yield each frame once.
        // Insertion sort: few ranges, and small code.
        let ranges = &mut fa.ranges[..fa.count];
        for i in 1..ranges.len() {
            let mut j = i;
            while j > 0 && ranges[j - 1].0 > ranges[j].0 {
                ranges.swap(j - 1, j);
                j -= 1;
            }
        }
        let mut merged = 0;
        for i in 0..fa.count {
            let (s, e) = fa.ranges[i];
            if merged > 0 && s <= fa.ranges[merged - 1].1 {
                let last = &mut fa.ranges[merged - 1];
                last.1 = last.1.max(e);
            } else {
                fa.ranges[merged] = (s, e);
                merged += 1;
            }
        }
        fa.count = merged;

        // 3. Remove reserved entries, rounded outward to whole pages.
        for r in regions.iter().filter(|r| r.kind != USABLE) {
            let rs = align_down(r.base);
            let re = align_up(r.base.saturating_add(r.len));
            fa.subtract(rs, re);
        }

        fa.next = if fa.count > 0 { fa.ranges[0].0 } else { 0 };
        fa.total = fa.free_count();
        fa
    }

    fn subtract(&mut self, rs: u64, re: u64) {
        let mut out = [(0u64, 0u64); MAX_RANGES];
        let mut n = 0;
        for &(s, e) in &self.ranges[..self.count] {
            if re <= s || rs >= e {
                if n < MAX_RANGES { out[n] = (s, e); n += 1; }
                continue;
            }
            if s < rs && n < MAX_RANGES { out[n] = (s, rs); n += 1; }
            if re < e && n < MAX_RANGES { out[n] = (re, e); n += 1; }
        }
        self.ranges = out;
        self.count = n;
    }

    /// Gives the list of what drivers take a place, all empty.
    pub fn set_kept(&mut self, runs: &'static mut [Run]) {
        self.kept = runs;
    }

    /// From now on what is taken is (or is not) a driver's, which takes the
    /// same again when it is started again after a sleep: it gets the same
    /// frames, not new ones each time. What it was before.
    // shortcut: what does not fit in the list is lost at each sleep, make it
    // longer if a PC has more devices than that.
    pub fn keep(&mut self, on: bool) -> bool {
        core::mem::replace(&mut self.keeping, on)
    }

    /// Nothing uses the drivers' frames any more: they are started again.
    pub fn start_again(&mut self) {
        self.kept.iter_mut().for_each(|r| r.used = false);
    }

    /// They are all started: what they did not take again (a card that is
    /// gone) is free.
    pub fn started_again(&mut self) {
        for i in 0..self.kept.len() {
            let r = self.kept[i];
            if r.n > 0 && !r.used {
                self.kept[i] = Run::default();
                self.free_contiguous(r.at, r.n as u64);
            }
        }
    }

    /// `n` frames for a driver: those it had, or new ones.
    fn take_kept(&mut self, n: u64) -> Option<u64> {
        if let Some(r) = self.kept.iter_mut().find(|r| !r.used && r.n as u64 == n && n > 0) {
            r.used = true;
            return Some(r.at);
        }
        let at = if n == 1 { self.take() } else { self.take_run(n) }?;
        if let Some(r) = self.kept.iter_mut().find(|r| r.n == 0) {
            *r = Run { at, n: n as u32, used: true };
        }
        Some(at)
    }

    /// Whether the `n` frames at `at` are in the drivers' list: they stay
    /// there, for the next one that wants as many.
    fn back_to_kept(&mut self, at: u64, n: u64) -> bool {
        let r = self.kept.iter_mut().find(|r| r.used && r.at == at && r.n as u64 == n);
        r.map(|r| r.used = false).is_some()
    }

    /// Next free frame (page-aligned physical address), or `None` when memory is exhausted.
    pub fn alloc(&mut self) -> Option<u64> {
        if self.keeping { self.take_kept(1) } else { self.take() }
    }

    fn take(&mut self) -> Option<u64> {
        if self.freed != NONE {
            let f = self.freed;
            self.freed = link::take(f);
            self.freed_count -= 1;
            return Some(f);
        }
        while self.cur < self.count {
            if self.next < self.ranges[self.cur].1 {
                let f = self.next;
                self.next += PAGE;
                return Some(f);
            }
            self.cur += 1;
            if self.cur < self.count {
                self.next = self.ranges[self.cur].0;
            }
        }
        None
    }

    /// `n` frames in a row (for kernel stacks), from the ranges, or from
    /// freed frames gathered into ranges again when those are used up. The
    /// end of a range too short for them is given back frame by frame. When
    /// no range can hold them, nothing is taken.
    pub fn alloc_contiguous(&mut self, n: u64) -> Option<u64> {
        if self.keeping { self.take_kept(n) } else { self.take_run(n) }
    }

    fn take_run(&mut self, n: u64) -> Option<u64> {
        let size = n.checked_mul(PAGE)?;
        if !self.fits(size) && !(n > 0 && n <= self.free_count() && gather::with_map(|map| self.gather(n, map))) {
            return None;
        }
        while self.cur < self.count {
            let end = self.ranges[self.cur].1;
            if end - self.next >= size {
                let f = self.next;
                self.next += size;
                return Some(f);
            }
            while self.next < end {
                let f = self.next;
                self.next += PAGE;
                self.put(f);
            }
            self.cur += 1;
            if self.cur < self.count {
                self.next = self.ranges[self.cur].0;
            }
        }
        None
    }

    /// Makes the ranges anew from every free frame: the runs of at least
    /// `n` frames (the first `MAX_RANGES`); the others go on the free list.
    /// False if there is no such run. `map`: a bit for each frame, all 0 and
    /// left so.
    fn gather(&mut self, n: u64, map: &mut [u64]) -> bool {
        let bits = map.len() as u64 * 64;
        if self.ranges[..self.count].iter().any(|r| r.1 / PAGE > bits) {
            return false;
        }
        while let Some(f) = self.take() {
            map[(f / PAGE / 64) as usize] |= 1 << (f / PAGE % 64);
        }
        self.cur = 0;
        let (mut ranges, mut count) = (self.ranges, 0);
        runs(map, n, &mut ranges, &mut count, |f| self.put(f));
        (self.ranges, self.count) = (ranges, count);
        self.next = self.ranges[0].0;
        self.count > 0
    }

    /// Whether `size` bytes in a row are left in one range.
    fn fits(&self, size: u64) -> bool {
        self.cur < self.count
            && (self.ranges[self.cur].1 - self.next >= size
                || self.ranges[self.cur + 1..self.count].iter().any(|&(s, e)| e - s >= size))
    }

    /// Gives back `n` frames from `alloc_contiguous` or `alloc_big`. When they were the
    /// last ones taken, the range gets them back whole for the next run;
    /// otherwise they go back one by one.
    pub fn free_contiguous(&mut self, at: u64, n: u64) {
        if self.keeping && self.back_to_kept(at, n) {
            return;
        }
        if self.high.as_mut().is_some_and(|h| h.has(at) && h.free_run(at, n * PAGE)) {
            return;
        }
        let last = self.cur < self.count
            && at >= self.ranges[self.cur].0
            && n.checked_mul(PAGE).and_then(|size| at.checked_add(size)) == Some(self.next);
        if last {
            self.next = at;
            return;
        }
        for k in 0..n {
            self.free(at + k * PAGE);
        }
    }

    /// Adds the frames of `high` (built over memory outside `jinxed`, where
    /// this allocator's own are) for programs' pages; jinxed reaches them at
    /// `frame + offset`.
    pub fn set_high(&mut self, high: FrameAllocator, offset: u64, jinxed: (u64, u64)) {
        self.high = Some(High {
            ranges: high.ranges,
            count: high.count,
            cur: high.cur,
            next: high.next,
            freed: NONE,
            freed_count: 0,
            offset,
            jinxed,
            total: high.total,
            top: high.ranges[..high.count].iter().map(|r| r.1).max().unwrap_or(0),
        });
    }

    /// A frame for a program's page: from high memory while there is
    /// some. Reach it with `user_offset`.
    pub fn alloc_user(&mut self) -> Option<u64> {
        if let Some(f) = self.high.as_mut().and_then(High::alloc) {
            return Some(f);
        }
        self.alloc()
    }

    /// `n` frames in a row that only jinxed's own code reaches (no device):
    /// from high memory if it has them. Reach them with `user_offset`.
    pub fn alloc_big(&mut self, n: u64) -> Option<u64> {
        let high = n.checked_mul(PAGE).zip(self.high.as_mut()).and_then(|(size, h)| {
            h.alloc_run(size).or_else(|| gather::with_map(|map| h.gather(n, map)).then(|| h.alloc_run(size))?)
        });
        high.or_else(|| self.alloc_contiguous(n))
    }

    /// What to add to a frame from `alloc_user` to reach it (0: identity).
    pub fn user_offset(&self, frame: u64) -> u64 {
        match &self.high {
            Some(h) if h.has(frame) => h.offset,
            _ => 0,
        }
    }

    /// Free frames of high memory, and how many it had.
    pub fn high_counts(&self) -> (u64, u64) {
        self.high.as_ref().map_or((0, 0), |h| (h.free_count(), h.total))
    }

    /// Frames can be shared from now on: `counts` has a 0 for each frame.
    pub fn set_shares(&mut self, counts: &'static mut [u8]) {
        self.shares = counts;
    }

    /// One more program holds `frame`, which each of them gives back with
    /// `free`. False if this can't be counted: it needs its own copy.
    pub fn share(&mut self, frame: u64) -> bool {
        match self.shares.get_mut((frame / PAGE) as usize) {
            Some(n) if *n < u8::MAX => {
                *n += 1;
                true
            }
            _ => false,
        }
    }

    /// Does another program hold `frame` too?
    pub fn is_shared(&self, frame: u64) -> bool {
        self.shares.get((frame / PAGE) as usize).is_some_and(|n| *n > 0)
    }

    /// How many programs hold `frame`.
    pub fn holders(&self, frame: u64) -> u64 {
        1 + self.shares.get((frame / PAGE) as usize).map_or(0, |n| *n as u64)
    }

    /// Gives a frame back; it is handed out again before any new one. A
    /// shared one stays with those who still hold it.
    pub fn free(&mut self, frame: u64) {
        if let Some(n) = self.shares.get_mut((frame / PAGE) as usize).filter(|n| **n > 0) {
            *n -= 1;
            return;
        }
        if let Some(h) = self.high.as_mut().filter(|h| h.has(frame)) {
            h.free(frame);
            return;
        }
        if !self.keeping || !self.back_to_kept(frame, 1) {
            self.put(frame);
        }
    }

    fn put(&mut self, frame: u64) {
        link::set(frame, self.freed);
        self.freed = frame;
        self.freed_count += 1;
    }

    /// Number of frames still available.
    pub fn free_count(&self) -> u64 {
        let freed = self.freed_count as u64;
        if self.cur >= self.count {
            return freed;
        }
        let mut n = (self.ranges[self.cur].1 - self.next) / PAGE;
        for &(s, e) in &self.ranges[self.cur + 1..self.count] {
            n += (e - s) / PAGE;
        }
        n + freed
    }

    /// Number of frames it had at the start: in use now are
    /// `total_count() - free_count()`.
    pub fn total_count(&self) -> u64 {
        self.total
    }

    /// End (exclusive) of the highest usable byte in the memory map.
    pub fn max_phys(&self) -> u64 {
        self.max_phys
    }
}

/// The bits `gather` works with: one for each frame of the first GiB (jinxed's
/// identity map ends below that).
mod gather {
    const WORDS: usize = 4096;

    #[cfg(not(test))]
    pub fn with_map(f: impl FnOnce(&mut [u64]) -> bool) -> bool {
        static mut MAP: [u64; WORDS] = [0; WORDS];
        // SAFETY: jinxed runs one task at a time, and `gather` does not wait.
        f(unsafe { &mut *core::ptr::addr_of_mut!(MAP) })
    }

    /// Tests run side by side: each has its own.
    #[cfg(test)]
    pub fn with_map(f: impl FnOnce(&mut [u64]) -> bool) -> bool {
        f(&mut std::vec![0; WORDS])
    }
}

/// The "next" word stored in a free frame. In jinxed, frames are identity
/// mapped; host tests keep the words in a table instead.
#[cfg(not(test))]
mod link {
    pub fn set(frame: u64, next: u64) {
        unsafe { (frame as *mut u64).write_volatile(next) }
    }
    /// Reads the word and leaves the frame zeroed there.
    pub fn take(frame: u64) -> u64 {
        unsafe {
            let next = (frame as *const u64).read_volatile();
            (frame as *mut u64).write_volatile(0);
            next
        }
    }
}

#[cfg(test)]
mod link {
    extern crate std;
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    std::thread_local! {
        static WORDS: RefCell<BTreeMap<u64, u64>> = RefCell::new(BTreeMap::new());
    }
    pub fn set(frame: u64, next: u64) {
        WORDS.with(|w| w.borrow_mut().insert(frame, next));
    }
    pub fn take(frame: u64) -> u64 {
        WORDS.with(|w| w.borrow_mut().remove(&frame).unwrap())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{MemRegion, PAGE, USABLE};
    use super::*;

    fn r(base: u64, len: u64, kind: u32) -> MemRegion {
        MemRegion { base, len, kind, attrs: 0 }
    }

    const MIB: u64 = 0x100000;

    #[test]
    fn drivers_get_their_frames_again() {
        let mut fa = FrameAllocator::new(&[r(MIB, 100 * PAGE, USABLE)], 0, u64::MAX);
        fa.set_kept(std::boxed::Box::leak(std::vec![Run::default(); 4].into_boxed_slice()));
        assert!(!fa.keep(true));
        let (a, b, c) = (fa.alloc().unwrap(), fa.alloc_contiguous(3).unwrap(), fa.alloc().unwrap());
        // One it gave back is the next one's.
        fa.free(c);
        assert_eq!(fa.alloc(), Some(c));
        assert!(fa.keep(false));
        // What programs take and free is not theirs.
        let d = fa.alloc().unwrap();
        assert!(![a, b, b + PAGE, b + 2 * PAGE, c].contains(&d));
        fa.free(d);
        let before = fa.free_count();
        for _ in 0..3 {
            fa.start_again();
            fa.keep(true);
            // In another order, and one more frame than the last time.
            assert_eq!(fa.alloc_contiguous(3), Some(b));
            let mut one = [fa.alloc().unwrap(), fa.alloc().unwrap()];
            one.sort();
            assert_eq!(one, [a, c]);
            fa.keep(false);
            fa.started_again();
            assert_eq!(fa.free_count(), before);
        }
        // A card that is gone: its frames are free, and not twice.
        fa.start_again();
        fa.started_again();
        assert_eq!(fa.free_count(), before + 5);
        let mut all: std::vec::Vec<u64> = core::iter::from_fn(|| fa.alloc()).collect();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), 100);
        // A full list only loses what does not fit.
        fa.free_contiguous(MIB, 100);
        fa.keep(true);
        assert!((0..6).all(|_| fa.alloc().is_some()));
        fa.keep(false);
        fa.start_again();
        fa.started_again();
        assert_eq!(fa.free_count(), 98);
    }

    #[test]
    fn high_memory_is_for_programs() {
        let mut fa = FrameAllocator::new(&[r(MIB, 4 * PAGE, USABLE)], 0, u64::MAX);
        let regions = [r(0x1_0000_0000, 2 * PAGE, USABLE)];
        fa.set_high(FrameAllocator::new(&regions, 0, u64::MAX), 0xFFFF_8000_0000_0000, (MIB, 0x8000_0000));
        assert_eq!(fa.high_counts(), (2, 2));
        let a = fa.alloc_user().unwrap();
        assert_eq!(a, 0x1_0000_0000);
        assert_eq!(fa.user_offset(a), 0xFFFF_8000_0000_0000);
        assert_eq!(fa.alloc_user(), Some(0x1_0000_1000));
        let low = fa.alloc_user().unwrap();
        assert_eq!(low, MIB, "then low memory");
        assert_eq!(fa.user_offset(low), 0);
        assert_eq!(fa.alloc(), Some(MIB + PAGE), "jinxed's own frames stay low");
        fa.free(a);
        assert_eq!(fa.high_counts().0, 1, "a high frame goes back up");
        assert_eq!(fa.free_count(), 2);
        assert_eq!(fa.alloc_user(), Some(a));
        assert_eq!((fa.user_offset(0), fa.user_offset(MIB)), (0xFFFF_8000_0000_0000, 0), "below too");
    }

    #[test]
    fn a_big_run_leaves_low_memory() {
        let mut fa = FrameAllocator::new(&[r(MIB, 4 * PAGE, USABLE)], 0, u64::MAX);
        let regions = [r(0x1_0000_0000, 2 * PAGE, USABLE), r(0x1_1000_0000, 4 * PAGE, USABLE)];
        fa.set_high(FrameAllocator::new(&regions, 0, u64::MAX), 0xFFFF_8000_0000_0000, (MIB, 0x8000_0000));
        assert_eq!(fa.alloc_user(), Some(0x1_0000_0000));
        assert_eq!(fa.alloc_big(3), Some(0x1_1000_1000), "from the end of the first with room");
        assert_eq!(fa.high_counts().0, 2);
        assert_eq!(fa.alloc_big(2), Some(MIB), "then low memory");
        assert_eq!(fa.alloc_big(3), None);
        assert_eq!(fa.alloc_big(u64::MAX), None);
        fa.free_contiguous(0x1_1000_1000, 3);
        assert_eq!(fa.alloc_big(3), Some(0x1_1000_1000), "given back whole");
        assert_eq!(fa.alloc_user(), Some(0x1_0000_1000));
        assert_eq!(fa.alloc_user(), Some(0x1_1000_0000));
        assert_eq!(fa.alloc_user(), Some(MIB + 2 * PAGE), "nothing twice");
    }

    #[test]
    fn high_pages_programs_gave_back_make_a_run() {
        let mut fa = FrameAllocator::new(&[r(64 * MIB, 4 * PAGE, USABLE)], 0, u64::MAX);
        fa.set_high(FrameAllocator::new(&[r(2 * MIB, 8 * PAGE, USABLE)], 0, u64::MAX), 0, (64 * MIB, 128 * MIB));
        let all: Vec<u64> = (0..8).map(|_| fa.alloc_user().unwrap()).collect();
        for &f in all.iter().rev().filter(|&&f| f != all[2]) {
            fa.free(f);
        }
        assert_eq!(fa.alloc_big(4), Some(all[4]));
        assert_eq!(fa.high_counts().0, 3);
        assert_eq!(fa.alloc_big(4), Some(64 * MIB), "low, when there is no run");
        let mut left: Vec<u64> = (0..3).map(|_| fa.alloc_user().unwrap()).collect();
        left.sort();
        assert_eq!(left, [all[0], all[1], all[3]]);
        assert_eq!(fa.alloc_user(), None);
    }

    #[test]
    fn single_region_counts_pages() {
        let fa = FrameAllocator::new(&[r(MIB, 16 * PAGE, USABLE)], 0, u64::MAX);
        assert_eq!(fa.free_count(), 16);
        assert_eq!(fa.max_phys(), MIB + 16 * PAGE);
    }

    #[test]
    fn low_memory_reserved() {
        let mut fa = FrameAllocator::new(&[r(0, 2 * MIB, USABLE)], MIB, u64::MAX);
        assert_eq!(fa.free_count(), 256);
        while let Some(f) = fa.alloc() {
            assert!(f >= MIB);
        }
    }

    #[test]
    fn unaligned_region_trimmed() {
        let fa = FrameAllocator::new(&[r(MIB + 1, 3 * PAGE, USABLE)], 0, u64::MAX);
        // [MIB+1, MIB+3P+1) holds whole pages only at MIB+P and MIB+2P.
        assert_eq!(fa.free_count(), 2);
        let mut fa = fa;
        assert_eq!(fa.alloc(), Some(MIB + PAGE));
    }

    #[test]
    fn reserved_overlap_wins() {
        let regions = [
            r(MIB, 10 * PAGE, USABLE),
            r(MIB + 4 * PAGE, PAGE + 1, 2), // reserves pages 4 and 5
        ];
        let mut fa = FrameAllocator::new(&regions, 0, u64::MAX);
        assert_eq!(fa.free_count(), 8);
        assert_eq!(fa.total_count(), 8);
        let mut got = Vec::new();
        while let Some(f) = fa.alloc() {
            got.push(f);
        }
        assert!(!got.contains(&(MIB + 4 * PAGE)));
        assert!(!got.contains(&(MIB + 5 * PAGE)));
        assert_eq!(got.len(), 8);
        assert_eq!((fa.total_count(), fa.free_count()), (8, 0));
        fa.free(got[0]);
        assert_eq!((fa.total_count(), fa.free_count()), (8, 1));
    }

    #[test]
    fn exhaustion_returns_none() {
        let mut fa = FrameAllocator::new(&[r(MIB, 2 * PAGE, USABLE)], 0, u64::MAX);
        assert!(fa.alloc().is_some());
        assert!(fa.alloc().is_some());
        assert_eq!(fa.alloc(), None);
        assert_eq!(fa.alloc(), None);
        assert_eq!(fa.free_count(), 0);
    }

    #[test]
    fn frames_are_unique_and_aligned() {
        // Overlapping usable entries must not hand out the same frame twice.
        let regions = [
            r(2 * MIB, 8 * PAGE, USABLE),
            r(MIB, 4 * PAGE, USABLE),
            r(2 * MIB + 4 * PAGE, 8 * PAGE, USABLE),
        ];
        let mut fa = FrameAllocator::new(&regions, 0, u64::MAX);
        let mut got = Vec::new();
        while let Some(f) = fa.alloc() {
            assert_eq!(f % PAGE, 0);
            assert!(!got.contains(&f), "frame {f:#x} twice");
            got.push(f);
        }
        assert_eq!(got.len(), 4 + 12);
        assert!(got.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn ceiling_excludes_high_memory() {
        let mut fa = FrameAllocator::new(&[r(MIB, 2 * MIB, USABLE)], 0, 2 * MIB);
        assert_eq!(fa.free_count(), 256);
        // max_phys still reports all RAM; only allocation is limited.
        assert_eq!(fa.max_phys(), 3 * MIB);
        while let Some(f) = fa.alloc() {
            assert!(f < 2 * MIB);
        }
    }

    #[test]
    fn freed_frame_is_reused() {
        let mut fa = FrameAllocator::new(&[r(MIB, 4 * PAGE, USABLE)], 0, u64::MAX);
        let a = fa.alloc().unwrap();
        let _b = fa.alloc().unwrap();
        assert_eq!(fa.free_count(), 2);
        fa.free(a);
        assert_eq!(fa.free_count(), 3);
        assert_eq!(fa.alloc(), Some(a));
        assert_eq!(fa.free_count(), 2);
    }

    #[test]
    fn contiguous_frames() {
        let regions = [r(MIB, 3 * PAGE, USABLE), r(4 * MIB, 8 * PAGE, USABLE)];
        let mut fa = FrameAllocator::new(&regions, 0, u64::MAX);
        assert_eq!(fa.alloc_contiguous(4), Some(4 * MIB), "the first range is too short");
        assert_eq!(fa.free_count(), 3 + 4, "its frames are not lost");
        assert_eq!(fa.alloc_contiguous(4), Some(4 * MIB + 4 * PAGE));
        assert_eq!(fa.alloc_contiguous(4), None);
        assert_eq!(fa.free_count(), 3);
        assert_eq!(fa.alloc_contiguous(3), Some(MIB), "the freed frames make a run again");
        assert_eq!(fa.free_count(), 0);
    }

    #[test]
    fn runs_freed_page_by_page_never_run_out() {
        let mut fa = FrameAllocator::new(&[r(MIB, 1024 * PAGE, USABLE)], 0, u64::MAX);
        for round in 0..100_000 {
            let run = fa.alloc_contiguous(4).unwrap_or_else(|| panic!("round {round}"));
            let one = fa.alloc().unwrap();
            assert!(one < run || one >= run + 4 * PAGE);
            (0..4).for_each(|k| fa.free(run + k * PAGE));
            fa.free(one);
        }
        assert_eq!(fa.free_count(), 1024);
    }

    #[test]
    fn a_run_comes_back_after_all_memory_was_used() {
        let mut fa = FrameAllocator::new(&[r(MIB, 1024 * PAGE, USABLE), r(16 * MIB, 8 * PAGE, USABLE)], 0, u64::MAX);
        let mut got: Vec<u64> = core::iter::from_fn(|| fa.alloc()).collect();
        // Every second frame of the first half stays in use.
        let used: Vec<u64> = got.iter().copied().filter(|f| *f < MIB + 512 * PAGE && f / PAGE % 2 == 1).collect();
        got.iter().filter(|f| !used.contains(f)).for_each(|f| fa.free(*f));
        assert_eq!(fa.alloc_contiguous(1000), None, "nothing taken");
        let run = fa.alloc_contiguous(512).unwrap();
        assert_eq!(run, MIB + 512 * PAGE);
        // The rest comes out once each, and nothing in use.
        let mut rest: Vec<u64> = core::iter::from_fn(|| fa.alloc()).collect();
        rest.extend(&used);
        rest.extend((0..512).map(|k| run + k * PAGE));
        rest.sort();
        got.sort();
        assert_eq!(rest, got);
    }

    #[test]
    fn a_shared_frame_is_freed_by_its_last_holder() {
        let mut fa = FrameAllocator::new(&[r(MIB, 4 * PAGE, USABLE)], 0, u64::MAX);
        let a = fa.alloc().unwrap();
        assert!(!fa.share(a), "no counts yet: a copy is made");
        fa.set_shares(vec![0; 256 + 1].leak());
        assert!(!fa.is_shared(a));
        assert!(fa.share(a) && fa.share(a) && fa.is_shared(a));
        fa.free(a);
        assert!(fa.is_shared(a));
        fa.free(a);
        assert!(!fa.is_shared(a));
        assert_eq!(fa.free_count(), 3, "one program still holds it");
        fa.free(a);
        assert_eq!(fa.free_count(), 4);
        assert_eq!(fa.alloc(), Some(a), "handed out once");
        assert_ne!(fa.alloc(), Some(a));
        for _ in 0..255 {
            assert!(fa.share(a));
        }
        assert!(!fa.share(a), "the count is full");
        assert!(!fa.share(MIB + PAGE), "no count for this frame");
    }

    #[test]
    fn a_request_too_big_takes_nothing() {
        let regions = [r(MIB, 3 * PAGE, USABLE), r(4 * MIB, 8 * PAGE, USABLE)];
        let mut fa = FrameAllocator::new(&regions, 0, u64::MAX);
        assert_eq!(fa.alloc_contiguous(9), None);
        assert_eq!(fa.free_count(), 11);
        assert_eq!(fa.alloc_contiguous(3), Some(MIB), "the first range is still whole");
        assert_eq!(fa.alloc_contiguous(8), Some(4 * MIB));
    }

    #[test]
    fn the_last_run_given_back_is_handed_out_again() {
        let mut fa = FrameAllocator::new(&[r(MIB, 64 * PAGE, USABLE)], 0, u64::MAX);
        let a = fa.alloc_contiguous(4).unwrap();
        let b = fa.alloc_contiguous(16).unwrap();
        fa.free_contiguous(b, 16);
        assert_eq!(fa.free_count(), 60);
        assert_eq!(fa.alloc_contiguous(32), Some(b), "the run went back to the range");
        fa.free_contiguous(a, 4);
        assert_eq!(fa.free_count(), 32, "a run that is not the last goes to the free list");
        assert_eq!(fa.alloc(), Some(a + 3 * PAGE));
    }

    #[test]
    fn thousands_of_freed_frames_all_come_back() {
        let mut fa = FrameAllocator::new(&[r(MIB, 8192 * PAGE, USABLE)], 0, u64::MAX);
        let mut got = std::vec::Vec::new();
        while let Some(f) = fa.alloc() {
            got.push(f);
        }
        assert_eq!(got.len(), 8192);
        for &f in &got {
            fa.free(f);
        }
        assert_eq!(fa.free_count(), 8192);
        let mut again = 0;
        while fa.alloc().is_some() {
            again += 1;
        }
        assert_eq!(again, 8192);
    }
}
