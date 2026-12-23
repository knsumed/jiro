use super::*;
use std::vec::Vec;

/// A disk of so many sectors, with these in it.
struct Disk(u32, Vec<(u32, [u8; SECTOR])>, u32);

impl Sectors for Disk {
    fn read(&mut self, lba: u32, buf: &mut [u8]) -> Result<(), ()> {
        self.2 += 1;
        assert!(lba < self.0 && buf.len() == SECTOR);
        buf.fill(0);
        if let Some(s) = self.1.iter().find(|s| s.0 == lba) {
            buf.copy_from_slice(&s.1);
        }
        Ok(())
    }

    fn write(&mut self, _: u32, _: &[u8]) -> Result<(), ()> {
        Err(())
    }

    fn count(&self) -> u32 {
        self.0
    }
}

/// An MBR, or a logical partition's table.
fn mbr(entries: &[(u8, u32, u32)]) -> [u8; SECTOR] {
    let mut s = [0; SECTOR];
    for (e, &(kind, start, n)) in s[446..].chunks_mut(16).zip(entries) {
        e[4] = kind;
        e[8..12].copy_from_slice(&start.to_le_bytes());
        e[12..16].copy_from_slice(&n.to_le_bytes());
    }
    s[510..].copy_from_slice(&[0x55, 0xAA]);
    s
}

/// (number, start, sectors) of each partition, and the reads it took.
fn all(count: u32, sectors: Vec<(u32, [u8; SECTOR])>) -> (Vec<(u8, u32, u32)>, u32) {
    let mut d = Disk(count, sectors, 0);
    let mut s0 = [0; SECTOR];
    d.read(0, &mut s0).unwrap();
    let mut v = Vec::new();
    parts(&mut d, &s0, &mut |p| {
        v.push((p.n, p.start, p.sectors));
        true
    })
    .unwrap();
    (v, d.2)
}

#[test]
fn an_mbr() {
    let t = mbr(&[(0x07, 2048, 100), (0, 5, 5), (0x83, 4000, 96), (0x0C, 4096, 1)]);
    assert_eq!(all(4096, vec![(0, t)]).0, [(1, 2048, 100), (3, 4000, 96)], "the last is past the end");
    let mut no = t;
    no[511] = 0;
    assert_eq!(all(4096, vec![(0, no)]).0, []);
    let t = mbr(&[(0x07, 0, 100), (0x07, u32::MAX, u32::MAX), (0x07, 10, 0)]);
    assert_eq!(all(4096, vec![(0, t)]).0, []);
}

#[test]
fn logical_partitions() {
    let t = mbr(&[(0x07, 100, 100), (0x0F, 1000, 9000)]);
    let one = mbr(&[(0x07, 63, 900), (0x05, 1000, 1000)]);
    let two = mbr(&[(0x0B, 63, 900), (0x05, 2000, 7000)]);
    let three = mbr(&[(0x83, 63, 6000)]);
    let d = vec![(0, t), (1000, one), (2000, two), (3000, three)];
    assert_eq!(all(10000, d).0, [(1, 100, 100), (5, 1063, 900), (6, 2063, 900), (7, 3063, 6000)]);
    // A chain that goes round, one that leaves the disk.
    let round = mbr(&[(0x07, 63, 100), (0x05, 1, 1000)]);
    let (v, reads) = all(10000, vec![(0, t), (1000, one), (1001, round), (2000, round)]);
    assert!(v.len() <= 33 && reads <= 34);
    let far = mbr(&[(0x07, u32::MAX, 100), (0x05, u32::MAX, 1000)]);
    assert_eq!(all(10000, vec![(0, t), (1000, far)]).0, [(1, 100, 100)]);
}

/// A GPT header: its entries' sector, how many, and the size of each.
fn header(at: u64, n: u32, size: u32) -> [u8; SECTOR] {
    let mut s = [0; SECTOR];
    s[..8].copy_from_slice(b"EFI PART");
    s[72..80].copy_from_slice(&at.to_le_bytes());
    s[80..84].copy_from_slice(&n.to_le_bytes());
    s[84..88].copy_from_slice(&size.to_le_bytes());
    s
}

#[test]
fn a_gpt() {
    let t = mbr(&[(0xEE, 1, u32::MAX)]);
    let mut e = [0; SECTOR];
    for (k, (first, last)) in [(34u64, 100u64), (200, 299), (300, 1000)].into_iter().enumerate() {
        let e = &mut e[128 * k..];
        e[..16].copy_from_slice(&BASIC_DATA);
        e[32..40].copy_from_slice(&first.to_le_bytes());
        e[40..48].copy_from_slice(&last.to_le_bytes());
    }
    // Windows' own (not for files), then one of files, then one too long.
    e[0] ^= 1;
    let v = all(1000, vec![(0, t), (1, header(2, 128, 128)), (2, e)]).0;
    assert_eq!(v, [(2, 200, 100)]);
    // Entries of 256 bytes, further on.
    let mut f = [0; SECTOR];
    f[256..384].copy_from_slice(&e[128..256]);
    assert_eq!(all(1000, vec![(0, t), (1, header(7, 4, 256)), (8, f)]).0, [(4, 200, 100)]);
    for (at, n, size) in [(2, 0, 128), (2, 128, 0), (2, 128, 100), (2, 128, 1024), (0, 128, 128), (u64::MAX, 128, 128), (999, u32::MAX, 128)] {
        let (v, reads) = all(1000, vec![(0, t), (1, header(at, n, size)), (2, e)]);
        assert!(v.is_empty() && reads < 40, "{at} {n} {size}");
    }
    assert_eq!(all(1000, vec![(0, t)]).0, [], "no header");
}

#[test]
fn what_each_kind_starts_with() {
    let first = |raw: &[u8]| -> ([u8; SECTOR], u32) { (raw[8..8 + SECTOR].try_into().unwrap(), u32_at(raw, 0)) };
    let (fat, n) = first(include_bytes!("../fat/fixtures/fat32.sparse"));
    assert_eq!(kind(&fat, n), Some(Kind::Fat));
    let (exfat, n) = first(include_bytes!("../fat/fixtures/exfat.sparse"));
    assert_eq!(kind(&exfat, n), Some(Kind::Exfat));
    let (ntfs, n) = first(include_bytes!("../ntfs/fixtures/ntfs.sparse"));
    assert_eq!(kind(&ntfs, n), Some(Kind::Ntfs));
    let (gpt, n) = first(include_bytes!("../ntfs/fixtures/ntfs-gpt.sparse"));
    assert_eq!(kind(&gpt, n), None);
    assert_eq!(kind(&[0; SECTOR], n), None);
    let mut locked = ntfs;
    locked[3..11].copy_from_slice(b"-FVE-FS-");
    assert_eq!(kind(&locked, n), Some(Kind::BitLocker));
    // To Go: a FAT32 one, with 4967D63B-2E29-4AD8-8399-F6A339E3D001 in it.
    let mut to_go = fat;
    to_go[424..440].copy_from_slice(&0x4967D63B_2E29_4AD8_8399_F6A339E3D001u128.to_be_bytes());
    to_go[424..428].reverse();
    to_go[428..430].reverse();
    to_go[430..432].reverse();
    assert_eq!(kind(&to_go, n), Some(Kind::BitLocker));
}
