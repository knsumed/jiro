use std::string::String;
use std::vec::Vec;
use std::{format, vec};

use super::*;
use crate::mem::MemDisk;

fn table() -> &'static mut Table {
    Table::leaked(2048)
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

fn remount(mut v: Volume<MemDisk>) -> Volume<'static, MemDisk> {
    v.sync().unwrap();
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
    v.make_folder("/arcane/home").unwrap();
    let v = remount(v);
    assert_eq!(v.info("/arcane/home").unwrap().kind, Kind::Folder);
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
    v.make_folder("/arcane/home").unwrap();
    v.write("/arcane/home/a.txt", b"hi").unwrap();
    assert_eq!(table_text(&v), "folder /arcane\nfolder /arcane/home\nfile 257 2 /arcane/home/a.txt\n");
}

#[test]
fn list_in_order() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.write("/arcane/b.txt", b"").unwrap();
    v.make_folder("/arcane/a").unwrap();
    v.write("/arcane/a/x", b"x").unwrap();
    let v = remount(v);
    assert_eq!(names(&v, "/arcane"), [("a".into(), Kind::Folder), ("b.txt".into(), Kind::File)]);
    assert_eq!(names(&v, "/"), [("arcane".into(), Kind::Folder)]);
    assert_eq!(v.list("/arcane/b.txt", |_, _| {}), Err(Error::NotAFolder));
}

#[test]
fn read_at_offset() {
    let mut v = fresh(DEFAULT_SECTORS);
    let data: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
    v.write("/arcane/d", &data).unwrap();
    let mut buf = [0u8; 100];
    assert_eq!(v.read("/arcane/d", 510, &mut buf).unwrap(), 100);
    assert_eq!(&buf[..], &data[510..610]);
    assert_eq!(v.read("/arcane/d", 950, &mut buf).unwrap(), 50);
    assert_eq!(v.read("/arcane/d", 1000, &mut buf).unwrap(), 0);
    assert_eq!(v.read("/arcane", 0, &mut buf), Err(Error::IsAFolder));
}

#[test]
fn not_jfs_refused() {
    assert_eq!(Volume::mount(MemDisk::new(200), table()).err(), Some(Error::NotJfs));
}

#[test]
fn bad_table_refused() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.write("/arcane/a", b"1").unwrap();
    let mut bytes = v.disk.bytes.clone();
    let line = b"file 257 1 /arcane/a\n";
    let at = bytes.windows(line.len()).position(|w| w == line).unwrap();
    bytes[at..at + line.len()].copy_from_slice(b"file xyz 1 /arcane/a\n");
    assert_eq!(Volume::mount(MemDisk { bytes }, table()).err(), Some(Error::BadTable));
    // A file whose parent is missing.
    let mut v = fresh(DEFAULT_SECTORS);
    v.make_folder("/arcane/f").unwrap();
    let mut bytes = v.disk.bytes.clone();
    let at = bytes.windows(15).position(|w| w == b"folder /arcane\n").unwrap();
    bytes[at..at + 15].copy_from_slice(b"folder /arcanx\n");
    assert_eq!(Volume::mount(MemDisk { bytes }, table()).err(), Some(Error::BadTable));
}

#[test]
fn missing_parent() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.write("/arcane/a.txt", b"a").unwrap();
    assert_eq!(v.info("/arcane/nope/x"), Err(Error::NotFound));
    assert_eq!(v.info("/arcane/a.txt/x"), Err(Error::NotAFolder));
    assert_eq!(v.info("/arcane/a.txt/x/y"), Err(Error::NotAFolder));
    assert_eq!(v.write("/arcane/nope/x", b""), Err(Error::NotFound));
}

#[test]
fn write_replace_read() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.write("/arcane/f", b"one").unwrap();
    v.write("/arcane/f", b"two!").unwrap();
    let mut v = remount(v);
    assert_eq!(read_all(&mut v, "/arcane/f"), b"two!");
    assert_eq!(v.info("/arcane/f").unwrap().size, 4);
}

#[test]
fn write_never_overwrites_live_data() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.write("/arcane/f", b"one").unwrap();
    v.write("/arcane/f", b"two").unwrap();
    assert!(!v.disk.sector(v.data_start()).starts_with(b"two"));
    assert!(v.disk.sector(v.data_start() + 1).starts_with(b"two"));
}

#[test]
fn append_in_place_and_moving() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.write("/arcane/a", b"abc").unwrap();
    let big = vec![b'x'; 600];
    v.append("/arcane/a", &big).unwrap();
    v.sync().unwrap();
    assert!(table_text(&v).contains("file 257 603 /arcane/a\n"), "in place: {}", table_text(&v));
    v.write("/arcane/b", b"b").unwrap();
    v.append("/arcane/a", &big).unwrap();
    let mut v = remount(v);
    let mut want = b"abc".to_vec();
    want.extend(&big);
    want.extend(&big);
    assert_eq!(read_all(&mut v, "/arcane/a"), want);
    assert!(table_text(&v).contains("file 260 1203 /arcane/a\n"), "moved: {}", table_text(&v));
    assert_eq!(read_all(&mut v, "/arcane/b"), b"b");
    v.append("/arcane/new", b"n").unwrap();
    assert_eq!(read_all(&mut v, "/arcane/new"), b"n");
    v.write("/arcane/empty", b"").unwrap();
    v.append("/arcane/empty", b"e").unwrap();
    assert_eq!(read_all(&mut v, "/arcane/empty"), b"e");
}

#[test]
fn full_disk_keeps_old_content() {
    let mut v = fresh(100);
    assert_eq!(v.data_start(), 81);
    let small = vec![7u8; 9 * 1024];
    v.write("/arcane/f", &small).unwrap();
    assert_eq!(v.write("/arcane/f", &vec![1u8; 20 * 1024]), Err(Error::DiskFull));
    assert_eq!(v.append("/arcane/f", &vec![1u8; 20 * 1024]), Err(Error::DiskFull));
    let mut v = remount(v);
    assert_eq!(read_all(&mut v, "/arcane/f"), small);
}

#[test]
fn too_many_files() {
    let mut v = Volume::format_with(MemDisk::new(DEFAULT_SECTORS), table(), 1024).unwrap();
    assert_eq!(v.max_entries(), 8192);
    for i in 1..8192 {
        v.write(&format!("/arcane/{i:0>32}"), b"").unwrap();
    }
    assert_eq!(v.write("/arcane/one-more", b""), Err(Error::TableFull));
    assert_eq!(v.make_folder("/arcane/one-more"), Err(Error::TableFull));
    let v = remount(v);
    assert_eq!(v.usage().files, 8191);
}

#[test]
fn names_checked() {
    let mut v = fresh(DEFAULT_SECTORS);
    assert_eq!(v.write("/arcane/a\tb", b""), Err(Error::BadName));
    assert_eq!(v.write("/arcane/a\u{85}b", b""), Err(Error::BadName));
    v.write("/arcane/caf\u{e9}", b"").unwrap();
    assert_eq!(v.write("/arcane/..", b""), Err(Error::BadName));
    assert!(valid_name("lib+gtk@3,0 x.so") && !valid_name(&"n".repeat(256)) && valid_name(&"n".repeat(255)));
    assert_eq!(v.write(&format!("/arcane/{}", "n".repeat(248)), b""), Err(Error::TooLong));
    v.write(&format!("/arcane/{}", "n".repeat(247)), b"").unwrap();
    v.make_folder("/arcane/d").unwrap();
    assert_eq!(v.make_folder("/arcane/d"), Err(Error::Exists));
    assert_eq!(v.make_folder("/arcane"), Err(Error::Exists));
    assert_eq!(v.write("/arcane/d", b""), Err(Error::IsAFolder));
    assert_eq!(v.write("/other", b""), Err(Error::Protected));
    let long = format!("/arcane/d/{}/{}/x", "a".repeat(125), "b".repeat(125));
    assert_eq!(v.write(&long, b""), Err(Error::TooLong));
}

#[test]
fn delete_rules() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.make_folder("/arcane/d").unwrap();
    v.write("/arcane/d/f", b"data").unwrap();
    assert_eq!(v.delete("/arcane/d"), Err(Error::NotEmpty));
    assert_eq!(v.delete("/arcane"), Err(Error::Protected));
    assert_eq!(v.delete("/"), Err(Error::Protected));
    assert_eq!(v.delete("/arcane/nope"), Err(Error::NotFound));
    v.delete("/arcane/d/f").unwrap();
    v.delete("/arcane/d").unwrap();
    v.write("/arcane/g", b"g").unwrap();
    assert!(table_text(&v).ends_with("file 257 1 /arcane/g\n"), "{}", table_text(&v));
    assert_eq!(remount(v).usage(), Usage { sectors: DEFAULT_SECTORS as u64, used: 258, files: 1, folders: 1 });
}

