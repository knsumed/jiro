//! NTFS, on images made by the real mkntfs and ntfs-3g
//! (tools/make-ntfs-fixtures.sh), whole and damaged.

use super::*;
use std::collections::BTreeSet;

/// A disk in memory; `reads` counts what is asked of it.
#[derive(Clone)]
struct Disk {
    data: Vec<u8>,
    reads: u32,
}

impl Sectors for Disk {
    fn read(&mut self, lba: u32, buf: &mut [u8]) -> Result<(), ()> {
        assert!(!buf.is_empty() && buf.len() % SECTOR == 0);
        self.reads += 1;
        let at = lba as usize * SECTOR;
        buf.copy_from_slice(self.data.get(at..at + buf.len()).ok_or(())?);
        Ok(())
    }

    fn write(&mut self, _: u32, _: &[u8]) -> Result<(), ()> {
        panic!("written");
    }

    fn count(&self) -> u32 {
        (self.data.len() / SECTOR) as u32
    }
}

impl Sectors for &mut Disk {
    fn read(&mut self, lba: u32, buf: &mut [u8]) -> Result<(), ()> {
        Disk::read(self, lba, buf)
    }

    fn write(&mut self, lba: u32, buf: &[u8]) -> Result<(), ()> {
        Disk::write(self, lba, buf)
    }

    fn count(&self) -> u32 {
        Disk::count(self)
    }
}

const ALL: [(&str, usize); 2] = [("ntfs", 4096), ("ntfs-gpt", 512)];

/// The volume of a fixture (tools/sparse.py), out of its partition.
fn image(name: &str) -> Disk {
    let (raw, start) = match name {
        "ntfs" => (&include_bytes!("fixtures/ntfs.sparse")[..], 0),
        _ => (&include_bytes!("fixtures/ntfs-gpt.sparse")[..], 2048),
    };
    let count = u32_at(raw, 0) as usize;
    let mut data = vec![0; (count - start) * SECTOR];
    for rec in raw[4..].chunks_exact(4 + SECTOR) {
        if let Some(at) = (u32_at(rec, 0) as usize).checked_sub(start) {
            data[at * SECTOR..(at + 1) * SECTOR].copy_from_slice(&rec[4..]);
        }
    }
    Disk { data, reads: 0 }
}

fn memory() -> Box<Memory> {
    // SAFETY: made of numbers only, for which zeros are a value, as jinxed
    // makes it too.
    unsafe { Box::from_raw(std::alloc::alloc_zeroed(std::alloc::Layout::new::<Memory>()).cast()) }
}

fn mount(d: Disk) -> Ntfs<'static, Disk> {
    Ntfs::mount(d, Box::leak(memory())).unwrap()
}

type Volume<'a> = Ntfs<'a, Disk>;

fn names(v: &mut Volume, path: &str) -> Vec<String> {
    let mut all = Vec::new();
    v.list(path, &mut |n, folder| all.push(if folder { format!("{n}/") } else { n.to_string() })).unwrap();
    all
}

fn whole(v: &mut Volume, path: &str) -> Vec<u8> {
    let mut b = vec![0xAA; v.find(path).unwrap().size as usize + 10];
    let n = v.read(path, 0, &mut b).unwrap();
    b.truncate(n);
    b
}

fn big() -> Vec<u8> {
    (0..70000u32).map(|i| (i * 7 + i / 512) as u8).collect()
}

fn pieces() -> Vec<u8> {
    (0..90u32).flat_map(|i| (0..4096u32).map(move |j| if j < 512 { (j * 13 + i) as u8 } else { 0 })).collect()
}

fn holes() -> Vec<u8> {
    let mut b = vec![0; (1 << 20) + 3];
    b[..5].copy_from_slice(b"start");
    b[1 << 20..].copy_from_slice(b"end");
    b
}

fn text() -> Vec<u8> {
    (0..5000).flat_map(|i| format!("line {i}: the quick brown fox\n").into_bytes()).collect()
}

fn noise() -> Vec<u8> {
    let mut x = 1u32;
    let mut b: Vec<u8> = (0..40000)
        .map(|_| {
            x = x.wrapping_mul(1103515245).wrapping_add(12345) & 0x7FFF_FFFF;
            (x >> 16) as u8
        })
        .collect();
    b.resize(240000, 0);
    b.extend_from_slice(b"tail");
    b
}

/// What is in each file that is neither a link nor kept from being read.
fn contents() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("hello.txt", b"hello from an NTFS disk\n".to_vec()),
        ("A long file name.txt", b"a long name\n".to_vec()),
        ("empty", vec![]),
        ("Photos/été à Paris.txt", b"summer\n".to_vec()),
        ("Photos/same.txt", b"hello from an NTFS disk\n".to_vec()),
        ("OneDrive/doc.txt", b"doc\n".to_vec()),
        ("cloud.txt", b"here\n".to_vec()),
        ("big.bin", big()),
        ("pieces.bin", pieces()),
        ("holes.bin", holes()),
        ("packed/text.txt", text()),
        ("packed/noise.bin", noise()),
        ("packed/small", b"small".to_vec()),
    ]
}

