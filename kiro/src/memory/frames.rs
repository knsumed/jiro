//! Physical frame allocator built from the boot memory map.

use super::{align_down, align_up, MemRegion, PAGE, USABLE};

const MAX_RANGES: usize = 64;
/// Freed frames kept for reuse; beyond this, freed frames are lost.
const MAX_FREED: usize = 1024;

/// Hands out 4 KiB physical frames, lowest address first. Frames are never
/// returned in M1 (no `free` yet).
pub struct FrameAllocator {
    /// Free ranges `[start, end)`, page-aligned, sorted, non-overlapping.
    ranges: [(u64, u64); MAX_RANGES],
    count: usize,
    /// Index of the range being handed out and the next frame in it.
    cur: usize,
    next: u64,
    max_phys: u64,
    freed: [u64; MAX_FREED],
    freed_count: usize,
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
            freed: [0; MAX_FREED],
            freed_count: 0,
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
        if self.freed_count > 0 {
            self.freed_count -= 1;
            return Some(self.freed[self.freed_count]);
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

    /// Gives a frame back; it is handed out again before any new one.
    pub fn free(&mut self, frame: u64) {
        if self.freed_count < MAX_FREED {
            self.freed[self.freed_count] = frame;
            self.freed_count += 1;
        }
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

    /// End (exclusive) of the highest usable byte in the memory map.
    pub fn max_phys(&self) -> u64 {
        self.max_phys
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
        let mut got = Vec::new();
        while let Some(f) = fa.alloc() {
            got.push(f);
        }
        assert!(!got.contains(&(MIB + 4 * PAGE)));
        assert!(!got.contains(&(MIB + 5 * PAGE)));
        assert_eq!(got.len(), 8);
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
}
