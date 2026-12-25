//! Realtek's cards on PCI (`jinxed::nic::r8169`): which of a card's
//! registers it takes. Through the I/O ports, which all of them have, but
//! for the RTL8125 and RTL8126, whose registers go past them.

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::MemRegion;
use jinxed::nic::realtek::{self, Chip};

use crate::nics::{map, zeroed, Regs};
use crate::pci;

pub type R8169 = jinxed::nic::r8169::R8169<Regs>;

pub fn init(dev: pci::Device, frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<R8169> {
    let (v, id) = dev.vendor_device();
    let chip = realtek::chip(id, dev.read(8) as u8).filter(|_| v == 0x10EC)?;
    let fast = chip == Chip::R8125;
    let regs = if fast { Regs::Mem(map(&dev, 2, 0x5000, frames, ram)?) } else { Regs::Io(dev.io_bar(0)?) };
    // Its registers only: until it is reset, it may still write where the
    // firmware had its rings.
    dev.write(4, dev.read(4) & 0xFFFF & !0b100 | if fast { 0b10 } else { 1 });
    R8169::start(chip, regs, |pages| zeroed(frames, pages), || dev.write(4, dev.read(4) & 0xFFFF | 0b100))
}