#[test]
fn what_is_on_them() {
    for (name, cluster) in ALL {
        let mut v = mount(image(name));
        assert_eq!(v.l.cluster as usize, cluster);
        // In order, whatever the case; nothing of NTFS' own.
        let want = [
            "A long file name.txt", "big.bin", "cloud.txt", "empty", "hello.txt", "holes.bin", "Links/", "many/", "OneDrive/",
            "packed/", "Photos/", "pieces.bin", "wof.exe",
        ];
        assert_eq!(names(&mut v, ""), want, "{name}");
        assert_eq!(names(&mut v, "photos"), ["same.txt", "été à Paris.txt"], "{name}");
        for (path, want) in contents() {
            assert!(whole(&mut v, path) == want, "{name}: {path}");
            assert_eq!(v.find(path).unwrap().size as usize, want.len(), "{name}: {path}");
        }
        // Capitals as the volume's own table has them.
        assert_eq!(whole(&mut v, "/PHOTOS/ÉTÉ À PARIS.TXT"), b"summer\n", "{name}");
        for (path, e) in [
            ("nothing", Error::NotFound), ("Photos/no", Error::NotFound), ("zzz", Error::NotFound), ("big.bin/x", Error::NotAFolder),
            ("$MFT", Error::NotFound), ("$Extend", Error::NotFound), ("hello.txt:note", Error::NotFound),
        ] {
            assert_eq!(v.find(path), Err(e), "{name}: {path}");
        }
        assert_eq!(v.read("Photos", 0, &mut [0; 4]), Err(Error::IsAFolder));
        assert_eq!(v.list("big.bin", &mut |_, _| ()), Err(Error::NotAFolder));
        assert_eq!(v.read("wof.exe", 0, &mut [0; 4]), Err(Error::Broken), "zeros are not what it holds");
        assert_eq!(v.find("wof.exe").unwrap().size, 5000);
    }
}

#[test]
fn more_names_than_a_block_holds() {
    for (name, _) in ALL {
        let mut v = mount(image(name));
        let want: Vec<String> = (0..70).map(|i| format!("file number {i:02}.txt")).collect();
        assert_eq!(names(&mut v, "many"), want, "{name}");
        for (i, n) in want.iter().enumerate() {
            assert_eq!(whole(&mut v, &format!("many/{}", n.to_uppercase())), format!("{i}\n").into_bytes());
        }
        for no in ["file number", "file number 35.tx", "file number 35.txt2", "a", "z"] {
            assert_eq!(v.find(&format!("many/{no}")), Err(Error::NotFound), "{name}: {no}");
        }
    }
}

#[test]
fn any_part_of_a_file() {
    for (name, _) in ALL {
        let mut v = mount(image(name));
        for (path, want) in contents() {
            let end = want.len();
            for (at, n) in [(0, 1), (511, 2), (512, 512), (4095, 4098), (3, 70000), (end / 2, 5), (65535, 2), (end, 4), (end + 9, 4), (end.saturating_sub(3), 9)] {
                let mut b = vec![0xAA; n];
                let got = v.read(path, at as u32, &mut b).unwrap();
                assert!(b[..got] == want[at.min(end)..end.min(at + n)], "{name}: {path}: {at} {n}");
            }
        }
    }
}

#[test]
fn a_file_read_a_piece_at_a_time_costs_its_pieces() {
    let mut v = mount(image("ntfs"));
    let want = big();
    v.find("big.bin").unwrap();
    v.disk.reads = 0;
    let mut b = [0; 4096];
    for (i, w) in want.chunks(4096).enumerate() {
        let n = v.read("big.bin", (i * 4096) as u32, &mut b).unwrap();
        assert_eq!(b[..n], *w);
    }
    assert_eq!(v.disk.reads as usize, want.chunks(4096).len());
}

#[test]
fn links() {
    for (name, _) in ALL {
        let mut v = mount(image(name));
        // Not folders in a list, so that what goes through all of them ends.
        let want = ["from the root", "gone", "hello", "here", "Pictures", "root", "round", "summer", "volume"];
        assert_eq!(names(&mut v, "Links"), want, "{name}");
        assert_eq!(whole(&mut v, "Links/hello"), b"hello from an NTFS disk\n");
        assert_eq!(whole(&mut v, "Links/from the root"), big());
        assert_eq!(whole(&mut v, "Links/summer"), b"summer\n", "through another link");
        assert!(v.find("Links/Pictures").unwrap().folder);
        assert_eq!(names(&mut v, "Links/pictures"), names(&mut v, "Photos"));
        assert_eq!(whole(&mut v, "Links/Pictures/été à Paris.txt"), b"summer\n");
        assert_eq!(whole(&mut v, "Links/root/Links/here/hello"), b"hello from an NTFS disk\n");
        assert_eq!(names(&mut v, "Links/root"), names(&mut v, ""));
        // Copied, a folder that holds these gets small files.
        let mut b = [0; 64];
        for (path, to) in [
            ("Links/Pictures", "C:\\Photos"), ("Links/gone", "D:\\gone\\far"), ("Links/round", "round"),
            ("Links/volume", "Volume{12345678-0000-0000-0000-100000000000}\\"),
        ] {
            let n = v.read(path, 0, &mut b).unwrap();
            assert_eq!(std::str::from_utf8(&b[..n]).unwrap(), to, "{name}: {path}");
            assert_eq!(v.read(path, 3, &mut b).unwrap(), to.len() - 3);
        }
        for path in ["Links/gone", "Links/round", "Links/volume"] {
            let e = v.find(path).unwrap();
            assert!(!e.folder && e.size > 0, "{name}: {path}");
        }
        assert_eq!(v.find("Links/gone/x"), Err(Error::NotFound));
        assert_eq!(v.find("Links/round/x"), Err(Error::NotFound));
    }
}

