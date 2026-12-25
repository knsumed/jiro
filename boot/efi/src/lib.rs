//! The parts of arcane-boot for UEFI that are plain computation, tested on
//! the host: the memory map jinxed gets, the check that the memory jinxed
//! lives in is free, the choice of screen mode, and kumi, the boot menu.
#![cfg_attr(not(test), no_std)]

pub mod kumi;

/// jinxed's boot info: magic, count, then up to `MAX_REGIONS` regions.
pub const BOOT_MAGIC: u32 = 0x4A49_524F; // "ARCANE"
pub const MAX_REGIONS: usize = 64;
/// jinxed, loaded and entered here (as by the BIOS stage 2; jinxed/linker.ld).
pub const JINXED: u64 = 0x400_0000;
/// The largest JINXED.BIN.
pub const JINXED_MAX: u64 = 16 << 20;
/// The most zeroed data jinxed has past what is in JINXED.BIN.
pub const JINXED_BSS_MAX: u64 = 8 << 20;
/// Below this goes what jinxed reads at its start, wherever the firmware has
/// room: the boot info, then its first page tables (PML4, PDPT, PD). Many PCs
/// keep single pages of the memory below 1 MiB for themselves, so no place
/// there is right for all. (jinxed keeps from here to itself for programs,
/// `WINDOW` in jinxed/src/memory/mod.rs, and never uses what is lower.)
pub const LOW_LIMIT: u64 = 0x40_0000;
pub const LOW_PAGES: usize = 4;
/// jinxed maps only the memory below this (jinxed/src/mmio.rs).
pub const MAP_LIMIT: u64 = 0x3B00_0000;
/// Pages the loader keeps for jinxed (the jfs image): reserved for jinxed.
pub const ARCANE_MEMORY: u32 = 0x8000_0001;
/// And those at `LOW_LIMIT`: nobody else's as long as jinxed runs.
pub const ARCANE_LOW: u32 = 0x8000_0002;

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
/// kept (jinxed uses nothing else), the image first, then the largest pieces of
/// usable memory: most of it is often one piece at the end.
pub fn regions(map: &[Descriptor], out: &mut [Region; MAX_REGIONS]) -> usize {
    let (n, overflow) = merge(map, out, 0, |_| true);
    if !overflow {
        return n;
    }
    let (images, _) = merge(map, out, 0, |k| k == IMAGE);
    let mut n = images;
    each(map, |k| k == USABLE, |r| {
        if n < MAX_REGIONS {
            out[n] = r;
            n += 1;
        } else if let Some(least) = out[images..].iter_mut().min_by_key(|r| r.len).filter(|l| l.len < r.len) {
            *least = r;
        }
        true
    });
    n
}

/// Appends the regions whose kind `keep` accepts to `out` from `n` on,
/// merged. Returns the new count and whether some did not fit.
fn merge(map: &[Descriptor], out: &mut [Region; MAX_REGIONS], mut n: usize, keep: impl Fn(u32) -> bool) -> (usize, bool) {
    let all = each(map, keep, |r| {
        let room = n < MAX_REGIONS;
        if room {
            out[n] = r;
            n += 1;
        }
        room
    });
    (n, !all)
}

/// `f` with each region whose kind `keep` accepts, merged, until it says no.
/// Whether it never did.
fn each(map: &[Descriptor], keep: impl Fn(u32) -> bool, mut f: impl FnMut(Region) -> bool) -> bool {
    let mut last: Option<Region> = None;
    for d in map {
        let kind = kind_of(d.kind);
        if !keep(kind) {
            continue;
        }
        let r = Region { base: d.start, len: d.pages.saturating_mul(4096), kind, attrs: 1 };
        match last {
            Some(ref mut l) if l.kind == r.kind && l.base.saturating_add(l.len) == r.base => l.len += r.len,
            Some(l) => {
                if !f(l) {
                    return false;
                }
                last = Some(r);
            }
            None => last = Some(r),
        }
    }
    last.is_none_or(f)
}

/// Where the memory of a jinxed of `len` bytes (at most `JINXED_MAX`) ends.
pub fn jinxed_end(len: u64) -> u64 {
    JINXED + len.next_multiple_of(4096) + JINXED_BSS_MAX
}

