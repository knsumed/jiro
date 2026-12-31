//! The sound cards on PCI older than HD Audio: where the registers of AC'97
//! (`jinxed::ac97`) and of the AudioPCI cards (`jinxed::ensoniq`) are, and
//! their memory.

use jinxed::ac97::{self, Ac97, Kind};
use jinxed::ensoniq::{self, Card, Chip, Ring};
use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::MemRegion;

use crate::nics::{map, zeroed, Regs};
use crate::pci;

/// In the chipset's configuration: its ports answer too.
const ICH_CONFIG: u8 = 0x40;
const PORTS_ON: u32 = 1 << 8;

/// Finds an AC'97 and sets it up. `None` if there is none, or it does not
/// answer.
pub fn ac97(frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<Ac97<Regs>> {
    let (dev, kind) = pci::devices().find_map(|d| Some((d, Kind::of(d.vendor_device())?)))?;
    let in_memory = || Some((Regs::Mem(map(&dev, 2, 0x100, frames, ram)?), Regs::Mem(map(&dev, 3, 0x100, frames, ram)?)));
    let (nam, nabm) = match (kind == Kind::Memory).then(in_memory).flatten() {
        Some(regs) => {
            dev.enable_memory_and_dma();
            regs
        }
        None => {
            if kind == Kind::Memory {
                dev.write(ICH_CONFIG, dev.read(ICH_CONFIG) | PORTS_ON);
            }
            dev.enable_io_and_dma();
            (Regs::Io(dev.io_bar(0)?), Regs::Io(dev.io_bar(1)?))
        }
    };
    let mut memory = || zeroed(frames, ac97::BYTES / 4096);
    let (base, heard) = (memory()?, memory()?);
    // SAFETY: frames just taken for the card, for ever.
    unsafe { Ac97::new(nam, nabm, kind, base, heard) }
}

/// The same for an AudioPCI.
pub fn ensoniq(frames: &mut FrameAllocator) -> Option<Card<Regs>> {
    let (dev, chip) = pci::devices().find_map(|d| Some((d, Chip::of(d.vendor_device(), d.read(8) as u8)?)))?;
    let io = dev.io_bar(0)?;
    // Its 64 ports must be below 0x10000.
    io.checked_add(0x3F)?;
    dev.enable_io_and_dma();
    let mut ring = || {
        let at = zeroed(frames, ensoniq::BYTES / 4096)?;
        Some(Ring { at: u32::try_from(at).ok()?, frames: at as *mut [i16; 2] })
    };
    let (out, heard) = (ring()?, ring()?);
    // SAFETY: frames just taken for the card, for ever.
    unsafe { Card::new(Regs::Io(io), chip, out, heard) }
}
