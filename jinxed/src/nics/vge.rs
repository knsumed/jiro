//! VIA's Velocity network ports on PCI (`jinxed::nic::vge`).

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::MemRegion;
use jinxed::nic::vge::is_velocity;

use super::{map, registers_only, started_with, zeroed, Regs};
use crate::pci;

pub type Vge = jinxed::nic::vge::Vge<Regs>;

pub fn init(dev: pci::Device, frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<Vge> {
    let (v, id) = dev.vendor_device();
    if !is_velocity(v, id) {
        return None;
    }
    // (BAR 0 is the same by ports.)
    let regs = Regs::Mem(map(&dev, 1, 0x100, frames, ram)?);
    registers_only(&dev);
    dev.line_awake();
    started_with(&dev, Vge::mac, |last| Vge::start(regs, last, |pages| zeroed(frames, pages), || dev.enable_memory_and_dma()))
}
