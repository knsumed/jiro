use std::boxed::Box;
use std::string::String;
use std::vec::Vec;
use std::{format, vec};

use super::*;
use crate::mem::MemDisk;

fn table() -> &'static mut Table {
    Box::leak(Table::boxed())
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

/// The lines of the table, sector after sector.
fn table_text(v: &Volume<MemDisk>) -> String {
    let bytes = &v.disk.bytes[SECTOR..v.data_start() as usize * SECTOR];
    String::from_utf8(bytes.iter().copied().filter(|&b| b != 0).collect()).unwrap()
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
    assert!(v.disk.sector(0).starts_with(b"jfs 2\nsectors 8192\ntable 1 80\n\0"));
    let v = fresh(DEFAULT_SECTORS);
    assert!(v.disk.sector(0).starts_with(b"jfs 2\nsectors 32768\ntable 1 256\n\0"));
    assert_eq!(v.data_start(), 257);
}

#[test]
fn table_is_text() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.make_folder("/jiro/home").unwrap();
    v.write("/jiro/home/a.txt", b"hi").unwrap();
    assert_eq!(table_text(&v), "folder /jiro\nfolder /jiro/home\nfile 257 2 /jiro/home/a.txt\n");
}

#[test]
fn list_in_order() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.write("/jiro/b.txt", b"").unwrap();
    v.make_folder("/jiro/a").unwrap();
    v.write("/jiro/a/x", b"x").unwrap();
    let v = remount(v);
    assert_eq!(names(&v, "/jiro"), [("a".into(), Kind::Folder), ("b.txt".into(), Kind::File)]);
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
    let line = b"file 257 1 /jiro/a\n";
    let at = bytes.windows(line.len()).position(|w| w == line).unwrap();
    bytes[at..at + line.len()].copy_from_slice(b"file xyz 1 /jiro/a\n");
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
    assert!(v.disk.sector(v.data_start()).starts_with(b"one"));
    assert!(v.disk.sector(v.data_start() + 1).starts_with(b"two"));
}

#[test]
fn append_in_place_and_moving() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.write("/jiro/a", b"abc").unwrap();
    let big = vec![b'x'; 600];
    v.append("/jiro/a", &big).unwrap();
    assert!(table_text(&v).contains("file 257 603 /jiro/a\n"), "in place: {}", table_text(&v));
    v.write("/jiro/b", b"b").unwrap();
    v.append("/jiro/a", &big).unwrap();
    let mut v = remount(v);
    let mut want = b"abc".to_vec();
    want.extend(&big);
    want.extend(&big);
    assert_eq!(read_all(&mut v, "/jiro/a"), want);
    assert!(table_text(&v).contains("file 260 1203 /jiro/a\n"), "moved: {}", table_text(&v));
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
    assert_eq!(v.data_start(), 81);
    let small = vec![7u8; 9 * 1024];
    v.write("/jiro/f", &small).unwrap();
    assert_eq!(v.write("/jiro/f", &vec![1u8; 20 * 1024]), Err(Error::DiskFull));
    assert_eq!(v.append("/jiro/f", &vec![1u8; 20 * 1024]), Err(Error::DiskFull));
    let mut v = remount(v);
    assert_eq!(read_all(&mut v, "/jiro/f"), small);
}

#[test]
fn too_many_files() {
    let mut v = Volume::format_with(MemDisk::new(DEFAULT_SECTORS), table(), 1024).unwrap();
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
    assert_eq!(v.write("/jiro/a\tb", b""), Err(Error::BadName));
    assert_eq!(v.write("/jiro/caf\u{e9}", b""), Err(Error::BadName));
    assert_eq!(v.write("/jiro/..", b""), Err(Error::BadName));
    assert!(valid_name("lib+gtk@3,0 x.so") && !valid_name(&"n".repeat(256)) && valid_name(&"n".repeat(255)));
    assert_eq!(v.write(&format!("/jiro/{}", "n".repeat(250)), b""), Err(Error::TooLong));
    v.write(&format!("/jiro/{}", "n".repeat(249)), b"").unwrap();
    v.make_folder("/jiro/d").unwrap();
    assert_eq!(v.make_folder("/jiro/d"), Err(Error::Exists));
    assert_eq!(v.make_folder("/jiro"), Err(Error::Exists));
    assert_eq!(v.write("/jiro/d", b""), Err(Error::IsAFolder));
    assert_eq!(v.write("/other", b""), Err(Error::Protected));
    let long = format!("/jiro/d/{}/{}/x", "a".repeat(125), "b".repeat(125));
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
    assert!(table_text(&v).ends_with("file 257 1 /jiro/g\n"), "{}", table_text(&v));
    assert_eq!(remount(v).usage(), Usage { sectors: DEFAULT_SECTORS, used: 258, files: 1, folders: 1 });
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
    let disk = patched(&v, b"file 258 1 /jiro/b\n", b"file 257 2 /jiro/b\n");
    assert_eq!(Volume::mount(disk, table()).err(), Some(Error::BadTable), "same start, other size");
    v.write("/jiro/c", &[1; 1000]).unwrap();
    v.write("/jiro/d", b"4").unwrap();
    let disk = patched(&v, b"file 261 1 /jiro/d\n", b"file 260 1 /jiro/d\n");
    assert_eq!(Volume::mount(disk, table()).err(), Some(Error::BadTable), "inside another file");
}

