//! The partition table of a disk arcane is installed on: an MBR (no boot
//! code: arcane starts from UEFI) with the EFI partition and the jfs one.
//!
//! | sector | what                                   |
//! |--------|----------------------------------------|
//! | 0      | this table                             |
//! | 2048   | EFI partition, FAT16, 24 MiB (`esp`)   |
//! | 51200  | jfs, to the end of the disk            |
//!
//! Before jinxed could be 16 MiB, the EFI partition was of 16 MiB and jfs
//! started at sector 34816: such a disk is used, and updated, as it is.
//!
//! On a disk of larger blocks (`wide::shift` above 0) the table counts in
//! those, and the EFI partition has 32 MiB (`esp` says why).
//!
//! A disk of more than 2 TiB gets a `gpt` in its place.

#[cfg(test)]
pub(crate) mod tests;

pub const ESP_START: u32 = 2048;
pub const ESP_SECTORS: u32 = 49152;
/// The EFI partition of disks installed before.
pub const OLD_ESP_SECTORS: u32 = 32768;
pub const JFS_START: u32 = ESP_START + ESP_SECTORS;
/// The two for a disk of blocks of more than 512 bytes.
pub const WIDE_ESP_SECTORS: u32 = 65536;
const WIDE_JFS_START: u32 = ESP_START + WIDE_ESP_SECTORS;
/// The smallest disk arcane is installed on: 128 MiB, for its files take 60.
pub const MIN_SECTORS: u32 = 262144;
pub const ESP_TYPE: u8 = 0xEF;
pub const JFS_TYPE: u8 = 0x4A;

const ENTRIES: usize = 446;

fn put(t: &mut [u8; 512], n: usize, kind: u8, start: u32, len: u32) {
    let e = &mut t[ENTRIES + 16 * n..ENTRIES + 16 * (n + 1)];
    // CHS fields say "use the LBA ones".
    e[1..4].copy_from_slice(&[0xFE, 0xFF, 0xFF]);
    e[4] = kind;
    e[5..8].copy_from_slice(&[0xFE, 0xFF, 0xFF]);
    e[8..12].copy_from_slice(&start.to_le_bytes());
    e[12..16].copy_from_slice(&len.to_le_bytes());
}

/// Where the jfs partition starts, in sectors of 512 bytes.
pub fn jfs_start(shift: u8) -> u32 {
    if shift == 0 { JFS_START } else { WIDE_JFS_START }
}

/// The table for a disk of `disk_sectors` (at least `MIN_SECTORS`) in blocks
/// of `512 << shift` bytes.
pub fn table(disk_sectors: u64, shift: u8) -> [u8; 512] {
    let jfs = jfs_start(shift);
    let mut t = [0u8; 512];
    put(&mut t, 0, ESP_TYPE, ESP_START >> shift, (jfs - ESP_START) >> shift);
    put(&mut t, 1, JFS_TYPE, jfs >> shift, (disk_sectors.saturating_sub(jfs as u64) >> shift).min(u32::MAX as u64) as u32);
    t[510] = 0x55;
    t[511] = 0xAA;
    t
}

/// The table that says the disk, of `blocks`, has a GPT: one partition over
/// all of it.
pub fn protective(blocks: u64) -> [u8; 512] {
    let mut t = [0u8; 512];
    put(&mut t, 0, 0xEE, 1, (blocks - 1).min(u32::MAX as u64) as u32);
    t[510] = 0x55;
    t[511] = 0xAA;
    t
}
