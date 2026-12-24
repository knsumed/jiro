//! VMware's pvscsi controllers (`jinxed::storage::pvscsi`).

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{MemRegion, PAGE};
use jinxed::storage::pvscsi::*;
use jinxed::storage::scsi::{Answer, SENSE_LEN};
use jinxed::storage::{MAX_RUN, SECTOR};

use super::COMMAND_US;
use crate::block::IoError;
use crate::pci;
use crate::regs::{wait, Regs};

// Its frames: the shared page (whose end holds the sense data, and whether
// the controller is not used any more), and the two rings.
const SENSE: u64 = 0x800;
const DEAD: u64 = 0x900;
const REQ: u64 = PAGE;
const CMP: u64 = 2 * PAGE;

#[derive(Clone, Copy)]
pub struct Pvscsi {
    regs: Regs,
    mem: Regs,
    pub buf: Regs,
}

pub fn hosts(frames: &mut FrameAllocator, ram: &[MemRegion], mut each: impl FnMut(Pvscsi)) {
    for dev in pci::devices().filter(|d| d.vendor_device() == VENDOR_DEVICE) {
        let mut new = || {
            let bar = (0..6).find(|&n| dev.memory_bar(n).is_some())?;
            dev.enable_memory_and_dma();
            let regs = Regs::map(&dev, bar, 0, REGS_LEN, frames, ram)?;
            let mem = Regs::frames(frames, 3)?;
            let buf = Regs::frames(frames, ((MAX_RUN * SECTOR) as u64).div_ceil(PAGE))?;
            Some(Pvscsi { regs, mem, buf })
        };
        if let Some(h) = new().filter(|h| h.start()) {
            each(h);
        }
    }
}

impl Pvscsi {
    /// Resets the controller, which drops what it was doing, and gives it
    /// empty rings.
    fn start(&self) -> bool {
        self.regs.w32(COMMAND, CMD_ADAPTER_RESET);
        // The write reaches it before it is asked anything else.
        let _ = self.regs.r32(COMMAND_STATUS);
        self.mem.zero(0, SENSE);
        self.mem.zero(REQ, 2 * PAGE);
        self.regs.w32(COMMAND, CMD_SETUP_RINGS);
        for w in setup(self.mem.0, self.mem.0 + REQ, self.mem.0 + CMP) {
            self.regs.w32(COMMAND_DATA, w);
        }
        self.regs.w32(INTR_MASK, 0);
        self.regs.r32(COMMAND_STATUS) != u32::MAX
    }

    pub fn command(&self, target: u16, lun: u16, cdb: &[u8], len: u32, write: bool) -> Result<Answer, IoError> {
        if self.mem.r32(DEAD) != 0 {
            return Err(IoError);
        }
        let n = self.mem.r32(REQ_PRODUCED);
        // A number of its own for each request, never 0.
        let id = n | 1 << 31;
        self.mem.zero(SENSE, SENSE_LEN as u64);
        let r = request(id, target as u8, lun, cdb, self.buf.0, len, write, self.mem.0 + SENSE);
        self.mem.put_bytes(REQ + (n % REQUESTS) as u64 * REQUEST_LEN, &r);
        self.mem.w32(REQ_PRODUCED, n.wrapping_add(1));
        // Reads and writes may be told in fewer calls; the rest at once.
        self.regs.w32(if len > 0 { KICK_RW } else { KICK_NON_RW }, 0);
        let answer = wait(COMMAND_US, || {
            let seen = self.mem.r32(CMP_CONSUMED);
            if self.mem.r32(CMP_PRODUCED) == seen {
                return None;
            }
            let c = self.mem.bytes(CMP + (seen % COMPLETIONS) as u64 * COMPLETION_LEN);
            self.mem.w32(CMP_CONSUMED, seen.wrapping_add(1));
            let sense: [u8; SENSE_LEN] = self.mem.bytes(SENSE);
            let (whose, outcome, moved) = completion(&c, len, &sense);
            (whose == id as u64).then_some((outcome, moved))
        });
        if answer.is_none() && !self.start() {
            self.mem.w32(DEAD, 1);
        }
        answer.ok_or(IoError)
    }
}
