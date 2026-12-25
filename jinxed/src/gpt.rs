//! The GUID partition table of a disk of more than 2 TiB, whose sectors an
//! MBR cannot count: the same two partitions as in `mbr`, at the same places.
//! Such a disk ends with a copy of the table. And where arcane is on a disk,
//! whichever table it has.
//!
//! From the UEFI specification, chapter 5.

#[cfg(test)]
pub(crate) mod tests;

use jfs::{Disk, Error, SECTOR};

use crate::image::png::crc32;
use crate::mbr;
use crate::parts::{self, Kind, Part};
use crate::sha256;

/// The type of an EFI partition, as stored.
const ESP: [u8; 16] = [0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B];
/// The type of a jfs partition: arcane's own.
const JFS: [u8; 16] = [0x6A, 0x66, 0x73, 0x9E, 0x1D, 0x4C, 0x75, 0x4F, 0xA2, 0x31, 0x5B, 0xE8, 0x07, 0xD6, 0x4A, 0x4A];
const ENTRIES: usize = 128;
const ENTRY: usize = 128;
/// Sectors the entries take: whole blocks, up to 4096 bytes.
const LIST: u64 = (ENTRIES * ENTRY / SECTOR) as u64;

/// Whether arcane puts a GPT on a disk of `sectors`.
pub fn needed(sectors: u64) -> bool {
    sectors > u32::MAX as u64
}

/// Where the jfs partition ends on a disk of `sectors` in blocks of
/// `512 << shift` bytes: the copy of a GPT is after it.
pub fn jfs_end(sectors: u64, shift: u8) -> u64 {
    if needed(sectors) { (sectors >> shift << shift) - (1 << shift) - LIST } else { sectors }
}

/// Entry `n` of arcane's table, on a disk of `sectors`.
fn entry(n: usize, sectors: u64, shift: u8, ids: &[[u8; 16]; 3]) -> [u8; ENTRY] {
    let jfs = mbr::jfs_start(shift) as u64;
    let (kind, name, start, end) = match n {
        0 => (ESP, "EFI", mbr::ESP_START as u64, jfs),
        1 => (JFS, "arcane", jfs, jfs_end(sectors, shift)),
        _ => return [0; ENTRY],
    };
    let mut e = [0; ENTRY];
    e[..16].copy_from_slice(&kind);
    e[16..32].copy_from_slice(&ids[1 + n]);
    e[32..40].copy_from_slice(&(start >> shift).to_le_bytes());
    e[40..48].copy_from_slice(&((end >> shift) - 1).to_le_bytes());
    for (i, c) in name.bytes().enumerate() {
        e[56 + 2 * i] = c;
    }
    e
}

/// The header at block `at`, whose entries are at block `list`; `other` is
/// where the other header is.
fn header(at: u64, other: u64, list: u64, sectors: u64, shift: u8, ids: &[[u8; 16]; 3]) -> [u8; SECTOR] {
    let mut h = [0; SECTOR];
    h[..16].copy_from_slice(b"EFI PART\0\0\x01\0\x5C\0\0\0");
    let first = 2 + (LIST >> shift);
    for (o, v) in [(24, at), (32, other), (40, first), (48, (jfs_end(sectors, shift) >> shift) - 1), (72, list)] {
        h[o..o + 8].copy_from_slice(&v.to_le_bytes());
    }
    h[56..72].copy_from_slice(&ids[0]);
    h[80..84].copy_from_slice(&(ENTRIES as u32).to_le_bytes());
    h[84..88].copy_from_slice(&(ENTRY as u32).to_le_bytes());
    let list = (0..ENTRIES).fold(0, |c, n| crc32(c, &entry(n, sectors, shift, ids)));
    h[88..92].copy_from_slice(&list.to_le_bytes());
    let sum = crc32(0, &h[..92]);
    h[16..20].copy_from_slice(&sum.to_le_bytes());
    h
}

/// Writes the table of `disk`, which must need one: the copy at its end
/// first, and what says there is one (sector 0) last. The disk's and the
/// partitions' own numbers come from `seed`, bytes no other disk was given.
pub fn write<D: Disk>(disk: &mut D, seed: &[u8]) -> Result<(), Error> {
    let (sectors, shift) = (disk.sectors(), disk.block_shift());
    let ids: [[u8; 16]; 3] = core::array::from_fn(|n| {
        let sum = sha256::hmac(seed, &[n as u8]);
        let mut id: [u8; 16] = core::array::from_fn(|i| sum[i]);
        // A random GUID, as RFC 9562 has them (version 4).
        id[7] = id[7] & 0x0F | 0x40;
        id[8] = id[8] & 0x3F | 0x80;
        id
    });
    let last = (sectors >> shift) - 1;
    let end = jfs_end(sectors, shift) >> shift;
    for (at, other, list) in [(last, 1, end), (1, last, 2)] {
        for s in 0..LIST {
            let mut b = [0; SECTOR];
            for (i, e) in b.as_chunks_mut::<ENTRY>().0.iter_mut().enumerate() {
                *e = entry(s as usize * SECTOR / ENTRY + i, sectors, shift, &ids);
            }
            disk.write((list << shift) + s, &b)?;
        }
        disk.write(at << shift, &header(at, other, list, sectors, shift, &ids))?;
        for s in 1..1 << shift {
            disk.write((at << shift) + s, &[0; SECTOR])?;
        }
        disk.flush()?;
    }
    disk.write(0, &mbr::protective(sectors >> shift))?;
    disk.flush()
}

/// A disk of files as the reader of partition tables sees it.
struct View<'a, D>(&'a mut D);

impl<D: Disk> crate::fat::Sectors for View<'_, D> {
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        self.0.read_many(lba, buf).map_err(|_| ())
    }

    fn write(&mut self, _: u64, _: &[u8]) -> Result<(), ()> {
        Err(())
    }

    fn count(&self) -> u64 {
        self.0.sectors()
    }

    fn shift(&self) -> u8 {
        self.0.block_shift()
    }
}

/// The first partition of `disk` of type `mbr` or `gpt`.
fn first<D: Disk>(disk: &mut D, mbr: u8, gpt: [u8; 16]) -> Option<Part> {
    let mut found = None;
    parts::each(&mut View(disk), &mut |p| {
        if p.kind == Kind::Mbr(mbr) || p.kind == Kind::Gpt(gpt) {
            found = Some(p);
        }
        found.is_none()
    })
    .ok()?;
    found
}

/// The jfs partition of `disk` (start, sectors), if its table has one that
/// fits on it.
pub fn find_jfs<D: Disk>(disk: &mut D) -> Option<(u64, u64)> {
    first(disk, mbr::JFS_TYPE, JFS).map(|p| (p.start, p.sectors))
}

/// The size of the EFI partition, if `disk` has the partitions the installer
/// makes: that one, of today's size or the older one, and jfs right after it.
pub fn esp_sectors<D: Disk>(disk: &mut D) -> Option<u32> {
    let shift = disk.block_shift();
    let (jfs, _) = find_jfs(disk)?;
    let esp = first(disk, mbr::ESP_TYPE, ESP)?;
    let sizes = if shift == 0 { [mbr::ESP_SECTORS, mbr::OLD_ESP_SECTORS] } else { [mbr::WIDE_ESP_SECTORS; 2] };
    let start = mbr::ESP_START as u64;
    sizes.into_iter().find(|&n| (esp.start, esp.sectors, jfs) == (start, n as u64, start + n as u64))
}
