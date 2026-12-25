//! 4-level x86_64 page tables with 4 KiB pages.

use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::frames::FrameAllocator;
use super::{PAGE, WINDOW};

pub const PRESENT: u64 = 1;
pub const WRITABLE: u64 = 2;
/// The page can be used by programs (ring 3).
pub const USER: u64 = 4;
/// Device memory: no caching (write-through and cache-disable).
pub const NO_CACHE: u64 = 0x18;
/// Screen memory: writes are gathered and sent in bursts (once
/// `arch::write_combining` has set the CPU up for it).
pub const WRITE_COMBINE: u64 = 0x08;
/// A 2 MiB page (in a page directory entry).
pub const HUGE: u64 = 0x80;
pub const HUGE_PAGE: u64 = 2 << 20;
/// The page's frame is not the program's own (shared memory): freeing
/// the program leaves it. One of the bits the CPU leaves to the system.
pub const BORROWED: u64 = 1 << 9;
/// Nothing in the page is run (NX): everything but code.
pub const NO_EXEC: u64 = 1 << 63;
/// Flags this CPU does not have: the bit would be a reserved one, and any
/// use of the page a fault.
static MISSING: AtomicU64 = AtomicU64::new(0);

/// This CPU has no NX: pages do without it.
pub fn without_nx() {
    MISSING.store(NO_EXEC, Relaxed);
}

fn known(flags: u64) -> u64 {
    flags & !MISSING.load(Relaxed)
}

/// The first PML4 entry of the kernel half; programs' memory is below.
pub const KERNEL_HALF: usize = 256;

const ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

