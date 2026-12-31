//! What the controllers of parallel SCSI (53C8xx, 53C974) share: a command
//! and the question what was wrong, the data of one that moves in parts, and
//! the messages a disk sends.

use super::scsi::{self, Answer, SENSE_LEN};
use crate::device::Regs;

#[cfg(test)]
pub mod disk;

/// The controller's own number on the bus.
pub const ID: u16 = 7;
/// How long the bus is held in reset, and left alone after it; and how long
/// a command may take, in µs.
pub const RESET_US: u32 = 100;
pub const SETTLE_US: u32 = 250_000;
pub const COMMAND_US: u32 = 30_000_000;

/// The memory shared with a controller: its own things up to `SENSE`.
pub const MEM_LEN: u64 = 4096;
const SENSE: u64 = 0x800;
const DEAD: u64 = 0x900;

// Messages to a disk: "this is for your unit...", without leave to let go
// of the bus meanwhile; "I will not do that".
pub const IDENTIFY: u8 = 0x80;
pub const REJECT: u8 = 7;

/// The controller, or the disk, went astray: reset it, and the bus.
#[derive(Debug, PartialEq, Eq)]
pub struct Astray;

/// The data of a command: where it is, and how much of it moved, up to now
/// and when the disk last said to keep that.
pub struct Data {
    pub at: u32,
    pub len: u32,
    pub now: u32,
    kept: u32,
}

impl Data {
    /// All moved but `rest` bytes.
    pub fn left(&mut self, rest: u32) -> Result<(), Astray> {
        self.now = self.len.checked_sub(rest).filter(|n| *n >= self.now).ok_or(Astray)?;
        Ok(())
    }

    /// Back to what the disk said to keep.
    pub fn back(&mut self) {
        self.now = self.kept;
    }
}

/// What to do about a message, or about a byte of a long one.
pub enum Said {
    Fine,
    /// jinxed bargains over nothing (how wide, how fast).
    Refuse,
    /// The disk lets go of the bus, and will come back.
    Leaves,
    Done,
}

/// The messages of a disk during a command.
#[derive(Default)]
pub struct Messages {
    /// The bytes to come of a long one.
    more: u8,
    /// Its length is next.
    long: bool,
}

impl Messages {
    /// The next byte is of a long one.
    pub fn inside(&self) -> bool {
        self.long || self.more > 0
    }

    pub fn heard(&mut self, byte: u8, data: &mut Data) -> Option<Said> {
        if core::mem::take(&mut self.long) {
            self.more = byte;
            return Some(Said::Fine);
        }
        if self.more > 0 {
            self.more -= 1;
            return Some(if self.more == 0 { Said::Refuse } else { Said::Fine });
        }
        match byte {
            0 => return Some(Said::Done),
            1 => self.long = true,
            2 => data.kept = data.now,
            3 => data.back(),
            4 => return Some(Said::Leaves),
            // It refuses what jinxed never asked, or says again which unit
            // it is.
            REJECT | 0x80.. => {}
            _ => return None,
        }
        Some(Said::Fine)
    }
}

pub trait Bus {
    type Mem: Regs;

    /// The memory shared with the controller, and where that is for it.
    fn mem(&self) -> (Self::Mem, u32);

    /// The disks the bus can have, the controller with them.
    fn targets(&self) -> u16;

    /// Resets the controller, which stops what it was doing, and the bus.
    /// Whether it answers.
    fn start(&self) -> bool;

    /// One command, to its end: its status and the bytes moved; `None` if
    /// there is no such disk.
    fn run(&self, target: u16, lun: u16, cdb: &[u8], data: Data, write: bool) -> Result<Option<(u8, u32)>, Astray>;

    /// Runs `cdb`, with `len` bytes at `buf` read or written. An error: the
    /// controller did not come to an end, and was reset.
    fn command(&self, target: u16, lun: u16, cdb: &[u8], buf: u32, len: u32, write: bool) -> Result<Answer, Astray> {
        let (mem, at) = self.mem();
        if mem.r32(DEAD) != 0 {
            return Err(Astray);
        }
        // SCSI-2 has 8 units; 24 bits count the bytes.
        if target == ID || target >= self.targets() || lun > 7 || cdb.len() > 16 || len >= 1 << 24 {
            return Ok((None, 0));
        }
        let run = |cdb: &[u8], at, len, write| {
            self.run(target, lun, cdb, Data { at, len, now: 0, kept: 0 }, write).inspect_err(|_| {
                if !self.start() {
                    mem.w32(DEAD, 1);
                }
            })
        };
        let Some((status, moved)) = run(cdb, buf, len, write)? else { return Ok((None, 0)) };
        let mut sense = [0; SENSE_LEN];
        if status == 2 {
            // What was wrong: the disk keeps it until it is asked.
            let ask = [3, (lun as u8) << 5, 0, 0, SENSE_LEN as u8, 0];
            if let Some((0, n)) = run(&ask, at + SENSE as u32, SENSE_LEN as u32, false)? {
                for (i, b) in sense.iter_mut().enumerate().take(n as usize) {
                    *b = mem.r8(SENSE + i as u64);
                }
            }
        }
        Ok((Some(scsi::outcome(status, &sense)), moved))
    }
}
