//! Atheros' and Killer's cards on PCI (`jinxed::nic::alc`).

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::MemRegion;
use jinxed::nic::alc::chip;

use super::{map, registers_only, started_with, zeroed, Regs};
use crate::pci;

pub type Alc = jinxed::nic::alc::Alc<Regs>;

pub fn init(dev: pci::Device, frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<Alc> {
    let (v, id) = dev.vendor_device();
    let chip = chip(id, dev.read(8) as u8).filter(|_| v == 0x1969)?;
    let regs = Regs::Mem(map(&dev, 0, 0x2000, frames, ram)?);
    registers_only(&dev);
    dev.line_awake();
    let express = dev.capability(0x10).unwrap_or(0);
    started_with(&dev, Alc::mac, |last| Alc::start(chip, regs, express, last, |pages| zeroed(frames, pages), || dev.enable_memory_and_dma()))
}
