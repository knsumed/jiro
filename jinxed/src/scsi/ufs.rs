//! UFS devices behind a UFSHCI controller on PCI (class 01:09:01), one
//! request at a time (`jinxed::storage::ufs`).
//!
//! shortcut: the link stays at the slow speed it starts with, change its
//! gear (DME_SET of PA_PWRMode) when someone has a laptop with one to try.

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{MemRegion, PAGE};
use jinxed::storage::scsi::Answer;
use jinxed::storage::ufs::*;
use jinxed::storage::{MAX_RUN, SECTOR};

use super::COMMAND_US;
use crate::block::IoError;
use crate::pci;
use crate::regs::{delay_us, until, Regs};

/// How long the controller, a link command and a question may take, in µs.
const READY_US: u32 = 2_000_000;
/// Looks at a device that starts, 10 ms apart.
const STARTING: u32 = 500;

// Its page: the list (of one entry), whether the controller is not used any
// more, and the packet, whose answer and piece follow it.
const ENTRY: u64 = 0;
const DEAD: u64 = 0x800;
const PACKET: u64 = 0x400;

#[derive(Clone, Copy)]
pub struct Ufs {
    regs: Regs,
    mem: Regs,
    pub buf: Regs,
}

pub fn hosts(frames: &mut FrameAllocator, ram: &[MemRegion], mut each: impl FnMut(Ufs)) {
    for dev in pci::devices().filter(|d| d.class() == (0x01, 0x09, 0x01)) {
        let mut new = || {
            dev.enable_memory_and_dma();
            let regs = Regs::map(&dev, 0, 0, REGS_LEN, frames, ram)?;
            let mem = Regs::frames(frames, 1)?;
            let buf = Regs::frames(frames, ((MAX_RUN * SECTOR) as u64).div_ceil(PAGE))?;
            Some(Ufs { regs, mem, buf })
        };
        if let Some(h) = new().filter(|h| h.start()) {
            each(h);
        }
    }
}

impl Ufs {
    /// Resets the controller, brings the link to the device up, and waits
    /// until the device is ready.
    fn start(&self) -> bool {
        self.regs.w32(ENABLE, 0);
        if !until(READY_US, || self.regs.r32(ENABLE) & 1 == 0) {
            return false;
        }
        self.regs.w32(ENABLE, 1);
        if !until(READY_US, || self.regs.r32(ENABLE) & 1 != 0 && self.regs.r32(STATUS) & LINK_READY != 0) {
            return false;
        }
        self.regs.w32(INTR_ENABLE, 0);
        // The device may miss the first call.
        if !(0..3).any(|_| self.link_up()) {
            return false;
        }
        self.regs.put(LIST, &[(self.mem.0 + ENTRY) as u32, 0]);
        if !until(READY_US, || self.regs.r32(STATUS) & LIST_READY != 0) {
            return false;
        }
        self.regs.w32(LIST_RUN, 1);
        if !(0..10).any(|_| self.ask(&HELLO)) || !self.ask(&ready_flag(true)) {
            return false;
        }
        (0..STARTING).any(|_| {
            if self.ask(&ready_flag(false)) && !still_starting(&self.mem.bytes(PACKET + ANSWER)) {
                return true;
            }
            delay_us(10_000);
            false
        })
    }

    fn link_up(&self) -> bool {
        self.regs.w32(INTR_STATUS, u32::MAX);
        for a in LINK_ARG {
            self.regs.w32(a, 0);
        }
        self.regs.w32(LINK_COMMAND, LINK_STARTUP);
        until(READY_US, || self.regs.r32(INTR_STATUS) & LINK_DONE != 0)
            && self.regs.r32(LINK_ARG[1]) as u8 == 0
            && self.regs.r32(STATUS) & DEVICE_THERE != 0
    }

    /// Sends the packet, with `len` bytes of data in the buffer.
    fn send(&self, packet: &[u8; 32], len: u32, write: bool, us: u32) -> bool {
        self.mem.zero(PACKET, PIECE + 16);
        self.mem.put_bytes(PACKET, packet);
        self.mem.put(PACKET + PIECE, &piece(self.buf.0, len));
        self.mem.put(ENTRY, &entry(self.regs.r32(VERSION), self.mem.0 + PACKET, len > 0, write));
        self.regs.w32(INTR_STATUS, u32::MAX);
        self.regs.w32(DOORBELL, 1);
        // Taken out, it reads as all ones: never done.
        until(us, || self.regs.r32(DOORBELL) & 1 == 0)
    }

    fn ask(&self, packet: &[u8; 32]) -> bool {
        self.send(packet, 0, false, READY_US) && answered(&self.mem.words(ENTRY), &self.mem.bytes(PACKET + ANSWER))
    }

    pub fn command(&self, unit: u16, cdb: &[u8], len: u32, write: bool) -> Result<Answer, IoError> {
        if self.mem.r32(DEAD) != 0 {
            return Err(IoError);
        }
        if !self.send(&command(unit as u8, cdb, len, write), len, write, COMMAND_US) {
            if !self.start() {
                self.mem.w32(DEAD, 1);
            }
            return Err(IoError);
        }
        Ok(outcome(&self.mem.words(ENTRY), &self.mem.bytes(PACKET + ANSWER), len))
    }
}
