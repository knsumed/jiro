use super::*;

#[test]
fn what_each_kind_starts_with() {
    let first = |raw: &[u8]| -> ([u8; SECTOR], u64) { (raw[8..8 + SECTOR].try_into().unwrap(), u32::from_le_bytes(raw[..4].try_into().unwrap()) as u64) };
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

#[test]
fn which_partitions_hold_files() {
    let mbr = |t| holds_files(parts::Kind::Mbr(t));
    assert!(mbr(0x07) && mbr(0x0C) && !mbr(0x27) && !mbr(0xEF) && !mbr(0x83));
    assert!(holds_files(parts::Kind::Gpt(fat::BASIC_DATA)) && !holds_files(parts::Kind::Gpt([7; 16])));
}
