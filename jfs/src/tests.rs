use std::boxed::Box;
use std::string::String;
use std::vec::Vec;
use std::{format, vec};

use super::*;
use crate::mem::MemDisk;

fn table() -> &'static mut Table {
    Box::leak(Box::new(Table::new()))
}

fn fresh(sectors: u32) -> Volume<'static, MemDisk> {
    Volume::format(MemDisk::new(sectors), table()).unwrap()
}

fn read_all(v: &mut Volume<MemDisk>, path: &str) -> Vec<u8> {
    let size = v.info(path).unwrap().size as usize;
    let mut buf = vec![0; size];
    assert_eq!(v.read(path, 0, &mut buf).unwrap(), size);
    buf
}

fn remount(v: Volume<MemDisk>) -> Volume<'static, MemDisk> {
    Volume::mount(MemDisk { bytes: v.disk.bytes }, table()).unwrap()
}

fn table_text(v: &Volume<MemDisk>) -> String {
    let bytes = &v.disk.bytes[SECTOR..DATA_START as usize * SECTOR];
    let end = bytes.iter().position(|&b| b == 0).unwrap();
    String::from_utf8(bytes[..end].to_vec()).unwrap()
}

fn names(v: &Volume<MemDisk>, folder: &str) -> Vec<(String, Kind)> {
    let mut out = Vec::new();
    v.list(folder, |n, k| out.push((n.into(), k))).unwrap();
    out
}

#[test]
fn format_then_mount() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.make_folder("/jiro/home").unwrap();
    let v = remount(v);
    assert_eq!(v.info("/jiro/home").unwrap().kind, Kind::Folder);
    assert_eq!(v.info("/").unwrap().kind, Kind::Folder);
}

#[test]
fn superblock_is_text() {
    let v = fresh(8192);
    assert!(v.disk.sector(0).starts_with(b"jfs 1\nsectors 8192\ntable 1 80\n\0"));
}

#[test]
fn table_is_text() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.make_folder("/jiro/home").unwrap();
    v.write("/jiro/home/a.txt", b"hi").unwrap();
    assert_eq!(table_text(&v), "folder /jiro\nfolder /jiro/home\nfile 81 2 /jiro/home/a.txt\n");
}

#[test]
fn list_in_order() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.write("/jiro/b.txt", b"").unwrap();
    v.make_folder("/jiro/a").unwrap();
    v.write("/jiro/a/x", b"x").unwrap();
    let v = remount(v);
    assert_eq!(names(&v, "/jiro"), [("b.txt".into(), Kind::File), ("a".into(), Kind::Folder)]);
    assert_eq!(names(&v, "/"), [("jiro".into(), Kind::Folder)]);
    assert_eq!(v.list("/jiro/b.txt", |_, _| {}), Err(Error::NotAFolder));
}

#[test]
fn read_at_offset() {
    let mut v = fresh(DEFAULT_SECTORS);
    let data: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
    v.write("/jiro/d", &data).unwrap();
    let mut buf = [0u8; 100];
    assert_eq!(v.read("/jiro/d", 510, &mut buf).unwrap(), 100);
    assert_eq!(&buf[..], &data[510..610]);
    assert_eq!(v.read("/jiro/d", 950, &mut buf).unwrap(), 50);
    assert_eq!(v.read("/jiro/d", 1000, &mut buf).unwrap(), 0);
    assert_eq!(v.read("/jiro", 0, &mut buf), Err(Error::IsAFolder));
}

#[test]
fn not_jfs_refused() {
    assert_eq!(Volume::mount(MemDisk::new(200), table()).err(), Some(Error::NotJfs));
}

