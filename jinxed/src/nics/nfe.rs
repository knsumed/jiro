//! NVIDIA's nForce network ports on PCI (`jinxed::nic::nfe`).

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::MemRegion;
use jinxed::nic::nfe::chip;

use super::{map, registers_only, started_with, zeroed, Regs};
use crate::pci;

pub type Nfe = jinxed::nic::nfe::Nfe<Regs>;

pub fn init(dev: pci::Device, frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<Nfe> {
    let (v, id) = dev.vendor_device();
    let chip = chip(id, dev.read(8) as u8).filter(|_| v == 0x10DE)?;
    let regs = Regs::Mem(map(&dev, 0, 0x1000, frames, ram)?);
    registers_only(&dev);
    started_with(&dev, Nfe::mac, |last| Nfe::start(chip, regs, last, |pages| zeroed(frames, pages), || dev.enable_memory_and_dma()))
}
