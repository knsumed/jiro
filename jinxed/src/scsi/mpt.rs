//! LSI's MPT ("Fusion") controllers (`jinxed::storage::mpt`).

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{MemRegion, PAGE};
use jinxed::storage::mpt::*;
use jinxed::storage::scsi::{Answer, Outcome, SENSE_LEN};
use jinxed::storage::{spi, MAX_RUN, SECTOR};

use super::COMMAND_US;
use crate::block::IoError;
use crate::pci;
use crate::regs::{until, wait, Regs};

/// How long the controller may take to be ready and to answer through its
/// doorbell, and to find its disks, in µs.
const READY_US: u32 = 5_000_000;
const PORT_US: u32 = 30_000_000;

// Its page: the request, the sense data, reply frames, the number of the
// last request, and whether the controller is not used any more.
const REQUEST: u64 = 0;
const SENSE: u64 = 0x200;
const REPLIES: u64 = 0x400;
const N_REPLIES: u64 = 8;
const LAST: u64 = 0xF00;
const DEAD: u64 = 0xF04;

#[derive(Clone, Copy)]
pub struct Mpt {
    regs: Regs,
    mem: Regs,
    pub buf: Regs,
    pub targets: u16,
}

pub fn hosts(frames: &mut FrameAllocator, ram: &[MemRegion], mut each: impl FnMut(Mpt)) {
    for dev in pci::devices().filter(|d| matches!(d.vendor_device(), (VENDOR, id) if DEVICES.contains(&id))) {
        let mut new = || {
            // The registers are in the first memory BAR, after the ports'.
            let bar = (0..6).find(|&n| dev.memory_bar(n).is_some())?;
            dev.enable_memory_and_dma();
            let regs = Regs::map(&dev, bar, 0, REGS_LEN, frames, ram)?;
            // All that the controller is told is below 4 GiB: jinxed's frames are.
            let mem = Regs::frames(frames, 1)?;
            let buf = Regs::frames(frames, ((MAX_RUN * SECTOR) as u64).div_ceil(PAGE))?;
            Some(Mpt { regs, mem, buf, targets: targets(dev.vendor_device().1) })
        };
        if let Some(h) = new().filter(|h| h.start()) {
            each(h);
        }
    }
}

impl Mpt {
    /// The controller has read what was written to the doorbell.
    fn taken(&self) -> bool {
        until(READY_US, || self.regs.r32(INTR_STATUS) & DOORBELL_BUSY == 0)
    }

    /// The controller has written to the doorbell.
    fn written(&self) -> bool {
        until(READY_US, || self.regs.r32(INTR_STATUS) & DOORBELL_WRITTEN != 0)
    }

    fn state(&self, want: u32) -> bool {
        until(READY_US, || self.regs.r32(DOORBELL) & STATE == want)
    }

    /// Resets the controller, says jinxed drives it, and has it look for its
    /// disks.
    fn start(&self) -> bool {
        if self.regs.r32(DOORBELL) & STATE != READY {
            self.regs.w32(DOORBELL, MESSAGE_RESET);
            if !self.taken() || !self.state(READY) {
                return false;
            }
        }
        self.regs.w32(INTR_MASK, u32::MAX);
        // The first message goes through the doorbell, a word at a time.
        let m = ioc_init(self.targets);
        self.regs.w32(INTR_STATUS, 0);
        self.regs.w32(DOORBELL, handshake(m.len()));
        if !self.written() {
            return false;
        }
        self.regs.w32(INTR_STATUS, 0);
        if !self.taken() {
            return false;
        }
        for w in m {
            self.regs.w32(DOORBELL, w);
            if !self.taken() {
                return false;
            }
        }
        // Its answer, 16 bits at a time: the status is the 8th.
        let mut status = 0;
        for i in 0..2 * IOC_INIT_REPLY {
            if !self.written() {
                return false;
            }
            let v = self.regs.r32(DOORBELL) as u16;
            if i == 7 {
                status = v & 0x7FFF;
            }
            self.regs.w32(INTR_STATUS, 0);
        }
        if status != 0 || !self.state(OPERATIONAL) {
            return false;
        }
        for i in 0..N_REPLIES {
            self.regs.w32(REPLY_QUEUE, (self.mem.0 + REPLIES + i * REPLY_LEN as u64) as u32);
        }
        let id = self.next_id();
        self.send(&port_enable(id));
        self.answer(id, 0, PORT_US).is_some()
    }

    fn next_id(&self) -> u32 {
        let id = self.mem.r32(LAST).wrapping_add(1) & 0x7FFF_FFFF;
        self.mem.w32(LAST, id);
        id
    }

    fn send(&self, words: &[u32]) {
        self.mem.zero(REQUEST, SENSE + SENSE_LEN as u64);
        self.mem.put(REQUEST, words);
        self.regs.w32(REQUEST_QUEUE, (self.mem.0 + REQUEST) as u32);
    }

    /// The answer to request `id` for `len` bytes.
    fn answer(&self, id: u32, len: u32, us: u32) -> Option<Answer> {
        wait(us, || {
            let v = self.regs.r32(REPLY_QUEUE);
            if v == NO_REPLY {
                return None;
            }
            match reply(v) {
                Reply::Done(whose) => (whose == id).then_some((Some(Outcome::Good), len)),
                Reply::Frame(at) => {
                    let at = (at as u64).checked_sub(self.mem.0 + REPLIES)?;
                    // Only frames jinxed gave it.
                    if at >= N_REPLIES * REPLY_LEN as u64 || !at.is_multiple_of(REPLY_LEN as u64) {
                        return None;
                    }
                    let sense: [u8; SENSE_LEN] = self.mem.bytes(SENSE);
                    let (whose, outcome, moved) = frame(&self.mem.words(REPLIES + at), len, &sense);
                    self.regs.w32(REPLY_QUEUE, (self.mem.0 + REPLIES + at) as u32);
                    (whose == id).then_some((outcome, moved))
                }
            }
        })
    }

    pub fn command(&self, target: u16, lun: u16, cdb: &[u8], len: u32, write: bool) -> Result<Answer, IoError> {
        if self.mem.r32(DEAD) != 0 {
            return Err(IoError);
        }
        // On a parallel bus that is the controller itself.
        if self.targets == PARALLEL && target == spi::ID {
            return Ok((None, 0));
        }
        let id = self.next_id();
        self.send(&scsi_io(id, target as u8, lun, cdb, self.buf.0 as u32, len, write, (self.mem.0 + SENSE) as u32));
        let answer = self.answer(id, len, COMMAND_US);
        if answer.is_none() {
            // What it was doing must stop before the buffer is used again.
            self.regs.w32(DOORBELL, MESSAGE_RESET);
            if !self.taken() || !self.state(READY) || !self.start() {
                self.mem.w32(DEAD, 1);
            }
        }
        answer.ok_or(IoError)
    }
}
