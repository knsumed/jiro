//! Broadcom's gigabit cards on PCI (`jinxed::nic::bge`).

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::MemRegion;
use jinxed::nic::bge::{chip, Config};

use super::{map, registers_only, started_with, zeroed, Regs};
use crate::pci;

pub type Bge = jinxed::nic::bge::Bge<Regs, pci::Device>;

impl Config for pci::Device {
    fn get(&self, at: u8) -> u32 {
        self.read(at)
    }

    fn set(&self, at: u8, v: u32) {
        self.write(at, v)
    }
}

pub fn init(dev: pci::Device, frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<Bge> {
    let (v, id) = dev.vendor_device();
    let chip = if v == 0x14E4 { chip(id, &dev)? } else { return None };
    let regs = Regs::Mem(map(&dev, 0, 0x1_0000, frames, ram)?);
    let ape = if chip.shared() { Some(Regs::Mem(map(&dev, 2, 0x9000, frames, ram)?)) } else { None };
    registers_only(&dev);
    dev.line_awake();
    let express = dev.capability(0x10).unwrap_or(0);
    let port = dev.place().2;
    started_with(&dev, Bge::mac, |last| {
        Bge::start(chip, regs, ape, dev, port, express, last, |pages| zeroed(frames, pages), || dev.enable_memory_and_dma())
    })
}
