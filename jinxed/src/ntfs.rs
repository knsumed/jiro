//! NTFS, read only: what Windows' disks and many external ones have.
//! Everything on it is a file with a numbered record in one table, the
//! MFT, itself a file; a record holds attributes (a file's names, its
//! bytes, a folder's list), each in the record when small, else in
//! clusters elsewhere, which "mapping pairs" tell (`runs`). A file with
//! too many of them has more records, which its attribute list names.
//! Folders are in `index`, links in `links`, compressed files in `lznt1`.
//!
//! Nothing is trusted: a number that points outside its record, its file
//! or the volume is an error, never a panic or a read elsewhere, and every
//! walk has an end. What NTFS keeps for itself ($MFT, $Bitmap, ...) and
//! the short DOS names are not shown.

mod index;
mod links;
mod lznt1;
mod runs;
#[cfg(test)]
mod tests;

use crate::fat::{Error, Sectors, SECTOR};
use index::{BLOCK, BLOCKS};
use links::Way;
use runs::Runs;

/// Longest record: 1024 bytes, or 4096 on disks with sectors of 4096.
const RECORD_MAX: usize = 4096;
/// Bytes a compression unit has at most (16 clusters of 4 KiB).
const UNIT_MAX: usize = 65536;
/// shortcut: a file in so many pieces that the list of its records takes
/// more (2048 records of about 250 pieces each) is not read; 262144 is
/// NTFS' own limit.
const LIST_MAX: usize = 65536;
/// Largest cluster: 2 MiB, since Windows 10.
const CLUSTER_MAX: u32 = 2 << 20;
/// Records, and blocks of folders, kept: those of the way to a file, so that
/// the next one near it costs its own only.
const KEPT: usize = 8;
/// Longest path kept for the last thing found.
const PATH_MAX: usize = 255;
/// Files below this number are NTFS' own.
const FIRST_USER: u32 = 16;

/// The records used here.
const MFT: u32 = 0;
const ROOT: u32 = 5;
const UPCASE: u32 = 10;

/// Attribute types.
const STANDARD: u32 = 0x10;
const LIST: u32 = 0x20;
const DATA: u32 = 0x80;
const INDEX_ROOT: u32 = 0x90;
const INDEX_BLOCKS: u32 = 0xA0;
const REPARSE: u32 = 0xC0;
const END: u32 = u32::MAX;

/// A folder's list is in attributes of this name.
const I30: [u16; 4] = [b'$' as u16, b'I' as u16, b'3' as u16, b'0' as u16];

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u32_at(b, at) as u64 | (u32_at(b, at + 4) as u64) << 32
}

/// Where things are on the volume, from its first sector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    /// Bytes a cluster.
    cluster: u32,
    clusters: u32,
    /// Bytes a record.
    record: usize,
    /// The first cluster of the MFT, and of the copy of its first records.
    mft: [u64; 2],
}

/// The layout the boot sector `s` describes, for a volume of at most
/// `count` sectors; None if it is not NTFS.
pub fn layout(s: &[u8; SECTOR], count: u32) -> Option<Layout> {
    if &s[3..11] != b"NTFS    " || s[510..] != [0x55, 0xAA] {
        return None;
    }
    let sector = u16_at(s, 11) as u32;
    if !(512..=4096).contains(&sector) || !sector.is_power_of_two() {
        return None;
    }
    // Sectors a cluster; from 244 on, a power of two (-12: 4096).
    let per = match s[13] {
        n @ 1..=128 => n as u32,
        n @ 244.. => 1 << (256 - n as u32),
        _ => return None,
    };
    let cluster = sector * per;
    if !per.is_power_of_two() || cluster > CLUSTER_MAX {
        return None;
    }
    let bytes = u64_at(s, 40).checked_mul(sector as u64)?;
    if bytes > count as u64 * SECTOR as u64 {
        return None;
    }
    // A record: so many clusters, or a power of two (-10: 1024 bytes).
    let record = match s[64] as i8 {
        n @ 1.. => n as u32 * cluster,
        n @ -12..=-10 => 1 << -n,
        _ => return None,
    };
    if !(1024..=RECORD_MAX as u32).contains(&record) || !record.is_power_of_two() {
        return None;
    }
    let clusters = (bytes / cluster as u64) as u32;
    Some(Layout { cluster, clusters, record: record as usize, mft: [u64_at(s, 48), u64_at(s, 56)] })
}