#[test]
fn move_file_and_folder() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.write("/arcane/a", b"a").unwrap();
    v.rename("/arcane/a", "/arcane/b").unwrap();
    assert_eq!(v.info("/arcane/a"), Err(Error::NotFound));
    v.make_folder("/arcane/d").unwrap();
    v.make_folder("/arcane/d/e").unwrap();
    v.write("/arcane/d/e/f", b"f").unwrap();
    v.rename("/arcane/d", "/arcane/z").unwrap();
    let mut v = remount(v);
    assert_eq!(read_all(&mut v, "/arcane/z/e/f"), b"f");
    assert_eq!(v.info("/arcane/d"), Err(Error::NotFound));
    assert_eq!(v.rename("/arcane/b", "/arcane/z"), Err(Error::Exists));
    v.rename("/arcane/b", "/arcane/z/e/b").unwrap();
    assert_eq!(read_all(&mut v, "/arcane/z/e/b"), b"a");
    // A name that only starts like the folder does not move with it.
    v.write("/arcane/zz", b"").unwrap();
    v.rename("/arcane/z", "/arcane/y").unwrap();
    assert!(v.info("/arcane/zz").is_ok());
}

#[test]
fn move_into_itself_refused() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.make_folder("/arcane/home").unwrap();
    assert_eq!(v.rename("/arcane/home", "/arcane/home/x"), Err(Error::IntoItself));
    assert_eq!(v.rename("/arcane", "/arcane/x"), Err(Error::Protected));
    assert_eq!(v.rename("/", "/arcane/x"), Err(Error::Protected));
    assert_eq!(v.rename("/arcane/home", "/"), Err(Error::Exists));
    assert!(v.info("/arcane/home").is_ok());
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
    v.write("/arcane/x", b"").unwrap();
    // An empty file pointing into the table: appending would write there.
    let disk = patched(&v, b"file 0 0 /arcane/x\n", b"file 1 0 /arcane/x\n");
    assert_eq!(Volume::mount(disk, table()).err(), Some(Error::BadTable));
}

#[test]
fn shared_sectors_refused() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.write("/arcane/a", b"1").unwrap();
    v.write("/arcane/b", b"2").unwrap();
    let disk = patched(&v, b"file 258 1 /arcane/b\n", b"file 257 2 /arcane/b\n");
    assert_eq!(Volume::mount(disk, table()).err(), Some(Error::BadTable), "same start, other size");
    v.write("/arcane/c", &[1; 1000]).unwrap();
    v.write("/arcane/d", b"4").unwrap();
    let disk = patched(&v, b"file 261 1 /arcane/d\n", b"file 260 1 /arcane/d\n");
    assert_eq!(Volume::mount(disk, table()).err(), Some(Error::BadTable), "inside another file");
}

#[test]
fn reserve_then_put() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.reserve("/arcane/big", 1000).unwrap();
    assert!(table_text(&v).contains("file 257 1000 /arcane/big\n"), "{}", table_text(&v));
    v.put("/arcane/big", 0, &[b'a'; 600]).unwrap();
    v.put("/arcane/big", 600, &[b'b'; 400]).unwrap();
    assert_eq!(v.put("/arcane/big", 999, b"xy"), Err(Error::TooLong), "past the end");
    assert_eq!(v.reserve("/arcane/big", 5), Err(Error::Exists));
    assert_eq!(v.put("/arcane/none", 0, b"x"), Err(Error::NotFound));
    assert_eq!(v.put("/arcane", 0, b""), Err(Error::IsAFolder));
    v.reserve("/arcane/empty", 0).unwrap();
    let mut v = remount(v);
    let mut want = vec![b'a'; 600];
    want.extend([b'b'; 400]);
    assert_eq!(read_all(&mut v, "/arcane/big"), want);
    assert_eq!(read_all(&mut v, "/arcane/empty"), b"");
}

// ---- version 2 ----

/// A disk that counts the sectors written.
struct Counting {
    disk: MemDisk,
    writes: u32,
}

impl Disk for Counting {
    fn sectors(&self) -> u64 {
        self.disk.sectors()
    }

    fn read(&mut self, lba: u64, buf: &mut [u8; SECTOR]) -> Result<(), Error> {
        self.disk.read(lba, buf)
    }