#[test]
fn reserve_then_put() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.reserve("/jiro/big", 1000).unwrap();
    assert!(table_text(&v).contains("file 257 1000 /jiro/big\n"), "{}", table_text(&v));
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

// ---- version 2 ----

/// A disk that counts the sectors written.
struct Counting {
    disk: MemDisk,
    writes: u32,
}

impl Disk for Counting {
    fn sectors(&self) -> u32 {
        self.disk.sectors()
    }

    fn read(&mut self, lba: u32, buf: &mut [u8; SECTOR]) -> Result<(), Error> {
        self.disk.read(lba, buf)
    }

    fn write(&mut self, lba: u32, buf: &[u8; SECTOR]) -> Result<(), Error> {
        self.writes += 1;
        self.disk.write(lba, buf)
    }
}

/// Lines never cross a sector: each table sector is whole lines, then zeros.
fn sectors_hold_whole_lines(v: &Volume<MemDisk>) {
    for s in 1..v.data_start() {
        let sec = v.disk.sector(s);
        let end = sec.iter().position(|&b| b == 0).unwrap_or(SECTOR);
        assert!(sec[end..].iter().all(|&b| b == 0), "sector {s}");
        assert!(end == 0 || sec[end - 1] == b'\n', "sector {s}");
    }
}

/// `n` files in folders of 100, with long names.
fn many(v: &mut Volume<MemDisk>, n: usize) -> Vec<String> {
    let mut paths = Vec::new();
    v.make_folder("/jiro/many").unwrap();
    for i in 0..n {
        let folder = format!("/jiro/many/folder-{:03}", i / 100);
        if i % 100 == 0 {
            v.make_folder(&folder).unwrap();
        }
        let p = format!("{folder}/lib+gtk@3,0 file number {i} {}.so", "x".repeat(i % 60));
        v.write(&p, p.as_bytes()).unwrap();
        paths.push(p);
    }
    paths
}

#[test]
fn eight_thousand_entries() {
    let disk = MemDisk::new(200_000);
    let mut v = Volume::format_with(disk, table(), 2048).unwrap();
    let paths = many(&mut v, 8000);
    sectors_hold_whole_lines(&v);
    let mut v = remount(v);
    assert_eq!(v.usage().files, 8000);
    assert_eq!(v.usage().folders, 82);
    for p in paths.iter().step_by(7) {
        assert_eq!(read_all(&mut v, p), p.as_bytes());
    }
    let mut names = Vec::new();
    v.list("/jiro/many/folder-042", |n, _| names.push(String::from(n))).unwrap();
    assert_eq!(names.len(), 100);
    assert!(names.windows(2).all(|w| w[0] < w[1]), "in name order");
    let mut n = 0;
    while v.write(&format!("/jiro/{n}"), b"").is_ok() {
        n += 1;
    }
    assert_eq!(v.write("/jiro/one-more", b""), Err(Error::TableFull));
    assert_eq!(n + 8000 + 82, MAX_ENTRIES);
    // A folder of 100 files moves: more than a few table sectors change.
    v.rename("/jiro/many/folder-042", "/jiro/many/a-new-and-much-longer-name").unwrap();
    sectors_hold_whole_lines(&v);
    let mut v = remount(v);
    let moved = paths[4200].replace("folder-042", "a-new-and-much-longer-name");
    assert_eq!(read_all(&mut v, &moved), paths[4200].as_bytes());
    assert_eq!(v.info(&paths[4200]), Err(Error::NotFound));
    assert_eq!(v.usage().files as usize, 8000 + n);
}