/// The attribute of type `kind` that holds `value` itself.
fn holds(kind: u32, name: &str, value: &[u8]) -> Vec<u8> {
    let mut a = vec![0; 24];
    a[..4].copy_from_slice(&kind.to_le_bytes());
    (a[9], a[10]) = (name.len() as u8, 24);
    a.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
    a[16..20].copy_from_slice(&(value.len() as u32).to_le_bytes());
    a[20] = a.len() as u8;
    a.extend(value);
    a.resize(a.len().next_multiple_of(8), 0);
    let len = a.len() as u32;
    a[4..8].copy_from_slice(&len.to_le_bytes());
    a
}

#[test]
fn links_that_name_many_links_end() {
    let mut v = mount(image("ntfs"));
    let n = |v: &mut Volume, name: &str| v.find(&format!("Links/{name}")).unwrap().link.unwrap();
    // `here` leads to where it is; each of the others 20 times to the one
    // before: 160,000 names, on 5 levels only.
    let chain = [("gone", "here"), ("round", "gone"), ("root", "round"), ("hello", "root")].map(|(l, to)| (n(&mut v, l), to));
    let mft = v.l.mft[0] as usize * 4096;
    let mut d = v.disk;
    for (n, to) in chain {
        let path: Vec<u8> = [to; 20].join("\\").encode_utf16().flat_map(u16::to_le_bytes).collect();
        let len = (path.len() as u16).to_le_bytes();
        let head = [0x0C, 0, 0, 0xA0, 0, 0, 0, 0, 0, 0, len[0], len[1], 0, 0, len[0], len[1], 1, 0, 0, 0];
        write_record(&mut d, mft, n, 0, &[holds(REPARSE, "", &[&head[..], &path].concat())]);
    }
    let mut v = mount(d);
    // One level of them is what a path may be made of.
    assert_eq!(v.find("Links/gone/hello.txt"), Err(Error::NotFound));
    assert!(v.find("Links/gone").unwrap().folder);
    let before = v.records.1;
    assert_eq!(v.find("Links/hello/x"), Err(Error::NotFound));
    assert!(v.records.1 - before < 10_000, "{} records asked for", v.records.1 - before);
}

/// Where the record of `path` is on the disk.
fn record_at(v: &mut Volume, path: &str) -> usize {
    let n = v.find(path).unwrap().n;
    let (size, cluster) = (v.l.record as u32, v.l.cluster);
    let (lcn, _) = v.m.mft.at(n * size / cluster).unwrap();
    (lcn.unwrap() * cluster + n * size % cluster) as usize
}

/// Where attribute `kind` of `path` starts on the disk.
fn attribute_at(v: &mut Volume, path: &str, kind: u32) -> usize {
    let at = record_at(v, path);
    let r = v.disk.data[at..at + v.l.record].to_vec();
    at + attribute(&r, kind, 0).unwrap().unwrap().0
}

/// The volume with some bytes changed.
fn with(name: &str, change: impl FnOnce(&mut Volume) -> (usize, Vec<u8>)) -> Volume<'static> {
    let mut v = mount(image(name));
    let (at, bytes) = change(&mut v);
    let mut d = v.disk;
    d.data[at..at + bytes.len()].copy_from_slice(&bytes);
    mount(d)
}

#[test]
fn what_cannot_be_read_says_so() {
    // Encrypted: flag 0x4000 of its data.
    let mut v = with("ntfs", |v| (attribute_at(v, "big.bin", DATA) + 12, vec![0, 0x40]));
    assert_eq!(v.read("big.bin", 0, &mut [0; 4]), Err(Error::Broken));
    assert_eq!(v.find("big.bin").unwrap().size, 70000);
    // Only in the cloud: its attributes say so.
    let mut v = with("ntfs", |v| (attribute_at(v, "cloud.txt", STANDARD) + 24 + 32, vec![0x20, 0, 0x40, 0]));
    assert_eq!(v.read("cloud.txt", 0, &mut [0; 4]), Err(Error::Broken));
    // Compressed in a way there is not.
    let mut v = with("ntfs", |v| (attribute_at(v, "packed/text.txt", DATA) + 12, vec![2, 0]));
    assert_eq!(v.read("packed/text.txt", 0, &mut [0; 4]), Err(Error::Broken));
    // 5 GiB (all holes past what it has).
    let mut v = with("ntfs", |v| (attribute_at(v, "big.bin", DATA) + 48, (5u64 << 30).to_le_bytes().to_vec()));
    assert_eq!(v.find("big.bin").unwrap().size, u32::MAX);
    assert_eq!(v.read("big.bin", 0, &mut [0; 4]), Err(Error::Broken));
}