    fn write(&mut self, lba: u64, buf: &[u8; SECTOR]) -> Result<(), Error> {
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
    v.make_folder("/arcane/many").unwrap();
    for i in 0..n {
        let folder = format!("/arcane/many/folder-{:03}", i / 100);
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
    v.list("/arcane/many/folder-042", |n, _| names.push(String::from(n))).unwrap();
    assert_eq!(names.len(), 100);
    assert!(names.windows(2).all(|w| w[0] < w[1]), "in name order");
    let mut n = 0;
    while v.write(&format!("/arcane/{n}"), b"").is_ok() {
        n += 1;
    }
    assert_eq!(v.write("/arcane/one-more", b""), Err(Error::TableFull));
    assert_eq!(n + 8000 + 82, 16384);
    // A folder of 100 files moves: more than a few table sectors change.
    v.rename("/arcane/many/folder-042", "/arcane/many/a-new-and-much-longer-name").unwrap();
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
    v.write("/arcane/many/folder-079/a.txt", &[b'a'; 100]).unwrap();
    let took = at.elapsed();
    std::eprintln!("100-byte file on a table of 8000 entries: {} sectors written, {took:?}", v.disk.writes);
    assert_eq!(v.disk.writes, 2, "the data and one table sector");
    v.disk.writes = 0;
    v.write("/arcane/many/folder-079/a.txt", &[b'b'; 100]).unwrap();
    v.append("/arcane/many/folder-079/a.txt", b"more").unwrap();
    v.delete("/arcane/many/folder-079/a.txt").unwrap();
    assert!(v.disk.writes <= 2 + 3 + 2 + 2, "{}", v.disk.writes);
    // A folder of 100 moves: its lines' sectors are written in sector order.
    v.disk.writes = 0;
    v.rename("/arcane/many/folder-050", "/arcane/many/folder-050-with-a-longer-name").unwrap();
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
    model.insert("/arcane".into(), None);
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
            (5 | 8, _) if folder != "/arcane" => {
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
        v.sync().unwrap();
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
    // Lines of 100 and 99 bytes: five in the first sector, 1 byte left.
    for i in 0..5 {
        v.write(&format!("/arcane/{i}{}", "n".repeat(if i == 0 { 81 } else { 80 })), b"").unwrap();
    }
    assert_eq!(v.disk.sector(1).iter().position(|&b| b == 0), Some(511));
    // Its line grows by 4 bytes ("81 5000" for "0 0").
    let p = format!("/arcane/0{}", "n".repeat(81));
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
    v.make_folder("/arcane/d").unwrap();
    // Lines of 64 bytes: 7 in the first sector, 8 fill the second.
    let mut n = 0;
    while v.write(&format!("/arcane/d/{n:0>44}"), b"").is_ok() {
        n += 1;
    }
    assert_eq!(n, 15);
    assert_eq!(v.write(&format!("/arcane/d/{:x>44}", 0), b""), Err(Error::TableFull));
    // Renaming to a longer name needs more room than there is.
    assert_eq!(v.rename("/arcane/d", &format!("/arcane/{}", "e".repeat(100))), Err(Error::TableFull));
    assert!(v.info("/arcane/d").is_ok());
    // A file that grows past its sector's room, with no room elsewhere.
    let p = format!("/arcane/d/{:0>44}", 14);
    assert_eq!(v.write(&p, &[1; 1 << 20]), Err(Error::TableFull));
    let mut v = remount(v);
    assert_eq!(v.info(&p).unwrap().size, 0);
    assert_eq!(v.usage().files, 15);
    v.rename("/arcane/d", "/arcane/e").unwrap();
    assert_eq!(remount(v).usage().files, 15);
}

#[test]
fn long_names_and_odd_characters() {
    let mut v = fresh(DEFAULT_SECTORS);
    let mut p = String::from("/arcane");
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
    bytes[SECTOR + 14] = b'x';
    assert_eq!(Volume::mount(MemDisk { bytes }, table()).err(), Some(Error::BadTable));
    // Twice the same path, in two sectors: a power cut can leave that.
    let mut bytes = v.disk.bytes.clone();
    bytes.copy_within(SECTOR..SECTOR + 15, 2 * SECTOR);
    let w = Volume::mount(MemDisk { bytes }, table()).unwrap();
    assert_eq!(table_text(&w), "folder /arcane\n");
    // But not a folder and a file.
    let mut w = remount(v);
    w.make_folder("/arcane/x").unwrap();
    let v = Volume { t: table(), ..w };
    let mut bytes = v.disk.bytes.clone();
    bytes[2 * SECTOR..2 * SECTOR + 19].copy_from_slice(b"file 0 0 /arcane/x\n");
    assert_eq!(Volume::mount(MemDisk { bytes }, table()).err(), Some(Error::BadTable));
    // A table bigger than the disk, or than jfs allows.
    let mut bytes = v.disk.bytes.clone();
    bytes[..40].copy_from_slice(b"jfs 2\nsectors 32768\ntable 1 99999\n\0\0\0\0\0\0");
    assert_eq!(Volume::mount(MemDisk { bytes }, table()).err(), Some(Error::NotJfs));
}

#[test]
fn shared_sectors() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.write("/arcane/libfoo.so.1.2.3", &[7; 3000]).unwrap();
    v.share("/arcane/libfoo.so.1", "/arcane/libfoo.so.1.2.3").unwrap();
    v.share("/arcane/libfoo.so", "/arcane/libfoo.so.1.2.3").unwrap();
    assert_eq!(v.share("/arcane/libfoo.so", "/arcane/libfoo.so.1"), Err(Error::Exists));
    assert_eq!(v.share("/arcane/x", "/arcane"), Err(Error::IsAFolder));
    let used = v.usage().used;
    assert_eq!(used, v.data_start() + 6, "counted once");
    let mut v = remount(v);
    assert_eq!(read_all(&mut v, "/arcane/libfoo.so"), [7; 3000]);
    // Deleting one keeps the sectors of the others.
    v.delete("/arcane/libfoo.so.1.2.3").unwrap();
    v.write("/arcane/other", &[9; 3000]).unwrap();
    assert_eq!(read_all(&mut v, "/arcane/libfoo.so.1"), [7; 3000]);
    // Writing into one gives it sectors of its own first.
    v.put("/arcane/libfoo.so.1", 0, b"changed").unwrap();
    assert_eq!(&read_all(&mut v, "/arcane/libfoo.so.1")[..7], b"changed");
    assert_eq!(read_all(&mut v, "/arcane/libfoo.so"), [7; 3000]);
    v.share("/arcane/again", "/arcane/libfoo.so").unwrap();
    v.append("/arcane/again", b"!").unwrap();
    assert_eq!(read_all(&mut v, "/arcane/libfoo.so"), [7; 3000]);
    let mut v = remount(v);
    assert_eq!(read_all(&mut v, "/arcane/again").len(), 3001);
    assert_eq!(read_all(&mut v, "/arcane/other"), [9; 3000]);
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
    let mut lines = String::from("folder /arcane\nfolder /arcane/home\n");
    for i in 0..30 {
        lines += &format!("file {} 5 /arcane/home/file-number-{i:0>20}.txt\n", 81 + i);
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
    assert_eq!(read_all(&mut v, "/arcane/home/file-number-00000000000000000007.txt"), b"hi007");
    v.write("/arcane/home/new.txt", b"new").unwrap();
    v.rename("/arcane/home/file-number-00000000000000000003.txt", "/arcane/three").unwrap();
    // It stays version 1, with version 1 limits.
    assert_eq!(v.write("/arcane/a b", b""), Err(Error::BadName));
    assert_eq!(v.write(&format!("/arcane/{}", "n".repeat(41)), b""), Err(Error::BadName));
    assert_eq!(v.share("/arcane/x", "/arcane/three"), Err(Error::Protected));
    let mut v = remount(v);
    assert_eq!(v.version(), 1);
    assert!(v.disk.sector(0).starts_with(b"jfs 1\nsectors 4096\ntable 1 80\n"));
    assert_eq!(read_all(&mut v, "/arcane/three"), b"hi003");
    assert_eq!(read_all(&mut v, "/arcane/home/new.txt"), b"new");
    assert!(table_text(&v).starts_with("folder /arcane\nfolder /arcane/home\nfile 81 5 "));
    for i in 0..V1_MAX_ENTRIES {
        if v.write(&format!("/arcane/f{i}"), b"").is_err() {
            assert_eq!(v.usage().files + v.usage().folders, V1_MAX_ENTRIES as u32);
            return;
        }
    }
    panic!("no limit");
}

#[test]
fn version_1_shared_sectors_refused() {
    let d = v1_disk(4096, "folder /arcane\nfile 81 5 /arcane/a\nfile 81 5 /arcane/b\n");
    assert_eq!(Volume::mount(d, table()).err(), Some(Error::BadTable));
}

#[test]
fn links_are_kept() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.make_folder("/arcane/linux").unwrap();
    v.make_folder("/arcane/linux/drive_c").unwrap();
    v.make_link("/arcane/linux/c:", b"drive_c").unwrap();
    v.make_link("/arcane/linux/z:", b"/").unwrap();
    assert!(table_text(&v).contains("link "));
    let mut v = remount(v);
    assert_eq!(v.info("/arcane/linux/c:").unwrap(), Info { kind: Kind::Link, size: 7 });
    assert_eq!(read_all(&mut v, "/arcane/linux/c:"), b"drive_c");
    assert_eq!(read_all(&mut v, "/arcane/linux/z:"), b"/");
    assert_eq!(names(&v, "/arcane/linux")[0], ("c:".into(), Kind::Link));
    assert_eq!(v.make_link("/arcane/linux/c:", b"x"), Err(Error::Exists));
    assert_eq!(v.make_link("/arcane/linux/e:", b""), Err(Error::BadName));
    assert_eq!(v.make_link("/arcane/nowhere/e:", b"x"), Err(Error::NotFound));
    // Written over, a link becomes a file; deleted, its sectors are free.
    v.write("/arcane/linux/c:", b"data").unwrap();
    let mut v = remount(v);
    assert_eq!(v.info("/arcane/linux/c:").unwrap(), Info { kind: Kind::File, size: 4 });
    v.delete("/arcane/linux/z:").unwrap();
    assert_eq!(v.info("/arcane/linux/z:"), Err(Error::NotFound));
    assert_eq!(v.usage().files, 1);
}

/// A disk with one sector that cannot be read.
struct Flaky {
    inner: MemDisk,
    bad: u64,
}

impl Disk for Flaky {
    fn sectors(&self) -> u64 {
        self.inner.sectors()
    }
    fn read(&mut self, lba: u64, buf: &mut [u8; SECTOR]) -> Result<(), Error> {
        if lba == self.bad {
            return Err(Error::Io);
        }
        self.inner.read(lba, buf)
    }
    fn write(&mut self, lba: u64, buf: &[u8; SECTOR]) -> Result<(), Error> {
        self.inner.write(lba, buf)
    }
}

#[test]
fn scan_reads_every_file() {
    let mut v = fresh(DEFAULT_SECTORS);
    let data = v.data_start();
    v.make_folder("/arcane/home").unwrap();
    v.write("/arcane/home/a", &[1; 1000]).unwrap();
    v.write("/arcane/home/b", b"bee").unwrap();
    v.write("/arcane/empty", b"").unwrap();
    let mut bad = Vec::new();
    let scan = v.scan(|p| bad.push(String::from(p))).unwrap();
    assert_eq!(scan, Scan { files: 3, folders: 2, sectors: data + 3, unreadable: 0 });
    assert!(bad.is_empty());
    let mut v = Volume::mount(Flaky { inner: MemDisk { bytes: v.disk.bytes }, bad: u64::MAX }, table()).unwrap();
    // The second sector of /arcane/home/a cannot be read.
    v.disk().bad = data + 1;
    let mut bad = Vec::new();
    let scan = v.scan(|p| bad.push(String::from(p))).unwrap();
    assert_eq!(scan.unreadable, 1);
    assert_eq!(bad, ["/arcane/home/a"]);
    // A table sector that cannot be read is an error.
    v.disk().bad = data - 1;
    assert_eq!(v.scan(|_| {}), Err(Error::Io));
}

// ---- power cuts ----

/// A disk that keeps what is asked of it: sectors written (`Some`) and
/// flushes (`None`), in order; and counts the reads. It refuses once `left`
/// is 0.
struct Recorder {
    disk: MemDisk,
    log: Vec<Option<(u64, [u8; SECTOR])>>,
    reads: u32,
    left: usize,
}

impl Recorder {
    fn new(bytes: Vec<u8>) -> Recorder {
        Recorder { disk: MemDisk { bytes }, log: Vec::new(), reads: 0, left: usize::MAX }
    }

    fn flushes(&self) -> usize {
        self.log.iter().filter(|o| o.is_none()).count()
    }

    fn work(&mut self) -> Result<(), Error> {
        self.left = self.left.checked_sub(1).ok_or(Error::Io)?;
        Ok(())
    }
}

impl Disk for Recorder {
    fn sectors(&self) -> u64 {
        self.disk.sectors()
    }
    fn read(&mut self, lba: u64, buf: &mut [u8; SECTOR]) -> Result<(), Error> {
        self.reads += 1;
        self.disk.read(lba, buf)
    }
    fn write(&mut self, lba: u64, buf: &[u8; SECTOR]) -> Result<(), Error> {
        self.work()?;
        self.log.push(Some((lba, *buf)));
        self.disk.write(lba, buf)
    }
    fn flush(&mut self) -> Result<(), Error> {
        self.work()?;
        self.log.push(None);
        Ok(())
    }
}

/// Numbers that look random, the same at each run.
struct Rnd(u64);

impl Rnd {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) as usize % n
    }
}

/// Calls `f` with the disks a power cut during `log` can leave, `base`
/// being what it held before: all that was written before the last flush,
/// and some of what came after it, in any order (all the choices for a few
/// writes; for more, each prefix, all but one, only one, and some others).
fn power_cuts(base: &[u8], log: &[Option<(u64, [u8; SECTOR])>], rnd: &mut Rnd, f: &mut dyn FnMut(Vec<u8>)) {
    let mut durable = base.to_vec();
    for writes in log.split(|o| o.is_none()) {
        let n = writes.len();
        let mut cut = |keep: &dyn Fn(usize) -> bool| {
            let mut d = durable.clone();
            for (_, w) in writes.iter().enumerate().filter(|(i, _)| keep(*i)) {
                let (lba, s) = w.as_ref().unwrap();
                d[*lba as usize * SECTOR..][..SECTOR].copy_from_slice(s);
            }
            f(d);
        };
        if n <= 5 {
            for set in 0..1 << n {
                cut(&|i| set & (1 << i) != 0);
            }
        } else {
            for k in 0..=n {
                cut(&|i| i < k);
                cut(&|i| i != k);
                cut(&|i| i == k);
            }
            for _ in 0..20 {
                let set: Vec<bool> = (0..n).map(|_| rnd.below(2) == 0).collect();
                cut(&|i| set[i]);
            }
        }
        for w in writes {
            let (lba, s) = w.as_ref().unwrap();
            durable[*lba as usize * SECTOR..][..SECTOR].copy_from_slice(s);
        }
    }
}

