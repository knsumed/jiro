//! LSI's (Dell's PERC, Lenovo's, Intel's) MegaRAID controllers of the 1078
//! and 2108 kinds: the registers, and the frames jinxed gives them. The
//! controller shows its arrays as disks ("logical"), and on some the disks
//! themselves ("physical").

use super::scsi::{self, SENSE_LEN};

pub const VENDOR: u16 = 0x1000;
/// SAS1078R, SAS1078DE, SAS2108.
pub const DEVICES: [u16; 4] = [0x0060, 0x007C, 0x0078, 0x0079];
pub const REGS_LEN: u64 = 0x100;

pub const DOORBELL: u64 = 0x20;
pub const INTR_MASK: u64 = 0x34;
pub const QUEUE: u64 = 0x40;
pub const STATE: u64 = 0xB0;

/// What a controller's state (the top 4 bits of `STATE`) asks for before it
/// can be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    Ready,
    /// Write this to the doorbell, and look again.
    Tell(u32),
    Wait,
    Broken,
}

pub fn next(state: u32) -> Next {
    match state >> 28 {
        0xB => Next::Ready,
        // Waits for a handshake; has a message of its boot to show.
        6 | 9 => Next::Tell(0x18),
        // In use, by the firmware's own driver: stop, and be ready.
        0xC => Next::Tell(7),
        0xF => Next::Broken,
        _ => Next::Wait,
    }
}

/// Most requests the controller holds at once: how long its reply queue is.
pub fn requests(state: u32) -> u32 {
    state & 0xFFFF
}

/// A frame's status before the controller is done with it.
pub const PENDING: u8 = 0xFF;
/// Where the status is in a frame.
pub const STATUS: u64 = 2;

/// The first frame: where the queues are described.
pub fn init(queues: u32) -> [u32; 16] {
    let mut f = [0u32; 16];
    f[0] = (PENDING as u32) << 16;
    f[4] = 1; // no entry in the reply queue
    f[5] = 32;
    f[6] = queues;
    f
}

/// The description: the reply queue of `n` entries and its two counters.
pub fn queues(n: u32, replies: u32, produced: u32, consumed: u32) -> [u32; 8] {
    [0, n, replies, 0, produced, 0, consumed, 0]
}

/// The arrays there can be; past them, `target` is a physical disk's.
pub const LOGICAL: u16 = 64;

/// `cdb` to array or disk `target`: `len` bytes at `data` read or written.
pub fn pass(target: u16, cdb: &[u8], data: u32, len: u32, write: bool, sense: u32) -> [u32; 16] {
    let n = cdb.len().min(16);
    let (op, target) = if target < LOGICAL { (3, target) } else { (4, target - LOGICAL) };
    let mut f = [0u32; 16];
    f[0] = op | (SENSE_LEN as u32) << 8 | (PENDING as u32) << 16;
    f[1] = target as u32 & 0xFF | (n as u32) << 16 | 1 << 24;
    f[4] = 1
        | match (len, write) {
            (0, _) => 0,
            (_, true) => 1 << 3,
            (_, false) => 1 << 4,
        };
    f[5] = len;
    f[6] = sense;
    let mut c = [0u8; 16];
    c[..n].copy_from_slice(&cdb[..n]);
    for (w, b) in f[8..12].iter_mut().zip(c.chunks_exact(4)) {
        *w = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    }
    // Always one piece of memory: QEMU's controller refuses a frame without
    // one, and a command that moves nothing does not use it.
    (f[12], f[13]) = (data, len.max(512));
    f
}

/// What a frame's first word says once it is done; None: nothing is there.
pub fn outcome(word: u32, sense: &[u8]) -> Option<scsi::Outcome> {
    match (word >> 16) as u8 {
        0 => Some(scsi::Outcome::Good),
        // No such device, array or disk.
        0x0C => None,
        // The disk said no: its status.
        0x2D => Some(scsi::outcome((word >> 24) as u8, sense)),
        _ => Some(scsi::Outcome::Failed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scsi::Outcome;

    #[test]
    fn states() {
        assert_eq!(next(0xB000_0020), Next::Ready);
        assert_eq!(requests(0xB01E_0020), 32);
        assert_eq!(next(0xC000_0000), Next::Tell(7));
        assert_eq!(next(0x6000_0000), Next::Tell(0x18));
        assert_eq!(next(0x4000_0000), Next::Wait);
        assert_eq!(next(u32::MAX), Next::Broken, "taken out");
    }

    #[test]
    fn frames() {
        let f = pass(2, &[0x28, 1, 2, 3], 0x5000, 512, false, 0x6000);
        assert_eq!(f, [0x00FF_2003, 0x0104_0002, 0, 0, 0x11, 512, 0x6000, 0, 0x0302_0128, 0, 0, 0, 0x5000, 512, 0, 0]);
        let f = pass(LOGICAL + 9, &[0; 30], 0, 0, true, 0);
        assert_eq!((f[0] as u8, f[1], f[4]), (4, 0x0110_0009, 1));
        assert_eq!(init(0x7000)[6], 0x7000);
    }

    #[test]
    fn outcomes() {
        assert_eq!(outcome(0x0000_2003, &[]), Some(Outcome::Good));
        assert_eq!(outcome(0x000C_2003, &[]), None);
        assert_eq!(outcome(0x022D_2003, &[0x70, 0, 6]), Some(Outcome::Again));
        assert_eq!(outcome(0x022D_2003, &[0x70, 0, 3]), Some(Outcome::Failed));
        assert_eq!(outcome(0x002E_2003, &[]), Some(Outcome::Failed));
    }
}
