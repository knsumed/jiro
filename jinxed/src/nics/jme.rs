//! JMicron's network ports on PCI (`jinxed::nic::jme`).

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::MemRegion;
use jinxed::nic::jme::is_jmc;

use super::{map, registers_only, started_with, zeroed, Regs};
use crate::pci;

pub type Jme = jinxed::nic::jme::Jme<Regs, pci::Device>;

pub fn init(dev: pci::Device, frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<Jme> {
    let (v, id) = dev.vendor_device();
    if !is_jmc(v, id) {
        return None;
    }
    let regs = Regs::Mem(map(&dev, 0, 0x1000, frames, ram)?);
    registers_only(&dev);
    dev.line_awake();
    let express = dev.capability(0x10).unwrap_or(0);
    started_with(&dev, Jme::mac, |last| {
        Jme::start(id, regs, dev, express, last, |pages| zeroed(frames, pages), || dev.enable_memory_and_dma())
    })
}