#[test]
fn what_was_never_written_reads_as_zeros() {
    for (name, path, all) in [("ntfs", "big.bin", big()), ("ntfs", "packed/text.txt", text())] {
        let mut v = with(name, |v| (attribute_at(v, path, DATA) + 56, 66000u64.to_le_bytes().to_vec()));
        let b = whole(&mut v, path);
        assert_eq!(b.len(), all.len());
        assert!(b[..66000] == all[..66000] && b[66000..].iter().all(|&b| b == 0), "{path}");
    }
}

#[test]
fn an_mft_whose_start_is_lost_is_found_by_its_copy() {
    let mut d = image("ntfs");
    let l = layout(d.data[..SECTOR].try_into().unwrap(), d.count()).unwrap();
    let at = l.mft[0] as usize * l.cluster as usize;
    d.data[at..at + 512].fill(0);
    let mut v = mount(d.clone());
    assert_eq!(whole(&mut v, "hello.txt"), b"hello from an NTFS disk\n");
    let at = l.mft[1] as usize * l.cluster as usize;
    d.data[at + 100..at + 512].fill(0xFF);
    assert!(Ntfs::mount(d, &mut memory()).is_err());
}

#[test]
fn what_is_not_ntfs() {
    let good = image("ntfs");
    let mut s: [u8; SECTOR] = good.data[..SECTOR].try_into().unwrap();
    assert!(layout(&s, good.count()).is_some());
    assert!(layout(&s, good.count() / 2).is_none(), "larger than its partition");
    assert!(!is_bitlocker(&s));
    for (at, b) in [(3, b'X'), (510, 0), (12, 0), (12, 0x20), (11, 1), (13, 0), (13, 3), (13, 200), (64, 0), (64, 0xF0), (64, 7)] {
        let mut s = s;
        s[at] = b;
        assert!(layout(&s, good.count()).is_none(), "{at} {b}");
    }
    // Large clusters: 2 MiB, not more.
    s[13] = 244;
    assert_eq!(layout(&s, good.count()).unwrap().cluster, 2 << 20);
    s[12] = 4;
    assert!(layout(&s, u32::MAX).is_none());
    s[3..11].copy_from_slice(b"-FVE-FS-");
    assert!(is_bitlocker(&s) && layout(&s, good.count()).is_none());
    let mut d = Disk { data: vec![0; 1 << 20], reads: 0 };
    assert_eq!(Ntfs::mount(d.clone(), &mut memory()).err(), Some(Error::NotFat));
    d.data.clear();
    assert_eq!(Ntfs::mount(d, &mut memory()).err(), Some(Error::Io));
}

