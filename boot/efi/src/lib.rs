//! The parts of arcane-boot for UEFI that are plain computation, tested on
//! the host: the memory map jinxed gets, the check that the memory jinxed
//! lives in is free, the choice of screen mode, and kumi, the boot menu.
#![cfg_attr(not(test), no_std)]

pub mod kumi;

/// jinxed's boot info: magic, count, then up to `MAX_REGIONS` regions.
pub const BOOT_INFO: u64 = 0x5000;
pub const BOOT_MAGIC: u32 = 0x4A49_524F; // "ARCANE"
pub const MAX_REGIONS: usize = 64;
/// jinxed, loaded and entered here (as by the BIOS stage 2; jinxed/linker.ld).
pub const JINXED: u64 = 0x400_0000;
/// The largest JINXED.BIN.
pub const JINXED_MAX: u64 = 16 << 20;
/// The most zeroed data jinxed has past what is in JINXED.BIN.
pub const JINXED_BSS_MAX: u64 = 8 << 20;
/// Page tables jinxed starts with: PML4, PDPT, PD.
pub const TABLES: u64 = 0x80000;
/// jinxed's first stack: down from here.
pub const STACK_TOP: u64 = 0x80000;
/// The code that switches to jinxed's page tables, and its GDT.
pub const TRAMPOLINE: u64 = 0x8000;
pub const GDT: u64 = 0x8F00;
/// What jinxed needs in low memory: [LOW_START, LOW_END).
pub const LOW_START: u64 = 0x1000;
pub const LOW_END: u64 = TABLES + 0x3000;
/// jinxed maps only the memory below this (jinxed/src/mmio.rs).
pub const MAP_LIMIT: u64 = 0x3B00_0000;
/// Pages the loader keeps for jinxed (the jfs image): reserved for jinxed.
pub const ARCANE_MEMORY: u32 = 0x8000_0001;

/// Kinds of region, as in the BIOS (E820) map jinxed reads.
pub const USABLE: u32 = 1;
pub const RESERVED: u32 = 2;
pub const ACPI: u32 = 3;
pub const NVS: u32 = 4;
/// The jfs image (jinxed/src/memory/mod.rs: IMAGE).
pub const IMAGE: u32 = 0x4A;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Region {
    pub base: u64,
    pub len: u64,
    pub kind: u32,
    pub attrs: u32,
}

/// A UEFI memory descriptor, the fields that matter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Descriptor {
    pub kind: u32,
    pub start: u64,
    pub pages: u64,
}

/// What a UEFI memory type becomes once the firmware is gone: loader and
/// boot services memory and free memory are jinxed's.
pub fn kind_of(uefi: u32) -> u32 {
    match uefi {
        1..=4 | 7 => USABLE,
        9 => ACPI,
        10 => NVS,
        ARCANE_MEMORY => IMAGE,
        _ => RESERVED,
    }
}

/// The map for jinxed: neighbours of one kind merged. If more than
/// `MAX_REGIONS` remain, only the boot image and the usable memory are
/// kept (jinxed uses nothing else), the image first, then as much usable
/// memory as fits.
pub fn regions(map: &[Descriptor], out: &mut [Region; MAX_REGIONS]) -> usize {
    let (n, overflow) = merge(map, out, 0, |_| true);
    if !overflow {
        return n;
    }
    let (n, _) = merge(map, out, 0, |k| k == IMAGE);
    merge(map, out, n, |k| k == USABLE).0
}

