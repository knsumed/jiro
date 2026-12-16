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

    /// Next free frame (page-aligned physical address), or `None` when memory is exhausted.
    pub fn alloc(&mut self) -> Option<u64> {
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

    /// `n` frames in a row (for kernel stacks), from memory never handed out
    /// before. The end of a range too short for them is given back frame by
    /// frame. When no range can hold them, nothing is taken.
    pub fn alloc_contiguous(&mut self, n: u64) -> Option<u64> {
        let size = n.checked_mul(PAGE)?;
        if !self.fits(size) {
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
                self.free(f);
            }
            self.cur += 1;
            if self.cur < self.count {
                self.next = self.ranges[self.cur].0;
            }
        }
        None
    }

    /// Whether `size` bytes in a row are left in one range.
    fn fits(&self, size: u64) -> bool {
        self.cur < self.count
            && (self.ranges[self.cur].1 - self.next >= size
                || self.ranges[self.cur + 1..self.count].iter().any(|&(s, e)| e - s >= size))
    }

    /// Gives back `n` frames from `alloc_contiguous`. When they were the
    /// last ones taken, the range gets them back whole for the next run;
    /// otherwise they go back one by one.
    pub fn free_contiguous(&mut self, at: u64, n: u64) {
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

    /// Gives a frame back; it is handed out again before any new one.
    pub fn free(&mut self, frame: u64) {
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

/// The "next" word stored in a free frame. In kiro, frames are identity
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
        assert_eq!(fa.alloc_contiguous(1), None);
        assert_eq!(fa.free_count(), 3);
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