#[test]
fn bad_table_refused() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.write("/jiro/a", b"1").unwrap();
    let mut bytes = v.disk.bytes.clone();
    let line = b"file 81 1 /jiro/a\n";
    let at = bytes.windows(line.len()).position(|w| w == line).unwrap();
    bytes[at..at + line.len()].copy_from_slice(b"file x y /jiro/aa\n");
    assert_eq!(Volume::mount(MemDisk { bytes }, table()).err(), Some(Error::BadTable));
    // A file whose parent is missing.
    let mut v = fresh(DEFAULT_SECTORS);
    v.make_folder("/jiro/f").unwrap();
    let mut bytes = v.disk.bytes.clone();
    let at = bytes.windows(13).position(|w| w == b"folder /jiro\n").unwrap();
    bytes[at..at + 13].copy_from_slice(b"folder /jirx\n");
    assert_eq!(Volume::mount(MemDisk { bytes }, table()).err(), Some(Error::BadTable));
}

#[test]
fn missing_parent() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.write("/jiro/a.txt", b"a").unwrap();
    assert_eq!(v.info("/jiro/nope/x"), Err(Error::NotFound));
    assert_eq!(v.info("/jiro/a.txt/x"), Err(Error::NotAFolder));
    assert_eq!(v.info("/jiro/a.txt/x/y"), Err(Error::NotAFolder));
    assert_eq!(v.write("/jiro/nope/x", b""), Err(Error::NotFound));
}

#[test]
fn write_replace_read() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.write("/jiro/f", b"one").unwrap();
    v.write("/jiro/f", b"two!").unwrap();
    let mut v = remount(v);
    assert_eq!(read_all(&mut v, "/jiro/f"), b"two!");
    assert_eq!(v.info("/jiro/f").unwrap().size, 4);
}

#[test]
fn write_never_overwrites_live_data() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.write("/jiro/f", b"one").unwrap();
    v.write("/jiro/f", b"two").unwrap();
    assert!(v.disk.sector(DATA_START).starts_with(b"one"));
    assert!(v.disk.sector(DATA_START + 1).starts_with(b"two"));
}

#[test]
fn append_in_place_and_moving() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.write("/jiro/a", b"abc").unwrap();
    let big = vec![b'x'; 600];
    v.append("/jiro/a", &big).unwrap();
    assert!(table_text(&v).contains("file 81 603 /jiro/a\n"), "in place: {}", table_text(&v));
    v.write("/jiro/b", b"b").unwrap();
    v.append("/jiro/a", &big).unwrap();
    let mut v = remount(v);
    let mut want = b"abc".to_vec();
    want.extend(&big);
    want.extend(&big);
    assert_eq!(read_all(&mut v, "/jiro/a"), want);
    assert!(table_text(&v).contains("file 84 1203 /jiro/a\n"), "moved: {}", table_text(&v));
    assert_eq!(read_all(&mut v, "/jiro/b"), b"b");
    v.append("/jiro/new", b"n").unwrap();
    assert_eq!(read_all(&mut v, "/jiro/new"), b"n");
    v.write("/jiro/empty", b"").unwrap();
    v.append("/jiro/empty", b"e").unwrap();
    assert_eq!(read_all(&mut v, "/jiro/empty"), b"e");
}

#[test]
fn full_disk_keeps_old_content() {
    let mut v = fresh(100);
    let small = vec![7u8; 9 * 1024];
    v.write("/jiro/f", &small).unwrap();
    assert_eq!(v.write("/jiro/f", &vec![1u8; 20 * 1024]), Err(Error::DiskFull));
    assert_eq!(v.append("/jiro/f", &vec![1u8; 20 * 1024]), Err(Error::DiskFull));
    let mut v = remount(v);
    assert_eq!(read_all(&mut v, "/jiro/f"), small);
}

#[test]
fn too_many_files() {
    let mut v = fresh(DEFAULT_SECTORS);
    for i in 1..MAX_ENTRIES {
        v.write(&format!("/jiro/{i:0>32}"), b"").unwrap();
    }
    assert_eq!(v.write("/jiro/one-more", b""), Err(Error::TableFull));
    assert_eq!(v.make_folder("/jiro/one-more"), Err(Error::TableFull));
    let v = remount(v);
    assert_eq!(v.usage().files, MAX_ENTRIES as u32 - 1);
}

