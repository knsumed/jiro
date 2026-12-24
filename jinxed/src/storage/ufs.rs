//! UFS, the flash of phones and of many small laptops, behind a UFSHCI
//! controller on PCI: the registers, and the packets (UPIU) that carry SCSI
//! commands and the few questions jinxed asks.

use super::scsi;

pub const REGS_LEN: u64 = 0x100;

pub const VERSION: u64 = 0x08;
pub const INTR_STATUS: u64 = 0x20;
pub const INTR_ENABLE: u64 = 0x24;
pub const STATUS: u64 = 0x30;
pub const ENABLE: u64 = 0x34;
/// Where the list of requests is (low, high), its doorbell, the requests to
/// clear, and whether it runs.
pub const LIST: u64 = 0x50;
pub const DOORBELL: u64 = 0x58;
pub const LIST_RUN: u64 = 0x60;
pub const LINK_COMMAND: u64 = 0x90;
pub const LINK_ARG: [u64; 3] = [0x94, 0x98, 0x9C];

/// Status: a device is there; the list may be used; link commands too.
pub const DEVICE_THERE: u32 = 1;
pub const LIST_READY: u32 = 1 << 1;
pub const LINK_READY: u32 = 1 << 3;
/// Interrupt status: a link command is done.
pub const LINK_DONE: u32 = 1 << 10;
/// DME_LINKSTARTUP.
pub const LINK_STARTUP: u32 = 0x16;

/// The units a device may have, each a disk.
pub const UNITS: u16 = 8;

/// Where the parts of a request are from its packet on (which starts on 128
/// bytes): the answer, and the piece of memory its data is in.
pub const ANSWER: u64 = 0x80;
pub const PIECE: u64 = 0x100;
pub const ANSWER_LEN: usize = 0x80;

/// The entry of the list for the packet at `packet`.
pub fn entry(version: u32, packet: u64, data: bool, write: bool) -> [u32; 8] {
    // Version 1 says "SCSI" (0), later ones "UFS" (1).
    let kind = (version >> 8 > 1) as u32;
    let way = match (data, write) {
        (false, _) => 0,
        (_, true) => 1,
        (_, false) => 2,
    };
    [
        kind << 28 | way << 25,
        0,
        0xF, // not done yet
        0,
        packet as u32,
        (packet >> 32) as u32,
        (ANSWER as u32 / 4) << 16 | (ANSWER_LEN as u32 / 4),
        (PIECE as u32 / 4) << 16 | data as u32,
    ]
}

/// The piece of `len` bytes (1 to 256 KiB) at `data`.
pub fn piece(data: u64, len: u32) -> [u32; 4] {
    [data as u32, (data >> 32) as u32, 0, len.wrapping_sub(1) & 0x3FFFF]
}

/// A packet with `cdb` for unit `lun`, moving `len` bytes.
pub fn command(lun: u8, cdb: &[u8], len: u32, write: bool) -> [u8; 32] {
    let mut p = [0u8; 32];
    p[0] = 0x01;
    p[1] = match (len, write) {
        (0, _) => 0,
        (_, true) => 0x20,
        (_, false) => 0x40,
    };
    p[2] = lun;
    p[12..16].copy_from_slice(&len.to_be_bytes());
    let n = cdb.len().min(16);
    p[16..16 + n].copy_from_slice(&cdb[..n]);
    p
}

/// "Are you there": NOP OUT.
pub const HELLO: [u8; 32] = [0; 32];

/// Sets, or reads, the flag that a device turns off once it is ready
/// (fDeviceInit).
pub fn ready_flag(set: bool) -> [u8; 32] {
    let mut p = [0u8; 32];
    p[0] = 0x16;
    (p[5], p[12]) = if set { (0x81, 0x06) } else { (0x01, 0x05) };
    p[13] = 1;
    p
}

/// Whether the answer to a question is good.
pub fn answered(entry: &[u32; 8], a: &[u8; ANSWER_LEN]) -> bool {
    entry[2] as u8 == 0 && matches!(a[0] & 0x3F, 0x20 | 0x36) && a[6] == 0
}

/// Whether `ready_flag(false)`'s answer says the device is not ready yet.
pub fn still_starting(a: &[u8; ANSWER_LEN]) -> bool {
    a[23] & 1 != 0
}

/// A command's answer: the outcome (None: no such unit), and the bytes of
/// `len` moved.
pub fn outcome(entry: &[u32; 8], a: &[u8; ANSWER_LEN], len: u32) -> (Option<scsi::Outcome>, u32) {
    if entry[2] as u8 != 0 || a[0] & 0x3F != 0x21 || a[6] != 0 {
        return (None, 0);
    }
    let sense_len = (a[32] as usize) << 8 | a[33] as usize;
    let left = u32::from_be_bytes([a[12], a[13], a[14], a[15]]);
    // Bytes not moved, when it says so.
    let left = if a[1] & 0x20 != 0 { left } else { 0 };
    (Some(scsi::outcome(a[7], &a[34..34 + sense_len.min(ANSWER_LEN - 34)])), len.saturating_sub(left))
}

#[cfg(test)]
mod tests {
    use super::*;
    use scsi::Outcome;

    #[test]
    fn a_request() {
        assert_eq!(entry(0x310, 0x1_0000_5000, true, false), [0x1400_0000, 0, 15, 0, 0x5000, 1, 0x0020_0020, 0x0040_0001]);
        assert_eq!(entry(0x110, 0x5000, false, false)[0], 0);
        assert_eq!(entry(0x200, 0x5000, true, true)[0], 0x1200_0000);
        assert_eq!(piece(0x9000, 65536), [0x9000, 0, 0, 65535]);
        let p = command(3, &[0x28, 9], 4096, false);
        assert_eq!((p[0], p[1], p[2], p[14], p[16], p[17]), (1, 0x40, 3, 16, 0x28, 9));
        assert_eq!(command(3, &[0; 40], 4096, true)[1], 0x20);
        assert_eq!(command(3, &[0], 0, true)[1], 0);
    }

    #[test]
    fn answers() {
        let mut e = entry(0x310, 0x5000, true, false);
        let mut a = [0u8; ANSWER_LEN];
        a[0] = 0x21;
        assert_eq!(outcome(&e, &a, 512), (None, 0), "not done");
        e[2] = 0;
        assert_eq!(outcome(&e, &a, 512), (Some(Outcome::Good), 512));
        (a[1], a[14]) = (0x20, 1);
        assert_eq!(outcome(&e, &a, 512).1, 256);
        (a[7], a[33], a[34], a[36]) = (2, 18, 0x70, 6);
        assert_eq!(outcome(&e, &a, 512).0, Some(Outcome::Again));
        a[32] = 0xFF;
        a[36] = 3;
        assert_eq!(outcome(&e, &a, 512).0, Some(Outcome::Failed));
        a[6] = 1;
        assert_eq!(outcome(&e, &a, 512).0, None);
        assert_eq!(outcome(&e, &[0xFF; ANSWER_LEN], 512).0, None);
    }

    #[test]
    fn questions() {
        let e = [0; 8];
        let mut a = [0u8; ANSWER_LEN];
        assert!(!answered(&e, &a));
        a[0] = 0x36;
        assert!(answered(&e, &a) && !still_starting(&a));
        a[23] = 1;
        assert!(still_starting(&a));
        a[6] = 0xFF;
        assert!(!answered(&e, &a));
        assert_eq!((ready_flag(true)[12], ready_flag(false)[12]), (6, 5));
    }
}
