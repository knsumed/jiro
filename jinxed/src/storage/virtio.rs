//! virtio disks of virtual machines, but for the hardware: where a modern
//! device keeps its registers, the features jinxed takes, virtio-blk's
//! requests, and virtio-scsi's.

use super::scsi::{self, lun_bytes};
use super::{wide, MAX_RUN, SECTOR};

// Device status bits.
pub const ACKNOWLEDGE: u8 = 1;
pub const DRIVER: u8 = 2;
pub const DRIVER_OK: u8 = 4;
pub const FEATURES_OK: u8 = 8;

/// Features of any device: the modern interface, and memory reached as the
/// platform says (as jinxed does).
pub const VERSION_1: u64 = 1 << 32;
pub const ACCESS_PLATFORM: u64 = 1 << 33;
// virtio-blk's.
const SIZE_MAX: u64 = 1 << 1;
const READ_ONLY: u64 = 1 << 5;
const BLK_SIZE: u64 = 1 << 6;
pub const FLUSH: u64 = 1 << 9;
const DISCARD: u64 = 1 << 13;
/// What jinxed takes from virtio-blk.
pub const BLK_FEATURES: u64 = SIZE_MAX | READ_ONLY | BLK_SIZE | FLUSH | DISCARD;

/// A part of a device's registers: its BAR, where in it, and its bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Part {
    pub bar: u8,
    pub at: u32,
    pub len: u32,
}

/// Where a modern device has what jinxed uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modern {
    pub common: Part,
    pub notify: Part,
    /// Bytes between two queues' notify registers.
    pub notify_step: u32,
    pub config: Part,
}

/// The bytes of the common registers jinxed reads and writes.
pub const COMMON_LEN: u32 = 0x38;

/// A modern device's parts, from its PCI capabilities, read a word at a
/// time with `read`. None if one is missing.
pub fn modern(read: impl Fn(u8) -> u32) -> Option<Modern> {
    // Status: it has a list of capabilities.
    if read(4) >> 16 & 1 << 4 == 0 {
        return None;
    }
    let mut m = Modern::default();
    let mut at = read(0x34) as u8 & !3;
    // 48 fit in the space after the header: a list that loops ends.
    for _ in 0..48 {
        if at < 0x40 {
            break;
        }
        let head = read(at);
        // Vendor's own (9): virtio's. The first of each kind is the one a
        // driver should take.
        if head as u8 == 9 && at <= 0xEC {
            let part = Part { bar: read(at + 4) as u8, at: read(at + 8), len: read(at + 12) };
            let kind = (head >> 24) as u8;
            let place = match kind {
                1 => Some(&mut m.common),
                2 => Some(&mut m.notify),
                4 => Some(&mut m.config),
                _ => None,
            };
            if let Some(p) = place.filter(|p| p.len == 0 && part.bar < 6 && part.len > 0) {
                *p = part;
                if kind == 2 {
                    m.notify_step = read(at + 16);
                }
            }
        }
        at = (head >> 8) as u8 & !3;
    }
    (m.common.len >= COMMON_LEN && m.notify.len >= 2 && m.config.len > 0).then_some(m)
}

/// What jinxed needs of a virtio-blk device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Blk {
    pub sectors: u32,
    pub shift: u8,
    /// Most sectors in one request.
    pub most: usize,
    /// Most sectors in one discard; 0: it takes none.
    pub discard: u32,
}

/// A virtio-blk device, from the features taken and its configuration, read
/// a word at a time with `read`. None if its blocks are not ones jinxed takes.
pub fn blk(features: u64, read: impl Fn(u32) -> u32) -> Option<Blk> {
    let has = |f: u64| features & f != 0;
    let capacity = read(0) as u64 | (read(4) as u64) << 32;
    let shift = if has(BLK_SIZE) { wide::shift(read(20))? } else { 0 };
    let most = if has(SIZE_MAX) { (read(8) as usize / SECTOR) >> shift << shift } else { MAX_RUN };
    let discard = if has(DISCARD) { read(36) } else { 0 };
    let sectors = wide::sectors(capacity >> shift, shift);
    (sectors > 0 && most > 0).then_some(Blk { sectors, shift, most: most.min(MAX_RUN), discard })
}

