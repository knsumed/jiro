//! The journal (jbd2) of a volume that was not unmounted: which blocks
//! have a newer copy in it. Nothing is written: `Ext4` reads those blocks
//! from the journal from then on.
//!
//! The journal is a file used as a ring: a transaction is descriptor
//! blocks, each followed by the blocks it names, and revoke blocks (whose
//! older copies must not be used), ended by a commit block. One with no
//! commit block did not happen. Its numbers are big endian.

use super::*;

pub(super) const MAGIC: u32 = 0xC03B_3998;

const DESCRIPTOR: u32 = 1;
const COMMIT: u32 = 2;
const REVOKE: u32 = 5;

const J_REVOKE: u32 = 0x1;
const J_BITS64: u32 = 0x2;
const J_CSUM_V3: u32 = 0x10;

const ESCAPED: u32 = 0x1;
const SAME_UUID: u32 = 0x2;
const LAST: u32 = 0x8;

/// Bytes of one entry of `Replay`: block + 1 (0: none), transaction, place
/// (0: revoked; top bit: escaped), checksum.
const ENTRY: usize = 16;
/// Entries looked at for one block, and blocks a journal may name (the
/// largest Linux makes has 262,144): more is a journal made to take long.
const PROBES: usize = 256;
const MOST: usize = 1 << 20;
/// Blocks of the longest journal read (mke2fs makes none over 10,240,000).
const LONGEST: u32 = 1 << 24;
const TOP: u32 = 1 << 31;

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// The newest copy of a block.
#[derive(Clone, Copy)]
pub(super) struct Copy {
    pub(super) place: u32,
    /// Its first four bytes were taken out: a journal's own blocks begin so.
    pub(super) escaped: bool,
    seq: u32,
    /// Its checksum, and what it begins with, when the journal has them.
    sum: Option<(u32, u32)>,
}

impl Copy {
    /// Whether `b`, read from its place, is what was written there.
    pub(super) fn sound(&self, b: &[u8]) -> bool {
        self.sum.is_none_or(|(sum, seed)| crc(crc(seed, &self.seq.to_be_bytes()), b) == sum)
    }
}

/// The blocks with a newer copy in the journal, by hash, in memory twice as
/// large as they need.
pub(super) struct Replay<M> {
    pub(super) table: M,
    /// What the copies' checksums begin with, if they have one.
    pub(super) seed: Option<u32>,
}

impl<M: AsRef<[u8]> + AsMut<[u8]>> Replay<M> {
    /// Where `block` is, or the free entry it would take, if near enough.
    fn at(&self, block: u32) -> Option<usize> {
        let t = self.table.as_ref();
        let n = t.len() / ENTRY;
        let first = ((block.wrapping_mul(0x9E37_79B1) as u64 * n as u64) >> 32) as usize;
        (first..n).chain(0..first).take(PROBES).map(|k| k * ENTRY).find(|&k| matches!(u32_at(t, k), 0) || u32_at(t, k) == block + 1)
    }

    pub(super) fn find(&self, block: u32) -> Option<Copy> {
        let e = &self.table.as_ref()[self.at(block)?..][..ENTRY];
        let place = u32_at(e, 8);
        let there = u32_at(e, 0) != 0 && place != 0;
        there.then(|| Copy { place: place & !TOP, escaped: place & TOP != 0, seq: u32_at(e, 4), sum: self.seed.map(|s| (u32_at(e, 12), s)) })
    }

    /// Transaction `seq` has a copy of `block` at `place`, whose checksum is
    /// `sum`, or revokes the ones before (0). In the order of the journal.
    pub(super) fn add(&mut self, block: u32, seq: u32, place: u32, sum: u32) -> Result<(), Error> {
        let k = self.at(block).ok_or(Error::Broken)?;
        let e = &mut self.table.as_mut()[k..k + ENTRY];
        // Revoked by the same transaction: its own copy too.
        if place != 0 && u32_at(e, 0) != 0 && u32_at(e, 8) == 0 && u32_at(e, 4) == seq {
            return Ok(());
        }
        for (to, v) in e.chunks_exact_mut(4).zip([block + 1, seq, place, sum]) {
            to.copy_from_slice(&v.to_le_bytes());
        }
        Ok(())
    }
}

