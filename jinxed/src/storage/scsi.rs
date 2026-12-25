//! SCSI disks, whatever they are behind: virtio-scsi, VMware's pvscsi, LSI's
//! and MegaRAID controllers, UFS, and USB disks. The commands, what a disk
//! answers when jinxed asks what it is, and what a failed command means.

use super::wide;
use crate::usb::msc;

pub use msc::{read, write, SYNC_CACHE};

/// Bytes of sense data jinxed asks for.
pub const SENSE_LEN: usize = 32;
/// Tries of a command a disk was not ready for.
pub const TRIES: u32 = 4;
/// The units of a target jinxed looks at (REPORT LUNS).
pub const MAX_LUNS: usize = 8;

const READ_CAPACITY_16: [u8; 16] = [0x9E, 0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 32, 0, 0];
const REPORT_LUNS: [u8; 12] = [0xA0, 0, 0, 0, 0, 0, 0, 0, 0, LUNS_LEN as u8, 0, 0];
/// START STOP UNIT: start, and answer at once: a hard disk takes seconds.
const START: [u8; 6] = [0x1B, 1, 0, 0, 1, 0];
pub const UNMAP: u8 = 0x42;
/// Times a disk is asked if it is ready, about 100 ms apart: one that says
/// nothing of why not, and one that is starting (15 s).
const READY_TRIES: [u32; 2] = [5, 150];
const LUNS_LEN: usize = 8 + 8 * MAX_LUNS;

/// INQUIRY for page `page` of what a disk knows of itself.
fn page(page: u8) -> [u8; 6] {
    [0x12, 1, page, 0, 64, 0]
}

/// What a command came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Good,
    /// Not done, but it may be if it is asked again: something changed (unit
    /// attention: the first command after a reset), or the disk was busy.
    Again,
    /// The disk is starting, or waits to be told to.
    NotReady,
    /// It does not know the command.
    Refused,
    Failed,
}

/// What a controller says of a command: the outcome (None: nothing is
/// there), and the bytes moved.
pub type Answer = (Option<Outcome>, u32);

/// The kind of failure (sense key) `sense` tells.
fn key(sense: &[u8]) -> Option<u8> {
    match sense.first()? & 0x7F {
        0x70 | 0x71 => sense.get(2).map(|k| k & 0xF),
        0x72 | 0x73 => sense.get(1).map(|k| k & 0xF),
        _ => None,
    }
}

/// Whether `sense` says that the disk is starting, or waits to be told to:
/// not that a reader has no card, or that someone must do something.
fn starting(sense: &[u8]) -> bool {
    let at = if sense.first().is_some_and(|b| b & 0x7F >= 0x72) { 2 } else { 12 };
    matches!(sense.get(at..at + 2), Some([4, 0..=2]))
}

pub fn outcome(status: u8, sense: &[u8]) -> Outcome {
    match (status, key(sense)) {
        // Good, or recovered: done, the disk says it took some trying.
        (0, _) | (2, Some(1)) => Outcome::Good,
        // Unit attention, aborted, busy, too many commands.
        (2, Some(6 | 0xB)) | (0x08 | 0x28, _) => Outcome::Again,
        (2, Some(2)) if starting(sense) => Outcome::NotReady,
        (2, Some(5)) => Outcome::Refused,
        _ => Outcome::Failed,
    }
}

/// What a failed SYNCHRONIZE CACHE came to on a USB stick, which gave
/// `sense` when asked: many do not know the command, and some of those do
/// not even say so.
pub fn unflushed(sense: &[u8]) -> Outcome {
    match key(sense) {
        None | Some(0) => Outcome::Refused,
        _ => outcome(2, sense),
    }
}

/// UNMAP of the `n` blocks from `lba` on: the command, and its data.
pub fn unmap(lba: u64, n: u32) -> ([u8; 10], [u8; 24]) {
    let mut d = [0u8; 24];
    d[1] = 22; // bytes after this field
    d[3] = 16; // one range
    d[8..16].copy_from_slice(&lba.to_be_bytes());
    d[16..20].copy_from_slice(&n.to_be_bytes());
    ([UNMAP, 0, 0, 0, 0, 0, 0, 0, 24, 0], d)
}

