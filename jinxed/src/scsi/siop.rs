//! The 53C8xx controllers (`jinxed::storage::siop`).

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{MemRegion, PAGE};
use jinxed::storage::scsi::Answer;
use jinxed::storage::siop::{self, Chip, REGS_LEN};
use jinxed::storage::spi::{Bus, MEM_LEN};
use jinxed::storage::{MAX_RUN, SECTOR};

use crate::block::IoError;
use crate::nics;
use crate::pci;
use crate::regs::{counted, Regs};

#[derive(Clone, Copy)]
pub struct Siop {
    host: siop::Siop<nics::Regs>,
    pub buf: Regs,
}

pub fn hosts(frames: &mut FrameAllocator, ram: &[MemRegion], mut each: impl FnMut(Siop)) {
    for (dev, chip) in pci::devices().filter_map(|d| Some((d, Chip::of(d.vendor_device(), d.read(8) as u8)?))) {
        let mut new = || {
            // The same registers are in memory and, on all of them, in ports.
            let regs = match nics::map(&dev, 1, REGS_LEN, frames, ram) {
                Some(m) => {
                    dev.enable_memory_and_dma();
                    nics::Regs::Mem(m)
                }
                None => {
                    dev.enable_io_and_dma();
                    nics::Regs::Io(dev.io_bar(0)?)
                }
            };
            let mem = Regs::frames(frames, MEM_LEN / PAGE)?.0;
            let buf = Regs::frames(frames, ((MAX_RUN * SECTOR) as u64).div_ceil(PAGE))?;
            let host = siop::Siop::new(regs, chip, nics::Regs::Mem(mem), u32::try_from(mem).ok()?)?;
            Some(Siop { host, buf })
        };
        if let Some(h) = new() {
            each(h);
        }
    }
}

impl Siop {
    pub fn targets(&self) -> u16 {
        self.host.targets()
    }

    pub fn command(&self, target: u16, lun: u16, cdb: &[u8], len: u32, write: bool) -> Result<Answer, IoError> {
        counted(|| self.host.command(target, lun, cdb, self.buf.0 as u32, len, write)).map_err(|_| IoError)
    }
}
