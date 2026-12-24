//! VMware's paravirtual SCSI controller (pvscsi): its registers, the rings
//! jinxed shares with it, a request and a completion.

use super::scsi::{self, lun_bytes, SENSE_LEN};

pub const VENDOR_DEVICE: (u16, u16) = (0x15AD, 0x07C0);
pub const REGS_LEN: u64 = 0x5000;

pub const COMMAND: u64 = 0;
pub const COMMAND_DATA: u64 = 4;
pub const COMMAND_STATUS: u64 = 8;
pub const INTR_MASK: u64 = 0x2010;
pub const KICK_NON_RW: u64 = 0x3014;
pub const KICK_RW: u64 = 0x4018;

pub const CMD_ADAPTER_RESET: u32 = 1;
pub const CMD_SETUP_RINGS: u32 = 3;

// The shared page: counters that only go up, of each ring.
pub const REQ_PRODUCED: u64 = 0;
pub const CMP_PRODUCED: u64 = 12;
pub const CMP_CONSUMED: u64 = 16;

/// Entries in one page of each ring.
pub const REQUESTS: u32 = 32;
pub const COMPLETIONS: u32 = 128;
pub const REQUEST_LEN: u64 = 128;
pub const COMPLETION_LEN: u64 = 32;

/// What SETUP_RINGS is told, a word at a time: one page for each ring, and
/// the shared one (page numbers).
pub fn setup(state: u64, requests: u64, completions: u64) -> [u32; 132] {
    let mut d = [0u32; 132];
    (d[0], d[1]) = (1, 1);
    for (at, page) in [(2, state), (4, requests), (4 + 64, completions)] {
        let n = page / crate::memory::PAGE;
        (d[at], d[at + 1]) = (n as u32, (n >> 32) as u32);
    }
    d
}

/// Request `id` (not 0): `cdb` to a target's unit, `len` bytes at `data`
/// read or written.
#[allow(clippy::too_many_arguments)]
pub fn request(id: u32, target: u8, lun: u16, cdb: &[u8], data: u64, len: u32, write: bool, sense: u64) -> [u8; REQUEST_LEN as usize] {
    let mut r = [0u8; REQUEST_LEN as usize];
    r[..4].copy_from_slice(&id.to_le_bytes());
    r[8..16].copy_from_slice(&data.to_le_bytes());
    r[16..20].copy_from_slice(&len.to_le_bytes());
    r[24..32].copy_from_slice(&sense.to_le_bytes());
    r[32] = SENSE_LEN as u8;
    r[36] = match (len, write) {
        (0, _) => 1 << 2,
        (_, false) => 1 << 3,
        (_, true) => 1 << 4,
    };
    let n = cdb.len().min(16);
    r[40..40 + n].copy_from_slice(&cdb[..n]);
    r[56] = n as u8;
    r[57..65].copy_from_slice(&lun_bytes(lun));
    r[65] = 0x20; // a simple tag
    r[67] = target;
    r
}

/// A completion of a request for `len` bytes: whose, the outcome (None:
/// nothing is there), and the bytes moved.
pub fn completion(c: &[u8; COMPLETION_LEN as usize], len: u32, sense: &[u8]) -> (u64, Option<scsi::Outcome>, u32) {
    let word = |at: usize| u64::from_le_bytes([c[at], c[at + 1], c[at + 2], c[at + 3], c[at + 4], c[at + 5], c[at + 6], c[at + 7]]);
    let (host, status) = (c[20] as u16 | (c[21] as u16) << 8, c[22]);
    let outcome = match host {
        // Done, whatever the disk says of it; or done, with fewer bytes.
        0 | 0x0A..=0x0C => Some(scsi::outcome(status, sense)),
        // No answer to the selection.
        0x11 => None,
        // The bus was reset.
        0x22 | 0x23 | 0x25 => Some(scsi::Outcome::Again),
        _ if status != 0 => Some(scsi::outcome(status, sense)),
        _ => Some(scsi::Outcome::Failed),
    };
    // It counts them only when there are fewer.
    (word(0), outcome, if host == 0x0C { word(8).min(len as u64) as u32 } else { len })
}

#[cfg(test)]
mod tests {
    use super::*;
    use scsi::Outcome;

    #[test]
    fn the_rings_are_named_by_page() {
        let d = setup(0x5000, 0x6000, 0x1_0000_7000);
        assert_eq!(d[..8], [1, 1, 5, 0, 6, 0, 0, 0]);
        assert_eq!(d[68..72], [0x100007, 0, 0, 0]);
    }

    #[test]
    fn a_request() {
        let r = request(7, 2, 1, &[0x28, 0, 0, 0, 0, 9, 0, 0, 1, 0], 0x1234, 512, false, 0x9000);
        assert_eq!((r[0], r[8], r[9], r[17], r[36]), (7, 0x34, 0x12, 2, 8));
        assert_eq!((r[40], r[45], r[56], r[58], r[67]), (0x28, 9, 10, 1, 2));
        assert_eq!(request(7, 2, 1, &[], 0, 512, true, 0)[36], 16);
        assert_eq!(request(7, 2, 1, &[0; 40], 0, 0, true, 0)[36], 4);
    }

    #[test]
    fn completions() {
        let mut c = [0u8; 32];
        (c[0], c[9]) = (7, 1);
        assert_eq!(completion(&c, 512, &[]), (7, Some(Outcome::Good), 512));
        c[20] = 0x0C;
        assert_eq!(completion(&c, 512, &[]), (7, Some(Outcome::Good), 256));
        assert_eq!(completion(&c, 8, &[]).2, 8);
        (c[20], c[22]) = (0, 2);
        assert_eq!(completion(&c, 512, &[0x70, 0, 6]).1, Some(Outcome::Again));
        assert_eq!(completion(&c, 512, &[0x70, 0, 3]).1, Some(Outcome::Failed));
        (c[20], c[22]) = (0x11, 0);
        assert_eq!(completion(&c, 512, &[]).1, None);
        c[20] = 0x20;
        assert_eq!(completion(&c, 512, &[]).1, Some(Outcome::Failed));
        assert_eq!(completion(&[0xFF; 32], 512, &[0xFF; 32]), (u64::MAX, Some(Outcome::Failed), 512));
    }
}