/// A target's unit, as jinxed asks it things before it is used.
pub trait Unit {
    /// Runs a command that reads into `out` (empty: no data); what the disk
    /// did not send is zeros.
    fn ask(&mut self, cdb: &[u8], out: &mut [u8]) -> Result<(), Outcome>;
    /// About 100 ms; false once the disk is gone, or if it is `starting` and
    /// there is no time to wait for it.
    fn pause(&mut self, starting: bool) -> bool;
}

/// What a disk is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Disk {
    /// Of 512 bytes, whatever its blocks are.
    pub sectors: u64,
    /// Sectors in one of its blocks, as a power of two.
    pub shift: u8,
    pub model: [u8; 25],
    pub model_len: usize,
    /// Most blocks one UNMAP frees; 0: it does not take the command.
    pub unmap: u32,
}

impl Disk {
    /// One not looked at yet.
    pub const NONE: Disk = Disk { sectors: 0, shift: 0, model: [0; 25], model_len: 0, unmap: 0 };

    pub fn model(&self) -> &str {
        core::str::from_utf8(&self.model[..self.model_len]).unwrap_or("disk")
    }
}

/// The last block and the block size in a READ CAPACITY (10) answer.
fn capacity10(b: &[u8; 8]) -> (u32, u32) {
    let word = |at: usize| u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
    (word(0), word(4))
}

/// Asks a unit what it is: a disk, its size and its name; an error if it is
/// not one jinxed can use, `NotReady` if it may be one once it has started. `simple`: a USB stick, asked only what every one knows
/// (some never answer again after a command they do not know).
pub fn identify(u: &mut impl Unit, simple: bool) -> Result<Disk, Outcome> {
    let mut b = [0u8; msc::INQUIRY_LEN as usize];
    u.ask(&msc::INQUIRY, &mut b)?;
    // The top bits: nothing at this number.
    if !msc::is_disk(&b) || b[0] >> 5 != 0 {
        return Err(Outcome::Failed);
    }
    let mut d = Disk::NONE;
    d.model_len = msc::model(&b, &mut d.model);
    // A disk just plugged in first says so (unit attention), or that it is
    // getting ready.
    let (mut tries, mut told) = ([0; 2], false);
    while let Err(e) = u.ask(&msc::TEST_UNIT_READY, &mut []) {
        // A stick only says why when it is asked.
        let mut sense = [0; 18];
        let _ = u.ask(&msc::REQUEST_SENSE, &mut sense);
        let starts = e == Outcome::NotReady || outcome(2, &sense) == Outcome::NotReady;
        let n = &mut tries[starts as usize];
        *n += 1;
        if !told && (starts || *n == 2 && !simple) {
            told = true;
            let _ = u.ask(&START, &mut []);
        }
        if *n == READY_TRIES[starts as usize] || !u.pause(starts) {
            return Err(if starts { Outcome::NotReady } else { Outcome::Failed });
        }
    }
    size(u, simple, d).ok_or(Outcome::Failed)
}

/// The rest of what `identify` asks a disk that is ready.
fn size(u: &mut impl Unit, simple: bool, mut d: Disk) -> Option<Disk> {
    let mut b = [0u8; 8];
    u.ask(&msc::READ_CAPACITY, &mut b).ok()?;
    let (last, size) = capacity10(&b);
    let (mut blocks, mut thin) = (last as u64 + 1, false);
    if !simple || last == u32::MAX {
        let mut b = [0u8; 32];
        let known = u.ask(&READ_CAPACITY_16, &mut b).is_ok();
        let long = u64::from_be_bytes(b[..8].try_into().ok()?);
        if known && long >= last as u64 && b[8..12] == size.to_be_bytes() {
            blocks = long.saturating_add(1);
            thin = b[14] & 0x80 != 0;
        } else if last == u32::MAX {
            return None;
        }
    }
    d.shift = wide::shift(size)?;
    d.sectors = wide::sectors(blocks, d.shift);
    if thin && !simple {
        d.unmap = unmaps(u);
    }
    (d.sectors > 0).then_some(d)
}

/// Most blocks one UNMAP takes, from the pages that say so; 0 for none.
fn unmaps(u: &mut impl Unit) -> u32 {
    let mut b = [0u8; 64];
    if u.ask(&page(0xB2), &mut b).is_err() || b[1] != 0xB2 || b[5] & 0x80 == 0 {
        return 0;
    }
    b = [0; 64];
    if u.ask(&page(0xB0), &mut b).is_err() || b[1] != 0xB0 {
        return 0;
    }
    let word = |at: usize| u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
    // Ranges in one command: one at least.
    if word(24) == 0 { 0 } else { word(20) }
}