/// A small write on a full table writes the data and one table sector.
#[test]
fn a_small_write_writes_one_table_sector() {
    let mut v = Volume::format_with(MemDisk::new(200_000), table(), 2048).unwrap();
    let paths = many(&mut v, 8000);
    let disk = Counting { disk: MemDisk { bytes: std::mem::take(&mut v.disk.bytes) }, writes: 0 };
    let mut v = Volume::mount(disk, table()).unwrap();
    v.delete(&paths[0]).unwrap();
    v.disk.writes = 0;
    let at = std::time::Instant::now();
    v.write("/jiro/many/folder-079/a.txt", &[b'a'; 100]).unwrap();
    let took = at.elapsed();
    std::eprintln!("100-byte file on a table of 8000 entries: {} sectors written, {took:?}", v.disk.writes);
    assert_eq!(v.disk.writes, 2, "the data and one table sector");
    v.disk.writes = 0;
    v.write("/jiro/many/folder-079/a.txt", &[b'b'; 100]).unwrap();
    v.append("/jiro/many/folder-079/a.txt", b"more").unwrap();
    v.delete("/jiro/many/folder-079/a.txt").unwrap();
    assert!(v.disk.writes <= 2 + 3 + 2 + 2, "{}", v.disk.writes);
    // A folder of 100 moves: its lines' sectors are written in sector order.
    v.disk.writes = 0;
    v.rename("/jiro/many/folder-050", "/jiro/many/folder-050-with-a-longer-name").unwrap();
    assert!(v.disk.writes > 8, "{}", v.disk.writes);
    let mut v = Volume::mount(MemDisk { bytes: std::mem::take(&mut v.disk.disk.bytes) }, table()).unwrap();
    let p = paths[5000].replace("folder-050", "folder-050-with-a-longer-name");
    assert_eq!(read_all(&mut v, &p), paths[5000].as_bytes());
}

/// Random changes on a small table, each checked against a model and
/// against the disk mounted again.
#[test]
fn random_changes_survive_a_remount() {
    use std::collections::BTreeMap;
    let mut seed = 12345u64;
    let mut rnd = |n: u64| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) % n
    };
    let mut v = Volume::format_with(MemDisk::new(6000), table(), 10).unwrap();
    // path -> Some(content) for a file, None for a folder
    let mut model: BTreeMap<String, Option<Vec<u8>>> = BTreeMap::new();
    model.insert("/jiro".into(), None);
    for step in 0..3000 {
        let folders: Vec<String> = model.iter().filter(|(_, c)| c.is_none()).map(|(p, _)| p.clone()).collect();
        let files: Vec<String> = model.iter().filter(|(_, c)| c.is_some()).map(|(p, _)| p.clone()).collect();
        let folder = &folders[rnd(folders.len() as u64) as usize];
        let new = format!("{folder}/{}{}", ["a", "b c", "lib+x@1,2", "z"][rnd(4) as usize], "n".repeat(rnd(40) as usize));
        let data: Vec<u8> = (0..rnd(1500)).map(|i| (i + step) as u8).collect();
        let file = (!files.is_empty()).then(|| files[rnd(files.len() as u64) as usize].clone());
        let op = rnd(9);
        let r = match (op, &file) {
            (0, _) => v.make_folder(&new).map(|_| {
                model.insert(new.clone(), None);
            }),
            (1, Some(f)) => v.append(f, &data).map(|_| {
                model.get_mut(f).unwrap().as_mut().unwrap().extend(&data);
            }),
            (2 | 7, Some(f)) => v.delete(f).map(|_| {
                model.remove(f);
            }),
            (3, Some(f)) => v.share(&new, f).map(|_| {
                let c = model[f].clone();
                model.insert(new.clone(), c);
            }),
            (4, Some(f)) if !data.is_empty() => {
                let size = model[f].as_ref().unwrap().len();
                let at = rnd(size as u64 + 1) as usize;
                let k = data.len().min(size - at);
                v.put(f, at as u32, &data[..k]).map(|_| {
                    model.get_mut(f).unwrap().as_mut().unwrap()[at..at + k].copy_from_slice(&data[..k]);
                })
            }
            (5 | 8, _) if folder != "/jiro" => {
                let new = format!("{}/{}", parent(folder), &new[folder.len() + 1..]);
                v.rename(folder, &new).map(|_| {
                let moved: Vec<String> =
                    model.keys().filter(|p| *p == folder || p.starts_with(&format!("{folder}/"))).cloned().collect();
                    for p in moved {
                        let c = model.remove(&p).unwrap();
                        model.insert(format!("{new}{}", &p[folder.len()..]), c);
                    }
                })
            }
            _ => v.write(&new, &data).map(|_| {
                model.insert(new.clone(), Some(data.clone()));
            }),
        };
        if let Err(e) = r {
            assert!(matches!(e, Error::TableFull | Error::Exists | Error::TooLong | Error::IntoItself | Error::IsAFolder), "{e:?}");
        }
        if std::env::var("JFS_DEBUG").is_ok() { for (p, c) in &model { if let Some(c) = c { if &read_all(&mut v, p) != c { panic!("{p} wrong after step {step} op {op} file {file:?} new {new}"); } } } }
        if step % 50 != 49 {
            continue;
        }
        sectors_hold_whole_lines(&v);
        let mut w = Volume::mount(MemDisk { bytes: v.disk.bytes.clone() }, table()).unwrap();
        for (p, c) in &model {
            match c {
                Some(c) => assert_eq!(&read_all(&mut w, p), c, "{p} at step {step}"),
                None => assert_eq!(w.info(p).unwrap().kind, Kind::Folder),
            }
        }
        let u = w.usage();
        assert_eq!((u.files + u.folders) as usize, model.len());
        v = w;
    }
}

