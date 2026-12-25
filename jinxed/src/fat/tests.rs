use super::*;
use std::collections::BTreeMap;
use std::fmt::Debug;

mod exfat;

/// A disk from a sparse image (tools/sparse.py): sectors not in it read
/// as zeros.
#[derive(Clone)]
struct Sparse {
    count: u64,
    sectors: BTreeMap<u64, [u8; SECTOR]>,
    reads: u32,
    writes: u32,
    /// Writes fail once this many were made.
    broken: Option<u32>,
    /// Reads and writes asked for, of one sector or many; past `budget`,
    /// they fail until `renew`.
    asked: u32,
    budget: Option<u32>,
    /// Its own blocks (`Sectors::shift`).
    shift: u8,
}

impl Sparse {
    fn new(raw: &[u8]) -> Sparse {
        let count = u32::from_le_bytes(raw[..4].try_into().unwrap()) as u64;
        let mut sectors = BTreeMap::new();
        for rec in raw[4..].chunks_exact(4 + SECTOR) {
            let lba = u32::from_le_bytes(rec[..4].try_into().unwrap()) as u64;
            sectors.insert(lba, rec[4..].try_into().unwrap());
        }
        Sparse { count, sectors, reads: 0, writes: 0, broken: None, asked: 0, budget: None, shift: 0 }
    }