#[test]
fn names_checked() {
    let mut v = fresh(DEFAULT_SECTORS);
    assert_eq!(v.write("/jiro/a b", b""), Err(Error::BadName));
    assert_eq!(v.write("/jiro/..", b""), Err(Error::BadName));
    assert_eq!(v.write(&format!("/jiro/{}", "n".repeat(41)), b""), Err(Error::BadName));
    v.write(&format!("/jiro/{}", "n".repeat(40)), b"").unwrap();
    v.make_folder("/jiro/d").unwrap();
    assert_eq!(v.make_folder("/jiro/d"), Err(Error::Exists));
    assert_eq!(v.make_folder("/jiro"), Err(Error::Exists));
    assert_eq!(v.write("/jiro/d", b""), Err(Error::IsAFolder));
    assert_eq!(v.write("/other", b""), Err(Error::Protected));
    let long = format!("/jiro/{}/{}/{}/x", "a".repeat(40), "b".repeat(40), "c".repeat(40));
    assert_eq!(v.write(&long, b""), Err(Error::TooLong));
}

#[test]
fn delete_rules() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.make_folder("/jiro/d").unwrap();
    v.write("/jiro/d/f", b"data").unwrap();
    assert_eq!(v.delete("/jiro/d"), Err(Error::NotEmpty));
    assert_eq!(v.delete("/jiro"), Err(Error::Protected));
    assert_eq!(v.delete("/"), Err(Error::Protected));
    assert_eq!(v.delete("/jiro/nope"), Err(Error::NotFound));
    v.delete("/jiro/d/f").unwrap();
    v.delete("/jiro/d").unwrap();
    v.write("/jiro/g", b"g").unwrap();
    assert!(table_text(&v).ends_with("file 81 1 /jiro/g\n"), "{}", table_text(&v));
    assert_eq!(remount(v).usage(), Usage { sectors: DEFAULT_SECTORS, used: 82, files: 1, folders: 1 });
}

#[test]
fn move_file_and_folder() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.write("/jiro/a", b"a").unwrap();
    v.rename("/jiro/a", "/jiro/b").unwrap();
    assert_eq!(v.info("/jiro/a"), Err(Error::NotFound));
    v.make_folder("/jiro/d").unwrap();
    v.make_folder("/jiro/d/e").unwrap();
    v.write("/jiro/d/e/f", b"f").unwrap();
    v.rename("/jiro/d", "/jiro/z").unwrap();
    let mut v = remount(v);
    assert_eq!(read_all(&mut v, "/jiro/z/e/f"), b"f");
    assert_eq!(v.info("/jiro/d"), Err(Error::NotFound));
    assert_eq!(v.rename("/jiro/b", "/jiro/z"), Err(Error::Exists));
    v.rename("/jiro/b", "/jiro/z/e/b").unwrap();
    assert_eq!(read_all(&mut v, "/jiro/z/e/b"), b"a");
    // A name that only starts like the folder does not move with it.
    v.write("/jiro/zz", b"").unwrap();
    v.rename("/jiro/z", "/jiro/y").unwrap();
    assert!(v.info("/jiro/zz").is_ok());
}

#[test]
fn move_into_itself_refused() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.make_folder("/jiro/home").unwrap();
    assert_eq!(v.rename("/jiro/home", "/jiro/home/x"), Err(Error::IntoItself));
    assert_eq!(v.rename("/jiro", "/jiro/x"), Err(Error::Protected));
    assert_eq!(v.rename("/", "/jiro/x"), Err(Error::Protected));
    assert_eq!(v.rename("/jiro/home", "/"), Err(Error::Exists));
    assert!(v.info("/jiro/home").is_ok());
}

