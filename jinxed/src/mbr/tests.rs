use jfs::{Disk, Error};

use super::*;

/// A disk of which only the first sector matters.
struct First<'a>(&'a [u8; 512], u32, u8);

impl Disk for First<'_> {
    fn sectors(&self) -> u64 {
        self.1 as u64
    }
    fn read(&mut self, lba: u64, buf: &mut [u8; 512]) -> Result<(), Error> {
        *buf = if lba == 0 { *self.0 } else { [0; 512] };
        Ok(())
    }
    fn write(&mut self, _: u64, _: &[u8; 512]) -> Result<(), Error> {
        Err(Error::Io)
    }
    fn block_shift(&self) -> u8 {
        self.2
    }
}

pub(crate) fn find_jfs(sector0: &[u8; 512], sectors: u32, shift: u8) -> Option<(u64, u64)> {
    crate::gpt::find_jfs(&mut First(sector0, sectors, shift))
}

pub(crate) fn esp_sectors(sector0: &[u8; 512], sectors: u32, shift: u8) -> Option<u32> {
    crate::gpt::esp_sectors(&mut First(sector0, sectors, shift))
}

#[test]
fn the_table_has_both_partitions() {
    let t = table(131072, 0);
    assert_eq!(&t[510..], &[0x55, 0xAA]);
    assert_eq!(t[446 + 4], 0xEF);
    assert_eq!(u32::from_le_bytes(t[446 + 8..446 + 12].try_into().unwrap()), 2048);
    assert_eq!(u32::from_le_bytes(t[446 + 12..446 + 16].try_into().unwrap()), 49152);
    assert_eq!(t[462 + 4], 0x4A);
    assert_eq!(u32::from_le_bytes(t[462 + 8..462 + 12].try_into().unwrap()), 51200);
    assert_eq!(u32::from_le_bytes(t[462 + 12..462 + 16].try_into().unwrap()), 79872);
    assert!(t[..446].iter().all(|&b| b == 0), "no boot code");
    assert_eq!(find_jfs(&t, 131072, 0), Some((51200, 79872)));
}

#[test]
fn a_table_that_lies_is_not_believed() {
    assert_eq!(find_jfs(&[0; 512], 131072, 0), None);
    let t = table(131072, 0);
    assert_eq!(find_jfs(&t, 131071, 0), None, "past the end of the disk");
    let mut no_sig = t;
    no_sig[511] = 0;
    assert_eq!(find_jfs(&no_sig, 131072, 0), None);
    let mut at_zero = t;
    at_zero[462 + 8..462 + 12].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(find_jfs(&at_zero, 131072, 0), None);
    let mut wraps = t;
    wraps[462 + 12..462 + 16].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(find_jfs(&wraps, u32::MAX, 0), None);
    let mut empty = t;
    empty[462 + 12..462 + 16].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(find_jfs(&empty, 131072, 0), None);
}

#[test]
fn a_disk_of_4096_byte_blocks_counts_in_them() {
    let t = table(131072, 3);
    let at = |n: usize| u32::from_le_bytes(t[n..n + 4].try_into().unwrap());
    assert_eq!([at(446 + 8), at(446 + 12), at(462 + 8), at(462 + 12)], [256, 8192, 8448, 7936]);
    assert_eq!(find_jfs(&t, 131072, 3), Some((jfs_start(3) as u64, 131072 - 67584)));
    assert_eq!(find_jfs(&t, 131071, 3), None);
}

#[test]
fn both_sizes_of_the_efi_partition_are_known() {
    let t = table(131072, 0);
    assert_eq!(esp_sectors(&t, 131072, 0), Some(49152));
    let mut old = t;
    put(&mut old, 0, ESP_TYPE, 2048, 32768);
    assert_eq!(esp_sectors(&old, 131072, 0), None, "jfs is not right after it");
    put(&mut old, 1, JFS_TYPE, 34816, 131072 - 34816);
    assert_eq!(esp_sectors(&old, 131072, 0), Some(32768));
    assert_eq!(esp_sectors(&old, 131071, 0), None, "past the end of the disk");
    for (kind, start, len) in [(ESP_TYPE, 2048, 40960), (ESP_TYPE, 2049, 32768), (0x0C, 2048, 32768)] {
        let mut other = old;
        put(&mut other, 0, kind, start, len);
        assert_eq!(esp_sectors(&other, 131072, 0), None);
    }
    let wide = table(131072, 3);
    assert_eq!((esp_sectors(&wide, 131072, 3), esp_sectors(&wide, 131072, 0)), (Some(65536), None));
    assert_eq!(esp_sectors(&[0; 512], 131072, 0), None);
    assert_eq!(esp_sectors(&[0xFF; 512], u32::MAX, 0), None);
}