/// Appends the regions whose kind `keep` accepts to `out` from `n` on,
/// merged. Returns the new count and whether some did not fit.
fn merge(map: &[Descriptor], out: &mut [Region; MAX_REGIONS], mut n: usize, keep: impl Fn(u32) -> bool) -> (usize, bool) {
    let mut last: Option<Region> = None;
    for d in map {
        let kind = kind_of(d.kind);
        if !keep(kind) {
            continue;
        }
        let r = Region { base: d.start, len: d.pages * 4096, kind, attrs: 1 };
        match last {
            Some(ref mut l) if l.kind == r.kind && l.base + l.len == r.base => l.len += r.len,
            Some(l) => {
                if n == MAX_REGIONS {
                    return (n, true);
                }
                out[n] = l;
                n += 1;
                last = Some(r);
            }
            None => last = Some(r),
        }
    }
    if let Some(l) = last {
        if n == MAX_REGIONS {
            return (n, true);
        }
        out[n] = l;
        n += 1;
    }
    (n, false)
}

/// Where the memory of a jinxed of `len` bytes (at most `JINXED_MAX`) ends.
pub fn jinxed_end(len: u64) -> u64 {
    JINXED + len.next_multiple_of(4096) + JINXED_BSS_MAX
}

/// Whether `jinxed`, a JINXED.BIN, starts with the header of jinxed/linker.ld
/// and was made to run at `JINXED`: an installed disk may have another.
pub fn jinxed_head(jinxed: &[u8]) -> bool {
    jinxed.get(2..8) == Some(b"JINXED") && jinxed.get(8..16) == Some(&JINXED.to_le_bytes())
}

/// True if [LOW_START, LOW_END) and [JINXED, `end`) are all memory jinxed may
/// use, and none of it is in `taken` (start, length): the loader's own
/// code, stack and buffers.
pub fn jinxed_memory_free(map: &[Descriptor], taken: &[(u64, u64)], end: u64) -> bool {
    free(map, taken, LOW_START, LOW_END) && free(map, taken, JINXED, end)
}

fn free(map: &[Descriptor], taken: &[(u64, u64)], start: u64, end: u64) -> bool {
    let mut at = start;
    while at < end {
        let Some(d) = map.iter().find(|d| d.start <= at && at < d.start + d.pages * 4096) else {
            return false;
        };
        if kind_of(d.kind) != USABLE {
            return false;
        }
        at = d.start + d.pages * 4096;
    }
    !taken.iter().any(|&(s, len)| s < end && start < s.saturating_add(len))
}

/// A screen mode: width, height, pixel format (0 red first, 1 blue first,
/// others unusable).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    pub w: u32,
    pub h: u32,
    pub format: u32,
}

const fn usable(m: &Mode) -> bool {
    m.w >= 800 && m.h >= 600 && m.format <= 1
}

/// The mode to use: the one the firmware chose (usually the screen's own
/// size) if jinxed can draw on it, else the largest usable one up to
/// 3840x2400, else the largest usable one.
pub fn pick_mode(modes: &[Mode], current: usize) -> Option<usize> {
    if modes.get(current).is_some_and(usable) {
        return Some(current);
    }
    let area = |i: &usize| modes[*i].w as u64 * modes[*i].h as u64;
    let fits = |i: &usize| modes[*i].w <= 3840 && modes[*i].h <= 2400;
    let ok = || (0..modes.len()).filter(|&i| usable(&modes[i]));
    ok().filter(fits).max_by_key(area).or_else(|| ok().min_by_key(area))
}

/// jinxed's first page tables, for `TABLES`: the first 1 GiB identity-mapped
/// with 2 MiB pages, as the BIOS stage 2 makes them. 3 pages of u64.
pub fn page_tables(t: &mut [u64; 3 * 512]) {
    t.fill(0);
    t[0] = (TABLES + 0x1000) | 3;
    t[512] = (TABLES + 0x2000) | 3;
    for i in 0..512 {
        t[1024 + i] = (i as u64) << 21 | 0x83;
    }
}

/// The GDT jinxed starts with: null, 64-bit code (0x08), data (0x10).
pub const GDT_ENTRIES: [u64; 3] = [0, 0x00AF_9A00_0000_FFFF, 0x00CF_9200_0000_FFFF];

#[cfg(test)]
mod tests;