#[test]
fn a_line_that_grows_moves_to_a_sector_with_room() {
    let mut v = Volume::format_with(MemDisk::new(4000), table(), 80).unwrap();
    // Lines of 100 and 99 bytes: five in the first sector, 3 bytes left.
    for i in 0..5 {
        v.write(&format!("/jiro/{i}{}", "n".repeat(if i == 0 { 83 } else { 82 })), b"").unwrap();
    }
    assert_eq!(v.disk.sector(1).iter().position(|&b| b == 0), Some(509));
    // Its line grows by 4 bytes ("81 5000" for "0 0").
    let p = format!("/jiro/0{}", "n".repeat(83));
    v.write(&p, &[1; 5000]).unwrap();
    sectors_hold_whole_lines(&v);
    assert!(!String::from_utf8_lossy(v.disk.sector(1)).contains(&p));
    assert!(String::from_utf8_lossy(v.disk.sector(2)).contains(&p));
    let mut v = remount(v);
    assert_eq!(read_all(&mut v, &p), [1; 5000]);
}

#[test]
fn a_full_table_says_so_and_changes_nothing() {
    let mut v = Volume::format_with(MemDisk::new(4000), table(), 2).unwrap();
    v.make_folder("/jiro/d").unwrap();
    // Lines of 64 bytes: 7 in the first sector, 8 fill the second.
    let mut n = 0;
    while v.write(&format!("/jiro/d/{n:0>46}"), b"").is_ok() {
        n += 1;
    }
    assert_eq!(n, 15);
    assert_eq!(v.write(&format!("/jiro/d/{:x>46}", 0), b""), Err(Error::TableFull));
    // Renaming to a longer name needs more room than there is.
    assert_eq!(v.rename("/jiro/d", &format!("/jiro/{}", "e".repeat(100))), Err(Error::TableFull));
    assert!(v.info("/jiro/d").is_ok());
    // A file that grows past its sector's room, with no room elsewhere.
    let p = format!("/jiro/d/{:0>46}", 14);
    assert_eq!(v.write(&p, &[1; 1 << 20]), Err(Error::TableFull));
    let mut v = remount(v);
    assert_eq!(v.info(&p).unwrap().size, 0);
    assert_eq!(v.usage().files, 15);
    v.rename("/jiro/d", "/jiro/e").unwrap();
    assert_eq!(remount(v).usage().files, 15);
}

#[test]
fn long_names_and_odd_characters() {
    let mut v = fresh(DEFAULT_SECTORS);
    let mut p = String::from("/jiro");
    for part in ["usr", "share", "icons", "Adwaita", "symbolic", "legacy"] {
        p = format!("{p}/{part}");
        v.make_folder(&p).unwrap();
    }
    let name = format!("go-previous-rtl+symbolic@2x,v1 {}.svg", "z".repeat(150));
    let file = format!("{p}/{name}");
    assert!(file.len() <= MAX_PATH);
    v.write(&file, b"<svg/>").unwrap();
    let mut v = remount(v);
    assert_eq!(read_all(&mut v, &file), b"<svg/>");
    assert_eq!(names(&v, &p), [(name.clone(), Kind::File)]);
}

