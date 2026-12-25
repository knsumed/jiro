//! Intel's gigabit cards on PCI (`jinxed::nic::e1000`).

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::MemRegion;
use jinxed::nic;

use crate::nics::{map, zeroed, Regs};
use crate::pci;

pub type E1000 = jinxed::nic::e1000::E1000<Regs>;

pub fn init(dev: pci::Device, frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<E1000> {
    let (v, id) = dev.vendor_device();
    let family = nic::intel_family(id).filter(|_| v == 0x8086)?;
    let regs = Regs::Mem(map(&dev, 0, 0x20000, frames, ram)?);
    dev.enable_memory_and_dma();
    E1000::start(family, regs, |pages| zeroed(frames, pages))
}
