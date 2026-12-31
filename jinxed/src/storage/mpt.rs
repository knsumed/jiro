//! LSI's MPT controllers ("Fusion"): the SAS 1068 and the parallel 53C1030
//! VMware and VirtualBox show, and many servers have. The registers, the
//! messages jinxed sends (as words, in the machine's order), and the replies.

use super::scsi::{self, lun_bytes, SENSE_LEN};

/// 53C1030 (VMware's and VirtualBox's "LsiLogic"), SAS1064, SAS1068,
/// SAS1064E, SAS1068E, SAS1078.
pub const VENDOR: u16 = 0x1000;
pub const DEVICES: [u16; 6] = [0x0030, 0x0050, 0x0054, 0x0056, 0x0058, 0x0062];
pub const REGS_LEN: u64 = 0x80;

pub const DOORBELL: u64 = 0x00;
pub const INTR_STATUS: u64 = 0x30;
pub const INTR_MASK: u64 = 0x34;
pub const REQUEST_QUEUE: u64 = 0x40;
pub const REPLY_QUEUE: u64 = 0x44;

/// What to write to the doorbell: reset the controller's messages; send it
/// `n` words through the doorbell.
pub const MESSAGE_RESET: u32 = 0x40 << 24;
pub const fn handshake(n: usize) -> u32 {
    0x42 << 24 | (n as u32) << 16
}

/// Doorbell bits 28 to 31, the controller's state.
pub const STATE: u32 = 0xF << 28;
pub const READY: u32 = 1 << 28;
pub const OPERATIONAL: u32 = 2 << 28;

/// Interrupt status: the controller wrote to the doorbell; it has not yet
/// read what jinxed wrote.
pub const DOORBELL_WRITTEN: u32 = 1 << 0;
pub const DOORBELL_BUSY: u32 = 1 << 31;

/// No reply in the queue.
pub const NO_REPLY: u32 = u32::MAX;
/// The bytes of a reply frame jinxed gives the controller.
pub const REPLY_LEN: usize = 128;

/// The targets behind a controller: the 53C1030's are on a parallel SCSI
/// bus, itself with them.
pub fn targets(device: u16) -> u16 {
    if device == 0x0030 { PARALLEL } else { 128 }
}
pub const PARALLEL: u16 = 16;

/// IOC INIT: jinxed drives it, one bus of `targets`, 32-bit addresses.
pub fn ioc_init(targets: u16) -> [u32; 11] {
    let mut m = [0u32; 11];
    m[0] = 0x02 << 24 | 4;
    m[1] = 1 << 16 | (targets as u32) << 8;
    m[3] = REPLY_LEN as u32;
    // Made for version 1.5 of the interface.
    m[10] = 0x0105;
    m
}
/// Words of its answer.
pub const IOC_INIT_REPLY: usize = 5;

/// PORT ENABLE: looks for the disks behind the controller.
pub fn port_enable(id: u32) -> [u32; 3] {
    [0x06 << 24, 0, id]
}

/// SCSI IO, request `id`: `cdb` to a target's unit, `len` bytes at `data`
/// read or written.
#[allow(clippy::too_many_arguments)]
pub fn scsi_io(id: u32, target: u8, lun: u16, cdb: &[u8], data: u32, len: u32, write: bool, sense: u32) -> [u32; 14] {
    let mut m = [0u32; 14];
    let n = cdb.len().min(16);
    m[0] = target as u32;
    m[1] = n as u32 | (SENSE_LEN as u32) << 8;
    m[2] = id;
    let l = lun_bytes(lun);
    m[3] = u32::from_le_bytes([l[0], l[1], l[2], l[3]]);
    m[5] = match (len, write) {
        (0, _) => 0,
        (_, false) => 2 << 24,
        (_, true) => 1 << 24,
    };
    let mut c = [0u8; 16];
    c[..n].copy_from_slice(&cdb[..n]);
    for (w, b) in m[6..10].iter_mut().zip(c.chunks_exact(4)) {
        *w = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    }
    m[10] = len;
    m[11] = sense;
    // One simple 32-bit element: the last of the list.
    m[12] = (0xD1 | (write as u32) << 2) << 24 | len;
    m[13] = data;
    m
}

