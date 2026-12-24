//! Which file system a disk or partition has, by its first sector.

#[cfg(test)]
mod tests;

use crate::fat::{self, SECTOR};
use crate::{ntfs, parts};

/// A file system known by its first sector.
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

/// MBR's number for exFAT and NTFS.
const MBR_NTFS: u8 = 0x07;

/// Whether a partition the table says this of is for files of these kinds:
/// not what starts or repairs a system, nor one hidden on purpose.
pub fn holds_files(kind: parts::Kind) -> bool {
    match kind {
        parts::Kind::Mbr(t) => t == MBR_NTFS || fat::MBR_FAT.contains(&t),
        parts::Kind::Gpt(t) => t == fat::BASIC_DATA,
    }
}