type Model = std::collections::BTreeMap<String, Option<Vec<u8>>>;

/// Whatever is written when power is lost, the disk mounts, the things not
/// being changed are whole, and each one being changed is as it was or as
/// it was to be (or, for `put`, in between). Random changes, on a table so
/// full that lines often move.
#[test]
fn a_power_cut_at_any_time_loses_nothing_else() {
    let (repaired, renames, replaced) = cut_at_any_time(1, 600, 600);
    assert!(repaired > 50 && renames > 20 && replaced > 5, "{repaired} {renames} {replaced}");
    // With units of 8 sectors, as on a disk past 2 TiB.
    let (repaired, ..) = cut_at_any_time(8, 1200, 150);
    assert!(repaired > 20, "{repaired}");
}

fn cut_at_any_time(unit: u32, sectors: u32, steps: usize) -> (i32, i32, i32) {
    let mut rnd = Rnd(7);
    let (mut cuts, mut repaired, mut renames, mut replaced) = (0, 0, 0, 0);
    let t = table();
    let mut base = Volume::format_units(MemDisk::new(sectors), t, 7, unit).unwrap().disk.bytes;
    let live = table();
    let mut v = Volume::mount(Recorder::new(base.clone()), live).unwrap();
    let mut model = Model::from([("/arcane".into(), None)]);
    // What each path may hold (None: not there), since the last flush.
    let mut may: std::collections::BTreeMap<String, Vec<Option<Vec<u8>>>> = Default::default();
    let mut put: Vec<String> = Vec::new();
    let mut added = String::new();
    for step in 0..steps {
        let pick = |rnd: &mut Rnd, folders: bool| {
            let all: Vec<&String> = model.iter().filter(|(_, c)| c.is_none() == folders).map(|(p, _)| p).collect();
            (!all.is_empty()).then(|| all[rnd.below(all.len())].clone())
        };
        let folder = pick(&mut rnd, true).unwrap();
        let file = pick(&mut rnd, false).unwrap_or("/arcane/none".into());
        let other = pick(&mut rnd, false).unwrap_or("/arcane/none".into());
        let new = format!("{folder}/{}{}", ["a", "b c", "z"][rnd.below(3)], "n".repeat(rnd.below(50)));
        let data: Vec<u8> = (0..rnd.below(1800)).map(|i| (i * 7 + step) as u8).collect();
        let mut after = model.clone();
        // Pairs of names of which one is always there.
        let mut either = Vec::new();
        let r = match rnd.below(13) {
            0 | 1 => v.make_folder(&new).map(|_| drop(after.insert(new, None))),
            2..=4 => v.append(&file, &data).inspect(|_| added = file.clone()).map(|_| after.entry(file).or_insert(Some(vec![])).as_mut().unwrap().extend(&data)),
            5 => v.delete(&file).map(|_| drop(after.remove(&file))),
            6 if model.contains_key(&file) => {
                let old = after.get_mut(&file).unwrap().as_mut().unwrap();
                let k = data.len().min(old.len());
                put.push(file.clone());
                v.put(&file, 0, &data[..k]).map(|_| old[..k].copy_from_slice(&data[..k]))
            }
            7 | 8 if folder != "/arcane" => {
                // A folder, or the file last added to.
                let folder = if rnd.below(3) == 0 && model.contains_key(&added) { added.clone() } else { folder };
                let to = format!("{}/{}", parent(&folder), name(&new));
                v.rename(&folder, &to).map(|_| {
                    renames += 1;
                    for (p, c) in model.iter().filter(|(p, _)| **p == folder || under(p.as_bytes(), folder.as_bytes())) {
                        let q = format!("{to}{}", &p[folder.len()..]);
                        after.remove(p);
                        after.insert(q.clone(), c.clone());
                        either.push((p.clone(), q));
                    }
                })
            }
            9 if file != other => v.replace(&file, &other).map(|_| {
                replaced += 1;
                let c = after.remove(&file).unwrap();
                after.insert(other.clone(), c);
            }),
            12 => {
                let n = after.get(&file).and_then(|c| c.as_ref()).map_or(0, |c| rnd.below(c.len() + 1));
                v.shrink(&file, n as u32).map(|_| after.get_mut(&file).unwrap().as_mut().unwrap().truncate(n))
            }
            10 => v.share(&new, &file).map(|_| drop(after.insert(new, model[&file].clone()))),
            _ => v.write(&new, &data).map(|_| drop(after.insert(new, Some(data)))),
        };
        if let Err(e) = r {
            assert!(matches!(e, Error::TableFull | Error::Exists | Error::TooLong | Error::IntoItself | Error::IsAFolder | Error::NotFound | Error::DiskFull), "{e:?}");
            assert_eq!(after, model);
        }
        let there = |m: &Model, p: &String| m.get(p).map(|c| c.clone().unwrap_or_default());
        for p in model.keys().chain(after.keys()) {
            let versions = may.entry(p.clone()).or_insert_with(|| vec![there(&model, p)]);
            versions.push(there(&after, p));
        }
        power_cuts(&base, &v.disk.log, &mut rnd, &mut |disk| {
            cuts += 1;
            let mut w = Volume::mount(Recorder::new(disk.clone()), t).unwrap_or_else(|e| panic!("step {step}: {e:?}"));
            for (p, versions) in &may {
                let now = w.info(p).ok().map(|i| {
                    let mut b = vec![0; i.size as usize];
                    if i.kind != Kind::Folder {
                        assert_eq!(w.read(p, 0, &mut b), Ok(b.len()));
                    }
                    b
                });
                let ok = match (&now, put.contains(p)) {
                    (Some(b), true) => versions.iter().flatten().any(|c| c.len() == b.len()),
                    _ => versions.contains(&now),
                };
                assert!(ok, "step {step}: {p} holds {:?} bytes, not one of {} versions", now.map(|b| b.len()), versions.len());
            }
            for (p, q) in &either {
                assert!(w.info(p).is_ok() || w.info(q).is_ok(), "step {step}: neither {p} nor {q}");
            }
            // What `mount` put right is on the disk, and a power cut while
            // it was written changes nothing either.
            let log = std::mem::take(&mut w.disk.log);
            if !log.is_empty() {
                repaired += 1;
                let last = w.disk.disk.bytes;
                assert!(Volume::mount(Recorder::new(last), t).unwrap().disk.log.is_empty(), "step {step}: repaired twice");
                power_cuts(&disk, &log, &mut Rnd(1), &mut |d| assert!(Volume::mount(MemDisk { bytes: d }, t).is_ok(), "step {step}"));
            }
        });
        model = after;
        if !v.unsynced() {
            base = v.disk.disk.bytes.clone();
            v.disk.log.clear();
            may.clear();
            put.clear();
        }
    }
    std::eprintln!("{cuts} power cuts, {repaired} repaired, {renames} folders renamed, {replaced} files replaced");
    (repaired, renames, replaced)
}

#[test]
fn a_file_cut_shorter() {
    let mut v = Volume::format(MemDisk::new(400), table()).unwrap();
    let data: Vec<u8> = (0..5000).map(|i| i as u8).collect();
    let all = |v: &mut Volume<MemDisk>, p: &str| {
        let mut b = vec![0; v.info(p).unwrap().size as usize];
        v.read(p, 0, &mut b).unwrap();
        b
    };
    v.write("/arcane/a", &data).unwrap();
    v.write("/arcane/after", b"x").unwrap();
    v.share("/arcane/b", "/arcane/a").unwrap();
    // One that shares its sectors: the other keeps its own.
    v.shrink("/arcane/a", 700).unwrap();
    v.append("/arcane/a", b"end").unwrap();
    assert_eq!(all(&mut v, "/arcane/a"), [&data[..700], b"end"].concat());
    assert_eq!(all(&mut v, "/arcane/b"), data);
    v.shrink("/arcane/b", 9000).unwrap();
    assert_eq!(all(&mut v, "/arcane/b"), data, "longer: nothing to cut");
    let used = v.usage().used;
    v.shrink("/arcane/b", 1).unwrap();
    assert_eq!(v.usage().used, used - 9);
    v.shrink("/arcane/b", 0).unwrap();
    v.append("/arcane/b", b"new").unwrap();
    assert_eq!(all(&mut v, "/arcane/b"), b"new");
    assert_eq!(v.shrink("/arcane", 0), Err(Error::IsAFolder));
    assert_eq!(v.shrink("/arcane/none", 0), Err(Error::NotFound));
    let disk = v.disk.bytes.clone();
    let mut v = Volume::mount(MemDisk { bytes: disk }, table()).unwrap();
    assert_eq!((all(&mut v, "/arcane/a").len(), all(&mut v, "/arcane/b").len()), (703, 3));
}