#[test]
fn mapping_pairs() {
    let mut a = vec![0; 64];
    a[32] = 64;
    let mut run = |pairs: &[u8], clusters| {
        let mut r = memory();
        a.truncate(64);
        a.extend_from_slice(pairs);
        r.runs.clear(5);
        r.runs.add(&a, clusters).map(|()| r)
    };
    // 3 clusters at 100, 200 of holes, 1 at 90, 2 at 1090.
    let r = run(&[0x11, 3, 100, 0x02, 200, 0, 0x11, 1, 0xF6, 0x21, 2, 0xE8, 3, 0], 2000).unwrap().runs;
    assert_eq!((r.at(4), r.at(5), r.at(7)), (None, Some((Some(100), 3)), Some((Some(102), 1))));
    assert_eq!((r.at(8), r.at(207)), (Some((None, 200)), Some((None, 1))));
    assert_eq!((r.at(208), r.at(210), r.at(211)), (Some((Some(90), 1)), Some((Some(1091), 1)), None));
    for bad in [
        &[0x11, 3, 0xF0, 0][..], // before the volume
        &[0x11, 0, 5, 0],        // no cluster
        &[0x11, 0xFF, 5, 0],     // less than none
        &[0x11, 3],              // cut short
        &[0x10, 3, 0],           // no length
        &[0x91, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        &[0x21, 3, 0xCE, 7, 0], // past the end
        &[0x08, 255, 255, 255, 255, 255, 255, 255, 127, 0],
        &[0x05, 255, 255, 255, 255, 0, 0],
        &[0x81, 1, 255, 255, 255, 255, 255, 255, 255, 127, 0x81, 1, 255, 255, 255, 255, 255, 255, 255, 127, 0],
    ] {
        assert!(run(bad, 2000).is_err(), "{bad:x?}");
    }
    assert!(run(&[0x01, 1].repeat(RECORD_MAX / 2 + 1), 2000).is_err(), "more than are kept");
}

#[test]
fn lznt1() {
    let unpack = |src: &[u8]| {
        let mut out = vec![0xAA; 8192];
        lznt1::unpack(src, &mut out).map(|()| out)
    };
    // The example of [MS-XCA]: copies whose two numbers change size.
    let packed = [
        0x38, 0xb0, 0x88, 0x46, 0x23, 0x20, 0x00, 0x20, 0x47, 0x20, 0x41, 0x00, 0x10, 0xa2, 0x47, 0x01, 0xa0, 0x45, 0x20, 0x44, 0x00, 0x08,
        0x45, 0x01, 0x50, 0x79, 0x00, 0xc0, 0x45, 0x20, 0x05, 0x24, 0x13, 0x88, 0x05, 0xb4, 0x02, 0x4a, 0x44, 0xef, 0x03, 0x58, 0x02, 0x8c,
        0x09, 0x16, 0x01, 0x48, 0x45, 0x00, 0xbe, 0x00, 0x9e, 0x00, 0x04, 0x01, 0x18, 0x90, 0x00,
    ];
    let text = b"F# F# G A A G F# E D D E F# F# E E F# F# G A A G F# E D D E F# E D D E E F# D E F# G F# D E F# G F# E D E A F# F# G A A G F# E D D E F# E D D\0";
    let out = unpack(&packed).unwrap();
    assert_eq!(out[..text.len()], text[..]);
    assert!(out[text.len()..].iter().all(|&b| b == 0));
    // One byte again and again fills a chunk; the next one starts at 4096.
    let out = unpack(&[0x03, 0xB0, 0x02, b'a', 0xFC, 0x0F, 0x00, 0xB0 - 0x80, b'z']).unwrap();
    assert!(out[..4096].iter().all(|&b| b == b'a') && out[4096] == b'z' && out[4097] == 0);
    assert!(unpack(&[]).unwrap().iter().all(|&b| b == 0));
    for bad in [
        &[0x03, 0xB0, 0x01, 0, 0, 0][..], // a copy of nothing
        &[0x03, 0xB0, 0x02, b'a', 0x00, 0x10], // from before the start
        &[0x03, 0xB0, 0x02, b'a', 0xFF, 0x0F], // past the chunk
        &[0x02, 0xB0, 0x02, b'a', 0x00], // cut short
        &[0xFF, 0xB0, 0x02, b'a'],       // longer than there is
        &[0x03, 0x80, 0x02, b'a', 0, 0], // not a chunk
    ] {
        assert!(unpack(bad).is_err(), "{bad:x?}");
    }
    let mut x = 7u32;
    for _ in 0..20000 {
        let src: Vec<u8> = (0..60)
            .map(|i| {
                x = x.wrapping_mul(1103515245).wrapping_add(12345);
                if i == 1 { 0xB0 } else if i == 0 { 57 } else { (x >> 16) as u8 }
            })
            .collect();
        let _ = unpack(&src);
    }
}

/// Goes through all that `v` shows, a few levels down.
fn everything(v: &mut Ntfs<&mut Disk>) {
    let mut todo = vec![String::new()];
    let mut b = vec![0; 100_000];
    let mut left = 400;
    while let Some(folder) = todo.pop() {
        let mut found = Vec::new();
        let _ = v.list(&folder, &mut |n, folder| found.push((n.to_string(), folder)));
        // Two of `many`'s are as good as all.
        for (n, is_folder) in found.into_iter().enumerate().filter(|(i, _)| i % 30 < 14).map(|f| f.1) {
            left -= 1;
            if left == 0 {
                return;
            }
            let path = if folder.is_empty() { n } else { format!("{folder}/{n}") };
            let e = v.find(&path);
            for at in [0, 66000] {
                let _ = v.read(&path, at, &mut b);
            }
            if is_folder && e.is_ok_and(|e| e.folder) && path.split('/').count() < 5 {
                todo.push(path);
            }
        }
    }
}

#[test]
fn damaged_volumes_do_not_panic() {
    for (name, _) in ALL {
        damage(name, &mut image(name));
    }
    damage("split", &mut split());
}

/// Damages `d` in many ways, and puts it back.
fn damage(name: &str, d: &mut Disk) {
    let good = d.data.clone();
    // The sectors that say something, but for the files' own bytes: the
    // boot sector, records, blocks of folders.
    let mut told: Vec<usize> = vec![0];
    if name == "split" {
        told.extend(LISTS.map(|c| c * 4096));
    }
    let mut at = 0;
    while at < d.data.len() {
        let len = match &d.data[at..at + 4] {
            b"FILE" => 1024,
            b"INDX" => 4096,
            _ => 0,
        };
        told.extend((at..at + len).step_by(SECTOR));
        at += len.max(SECTOR);
    }
    assert!(told.len() > 200, "{name}");
    let mut m = memory();
    let mut x = 12345u32;
    let mut random = |n: usize| {
        x = x.wrapping_mul(1103515245).wrapping_add(12345);
        (x >> 8) as usize % n
    };
    for round in 0..250 {
        let mut was = Vec::new();
        // Of the boot sector only what is read; mostly few changes.
        for _ in 0..1 + random(if round % 3 == 0 { 40 } else { 4 }) {
            let lba = told[random(told.len())];
            let at = lba + if lba == 0 { 11 + random(60) } else { random(SECTOR) };
            was.push((at, d.data[at]));
            d.data[at] = match random(4) {
                0 => d.data[at] ^ 1 << random(8),
                1 => 0,
                2 => 0xFF,
                _ => random(256) as u8,
            };
        }
        d.reads = 0;
        if let Ok(mut v) = Ntfs::mount(&mut *d, &mut m) {
            everything(&mut v);
        }
        assert!(d.reads < 200_000, "{name}: {round}: {} reads", d.reads);
        for &(at, b) in was.iter().rev() {
            d.data[at] = b;
        }
    }
    // It was put back each time.
    assert!(d.data == good, "{name}");
}

/// Writes record `n` with `attributes` one after the other, for a file
/// whose first record is `base`.
fn write_record(d: &mut Disk, mft: usize, n: u32, base: u64, attributes: &[Vec<u8>]) {
    let mut r = vec![0; 1024];
    r[..4].copy_from_slice(b"FILE");
    r[4..8].copy_from_slice(&[48, 0, 3, 0]);
    r[16..24].copy_from_slice(&[1, 0, 1, 0, 56, 0, 1, 0]);
    r[32..40].copy_from_slice(&base.to_le_bytes());
    let mut at = 56;
    for a in attributes {
        r[at..at + a.len()].copy_from_slice(a);
        at += a.len();
    }
    r[at..at + 4].fill(0xFF);
    r[24..28].copy_from_slice(&(at as u32 + 8).to_le_bytes());
    r[48..50].copy_from_slice(&[7, 7]);
    for i in 0..2 {
        r.copy_within(510 + 512 * i..512 + 512 * i, 50 + 2 * i);
        r[510 + 512 * i..512 + 512 * i].fill(7);
    }
    d.data[mft + n as usize * 1024..][..1024].copy_from_slice(&r);
}

/// Data of `size` bytes, from cluster `vcn` on, where `pairs` say.
fn data(vcn: u64, size: u64, pairs: &[u8]) -> Vec<u8> {
    elsewhere(DATA, "", vcn, size, pairs)
}

/// The attribute of type `kind` whose bytes are where `pairs` say.
fn elsewhere(kind: u32, name: &str, vcn: u64, size: u64, pairs: &[u8]) -> Vec<u8> {
    let at = 64 + 2 * name.len();
    let mut a = vec![0; (at + pairs.len()).next_multiple_of(8)];
    a[..4].copy_from_slice(&kind.to_le_bytes());
    (a[9], a[10]) = (name.len() as u8, 64);
    for (i, u) in name.encode_utf16().enumerate() {
        a[64 + 2 * i..][..2].copy_from_slice(&u.to_le_bytes());
    }
    let len = a.len() as u32;
    a[4..8].copy_from_slice(&len.to_le_bytes());
    a[8] = 1;
    a[16..24].copy_from_slice(&vcn.to_le_bytes());
    a[32] = at as u8;
    for at in [40, 48, 56] {
        a[at..at + 8].copy_from_slice(&size.to_le_bytes());
    }
    a[at..at + pairs.len()].copy_from_slice(pairs);
    a
}

/// Where the lists of `split` are, past what the image uses.
const LISTS: [usize; 2] = [3000, 3001];

/// The volume "ntfs" with a file and a folder that have two more records
/// each, and the list of these elsewhere.
fn split() -> Disk {
    let mut v = mount(image("ntfs"));
    let mft = v.l.mft[0] as usize * 4096;
    let mut records = Vec::new();
    let mut lists = Vec::new();
    // Records 12 to 15 are kept for this.
    for (i, (path, kind, name)) in [("pieces.bin", DATA, ""), ("many", INDEX_BLOCKS, "$I30")].into_iter().enumerate() {
        let n = v.find(path).unwrap().n;
        let s = v.open(n, kind).unwrap().unwrap();
        v.load_runs(&s, 0).unwrap();
        let end = v.m.runs.end();
        // Half of the clusters in one, half in the other, one by one.
        let pairs = |from: u32, to: u32| {
            let mut before = 0;
            let mut b = Vec::new();
            for vcn in from..to {
                let lcn = v.m.runs.at(vcn).unwrap().0.unwrap() as i32;
                b.extend([0x21, 1]);
                b.extend(((lcn - before) as i16).to_le_bytes());
                before = lcn;
            }
            b.push(0);
            b
        };
        let parts = [(0, pairs(0, end / 2)), (end / 2, pairs(end / 2, end))];
        let r = v.record(n).unwrap();
        let r = v.m.records[r];
        let mut here = Vec::new();
        let mut list = Vec::new();
        let mut entry = |kind: u32, name: &str, vcn: u32, n: u32| {
            let mut e = vec![0; (26 + 2 * name.len()).next_multiple_of(8)];
            e[..4].copy_from_slice(&kind.to_le_bytes());
            (e[4], e[6], e[7]) = (e.len() as u8, name.len() as u8, 26);
            e[8..12].copy_from_slice(&vcn.to_le_bytes());
            e[16..24].copy_from_slice(&(n as u64 | 1 << 48).to_le_bytes());
            for (i, u) in name.encode_utf16().enumerate() {
                e[26 + 2 * i..][..2].copy_from_slice(&u.to_le_bytes());
            }
            list.extend(e);
        };
        if let Some((at, len)) = attribute(&r, INDEX_ROOT, 0).unwrap() {
            entry(INDEX_ROOT, name, 0, n);
            here.push(r[at..at + len].to_vec());
        }
        for (j, (vcn, pairs)) in parts.into_iter().enumerate() {
            let holder = 12 + 2 * i as u32 + j as u32;
            entry(kind, name, vcn, holder);
            records.push((holder, n as u64 | 1 << 48, vec![elsewhere(kind, name, vcn as u64, s.size, &pairs)], false));
        }
        let [low, high] = (LISTS[i] as u16).to_le_bytes();
        here.insert(0, elsewhere(LIST, "", 0, list.len() as u64, &[0x21, 1, low, high, 0]));
        records.push((n, 0, here, !name.is_empty()));
        lists.push((LISTS[i] * 4096, list));
    }
    let mut d = v.disk;
    for (n, base, attributes, folder) in records {
        write_record(&mut d, mft, n, base, &attributes);
        d.data[mft + n as usize * 1024 + 22] |= 2 * folder as u8;
    }
    for (at, list) in lists {
        assert!(d.data[at..at + 4096].iter().all(|&b| b == 0));
        d.data[at..at + list.len()].copy_from_slice(&list);
    }
    d
}

#[test]
fn a_file_and_a_folder_told_of_by_more_than_one_record() {
    let want = names(&mut mount(image("ntfs")), "many");
    let d = split();
    let mut v = mount(d.clone());
    for path in ["many", "pieces.bin"] {
        let n = v.find(path).unwrap().n;
        assert!(v.load_list(n).unwrap().is_some(), "{path}");
    }
    assert_eq!(names(&mut v, "many"), want);
    for (i, n) in want.iter().enumerate() {
        assert_eq!(whole(&mut v, &format!("many/{n}")), format!("{i}\n").into_bytes());
    }
    assert!(whole(&mut v, "pieces.bin") == pieces());
    let mut b = [0; 4096];
    for at in (0..90).rev() {
        assert_eq!(v.read("pieces.bin", at * 4096, &mut b), Ok(4096));
        assert!(b[..] == pieces()[at as usize * 4096..][..4096], "{at}");
    }
    // A record that is another file's.
    let mft = v.l.mft[0] as usize * 4096;
    for (n, path) in [(13, "pieces.bin"), (15, "many")] {
        let mut d = d.clone();
        d.data[mft + n * 1024 + 32] ^= 1;
        let mut v = mount(d);
        let n = v.find(path).unwrap().n;
        let kind = if n == v.find("many").unwrap().n { INDEX_BLOCKS } else { DATA };
        let s = v.open(n, kind).unwrap().unwrap();
        let end = s.size - 1;
        assert_eq!(v.read_at(&s, end, &mut [0]), Err(Error::Broken), "{path}");
    }
}

/// Has folder `many` hold `names` alone, of the kinds given (1 for a
/// long one, 2 for DOS' own), all of them `hello.txt`'s.
fn renamed(names: &[(&str, u8)]) -> Volume<'static> {
    let mut v = mount(image("ntfs"));
    let (n, file) = (v.find("many").unwrap().n, v.find("hello.txt").unwrap().n);
    let i = v.record(file).unwrap();
    let reference = file as u64 | (u16_at(&v.m.records[i], 16) as u64) << 48;
    let mut entries = Vec::new();
    for &(name, kind) in names {
        let name: Vec<u16> = name.encode_utf16().collect();
        let mut e = vec![0; (16 + 66 + 2 * name.len()).next_multiple_of(8)];
        let len = e.len() as u16;
        e[..8].copy_from_slice(&reference.to_le_bytes());
        e[8..10].copy_from_slice(&len.to_le_bytes());
        (e[16 + 64], e[16 + 65]) = (name.len() as u8, kind);
        for (i, u) in name.iter().enumerate() {
            e[82 + 2 * i..][..2].copy_from_slice(&u.to_le_bytes());
        }
        entries.extend(e);
    }
    entries.extend([0, 0, 0, 0, 0, 0, 0, 0, 16, 0, 0, 0, 2, 0, 0, 0]);
    let mut root = vec![0; 32];
    (root[0], root[4], root[9], root[12], root[16]) = (0x30, 1, 0x10, 1, 16);
    let len = (16 + entries.len() as u32).to_le_bytes();
    root[20..24].copy_from_slice(&len);
    root[24..28].copy_from_slice(&len);
    root.extend(entries);
    let mft = v.l.mft[0] as usize * 4096;
    let mut d = v.disk;
    write_record(&mut d, mft, n, 0, &[holds(INDEX_ROOT, "$I30", &root)]);
    d.data[mft + n as usize * 1024 + 22] = 3;
    mount(d)
}

