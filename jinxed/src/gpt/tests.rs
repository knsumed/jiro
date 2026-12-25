use std::collections::HashMap;
use std::vec::Vec;

use super::*;

/// A disk of any size: only the sectors written take memory.
pub(crate) struct Big {
    sectors: u64,
    shift: u8,
    kept: HashMap<u64, [u8; SECTOR]>,
    written: Vec<u64>,
}

impl Big {
    pub(crate) fn new(sectors: u64, shift: u8) -> Big {
        Big { sectors, shift, kept: HashMap::new(), written: Vec::new() }
    }
}

impl Disk for Big {
    fn sectors(&self) -> u64 {
        self.sectors
    }
    fn read(&mut self, lba: u64, buf: &mut [u8; SECTOR]) -> Result<(), Error> {
        assert!(lba < self.sectors);
        *buf = self.kept.get(&lba).copied().unwrap_or([0; SECTOR]);
        Ok(())
    }
    fn write(&mut self, lba: u64, buf: &[u8; SECTOR]) -> Result<(), Error> {
        assert!(lba < self.sectors);
        self.kept.insert(lba, *buf);
        self.written.push(lba);
        Ok(())
    }
    fn block_shift(&self) -> u8 {
        self.shift
    }
}

const TIB: u64 = 1 << 31;

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

/// A header at `block` that the firmware takes, and its entries.
fn checked(d: &mut Big, block: u64) -> ([u8; SECTOR], Vec<u8>) {
    let mut h = [0; SECTOR];
    d.read(block << d.shift, &mut h).unwrap();
    let mut z = h;
    z[16..20].fill(0);
    assert_eq!(h[16..20], crc32(0, &z[..92]).to_le_bytes());
    assert_eq!(u64_at(&h, 24), block);
    let mut list = Vec::new();
    for s in 0..32 {
        let mut b = [0; SECTOR];
        d.read((u64_at(&h, 72) << d.shift) + s, &mut b).unwrap();
        list.extend(b);
    }
    assert_eq!(h[88..92], crc32(0, &list).to_le_bytes());
    (h, list)
}

#[test]
fn a_table_and_its_copy() {
    for (sectors, shift) in [(5 * TIB + 7, 0), (6 * TIB, 3), (2 * TIB, 0), (3 * TIB, 1)] {
        assert!(needed(sectors));
        let mut d = Big::new(sectors, shift);
        assert_eq!(find_jfs(&mut d), None);
        write(&mut d, b"seed").unwrap();
        assert_eq!(d.written.last(), Some(&0), "what says there is a table, last");
        let last = (sectors >> shift) - 1;
        let ((a, list), (b, copy)) = (checked(&mut d, 1), checked(&mut d, last));
        assert_eq!((u64_at(&a, 32), u64_at(&b, 32)), (last, 1));
        assert!(list == copy && a[40..72] == b[40..72] && list[16..32] != list[144..160]);
        // The copy is past the last sector the partitions may have.
        assert_eq!(u64_at(&b, 72), u64_at(&a, 48) + 1);
        assert_eq!(u64_at(&b, 72) + (32 >> shift), last);
        let start = mbr::jfs_start(shift) as u64;
        assert_eq!(find_jfs(&mut d), Some((start, jfs_end(sectors, shift) - start)));
        assert_eq!(esp_sectors(&mut d), Some(mbr::jfs_start(shift) - mbr::ESP_START));
        // On a smaller disk it does not fit, and is not believed.
        d.sectors -= 64;
        assert_eq!((find_jfs(&mut d), esp_sectors(&mut d)), (None, None));
    }
    assert!(!needed(2 * TIB - 1));
    assert_eq!(jfs_end(1000, 0), 1000);
}

/// The CRC the UEFI specification asks for is the one of zip and PNG.
#[test]
fn the_crc_goes_on() {
    assert_eq!(crc32(0, b"123456789"), 0xCBF4_3926);
    assert_eq!(crc32(crc32(0, b"1234"), b"56789"), 0xCBF4_3926);
}