/// The units of a target, into `out`: how many. Just unit 0 when it cannot
/// say.
pub fn luns(u: &mut impl Unit, out: &mut [u16; MAX_LUNS]) -> usize {
    let mut b = [0u8; LUNS_LEN];
    let n = match u.ask(&REPORT_LUNS, &mut b) {
        Ok(()) => (u32::from_be_bytes([b[0], b[1], b[2], b[3]]) / 8) as usize,
        Err(_) => 0,
    };
    let mut k = 0;
    for e in b[8..].chunks_exact(8).take(n) {
        // Numbers of one level, below 16384; others are left out.
        if e[0] >> 6 <= 1 && e[2..].iter().all(|&b| b == 0) {
            out[k] = (e[0] as u16 & 0x3F) << 8 | e[1] as u16;
            k += 1;
        }
    }
    if k == 0 {
        out[0] = 0;
        k = 1;
    }
    k
}

/// Unit `lun` as SCSI writes it in 8 bytes.
pub fn lun_bytes(lun: u16) -> [u8; 8] {
    let [hi, lo] = lun.to_be_bytes();
    // Past 255 it takes the "flat" form.
    [if hi == 0 { 0 } else { 0x40 | hi & 0x3F }, lo, 0, 0, 0, 0, 0, 0]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A disk that answers as told: (first bytes of the command, answer).
    struct Fake {
        answers: Vec<(Vec<u8>, Result<Vec<u8>, ()>)>,
        /// TEST UNIT READY fails this many times first, and why.
        waits: u32,
        why: Outcome,
        asked: Vec<u8>,
        there: bool,
    }

    impl Unit for Fake {
        fn ask(&mut self, cdb: &[u8], out: &mut [u8]) -> Result<(), Outcome> {
            self.asked.push(cdb[0]);
            out.fill(0);
            if cdb[0] == 0 {
                if self.waits > 0 {
                    self.waits -= 1;
                    return Err(self.why);
                }
                return Ok(());
            }
            let a = &self.answers.iter().find(|(c, _)| cdb.starts_with(c)).ok_or(Outcome::Failed)?.1;
            let a = a.clone().map_err(|_| Outcome::Failed)?;
            let n = a.len().min(out.len());
            out[..n].copy_from_slice(&a[..n]);
            Ok(())
        }

        fn pause(&mut self, _: bool) -> bool {
            self.there
        }
    }

    fn inquiry() -> Vec<u8> {
        let mut b = vec![0u8; 36];
        b[8..16].copy_from_slice(b"QEMU    ");
        b[16..32].copy_from_slice(b"QEMU HARDDISK   ");
        b
    }

    fn cap10(last: u32, size: u32) -> Vec<u8> {
        [last.to_be_bytes(), size.to_be_bytes()].concat()
    }

    fn cap16(last: u64, size: u32, thin: u8) -> Vec<u8> {
        let mut b = vec![0u8; 32];
        b[..8].copy_from_slice(&last.to_be_bytes());
        b[8..12].copy_from_slice(&size.to_be_bytes());
        b[14] = thin;
        b
    }

    fn limits(blocks: u32, ranges: u32) -> Vec<u8> {
        let mut b = vec![0u8; 64];
        b[1] = 0xB0;
        b[20..24].copy_from_slice(&blocks.to_be_bytes());
        b[24..28].copy_from_slice(&ranges.to_be_bytes());
        b
    }

    fn fake(answers: Vec<(Vec<u8>, Result<Vec<u8>, ()>)>) -> Fake {
        let mut a = vec![(vec![0x12, 0], Ok(inquiry())), (vec![0x03], Ok(vec![]))];
        a.extend(answers);
        Fake { answers: a, waits: 0, why: Outcome::Failed, asked: vec![], there: true }
    }

    #[test]
    fn a_disk_of_large_blocks_that_frees_them() {
        let mut f = fake(vec![
            (vec![0x25], Ok(cap10(16383, 4096))),
            (vec![0x9E, 0x10], Ok(cap16(16383, 4096, 0x80))),
            (vec![0x12, 1, 0xB2], Ok(vec![0, 0xB2, 0, 4, 0, 0x80])),
            (vec![0x12, 1, 0xB0], Ok(limits(4096, 255))),
        ]);
        f.waits = 2;
        let d = identify(&mut f, false).unwrap();
        assert_eq!((d.sectors, d.shift, d.unmap, d.model()), (131072, 3, 4096, "QEMU QEMU HARDDISK"));
        assert!(f.asked.contains(&0x1B), "told to start");
    }

    #[test]
    fn a_stick_is_asked_little() {
        let mut f = fake(vec![(vec![0x25], Ok(cap10(131071, 512)))]);
        let d = identify(&mut f, true).unwrap();
        assert_eq!((d.sectors, d.shift, d.unmap), (131072, 0, 0));
        assert_eq!(f.asked, [0x12, 0, 0x25]);
    }

    #[test]
    fn large_disks_and_what_they_say_wrong() {
        let id = |c10, c16: Result<Vec<u8>, ()>| identify(&mut fake(vec![(vec![0x25], Ok(c10)), (vec![0x9E], c16)]), true).ok();
        let d = id(cap10(u32::MAX, 512), Ok(cap16(8 << 30, 512, 0))).unwrap();
        assert_eq!(d.sectors, (8 << 30) + 1);
        assert_eq!(id(cap10(u32::MAX, 512), Ok(cap16(u64::MAX, 512, 0))).unwrap().sectors, u64::MAX >> 9);
        assert!(id(cap10(u32::MAX, 512), Err(())).is_none());
        assert!(id(cap10(u32::MAX, 512), Ok(cap16(3, 512, 0))).is_none(), "two sizes");
        assert!(id(cap10(u32::MAX, 512), Ok(cap16(8 << 30, 4096, 0))).is_none(), "two block sizes");
        for size in [0, 1, 520, 4224, 65536, u32::MAX] {
            assert!(id(cap10(1000, size), Err(())).is_none(), "{size}");
        }
        assert!(id(cap10(0, 0), Err(())).is_none());
    }

    #[test]
    fn what_is_not_a_disk_or_does_not_answer() {
        for first in [5, 0x1F, 0x20, 0x7F] {
            let mut f = fake(vec![(vec![0x25], Ok(cap10(1000, 512)))]);
            f.answers[0].1 = Ok(vec![first]);
            assert!(identify(&mut f, false).is_err(), "{first}");
        }
        let mut f = fake(vec![]);
        f.waits = 100;
        assert!(identify(&mut f, false).is_err());
        assert_eq!(f.asked.iter().filter(|&&c| c == 0).count(), 5);
        let mut f = fake(vec![]);
        (f.waits, f.there) = (100, false);
        assert!(identify(&mut f, false).is_err());
        assert_eq!(f.asked, [0x12, 0, 3], "gone: asked nothing more");
        let mut f = fake(vec![]);
        f.answers.clear();
        assert!(identify(&mut f, false).is_err());
    }

    #[test]
    fn a_disk_that_has_to_start_is_told_to_and_waited_for() {
        let ready = || fake(vec![(vec![0x25], Ok(cap10(131071, 512)))]);
        for simple in [false, true] {
            let mut f = ready();
            (f.waits, f.why) = (100, Outcome::NotReady);
            assert_eq!(identify(&mut f, simple).unwrap().sectors, 131072);
            assert_eq!(f.asked.iter().filter(|&&c| c == START[0]).count(), 1);
            // Not for ever, and not at all when there is no time.
            let mut f = ready();
            (f.waits, f.why) = (1000, Outcome::NotReady);
            assert_eq!(identify(&mut f, simple), Err(Outcome::NotReady));
            assert_eq!(f.waits, 1000 - READY_TRIES[1]);
            let mut f = ready();
            (f.waits, f.why, f.there) = (100, Outcome::NotReady, false);
            assert_eq!(identify(&mut f, simple), Err(Outcome::NotReady));
            assert_eq!(f.asked, [0x12, 0, 3, START[0]]);
        }
        // A stick says so in its sense data.
        let mut f = ready();
        f.waits = 100;
        f.answers[1].1 = Ok(vec![0x70, 0, 2, 0, 0, 0, 0, 10, 0, 0, 0, 0, 4, 1, 0, 0, 0, 0]);
        assert_eq!(identify(&mut f, true).unwrap().sectors, 131072);
        // A reader without a card does not start.
        let mut f = ready();
        f.waits = 100;
        f.answers[1].1 = Ok(vec![0x70, 0, 2, 0, 0, 0, 0, 10, 0, 0, 0, 0, 0x3A, 0, 0, 0, 0, 0]);
        assert_eq!(identify(&mut f, true), Err(Outcome::Failed));
        assert_eq!(f.waits, 95);
    }

    #[test]
    fn a_disk_that_takes_no_unmap() {
        for (b2, b0) in [
            (vec![0, 0xB2, 0, 4, 0, 0], limits(4096, 1)),
            (vec![0, 0x80, 0, 4, 0, 0x80], limits(4096, 1)),
            (vec![0, 0xB2, 0, 4, 0, 0x80], limits(4096, 0)),
            (vec![0, 0xB2, 0, 4, 0, 0x80], vec![]),
        ] {
            let mut f = fake(vec![(vec![0x12, 1, 0xB2], Ok(b2)), (vec![0x12, 1, 0xB0], Ok(b0))]);
            assert_eq!(unmaps(&mut f), 0);
        }
    }

    #[test]
    fn units_are_listed_and_bad_lists_are_not_believed() {
        let list = |n: u32, e: &[[u8; 8]]| {
            let mut b = n.to_be_bytes().to_vec();
            b.extend([0; 4]);
            b.extend(e.concat());
            b
        };
        let ask = |a| {
            let mut out = [99; MAX_LUNS];
            let n = luns(&mut fake(vec![(vec![0xA0], a)]), &mut out);
            out[..n].to_vec()
        };
        let one = |a, b| [a, b, 0, 0, 0, 0, 0, 0];
        assert_eq!(ask(Ok(list(24, &[one(0, 0), one(0, 5), one(0x41, 2)]))), [0, 5, 258]);
        assert_eq!(ask(Ok(list(16, &[one(0xC1, 1), [0, 1, 0, 2, 0, 0, 0, 0]]))), [0]);
        assert_eq!(ask(Ok(list(u32::MAX, &[one(0, 7)]))).len(), MAX_LUNS);
        assert_eq!(ask(Err(())), [0]);
        assert_eq!(lun_bytes(5), one(0, 5));
        assert_eq!(lun_bytes(258), one(0x41, 2));
    }

    #[test]
    fn failures_and_what_to_do() {
        let fixed = |k| [0x70, 0, k, 0, 0, 0, 0, 10];
        assert_eq!(outcome(0, &[]), Outcome::Good);
        assert_eq!(outcome(2, &fixed(1)), Outcome::Good);
        assert_eq!(outcome(2, &fixed(6)), Outcome::Again);
        assert_eq!(outcome(2, &[0x72, 0xB]), Outcome::Again);
        assert_eq!(outcome(2, &fixed(3)), Outcome::Failed);
        assert_eq!(outcome(2, &[]), Outcome::Failed);
        assert_eq!(outcome(2, &[0x70]), Outcome::Failed);
        assert_eq!(outcome(8, &[]), Outcome::Again);
        assert_eq!(outcome(0x28, &[]), Outcome::Again);
        assert_eq!(outcome(0x18, &[]), Outcome::Failed);
        assert_eq!(outcome(0xFF, &[0xFF; 32]), Outcome::Failed);
        assert_eq!(outcome(2, &fixed(5)), Outcome::Refused);
        assert_eq!(outcome(2, &fixed(2)), Outcome::Failed, "cut before it says why");
        assert_eq!(outcome(2, &[0x72, 2, 4, 1]), Outcome::NotReady);
        assert_eq!(outcome(2, &[0x72, 2, 4, 3]), Outcome::Failed, "someone must do something");
    }

    #[test]
    fn a_cache_that_could_not_be_written() {
        let fixed = |k| [0x70, 0, k, 0, 0, 0, 0, 10];
        for k in [2, 3, 4, 7] {
            assert_eq!(unflushed(&fixed(k)), Outcome::Failed, "{k}");
        }
        assert_eq!(unflushed(&fixed(0xB)), Outcome::Again);
        for s in [&fixed(5)[..], &fixed(0), &[0; 18], &[]] {
            assert_eq!(unflushed(s), Outcome::Refused);
        }
    }

    #[test]
    fn unmap_names_one_range() {
        let (c, d) = unmap(0x07_01020304, 0x1000);
        assert_eq!((c[0], c[8]), (0x42, 24));
        assert_eq!(d, [0, 22, 0, 16, 0, 0, 0, 0, 0, 0, 0, 7, 1, 2, 3, 4, 0, 0, 0x10, 0, 0, 0, 0, 0]);
    }
}