pub const BLK_IN: u32 = 0;
pub const BLK_OUT: u32 = 1;
pub const BLK_FLUSH: u32 = 4;
pub const BLK_DISCARD: u32 = 11;

/// The header of a virtio-blk request.
pub fn blk_header(kind: u32, sector: u64) -> [u8; 16] {
    let mut h = [0u8; 16];
    h[..4].copy_from_slice(&kind.to_le_bytes());
    h[8..].copy_from_slice(&sector.to_le_bytes());
    h
}

/// The data of a discard of `n` sectors from `sector` on.
pub fn blk_discard(sector: u64, n: u32) -> [u8; 16] {
    let mut d = [0u8; 16];
    d[..8].copy_from_slice(&sector.to_le_bytes());
    d[8..12].copy_from_slice(&n.to_le_bytes());
    d
}

pub const SCSI_REQUEST: usize = 51;
pub const SCSI_RESPONSE: usize = 12 + 96;

/// virtio-scsi's request for `cdb` to a target's unit.
pub fn scsi_request(target: u8, lun: u16, cdb: &[u8]) -> [u8; SCSI_REQUEST] {
    let mut r = [0u8; SCSI_REQUEST];
    let l = lun_bytes(lun);
    r[..4].copy_from_slice(&[1, target, l[0] | 0x40, l[1]]);
    let n = cdb.len().min(32);
    r[19..19 + n].copy_from_slice(&cdb[..n]);
    r
}