/// Whether a volume that starts with `s` is encrypted by BitLocker: on a
/// PC's own disk, or on a stick (its first sector is then a FAT32 one, with
/// BitLocker's number in it).
pub fn is_bitlocker(s: &[u8; SECTOR]) -> bool {
    const TO_GO: [u8; 16] = [0x3B, 0xD6, 0x67, 0x49, 0x29, 0x2E, 0xD8, 0x4A, 0x83, 0x99, 0xF6, 0xA3, 0x39, 0xE3, 0xD0, 0x01];
    &s[3..11] == b"-FVE-FS-" || s[424..440] == TO_GO
}

/// A file or folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub folder: bool,
    /// `u32::MAX` for a file of 4 GiB or more: arcane cannot read it.
    pub size: u32,
    /// Its record.
    n: u32,
    /// The link it was reached through; `n` itself for one that leads
    /// nowhere jinxed knows.
    link: Option<u32>,
}

/// Where an attribute's bytes are.
#[derive(Clone, Copy)]
enum At {
    /// In record `.0`: from byte `.1`, `.2` of them.
    Record(u32, usize, usize),
    /// In clusters.
    Runs,
}

/// An attribute found, to be read.
#[derive(Clone, Copy)]
struct Stream {
    /// Whose it is, and its type.
    n: u32,
    kind: u32,
    size: u64,
    /// How many of its bytes were ever written: the rest reads as zeros.
    written: u64,
    /// Bytes a compression unit; 0 when not compressed.
    unit: u32,
    encrypted: bool,
    at: At,
}

/// What a volume needs in memory, zeros at first: its table of capital
/// letters, and what was read last.
pub struct Memory {
    upcase: [u16; 65536],
    /// Where the MFT is, all of it.
    mft: Runs<8192>,
    /// Where some of an attribute is: what one record says.
    runs: Runs<{ RECORD_MAX / 2 }>,
    records: [[u8; RECORD_MAX]; KEPT],
    blocks: [[u8; BLOCK]; KEPT],
    /// A bit for each block of the folder being listed.
    seen: [u64; BLOCKS / 64],
    list: [u8; LIST_MAX],
    unit: [u8; UNIT_MAX],
    /// A unit as it is on the disk; or blocks of a folder read ahead.
    packed: [u8; UNIT_MAX],
}

/// Which things are kept in memory, each in one of `KEPT` places, and when
/// each was last asked for: the one not asked for the longest goes first.
struct Kept<K>([(Option<K>, u32); KEPT], u32);

impl<K: PartialEq + Copy> Kept<K> {
    const NONE: Kept<K> = Kept([(None, 0); KEPT], 0);

    /// The place of `k`, and whether it is there already; if not, `set` it
    /// once it is.
    fn place(&mut self, k: K) -> (usize, bool) {
        let there = self.0.iter().position(|h| h.0 == Some(k));
        let now = self.1.wrapping_add(1);
        self.1 = now;
        let i = there.unwrap_or_else(|| (0..KEPT).max_by_key(|&i| now.wrapping_sub(self.0[i].1)).unwrap_or(0));
        self.0[i] = (there.and(Some(k)), now);
        (i, there.is_some())
    }

    fn set(&mut self, i: usize, k: K) {
        self.0[i].0 = Some(k);
    }
}

/// An NTFS volume on `S`.
pub struct Ntfs<'a, S> {
    disk: S,
    l: Layout,
    m: &'a mut Memory,
    /// Bytes of the MFT.
    mft_size: u64,
    /// Which records are in `m.records`, and which folders' blocks in
    /// `m.blocks`.
    records: Kept<u32>,
    blocks: Kept<(u32, u32)>,
    /// Whose attribute `m.runs` is of, and its type.
    runs_of: Option<(u32, u32)>,
    /// Whose attribute list is in `m.list`, and its length.
    list_of: Option<(u32, usize)>,
    /// Whose compression unit is in `m.unit`, and which.
    unit_of: Option<(u32, u64)>,
    /// Whose blocks are in `m.packed`, from which byte of them on, and how
    /// many bytes.
    ahead_of: Option<(u32, u64, usize)>,
    /// The last path found, and what it is: a file read a piece at a time
    /// is not looked for again each time.
    last: [u8; PATH_MAX],
    last_len: Option<usize>,
    last_entry: Entry,
}