#[test]
fn the_short_names_of_dos_are_hidden() {
    let mut v = renamed(&[("both.txt", 3), ("long file name.txt", 1), ("LONGFI~1.TXT", 2), ("one of Linux", 0)]);
    assert_eq!(names(&mut v, "many"), ["both.txt", "long file name.txt", "one of Linux"]);
    assert_eq!(whole(&mut v, "many/Long File Name.txt"), b"hello from an NTFS disk\n");
    assert_eq!(v.find("many/LONGFI~1.TXT"), Err(Error::NotFound));
}

#[test]
fn a_name_longer_than_a_path_is_listed() {
    // 270 bytes: a copy of the folder stops there, not in silence.
    let long = "\u{65E5}".repeat(90);
    let mut v = renamed(&[("a", 1), (&long, 1)]);
    assert_eq!(names(&mut v, "many"), ["a", &long]);
}

#[test]
fn an_mft_told_of_by_more_than_one_record() {
    let mut v = mount(image("ntfs"));
    let (size, clusters) = (v.mft_size, v.m.mft.end() as usize);
    let want = names(&mut v, "many");
    let mut d = v.disk;
    // The MFT is at cluster 4: what is past its first 8 clusters goes one
    // cluster in two from 3000 on, backwards.
    let mft = 4 * 4096;
    assert!(clusters < 60);
    let mut rest = Vec::new();
    let mut before = 0;
    for i in 8..clusters {
        let to = 3000 + 2 * (clusters - i);
        let from = mft + i * 4096;
        assert!(d.data[to * 4096..(to + 1) * 4096].iter().all(|&b| b == 0));
        d.data.copy_within(from..from + 4096, to * 4096);
        d.data[from..from + 4096].fill(0xEE);
        rest.extend_from_slice(&[0x21, 1]);
        rest.extend_from_slice(&((to as i32 - before) as i16).to_le_bytes());
        before = to as i32;
    }
    rest.push(0);
    // Record 15, one of those kept for this, has the rest.
    write_record(&mut d, mft, 15, 1 << 48, &[data(8, 0, &rest)]);
    let mut list = Vec::new();
    for (vcn, n) in [(0u64, 0u64), (8, 15)] {
        let mut e = vec![0; 32];
        e[..8].copy_from_slice(&[0x80, 0, 0, 0, 32, 0, 0, 26]);
        e[8..16].copy_from_slice(&vcn.to_le_bytes());
        e[16..24].copy_from_slice(&(n | 1 << 48).to_le_bytes());
        list.extend(e);
    }
    let mut a = vec![0; 24];
    a[..8].copy_from_slice(&[0x20, 0, 0, 0, 24 + 64, 0, 0, 0]);
    a[16] = 64;
    a[20] = 24;
    a.extend(&list);
    write_record(&mut d, mft, 0, 0, &[a, data(0, size, &[0x11, 8, 4, 0])]);
    let good = d.clone();
    let mut v = mount(d);
    assert_eq!(v.m.mft.end() as usize, clusters);
    assert_eq!(names(&mut v, "many"), want);
    for (path, want) in contents() {
        assert!(whole(&mut v, path) == want, "{path}");
    }
    // The second part is not where the first one ends.
    let mut d = good.clone();
    write_record(&mut d, mft, 15, 1 << 48, &[data(9, 0, &rest)]);
    assert_eq!(Ntfs::mount(d, &mut memory()).err(), Some(Error::Broken));
    // The list is of no use without it.
    let mut d = good;
    write_record(&mut d, mft, 15, 1 << 48, &[]);
    assert_eq!(Ntfs::mount(d, &mut memory()).err(), Some(Error::Broken));
}

