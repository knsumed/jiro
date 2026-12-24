//! Physical memory: the boot memory map, frames and page tables.

pub mod frames;
pub mod paging;

pub const PAGE: u64 = 4096;
/// Where jinxed sees the memory past its identity map (kernel half, 2 MiB
/// pages): `PHYS_BASE + address`.
pub const PHYS_BASE: u64 = 0xFFFF_8000_0000_0000;
/// Addresses jinxed leaves out of its identity map, where Linux and Windows
/// programs that can't be moved expect to be (0x400000 on): each program
/// has its own pages there. The memory that lies there goes to programs,
/// as the memory past the identity map does. Whole 2 MiB, in the first GiB;
/// jinxed starts where it ends (linker.ld).
pub const WINDOW: core::ops::Range<u64> = 0x40_0000..0x400_0000;

/// One entry of the BIOS (E820) memory map, as arcane-boot stores it.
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
pub const ACPI: u32 = 3;
pub const NVS: u32 = 4;
/// The jfs image arcane-boot for UEFI loaded (its own kind in the map, so
/// that jinxed can tell it from other reserved memory).
pub const IMAGE: u32 = 0x4A;

pub(crate) fn align_up(x: u64) -> u64 {
    (x + PAGE - 1) & !(PAGE - 1)
}

pub(crate) fn align_down(x: u64) -> u64 {
    x & !(PAGE - 1)
}

/// True if [base, base + len) touches RAM jinxed uses, with the files of the
/// boot image in it: a device that says its memory is there must not be
/// believed, nor code of the firmware's that writes there.
pub fn overlaps_ram(regions: &[MemRegion], base: u64, len: u64) -> bool {
    let end = base.saturating_add(len);
    regions
        .iter()
        .filter(|r| r.kind == USABLE || r.kind == IMAGE)
        .any(|r| base < r.base.saturating_add(r.len) && r.base < end)
}

/// Where jinxed's identity map ends: past the last usable RAM and the boot
/// image, page-aligned, and never past `cap`.
pub fn map_limit(regions: &[MemRegion], cap: u64) -> u64 {
    let end = regions
        .iter()
        .filter(|r| r.kind == USABLE || r.kind == IMAGE)
        .map(|r| r.base.saturating_add(r.len))
        .max()
        .unwrap_or(0);
    align_up(end.min(cap)).min(cap)
}

/// True if [base, base + len) lies wholly inside one region of `kind`.
pub fn inside(regions: &[MemRegion], kind: u32, base: u64, len: u64) -> bool {
    let Some(end) = base.checked_add(len) else { return false };
    regions
        .iter()
        .any(|r| r.kind == kind && r.base <= base && r.base.checked_add(r.len).is_some_and(|e| end <= e))
}

/// True if a device's memory at [base, base + len) can be believed: it
/// does not wrap, ends below 2^`phys_bits`, and touches none of the RAM in
/// the map (usable, ACPI tables, ACPI NVS, the boot image).
pub fn device_memory_ok(regions: &[MemRegion], base: u64, len: u64, phys_bits: u32) -> bool {
    let Some(end) = base.checked_add(len) else { return false };
    if phys_bits < 64 && end > 1u64 << phys_bits {
        return false;
    }
    !regions.iter().any(|r| {
        matches!(r.kind, USABLE | ACPI | NVS | IMAGE) && base < r.base.saturating_add(r.len) && r.base < end
    })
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
        // The files, but not the firmware's own memory, which its code writes.
        let map = [r(0x2000_0000, 0x40_0000, IMAGE), r(0x2040_0000, 0x1000, NVS), r(0x2040_1000, 0x1000, ACPI)];
        assert!(overlaps_ram(&map, 0x2000_0000, 1) && overlaps_ram(&map, 0x203F_FFFF, 8));
        assert!(!overlaps_ram(&map, 0x2040_0000, 0x2000));
    }

    fn r(base: u64, len: u64, kind: u32) -> MemRegion {
        MemRegion { base, len, kind, attrs: 1 }
    }

    #[test]
    fn the_map_reaches_the_image_above_the_ram() {
        let map = [r(0x100000, 0x1000_0000, USABLE), r(0x2000_0000, 0x40_0000, IMAGE), r(0x3000_0000, 0x1000, 2)];
        assert_eq!(map_limit(&map, 0x3B00_0000), 0x2040_0000);
        assert_eq!(map_limit(&map[..1], 0x3B00_0000), 0x1010_0000);
        assert_eq!(map_limit(&[r(0, 0x8000_0000, USABLE)], 0x3B00_0000), 0x3B00_0000);
        assert_eq!(map_limit(&[r(0, 0x1234, USABLE)], 0x3B00_0000), 0x2000);
    }

    #[test]
    fn the_image_must_be_inside_its_region() {
        let map = [r(0x100000, 0x1000_0000, USABLE), r(0x2000_0000, 0x40_0000, IMAGE), r(0x2040_0000, 0x1000, NVS)];
        assert!(inside(&map, IMAGE, 0x2000_0000, 0x40_0000));
        assert!(inside(&map, IMAGE, 0x2000_1000, 0x1000));
        assert!(!inside(&map, IMAGE, 0x2000_0000, 0x40_1000));
        assert!(!inside(&map, IMAGE, 0x3000_0000, 0x1000));
        assert!(!inside(&map, IMAGE, 0x2040_0000, 0x1000));
        assert!(!inside(&map, IMAGE, 0x200000, 0x1000));
        assert!(!inside(&map, IMAGE, u64::MAX - 0x10, 0x100));
    }

    #[test]
    fn device_memory_is_not_ram_and_does_not_wrap() {
        let map = [r(0x100000, 0x1000_0000, USABLE), r(0x1010_0000, 0x10000, ACPI), r(0x1011_0000, 0x10000, NVS), r(0x2000_0000, 0x40_0000, IMAGE), r(0xF000_0000, 0x100_0000, 2)];
        assert!(device_memory_ok(&map, 0xF000_0000, 0x100_0000, 36));
        assert!(device_memory_ok(&map, 0x8_0000_0000, 0x100_0000, 40));
        assert!(!device_memory_ok(&map, 0x8_0000_0000, 0x100_0000, 32));
        assert!(!device_memory_ok(&map, 0x1010_0000, 0x1000, 36));
        assert!(!device_memory_ok(&map, 0x1011_0000, 0x1000, 36));
        assert!(!device_memory_ok(&map, 0x2000_0000, 0x1000, 36));
        assert!(!device_memory_ok(&map, 0x20_0000, 0x1000, 36));
        assert!(!device_memory_ok(&map, 0xFFFF_FFFF_FFFF_F000, 0x2000, 64));
        assert!(!device_memory_ok(&map, 0xFFFF_FFFF_FFFF_F000, 0x1000, 52));
    }
}