/// Reads the bytes from `pos` on, on any part of the disk's sectors.
fn raw<S: Sectors>(disk: &mut S, mut pos: u64, mut buf: &mut [u8]) -> Result<(), Error> {
    while !buf.is_empty() {
        let lba = u32::try_from(pos / SECTOR as u64).map_err(|_| Error::Broken)?;
        let o = (pos % SECTOR as u64) as usize;
        let n = if o == 0 && buf.len() >= SECTOR {
            let n = buf.len() / SECTOR * SECTOR;
            disk.read(lba, &mut buf[..n]).map_err(|_| Error::Io)?;
            n
        } else {
            let mut s = [0; SECTOR];
            disk.read(lba, &mut s).map_err(|_| Error::Io)?;
            let n = (SECTOR - o).min(buf.len());
            buf[..n].copy_from_slice(&s[o..o + n]);
            n
        };
        pos += n as u64;
        buf = &mut buf[n..];
    }
    Ok(())
}

/// Reads the bytes from `pos` on, in the clusters `runs` tells, up to where
/// it stops telling: how many (at least one, or `Broken`).
fn piece<S: Sectors, const N: usize>(disk: &mut S, cluster: u32, runs: &Runs<N>, pos: u64, buf: &mut [u8]) -> Result<usize, Error> {
    let vcn = u32::try_from(pos / cluster as u64).map_err(|_| Error::Broken)?;
    let o = pos % cluster as u64;
    let (lcn, len) = runs.at(vcn).ok_or(Error::Broken)?;
    let n = (len as u64 * cluster as u64 - o).min(buf.len() as u64) as usize;
    match lcn {
        Some(lcn) => raw(disk, lcn as u64 * cluster as u64 + o, &mut buf[..n])?,
        None => buf[..n].fill(0),
    }
    Ok(n)
}

/// Reads all of `buf` from `pos` on, in the clusters `runs` tells.
fn pieces<S: Sectors, const N: usize>(disk: &mut S, cluster: u32, runs: &Runs<N>, pos: u64, buf: &mut [u8]) -> Result<(), Error> {
    let mut done = 0;
    while done < buf.len() {
        done += piece(disk, cluster, runs, pos + done as u64, &mut buf[done..])?;
    }
    Ok(())
}

/// Puts back the last two bytes of each sector of `b`, a record or a block
/// of a folder: on the disk they all are one number, so that one written
/// in part is known. Err for one that is not `magic`, or not whole.
fn fixup(b: &mut [u8], magic: &[u8; 4]) -> Result<(), Error> {
    let (at, n) = (u16_at(b, 4) as usize, u16_at(b, 6) as usize);
    if b[..4] != *magic || n != b.len() / SECTOR + 1 || at < 8 || at + 2 * n > SECTOR - 2 {
        return Err(Error::Broken);
    }
    let mark = u16_at(b, at);
    for i in 1..n {
        let end = i * SECTOR - 2;
        if u16_at(b, end) != mark {
            return Err(Error::Broken);
        }
        b.copy_within(at + 2 * i..at + 2 * i + 2, end);
    }
    Ok(())
}

/// The attribute of type `kind` that tells of its bytes from cluster `vcn`
/// on, in record `r`: (where it starts, its length). Its header is whole.
fn attribute(r: &[u8], kind: u32, vcn: u64) -> Result<Option<(usize, usize)>, Error> {
    let end = (u32_at(r, 24) as usize).min(r.len());
    let mut at = u16_at(r, 20) as usize;
    let name: &[u16] = if matches!(kind, INDEX_ROOT | INDEX_BLOCKS) { &I30 } else { &[] };
    while at + 8 <= end {
        let (is, len) = (u32_at(r, at), u32_at(r, at + 4) as usize);
        if is == END {
            return Ok(None);
        }
        if len < 24 || len > end - at {
            return Err(Error::Broken);
        }
        let a = &r[at..at + len];
        let whole = if a[8] == 0 { 24 } else { 64 };
        if is == kind && len >= whole && named(a, a[9], u16_at(a, 10), name) && (a[8] == 0 || u64_at(a, 16) == vcn) {
            return Ok(Some((at, len)));
        }
        at += len;
    }
    Ok(None)
}