/// Replaces `from` with `to` (same length) in the table of a fresh volume.
fn patched(v: &Volume<'_, MemDisk>, from: &[u8], to: &[u8]) -> MemDisk {
    let mut bytes = v.disk.bytes.clone();
    let at = bytes.windows(from.len()).position(|w| w == from).unwrap();
    bytes[at..at + to.len()].copy_from_slice(to);
    MemDisk { bytes }
}

#[test]
fn empty_file_with_a_start_refused() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.write("/jiro/x", b"").unwrap();
    // An empty file pointing into the table: appending would write there.
    let disk = patched(&v, b"file 0 0 /jiro/x\n", b"file 1 0 /jiro/x\n");
    assert_eq!(Volume::mount(disk, table()).err(), Some(Error::BadTable));
}

#[test]
fn shared_sectors_refused() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.write("/jiro/a", b"1").unwrap();
    v.write("/jiro/b", b"2").unwrap();
    let disk = patched(&v, b"file 82 1 /jiro/b\n", b"file 81 1 /jiro/b\n");
    assert_eq!(Volume::mount(disk, table()).err(), Some(Error::BadTable));
}

#[test]
fn reserve_then_put() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.reserve("/jiro/big", 1000).unwrap();
    assert!(table_text(&v).contains("file 81 1000 /jiro/big\n"), "{}", table_text(&v));
    v.put("/jiro/big", 0, &[b'a'; 600]).unwrap();
    v.put("/jiro/big", 600, &[b'b'; 400]).unwrap();
    assert_eq!(v.put("/jiro/big", 999, b"xy"), Err(Error::TooLong), "past the end");
    assert_eq!(v.reserve("/jiro/big", 5), Err(Error::Exists));
    assert_eq!(v.put("/jiro/none", 0, b"x"), Err(Error::NotFound));
    assert_eq!(v.put("/jiro", 0, b""), Err(Error::IsAFolder));
    v.reserve("/jiro/empty", 0).unwrap();
    let mut v = remount(v);
    let mut want = vec![b'a'; 600];
    want.extend([b'b'; 400]);
    assert_eq!(read_all(&mut v, "/jiro/big"), want);
    assert_eq!(read_all(&mut v, "/jiro/empty"), b"");
}

/// A disk with one sector that cannot be read.
struct Flaky {
    inner: MemDisk,
    bad: u32,
}

impl Disk for Flaky {
    fn sectors(&self) -> u32 {
        self.inner.sectors()
    }
    fn read(&mut self, lba: u32, buf: &mut [u8; SECTOR]) -> Result<(), Error> {
        if lba == self.bad {
            return Err(Error::Io);
        }
        self.inner.read(lba, buf)
    }
    fn write(&mut self, lba: u32, buf: &[u8; SECTOR]) -> Result<(), Error> {
        self.inner.write(lba, buf)
    }
}

#[test]
fn scan_reads_every_file() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.make_folder("/jiro/home").unwrap();
    v.write("/jiro/home/a", &[1; 1000]).unwrap();
    v.write("/jiro/home/b", b"bee").unwrap();
    v.write("/jiro/empty", b"").unwrap();
    let mut bad = Vec::new();
    let scan = v.scan(|p| bad.push(String::from(p))).unwrap();
    assert_eq!(scan, Scan { files: 3, folders: 2, sectors: DATA_START + 3, unreadable: 0 });
    assert!(bad.is_empty());
    // The second sector of /jiro/home/a (at 81) cannot be read.
    let mut v = Volume::mount(Flaky { inner: MemDisk { bytes: v.disk.bytes }, bad: 82 }, table()).unwrap();
    let mut bad = Vec::new();
    let scan = v.scan(|p| bad.push(String::from(p))).unwrap();
    assert_eq!(scan.unreadable, 1);
    assert_eq!(bad, ["/jiro/home/a"]);
    // A table sector that cannot be read is an error.
    let mut v = Volume::mount(Flaky { inner: MemDisk { bytes: v.disk.inner.bytes }, bad: 70 }, table()).unwrap();
    assert_eq!(v.scan(|_| {}), Err(Error::Io));
}