/// Whether `jinxed`, a JINXED.BIN, starts with the header of jinxed/linker.ld,
/// was made to run at `JINXED`, and has a stack of its own: an installed disk
/// may have another.
pub fn jinxed_head(jinxed: &[u8]) -> bool {
    jinxed.get(2..8) == Some(b"JINXED") && jinxed.get(8..16) == Some(&JINXED.to_le_bytes()) && jinxed.get(16..24) == Some(b"OWNSTACK")
}

/// True if [JINXED, `end`) is all memory jinxed may use, and none of it is in
/// `taken` (start, length): the loader's own code, stack and buffers.
pub fn jinxed_memory_free(map: &[Descriptor], taken: &[(u64, u64)], end: u64) -> bool {
    free(map, taken, JINXED, end)
}

/// The usable memory in all, in bytes.
pub fn usable_memory(map: &[Descriptor]) -> u64 {
    map.iter().filter(|d| kind_of(d.kind) == USABLE).fold(0u64, |s, d| s.saturating_add(d.pages.saturating_mul(4096)))
}

fn free(map: &[Descriptor], taken: &[(u64, u64)], start: u64, end: u64) -> bool {
    let mut at = start;
    while at < end {
        let Some(d) = map.iter().find(|d| d.start <= at && at < d.start.saturating_add(d.pages.saturating_mul(4096))) else {
            return false;
        };
        if kind_of(d.kind) != USABLE {
            return false;
        }
        at = d.start.saturating_add(d.pages.saturating_mul(4096));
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

impl Mode {
    pub const NONE: Mode = Mode { w: 0, h: 0, format: 9 };

    /// From what GOP says: its pixel format, and for number 2 the masks of
    /// red, green and blue, which may be those of 0 or 1.
    pub fn new(w: u32, h: u32, pixel_format: u32, masks: [u32; 4]) -> Mode {
        let format = match (pixel_format, masks) {
            (0, _) | (2, [0xFF, 0xFF00, 0xFF_0000, _]) => 0,
            (1, _) | (2, [0xFF_0000, 0xFF00, 0xFF, _]) => 1,
            _ => 9,
        };
        Mode { w, h, format }
    }

    fn area(&self) -> u64 {
        self.w as u64 * self.h as u64
    }

    /// Whether the desktop fills it, drawing in at most `most` pixels.
    fn fits(&self, most: u64) -> bool {
        self.w <= 3840 && self.h <= 2400 && self.area() <= most
    }
}

const fn usable(m: &Mode) -> bool {
    m.w >= 800 && m.h >= 600 && m.format <= 1
}

/// The most pixels for a PC with `memory` bytes: jinxed draws the screen in
/// memory first, 4 bytes for each, and that may take an eighth of it.
pub fn pixels_for(memory: u64) -> u64 {
    memory / 32
}

/// The mode to use: the one the firmware chose, `current` (usually the
/// screen's own size), if jinxed can draw on it and it is not too large (3840x2400,
/// `most` pixels), else the largest that is not. If all are, `current` as it is,
/// or the smallest: jinxed uses a part of it.
pub fn pick_mode(modes: &[Mode], current: usize, most: u64) -> Option<usize> {
    let ok = || (0..modes.len()).filter(|&i| usable(&modes[i]));
    let fits = |i: &usize| modes[*i].fits(most);
    if ok().any(|i| i == current && fits(&i)) {
        return Some(current);
    }
    ok().filter(fits).max_by_key(|&i| modes[i].area())
        .or_else(|| ok().find(|&i| i == current && modes[i].fits(u64::MAX)))
        .or_else(|| ok().min_by_key(|&i| modes[i].area()))
}

/// jinxed's first page tables, for the three pages at `at`: the first 1 GiB
/// identity-mapped with 2 MiB pages, as the BIOS stage 2 makes them.
pub fn page_tables(t: &mut [u64; 3 * 512], at: u64) {
    t.fill(0);
    t[0] = (at + 0x1000) | 3;
    t[512] = (at + 0x2000) | 3;
    for i in 0..512 {
        t[1024 + i] = (i as u64) << 21 | 0x83;
    }
}

/// The GDT jinxed starts with: null, 64-bit code (0x08), data (0x10), and
/// 32-bit code (0x18) for the way there.
pub const GDT_ENTRIES: [u64; 4] = [0, 0x00AF_9A00_0000_FFFF, 0x00CF_9200_0000_FFFF, 0x00CF_9A00_0000_FFFF];

#[cfg(test)]
mod tests;