#[test]
fn a_bad_table_sector_is_refused() {
    let v = fresh(DEFAULT_SECTORS);
    // Junk after the zero that ends the lines.
    let mut bytes = v.disk.bytes.clone();
    bytes[SECTOR + 300] = b'x';
    assert_eq!(Volume::mount(MemDisk { bytes }, table()).err(), Some(Error::BadTable));
    // A line that does not end in its sector.
    let mut bytes = v.disk.bytes.clone();
    bytes[SECTOR + 12] = b'x';
    assert_eq!(Volume::mount(MemDisk { bytes }, table()).err(), Some(Error::BadTable));
    // Twice the same path, in two sectors.
    let mut bytes = v.disk.bytes.clone();
    bytes.copy_within(SECTOR..SECTOR + 13, 2 * SECTOR);
    assert_eq!(Volume::mount(MemDisk { bytes }, table()).err(), Some(Error::BadTable));
    // A table bigger than the disk, or than jfs allows.
    let mut bytes = v.disk.bytes.clone();
    bytes[..40].copy_from_slice(b"jfs 2\nsectors 32768\ntable 1 99999\n\0\0\0\0\0\0");
    assert_eq!(Volume::mount(MemDisk { bytes }, table()).err(), Some(Error::NotJfs));
}

#[test]
fn shared_sectors() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.write("/jiro/libfoo.so.1.2.3", &[7; 3000]).unwrap();
    v.share("/jiro/libfoo.so.1", "/jiro/libfoo.so.1.2.3").unwrap();
    v.share("/jiro/libfoo.so", "/jiro/libfoo.so.1.2.3").unwrap();
    assert_eq!(v.share("/jiro/libfoo.so", "/jiro/libfoo.so.1"), Err(Error::Exists));
    assert_eq!(v.share("/jiro/x", "/jiro"), Err(Error::IsAFolder));
    let used = v.usage().used;
    assert_eq!(used, v.data_start() + 6, "counted once");
    let mut v = remount(v);
    assert_eq!(read_all(&mut v, "/jiro/libfoo.so"), [7; 3000]);
    // Deleting one keeps the sectors of the others.
    v.delete("/jiro/libfoo.so.1.2.3").unwrap();
    v.write("/jiro/other", &[9; 3000]).unwrap();
    assert_eq!(read_all(&mut v, "/jiro/libfoo.so.1"), [7; 3000]);
    // Writing into one gives it sectors of its own first.
    v.put("/jiro/libfoo.so.1", 0, b"changed").unwrap();
    assert_eq!(&read_all(&mut v, "/jiro/libfoo.so.1")[..7], b"changed");
    assert_eq!(read_all(&mut v, "/jiro/libfoo.so"), [7; 3000]);
    v.share("/jiro/again", "/jiro/libfoo.so").unwrap();
    v.append("/jiro/again", b"!").unwrap();
    assert_eq!(read_all(&mut v, "/jiro/libfoo.so"), [7; 3000]);
    let mut v = remount(v);
    assert_eq!(read_all(&mut v, "/jiro/again").len(), 3001);
    assert_eq!(read_all(&mut v, "/jiro/other"), [9; 3000]);
}

// ---- version 1 ----

/// A version 1 disk with these table lines.
fn v1_disk(sectors: u32, lines: &str) -> MemDisk {
    let mut d = MemDisk::new(sectors);
    let sb = format!("jfs 1\nsectors {sectors}\ntable 1 80\n");
    d.bytes[..sb.len()].copy_from_slice(sb.as_bytes());
    d.bytes[SECTOR..SECTOR + lines.len()].copy_from_slice(lines.as_bytes());
    d
}

