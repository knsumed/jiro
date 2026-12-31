//! VIA's Rhine network ports on PCI (`jinxed::nic::vr`).

use jinxed::memory::frames::FrameAllocator;
use jinxed::nic::vr::is_rhine;

use super::{registers_only, started_with, zeroed, Regs};
use crate::pci;

pub type Vr = jinxed::nic::vr::Vr<Regs>;

pub fn init(dev: pci::Device, frames: &mut FrameAllocator) -> Option<Vr> {
    let (v, id) = dev.vendor_device();
    if !is_rhine(v, id) {
        return None;
    }
    let regs = Regs::Io(dev.io_bar(0)?);
    registers_only(&dev);
    // Its ports, which all of them have, still without the memory.
    dev.write(4, dev.read(4) & 0xFFFF | 1);
    let rev = dev.read(8) as u8;
    started_with(&dev, Vr::mac, |last| Vr::start(regs, dev, rev, last, |pages| zeroed(frames, pages), || dev.enable_io_and_dma()))
}
