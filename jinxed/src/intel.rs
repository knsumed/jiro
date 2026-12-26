//! Intel's integrated graphics on the PCI bus (`jinxed::igpu` has what is
//! done with their registers).

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::MemRegion;

use crate::pci::Device;
use crate::regs::Regs;

/// The registers of the display engine in BAR 0.
const FIRST: u64 = 0x4_0000;
const END: u64 = 0x17_0000;

/// Its registers, at their offsets from the start of the BAR.
pub fn regs(d: &Device, frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<Regs> {
    // What is lower draws, which arcane leaves to the CPU.
    Regs::map(d, 0, FIRST, END - FIRST, frames, ram).map(|r| Regs(r.0 - FIRST))
}
