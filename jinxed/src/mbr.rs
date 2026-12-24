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

#[cfg(test)]
mod tests;

pub const ESP_START: u32 = 2048;
pub const ESP_SECTORS: u32 = 49152;
/// The EFI partition of disks installed before.
pub const OLD_ESP_SECTORS: u32 = 32768;
pub const JFS_START: u32 = ESP_START + ESP_SECTORS;
/// The smallest disk arcane is installed on: 64 MiB.
pub const MIN_SECTORS: u32 = 131072;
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

/// The table for a disk of `disk_sectors` (at least `MIN_SECTORS`).
pub fn table(disk_sectors: u32) -> [u8; 512] {
    let mut t = [0u8; 512];
    put(&mut t, 0, ESP_TYPE, ESP_START, ESP_SECTORS);
    put(&mut t, 1, JFS_TYPE, JFS_START, disk_sectors.saturating_sub(JFS_START));
    t[510] = 0x55;
    t[511] = 0xAA;
    t
}

/// The size of the EFI partition, if `sector0` is the table of a disk of
/// `disk_sectors` arcane was installed on: that partition, of today's size or
/// the older one, and jfs right after it.
pub fn esp_sectors(sector0: &[u8; 512], disk_sectors: u32) -> Option<u32> {
    let (start, _) = find_jfs(sector0, disk_sectors)?;
    [ESP_SECTORS, OLD_ESP_SECTORS].into_iter().find(|&n| {
        let mut t = [0u8; 512];
        put(&mut t, 0, ESP_TYPE, ESP_START, n);
        start == ESP_START + n && sector0[ENTRIES..ENTRIES + 16] == t[ENTRIES..ENTRIES + 16]
    })
}

/// The jfs partition (start, sectors) of a disk of `disk_sectors` whose
/// first sector is `sector0`, if its table has one that fits on the disk.
pub fn find_jfs(sector0: &[u8; 512], disk_sectors: u32) -> Option<(u32, u32)> {
    if sector0[510..] != [0x55, 0xAA] {
        return None;
    }
    (0..4).find_map(|n| {
        let e = &sector0[ENTRIES + 16 * n..ENTRIES + 16 * (n + 1)];
        let start = u32::from_le_bytes([e[8], e[9], e[10], e[11]]);
        let len = u32::from_le_bytes([e[12], e[13], e[14], e[15]]);
        let fits = start >= 1 && len > 0 && start.checked_add(len).is_some_and(|end| end <= disk_sectors);
        (e[4] == JFS_TYPE && fits).then_some((start, len))
    })
}
