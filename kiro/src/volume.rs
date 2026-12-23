//! Where the file systems of a disk are: on the whole of it, or in the
//! partitions of its MBR (the logical ones too) or GPT table, and which
//! one each is, by its first sector.

#[cfg(test)]
mod tests;

use crate::fat::{self, Error, Sectors, SECTOR};
use crate::ntfs;

/// A file system kiro reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Fat,
    Exfat,
    Ntfs,
    /// Encrypted by Windows: nothing in it can be read.
    BitLocker,
}

/// What is on `count` sectors that start with `s`.
pub fn kind(s: &[u8; SECTOR], count: u32) -> Option<Kind> {
    if ntfs::is_bitlocker(s) {
        // Asked first: BitLocker To Go starts as a FAT32 volume would, and
        // writing to that one would damage what is locked behind it.
        Some(Kind::BitLocker)
    } else if ntfs::layout(s, count).is_some() {
        Some(Kind::Ntfs)
    } else if &s[3..11] == b"EXFAT   " {
        Some(Kind::Exfat)
    } else {
        fat::layout(s, 0, count).is_ok().then_some(Kind::Fat)
    }
}

/// What a partition table says of a partition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Type {
    /// An MBR's number for it.
    Mbr(u8),
    /// GPT's Microsoft basic data: what sticks and Windows' disks have.
    Basic,
}

/// MBR's number for exFAT and NTFS.
const MBR_NTFS: u8 = 0x07;

impl Type {
    /// Whether it is for the user's files: not what starts or repairs a
    /// system, nor one hidden on purpose.
    pub fn holds_files(self) -> bool {
        match self {
            Type::Mbr(t) => t == MBR_NTFS || fat::MBR_FAT.contains(&t),
            Type::Basic => true,
        }
    }
}

/// A partition that lies on its disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
    /// As Linux counts them: from 1, and an MBR's logical ones from 5.
    pub n: u8,
    pub start: u32,
    pub sectors: u32,
    pub kind: Type,
}

/// GPT's Microsoft basic data partition, as stored.
const BASIC_DATA: [u8; 16] = [0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7];
/// GPT entries looked at.
const GPT_ENTRIES: u32 = 128;
/// Logical partitions looked at.
const LOGICAL: u8 = 32;

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u32_at(b, at) as u64 | (u32_at(b, at + 4) as u64) << 32
}

/// Calls `f` with each partition of `disk`, whose first sector is `s0`,
/// until it says to stop. No table at all: no partition.
pub fn parts<S: Sectors>(disk: &mut S, s0: &[u8; SECTOR], f: &mut dyn FnMut(Part) -> bool) -> Result<(), Error> {
    if s0[510..] != [0x55, 0xAA] {
        return Ok(());
    }
    let count = disk.count() as u64;
    // The type, first sector and sectors of the `i`-th entry of table `s`.
    let entry = |s: &[u8; SECTOR], i: usize| {
        let e = &s[446 + 16 * i..462 + 16 * i];
        (e[4], u32_at(e, 8), u32_at(e, 12))
    };
    let inside = |start: u64, n: u64| start > 0 && n > 0 && start + n <= count;
    for i in 0..4 {
        let (kind, start, n) = entry(s0, i);
        match kind {
            0xEE => return gpt(disk, f),
            // The logical ones: a chain of tables, each with one partition,
            // counted from its own sector, and the next table, counted from
            // the first one.
            0x05 | 0x0F | 0x85 => {
                let mut at = start as u64;
                for k in 0..LOGICAL {
                    if !inside(at, 1) {
                        break;
                    }
                    let mut s = [0; SECTOR];
                    disk.read(at as u32, &mut s).map_err(|_| Error::Io)?;
                    if s[510..] != [0x55, 0xAA] {
                        break;
                    }
                    let (kind, first, n) = entry(&s, 0);
                    let first = at + first as u64;
                    if kind != 0 && inside(first, n as u64) && !f(Part { n: 5 + k, start: first as u32, sectors: n, kind: Type::Mbr(kind) }) {
                        return Ok(());
                    }
                    let (kind, next, _) = entry(&s, 1);
                    if kind == 0 || next == 0 {
                        break;
                    }
                    at = start as u64 + next as u64;
                }
            }
            0 => {}
            _ if inside(start as u64, n as u64) => {
                if !f(Part { n: i as u8 + 1, start, sectors: n, kind: Type::Mbr(kind) }) {
                    return Ok(());
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn gpt<S: Sectors>(disk: &mut S, f: &mut dyn FnMut(Part) -> bool) -> Result<(), Error> {
    let count = disk.count() as u64;
    let mut s = [0; SECTOR];
    disk.read(1, &mut s).map_err(|_| Error::Io)?;
    let at = u64_at(&s, 72);
    let (n, size) = (u32_at(&s, 80), u32_at(&s, 84));
    if &s[..8] != b"EFI PART" || !(128..=SECTOR as u32).contains(&size) || !size.is_power_of_two() || at < 2 || at >= count {
        return Ok(());
    }
    let per = SECTOR as u32 / size;
    for i in 0..n.min(GPT_ENTRIES) {
        if i % per == 0 {
            let lba = at + (i / per) as u64;
            if lba >= count {
                break;
            }
            disk.read(lba as u32, &mut s).map_err(|_| Error::Io)?;
        }
        let e = &s[((i % per) * size) as usize..];
        let (first, last) = (u64_at(e, 32), u64_at(e, 40));
        if e[..16] == BASIC_DATA && first > 0 && last >= first && last < count {
            let part = Part { n: i as u8 + 1, start: first as u32, sectors: (last - first + 1) as u32, kind: Type::Basic };
            if !f(part) {
                break;
            }
        }
    }
    Ok(())
}
