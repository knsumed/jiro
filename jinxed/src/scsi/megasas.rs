//! LSI's MegaRAID controllers (`jinxed::storage::megasas`).

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{MemRegion, PAGE};
use jinxed::storage::megasas::*;
use jinxed::storage::scsi::{Answer, SENSE_LEN};
use jinxed::storage::{MAX_RUN, SECTOR};

use super::COMMAND_US;
use crate::block::IoError;
use crate::pci;
use crate::regs::{until, Regs};

/// Looks at the controller's state, 1 ms apart, before it is given up: its
/// firmware may still be starting.
const READY_MS: u32 = 60_000;

// Its frames: a page with the frame, the sense data, the queues'
// description and counters, and whether the controller is not used any more;
// then the reply queue, which jinxed does not read (each frame has its status).
const FRAME: u64 = 0;
const SENSE: u64 = 0x800;
const QUEUES: u64 = 0x900;
const COUNTERS: u64 = 0xA00;
const DEAD: u64 = 0xB00;
const REPLIES: u64 = PAGE;
const MAX_REPLIES: u32 = PAGE as u32 / 4;

#[derive(Clone, Copy)]
pub struct Megasas {
    regs: Regs,
    mem: Regs,
    pub buf: Regs,
}

pub fn hosts(frames: &mut FrameAllocator, ram: &[MemRegion], mut each: impl FnMut(Megasas)) {
    for dev in pci::devices().filter(|d| matches!(d.vendor_device(), (VENDOR, id) if DEVICES.contains(&id))) {
        let mut new = || {
            let bar = (0..6).find(|&n| dev.memory_bar(n).is_some())?;
            dev.enable_memory_and_dma();
            let regs = Regs::map(&dev, bar, 0, REGS_LEN, frames, ram)?;
            let mem = Regs::frames(frames, 2)?;
            let buf = Regs::frames(frames, ((MAX_RUN * SECTOR) as u64).div_ceil(PAGE))?;
            Some(Megasas { regs, mem, buf })
        };
        if let Some(h) = new().filter(|h| h.start()) {
            each(h);
        }
    }
}

impl Megasas {
    /// Has the firmware ready, whatever it was doing, and tells it where the
    /// queues are.
    fn start(&self) -> bool {
        self.regs.w32(INTR_MASK, u32::MAX);
        let mut told = 0;
        let ready = (0..READY_MS).find_map(|_| {
            let state = self.regs.r32(STATE);
            match next(state) {
                Next::Ready => return Some(requests(state)),
                Next::Broken => return Some(0),
                // Once for each state: it takes a while to leave it.
                Next::Tell(v) if told != state >> 28 => {
                    told = state >> 28;
                    self.regs.w32(DOORBELL, v);
                }
                _ => crate::regs::delay_us(1000),
            }
            None
        });
        let Some(n) = ready.filter(|&n| n > 0) else { return false };
        self.mem.zero(FRAME, DEAD);
        let at = self.mem.0 as u32;
        // One more than the requests, as the firmware wants it, or fewer.
        let n = n.min(MAX_REPLIES);
        self.mem.put(QUEUES, &queues(n, at + REPLIES as u32, at + COUNTERS as u32, at + COUNTERS as u32 + 4));
        self.send(&init(at + QUEUES as u32));
        self.done() && self.mem.r8(FRAME + STATUS) == 0
    }

    fn send(&self, words: &[u32]) {
        self.mem.put(FRAME, words);
        self.regs.w32(QUEUE, (self.mem.0 + FRAME) as u32 | 1);
    }

    fn done(&self) -> bool {
        until(COMMAND_US, || self.mem.r8(FRAME + STATUS) != PENDING)
    }

    pub fn command(&self, target: u16, cdb: &[u8], len: u32, write: bool) -> Result<Answer, IoError> {
        if self.mem.r32(DEAD) != 0 {
            return Err(IoError);
        }
        self.mem.zero(SENSE, SENSE_LEN as u64);
        self.send(&pass(target, cdb, self.buf.0 as u32, len, write, (self.mem.0 + SENSE) as u32));
        if !self.done() {
            if !self.start() {
                self.mem.w32(DEAD, 1);
            }
            return Err(IoError);
        }
        let sense: [u8; SENSE_LEN] = self.mem.bytes(SENSE);
        Ok((outcome(self.mem.r32(FRAME), &sense), len))
    }
}