/// What virtio-scsi's response says: the outcome, and the bytes asked for
/// that were not moved. None: nothing is there.
pub fn scsi_response(r: &[u8; SCSI_RESPONSE]) -> Option<(scsi::Outcome, u32)> {
    let word = |at: usize| u32::from_le_bytes([r[at], r[at + 1], r[at + 2], r[at + 3]]);
    let sense = &r[12..12 + (word(0) as usize).min(96)];
    match r[11] {
        0 => Some((scsi::outcome(r[10], sense), word(4))),
        // A reset, or the device is busy.
        4 | 5 => Some((scsi::Outcome::Again, 0)),
        // No such target.
        3 => None,
        _ => Some((scsi::Outcome::Failed, 0)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A configuration space with virtio's capabilities at 0x40 on.
    fn space(caps: &[(u8, u8, u32, u32)]) -> [u8; 256] {
        let mut s = [0u8; 256];
        s[6] = 1 << 4;
        s[0x34] = 0x40;
        for (i, &(kind, bar, at, len)) in caps.iter().enumerate() {
            let c = 0x40 + 20 * i;
            s[c] = 9;
            s[c + 1] = if i + 1 < caps.len() { c as u8 + 20 } else { 0 };
            s[c + 2] = 20;
            s[c + 3] = kind;
            s[c + 4] = bar;
            s[c + 8..c + 12].copy_from_slice(&at.to_le_bytes());
            s[c + 12..c + 16].copy_from_slice(&len.to_le_bytes());
            s[c + 16..c + 20].copy_from_slice(&4u32.to_le_bytes());
        }
        s
    }

    fn find(s: &[u8; 256]) -> Option<Modern> {
        modern(|at| u32::from_le_bytes(s[at as usize..at as usize + 4].try_into().unwrap()))
    }

    #[test]
    fn a_modern_device_s_registers() {
        let s = space(&[(5, 0, 0, 0), (2, 4, 0x3000, 0x1000), (4, 4, 0x2000, 0x1000), (3, 4, 0x1000, 0x1000), (1, 4, 0, 0x1000)]);
        let m = find(&s).unwrap();
        assert_eq!(m.common, Part { bar: 4, at: 0, len: 0x1000 });
        assert_eq!((m.notify, m.notify_step), (Part { bar: 4, at: 0x3000, len: 0x1000 }, 4));
        assert_eq!(m.config.at, 0x2000);
    }

    #[test]
    fn bad_capabilities() {
        // One missing, one too short, a bar there is not.
        assert_eq!(find(&space(&[(2, 4, 0x3000, 0x1000), (4, 4, 0x2000, 0x1000)])), None);
        assert_eq!(find(&space(&[(1, 4, 0, 8), (2, 4, 0x3000, 0x1000), (4, 4, 0x2000, 0x1000)])), None);
        assert_eq!(find(&space(&[(1, 9, 0, 0x1000), (2, 4, 0x3000, 0x1000), (4, 4, 0x2000, 0x1000)])), None);
        // A list that loops, points into the header or past the end, and noise.
        let mut s = space(&[(5, 0, 0, 0)]);
        s[0x41] = 0x40;
        assert_eq!(find(&s), None);
        s[0x41] = 0x10;
        assert_eq!(find(&s), None);
        s[0x41] = 0xFC;
        (s[0xFC], s[0xFD]) = (9, 0xFC);
        assert_eq!(find(&s), None);
        assert_eq!(find(&[0xFF; 256]), None);
        assert_eq!(find(&[0; 256]), None);
    }

    fn config(words: &[(u32, u32)]) -> impl Fn(u32) -> u32 + '_ {
        |at| words.iter().find(|w| w.0 == at).map_or(0, |w| w.1)
    }

    #[test]
    fn a_blk_device() {
        let c = [(0, 0x20000), (8, 4096), (20, 4096), (36, 1000)];
        assert_eq!(blk(0, config(&c)), Some(Blk { sectors: 0x20000, shift: 0, most: 128, discard: 0 }));
        assert_eq!(blk(BLK_FEATURES, config(&c)), Some(Blk { sectors: 0x20000, shift: 3, most: 8, discard: 1000 }));
        assert_eq!(blk(0, config(&[(4, 1)])).unwrap().sectors, u32::MAX);
        // Nothing on it; blocks jinxed does not take; requests too small.
        assert_eq!(blk(0, config(&[])), None);
        assert_eq!(blk(BLK_SIZE, config(&[(0, 8), (20, 520)])), None);
        assert_eq!(blk(BLK_SIZE | SIZE_MAX, config(&[(0, 8), (20, 4096), (8, 512)])), None);
        assert_eq!(blk(BLK_SIZE, config(&[(0, 7), (20, 4096)])), None);
    }

    #[test]
    fn requests() {
        assert_eq!(blk_header(BLK_OUT, 0x102), [1, 0, 0, 0, 0, 0, 0, 0, 2, 1, 0, 0, 0, 0, 0, 0]);
        assert_eq!(blk_discard(8, 16)[8..], [16, 0, 0, 0, 0, 0, 0, 0]);
        let r = scsi_request(3, 5, &[0x12, 0, 0, 0, 36, 0]);
        assert_eq!((&r[..8], &r[19..25]), (&[1, 3, 0x40, 5, 0, 0, 0, 0][..], &[0x12, 0, 0, 0, 36, 0][..]));
        let mut a = [0u8; SCSI_RESPONSE];
        assert_eq!(scsi_response(&a), Some((scsi::Outcome::Good, 0)));
        (a[4], a[10], a[0], a[12], a[14]) = (9, 2, 18, 0x70, 6);
        assert_eq!(scsi_response(&a), Some((scsi::Outcome::Again, 9)));
        a[11] = 3;
        assert_eq!(scsi_response(&a), None);
        assert_eq!(scsi_response(&[0xFF; SCSI_RESPONSE]), Some((scsi::Outcome::Failed, 0)));
    }
}