/// Two lines that change places, each in the sector the other leaves.
#[test]
fn lines_that_change_places() {
    let mut v = Volume::mount(Recorder::new(Volume::format_with(MemDisk::new(100), table(), 2).unwrap().disk.bytes), table()).unwrap();
    // A path that makes the line of an empty file `n` bytes long.
    let path = |c: &str, n: usize| format!("/arcane/{}", c.repeat(n - 18));
    let (a, b) = (path("a", 99), path("b", 98));
    // The first sector is full; the second has room for a's line, longer.
    v.write(&a, &[1; 90]).unwrap();
    v.write(&path("c", 200), b"").unwrap();
    v.write(&path("d", 197), b"").unwrap();
    v.write(&b, &[2; 90]).unwrap();
    v.write(&path("e", 156), b"").unwrap();
    v.write(&path("f", 156), b"").unwrap();
    assert_eq!(v.t.used[..2], [512, 411]);
    let base = v.disk.disk.bytes.clone();
    v.disk.log.clear();
    v.append(&a, &[1; 20]).unwrap();
    v.append(&b, &[2; 20]).unwrap();
    v.sync().unwrap();
    assert_eq!(v.t.used[..2], [512, 413]);
    assert_eq!([&a, &b].map(|p| v.t.entries[v.t.find(p).unwrap()].slot), [1, 0]);
    power_cuts(&base, &v.disk.log, &mut Rnd(1), &mut |bytes| {
        let mut w = Volume::mount(MemDisk { bytes }, table()).unwrap();
        for (p, byte) in [(&a, 1), (&b, 2)] {
            let c = read_all(&mut w, p);
            assert!([90, 110].contains(&c.len()) && c.iter().all(|&x| x == byte));
        }
    });
}

/// What the versions of jfs before this one could leave: the first of the
/// three table sectors of a renamed folder written, and not the others.
#[test]
fn a_half_renamed_folder_still_mounts() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.make_folder("/arcane/photos").unwrap();
    v.make_folder("/arcane/photos/2026").unwrap();
    for i in 0..40 {
        v.write(&format!("/arcane/photos/2026/{i:0>20}"), &[i; 700]).unwrap();
    }
    let mut disk = v.disk.bytes.clone();
    v.rename("/arcane/photos", "/arcane/images").unwrap();
    disk[SECTOR..2 * SECTOR].copy_from_slice(v.disk.sector(1));
    let mut v = remount(Volume::mount(MemDisk { bytes: disk }, table()).unwrap());
    assert_eq!(names(&v, "/arcane"), [("images".into(), Kind::Folder), ("photos".into(), Kind::Folder)]);
    for i in 0..40 {
        let name = format!("2026/{i:0>20}");
        let at = ["/arcane/photos/", "/arcane/images/"].map(|f| format!("{f}{name}")).into_iter().find(|p| v.info(p).is_ok());
        assert_eq!(read_all(&mut v, &at.unwrap()), [i; 700]);
    }
}

/// With no room for the line of the folder to make again, it is there all
/// the same, and can be renamed or deleted.
#[test]
fn a_folder_made_again_on_a_full_table() {
    let mut v = Volume::format_with(MemDisk::new(4000), table(), 1).unwrap();
    v.make_folder("/arcane/d").unwrap();
    let mut n = 0;
    while v.write(&format!("/arcane/d/{n:0>44}"), b"").is_ok() {
        n += 1;
    }
    let fill = SECTOR - v.t.used[0] as usize - b"folder /arcane/\n".len();
    v.make_folder(&format!("/arcane/{}", "f".repeat(fill))).unwrap();
    // The folder's line has another name (as a rename cut short leaves it).
    let disk = patched(&v, b"folder /arcane/d\n", b"folder /arcane/e\n");
    let mut v = Volume::mount(disk, table()).unwrap();
    assert_eq!(v.info("/arcane/d").unwrap().kind, Kind::Folder);
    assert_eq!(v.rename("/arcane/d", "/arcane/longer"), Err(Error::TableFull));
    v.delete("/arcane/e").unwrap();
    v.rename("/arcane/d", "/arcane/g").unwrap();
    let v = remount(v);
    assert_eq!(v.usage().files, n);
    assert_eq!(v.info("/arcane/g").unwrap().kind, Kind::Folder);
}

#[test]
fn replace_a_file() {
    let mut v = fresh(DEFAULT_SECTORS);
    v.make_folder("/arcane/d").unwrap();
    v.write("/arcane/doc", &[1; 3000]).unwrap();
    v.write("/arcane/tmp", b"new").unwrap();
    v.append("/arcane/tmp", b"er").unwrap();
    v.replace("/arcane/tmp", "/arcane/doc").unwrap();
    assert_eq!(v.info("/arcane/tmp"), Err(Error::NotFound));
    assert_eq!(v.replace("/arcane/doc", "/arcane/doc"), Ok(()));
    assert_eq!(v.replace("/arcane/doc", "/arcane/none"), Err(Error::NotFound));
    v.make_folder("/arcane/d/in").unwrap();
    assert_eq!(v.replace("/arcane/d", "/arcane/d/in"), Err(Error::IntoItself));
    assert_eq!(v.replace("/arcane/doc", "/arcane/d"), Err(Error::NotEmpty));
    v.make_folder("/arcane/e").unwrap();
    v.replace("/arcane/d", "/arcane/e").unwrap();
    v.make_link("/arcane/l", b"doc").unwrap();
    v.write("/arcane/f", &[2; 2000]).unwrap();
    v.replace("/arcane/l", "/arcane/f").unwrap();
    let mut v = remount(v);
    assert_eq!(read_all(&mut v, "/arcane/doc"), b"newer");
    assert_eq!(v.info("/arcane/e/in").unwrap().kind, Kind::Folder);
    assert_eq!(v.info("/arcane/f").unwrap(), Info { kind: Kind::Link, size: 3 });
    assert_eq!(v.usage().used, v.data_start() + 2);
}

/// Adding to a file where it is does not flush the disk; `sync` does, once.
/// Every other change does at once, the data before the table.
#[test]
fn appends_wait_for_sync() {
    let bytes = fresh(DEFAULT_SECTORS).disk.bytes;
    let mut v = Volume::mount(Recorder::new(bytes), table()).unwrap();
    v.write("/arcane/log", &[0; 100]).unwrap();
    v.disk.log.clear();
    for _ in 0..256 {
        v.append("/arcane/log", &[1; 4096]).unwrap();
    }
    assert_eq!(v.disk.flushes(), 0);
    assert!(v.unsynced());
    v.sync().unwrap();
    assert!(!v.unsynced());
    let n = v.disk.log.len();
    assert!(matches!(v.disk.log[n - 3..], [None, Some((1, _)), None]), "the data, then the table");
    v.sync().unwrap();
    assert_eq!(v.disk.log.len(), n, "nothing more to do");
    // A write inside the file waits too, and changes no table.
    v.put("/arcane/log", 5000, &[2; 5000]).unwrap();
    assert!(v.unsynced() && v.disk.log[n..].iter().all(|o| o.is_some()));
    v.disk.log.clear();
    v.sync().unwrap();
    assert!(matches!(v.disk.log[..], [None]));
    // A file that has to move leaves sectors that may be written over: the
    // table goes to the disk at once.
    v.write("/arcane/next", b"next").unwrap();
    v.disk.log.clear();
    v.append("/arcane/log", &[3; 4096]).unwrap();
    assert!(!v.unsynced());
    assert_eq!(v.disk.flushes(), 2);
    v.disk.log.clear();
    v.delete("/arcane/next").unwrap();
    assert!(matches!(v.disk.log[..], [Some((1, _)), None]));
}

/// A disk that refuses for a while in the middle of a change: `sync` does
/// what is left, and until then no sector the table on the disk still names
/// is written over, whenever power is lost.
#[test]
fn a_save_the_disk_refused_is_not_forgotten() {
    type Change = fn(&mut Volume<Recorder>) -> Result<(), Error>;
    let saves: [Change; 3] = [
        |v| v.write("/arcane/doc", &[2; 2000]),
        |v| v.append("/arcane/doc", &[1; 2000]),
        |v| v.write("/arcane/new", b"").and(v.replace("/arcane/new", "/arcane/doc")),
    ];
    // What takes the sectors `doc` had: a new file, or `log`, growing.
    let next: [Change; 2] = [|v| v.write("/arcane/other", &[8; 900]), |v| v.append("/arcane/log", &[8; 900])];
    let mut v = Volume::mount(Recorder::new(fresh(1000).disk.bytes), table()).unwrap();
    v.write("/arcane/log", &[8; 100]).unwrap();
    v.write("/arcane/doc", &[1; 1000]).unwrap();
    v.write("/arcane/end", b"end").unwrap();
    let base = v.disk.disk.bytes;
    let (t, scratch) = (table(), table());
    let mut failed = 0;
    for save in saves {
        for change in next {
            for left in 0..12 {
                let mut v = Volume::mount(Recorder::new(base.clone()), &mut *t).unwrap();
                v.disk.left = left;
                if save(&mut v).is_ok() {
                    continue;
                }
                failed += 1;
                let size = v.info("/arcane/doc").unwrap().size;
                assert!(size == 1000 || v.unsynced(), "forgotten");
                assert!(size == 1000 || v.sync().is_err());
                v.disk.left = usize::MAX;
                change(&mut v).unwrap();
                power_cuts(&base, &v.disk.log, &mut Rnd(1), &mut |bytes| {
                    let mut w = Volume::mount(MemDisk { bytes }, &mut *scratch).unwrap();
                    let doc = read_all(&mut w, "/arcane/doc");
                    assert!([0, 1000, 2000, 3000].contains(&doc.len()) && !doc.contains(&8), "after {left} writes");
                });
                v.sync().unwrap();
                assert_eq!(Volume::mount(MemDisk { bytes: v.disk.disk.bytes }, &mut *scratch).unwrap().info("/arcane/doc").unwrap().size, size);
            }
        }
    }
    assert!(failed > 20, "{failed}");
}

