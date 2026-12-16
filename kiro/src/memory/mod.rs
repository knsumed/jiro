//! Physical memory: the boot memory map, frames and page tables.

pub mod frames;
pub mod paging;

pub const PAGE: u64 = 4096;

/// One entry of the BIOS (E820) memory map, as jiro-boot stores it.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct MemRegion {
    pub base: u64,
    pub len: u64,
    /// 1 = usable RAM, anything else is reserved.
    pub kind: u32,
    pub attrs: u32,
}

pub const USABLE: u32 = 1;

pub(crate) fn align_up(x: u64) -> u64 {
    (x + PAGE - 1) & !(PAGE - 1)
}

pub(crate) fn align_down(x: u64) -> u64 {
    x & !(PAGE - 1)
}

/// True if [base, base + len) touches usable RAM in `regions`: a device
/// that says its memory is there must not be believed.
pub fn overlaps_ram(regions: &[MemRegion], base: u64, len: u64) -> bool {
    let end = base.saturating_add(len);
    regions
        .iter()
        .filter(|r| r.kind == USABLE)
        .any(|r| base < r.base.saturating_add(r.len) && r.base < end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_memory_over_ram_is_found() {
        let ram = |base, len| MemRegion { base, len, kind: USABLE, attrs: 1 };
        let map = [ram(0, 0x9F000), MemRegion { base: 0xF0000, len: 0x10000, kind: 2, attrs: 1 }, ram(0x100000, 0x1FF00000)];
        assert!(overlaps_ram(&map, 0x1000000, 0x400000));
        assert!(overlaps_ram(&map, 0x1FFFF000, 0x2000));
        assert!(!overlaps_ram(&map, 0x20000000, 0x400000));
        assert!(!overlaps_ram(&map, 0xF0000, 0x10000));
        assert!(!overlaps_ram(&map, 0xFD00_0000, 0x100_0000));
        assert!(overlaps_ram(&map, u64::MAX - 10, 100) == false);
    }
}