/// Whether the name of `len` letters at byte `at` of `a` is `name`.
fn named(a: &[u8], len: u8, at: u16, name: &[u16]) -> bool {
    let at = at as usize;
    len as usize == name.len()
        && a.get(at..at + 2 * name.len()).is_some_and(|b| b.chunks_exact(2).zip(name).all(|(b, &u)| u16_at(b, 0) == u))
}

impl<'a, S: Sectors> Ntfs<'a, S> {
    /// The NTFS volume on `disk`, which starts at its first sector.
    pub fn mount(mut disk: S, m: &'a mut Memory) -> Result<Ntfs<'a, S>, Error> {
        let mut s = [0; SECTOR];
        disk.read(0, &mut s).map_err(|_| Error::Io)?;
        let l = layout(&s, disk.count()).ok_or(Error::NotFat)?;
        let mut v = Ntfs {
            disk,
            l,
            m,
            mft_size: 0,
            records: Kept::NONE,
            blocks: Kept::NONE,
            runs_of: None,
            list_of: None,
            unit_of: None,
            ahead_of: None,
            last: [0; PATH_MAX],
            last_len: None,
            last_entry: Entry { folder: true, size: 0, n: ROOT, link: None },
        };
        v.find_mft()?;
        v.read_upcase()?;
        v.dir(ROOT)?;
        Ok(v)
    }

    pub fn disk(&self) -> &S {
        &self.disk
    }

    pub fn disk_mut(&mut self) -> &mut S {
        &mut self.disk
    }

    /// Where the MFT is: its first record says so, or that record's copy.
    fn find_mft(&mut self) -> Result<(), Error> {
        let (i, _) = self.records.place(MFT);
        let r = &mut self.m.records[i][..self.l.record];
        let mut got = Err(Error::Broken);
        for lcn in self.l.mft {
            got = if lcn < self.l.clusters as u64 {
                raw(&mut self.disk, lcn * self.l.cluster as u64, r).and_then(|_| fixup(r, b"FILE"))
            } else {
                Err(Error::Broken)
            };
            if got.is_ok() {
                break;
            }
        }
        got?;
        let (at, len) = attribute(r, DATA, 0)?.filter(|&(at, _)| r[at + 8] != 0).ok_or(Error::Broken)?;
        let a = &r[at..at + len];
        self.m.mft.clear(0);
        self.m.mft.add(a, self.l.clusters)?;
        self.mft_size = u64_at(a, 48).min(u64_at(a, 56));
        self.records.set(i, MFT);
        // An MFT in many pieces: the records that say where the rest of it
        // is are in what is known of it already.
        let Some(len) = self.load_list(MFT)? else { return Ok(()) };
        let mut at = 0;
        while let Some((next, vcn, n)) = self.listed(at, len, DATA)? {
            at = next;
            if vcn == 0 {
                continue;
            }
            let i = self.record(n)?;
            let r = &self.m.records[i][..self.l.record];
            let (at, len) = attribute(r, DATA, vcn)?.filter(|&(at, _)| r[at + 8] != 0).ok_or(Error::Broken)?;
            if vcn != self.m.mft.end() as u64 {
                return Err(Error::Broken);
            }
            self.m.mft.add(&r[at..at + len], self.l.clusters)?;
        }
        Ok(())
    }

    /// The volume's own capital letters.
    fn read_upcase(&mut self) -> Result<(), Error> {
        let s = self.open(UPCASE, DATA)?.filter(|s| s.size == 2 * 65536).ok_or(Error::Broken)?;
        self.load_runs(&s, 0)?;
        let b = &mut self.m.packed;
        for (i, half) in self.m.upcase.chunks_mut(UNIT_MAX / 2).enumerate() {
            pieces(&mut self.disk, self.l.cluster, &self.m.runs, (i * UNIT_MAX) as u64, b)?;
            for (u, b) in half.iter_mut().zip(b.chunks_exact(2)) {
                *u = u16_at(b, 0);
            }
        }
        Ok(())
    }

    /// Record `n`, whole and in use: its place in `m.records`.
    fn record(&mut self, n: u32) -> Result<usize, Error> {
        let (i, kept) = self.records.place(n);
        if kept {
            return Ok(i);
        }
        let size = self.l.record;
        let pos = n as u64 * size as u64;
        if pos + size as u64 > self.mft_size {
            return Err(Error::Broken);
        }
        let r = &mut self.m.records[i][..size];
        pieces(&mut self.disk, self.l.cluster, &self.m.mft, pos, r)?;
        fixup(r, b"FILE")?;
        if u16_at(r, 22) & 1 == 0 {
            return Err(Error::Broken);
        }
        self.records.set(i, n);
        Ok(i)
    }

    /// The file that `reference` names (its record, and how many times that
    /// one was used again): its record, and whether it is a folder.
    fn thing(&mut self, reference: u64) -> Result<(u32, bool), Error> {
        let n = record_of(reference)?;
        let i = self.record(n)?;
        let r = &self.m.records[i];
        // Another file's since, or one of a file's further records.
        if u16_at(r, 16) != (reference >> 48) as u16 || u64_at(r, 32) != 0 {
            return Err(Error::Broken);
        }
        Ok((n, u16_at(r, 22) & 2 != 0))
    }

    /// Reads the attribute list of file `n` into `m.list`, if it has one:
    /// its length.
    fn load_list(&mut self, n: u32) -> Result<Option<usize>, Error> {
        if let Some((_, len)) = self.list_of.filter(|l| l.0 == n) {
            return Ok(Some(len));
        }
        let i = self.record(n)?;
        let r = &self.m.records[i][..self.l.record];
        let Some((at, len)) = attribute(r, LIST, 0)? else { return Ok(None) };
        self.list_of = None;
        let a = &r[at..at + len];
        let size;
        if a[8] == 0 {
            let value = resident(a)?;
            size = value.len();
            self.m.list[..size].copy_from_slice(value);
        } else {
            self.runs_of = None;
            self.m.runs.clear(0);
            self.m.runs.add(a, self.l.clusters)?;
            size = u64_at(a, 48).min(LIST_MAX as u64 + 1) as usize;
            if size > LIST_MAX {
                return Err(Error::Broken);
            }
            pieces(&mut self.disk, self.l.cluster, &self.m.runs, 0, &mut self.m.list[..size])?;
        }
        self.list_of = Some((n, size));
        Ok(Some(size))
    }

    /// The next entry about attribute `kind` from byte `at` of the list in
    /// `m.list`, `len` long: (the byte after it, the first cluster it tells
    /// of, its record).
    fn listed(&self, mut at: usize, len: usize, kind: u32) -> Result<Option<(usize, u64, u32)>, Error> {
        let name: &[u16] = if matches!(kind, INDEX_ROOT | INDEX_BLOCKS) { &I30 } else { &[] };
        while at + 26 <= len {
            let step = u16_at(&self.m.list, at + 4) as usize;
            if step < 26 || step > len - at {
                return Err(Error::Broken);
            }
            let e = &self.m.list[at..at + step];
            at += step;
            if u32_at(e, 0) == kind && named(e, e[6], e[7] as u16, name) {
                return Ok(Some((at, u64_at(e, 8), record_of(u64_at(e, 16))?)));
            }
        }
        Ok(None)
    }

    /// Where the part of attribute `kind` of file `n` that tells of cluster
    /// `vcn` is: (place in `m.records`, start, length).
    fn part(&mut self, n: u32, kind: u32, vcn: u64) -> Result<Option<(usize, usize, usize)>, Error> {
        let Some(len) = self.load_list(n)? else {
            let i = self.record(n)?;
            return Ok(attribute(&self.m.records[i][..self.l.record], kind, 0)?.map(|(at, len)| (i, at, len)));
        };
        // They are in order: the last one that starts before `vcn`.
        let (mut at, mut found) = (0, None);
        while let Some((next, first, holder)) = self.listed(at, len, kind)? {
            if first > vcn {
                break;
            }
            found = Some((first, holder));
            at = next;
        }
        let Some((first, holder)) = found else { return Ok(None) };
        let i = self.record(holder)?;
        let r = &self.m.records[i][..self.l.record];
        if holder != n && record_of(u64_at(r, 32))? != n {
            return Err(Error::Broken);
        }
        let (at, len) = attribute(r, kind, first)?.ok_or(Error::Broken)?;
        Ok(Some((i, at, len)))
    }

    /// Attribute `kind` of file `n`, if it has one.
    fn open(&mut self, n: u32, kind: u32) -> Result<Option<Stream>, Error> {
        let Some((i, at, len)) = self.part(n, kind, 0)? else { return Ok(None) };
        let a = &self.m.records[i][at..at + len];
        let flags = u16_at(a, 12);
        let mut s = Stream { n, kind, size: 0, written: 0, unit: 0, encrypted: flags & 0x4000 != 0, at: At::Runs };
        if a[8] == 0 {
            let value = resident(a)?;
            s.size = value.len() as u64;
            s.written = s.size;
            let holder = self.records.0[i].0.ok_or(Error::Broken)?;
            s.at = At::Record(holder, at + u16_at(a, 20) as usize, value.len());
            return Ok(Some(s));
        }
        (s.size, s.written) = (u64_at(a, 48), u64_at(a, 56));
        // (A folder may have the flag for the files to be made in it.)
        if flags & 0xFF != 0 && kind == DATA {
            // Only LZNT1 has a number, 1.
            s.unit = 1u32.checked_shl(u16_at(a, 34) as u32).and_then(|c| c.checked_mul(self.l.cluster)).unwrap_or(0);
            if flags & 0xFF != 1 || s.unit <= self.l.cluster || s.unit as usize > UNIT_MAX {
                return Err(Error::Broken);
            }
        }
        Ok(Some(s))
    }

    /// Reads the bytes of `s` from `pos` on: all of `buf`, or an error.
    fn read_at(&mut self, s: &Stream, pos: u64, buf: &mut [u8]) -> Result<(), Error> {
        if pos.checked_add(buf.len() as u64).is_none_or(|end| end > s.size) {
            return Err(Error::Broken);
        }
        if let At::Record(n, at, _) = s.at {
            let i = self.record(n)?;
            // `resident` checked it lies in its record, and `pos` above.
            let at = at + pos as usize;
            buf.copy_from_slice(&self.m.records[i][at..at + buf.len()]);
            return Ok(());
        }
        let there = s.written.saturating_sub(pos).min(buf.len() as u64) as usize;
        buf[there..].fill(0);
        let mut done = 0;
        while done < there {
            let pos = pos + done as u64;
            done += if s.unit > 0 {
                let (which, o) = (pos / s.unit as u64, (pos % s.unit as u64) as usize);
                self.load_unit(s, which)?;
                let n = (s.unit as usize - o).min(there - done);
                buf[done..done + n].copy_from_slice(&self.m.unit[o..o + n]);
                n
            } else {
                self.load_runs(s, pos)?;
                piece(&mut self.disk, self.l.cluster, &self.m.runs, pos, &mut buf[done..there])?
            };
        }
        Ok(())
    }

    /// Has `m.runs` tell where byte `pos` of `s` is.
    fn load_runs(&mut self, s: &Stream, pos: u64) -> Result<(), Error> {
        let vcn = pos / self.l.cluster as u64;
        let known = |m: &Memory| u32::try_from(vcn).is_ok_and(|v| m.runs.at(v).is_some());
        if self.runs_of == Some((s.n, s.kind)) && known(self.m) {
            return Ok(());
        }
        let (i, at, len) = self.part(s.n, s.kind, vcn)?.ok_or(Error::Broken)?;
        let a = &self.m.records[i][at..at + len];
        if a[8] == 0 {
            return Err(Error::Broken);
        }
        self.runs_of = None;
        self.m.runs.clear(u32::try_from(u64_at(a, 16)).map_err(|_| Error::Broken)?);
        self.m.runs.add(a, self.l.clusters)?;
        self.runs_of = Some((s.n, s.kind));
        if known(self.m) { Ok(()) } else { Err(Error::Broken) }
    }

    /// Reads compression unit `which` of `s` into `m.unit`: as it is if it
    /// has all its clusters, zeros if it has none, else LZNT1.
    fn load_unit(&mut self, s: &Stream, which: u64) -> Result<(), Error> {
        if self.unit_of == Some((s.n, which)) {
            return Ok(());
        }
        self.unit_of = None;
        self.ahead_of = None;
        let (first, unit) = (which * s.unit as u64, s.unit as usize);
        let (mut at, mut got) = (0, 0);
        while at < unit {
            let pos = first + at as u64;
            self.load_runs(s, pos)?;
            let vcn = (pos / self.l.cluster as u64) as u32;
            let (lcn, len) = self.m.runs.at(vcn).ok_or(Error::Broken)?;
            let n = (len as u64 * self.l.cluster as u64).min((unit - at) as u64) as usize;
            if let Some(lcn) = lcn {
                raw(&mut self.disk, lcn as u64 * self.l.cluster as u64, &mut self.m.packed[got..got + n])?;
                got += n;
            }
            at += n;
        }
        if got == unit {
            self.m.unit[..unit].copy_from_slice(&self.m.packed[..unit]);
        } else {
            lznt1::unpack(&self.m.packed[..got], &mut self.m.unit[..unit])?;
        }
        self.unit_of = Some((s.n, which));
        Ok(())
    }

    /// What `path` (from the volume's root, `/` between names; "" for the
    /// root) is; what it leads to, for a link inside the volume.
    pub fn find(&mut self, path: &str) -> Result<Entry, Error> {
        if self.last_len.is_some_and(|n| self.last[..n] == *path.as_bytes()) {
            return Ok(self.last_entry);
        }
        let e = self.look(path)?;
        if path.len() <= PATH_MAX {
            self.last[..path.len()].copy_from_slice(path.as_bytes());
            self.last_len = Some(path.len());
            self.last_entry = e;
        }
        Ok(e)
    }

    fn look(&mut self, path: &str) -> Result<Entry, Error> {
        let mut way = Way::root();
        self.walk(&mut way, path.split('/'), 0)?;
        let (n, folder) = way.here();
        let link = way.link;
        let size = if folder {
            0
        } else if link == Some(n) {
            self.link_text(n, &mut [0; links::TEXT_MAX])? as u64
        } else {
            self.open(n, DATA)?.map_or(0, |s| s.size)
        };
        Ok(Entry { folder, size: size.min(u32::MAX as u64) as u32, n, link })
    }

    /// Reads file `path` from `offset` into `buf`: the bytes read (0 at
    /// its end). A link that leads nowhere jinxed knows, or to a folder, is
    /// a small file that says where to, as jfs' own are: a folder that has
    /// one can be copied.
    pub fn read(&mut self, path: &str, offset: u32, buf: &mut [u8]) -> Result<usize, Error> {
        let e = self.find(path)?;
        if let Some(link) = e.link.filter(|&l| e.folder || l == e.n) {
            let mut text = [0; links::TEXT_MAX];
            let len = self.link_text(link, &mut text)?;
            let at = len.min(offset as usize);
            let n = (len - at).min(buf.len());
            buf[..n].copy_from_slice(&text[at..at + n]);
            return Ok(n);
        }
        if e.folder {
            return Err(Error::IsAFolder);
        }
        let Some(s) = self.open(e.n, DATA)? else { return Ok(0) };
        // Encrypted, kept elsewhere (`readable`), or past what arcane counts to.
        if s.encrypted || s.size > u32::MAX as u64 || !self.readable(e.n)? {
            return Err(Error::Broken);
        }
        let n = s.size.saturating_sub(offset as u64).min(buf.len() as u64) as usize;
        if n == 0 {
            return Ok(0);
        }
        self.read_at(&s, offset as u64, &mut buf[..n])?;
        Ok(n)
    }
}

/// The record a reference names.
fn record_of(reference: u64) -> Result<u32, Error> {
    u32::try_from(reference & 0xFFFF_FFFF_FFFF).map_err(|_| Error::Broken)
}

/// The bytes of attribute `a`, which holds them itself.
fn resident(a: &[u8]) -> Result<&[u8], Error> {
    let (at, len) = (u16_at(a, 20) as usize, u32_at(a, 16) as usize);
    if a[8] != 0 { None } else { a.get(at..).and_then(|b| b.get(..len)) }.ok_or(Error::Broken)
}