/// Two big files that grow in turn: one that must move goes where it can
/// grow, not right after the other.
#[test]
fn big_files_that_grow_are_seldom_copied() {
    let bytes = fresh(200_000).disk.bytes;
    let mut v = Volume::mount(Recorder::new(bytes), table()).unwrap();
    v.disk.reads = 0;
    for _ in 0..10 << 8 {
        v.append("/arcane/a", &[1; 4096]).unwrap();
        v.append("/arcane/b", &[2; 4096]).unwrap();
        v.disk.log.clear();
    }
    std::eprintln!("two files of 10 MiB: {} sectors copied", v.disk.reads);
    // Always in the first free run: 61,152.
    assert!(v.disk.reads < 30_000, "{} sectors copied", v.disk.reads);
}

/// A disk that says how many sectors each call moved.
struct Runs {
    disk: MemDisk,
    calls: Vec<usize>,
}

impl Disk for Runs {
    fn sectors(&self) -> u64 {
        self.disk.sectors()
    }
    fn read(&mut self, lba: u64, buf: &mut [u8; SECTOR]) -> Result<(), Error> {
        self.calls.push(1);
        self.disk.read(lba, buf)
    }
    fn write(&mut self, lba: u64, buf: &[u8; SECTOR]) -> Result<(), Error> {
        self.calls.push(1);
        self.disk.write(lba, buf)
    }
    fn read_many(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), Error> {
        assert!(!buf.is_empty() && buf.len().is_multiple_of(SECTOR));
        self.calls.push(buf.len() / SECTOR);
        self.disk.read_many(lba, buf)
    }
    fn write_many(&mut self, lba: u64, buf: &[u8]) -> Result<(), Error> {
        assert!(!buf.is_empty() && buf.len().is_multiple_of(SECTOR));
        self.calls.push(buf.len() / SECTOR);
        self.disk.write_many(lba, buf)
    }
}

#[test]
fn whole_sectors_go_together() {
    let disk = MemDisk { bytes: fresh(DEFAULT_SECTORS).disk.bytes };
    let mut v = Volume::mount(Runs { disk, calls: Vec::new() }, table()).unwrap();
    assert_eq!(v.disk.calls, [1, 128, 128], "the superblock, and a table of 256 sectors");
    let data: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
    v.disk.calls.clear();
    v.write("/arcane/a", &data).unwrap();
    assert_eq!(v.disk.calls, [9, 1, 1], "9 whole sectors, the rest, the table");
    v.disk.calls.clear();
    let mut buf = [0; 3000];
    assert_eq!(v.read("/arcane/a", 100, &mut buf), Ok(3000));
    assert_eq!(buf, data[100..3100]);
    assert_eq!(v.disk.calls, [1, 5, 1]);
    // It moves: 10 sectors read and written, up to 128 at a time.
    v.write("/arcane/b", b"b").unwrap();
    v.disk.calls.clear();
    v.append("/arcane/a", &data).unwrap();
    assert_eq!(v.disk.calls[..2], [10, 10]);
    let mut all = vec![0; 10_000];
    assert_eq!(v.read("/arcane/a", 0, &mut all), Ok(10_000));
    assert_eq!(all, [&data[..], &data[..]].concat());
}

/// What `Table` keeps so as not to look at every entry each time.
fn the_table_agrees<D: Disk>(v: &Volume<D>) {
    let t = &*v.t;
    let mut lines = 0;
    for s in 0..v.table as usize {
        let (mut at, mut used) = (t.first[s] as usize, 0);
        while at != 0 {
            assert_eq!(t.entries[at - 1].slot as usize, s);
            used += t.entries[at - 1].line();
            lines += 1;
            at = t.entries[at - 1].next as usize;
        }
        assert_eq!(t.used[s] as usize, used);
    }
    assert_eq!(lines, t.count);
    for n in [1, 2, 3, 7, 31, 32, 33, 40, 64, 100, 129] {
        let mut runs = Vec::new();
        let mut at = v.first();
        for k in 0..t.extents {
            let e = &t.entries[t.by_start[k] as usize];
            if e.start >= at + n {
                runs.push(at);
            }
            at = at.max(t.end_of(k));
        }
        let first = runs.first().copied().or((at + n <= v.units).then_some(at));
        for j in (0..FITS).filter(|&j| run_len(j) == n) {
            assert!(first.is_none_or(|f| f >= t.free_from[j]), "a run of {n} at {first:?}, before {}", t.free_from[j]);
        }
    }
}

/// New files still go to the first run they fit in.
#[test]
fn files_go_to_the_first_room() {
    let mut rnd = Rnd(3);
    let mut v = Volume::format_with(MemDisk::new(3000), table(), 40).unwrap();
    let mut n = 0;
    for step in 0..4000 {
        let size = [200, 900, 3000, 16_000, 40_000][rnd.below(5)];
        let p = format!("/arcane/{}", rnd.below(80));
        let r = match rnd.below(5) {
            0 | 1 => v.delete(&p),
            2 => v.append(&p, &vec![1; size]),
            3 => v.rename(&p, &format!("/arcane/{}", rnd.below(80))),
            _ => {
                let want = {
                    let (mut at, secs) = (v.first(), units_for(size as u32, 1));
                    for k in 0..v.t.extents {
                        if v.t.entries[v.t.by_start[k] as usize].start >= at + secs {
                            break;
                        }
                        at = at.max(v.t.end_of(k));
                    }
                    at
                };
                let r = v.write(&p, &vec![2; size]);
                if r.is_ok() {
                    assert_eq!(v.t.entries[v.t.find(&p).unwrap()].start, want, "step {step}");
                    n += 1;
                }
                r
            }
        };
        if let Err(e) = r {
            assert!(matches!(e, Error::NotFound | Error::Exists | Error::DiskFull), "{e:?}");
        }
        the_table_agrees(&v);
    }
    assert!(n > 500);
    the_table_agrees(&remount(v));
}

/// The table grows into the files after it: at any power cut they are all
/// there, with the old table or the new one.
#[test]
fn a_table_grows() {
    let mut v = Volume::format_with(MemDisk::new(4000), table(), 9).unwrap();
    let content = |i: usize| vec![i as u8; 1 + i * 37 % 2000];
    v.make_folder("/arcane/f").unwrap();
    for i in 0..60 {
        v.write(&format!("/arcane/f/{i:0>40}"), &content(i)).unwrap();
    }
    v.share("/arcane/f/same", &format!("/arcane/f/{:0>40}", 7)).unwrap();
    v.make_link("/arcane/f/link", b"same").unwrap();
    let base = v.disk.bytes;
    let whole = |v: &mut Volume<MemDisk>| {
        for i in 0..60 {
            assert_eq!(read_all(v, &format!("/arcane/f/{i:0>40}")), content(i));
        }
        assert_eq!(read_all(v, "/arcane/f/same"), content(7));
        assert_eq!(read_all(v, "/arcane/f/link"), b"same");
    };
    let mut v = Volume::mount(Recorder::new(base.clone()), table()).unwrap();
    v.grow(150).unwrap();
    the_table_agrees(&v);
    let (mut old, mut new) = (0, 0);
    let t = table();
    power_cuts(&base, &v.disk.log, &mut Rnd(1), &mut |bytes| {
        let mut w = Volume::mount(MemDisk { bytes }, &mut *t).unwrap();
        whole(&mut w);
        if w.table == 9 { old += 1 } else { new += 1 }
        assert!([9, 150].contains(&w.table));
    });
    assert!(old > 50 && new > 0, "{old} {new}");
    let mut v = remount(Volume::mount(MemDisk { bytes: v.disk.disk.bytes }, table()).unwrap());
    assert_eq!((v.table, v.max_entries()), (150, 150 * SECTOR / 15));
    whole(&mut v);
    for i in 0..600 {
        v.write(&format!("/arcane/f/more-{i:0>60}"), b"x").unwrap();
    }
    whole(&mut remount(v));
    // No room to move them, or for the table: it stays as it is.
    let mut v = Volume::format_with(MemDisk::new(200), table(), 9).unwrap();
    v.write("/arcane/a", &[1; 60_000]).unwrap();
    assert_eq!(v.grow(300), Err(Error::DiskFull));
    assert_eq!(v.grow(100), Err(Error::DiskFull));
    let mut v = remount(v);
    assert_eq!((v.table, read_all(&mut v, "/arcane/a").len()), (9, 60_000));
}