#[test]
fn a_folder_that_goes_round_ends() {
    // The first block of `many` says that the names before its first one
    // are in itself.
    let mut v = mount(image("ntfs"));
    let n = v.find("many").unwrap().n;
    let blocks = v.open(n, INDEX_BLOCKS).unwrap().unwrap();
    v.load_runs(&blocks, 0).unwrap();
    let at = v.m.runs.at(0).unwrap().0.unwrap() as usize * 4096;
    let mut d = v.disk;
    let first = at + 24 + u32_at(&d.data, at + 24) as usize;
    d.data[first + 12] |= 1;
    let len = u16_at(&d.data, first + 8) as usize;
    d.data[first + len - 8..first + len].fill(0);
    let mut v = mount(d);
    assert_eq!(v.list("many", &mut |_, _| ()), Err(Error::Broken));
    assert_eq!(v.find("many/a"), Err(Error::Broken));
    // In the second one, which the root leads to as well; the folder says
    // it has a million blocks.
    let size = attribute_at(&mut v, "many", INDEX_BLOCKS) + 48;
    let mut d = v.disk;
    d.data[size..size + 8].copy_from_slice(&(4u64 << 30).to_le_bytes());
    d.data[first + len - 8] = 1;
    assert_eq!(mount(d).list("many", &mut |_, _| ()), Err(Error::Broken));
}

