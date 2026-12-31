//! Marvell's Yukon 2 cards on PCI (`jinxed::nic::msk`).

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::MemRegion;
use jinxed::nic::msk::is_yukon;

use super::{map, registers_only, started_with, zeroed, Regs};
use crate::pci;

pub type Msk = jinxed::nic::msk::Msk<Regs>;

pub fn init(dev: pci::Device, frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<Msk> {
    let (v, id) = dev.vendor_device();
    if !is_yukon(v, id) {
        return None;
    }
    let regs = Regs::Mem(map(&dev, 0, 0x4000, frames, ram)?);
    registers_only(&dev);
    dev.line_awake();
    let (express, pcix) = (dev.capability(0x10).is_some(), dev.capability(7));
    started_with(&dev, Msk::mac, |last| {
        Msk::start(regs, express, pcix, last, |pages| zeroed(frames, pages), || dev.enable_memory_and_dma())
    })
}