/// A disk that fails while the table grows keeps all its files.
#[test]
fn a_table_grows_on_a_bad_disk() {
    let mut v = Volume::format_with(MemDisk::new(2000), table(), 5).unwrap();
    for i in 0..20u8 {
        v.write(&format!("/arcane/{i}"), &[i; 1500]).unwrap();
    }
    let base = v.disk.bytes;
    let (t, u) = (table(), table());
    let mut grown = false;
    for writes in 0..400 {
        let mut v = Volume::mount(Fails { disk: MemDisk { bytes: base.clone() }, left: writes }, &mut *t).unwrap();
        grown = v.grow(60).is_ok();
        v.disk.left = usize::MAX;
        // What comes next harms nothing, whether it works or not.
        let more = (0..100).filter(|i| v.write(&format!("/arcane/new-{i}"), &[9; 1000]).is_ok()).count();
        let mut w = Volume::mount(MemDisk { bytes: std::mem::take(&mut v.disk.disk.bytes) }, &mut *u).unwrap();
        for i in 0..20u8 {
            assert_eq!(read_all(&mut w, &format!("/arcane/{i}")), [i; 1500], "after {writes} writes");
        }
        assert_eq!(w.usage().files as usize, 20 + more);
        if grown {
            break;
        }
    }
    assert!(grown);
}

/// Takes `left` writes, then none.
struct Fails {
    disk: MemDisk,
    left: usize,
}

impl Disk for Fails {
    fn sectors(&self) -> u64 {
        self.disk.sectors()
    }

    fn read(&mut self, lba: u64, buf: &mut [u8; SECTOR]) -> Result<(), Error> {
        self.disk.read(lba, buf)
    }

    fn write(&mut self, lba: u64, buf: &[u8; SECTOR]) -> Result<(), Error> {
        self.left = self.left.checked_sub(1).ok_or(Error::Io)?;
        self.disk.write(lba, buf)
    }
}

/// Paths are packed when their room is used up, also in a rename.
#[test]
fn paths_are_packed() {
    let mut v = Volume::format_with(MemDisk::new(4000), Table::leaked(80), 80).unwrap();
    v.make_folder("/arcane/a").unwrap();
    for i in 0..60 {
        v.write(&format!("/arcane/a/{i:0>150}"), &[i]).unwrap();
    }
    let (mut from, mut packed) = (String::from("/arcane/a"), 0);
    for i in 0..100 {
        let to = format!("/arcane/{}", "b".repeat(1 + i % 50));
        let end = v.t.paths_end;
        if from != to {
            v.rename(&from, &to).unwrap();
        }
        packed += (v.t.paths_end < end) as usize;
        from = to;
    }
    assert!(packed > 0);
    let mut v = remount(v);
    for i in 0..60 {
        assert_eq!(read_all(&mut v, &format!("{from}/{i:0>150}")), [i]);
    }
}

/// As many files as a arcane with several Flatpak runtimes. Slow without
/// `--release`: `cargo test --release --features std -- --ignored --nocapture`.
#[test]
#[ignore]
fn a_quarter_of_a_million_files() {
    use std::time::Instant;
    let sectors = 1 << 23;
    let table = default_table(sectors);
    std::eprintln!("table of {table} sectors, {} MiB of memory", Table::bytes(table) >> 20);
    let mut v = Volume::format(MemDisk::new(sectors as u32), Table::leaked(table)).unwrap();
    let path = |i: usize| format!("/arcane/linux/flat/runtime/org.gnome.Platform/files/share/{:0>3}/{i:0>30}.svg", i / 1000);
    let at = Instant::now();
    for f in ["", "/linux", "/linux/flat", "/linux/flat/runtime", "/linux/flat/runtime/org.gnome.Platform", "/linux/flat/runtime/org.gnome.Platform/files", "/linux/flat/runtime/org.gnome.Platform/files/share"].iter().skip(1) {
        v.make_folder(&format!("/arcane{f}")).unwrap();
    }
    for i in 0..250_000 {
        if i % 1000 == 0 {
            v.make_folder(parent(&path(i))).unwrap();
        }
        v.write(&path(i), &[1; 100]).unwrap();
        if i % 50_000 == 49_999 {
            std::eprintln!("{} files: {:?}", i + 1, at.elapsed());
        }
    }
    let at = Instant::now();
    let mut v = Volume::mount(MemDisk { bytes: std::mem::take(&mut v.disk.bytes) }, Table::leaked(table)).unwrap();
    std::eprintln!("mounted in {:?}", at.elapsed());
    let time = |what: &str, n: u32, f: &mut dyn FnMut(usize)| {
        let at = Instant::now();
        (0..n as usize).for_each(&mut *f);
        std::eprintln!("{what}: {:?} each", at.elapsed() / n);
    };
    time("look up", 100_000, &mut |i| assert!(v.info(&path(i * 77 % 250_000)).is_ok()));
    time("write", 1000, &mut |i| v.write(&path(i * 77), &[2; 700]).unwrap());
    time("delete", 1000, &mut |i| v.delete(&path(i * 77)).unwrap());
    time("rename a file", 1000, &mut |i| v.rename(&path(i * 77 + 1), &path(i * 77)).unwrap());
    time("rename 1000 files", 10, &mut |i| v.rename(parent(&path(i * 1000)), &format!("/arcane/linux/{i}")).unwrap());
    time("rename all", 1, &mut |_| v.rename("/arcane/linux", "/arcane/a-longer-name").unwrap());
    assert_eq!(v.usage().files, 249_000);
}

/// Disks of the version before, with as many of the shortest lines as fit.
#[test]
fn a_small_table_full_of_short_names_mounts() {
    let mut bytes = Volume::format_with(MemDisk::new(2000), table(), 256).unwrap().disk.bytes;
    let letters: Vec<char> = (33u8..127).map(char::from).filter(|&c| c != '/' && c != '.').collect();
    let mut lines = vec![String::from("folder /arcane\n")];
    for i in 0..7167 {
        lines.push(format!("folder /arcane/{}{}\n", letters[i / letters.len()], letters[i % letters.len()]));
    }
    let (mut s, mut at) = (1, 0);
    for l in &lines {
        if at + l.len() > SECTOR {
            (s, at) = (s + 1, 0);
        }
        bytes[s * SECTOR + at..][..l.len()].copy_from_slice(l.as_bytes());
        at += l.len();
    }
    let v = Volume::mount(MemDisk { bytes }, Table::leaked(256)).unwrap();
    assert_eq!(v.usage().folders, 7168);
    assert_eq!(max_entries(256), 8192);
}

/// A rename of many folders on a table nearly full, cut anywhere: the disk
/// still mounts. One that would not is refused, and changes nothing.
#[test]
fn a_big_rename_cut_anywhere_still_mounts() {
    let (mut done, mut refused) = (0, 0);
    for (table, folders, to) in [(300, 250, "/arcane/top-longer"), (4096, 3000, "/arcane/top-longer"), (4096, 4500, "/arcane/pot"), (4096, 6000, "/arcane/pot")] {
        let mut v = Volume::format_with(MemDisk::new(6000), Table::leaked(table), table).unwrap();
        let mut top = String::from("/arcane/top");
        v.make_folder(&top).unwrap();
        for n in 0..5 {
            top = format!("{top}/{}", format!("{n}").repeat(20));
            v.make_folder(&top).unwrap();
        }
        for i in 0..folders {
            v.make_folder(&format!("{top}/{i:0>40}")).unwrap();
            v.write(&format!("{top}/{i:0>40}/f"), b"").unwrap();
        }
        let base = v.disk.bytes;
        let mut v = Volume::mount(Recorder::new(base.clone()), Table::leaked(table)).unwrap();
        match v.rename("/arcane/top", to) {
            Ok(()) => done += 1,
            Err(e) => {
                assert_eq!(e, Error::TableFull);
                refused += 1;
                the_table_agrees(&v);
                assert!(v.disk.log.is_empty());
                continue;
            }
        }
        the_table_agrees(&v);
        let log: Vec<_> = v.disk.log.iter().flatten().collect();
        let t = Table::leaked(table);
        for k in (0..=log.len()).step_by(1 + log.len() / 20) {
            let mut bytes = base.clone();
            for (lba, s) in &log[..k] {
                bytes[*lba as usize * SECTOR..][..SECTOR].copy_from_slice(s);
            }
            let w = Volume::mount(MemDisk { bytes }, &mut *t).unwrap();
            // Some may be there under both names.
            assert!(w.usage().files >= folders as u32, "{folders} folders, {k} writes");
        }
    }
    std::eprintln!("{done} renamed, {refused} refused");
    assert_eq!((done, refused), (3, 1));
}

/// More files than a power cut may leave twice move out of a table's way.
#[test]
fn a_table_grows_past_thousands_of_files() {
    let mut v = Volume::format_with(MemDisk::new(130_000), Table::leaked(2000), 2000).unwrap();
    let files = v.max_entries() - 1;
    for i in 1..files {
        v.write(&format!("/arcane/{i:0>31}"), b"x").unwrap();
    }
    // They go after sector 100,000: with the longer number, a line of each
    // full table sector must leave it.
    v.reserve("/arcane/big", 42 << 20).unwrap();
    let base = v.disk.bytes;
    let mut v = Volume::mount(Recorder::new(base.clone()), Table::leaked(17_000)).unwrap();
    v.grow(17_000).unwrap();
    let writes: Vec<_> = v.disk.log.iter().flatten().filter(|(lba, _)| *lba <= 2000).collect();
    let t = Table::leaked(17_000);
    let mut bytes = base;
    for (lba, s) in v.disk.log.iter().flatten().filter(|(lba, _)| *lba > 17_000) {
        bytes[*lba as usize * SECTOR..][..SECTOR].copy_from_slice(s);
    }
    for (k, (lba, s)) in writes.iter().enumerate() {
        bytes[*lba as usize * SECTOR..][..SECTOR].copy_from_slice(s);
        if k % 50 == 0 {
            assert_eq!(Volume::mount(MemDisk { bytes: bytes.clone() }, &mut *t).unwrap().usage().files as usize, files);
        }
    }
    assert!(writes.len() > 100);
}