/// What came through the reply queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    /// Request `id` is done, with nothing to say.
    Done(u32),
    /// The frame at this address says more.
    Frame(u32),
}

pub fn reply(v: u32) -> Reply {
    if v >> 31 != 0 { Reply::Frame(v << 1) } else { Reply::Done(v) }
}

/// In the state of a SCSI IO (MPI_SCSI_STATE_NO_SCSI_STATUS).
const NO_STATUS: u8 = 0x04;

/// A reply frame to a SCSI IO of `len` bytes: whose, the outcome (None:
/// nothing is there), and the bytes moved.
pub fn frame(f: &[u32; 8], len: u32, sense: &[u8]) -> (u32, Option<scsi::Outcome>, u32) {
    let (status, state, ioc) = (f[3] as u8, (f[3] >> 8) as u8, (f[3] >> 16) as u16 & 0x7FFF);
    // The sense is there only when it says so.
    let sense = if state & 1 != 0 { sense } else { &[] };
    let outcome = match ioc {
        // The disk let go of the bus without a status: 0 is not "good".
        0 | 0x40 | 0x45 if state & NO_STATUS != 0 => Some(scsi::Outcome::Again),
        // Done; recovered; done with fewer bytes.
        0 | 0x40 | 0x45 => Some(scsi::outcome(status, sense)),
        // Busy; the task was ended, or the bus reset.
        2 | 0x48 | 0x4A..=0x4C => Some(scsi::Outcome::Again),
        // No such bus or target, nothing there.
        0x41..=0x43 => None,
        _ => Some(scsi::Outcome::Failed),
    };
    (f[2], outcome, if ioc == 0x45 { f[5].min(len) } else { len })
}

#[cfg(test)]
mod tests {
    use super::*;
    use scsi::Outcome;

    #[test]
    fn messages() {
        assert_eq!(handshake(11), 0x420B_0000);
        assert_eq!(ioc_init(targets(0x0054))[..4], [0x0200_0004, 0x0001_8000, 0, 128]);
        assert_eq!(ioc_init(targets(0x0030))[1], 0x0001_1000);
        let m = scsi_io(9, 3, 1, &[0x28, 1, 2, 3, 4], 0x5000, 512, false, 0x6000);
        assert_eq!(m, [3, 5 | 32 << 8, 9, 0x100, 0, 2 << 24, 0x0302_0128, 4, 0, 0, 512, 0x6000, 0xD100_0200, 0x5000]);
        let m = scsi_io(9, 3, 0, &[0; 99], 0x5000, 65536, true, 0x6000);
        assert_eq!((m[1] as u8, m[5], m[12]), (16, 1 << 24, 0xD501_0000));
    }

    #[test]
    fn replies() {
        assert_eq!(reply(9), Reply::Done(9));
        assert_eq!(reply(0x8000_0800), Reply::Frame(0x1000));
        let f = |status: u32, state: u32, ioc: u32| [0, 0, 9, status | state << 8 | ioc << 16, 0, 100, 0, 0];
        assert_eq!(frame(&f(0, 0, 0x45), 512, &[]), (9, Some(Outcome::Good), 100));
        assert_eq!(frame(&f(0, 0, 0x40), 512, &[]).2, 512);
        assert_eq!(frame(&f(2, 1, 0), 512, &[0x70, 0, 6]).1, Some(Outcome::Again));
        assert_eq!(frame(&f(2, 0, 0), 512, &[0x70, 0, 6]).1, Some(Outcome::Failed), "no sense given");
        for ioc in [0, 0x40, 0x45] {
            assert_eq!(frame(&f(0, 4, ioc), 512, &[]).1, Some(Outcome::Again), "no status");
        }
        assert_eq!(frame(&f(0, 0, 0x43), 512, &[]).1, None);
        assert_eq!(frame(&f(0, 0, 0x8043), 512, &[]).1, None, "with a log entry");
        assert_eq!(frame(&f(0, 0, 0x44), 512, &[]).1, Some(Outcome::Failed));
        assert_eq!(frame(&[u32::MAX; 8], 512, &[0xFF; 32]).1, Some(Outcome::Failed));
    }
}
