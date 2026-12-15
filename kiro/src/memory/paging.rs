//! 4-level x86_64 page tables with 4 KiB pages.

use super::frames::FrameAllocator;
use super::PAGE;

pub const PRESENT: u64 = 1;
pub const WRITABLE: u64 = 2;

const ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

/// Access to physical memory as page tables. On bare metal this is the identity
/// map; in host tests it is a fake.
pub trait PhysMem {
    fn table(&mut self, frame: u64) -> &mut [u64; 512];
}

#[derive(Debug, PartialEq, Eq)]
pub enum MapError {
    OutOfFrames,
    AlreadyMapped,
    Unaligned,
}

pub struct PageTables {
    root: u64,
}

fn index(virt: u64, level: u32) -> usize {
    ((virt >> (12 + 9 * level)) & 0x1FF) as usize
}

impl PageTables {
    /// Allocates an empty top-level table.
    pub fn new(mem: &mut impl PhysMem, fa: &mut FrameAllocator) -> Option<PageTables> {
        let root = fa.alloc()?;
        *mem.table(root) = [0; 512];
        Some(PageTables { root })
    }

    /// Maps the 4 KiB page at `virt` to the frame at `phys` with `flags`
    /// (PRESENT is always added).
    pub fn map(
        &mut self,
        mem: &mut impl PhysMem,
        fa: &mut FrameAllocator,
        virt: u64,
        phys: u64,
        flags: u64,
    ) -> Result<(), MapError> {
        if virt % PAGE != 0 || phys % PAGE != 0 {
            return Err(MapError::Unaligned);
        }
        let mut table = self.root;
        // Walk levels 3 (PML4), 2 (PDPT), 1 (PD), creating missing tables.
        for level in (1..=3).rev() {
            let i = index(virt, level);
            let entry = mem.table(table)[i];
            table = if entry & PRESENT != 0 {
                entry & ADDR_MASK
            } else {
                let next = fa.alloc().ok_or(MapError::OutOfFrames)?;
                *mem.table(next) = [0; 512];
                mem.table(table)[i] = next | PRESENT | WRITABLE;
                next
            };
        }
        let pt = mem.table(table);
        let i = index(virt, 0);
        if pt[i] & PRESENT != 0 {
            return Err(MapError::AlreadyMapped);
        }
        pt[i] = phys | flags | PRESENT;
        Ok(())
    }

    /// Physical address for `virt`, or `None` when it is not mapped.
    pub fn translate(&self, mem: &mut impl PhysMem, virt: u64) -> Option<u64> {
        let mut table = self.root;
        for level in (0..=3).rev() {
            let entry = mem.table(table)[index(virt, level)];
            if entry & PRESENT == 0 {
                return None;
            }
            table = entry & ADDR_MASK;
        }
        Some(table | (virt & (PAGE - 1)))
    }

    /// Physical address of the top-level table (the value for CR3).
    pub fn root(&self) -> u64 {
        self.root
    }
}

#[cfg(test)]
mod tests {
    use super::super::{MemRegion, USABLE};
    use super::*;
    use std::collections::HashMap;

    struct FakeMem(HashMap<u64, Box<[u64; 512]>>);

    impl PhysMem for FakeMem {
        fn table(&mut self, frame: u64) -> &mut [u64; 512] {
            // Frames start with garbage, as real memory does.
            self.0.entry(frame).or_insert_with(|| Box::new([0xDEAD_BEEF; 512]))
        }
    }

    fn setup(frames: u64) -> (FakeMem, FrameAllocator, PageTables) {
        let mut mem = FakeMem(HashMap::new());
        let regions = [MemRegion { base: 0x100000, len: frames * PAGE, kind: USABLE, attrs: 0 }];
        let mut fa = FrameAllocator::new(&regions, 0, u64::MAX);
        let pt = PageTables::new(&mut mem, &mut fa).unwrap();
        (mem, fa, pt)
    }

    #[test]
    fn map_then_translate() {
        let (mut mem, mut fa, mut pt) = setup(16);
        pt.map(&mut mem, &mut fa, 0x40_0000, 0x7000, WRITABLE).unwrap();
        assert_eq!(pt.translate(&mut mem, 0x40_0000), Some(0x7000));
    }

    #[test]
    fn unmapped_is_none() {
        let (mut mem, mut fa, mut pt) = setup(16);
        assert_eq!(pt.translate(&mut mem, 0), None);
        pt.map(&mut mem, &mut fa, 0x1000, 0x1000, WRITABLE).unwrap();
        assert_eq!(pt.translate(&mut mem, 0), None);
        assert_eq!(pt.translate(&mut mem, 0x2000), None);
        assert_eq!(pt.translate(&mut mem, 0x1_0000_0000), None);
    }

    #[test]
    fn double_map_rejected() {
        let (mut mem, mut fa, mut pt) = setup(16);
        pt.map(&mut mem, &mut fa, 0x1000, 0x1000, 0).unwrap();
        assert_eq!(pt.map(&mut mem, &mut fa, 0x1000, 0x2000, 0), Err(MapError::AlreadyMapped));
        assert_eq!(pt.translate(&mut mem, 0x1000), Some(0x1000));
    }

    #[test]
    fn unaligned_rejected() {
        let (mut mem, mut fa, mut pt) = setup(16);
        assert_eq!(pt.map(&mut mem, &mut fa, 0x1001, 0x1000, 0), Err(MapError::Unaligned));
        assert_eq!(pt.map(&mut mem, &mut fa, 0x1000, 0x1001, 0), Err(MapError::Unaligned));
    }

    #[test]
    fn offset_within_page_preserved() {
        let (mut mem, mut fa, mut pt) = setup(16);
        pt.map(&mut mem, &mut fa, 0x5000, 0x9000, 0).unwrap();
        assert_eq!(pt.translate(&mut mem, 0x5ABC), Some(0x9ABC));
    }

    #[test]
    fn out_of_frames_reported() {
        // root uses the only frame; the first map needs three more tables.
        let (mut mem, mut fa, mut pt) = setup(1);
        assert_eq!(pt.map(&mut mem, &mut fa, 0x1000, 0x1000, 0), Err(MapError::OutOfFrames));
    }
}
