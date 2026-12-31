//! AMD's 53C974 controllers (`jinxed::storage::esp`).

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::PAGE;
use jinxed::storage::esp::{self, PORTS, VENDOR_DEVICE};
use jinxed::storage::scsi::Answer;
use jinxed::storage::spi::{Bus, MEM_LEN};
use jinxed::storage::{MAX_RUN, SECTOR};

use crate::block::IoError;
use crate::nics;
use crate::pci;
use crate::regs::{counted, Regs};

#[derive(Clone, Copy)]
pub struct Esp {
    host: esp::Esp<nics::Regs, Regs>,
    pub buf: Regs,
}

pub fn hosts(frames: &mut FrameAllocator, mut each: impl FnMut(Esp)) {
    for dev in pci::devices().filter(|d| d.vendor_device() == VENDOR_DEVICE) {
        let mut new = || {
            let io = dev.io_bar(0).filter(|io| io.checked_add(PORTS - 1).is_some())?;
            dev.enable_io_and_dma();
            let mem = Regs::frames(frames, (MEM_LEN + (MAX_RUN * SECTOR) as u64).div_ceil(PAGE))?;
            let host = esp::Esp::new(nics::Regs::Io(io), mem, u32::try_from(mem.0).ok()?)?;
            Some(Esp { host, buf: Regs(mem.0 + MEM_LEN) })
        };
        if let Some(h) = new() {
            each(h);
        }
    }
}

impl Esp {
    pub fn command(&self, target: u16, lun: u16, cdb: &[u8], len: u32, write: bool) -> Result<Answer, IoError> {
        counted(|| self.host.command(target, lun, cdb, self.buf.0 as u32, len, write)).map_err(|_| IoError)
    }
}
