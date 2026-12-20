use super::*;
use std::collections::BTreeMap;

/// A disk from a sparse image (tools/sparse.py): sectors not in it read
/// as zeros.
struct Sparse {
    count: u32,
    sectors: BTreeMap<u32, [u8; SECTOR]>,
    reads: u32,
}

impl Sparse {
    fn new(raw: &[u8]) -> Sparse {
        let count = u32::from_le_bytes(raw[..4].try_into().unwrap());
        let mut sectors = BTreeMap::new();
        for rec in raw[4..].chunks_exact(4 + SECTOR) {
            let lba = u32::from_le_bytes(rec[..4].try_into().unwrap());
            sectors.insert(lba, rec[4..].try_into().unwrap());
        }
        Sparse { count, sectors, reads: 0 }
    }

    fn put(&mut self, lba: u32, at: usize, bytes: &[u8]) {
        let s = self.sectors.entry(lba).or_insert([0; SECTOR]);
        s[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn get(&self, lba: u32) -> [u8; SECTOR] {
        self.sectors.get(&lba).copied().unwrap_or([0; SECTOR])
    }
}

impl Sectors for Sparse {
    fn read(&mut self, lba: u32, buf: &mut [u8; SECTOR]) -> Result<(), ()> {
        if lba >= self.count {
            return Err(());
        }
        *buf = self.get(lba);
        self.reads += 1;
        Ok(())
    }

    fn count(&self) -> u32 {
        self.count
    }
}

fn fixture(name: &str) -> Sparse {
    Sparse::new(match name {
        "fat32" => include_bytes!("fixtures/fat32.sparse"),
        "fat16-mbr" => include_bytes!("fixtures/fat16-mbr.sparse"),
        "fat32-gpt" => include_bytes!("fixtures/fat32-gpt.sparse"),
        _ => unreachable!(),
    })
}

const ALL: [(&str, Kind); 3] = [("fat32", Kind::Fat32), ("fat16-mbr", Kind::Fat16), ("fat32-gpt", Kind::Fat32)];

fn mount(name: &str) -> Fat<Sparse> {
    Fat::mount(fixture(name)).map_err(|(_, e)| e).unwrap()
}

fn names(f: &mut Fat<Sparse>, path: &str) -> Vec<(String, bool)> {
    let mut v = Vec::new();
    f.list(path, &mut |n, folder| v.push((n.to_string(), folder))).unwrap();
    v
}

fn whole(f: &mut Fat<Sparse>, path: &str) -> Vec<u8> {
    let size = f.find(path).unwrap().size as usize;
    let mut v = vec![0; size + 10];
    let n = f.read(path, 0, &mut v).unwrap();
    v.truncate(n);
    v
}

fn big() -> Vec<u8> {
    (0..70000u32).map(|i| ((i * 7 + i / 512) & 0xFF) as u8).collect()
}

#[test]
fn the_three_sticks_are_found() {
    for (name, kind) in ALL {
        assert_eq!(mount(name).kind(), kind, "{name}");
    }
}

#[test]
fn what_is_on_them() {
    for (name, _) in ALL {
        let mut f = mount(name);
        let mut got = names(&mut f, "");
        got.sort();
        let want = [
            ("A long file name.txt", false),
            ("HELLO.TXT", false),
            ("Photos", true),
            ("big.bin", false),
            ("gap2.bin", false),
            ("notes.txt", false),
            ("pieces.bin", false),
        ];
        let want: Vec<(String, bool)> = want.iter().map(|(n, d)| (n.to_string(), *d)).collect();
        assert_eq!(got, want, "{name}: deleted files are not listed");
        assert_eq!(names(&mut f, "Photos"), [("summer 2026.txt".to_string(), false)], "{name}");
        assert_eq!(names(&mut f, "/photos/"), names(&mut f, "Photos"), "{name}: any case, slashes");
    }
}

#[test]
fn files_read_whole_and_in_parts() {
    for (name, _) in ALL {
        let mut f = mount(name);
        assert_eq!(whole(&mut f, "HELLO.TXT"), b"hello from a FAT stick\n", "{name}");
        assert_eq!(whole(&mut f, "hello.txt"), b"hello from a FAT stick\n", "{name}");
        assert_eq!(whole(&mut f, "a LONG file name.txt"), b"a long name\n", "{name}");
        assert_eq!(whole(&mut f, "Photos/summer 2026.txt"), b"summer\n", "{name}");
        assert_eq!(whole(&mut f, "big.bin"), big(), "{name}: over many clusters");
        let pieces: Vec<u8> = (0..9000u32).map(|i| ((i * 13) & 0xFF) as u8).collect();
        assert_eq!(whole(&mut f, "pieces.bin"), pieces, "{name}: a file in pieces");
        // From the middle, across sectors and clusters.
        let mut buf = [0u8; 3000];
        assert_eq!(f.read("big.bin", 4000, &mut buf), Ok(3000));
        assert_eq!(&buf[..], &big()[4000..7000], "{name}");
        assert_eq!(f.read("big.bin", 69990, &mut buf), Ok(10), "{name}: up to its end");
        assert_eq!(f.read("big.bin", 70000, &mut buf), Ok(0));
        assert_eq!(f.read("big.bin", u32::MAX, &mut buf), Ok(0));
    }
}

#[test]
fn errors() {
    let mut f = mount("fat32");
    assert_eq!(f.find("nothing.txt"), Err(Error::NotFound));
    assert_eq!(f.find("HELLO.TXT/x"), Err(Error::NotAFolder));
    assert_eq!(f.read("Photos", 0, &mut [0; 4]), Err(Error::IsAFolder));
    assert_eq!(f.list("HELLO.TXT", &mut |_, _| {}), Err(Error::NotAFolder));
    assert_eq!(f.find("gone.txt"), Err(Error::NotFound), "deleted");
    assert!(f.find("").unwrap().folder);
}

#[test]
fn what_is_not_fat() {
    let blank = Sparse { count: 1000, sectors: BTreeMap::new(), reads: 0 };
    assert_eq!(Fat::mount(blank).err().map(|e| e.1), Some(Error::NotFat));
    // A boot sector that says 4096-byte sectors.
    let mut d = fixture("fat32");
    d.put(0, 11, &4096u16.to_le_bytes());
    assert_eq!(Fat::mount(d).err().map(|e| e.1), Some(Error::NotFat));
    // A file system bigger than the disk.
    let mut d = fixture("fat32");
    d.count -= 1;
    assert_eq!(Fat::mount(d).err().map(|e| e.1), Some(Error::NotFat));
    // A partition past the end of the disk.
    let mut d = fixture("fat16-mbr");
    d.put(0, 446 + 12, &u32::MAX.to_le_bytes());
    assert_eq!(Fat::mount(d).err().map(|e| e.1), Some(Error::NotFat));
    // A GPT partition past the end.
    let mut d = fixture("fat32-gpt");
    let mut e = d.get(2);
    e[40..48].copy_from_slice(&u64::MAX.to_le_bytes());
    d.put(2, 0, &e);
    assert_eq!(Fat::mount(d).err().map(|e| e.1), Some(Error::NotFat));
    // A disk that cannot be read.
    let mut d = fixture("fat32");
    d.count = 0;
    assert_eq!(Fat::mount(d).err().map(|e| e.1), Some(Error::Io));
}

/// The first FAT's sector and offset of cluster `c`'s entry, and the
/// sector holding `name`'s folder entry and its offset.
fn fat32_entry(d: &Sparse, c: u32) -> (u32, usize) {
    let s0 = d.get(0);
    let reserved = u16_at(&s0, 14);
    (reserved + c * 4 / 512, (c * 4 % 512) as usize)
}

fn dir_entry(d: &Sparse, name: &[u8; 11]) -> (u32, usize) {
    for (&lba, s) in &d.sectors {
        for (i, e) in s.chunks_exact(32).enumerate() {
            if &e[..11] == name {
                return (lba, i * 32);
            }
        }
    }
    panic!("no entry");
}

#[test]
fn broken_chains_are_errors() {
    // big.bin's chain loops on itself.
    let mut d = fixture("fat32");
    let (lba, at) = dir_entry(&d, b"BIG     BIN");
    let e = d.get(lba);
    let first = u16_at(&e[at..], 20) << 16 | u16_at(&e[at..], 26);
    let (fl, fo) = fat32_entry(&d, first);
    d.put(fl, fo, &first.to_le_bytes());
    let mut f = Fat::mount(d).map_err(|e| e.1).unwrap();
    let mut buf = vec![0; 70000];
    assert_eq!(f.read("big.bin", 0, &mut buf), Err(Error::Broken));

    // A chain to a cluster past the volume, and a free one.
    for bad in [0x0FFF_FFF0u32, 0, 1] {
        let mut d = fixture("fat32");
        let (fl, fo) = fat32_entry(&d, first);
        d.put(fl, fo, &bad.to_le_bytes());
        let mut f = Fat::mount(d).map_err(|e| e.1).unwrap();
        assert_eq!(f.read("big.bin", 0, &mut buf), Err(Error::Broken), "{bad:#x}");
        assert_eq!(f.read("big.bin", 60000, &mut buf), Err(Error::Broken), "{bad:#x}");
    }

    // A file starting past the volume, or at cluster 0 with a size.
    for start in [0xFFFF_FFFFu32, 0] {
        let mut d = fixture("fat32");
        d.put(lba, at + 20, &((start >> 16) as u16).to_le_bytes());
        d.put(lba, at + 26, &(start as u16).to_le_bytes());
        let mut f = Fat::mount(d).map_err(|e| e.1).unwrap();
        assert_eq!(f.read("big.bin", 0, &mut buf), Err(Error::Broken), "{start:#x}");
    }

    // A folder whose chain loops.
    let mut d = fixture("fat32");
    let (lba, at) = dir_entry(&d, b"PHOTOS     ");
    let e = d.get(lba);
    let c = u16_at(&e[at..], 20) << 16 | u16_at(&e[at..], 26);
    let (fl, fo) = fat32_entry(&d, c);
    d.put(fl, fo, &c.to_le_bytes());
    // Its sector full of deleted entries, so that nothing ends the folder
    // before the chain does (one sector a cluster here).
    let s0 = d.get(0);
    let data = u16_at(&s0, 14) + 2 * u32_at(&s0, 36);
    let first = data + (c - 2) * s0[13] as u32;
    let mut sector = d.get(first);
    for e in sector.chunks_exact_mut(32).filter(|e| e[0] == 0) {
        e[0] = 0xE5;
    }
    d.put(first, 0, &sector);
    let mut f = Fat::mount(d).map_err(|e| e.1).unwrap();
    assert_eq!(f.find("Photos/nothing"), Err(Error::Broken));
    assert_eq!(f.find("Photos/summer 2026.txt").map(|e| e.size), Ok(7), "found before the loop");

    // A folder said to be at cluster 0 (the root).
    let mut d = fixture("fat32");
    d.put(lba, at + 20, &[0, 0]);
    d.put(lba, at + 26, &[0, 0]);
    let mut f = Fat::mount(d).map_err(|e| e.1).unwrap();
    assert_eq!(f.find("Photos/summer 2026.txt"), Err(Error::Broken));
}

#[test]
fn long_names_that_do_not_match_their_entry() {
    // The long name's checksum no longer matches: the short name is used.
    let mut d = fixture("fat32");
    let (lba, at) = dir_entry(&d, b"ALONGF~1TXT");
    d.put(lba, at, b"ALONGF~2");
    let mut f = Fat::mount(d).map_err(|e| e.1).unwrap();
    assert_eq!(f.find("A long file name.txt"), Err(Error::NotFound));
    assert!(f.find("ALONGF~2.TXT").is_ok());
}

#[test]
fn a_file_read_a_piece_at_a_time_goes_on_where_it_stopped() {
    let mut f = mount("fat32");
    let mut got = Vec::new();
    let mut buf = [0u8; 512];
    f.read("big.bin", 0, &mut buf).unwrap();
    let before = f.disk().reads;
    let mut at = 0;
    loop {
        let n = f.read("big.bin", at, &mut buf).unwrap();
        if n == 0 {
            break;
        }
        got.extend_from_slice(&buf[..n]);
        at += n as u32;
    }
    assert_eq!(got, big());
    // One sector each, and a FAT sector now and then: not the chain from
    // the start every time (137 sectors, 512-byte clusters).
    let reads = f.disk().reads - before;
    assert!(reads < 137 + 20, "{reads} reads");
    // And the chain is followed once: 137 clusters, not 137 x 137 / 2.
    assert!(f.links < 2 * 137, "{} links", f.links);
}

#[test]
fn names_a_path_cannot_hold_are_not_listed() {
    let mut d = fixture("fat32");
    let (lba, at) = dir_entry(&d, b"HELLO   TXT");
    d.put(lba, at, b"           ");
    let mut f = Fat::mount(d).map_err(|e| e.1).unwrap();
    assert!(names(&mut f, "").iter().all(|(n, _)| !n.is_empty()));
    assert_eq!(f.find(""), Ok(f.root()), "the root, not the nameless entry");
}

#[test]
fn a_folder_cannot_span_more_than_fat_allows() {
    // The root's chain goes on through every cluster of big.bin, which
    // holds no end of folder: looked at up to 2 MiB, then given up.
    let mut d = fixture("fat32");
    let s0 = d.get(0);
    let root = u32_at(&s0, 44);
    let (lba, at) = dir_entry(&d, b"BIG     BIN");
    let e = d.get(lba);
    let first = u16_at(&e[at..], 20) << 16 | u16_at(&e[at..], 26);
    let (fl, fo) = fat32_entry(&d, root);
    d.put(fl, fo, &first.to_le_bytes());
    let mut f = Fat::mount(d).map_err(|e| e.1).unwrap();
    // big.bin's bytes read as entries end it somewhere; in any case the
    // walk ends, and fast.
    let _ = f.find("nothing");
    assert!(f.disk().reads < 4200, "{} reads", f.disk().reads);
}