    fn put(&mut self, lba: impl TryInto<u64, Error: Debug>, at: usize, bytes: &[u8]) {
        let s = self.sectors.entry(lba.try_into().unwrap()).or_insert([0; SECTOR]);
        s[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn clone_sparse(&self) -> Sparse {
        Sparse { count: self.count, sectors: self.sectors.clone(), reads: 0, writes: 0, broken: self.broken, asked: 0, budget: None, shift: self.shift }
    }

    fn get(&self, lba: impl TryInto<u64, Error: Debug>) -> [u8; SECTOR] {
        self.sectors.get(&lba.try_into().unwrap()).copied().unwrap_or([0; SECTOR])
    }

    fn ask(&mut self) -> Result<(), ()> {
        self.asked += 1;
        if self.budget.is_some_and(|n| self.asked > n) { Err(()) } else { Ok(()) }
    }
}

impl Sectors for Sparse {
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        assert!(!buf.is_empty() && buf.len() % SECTOR == 0);
        self.ask()?;
        for (lba, s) in (lba..).zip(buf.chunks_mut(SECTOR)) {
            if lba >= self.count {
                return Err(());
            }
            s.copy_from_slice(&self.get(lba));
            self.reads += 1;
        }
        Ok(())
    }

    fn write(&mut self, lba: u64, buf: &[u8]) -> Result<(), ()> {
        assert!(!buf.is_empty() && buf.len() % SECTOR == 0);
        self.ask()?;
        for (lba, s) in (lba..).zip(buf.chunks(SECTOR)) {
            if lba >= self.count || self.broken.is_some_and(|n| self.writes >= n) {
                return Err(());
            }
            self.sectors.insert(lba, s.try_into().unwrap());
            self.writes += 1;
        }
        Ok(())
    }

    fn renew(&mut self) {
        self.asked = 0;
    }

    fn count(&self) -> u64 {
        self.count
    }

    fn shift(&self) -> u8 {
        self.shift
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
    let blank = Sparse { count: 1000, sectors: BTreeMap::new(), reads: 0, writes: 0, broken: None, asked: 0, budget: None, shift: 0 };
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

fn dir_entry(d: &Sparse, name: &[u8; 11]) -> (u64, usize) {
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

    // A file said to be larger than the volume (its chain must loop).
    let mut d = fixture("fat32");
    let (lba, at) = dir_entry(&d, b"BIG     BIN");
    d.put(lba, at + 28, &u32::MAX.to_le_bytes());
    let mut f = Fat::mount(d).map_err(|e| e.1).unwrap();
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

// Writing.

/// Where each fixture's volume starts on its disk.
fn start(name: &str) -> u32 {
    if name == "fat32" { 0 } else { 2048 }
}

fn change(f: &mut Fat<Sparse>, c: Change) -> Result<(), Error> {
    f.change(c)
}

/// The volume, from its first sector, as a file the real tools can look at.
fn dump(f: &Fat<Sparse>, name: &str) -> std::path::PathBuf {
    dump_from(f.disk(), start(name), name)
}

/// As `dump`, of the volume from sector `first` of `d`.
fn dump_from(d: &Sparse, first: u32, name: &str) -> std::path::PathBuf {
    let first = first as u64;
    use std::io::{Seek, SeekFrom, Write};
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let path = std::env::temp_dir().join(format!("jinxed-fat-{}-{}-{name}.img", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let mut out = std::fs::File::create(&path).unwrap();
    out.set_len((d.count - first) * SECTOR as u64).unwrap();
    for (&lba, s) in d.sectors.range(first..) {
        out.seek(SeekFrom::Start((lba - first) * SECTOR as u64)).unwrap();
        out.write_all(s).unwrap();
    }
    path
}

fn tool(name: &str) -> Option<std::path::PathBuf> {
    ["/usr/sbin", "/sbin", "/usr/bin", "/bin"].iter().map(|d| std::path::Path::new(d).join(name)).find(|p| p.exists())
}

/// What dosfstools and mtools say of the volume, when they are there:
/// it is sound, and `files` hold what they should.
fn check_with_tools(f: &Fat<Sparse>, name: &str, files: &[(&str, &[u8])]) {
    let (Some(fsck), Some(mtype)) = (tool("fsck.fat"), tool("mtype")) else { return };
    let img = dump(f, name);
    let out = std::process::Command::new(fsck).arg("-n").arg(&img).output().unwrap();
    let said = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{name}: fsck.fat: {said}");
    // Free cluster counts that went out of date are only a note.
    let wrong: Vec<&str> = said.lines().filter(|l| !l.contains("Free cluster summary") && l.contains("wrong")).collect();
    assert!(wrong.is_empty(), "{name}: fsck.fat: {said}");
    for (path, want) in files {
        let out = std::process::Command::new(&mtype).env("MTOOLS_SKIP_CHECK", "1").env("LC_ALL", "C.UTF-8").arg("-i").arg(&img).arg(format!("::{path}")).output().unwrap();
        assert!(out.status.success(), "{name}: mtype {path}: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(&out.stdout[..], *want, "{name}: mtype {path}");
    }
    std::fs::remove_file(img).unwrap();
}

fn data(n: usize, seed: u32) -> Vec<u8> {
    (0..n as u32).map(|i| (i.wrapping_mul(31).wrapping_add(seed) >> 2) as u8).collect()
}

#[test]
fn files_are_made_and_replaced() {
    for (name, _) in ALL {
        let mut f = mount(name);
        let free = f.free_count();
        let long = data(70000, 1);
        change(&mut f, Change::Write("new.txt", b"made by jinxed\n")).unwrap();
        change(&mut f, Change::Write("Photos/A new long name, here.bin", &long)).unwrap();
        change(&mut f, Change::Write("empty", b"")).unwrap();
        assert_eq!(whole(&mut f, "NEW.TXT"), b"made by jinxed\n", "{name}");
        assert_eq!(whole(&mut f, "photos/a new long name, here.bin"), long, "{name}");
        assert_eq!(f.find("empty").unwrap().size, 0, "{name}");
        let mut got = names(&mut f, "");
        got.retain(|(n, _)| n == "new.txt" || n == "empty");
        assert_eq!(got, [("new.txt".to_string(), false), ("empty".to_string(), false)], "{name}: small letters kept");
        // Replaced: shorter, then longer; the old clusters are freed.
        change(&mut f, Change::Write("big.bin", b"small now")).unwrap();
        assert_eq!(whole(&mut f, "big.bin"), b"small now", "{name}");
        change(&mut f, Change::Write("HELLO.TXT", &long)).unwrap();
        assert_eq!(whole(&mut f, "hello.txt"), long, "{name}");
        let spc = f.l.spc * SECTOR as u32;
        let used = |n: u32| n.div_ceil(spc);
        assert_eq!(f.free_count(), free + used(70000) + used(23) - used(9) - used(70000) - used(13) - used(70000), "{name}");
        // A file jinxed can read again from nothing, and the tools agree.
        let mut again = Fat::mount(f.disk().clone_sparse()).map_err(|(_, e)| e).unwrap();
        assert_eq!(whole(&mut again, "Photos/A new long name, here.bin"), long, "{name}");
        check_with_tools(&f, name, &[("new.txt", b"made by jinxed\n"), ("Photos/A new long name, here.bin", &long), ("big.bin", b"small now"), ("HELLO.TXT", &long), ("empty", b"")]);
    }
}

#[test]
fn files_are_added_to_and_changed_in_place() {
    for (name, _) in ALL {
        let mut f = mount(name);
        let mut want = b"summer\n".to_vec();
        for (i, n) in [1usize, 504, 512, 3000, 0, 7].into_iter().enumerate() {
            let more = data(n, i as u32);
            change(&mut f, Change::Append("notes.txt", &more)).unwrap();
            want.extend_from_slice(&more);
            assert_eq!(whole(&mut f, "notes.txt"), want, "{name}: {i}");
        }
        change(&mut f, Change::Append("Photos/log.txt", b"one\n")).unwrap();
        change(&mut f, Change::Append("Photos/log.txt", b"two\n")).unwrap();
        assert_eq!(whole(&mut f, "Photos/log.txt"), b"one\ntwo\n", "{name}: made, then added to");
        change(&mut f, Change::Write("zero", b"")).unwrap();
        change(&mut f, Change::Append("zero", b"now\n")).unwrap();
        assert_eq!(whole(&mut f, "zero"), b"now\n", "{name}: an empty file added to");
        // Inside: across sectors and clusters.
        let mut big = big();
        let piece = data(5000, 9);
        change(&mut f, Change::Put("big.bin", 1000, &piece)).unwrap();
        big[1000..6000].copy_from_slice(&piece);
        change(&mut f, Change::Put("big.bin", 69999, b"!")).unwrap();
        big[69999] = b'!';
        assert_eq!(whole(&mut f, "big.bin"), big, "{name}");
        assert_eq!(change(&mut f, Change::Put("big.bin", 69999, b"!!")), Err(Error::Outside), "{name}");
        assert_eq!(change(&mut f, Change::Put("big.bin", u32::MAX, b"!")), Err(Error::Outside), "{name}");
        assert_eq!(change(&mut f, Change::Put("nothing", 0, b"!")), Err(Error::NotFound), "{name}");
        assert_eq!(change(&mut f, Change::Append("Photos", b"!")), Err(Error::IsAFolder), "{name}");
        assert_eq!(change(&mut f, Change::Write("Photos", b"!")), Err(Error::IsAFolder), "{name}");
        check_with_tools(&f, name, &[("notes.txt", &want), ("Photos/log.txt", b"one\ntwo\n"), ("zero", b"now\n"), ("big.bin", &big)]);
    }
}

#[test]
fn folders_are_made_and_deleted() {
    for (name, _) in ALL {
        let mut f = mount(name);
        let free = f.free_count();
        change(&mut f, Change::Folder("Music")).unwrap();
        change(&mut f, Change::Folder("music/Old songs")).unwrap();
        change(&mut f, Change::Write("Music/Old songs/song one.txt", b"la la\n")).unwrap();
        assert_eq!(names(&mut f, "MUSIC"), [("Old songs".to_string(), true)], "{name}");
        assert_eq!(whole(&mut f, "music/old songs/SONG ONE.TXT"), b"la la\n", "{name}");
        assert_eq!(change(&mut f, Change::Folder("Music")), Err(Error::Exists), "{name}");
        assert_eq!(change(&mut f, Change::Folder("hello.txt")), Err(Error::Exists), "{name}");
        assert_eq!(change(&mut f, Change::Folder("nothing/x")), Err(Error::NotFound), "{name}");
        assert_eq!(change(&mut f, Change::Folder("HELLO.TXT/x")), Err(Error::NotAFolder), "{name}");
        check_with_tools(&f, name, &[("Music/Old songs/song one.txt", b"la la\n")]);
        assert_eq!(change(&mut f, Change::Delete("Music")), Err(Error::NotEmpty), "{name}");
        assert_eq!(change(&mut f, Change::Delete("Music/Old songs")), Err(Error::NotEmpty), "{name}");
        change(&mut f, Change::Delete("Music/Old songs/song one.txt")).unwrap();
        change(&mut f, Change::Delete("Music/Old songs")).unwrap();
        change(&mut f, Change::Delete("Music")).unwrap();
        assert_eq!(f.find("Music"), Err(Error::NotFound), "{name}");
        assert_eq!(f.free_count(), free, "{name}: all freed");
        change(&mut f, Change::Delete("big.bin")).unwrap();
        change(&mut f, Change::Delete("A long file name.txt")).unwrap();
        assert_eq!(f.find("big.bin"), Err(Error::NotFound), "{name}");
        assert_eq!(f.find("A long file name.txt"), Err(Error::NotFound), "{name}");
        assert_eq!(change(&mut f, Change::Delete("big.bin")), Err(Error::NotFound), "{name}");
        assert_eq!(change(&mut f, Change::Delete("")), Err(Error::BadName), "{name}: not the root");
        check_with_tools(&f, name, &[("HELLO.TXT", b"hello from a FAT stick\n")]);
    }
}

#[test]
fn things_are_renamed_and_moved() {
    for (name, _) in ALL {
        let mut f = mount(name);
        change(&mut f, Change::Rename("notes.txt", "NOTES.txt")).unwrap();
        assert!(names(&mut f, "").iter().any(|(n, _)| n == "NOTES.txt"), "{name}: only the case");
        change(&mut f, Change::Rename("NOTES.txt", "Photos/my notes for later.txt")).unwrap();
        assert_eq!(whole(&mut f, "Photos/my notes for later.txt"), b"summer\n", "{name}");
        assert_eq!(f.find("notes.txt"), Err(Error::NotFound), "{name}");
        change(&mut f, Change::Folder("Old")).unwrap();
        change(&mut f, Change::Rename("Photos", "Old/Photos 2026")).unwrap();
        assert_eq!(whole(&mut f, "Old/Photos 2026/summer 2026.txt"), b"summer\n", "{name}");
        assert_eq!(change(&mut f, Change::Rename("Old", "Old/Photos 2026/x")), Err(Error::IntoItself), "{name}");
        assert_eq!(change(&mut f, Change::Rename("Old", "old/y")), Err(Error::IntoItself), "{name}");
        assert_eq!(change(&mut f, Change::Rename("HELLO.TXT", "big.bin")), Err(Error::Exists), "{name}");
        assert_eq!(change(&mut f, Change::Rename("nothing", "x")), Err(Error::NotFound), "{name}");
        assert_eq!(change(&mut f, Change::Rename("HELLO.TXT", "a:b")), Err(Error::BadName), "{name}");
        assert_eq!(whole(&mut f, "HELLO.TXT"), b"hello from a FAT stick\n", "{name}: kept after a failed rename");
        // Back to the root: its ".." says so.
        change(&mut f, Change::Rename("Old/Photos 2026", "Photos")).unwrap();
        check_with_tools(&f, name, &[("Photos/my notes for later.txt", b"summer\n"), ("Photos/summer 2026.txt", b"summer\n")]);
    }
}

#[test]
fn names_fat_cannot_hold_and_many_alike() {
    let mut f = mount("fat32");
    for bad in ["x?", "a*b", "con\u{1}", "end.", "end ", ".", "..", "a|b", "<", "\"q\""] {
        let path = format!("Photos/{bad}");
        let r = change(&mut f, Change::Write(&path, b"x"));
        assert!(matches!(r, Err(Error::BadName)), "{bad:?}: {r:?}");
    }
    assert_eq!(change(&mut f, Change::Write(&"x".repeat(256), b"x")), Err(Error::BadName));
    change(&mut f, Change::Write(&"x".repeat(255), b"longest")).unwrap();
    assert_eq!(whole(&mut f, &"X".repeat(255)), b"longest");
    // Many long names alike: each gets its own short name; folder grows
    // over many clusters.
    for i in 0..60 {
        change(&mut f, Change::Write(&format!("Photos/a very long name {i}.txt"), format!("{i}").as_bytes())).unwrap();
    }
    change(&mut f, Change::Write("Photos/été à Zürich.txt", "ü".as_bytes())).unwrap();
    change(&mut f, Change::Write("Photos/.hidden", b"h")).unwrap();
    change(&mut f, Change::Write("Photos/two.dots.tar.gz", b"t")).unwrap();
    for i in 0..60 {
        assert_eq!(whole(&mut f, &format!("Photos/A VERY LONG NAME {i}.TXT")), format!("{i}").as_bytes());
    }
    assert_eq!(names(&mut f, "Photos").len(), 64);
    let mut files: Vec<(String, Vec<u8>)> = (0..60).map(|i| (format!("Photos/a very long name {i}.txt"), format!("{i}").into_bytes())).collect();
    files.push(("Photos/été à Zürich.txt".into(), "ü".into()));
    files.push(("Photos/.hidden".into(), b"h".to_vec()));
    files.push(("Photos/two.dots.tar.gz".into(), b"t".to_vec()));
    let files: Vec<(&str, &[u8])> = files.iter().map(|(p, d)| (p.as_str(), d.as_slice())).collect();
    check_with_tools(&f, "fat32", &files);
}

#[test]
fn a_full_stick_says_so_and_keeps_what_it_had() {
    // FAT16's root holds 512 entries, and cannot grow.
    let mut f = mount("fat16-mbr");
    let mut made = 0;
    let r = loop {
        match change(&mut f, Change::Write(&format!("F{made}"), b"")) {
            Ok(()) => made += 1,
            Err(e) => break e,
        }
        assert!(made < 600);
    };
    assert_eq!(r, Error::Full);
    assert!(made > 400, "{made}");
    check_with_tools(&f, "fat16-mbr", &[("F0", b"")]);
    // No free cluster left: nothing is lost.
    for (name, _) in ALL {
        let mut f = mount(name);
        let free = f.free_count();
        let spc = (f.l.spc * SECTOR as u32) as usize;
        let too_big = vec![7u8; (free as usize + 1) * spc];
        assert_eq!(change(&mut f, Change::Write("HELLO.TXT", &too_big)), Err(Error::Full), "{name}");
        assert_eq!(change(&mut f, Change::Append("big.bin", &too_big)), Err(Error::Full), "{name}");
        assert_eq!(f.free_count(), free, "{name}: nothing kept of it");
        assert_eq!(whole(&mut f, "HELLO.TXT"), b"hello from a FAT stick\n", "{name}");
        assert_eq!(whole(&mut f, "big.bin"), big(), "{name}");
        // Exactly what is free fits.
        change(&mut f, Change::Write("all.bin", &too_big[spc..])).unwrap();
        assert_eq!(f.free_count(), 0, "{name}");
        assert_eq!(change(&mut f, Change::Folder("more")), Err(Error::Full), "{name}");
        change(&mut f, Change::Delete("all.bin")).unwrap();
        assert_eq!(f.free_count(), free, "{name}");
    }
}

#[test]
fn a_stick_that_stops_writing_keeps_its_files() {
    // Writes fail after 0, 1, 2, ... sectors: each time the stick still
    // mounts, and what was on it reads as before.
    for (name, _) in ALL {
        for n in 0..40 {
            let mut f = mount(name);
            f.disk_mut().broken = Some(n);
            let r = change(&mut f, Change::Write("HELLO.TXT", &data(3000, n)));
            if r.is_ok() {
                break;
            }
            let _ = change(&mut f, Change::Rename("notes.txt", "Photos/a long new name.txt"));
            let mut d = f.disk().clone_sparse();
            d.broken = None;
            let mut f = Fat::mount(d).map_err(|(_, e)| e).unwrap();
            // Either as it was, or as it was to be: never anything else.
            let now = whole(&mut f, "HELLO.TXT");
            assert!(now == b"hello from a FAT stick\n" || now == data(3000, n), "{name}: {n}");
            assert_eq!(whole(&mut f, "big.bin"), big(), "{name}: {n}");
            let notes = if f.find("notes.txt").is_ok() { "notes.txt" } else { "Photos/a long new name.txt" };
            assert_eq!(whole(&mut f, notes), b"summer\n", "{name}: {n}");
            assert!(f.find("Photos/summer 2026.txt").is_ok(), "{name}: {n}");
        }
    }
}

#[test]
fn fsinfo_counts_are_said_unknown() {
    let mut f = mount("fat32");
    let lba = f.l.fsinfo.unwrap();
    let next = u32_at(&f.disk().get(lba), 492);
    assert_ne!(u32_at(&f.disk().get(lba), 488), u32::MAX);
    change(&mut f, Change::Write("x", b"x")).unwrap();
    let s = f.disk().get(lba);
    assert_eq!((u32_at(&s, 488), u32_at(&s, 492)), (u32::MAX, next), "where to look for a free cluster stays");
}

#[test]
fn dates_and_times() {
    assert_eq!(date_time(1980, 1, 1, 0, 0, 0), (0x21, 0));
    assert_eq!(date_time(2026, 12, 20, 23, 59, 59), ((46 << 9 | 12 << 5 | 20) as u16, (23 << 11 | 59 << 5 | 29) as u16));
    assert_eq!(date_time(1970, 0, 0, 99, 99, 99), date_time(1980, 1, 1, 23, 59, 59), "kept in range");
    let mut f = mount("fat32");
    f.set_time(date_time(2026, 12, 20, 10, 30, 0));
    change(&mut f, Change::Write("dated", b"d")).unwrap();
    let Some((_, slots, n)) = f.locate(f.root(), "dated").unwrap() else { panic!() };
    let s = f.disk().get(slots[n - 1].lba);
    let e = &s[slots[n - 1].off as usize..][..32];
    assert_eq!(u16_at(e, 24), date_time(2026, 12, 20, 0, 0, 0).0 as u32);
    assert_eq!(u16_at(e, 22), date_time(0, 0, 0, 10, 30, 0).1 as u32);
}

/// The sectors of the disk but FSInfo's (said unknown at the first change).
fn all_but_fsinfo(f: &Fat<Sparse>) -> BTreeMap<u64, [u8; SECTOR]> {
    let mut m = f.disk().sectors.clone();
    if let Some(lba) = f.l.fsinfo {
        m.remove(&lba);
    }
    m
}

fn set_cluster(d: &mut Sparse, name: &[u8; 11], c: u32) {
    let (lba, at) = dir_entry(d, name);
    d.put(lba, at + 20, &((c >> 16) as u16).to_le_bytes());
    d.put(lba, at + 26, &(c as u16).to_le_bytes());
}

#[test]
fn entries_that_point_anywhere_change_nothing() {
    // A file and a folder at cluster 1, past the volume (with 1 sector a
    // cluster, any sector of the stick), or at the root's.
    let root = mount("fat32").l.root_cluster;
    for c in [1u32, 0x0FFF_FFF0, 0xFFFF_FFFF, root] {
        let mut d = fixture("fat32");
        set_cluster(&mut d, b"HELLO   TXT", c);
        set_cluster(&mut d, b"PHOTOS     ", c);
        let mut f = Fat::mount(d).map_err(|e| e.1).unwrap();
        let before = all_but_fsinfo(&f);
        assert_eq!(change(&mut f, Change::Append("HELLO.TXT", b"hi")), Err(Error::Broken), "{c:#x}");
        assert_eq!(change(&mut f, Change::Write("HELLO.TXT", b"hi")), Err(Error::Broken), "{c:#x}");
        assert_eq!(change(&mut f, Change::Put("HELLO.TXT", 0, b"h")), Err(Error::Broken), "{c:#x}");
        assert_eq!(change(&mut f, Change::Delete("HELLO.TXT")), Err(Error::Broken), "{c:#x}");
        assert_eq!(change(&mut f, Change::Rename("Photos", "Moved")), Err(Error::Broken), "{c:#x}");
        assert_eq!(change(&mut f, Change::Delete("Photos")), Err(Error::Broken), "{c:#x}");
        assert!(all_but_fsinfo(&f) == before, "{c:#x}: nothing written");
    }
}

#[test]
fn a_file_said_to_be_on_free_clusters_is_left_alone() {
    // big.bin's second cluster, then HELLO.TXT's only one, marked free:
    // given out again, they would hold two files.
    let mut d = fixture("fat32");
    let (lba, at) = dir_entry(&d, b"BIG     BIN");
    let e = d.get(lba);
    let c = u16_at(&e[at..], 20) << 16 | u16_at(&e[at..], 26);
    let (fl, fo) = fat32_entry(&d, c);
    let second = u32_at(&d.get(fl), fo);
    let (fl, fo) = fat32_entry(&d, second);
    d.put(fl, fo, &0u32.to_le_bytes());
    let (lba, at) = dir_entry(&d, b"HELLO   TXT");
    let e = d.get(lba);
    let c = u16_at(&e[at..], 20) << 16 | u16_at(&e[at..], 26);
    let (fl, fo) = fat32_entry(&d, c);
    d.put(fl, fo, &0u32.to_le_bytes());
    let mut f = Fat::mount(d).map_err(|e| e.1).unwrap();
    let before = all_but_fsinfo(&f);
    for path in ["big.bin", "HELLO.TXT"] {
        assert_eq!(change(&mut f, Change::Write(path, b"new")), Err(Error::Broken), "{path}");
        assert_eq!(change(&mut f, Change::Append(path, &data(5000, 1))), Err(Error::Broken), "{path}");
        assert_eq!(change(&mut f, Change::Delete(path)), Err(Error::Broken), "{path}");
    }
    assert!(all_but_fsinfo(&f) == before, "nothing written");
}

#[test]
fn a_rename_that_cannot_be_done_keeps_the_old_name() {
    // FAT16's root full: a name moved there, or made longer there, fails,
    // and the file is where and what it was.
    let mut f = mount("fat16-mbr");
    let mut i = 0;
    while change(&mut f, Change::Write(&format!("F{i}"), b"")).is_ok() {
        i += 1;
    }
    assert_eq!(change(&mut f, Change::Rename("Photos/summer 2026.txt", "summer here.txt")), Err(Error::Full));
    assert_eq!(whole(&mut f, "Photos/summer 2026.txt"), b"summer\n");
    assert_eq!(f.find("summer here.txt"), Err(Error::NotFound));
    // "Notes.txt" needs a long name: two entries where "notes.txt" had one.
    assert_eq!(change(&mut f, Change::Rename("notes.txt", "Notes.txt")), Err(Error::Full));
    assert!(names(&mut f, "").iter().any(|(n, _)| n == "notes.txt"));
    assert_eq!(whole(&mut f, "notes.txt"), b"summer\n");
    check_with_tools(&f, "fat16-mbr", &[("notes.txt", b"summer\n"), ("Photos/summer 2026.txt", b"summer\n")]);
}

#[test]
fn nothing_is_written_past_a_folders_end() {
    // After Photos' end mark, an entry left from before: readers never see
    // it, and new entries put there must end the folder after them.
    let mut d = fixture("fat32");
    let (lba, at) = dir_entry(&d, b"SUMMER~1TXT");
    assert_eq!(d.get(lba)[at + 32], 0, "the end mark");
    let mut old = [0u8; 32];
    old[..11].copy_from_slice(b"OLD     TXT");
    old[11] = 0x20;
    d.put(lba, at + 64, &old);
    let mut f = Fat::mount(d).map_err(|e| e.1).unwrap();
    assert_eq!(names(&mut f, "Photos").len(), 1);
    change(&mut f, Change::Write("Photos/x", b"1")).unwrap();
    let mut got = names(&mut f, "Photos");
    got.sort();
    assert_eq!(got, [("summer 2026.txt".to_string(), false), ("x".to_string(), false)], "OLD.TXT stays unseen");
    change(&mut f, Change::Write("Photos/a long name for here.txt", b"2")).unwrap();
    assert_eq!(whole(&mut f, "Photos/a long name for here.txt"), b"2");
    assert_eq!(names(&mut f, "Photos").len(), 3);
    check_with_tools(&f, "fat32", &[("Photos/x", b"1"), ("Photos/a long name for here.txt", b"2")]);
}

#[test]
fn more_names_and_paths_refused() {
    let mut f = mount("fat32");
    assert_eq!(change(&mut f, Change::Write("a\u{FFFF}", b"x")), Err(Error::BadName), "U+FFFF ends a long name");
    change(&mut f, Change::Folder("Old")).unwrap();
    for to in ["Old//x", "/old/y/", "OLD/./z"] {
        let r = change(&mut f, Change::Rename("Old", to));
        assert!(matches!(r, Err(Error::IntoItself | Error::NotFound)), "{to}: {r:?}");
    }
    assert_eq!(change(&mut f, Change::Rename("Old", "Old//x")), Err(Error::IntoItself));
    assert_eq!(change(&mut f, Change::Rename("/old/", "OLD/y")), Err(Error::IntoItself));
    assert!(f.find("Old").unwrap().folder);
}

#[test]
fn a_file_added_to_again_and_again_is_not_walked_each_time() {
    let mut f = mount("fat32");
    change(&mut f, Change::Write("log", b"")).unwrap();
    let mut want = Vec::new();
    for i in 0..100u32 {
        let more = data(200, i);
        change(&mut f, Change::Append("log", &more)).unwrap();
        want.extend_from_slice(&more);
    }
    let before = f.links;
    for i in 0..100u32 {
        let more = data(200, i);
        change(&mut f, Change::Append("log", &more)).unwrap();
        want.extend_from_slice(&more);
    }
    // 80 clusters by now: walking them each time would be thousands.
    assert!(f.links - before < 300, "{}", f.links - before);
    assert_eq!(whole(&mut f, "log"), want);
    // Another change in between: walked again, and still right.
    change(&mut f, Change::Write("other", b"o")).unwrap();
    change(&mut f, Change::Append("log", b"end")).unwrap();
    want.extend_from_slice(b"end");
    assert_eq!(whole(&mut f, "log"), want);
    check_with_tools(&f, "fat32", &[("log", &want)]);
}

#[test]
fn folders_that_hold_the_root_or_a_folder_above_are_broken() {
    // Photos said to be at the root's own cluster.
    let mut d = fixture("fat32");
    let (lba, at) = dir_entry(&d, b"PHOTOS     ");
    let s0 = d.get(0);
    let root = u32_at(&s0, 44);
    d.put(lba, at + 20, &((root >> 16) as u16).to_le_bytes());
    d.put(lba, at + 26, &(root as u16).to_le_bytes());
    let mut f = Fat::mount(d).map_err(|e| e.1).unwrap();
    assert_eq!(f.find("Photos/Photos/x"), Err(Error::Broken));
    assert_eq!(f.find("Photos"), Err(Error::Broken));

    // A folder inside Photos said to be Photos itself.
    let mut f = mount("fat32");
    change(&mut f, Change::Folder("Photos/Inner")).unwrap();
    let mut d = f.disk().clone();
    let (lba, at) = dir_entry(&d, b"PHOTOS     ");
    let e = d.get(lba);
    let (hi, lo) = (u16_at(&e[at..], 20) as u16, u16_at(&e[at..], 26) as u16);
    let (lba, at) = dir_entry(&d, b"INNER~1    ");
    d.put(lba, at + 20, &hi.to_le_bytes());
    d.put(lba, at + 26, &lo.to_le_bytes());
    let mut f = Fat::mount(d).map_err(|e| e.1).unwrap();
    assert_eq!(f.find("Photos/Inner/summer 2026.txt"), Err(Error::Broken));
    assert_eq!(change(&mut f, Change::Delete("Photos/Inner/summer 2026.txt")), Err(Error::Broken));
    assert_eq!(f.find("Photos/summer 2026.txt").map(|e| e.size), Ok(7));
}

/// An empty FAT32 stick of `gib` GiB with 4 KiB clusters, and its layout.
fn empty(gib: u32) -> (Sparse, Layout) {
    let count = gib * 2 * 1024 * 1024;
    let mut d = Sparse { count: count as u64, sectors: BTreeMap::new(), reads: 0, writes: 0, broken: None, asked: 0, budget: None, shift: 0 };
    d.put(0, 0, &[0xEB, 0x58, 0x90]);
    d.put(0, 11, &512u16.to_le_bytes());
    d.put(0, 13, &[8, 32, 0, 2]);
    d.put(0, 32, &count.to_le_bytes());
    d.put(0, 36, &(count / 8 / 128 + 1).to_le_bytes());
    d.put(0, 44, &2u32.to_le_bytes());
    d.put(0, 48, &1u16.to_le_bytes());
    d.put(0, 510, &[0x55, 0xAA]);
    d.put(1, 0, &0x4161_5252u32.to_le_bytes());
    d.put(1, 484, &0x6141_7272u32.to_le_bytes());
    d.put(1, 492, &u32::MAX.to_le_bytes());
    let l = layout(&d.get(0), 0, count as u64).unwrap();
    for i in 0..2 {
        d.put(l.fat + i * l.fat_size as u64, 0, &[0x0FFF_FFF8u32, 0x0FFF_FFFF, 0x0FFF_FFFF].map(u32::to_le_bytes).concat());
    }
    (d, l)
}

#[test]
fn a_big_file_takes_and_gives_back_its_clusters_in_few_steps() {
    let mut f = Fat::mount(empty(8).0).map_err(|e| e.1).unwrap();
    let big = data(20 << 20, 3);
    change(&mut f, Change::Write("big.bin", &big)).unwrap();
    assert!(f.disk().asked < 600, "written in {} commands", f.disk().asked);
    f.disk_mut().asked = 0;
    assert!(whole(&mut f, "big.bin") == big);
    assert!(f.disk().asked < 100, "read in {} commands", f.disk().asked);
    // 5120 clusters are 41 sectors of each FAT. The stick answers so slowly
    // that finding them, then freeing them, are each all one look may cost.
    f.disk_mut().asked = 0;
    f.disk_mut().budget = Some(130);
    f.disk_mut().writes = 0;
    change(&mut f, Change::Delete("big.bin")).unwrap();
    assert!(f.disk().writes < 100, "{} writes", f.disk().writes);
    f.disk_mut().budget = None;
    assert_eq!(f.find("big.bin"), Err(Error::NotFound));
    assert_eq!(f.free_count(), f.l.clusters - 1, "all but the root free again");
    let (d, l) = (f.disk(), f.l);
    assert!((l.fat..l.fat + l.fat_size as u64).all(|s| d.get(s) == d.get(s + l.fat_size as u64)), "both FATs the same");
}

#[test]
fn a_free_cluster_is_found_on_a_full_stick() {
    // The first 40000 clusters are used: 313 sectors of the FAT, and one
    // look may cost 200.
    let (mut d, l) = empty(8);
    let used = [0x0FFF_FFFFu32.to_le_bytes(); 128].concat();
    for k in 1..313 {
        d.put(l.fat + k, 0, &used);
        d.put(l.fat + l.fat_size as u64 + k, 0, &used);
    }
    d.put(l.fat, 12, &used[12..]);
    d.budget = Some(200);
    let mut f = Fat::mount(d.clone()).map_err(|e| e.1).unwrap();
    assert_eq!(change(&mut f, Change::Write("a", b"hi")), Err(Error::Io));
    f.disk_mut().renew();
    assert_eq!(change(&mut f, Change::Write("a", b"hi")), Ok(()), "goes on from where it stopped");
    assert_eq!(whole(&mut f, "a"), b"hi");
    // The stick says where to look.
    d.put(1, 492, &(313 * 128u32 + 5).to_le_bytes());
    let mut f = Fat::mount(d).map_err(|e| e.1).unwrap();
    assert_eq!(change(&mut f, Change::Write("a", b"hi")), Ok(()));
    assert_eq!(f.find("a").unwrap().cluster, 313 * 128 + 5);
}

#[test]
fn any_part_of_a_file_in_pieces() {
    for (name, _) in ALL {
        let mut f = mount(name);
        for file in ["pieces.bin", "big.bin"] {
            let all = whole(&mut f, file);
            for from in (0..9000).step_by(263).chain([511, 512, 513, 1024, 2048, 4096]) {
                for len in [1, 511, 512, 513, 1000, 1024, 1536, 4095, 4096, 4097, 8192, 20000] {
                    let mut buf = vec![0; len];
                    let n = f.read(file, from as u32, &mut buf).unwrap();
                    assert!(buf[..n] == all[from.min(all.len())..(from + len).min(all.len())], "{name}: {file}: {from} {len}");
                    // From where that one stopped.
                    let m = f.read(file, (from + n) as u32, &mut buf).unwrap();
                    assert!(buf[..m] == all[(from + n).min(all.len())..(from + n + len).min(all.len())], "{name}: {file}: {from} {len} then");
                }
            }
        }
    }
}

#[test]
fn a_write_that_runs_out_of_time_gives_back_what_it_took() {
    // Free clusters come one by one between used ones: many commands.
    let (mut d, l) = empty(8);
    let mixed = [[0; 4], 0x0FFF_FFFFu32.to_le_bytes()].concat().repeat(64);
    for k in 1..=4 {
        d.put(l.fat + k, 0, &mixed);
        d.put(l.fat + l.fat_size as u64 + k, 0, &mixed);
    }
    d.put(1, 492, &128u32.to_le_bytes());
    let mut f = Fat::mount(d).map_err(|e| e.1).unwrap();
    let free = f.free_count();
    f.disk_mut().renew();
    f.disk_mut().budget = Some(200);
    assert_eq!(change(&mut f, Change::Write("big", &data(1 << 20, 3))), Err(Error::Io));
    f.disk_mut().budget = None;
    assert_eq!(f.free_count(), free);
}

/// Every file and folder's chain: whole, and no cluster in two of them.
/// How many clusters they are.
fn chains_apart(f: &mut Fat<Sparse>, what: &str) -> u32 {
    let mut seen = std::collections::BTreeSet::new();
    let mut folders = vec![String::new()];
    while let Some(at) = folders.pop() {
        for (n, folder) in names(f, &at) {
            let path = format!("{at}/{n}").trim_start_matches('/').to_string();
            let e = f.find(&path).unwrap();
            let mut c = Some(e.cluster).filter(|&c| c != 0);
            while let Some(k) = c {
                assert!(seen.insert(k), "{what}: cluster {k} of {path} is in two chains");
                assert_ne!(f.value(k).unwrap(), 0, "{what}: cluster {k} of {path} is free");
                c = f.next(k).unwrap();
            }
            if folder {
                folders.push(path);
            }
        }
    }
    seen.len() as u32
}

#[test]
fn a_change_cut_short_anywhere_gives_no_cluster_twice() {
    for (name, _) in ALL {
        let more = data(20_000, 5);
        let changes = [Change::Append("big.bin", &more), Change::Rename("big.bin", "other.bin"), Change::Rename("big.bin", "photos/other.bin")];
        for (k, c) in changes.iter().enumerate() {
            let mut done = false;
            for budget in 1..400 {
                let mut f = mount(name);
                let old = whole(&mut f, "big.bin");
                f.disk_mut().renew();
                f.disk_mut().budget = Some(budget);
                let r = change(&mut f, c.clone());
                f.disk_mut().renew();
                f.disk_mut().budget = None;
                let what = format!("{name}: change {k}, {budget} steps, {r:?}");
                let mut again = Fat::mount(f.disk().clone_sparse()).map_err(|(_, e)| e).unwrap();
                chains_apart(&mut again, &what);
                let now = ["big.bin", "other.bin", "photos/other.bin"].into_iter().find(|p| again.find(p).is_ok()).unwrap_or_else(|| panic!("{what}: gone"));
                assert!(whole(&mut again, now).starts_with(&old), "{what}");
                if r.is_ok() {
                    done = true;
                    break;
                }
            }
            assert!(done, "{name}: change {k} never ends");
        }
    }
}

/// A stick of 4096-byte blocks, whose table counts in them, with what the
/// PC's own `mkfs` makes of `mib` MiB; None without that tool.
fn wide_stick(mkfs: &str, args: &[&str], mib: u32, kind: u8) -> Option<Sparse> {
    let tool = tool(mkfs)?;
    let mut d = Sparse { count: (2048 + mib * 2048) as u64, shift: 3, ..Sparse::new(&[0; 4]) };
    let img = dump_from(&d, 2048, mkfs);
    let out = std::process::Command::new(tool).args(args).arg(&img).output().unwrap();
    assert!(out.status.success(), "{mkfs}: {}", String::from_utf8_lossy(&out.stderr));
    let bytes = std::fs::read(&img).unwrap();
    std::fs::remove_file(img).unwrap();
    for (lba, s) in (2048..).zip(bytes.chunks(SECTOR)).filter(|(_, s)| s.iter().any(|&b| b != 0)) {
        d.sectors.insert(lba, s.try_into().unwrap());
    }
    d.put(0, 446 + 4, &[kind]);
    d.put(0, 446 + 8, &256u32.to_le_bytes());
    d.put(0, 446 + 12, &(mib * 256).to_le_bytes());
    d.put(0, 510, &[0x55, 0xAA]);
    Some(d)
}

#[test]
fn sticks_of_4096_byte_blocks() {
    for (mib, bits, want) in [(40, "16", Kind::Fat16), (300, "32", Kind::Fat32)] {
        let Some(d) = wide_stick("mkfs.fat", &["-S", "4096", "-s", "1", "-F", bits], mib, 0x0C) else { return };
        let mut f = Fat::mount(d).map_err(|(_, e)| e).unwrap();
        assert_eq!(f.kind(), want);
        change(&mut f, Change::Folder("in")).unwrap();
        change(&mut f, Change::Write("in/a long name.txt", &big())).unwrap();
        assert_eq!(whole(&mut f, "in/a long name.txt"), big());
        let img = dump_from(f.disk(), 2048, "wide");
        let out = std::process::Command::new(tool("fsck.fat").unwrap()).arg("-n").arg(&img).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
        std::fs::remove_file(img).unwrap();
    }
}

#[test]
fn sector_sizes_that_lie() {
    let d = fixture("fat32");
    for size in [0u16, 1, 511, 513, 1024, 4096, 8192, 32768, 65535] {
        let mut s = d.get(0);
        s[11..13].copy_from_slice(&size.to_le_bytes());
        // It ends, and a volume larger than the disk is not believed.
        assert_eq!(layout(&s, 0, d.count), Err(Error::NotFat), "{size}");
    }
}

/// The volume from sector `first` of `d` on, in a GPT partition past 2 TiB.
fn far(d: &Sparse, first: u64) -> Sparse {
    const AT: u64 = 5 << 31;
    let mut sectors: BTreeMap<u64, [u8; SECTOR]> = d.sectors.range(first..).map(|(&lba, s)| (lba - first + AT, *s)).collect();
    let mut s = [0; SECTOR];
    (s[450], s[510], s[511]) = (0xEE, 0x55, 0xAA);
    sectors.insert(0, s);
    let mut h = [0; SECTOR];
    h[..8].copy_from_slice(b"EFI PART");
    (h[72], h[80], h[84]) = (2, 128, 128);
    sectors.insert(1, h);
    let mut e = [0; SECTOR];
    e[..16].copy_from_slice(&[0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7]);
    e[32..40].copy_from_slice(&AT.to_le_bytes());
    e[40..48].copy_from_slice(&(AT + d.count - first - 1).to_le_bytes());
    sectors.insert(2, e);
    Sparse { count: AT + d.count - first + 100, sectors, ..d.clone_sparse() }
}

#[test]
fn a_partition_past_2_tib() {
    for (name, _) in ALL {
        let near = fixture(name);
        let mut f = Fat::mount(far(&near, start(name) as u64)).map_err(|(_, e)| e).unwrap();
        let mut old = mount(name);
        assert_eq!(names(&mut f, "/"), names(&mut old, "/"), "{name}");
        for f in [&mut f, &mut old] {
            change(f, Change::Write("/new.bin", &big())).unwrap();
            assert!(whole(f, "/new.bin") == big());
        }
        // The same sectors written, that much further on.
        let moved = far(old.disk(), start(name) as u64);
        assert!(moved.sectors == f.disk().sectors, "{name}");
    }
}