#[test]
fn a_folder_is_listed_with_few_reads() {
    let mut v = mount(image("ntfs"));
    v.find("many").unwrap();
    v.disk.reads = 0;
    names(&mut v, "many");
    assert!(v.disk.reads <= 2, "{} for 5 blocks in a row", v.disk.reads);
}

/// Thousands of files, a folder and a file in many pieces.
#[test]
#[ignore = "needs the disk of `tools/make-ntfs-fixtures.sh big build/ntfs-big.img`"]
fn a_large_one() {
    let data = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../build/ntfs-big.img")).unwrap();
    let mut d = Disk { data: data[3 * 2048 * SECTOR..].to_vec(), reads: 0 };
    damage("large", &mut d);
    let mut v = mount(d);
    let all = names(&mut v, "many");
    assert_eq!(all.len(), 2300);
    assert_eq!(all.iter().collect::<BTreeSet<_>>().len(), 2300);
    assert!(all.is_sorted());
    v.disk.reads = 0;
    for (i, n) in all.iter().enumerate() {
        assert_eq!(whole(&mut v, &format!("many/{n}")), format!("file {i}\n").repeat(1 + i % 20).into_bytes(), "{n}");
    }
    assert!(v.disk.reads < 2300 * 4, "{} reads", v.disk.reads);
    assert!(whole(&mut v, "pieces.bin") == (0..1600u32).flat_map(|i| [i as u8; 512]).collect::<Vec<u8>>());
    for path in ["many", "pieces.bin"] {
        let n = v.find(path).unwrap().n;
        assert!(v.load_list(n).unwrap().is_some(), "{path}: more than one record");
    }
    assert_eq!(whole(&mut v, "a/b/C/d/e/F/deep.txt"), b"deep\n");
}