/// What the journal's superblock says.
#[derive(Clone, Copy)]
struct Log {
    /// Its blocks: from `first` to `end`, and where to begin.
    first: u32,
    end: u32,
    start: u32,
    seq: u32,
    features: u32,
    seed: u32,
}

impl Log {
    fn after(&self, at: u32) -> u32 {
        if at + 1 >= self.end { self.first } else { at + 1 }
    }

    /// Whether the checksum of block `b` is right, kept at `at`.
    fn sound(&self, b: &[u8], at: usize) -> bool {
        self.features & J_CSUM_V3 == 0 || crc(crc(crc(self.seed, &b[..at]), &[0; 4]), &b[at + 4..]) == be32(b, at)
    }

    /// Bytes a number of a block takes.
    fn wide(&self) -> usize {
        if self.features & J_BITS64 != 0 { 8 } else { 4 }
    }

    /// The number at `at`: one jinxed can have, or none.
    fn number(&self, b: &[u8], at: usize) -> Option<u32> {
        match self.wide() {
            4 => Some(be32(b, at)),
            _ => (be32(b, at) == 0).then(|| be32(b, at + 4)),
        }
        .filter(|&n| n < TOP)
    }
}

impl<S: Sectors, M: AsRef<[u8]> + AsMut<[u8]>> Ext4<S, M> {
    /// The blocks to read from the journal, if there are.
    pub(super) fn read_journal(&mut self, take: fn(usize) -> Option<M>) -> Result<Option<Replay<M>>, Why> {
        if self.l.journal == 0 {
            return Err(Why::Refused("it was not unmounted, and its journal is on another disk"));
        }
        let j = self.inode(self.l.journal)?;
        let Some(log) = self.log(&j)? else { return Ok(None) };
        // First how much there is, and where it ends: the last transaction
        // may be there in part.
        let mut n = 0usize;
        let end = self.transactions(&j, &log, None, &mut |_, _, _, _| {
            n += 1;
            if n > MOST { Err(Error::Broken) } else { Ok(()) }
        });
        if n > MOST {
            return Err(Why::Refused("its journal is too large"));
        }
        let end = end?;
        if n == 0 {
            return Ok(None);
        }
        let table = take(2 * n * ENTRY).ok_or(Why::Refused("there is too little memory for its journal"))?;
        let mut r = Replay { table, seed: (log.features & J_CSUM_V3 != 0).then_some(log.seed) };
        // As long again: a limit on the time of a look starts anew.
        self.disk.renew();
        self.transactions(&j, &log, Some(end), &mut |block, seq, place, sum| r.add(block, seq, place, sum))?;
        self.disk.renew();
        self.work = WORK;
        Ok(Some(r))
    }

    /// Block `n` of the journal, in memory.
    fn in_log(&mut self, j: &Inode, n: u32) -> Result<usize, Error> {
        let (b, _) = self.map(j, n)?;
        if b == 0 {
            return Err(Error::Broken);
        }
        self.load(b)
    }

    /// The journal's superblock; None when it holds nothing.
    fn log(&mut self, j: &Inode) -> Result<Option<Log>, Why> {
        let k = self.in_log(j, 0)?;
        let s = &self.bytes(k)[..SUPER];
        let version = be32(s, 4);
        let features = if version == 4 { be32(s, 40) } else { 0 };
        let log = Log { first: be32(s, 20), end: be32(s, 16), start: be32(s, 28), seq: be32(s, 24), features, seed: crc(!0, &s[48..64]) };
        let broken = Why::Refused("its journal is damaged");
        if be32(s, 0) != MAGIC || !matches!(version, 3 | 4) || be32(s, 12) != self.l.bs {
            return Err(broken);
        }
        if log.features & !(J_REVOKE | J_BITS64 | J_CSUM_V3) != 0 {
            return Err(Why::Refused("it was not unmounted, and its journal is of a kind jinxed does not know"));
        }
        if features & J_CSUM_V3 != 0 && crc(crc(crc(!0, &s[..0xFC]), &[0; 4]), &s[0x100..]) != be32(s, 0xFC) {
            return Err(broken);
        }
        if log.start == 0 {
            return Ok(None);
        }
        let inside = log.first > 0 && (log.first..log.end).contains(&log.start) && log.end as u64 * self.l.bs as u64 <= j.size;
        match inside {
            true if log.end > LONGEST => Err(Why::Refused("its journal is too large")),
            true => Ok(Some(log)),
            false => Err(broken),
        }
    }