/// After a `grow` whose last write may or may not have arrived, no big file
/// goes where the table may be.
#[test]
fn a_big_file_stays_out_of_a_table_that_may_have_grown() {
    let mut v = Volume::format_with(MemDisk::new(30_000), table(), 100).unwrap();
    v.write("/arcane/big", &vec![1; 1200 * 1024]).unwrap();
    v.write("/arcane/next", b"next").unwrap();
    v.units = 0;
    assert_eq!(v.append("/arcane/big", &[2; 5000]), Err(Error::DiskFull));
}

#[test]
fn sectors_no_file_has_any_more_are_discarded_and_no_others() {
    let mut v = fresh(4096);
    let data = |b: u8, n: usize| vec![b; n * SECTOR];
    for (name, b) in [("a", 1), ("b", 2), ("c", 3)] {
        v.write(&format!("/arcane/{name}"), &data(b, 8)).unwrap();
    }
    v.share("/arcane/also", "/arcane/b").unwrap();
    let at = v.data_start() as usize * SECTOR;
    let held = |v: &Volume<MemDisk>| [0, 8, 16].map(|k| v.disk.bytes[at + k * SECTOR]);
    assert_eq!(held(&v), [1, 2, 3]);
    v.delete("/arcane/b").unwrap();
    assert_eq!(held(&v), [1, 2, 3], "another name has it");
    v.delete("/arcane/a").unwrap();
    v.delete("/arcane/also").unwrap();
    assert_eq!(held(&v), [0, 0, 3]);
    // Replaced: the old sectors go, the new ones stay.
    v.write("/arcane/c", &data(4, 9)).unwrap();
    assert_eq!(v.disk.bytes[at + 16 * SECTOR..at + 24 * SECTOR].iter().filter(|&&b| b == 3).count(), 0);
    assert_eq!(read_all(&mut v, "/arcane/c"), data(4, 9));
}

#[test]
fn a_file_that_grows_where_it_is_leaves_nothing() {
    let mut v = fresh(20000);
    v.write("/arcane/log", b"x").unwrap();
    v.write("/arcane/big", &vec![1; BIG as usize * SECTOR]).unwrap();
    v.write("/arcane/next", b"x").unwrap();
    // It moves to the middle of the free room, far from the log.
    v.append("/arcane/big", b"x").unwrap();
    v.sync().unwrap();
    let (at, free) = (v.data_start() as usize * SECTOR, 0xEE);
    v.disk.bytes[at..].iter_mut().filter(|b| **b == 0).for_each(|b| *b = free);
    let marked = |v: &Volume<MemDisk>| v.disk.bytes.chunks(SECTOR).filter(|s| s.iter().all(|&b| b == free)).count();
    let before = marked(&v);
    for _ in 0..3 {
        v.append("/arcane/log", b"x").unwrap();
        v.append("/arcane/big", b"x").unwrap();
        v.sync().unwrap();
    }
    assert_eq!(marked(&v), before);
    // Nor does it take the place of what is freed next.
    v.append("/arcane/log", b"x").unwrap();
    v.delete("/arcane/big").unwrap();
    assert_eq!(marked(&v), before);
    assert!(!v.disk.bytes[at..].chunks(SECTOR).any(|s| s.iter().all(|&b| b == 1)), "the file's sectors are free");
}

#[test]
fn a_save_tells_the_disk_of_no_more_than_so_much() {
    let mut v = fresh(8192);
    let n = DISCARDS + 50;
    for i in 0..2 * n {
        v.write(&format!("/arcane/{i}"), &[7; SECTOR]).unwrap();
    }
    // Every second file goes, all in one save: as many runs as files.
    for i in (0..2 * n).step_by(2) {
        let path = format!("/arcane/{i}");
        let (k, pos) = (v.lookup(&path).unwrap(), v.t.rank(path.as_bytes()).unwrap());
        v.remove(k, pos);
    }
    v.save().unwrap();
    let at = v.data_start() as usize * SECTOR;
    let told = (0..2 * n).filter(|i| v.disk.bytes[at + i * SECTOR] == 0).count();
    assert_eq!(told, DISCARDS);
}

/// A disk of zeros that counts the sectors it is told are free.
struct Sparse(u64, u64);

impl Disk for Sparse {
    fn sectors(&self) -> u64 {
        self.0
    }
    fn read(&mut self, _: u64, buf: &mut [u8; SECTOR]) -> Result<(), Error> {
        buf.fill(0);
        Ok(())
    }
    fn write(&mut self, _: u64, _: &[u8; SECTOR]) -> Result<(), Error> {
        Ok(())
    }
    fn discard(&mut self, _: u64, n: u32) {
        self.1 += n as u64;
    }
}

#[test]
fn a_save_frees_no_more_than_so_many_sectors() {
    let mut v = Volume::format_with(Sparse(u32::MAX as u64, 0), Table::leaked(16), 16).unwrap();
    v.t.leave(1000, u32::MAX - 5);
    v.save().unwrap();
    assert_eq!(v.disk.1, DISCARD_MOST as u64);
    v.save().unwrap();
    assert_eq!(v.disk.1, DISCARD_MOST as u64, "once");
}

/// A disk of any size: only the sectors written take memory.
struct Big {
    sectors: u64,
    kept: std::collections::HashMap<u64, [u8; SECTOR]>,
    told: Vec<(u64, u32)>,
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
        Ok(())
    }
    fn discard(&mut self, lba: u64, n: u32) {
        self.told.push((lba, n));
    }
}

#[test]
fn a_disk_past_2_tib() {
    const TIB: u64 = 1 << 31;
    let sectors = 5 * TIB + 3;
    let disk = Big { sectors, kept: Default::default(), told: vec![] };
    let mut v = Volume::format_with(disk, table(), 100).unwrap();
    assert!(v.disk.kept[&0].starts_with(b"jfs 3\nunits 1342177280\ntable 1 100\nunit 8\n"));
    assert_eq!((v.data_start(), v.usage().sectors, v.usage().used), (104, 5 * TIB, 104));
    // Most of it full: what is new goes past 2 TiB, and comes back.
    for i in 0..600 {
        v.reserve(&format!("/arcane/{i}"), u32::MAX).unwrap();
    }
    v.write("/arcane/far", &[7; 5000]).unwrap();
    v.append("/arcane/far", &[8; 5000]).unwrap();
    v.put("/arcane/far", 4999, &[9; 2]).unwrap();
    let start = v.sector(v.t.entries[v.lookup("/arcane/far").unwrap()].start);
    assert_eq!(start, 104 + 600 * (1 << 23));
    assert_eq!(v.disk.kept[&(start + 1)], [7; SECTOR]);
    v.sync().unwrap();
    let Volume { disk, .. } = v;
    let mut v = Volume::mount(disk, table()).unwrap();
    let mut b = [0; 10_000];
    assert_eq!(v.read("/arcane/far", 0, &mut b), Ok(10_000));
    assert!(b[..4999] == [7; 4999] && b[4999..5001] == [9; 2] && b[5001..] == [8; 4999]);
    assert_eq!(v.usage().used, 104 + 600 * (1 << 23) + 24);
    v.disk.told.clear();
    v.delete("/arcane/far").unwrap();
    assert_eq!(v.disk.told, [(start, 24)]);
    // To the last unit, and no further.
    let mut n = 600;
    while v.reserve(&format!("/arcane/{n}"), u32::MAX).is_ok() {
        n += 1;
    }
    assert_eq!(n as u64, (5 * TIB - 104) >> 23);
    let left = ((5 * TIB - 104) % (1 << 23)) as u32;
    assert_eq!(v.reserve("/arcane/last", (left + 1) * SECTOR as u32), Err(Error::DiskFull));
    v.reserve("/arcane/last", left * SECTOR as u32).unwrap();
    assert_eq!(v.usage().used, 5 * TIB);
    // A larger table: what is in its way goes elsewhere.
    v.delete("/arcane/last").unwrap();
    v.delete("/arcane/0").unwrap();
    v.write("/arcane/first", &[1; 9000]).unwrap();
    v.grow(300).unwrap();
    assert_eq!((v.data_start(), v.read("/arcane/first", 0, &mut b), b[8999]), (304, Ok(9000), 1));
}

#[test]
fn units_are_checked() {
    assert_eq!([1, u32::MAX as u64, 1 << 32, 1 << 35, 1 << 36, u64::MAX].map(unit_for), [1, 1, 8, 16, 32, MAX_UNIT]);
    let mut disk = Volume::format_units(MemDisk::new(400), table(), 7, 8).unwrap().disk;
    assert!(Volume::mount(MemDisk { bytes: disk.bytes.clone() }, table()).is_ok());
    for bad in ["unit 7\n", "unit 4\n", "unit 0\n", "unit 9\n", "unit x\n", "Unit 8\n"] {
        let at = disk.bytes.windows(5).rposition(|w| w.eq_ignore_ascii_case(b"unit ")).unwrap();
        disk.bytes[at..at + bad.len()].copy_from_slice(bad.as_bytes());
        assert_eq!(Volume::mount(MemDisk { bytes: disk.bytes.clone() }, table()).err(), Some(Error::NotJfs), "{bad}");
    }
}