#[test]
fn version_1_still_mounts() {
    let mut lines = String::from("folder /jiro\nfolder /jiro/home\n");
    for i in 0..30 {
        lines += &format!("file {} 5 /jiro/home/file-number-{i:0>20}.txt\n", 81 + i);
    }
    assert!(lines.len() > SECTOR, "lines cross sectors");
    let mut d = v1_disk(4096, &lines);
    for i in 0..30 {
        let at = (81 + i) * SECTOR;
        d.bytes[at..at + 5].copy_from_slice(format!("hi{i:0>3}").as_bytes());
    }
    let mut v = Volume::mount(d, table()).unwrap();
    assert_eq!(v.version(), 1);
    assert_eq!(v.data_start(), 81);
    assert_eq!(read_all(&mut v, "/jiro/home/file-number-00000000000000000007.txt"), b"hi007");
    v.write("/jiro/home/new.txt", b"new").unwrap();
    v.rename("/jiro/home/file-number-00000000000000000003.txt", "/jiro/three").unwrap();
    // It stays version 1, with version 1 limits.
    assert_eq!(v.write("/jiro/a b", b""), Err(Error::BadName));
    assert_eq!(v.write(&format!("/jiro/{}", "n".repeat(41)), b""), Err(Error::BadName));
    assert_eq!(v.share("/jiro/x", "/jiro/three"), Err(Error::Protected));
    let mut v = remount(v);
    assert_eq!(v.version(), 1);
    assert!(v.disk.sector(0).starts_with(b"jfs 1\nsectors 4096\ntable 1 80\n"));
    assert_eq!(read_all(&mut v, "/jiro/three"), b"hi003");
    assert_eq!(read_all(&mut v, "/jiro/home/new.txt"), b"new");
    assert!(table_text(&v).starts_with("folder /jiro\nfolder /jiro/home\nfile 81 5 "));
    for i in 0..V1_MAX_ENTRIES {
        if v.write(&format!("/jiro/f{i}"), b"").is_err() {
            assert_eq!(v.usage().files + v.usage().folders, V1_MAX_ENTRIES as u32);
            return;
        }
    }
    panic!("no limit");
}

#[test]
fn version_1_shared_sectors_refused() {
    let d = v1_disk(4096, "folder /jiro\nfile 81 5 /jiro/a\nfile 81 5 /jiro/b\n");
    assert_eq!(Volume::mount(d, table()).err(), Some(Error::BadTable));
}

#[test]
fn links_are_kept() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.make_folder("/jiro/linux").unwrap();
    v.make_folder("/jiro/linux/drive_c").unwrap();
    v.make_link("/jiro/linux/c:", b"drive_c").unwrap();
    v.make_link("/jiro/linux/z:", b"/").unwrap();
    assert!(table_text(&v).contains("link "));
    let mut v = remount(v);
    assert_eq!(v.info("/jiro/linux/c:").unwrap(), Info { kind: Kind::Link, size: 7 });
    assert_eq!(read_all(&mut v, "/jiro/linux/c:"), b"drive_c");
    assert_eq!(read_all(&mut v, "/jiro/linux/z:"), b"/");
    assert_eq!(names(&v, "/jiro/linux")[0], ("c:".into(), Kind::Link));
    assert_eq!(v.make_link("/jiro/linux/c:", b"x"), Err(Error::Exists));
    assert_eq!(v.make_link("/jiro/linux/e:", b""), Err(Error::BadName));
    assert_eq!(v.make_link("/jiro/nowhere/e:", b"x"), Err(Error::NotFound));
    // Written over, a link becomes a file; deleted, its sectors are free.
    v.write("/jiro/linux/c:", b"data").unwrap();
    let mut v = remount(v);
    assert_eq!(v.info("/jiro/linux/c:").unwrap(), Info { kind: Kind::File, size: 4 });
    v.delete("/jiro/linux/z:").unwrap();
    assert_eq!(v.info("/jiro/linux/z:"), Err(Error::NotFound));
    assert_eq!(v.usage().files, 1);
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
    let data = v.data_start();
    v.make_folder("/jiro/home").unwrap();
    v.write("/jiro/home/a", &[1; 1000]).unwrap();
    v.write("/jiro/home/b", b"bee").unwrap();
    v.write("/jiro/empty", b"").unwrap();
    let mut bad = Vec::new();
    let scan = v.scan(|p| bad.push(String::from(p))).unwrap();
    assert_eq!(scan, Scan { files: 3, folders: 2, sectors: data + 3, unreadable: 0 });
    assert!(bad.is_empty());
    let mut v = Volume::mount(Flaky { inner: MemDisk { bytes: v.disk.bytes }, bad: u32::MAX }, table()).unwrap();
    // The second sector of /jiro/home/a cannot be read.
    v.disk().bad = data + 1;
    let mut bad = Vec::new();
    let scan = v.scan(|p| bad.push(String::from(p))).unwrap();
    assert_eq!(scan.unreadable, 1);
    assert_eq!(bad, ["/jiro/home/a"]);
    // A table sector that cannot be read is an error.
    v.disk().bad = data - 1;
    assert_eq!(v.scan(|_| {}), Err(Error::Io));
}