/// Why the CPU stopped jinxed at a use of `addr`: a page fault's `error` bits,
/// in words.
pub fn why(error: u64, addr: u64) -> &'static str {
    let program = crate::linux::in_user(addr, 1);
    match error {
        e if e & 8 != 0 => "a page table is damaged",
        e if e & 1 == 0 => "no page there",
        e if e & 16 != 0 && program => "jinxed ran a program's page (SMEP)",
        e if e & 16 != 0 => "jinxed ran a page that is not its code (NX)",
        _ if program => "jinxed used a program's page it had not asked for (SMAP), or one to be read only",
        e if e & 2 != 0 => "jinxed wrote a page to be read only",
        _ => "a page jinxed has no right to",
    }
}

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

    /// The tables whose top level is at `root`.
    pub fn from_root(root: u64) -> PageTables {
        PageTables { root }
    }

    /// Frees a program's address space: every page and table in it, then
    /// the top level. In the first GiB, only `WINDOW` is the program's: the
    /// other page tables there are the kernel's and are kept.
    /// These tables must not be loaded.
    pub fn destroy_user(self, mem: &mut impl PhysMem, fa: &mut FrameAllocator) {
        for i4 in 0..KERNEL_HALF {
            let e4 = mem.table(self.root)[i4];
            if e4 & PRESENT == 0 {
                continue;
            }
            let pdpt = e4 & ADDR_MASK;
            for i3 in 0..512 {
                let e3 = mem.table(pdpt)[i3];
                if e3 & PRESENT == 0 {
                    continue;
                }
                let pd = e3 & ADDR_MASK;
                let own = if (i4, i3) == (0, 0) { index(WINDOW.start, 1)..index(WINDOW.end, 1) } else { 0..512 };
                for i2 in own {
                    let e2 = mem.table(pd)[i2];
                    if e2 & PRESENT == 0 {
                        continue;
                    }
                    let pt = e2 & ADDR_MASK;
                    for i1 in 0..512 {
                        let e1 = mem.table(pt)[i1];
                        if e1 & PRESENT != 0 && e1 & BORROWED == 0 {
                            fa.free(e1 & ADDR_MASK);
                        }
                    }
                    fa.free(pt);
                }
                fa.free(pd);
            }
            fa.free(pdpt);
        }
        fa.free(self.root);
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
                // Intermediate entries allow everything; the page entry decides.
                mem.table(table)[i] = next | PRESENT | WRITABLE | USER;
                next
            };
        }
        let pt = mem.table(table);
        let i = index(virt, 0);
        if pt[i] & PRESENT != 0 {
            return Err(MapError::AlreadyMapped);
        }
        pt[i] = phys | known(flags) | PRESENT;
        Ok(())
    }

    /// Maps the 2 MiB page at `virt` to `phys` for jinxed only (its tables
    /// carry no USER right).
    pub fn map_huge(&mut self, mem: &mut impl PhysMem, fa: &mut FrameAllocator, virt: u64, phys: u64, flags: u64) -> Result<(), MapError> {
        if virt % HUGE_PAGE != 0 || phys % HUGE_PAGE != 0 {
            return Err(MapError::Unaligned);
        }
        let mut table = self.root;
        for level in [3, 2] {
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
        let pd = mem.table(table);
        let i = index(virt, 1);
        if pd[i] & PRESENT != 0 {
            return Err(MapError::AlreadyMapped);
        }
        pd[i] = phys | known(flags) | HUGE | PRESENT;
        Ok(())
    }

    /// Removes the mapping of the page at `virt`; returns the frame it used,
    /// if the page owned it (not `BORROWED`). The caller flushes the TLB.
    pub fn unmap(&mut self, mem: &mut impl PhysMem, virt: u64) -> Option<u64> {
        self.unmap_entry(mem, virt).filter(|e| e & BORROWED == 0).map(|e| e & ADDR_MASK)
    }

    /// Removes the mapping of the page at `virt`; returns its entry.
    pub fn unmap_entry(&mut self, mem: &mut impl PhysMem, virt: u64) -> Option<u64> {
        let mut table = self.root;
        for level in (1..=3).rev() {
            let entry = mem.table(table)[index(virt, level)];
            if entry & PRESENT == 0 {
                return None;
            }
            table = entry & ADDR_MASK;
        }
        let pt = mem.table(table);
        let i = index(virt, 0);
        if pt[i] & PRESENT == 0 {
            return None;
        }
        let entry = pt[i];
        pt[i] = 0;
        Some(entry)
    }

    /// The first mapped page in `[from, end)`, skipping whole missing
    /// tables (512 GiB, 1 GiB, 2 MiB at a time), so a huge empty range
    /// costs little.
    pub fn next_mapped(&self, mem: &mut impl PhysMem, from: u64, end: u64) -> Option<u64> {
        let mut at = from & !(PAGE - 1);
        'outer: while at < end {
            let mut table = self.root;
            for level in (0..=3).rev() {
                let entry = mem.table(table)[index(at, level)];
                if entry & PRESENT == 0 {
                    // Skip what this missing entry would have covered.
                    let span = PAGE << (9 * level);
                    at = (at & !(span - 1)).checked_add(span)?;
                    continue 'outer;
                }
                table = entry & ADDR_MASK;
            }
            return Some(at);
        }
        None
    }

    /// Frees the tables leading to `virt` that hold nothing any more (the
    /// page table, then the directory, then the PDPT); never the top level
    /// (nor the first directory: it holds jinxed's memory too). Returns how
    /// many frames came back.
    pub fn prune(&mut self, mem: &mut impl PhysMem, fa: &mut FrameAllocator, virt: u64) -> u64 {
        // The chain of tables: PML4, PDPT, PD, PT.
        let mut chain = [self.root; 4];
        for level in (1..=3).rev() {
            let n = 3 - level as usize;
            let entry = mem.table(chain[n])[index(virt, level)];
            if entry & PRESENT == 0 {
                return 0;
            }
            chain[n + 1] = entry & ADDR_MASK;
        }
        let mut freed = 0;
        // chain[3] is the PT (entry in PD), chain[2] the PD, chain[1] the PDPT.
        for n in (1..=3).rev() {
            if mem.table(chain[n]).iter().any(|e| *e & PRESENT != 0) {
                break;
            }
            let level = 3 - (n as u32 - 1);
            mem.table(chain[n - 1])[index(virt, level)] = 0;
            fa.free(chain[n]);
            freed += 1;
        }
        freed
    }

    /// Changes the flags of the mapped page at `virt` (PRESENT is kept);
    /// false if it is not mapped. The caller flushes the TLB.
    pub fn set_flags(&mut self, mem: &mut impl PhysMem, virt: u64, flags: u64) -> bool {
        let mut table = self.root;
        for level in (1..=3).rev() {
            let entry = mem.table(table)[index(virt, level)];
            if entry & PRESENT == 0 {
                return false;
            }
            table = entry & ADDR_MASK;
        }
        let pt = mem.table(table);
        let i = index(virt, 0);
        if pt[i] & PRESENT == 0 {
            return false;
        }
        pt[i] = (pt[i] & (ADDR_MASK | BORROWED)) | known(flags) | PRESENT;
        true
    }

    /// Maps the program's own page at `virt` in `to` too, with rights
    /// `flags`: both hold the frame, read-only until `own_page`. False if
    /// the frame can't be shared (nothing changed). The caller flushes the TLB.
    pub fn share_page(&mut self, to: &mut PageTables, mem: &mut impl PhysMem, fa: &mut FrameAllocator, virt: u64, flags: u64) -> Result<bool, MapError> {
        let Some(frame) = self.translate(mem, virt).map(|f| f & ADDR_MASK) else { return Ok(false) };
        if !fa.share(frame) {
            return Ok(false);
        }
        if let Err(e) = to.map(mem, fa, virt, frame, flags & !WRITABLE) {
            fa.free(frame); // only its count
            return Err(e);
        }
        self.set_flags(mem, virt, flags & !WRITABLE);
        Ok(true)
    }

    /// The program's own page at `virt`, made read-only by `share_page`, gets
    /// rights `flags`: first with a frame of its own (`copy(old, new)` fills
    /// it) if another program still holds this one. The caller drops the
    /// page's translation.
    pub fn own_page(&mut self, mem: &mut impl PhysMem, fa: &mut FrameAllocator, virt: u64, flags: u64, copy: impl FnOnce(u64, u64)) -> Result<(), MapError> {
        let Some(old) = self.translate(mem, virt).map(|f| f & ADDR_MASK) else { return Ok(()) };
        if fa.is_shared(old) {
            let new = fa.alloc_user().ok_or(MapError::OutOfFrames)?;
            copy(old, new);
            self.unmap_entry(mem, virt);
            self.map(mem, fa, virt, new, flags)?; // its tables are there
            fa.free(old);
        } else {
            self.set_flags(mem, virt, flags);
        }
        Ok(())
    }

    /// Flags of the entries leading to `virt` (PML4, PDPT, PD) and of the page.
    pub fn entry_flags(&self, mem: &mut impl PhysMem, virt: u64) -> [u64; 4] {
        let mut flags = [0; 4];
        let mut table = self.root;
        for (n, level) in (0..=3).rev().enumerate() {
            let entry = mem.table(table)[index(virt, level)];
            flags[n] = entry & !ADDR_MASK;
            if entry & PRESENT == 0 {
                break;
            }
            table = entry & ADDR_MASK;
        }
        flags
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
pub(crate) mod tests {
    use super::super::{MemRegion, USABLE};
    use super::*;
    use std::collections::HashMap;

    pub struct FakeMem(HashMap<u64, Box<[u64; 512]>>);

    impl PhysMem for FakeMem {
        fn table(&mut self, frame: u64) -> &mut [u64; 512] {
            // Frames start with garbage, as real memory does.
            self.0.entry(frame).or_insert_with(|| Box::new([0xDEAD_BEEF; 512]))
        }
    }

    pub fn setup(frames: u64) -> (FakeMem, FrameAllocator, PageTables) {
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

    #[test]
    fn unmap_returns_frame() {
        let (mut mem, mut fa, mut pt) = setup(16);
        pt.map(&mut mem, &mut fa, 0x4000_0000, 0x9000, WRITABLE | USER).unwrap();
        assert_eq!(pt.unmap(&mut mem, 0x4000_0000), Some(0x9000));
        assert_eq!(pt.translate(&mut mem, 0x4000_0000), None);
        assert_eq!(pt.unmap(&mut mem, 0x4000_0000), None);
        assert_eq!(pt.unmap(&mut mem, 0x7000_0000_0000), None);
        // the page can be mapped again
        pt.map(&mut mem, &mut fa, 0x4000_0000, 0xA000, WRITABLE | USER).unwrap();
        assert_eq!(pt.translate(&mut mem, 0x4000_0000), Some(0xA000));
    }

    #[test]
    fn user_flag_on_intermediates() {
        let (mut mem, mut fa, mut pt) = setup(16);
        pt.map(&mut mem, &mut fa, 0x1000, 0x1000, WRITABLE).unwrap();
        pt.map(&mut mem, &mut fa, 0x4000_0000, 0x9000, WRITABLE | USER).unwrap();
        // Intermediate entries allow user access; the leaf decides.
        let k = pt.entry_flags(&mut mem, 0x1000);
        assert!(k[..3].iter().all(|f| f & USER != 0));
        assert_eq!(k[3] & USER, 0);
        let u = pt.entry_flags(&mut mem, 0x4000_0000);
        assert!(u.iter().all(|f| f & USER != 0));
    }

    #[test]
    fn set_flags_changes_only_mapped_pages() {
        let (mut mem, mut fa, mut t) = setup(64);
        let f = fa.alloc().unwrap();
        t.map(&mut mem, &mut fa, 0x4000_0000, f, USER | WRITABLE).unwrap();
        assert!(t.set_flags(&mut mem, 0x4000_0000, USER));
        assert_eq!(t.entry_flags(&mut mem, 0x4000_0000)[3], USER | PRESENT);
        assert_eq!(t.translate(&mut mem, 0x4000_0000), Some(f));
        assert!(!t.set_flags(&mut mem, 0x4000_1000, USER));
        assert!(!t.set_flags(&mut mem, 0x80_0000_0000, USER));
    }

    #[test]
    fn next_mapped_skips_missing_tables() {
        let (mut mem, mut fa, mut t) = setup(64);
        for v in [0x10_0000_0000u64, 0x10_0020_0000, 0x7F_FFFF_E000] {
            let f = fa.alloc().unwrap();
            t.map(&mut mem, &mut fa, v, f, USER).unwrap();
        }
        assert_eq!(t.next_mapped(&mut mem, 0x4000_0000, 0x80_0000_0000), Some(0x10_0000_0000));
        assert_eq!(t.next_mapped(&mut mem, 0x10_0000_1000, 0x80_0000_0000), Some(0x10_0020_0000));
        assert_eq!(t.next_mapped(&mut mem, 0x10_0020_1000, 0x80_0000_0000), Some(0x7F_FFFF_E000));
        assert_eq!(t.next_mapped(&mut mem, 0x10_0020_1000, 0x7F_FFFF_E000), None);
        assert_eq!(t.next_mapped(&mut mem, 0x7F_FFFF_F000, 1 << 47), None);
    }

    #[test]
    fn prune_frees_empty_tables_only() {
        let (mut mem, mut fa, mut t) = setup(64);
        let before = fa.free_count();
        let (a, b) = (0x10_0000_0000u64, 0x10_0000_1000u64);
        for v in [a, b] {
            let f = fa.alloc().unwrap();
            t.map(&mut mem, &mut fa, v, f, USER).unwrap();
        }
        // Two pages, a PDPT, a PD and a PT.
        assert_eq!(before - fa.free_count(), 5);
        fa.free(t.unmap(&mut mem, a).unwrap());
        assert_eq!(t.prune(&mut mem, &mut fa, a), 0, "b still uses the tables");
        fa.free(t.unmap(&mut mem, b).unwrap());
        assert_eq!(t.prune(&mut mem, &mut fa, b), 3);
        assert_eq!(fa.free_count(), before);
        assert_eq!(t.next_mapped(&mut mem, 0, u64::MAX >> 16), None);
        // Mapping again works.
        let f = fa.alloc().unwrap();
        t.map(&mut mem, &mut fa, a, f, USER).unwrap();
        assert_eq!(t.translate(&mut mem, a), Some(f));
    }

    #[test]
    fn prune_keeps_the_kernel_directory() {
        let (mut mem, mut fa, mut t) = setup(64);
        t.map(&mut mem, &mut fa, 0x20_0000, 0x20_0000, WRITABLE).unwrap();
        let f = fa.alloc().unwrap();
        t.map(&mut mem, &mut fa, WINDOW.start, f, WRITABLE).unwrap();
        fa.free(t.unmap(&mut mem, WINDOW.start).unwrap());
        // The PT goes; the PD under PML4[0]/PDPT[0] stays.
        assert_eq!(t.prune(&mut mem, &mut fa, WINDOW.start), 1);
        assert_eq!(t.translate(&mut mem, 0x20_0000), Some(0x20_0000));
    }

    #[test]
    fn borrowed_pages_stay_with_their_owner() {
        let (mut mem, mut fa, mut t) = setup(64);
        let own = fa.alloc().unwrap();
        let lent = fa.alloc().unwrap();
        t.map(&mut mem, &mut fa, 0x4000_0000, own, WRITABLE | USER).unwrap();
        t.map(&mut mem, &mut fa, 0x4000_1000, lent, WRITABLE | USER | BORROWED).unwrap();
        // Changing the rights keeps the mark.
        assert!(t.set_flags(&mut mem, 0x4000_1000, USER));
        assert_eq!(t.entry_flags(&mut mem, 0x4000_1000)[3] & BORROWED, BORROWED);
        assert_eq!(t.unmap(&mut mem, 0x4000_1000), None, "not the program's to free");
        t.map(&mut mem, &mut fa, 0x4000_1000, lent, USER | BORROWED).unwrap();
        let before = fa.free_count();
        t.destroy_user(&mut mem, &mut fa);
        // Root, PDPT, PD, PT and the owned page; the lent one stays out.
        assert_eq!(fa.free_count(), before + 5);
    }

    /// Three generations of a fork share a page until each writes it; every
    /// frame comes back once, whoever ends first.
    #[test]
    fn a_shared_page_is_copied_when_written() {
        const AT: u64 = 0x4000_0000;
        const RW: u64 = WRITABLE | USER;
        for order in [[0, 1, 2], [2, 1, 0], [1, 0, 2]] {
            for writers in 0..8 {
                let (mut mem, mut fa, parent) = setup(64);
                fa.set_shares(vec![0; 0x200].leak());
                let mut all = vec![parent];
                for _ in 0..2 {
                    all.push(PageTables::new(&mut mem, &mut fa).unwrap());
                }
                let frame = fa.alloc_user().unwrap();
                mem.table(frame)[0] = 7;
                all[0].map(&mut mem, &mut fa, AT, frame, RW).unwrap();
                for n in 0..2 {
                    let (from, to) = all.split_at_mut(n + 1);
                    assert_eq!(from[n].share_page(&mut to[0], &mut mem, &mut fa, AT, RW), Ok(true));
                }
                for t in &all {
                    assert_eq!(t.translate(&mut mem, AT), Some(frame));
                    assert_eq!(t.entry_flags(&mut mem, AT)[3] & RW, USER, "nobody may write it");
                }
                for w in (0..3).filter(|w| writers >> w & 1 != 0) {
                    let mut copied = None;
                    all[w].own_page(&mut mem, &mut fa, AT, RW, |old, new| copied = Some((old, new))).unwrap();
                    if let Some((old, new)) = copied {
                        let page = *mem.table(old);
                        *mem.table(new) = page;
                    }
                    assert_eq!(all[w].entry_flags(&mut mem, AT)[3] & RW, RW);
                    let mine = all[w].translate(&mut mem, AT).unwrap();
                    assert_eq!(mem.table(mine)[0], 7);
                    mem.table(mine)[0] = 100 + w as u64;
                }
                for (n, t) in all.iter().enumerate() {
                    let at = t.translate(&mut mem, AT).unwrap();
                    let wrote = writers >> n & 1 != 0;
                    assert_eq!(mem.table(at)[0], if wrote { 100 + n as u64 } else { 7 });
                }
                for n in order {
                    let root = all[n].root();
                    PageTables::from_root(root).destroy_user(&mut mem, &mut fa);
                }
                assert_eq!(fa.free_count(), 64);
                let mut out: Vec<u64> = core::iter::from_fn(|| fa.alloc()).collect();
                out.sort();
                out.dedup();
                assert_eq!(out.len(), 64, "each frame came back once");
            }
        }
    }

    #[test]
    fn sharing_that_fails_changes_nothing() {
        let (mut mem, mut fa, mut from) = setup(6);
        let mut to = PageTables::new(&mut mem, &mut fa).unwrap();
        let frame = fa.alloc().unwrap();
        // Root, PDPT, PD and PT of `from`, the root of `to`, the page: full.
        assert_eq!(from.map(&mut mem, &mut fa, 0x4000_0000, frame, USER | WRITABLE), Ok(()));
        assert_eq!(from.share_page(&mut to, &mut mem, &mut fa, 0x4000_0000, USER | WRITABLE), Ok(false), "no counts");
        fa.set_shares(vec![0; 0x200].leak());
        assert_eq!(from.share_page(&mut to, &mut mem, &mut fa, 0x4000_0000, USER | WRITABLE), Err(MapError::OutOfFrames));
        assert!(!fa.is_shared(frame));
        assert_eq!(from.entry_flags(&mut mem, 0x4000_0000)[3] & WRITABLE, WRITABLE);
    }

    #[test]
    fn huge_pages_for_jinxed_only_and_kept() {
        let (mut mem, mut fa, mut t) = setup(64);
        let virt = 0xFFFF_8000_4000_0000u64;
        assert_eq!(t.map_huge(&mut mem, &mut fa, virt + PAGE, 0, WRITABLE), Err(MapError::Unaligned));
        t.map_huge(&mut mem, &mut fa, virt, 0x4000_0000, WRITABLE).unwrap();
        t.map_huge(&mut mem, &mut fa, virt + HUGE_PAGE, 0x4020_0000, WRITABLE).unwrap();
        assert_eq!(t.map_huge(&mut mem, &mut fa, virt, 0, WRITABLE), Err(MapError::AlreadyMapped));
        let e4 = mem.table(t.root())[KERNEL_HALF];
        assert_eq!(e4 & USER, 0, "programs can't reach it");
        let pd = mem.table(e4 & ADDR_MASK)[1] & ADDR_MASK;
        assert_eq!(mem.table(pd)[1], 0x4020_0000 | WRITABLE | HUGE | PRESENT);
        let before = fa.free_count();
        let root = t.root();
        PageTables::from_root(root).destroy_user(&mut mem, &mut fa);
        assert_eq!(fa.free_count(), before + 1, "only the root: the kernel half is shared");
    }

    #[test]
    fn destroy_user_frees_all_but_the_kernel_part() {
        let (mut mem, mut fa, mut kernel) = setup(64);
        kernel.map(&mut mem, &mut fa, 0x20_0000, 0x20_0000, WRITABLE).unwrap();
        let kpdpt = mem.table(kernel.root())[0] & ADDR_MASK;
        let shared = mem.table(kpdpt)[0];
        let before = fa.free_count();

        // A program: its own tables down to the first directory, which holds
        // the kernel's page tables.
        let [root, pdpt, pd] = [0; 3].map(|_| fa.alloc().unwrap());
        *mem.table(root) = [0; 512];
        *mem.table(pdpt) = [0; 512];
        mem.table(root)[0] = pdpt | PRESENT | WRITABLE | USER;
        mem.table(pdpt)[0] = pd | PRESENT | WRITABLE | USER;
        let entries = *mem.table(shared & ADDR_MASK);
        *mem.table(pd) = entries;
        let mut user = PageTables::from_root(root);
        for k in 0..3 {
            let f = fa.alloc().unwrap();
            user.map(&mut mem, &mut fa, 0x4000_0000 + k * PAGE, f, USER | WRITABLE).unwrap();
        }
        let f = fa.alloc().unwrap();
        user.map(&mut mem, &mut fa, 0x4200_0000, f, USER | WRITABLE).unwrap();
        for at in [WINDOW.start, WINDOW.end - PAGE] {
            let f = fa.alloc().unwrap();
            user.map(&mut mem, &mut fa, at, f, USER | WRITABLE).unwrap();
            assert_eq!(kernel.translate(&mut mem, at), None, "its own");
        }
        assert_eq!(user.translate(&mut mem, 0x20_0000), Some(0x20_0000), "kernel pages are seen");
        assert!(fa.free_count() < before);

        user.destroy_user(&mut mem, &mut fa);
        assert_eq!(fa.free_count(), before, "every frame of the program came back");
        assert_eq!(kernel.translate(&mut mem, 0x20_0000), Some(0x20_0000), "the kernel's tables are untouched");
    }
}
