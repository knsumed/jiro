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