    /// Whether the checksum of block `b` of the journal, in slot `k`, is
    /// right, kept at `at`: found once while it stays there, as a journal
    /// may be one block over and over.
    fn sound(&mut self, j: &Inode, log: &Log, k: usize, at: usize) -> bool {
        if self.slots[k].sound != j.ino && log.sound(self.bytes(k), at) {
            self.slots[k].sound = j.ino;
        }
        self.slots[k].sound == j.ino
    }

    /// Calls `f(block, transaction, place, checksum)` for each block the finished
    /// transactions name, `place` 0 for one revoked; up to transaction
    /// `until`, or the last one finished: the number after it. Without
    /// `until`, `f` is also called for the one that is not finished.
    fn transactions(&mut self, j: &Inode, log: &Log, until: Option<u32>, f: &mut dyn FnMut(u32, u32, u32, u32) -> Result<(), Error>) -> Result<u32, Error> {
        let bs = self.l.bs as usize;
        let sums = log.features & J_CSUM_V3 != 0;
        // Where the entries of a block end: before its checksum.
        let full = if sums { bs - 4 } else { bs };
        let (mut at, mut seq) = (log.start, log.seq);
        // A block of this transaction is damaged: it must not be finished.
        let mut doubt = false;
        // The ring is gone round once at most.
        let mut left = log.end - log.first;
        // This walk has its own bound; what is left to limit is finding
        // where the journal's blocks are.
        self.work = WORK.max(left);
        while left > 0 && until != Some(seq) {
            let here = at;
            let k = self.in_log(j, here)?;
            let b = self.bytes(k);
            if be32(b, 0) != MAGIC || be32(b, 8) != seq {
                break;
            }
            let kind = be32(b, 4);
            // Once in doubt it stays so: no more work for the others.
            let sound = kind != COMMIT && doubt || self.sound(j, log, k, if kind == COMMIT { 16 } else { bs - 4 });
            at = log.after(at);
            left -= 1;
            match kind {
                DESCRIPTOR => {
                    doubt |= !sound;
                    let size = if sums { 16 } else { 4 + log.wide() };
                    let mut o = 12;
                    while o + size <= full && left > 0 {
                        // Finding the place may have put another in its slot.
                        let k = self.in_log(j, here)?;
                        let t = &self.bytes(k)[o..o + size];
                        let flags = if sums { be32(t, 4) } else { u16::from_be_bytes([t[6], t[7]]) as u32 };
                        let (block, high, sum) = (be32(t, 0), if size > 8 { be32(t, 8) } else { 0 }, if sums { be32(t, 12) } else { 0 });
                        let (place, _) = self.map(j, at)?;
                        if !doubt {
                            if high != 0 || block >= TOP || place == 0 {
                                return Err(Error::Broken);
                            }
                            f(block, seq, place | if flags & ESCAPED != 0 { TOP } else { 0 }, sum)?;
                        }
                        at = log.after(at);
                        left -= 1;
                        o += size + if flags & SAME_UUID != 0 { 0 } else { 16 };
                        if flags & LAST != 0 {
                            break;
                        }
                    }
                }
                REVOKE => {
                    doubt |= !sound;
                    let b = self.bytes(k);
                    let end = (be32(b, 12) as usize).min(full);
                    for o in (16..end).step_by(log.wide()) {
                        if doubt || o + log.wide() > end {
                            break;
                        }
                        // One past the end of any volume is no one's.
                        f(log.number(b, o).unwrap_or(TOP - 1), seq, 0, 0)?;
                    }
                }
                COMMIT => {
                    // Half written: not finished.
                    if !sound {
                        break;
                    }
                    if doubt {
                        return Err(Error::Broken);
                    }
                    seq = seq.wrapping_add(1);
                }
                _ => break,
            }
        }
        Ok(seq)
    }
}
