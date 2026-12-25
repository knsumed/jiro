//! Volumes made by the real mkfs.ext4 and changed by the real debugfs and
//! e2fsck (e2fsprogs; without it, only the fixtures are looked at), and
//! three a real Linux left with their last changes in the journal
//! (tools/make-ext4-fixtures.sh).

use super::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone)]
struct Image {
    bytes: Vec<u8>,
    /// Reads left; None: no limit.
    left: Option<u32>,
}

impl Sectors for Image {
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        assert!(!buf.is_empty() && buf.len() % SECTOR == 0);
        if let Some(n) = &mut self.left {
            *n = n.checked_sub(1).ok_or(())?;
        }
        let at = lba as usize * SECTOR;
        buf.copy_from_slice(self.bytes.get(at..at + buf.len()).ok_or(())?);
        Ok(())
    }

    fn write(&mut self, _: u64, _: &[u8]) -> Result<(), ()> {
        panic!("a write");
    }

    fn count(&self) -> u64 {
        (self.bytes.len() / SECTOR) as u64
    }
}

type Volume = Ext4<Image, Vec<u8>>;

fn mount(bytes: &[u8]) -> Result<Volume, Why> {
    Ext4::mount(Image { bytes: bytes.to_vec(), left: None }, |n| Some(vec![0; n]))
}

fn fixture(name: &str) -> Vec<u8> {
    let raw = std::fs::read(format!("{}/src/ext4/fixtures/{name}.sparse", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let mut out = vec![0; u32_at(&raw, 0) as usize * SECTOR];
    for rec in raw[4..].chunks_exact(4 + SECTOR) {
        out[u32_at(rec, 0) as usize * SECTOR..][..SECTOR].copy_from_slice(&rec[4..]);
    }
    out
}

/// A folder of this test's own, gone after it.
struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Temp {
        let p = std::env::temp_dir().join(format!("arcane-ext4-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Temp(p)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Runs one of e2fsprogs' programs; None when it is not installed.
fn run(name: &str, args: &[&str]) -> Option<(i32, String)> {
    let Some(p) = ["/usr/sbin", "/sbin"].iter().map(|d| Path::new(d).join(name)).find(|p| p.exists()) else {
        std::println!("skipped: no {name}");
        return None;
    };
    let out = Command::new(p).args(args).output().unwrap();
    Some((out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr)))
}

fn pattern(by: usize, n: usize) -> Vec<u8> {
    (0..n).map(|i| (i * by + i / 512) as u8).collect()
}

const LONG: &str = "a-target-longer-than-the-sixty-bytes-an-inode-has-room-for-itself-and-more.txt";

/// Puts in `dir` what each volume holds; the files as they must be read
/// (folders None), by path.
fn fill(dir: &Path) -> BTreeMap<String, Option<Vec<u8>>> {
    let mut want: BTreeMap<String, Option<Vec<u8>>> = BTreeMap::new();
    let mut folder = |p: &str| {
        std::fs::create_dir(dir.join(p)).unwrap();
        want.insert(p.into(), None);
    };
    for p in ["a", "a/b", "a/b/c", "a/b/c/deep", "many", "links"] {
        folder(p);
    }
    let mut file = |p: String, data: Vec<u8>| {
        std::fs::write(dir.join(&p), &data).unwrap();
        want.insert(p, Some(data));
    };
    file("hello.txt".into(), b"hello from ext4\n".to_vec());
    file("empty".into(), vec![]);
    file("inline-59".into(), pattern(3, 59));
    file("inline-60".into(), pattern(3, 60));
    file("inline-61".into(), pattern(3, 61));
    file("inline-130".into(), pattern(3, 130));
    file("inline-600".into(), pattern(3, 600));
    file("big.bin".into(), pattern(7, 700_001));
    file("été à Paris.txt".into(), b"summer\n".to_vec());
    file("n".repeat(255), b"long name\n".to_vec());
    file("a/b/c/deep/file.txt".into(), b"deep\n".to_vec());
    file("a/.hidden".into(), b"dot\n".to_vec());
    file(format!("a/{LONG}"), b"slow\n".to_vec());
    for i in 0..700 {
        file(format!("many/file number {i}"), format!("{i}\n").into_bytes());
    }
    // Holes, at its start and in it; and one between each two blocks, for a
    // tree of extents. (None at the end: mke2fs 1.47 makes such a file too
    // short on a volume with data in inodes; `large_files` has one.)
    let mut holes = vec![0; (2 << 20) + 200];
    holes[1 << 20..][..5000].copy_from_slice(&pattern(5, 5000));
    holes[(2 << 20) + 123..][..77].copy_from_slice(&pattern(11, 77));
    let mut comb = vec![0; 5996 * 1024];
    for k in (0..5996).step_by(8) {
        comb[k * 1024..][..4096].copy_from_slice(&pattern(k + 1, 4096));
    }
    for (p, data) in [("holes.bin", holes), ("comb.bin", comb)] {
        use std::os::unix::fs::FileExt;
        let f = std::fs::File::create(dir.join(p)).unwrap();
        f.set_len(data.len() as u64).unwrap();
        for (k, b) in data.chunks(4096).enumerate().filter(|(_, b)| b.iter().any(|&b| b != 0)) {
            f.write_all_at(b, k as u64 * 4096).unwrap();
        }
        want.insert(p.into(), Some(data));
    }
    // Links: the names that lead somewhere are read as what they lead to.
    let links = [
        ("fast", "../hello.txt", Some("hello.txt")),
        ("root", "/a/.hidden", Some("a/.hidden")),
        ("slow", &format!(".././a/b/../b/c/../../../a/{LONG}"), Some(&format!("a/{LONG}"))),
        ("again", "fast", Some("hello.txt")),
        ("out", "../../../../../hello.txt", Some("hello.txt")),
        ("nothing", "../not-there", None),
        ("self", "self", None),
        ("up", "..", None),
        ("folder", "../a/b", Some("a/b")),
    ];
    for (name, target, is) in links {
        std::os::unix::fs::symlink(target, dir.join("links").join(name)).unwrap();
        if let Some(is) = is {
            let under: Vec<_> = want.range(is.to_string()..).filter(|(p, _)| *p == is || p.starts_with(&format!("{is}/"))).map(|(p, d)| (p[is.len()..].to_string(), d.clone())).collect();
            for (rest, data) in under {
                want.insert(format!("links/{name}{rest}"), data);
            }
        }
    }
    assert!(Command::new("mkfifo").arg(dir.join("a/pipe")).status().unwrap().success());
    want.insert("lost+found".into(), None);
    want
}

/// Every file and folder of `v`, by path.
fn all(v: &mut Volume) -> Result<BTreeMap<String, Option<Vec<u8>>>, Error> {
    let mut out = BTreeMap::new();
    let mut todo = vec![String::new()];
    while let Some(dir) = todo.pop() {
        let mut names = Vec::new();
        v.list(&dir, &mut |n, folder| names.push((n.to_string(), folder)))?;
        for (n, folder) in names {
            let p = if dir.is_empty() { n } else { format!("{dir}/{n}") };
            let e = v.find(&p)?;
            assert_eq!(e.folder, folder, "{p}");
            if folder {
                assert!(out.insert(p.clone(), None).is_none(), "{p} twice");
                todo.push(p);
            } else {
                let data = whole(v, &p, 65536)?;
                assert_eq!(data.len(), e.size as usize, "{p}");
                assert!(out.insert(p.clone(), Some(data)).is_none(), "{p} twice");
            }
        }
    }
    Ok(out)
}

/// File `path`, read `step` bytes at a time.
fn whole(v: &mut Volume, path: &str, step: usize) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    let mut buf = vec![0xAA; step];
    loop {
        let n = v.read(path, out.len() as u32, &mut buf)?;
        if n == 0 {
            return Ok(out);
        }
        out.extend_from_slice(&buf[..n]);
    }
}

fn same(got: &BTreeMap<String, Option<Vec<u8>>>, want: &BTreeMap<String, Option<Vec<u8>>>, name: &str) {
    let names = |m: &BTreeMap<String, Option<Vec<u8>>>| m.keys().cloned().collect::<Vec<_>>();
    assert_eq!(names(got), names(want), "{name}");
    for (p, data) in want {
        assert!(got[p] == *data, "{name}: {p}");
    }
}

/// An image of `dir` made with `args`; None without e2fsprogs.
fn make(t: &Temp, dir: &Path, size: &str, args: &[&str]) -> Option<PathBuf> {
    let img = t.0.join("image");
    let _ = std::fs::remove_file(&img);
    let (i, d) = (img.to_str().unwrap(), dir.to_str().unwrap());
    let args: Vec<&str> = ["-q", "-F", "-d", d].iter().chain(args).copied().chain([i, size]).collect();
    let (code, said) = run("mke2fs", &args)?;
    assert_eq!(code, 0, "{args:?}: {said}");
    Some(img)
}

/// Each way to make a volume, and what it is.
const WAYS: &[(&str, &[&str])] = &[
    ("ext4", &["-t", "ext4", "-b", "4096"]),
    ("ext4", &["-t", "ext4", "-b", "1024"]),
    ("ext4", &["-t", "ext4", "-b", "2048", "-I", "1024", "-O", "inline_data"]),
    ("ext4", &["-t", "ext4", "-b", "4096", "-I", "256", "-O", "inline_data,^has_journal"]),
    ("ext4", &["-t", "ext4", "-b", "4096", "-I", "4096", "-N", "1024", "-O", "inline_data,ea_inode,large_dir,mmp,quota,project"]),
    ("ext4", &["-t", "ext4", "-b", "1024", "-O", "^64bit,^metadata_csum,uninit_bg"]),
    ("ext4", &["-t", "ext4", "-b", "1024", "-I", "128"]),
    ("ext4", &["-t", "ext4", "-b", "1024", "-g", "256", "-O", "meta_bg,^resize_inode"]),
    ("ext4", &["-t", "ext4", "-b", "1024", "-g", "256", "-O", "meta_bg,^resize_inode,^sparse_super,^64bit"]),
    ("ext4", &["-t", "ext4", "-b", "1024", "-g", "512", "-O", "^flex_bg,sparse_super2"]),
    ("ext4", &["-t", "ext4", "-b", "4096", "-O", "bigalloc,metadata_csum_seed", "-C", "16384"]),
    ("ext4", &["-t", "ext4", "-b", "4096", "-O", "^extents,^64bit"]),
    ("ext4", &["-t", "ext4", "-b", "4096", "-O", "casefold,encrypt,verity,orphan_file"]),
    ("ext3", &["-t", "ext3", "-b", "1024"]),
    ("ext3", &["-t", "ext3", "-b", "4096"]),
    ("ext2", &["-t", "ext2", "-b", "1024"]),
    ("ext2", &["-t", "ext2", "-b", "2048", "-O", "^filetype,^sparse_super,^dir_index,^resize_inode"]),
    ("ext2", &["-t", "ext2", "-r", "0", "-O", "none", "-I", "128"]),
];

#[test]
fn every_kind_of_volume_reads_as_it_was_made() {
    let t = Temp::new("ways");
    let dir = t.0.join("files");
    std::fs::create_dir(&dir).unwrap();
    let want = fill(&dir);
    for (kind, args) in WAYS {
        let name = args.join(" ");
        let Some(img) = make(&t, &dir, "48M", args) else { return };
        let mut v = mount(&std::fs::read(&img).unwrap()).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert_eq!(v.kind(), *kind, "{name}");
        same(&all(&mut v).unwrap(), &want, &name);
        for (p, step) in [("big.bin", 1000), ("comb.bin", 5555), ("inline-600", 7), ("holes.bin", 4096)] {
            assert!(Some(whole(&mut v, p, step).unwrap()) == want[p], "{name}: {p} by {step}");
        }
        // Folders as Linux keeps large ones: hash trees.
        let (code, said) = run("e2fsck", &["-fyD", img.to_str().unwrap()]).unwrap();
        assert!(code <= 1, "{name}: {said}");
        let mut v = mount(&std::fs::read(&img).unwrap()).unwrap();
        same(&all(&mut v).unwrap(), &want, &format!("{name}, folders by hash"));
    }
}

#[test]
fn paths_and_errors() {
    let t = Temp::new("paths");
    let dir = t.0.join("files");
    std::fs::create_dir(&dir).unwrap();
    fill(&dir);
    let Some(img) = make(&t, &dir, "48M", &["-t", "ext4"]) else { return };
    let mut v = mount(&std::fs::read(&img).unwrap()).unwrap();
    assert_eq!(v.find(""), Ok(Entry { folder: true, size: 0 }));
    assert_eq!(v.find("/a//b/"), Ok(Entry { folder: true, size: 0 }));
    assert_eq!(v.find("hello.txt"), Ok(Entry { folder: false, size: 16 }));
    assert_eq!(v.find("HELLO.TXT"), Err(Error::NotFound), "case counts");
    assert_eq!(v.find("hello.txt/x"), Err(Error::NotAFolder));
    assert_eq!(v.find("a/pipe"), Err(Error::NotFound));
    assert_eq!(v.find("links/nothing"), Err(Error::NotFound));
    assert_eq!(v.find("links/self"), Err(Error::Broken));
    assert_eq!(v.list("hello.txt", &mut |_, _| ()), Err(Error::NotAFolder));
    assert_eq!(v.read("a", 0, &mut [0; 9]), Err(Error::IsAFolder));
    assert_eq!(v.read("hello.txt", 16, &mut [0; 9]), Ok(0));
    assert_eq!(v.read("hello.txt", u32::MAX, &mut [0; 9]), Ok(0));
    assert_eq!(v.read("hello.txt", 0, &mut []), Ok(0));
    // A link up leads there, but is not named: a copy of `links` ends.
    assert_eq!(v.find("links/up/links/up/hello.txt").unwrap().size, 16);
    let mut names = Vec::new();
    v.list("links", &mut |n, _| names.push(n.to_string())).unwrap();
    names.sort();
    assert_eq!(names, ["again", "fast", "folder", "out", "root", "slow"]);
}

/// A file of more than 4 GiB is named, not read (what reads it could not
/// ask for its end), and a large hole costs nothing.
#[test]
fn large_files() {
    let t = Temp::new("large");
    let dir = t.0.join("files");
    std::fs::create_dir(&dir).unwrap();
    use std::os::unix::fs::FileExt;
    let f = std::fs::File::create(dir.join("large")).unwrap();
    f.set_len(5 << 30).unwrap();
    f.write_all_at(b"near the end", (4 << 30) - 100).unwrap();
    f.write_all_at(b"past it", (4 << 30) + 100).unwrap();
    let f = std::fs::File::create(dir.join("most")).unwrap();
    f.set_len(u32::MAX as u64).unwrap();
    f.write_all_at(b"near the end", (4 << 30) - 100).unwrap();
    for way in [&["-t", "ext4"][..], &["-t", "ext4", "-b", "1024"], &["-t", "ext2", "-b", "1024"], &["-t", "ext2", "-b", "4096"]] {
        let Some(img) = make(&t, &dir, "16M", way) else { return };
        let mut v = mount(&std::fs::read(&img).unwrap()).unwrap();
        assert_eq!(v.find("large"), Ok(Entry { folder: false, size: u32::MAX }));
        let mut buf = vec![1; 1 << 20];
        v.disk_mut().left = Some(40);
        for at in [0, 1 << 31, u32::MAX] {
            assert_eq!(v.read("large", at, &mut buf), Err(Error::Broken));
        }
        assert_eq!(v.find("most").unwrap().size, u32::MAX);
        assert_eq!(v.read("most", 1 << 31, &mut buf), Ok(buf.len()));
        assert!(buf.iter().all(|&b| b == 0));
        assert_eq!(v.read("most", u32::MAX - 99, &mut buf), Ok(99), "{way:?}");
        assert_eq!(&buf[..12], b"near the end");
        assert_eq!(v.read("most", u32::MAX, &mut buf), Ok(0));
    }
}

/// What the three volumes a Linux left mounted hold, with their journal.
#[test]
fn a_volume_taken_out_reads_from_its_journal() {
    let mut want: BTreeMap<String, Option<Vec<u8>>> = BTreeMap::new();
    for p in ["lost+found", "new", "old"] {
        want.insert(p.into(), None);
    }
    want.insert("changed.txt".into(), Some(b"the new words, longer\n".to_vec()));
    want.insert("new/here.txt".into(), Some(b"moves\n".to_vec()));
    want.insert("old/link".into(), Some(b"moves\n".to_vec()));
    want.insert("new/data.bin".into(), Some(pattern(9, 30000)));
    want.insert("new/magic.bin".into(), Some([&journal::MAGIC.to_be_bytes()[..], &pattern(3, 3000)].concat()));
    for i in 1..=60 {
        want.insert(format!("new/note-{i}.txt"), Some(format!("note {i}\n").into_bytes()));
    }
    for name in ["dirty-ordered", "dirty-journal", "dirty-nosum"] {
        let mut v = mount(&fixture(name)).unwrap();
        assert!(v.replay.is_some(), "{name}");
        same(&all(&mut v).unwrap(), &want, name);
        assert!(Some(whole(&mut v, "new/data.bin", 777).unwrap()) == want["new/data.bin"]);
        // Without it, the changes are not there.
        let mut old = fixture(name);
        old[SUPER + 0x60] &= !RECOVER as u8;
        let sum = crc(!0, &old[SUPER..SUPER + 0x3FC]);
        old[SUPER + 0x3FC..][..4].copy_from_slice(&sum.to_le_bytes());
        let mut v = mount(&old).unwrap();
        assert!(all(&mut v).map_or(true, |got| got != want), "{name}");
    }
}

/// A copy in the journal that is damaged is not read as good, also where
/// nothing but the journal's own checksum tells: a file's data.
#[test]
fn damaged_copies_in_a_journal_are_seen() {
    let mut image = fixture("dirty-journal");
    let mut v = mount(&image).unwrap();
    let (i, _) = v.look("new/data.bin").unwrap();
    let (b, _) = v.map(&i, 3).unwrap();
    let copy = v.replay.as_ref().unwrap().find(b).unwrap();
    image[copy.place as usize * v.l.bs as usize + 77] ^= 4;
    let mut v = mount(&image).unwrap();
    assert_eq!(whole(&mut v, "new/data.bin", 1024), Err(Error::Broken));
    assert!(whole(&mut v, "new/magic.bin", 1024).is_ok());
}

/// More finished transactions than one look may cost otherwise.
#[test]
fn a_journal_of_many_transactions() {
    let t = Temp::new("busy");
    let dir = t.0.join("files");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    let Some(img) = make(&t, &dir, "160M", &["-t", "ext4", "-b", "1024", "-J", "size=64"]) else { return };
    let i = img.to_str().unwrap();
    let (block, script) = (t.0.join("block"), t.0.join("cmds"));
    std::fs::write(&block, [0x55; 1024]).unwrap();
    // One no file has.
    let write = format!("jw -b 150000 {}\n", block.to_str().unwrap());
    std::fs::write(&script, format!("jo -c -v 3\n{}jc\n", write.repeat(17_000))).unwrap();
    run("debugfs", &["-w", "-f", script.to_str().unwrap(), i]).unwrap();
    let mut v = mount(&std::fs::read(&img).unwrap()).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(v.moved(150000));
    assert_eq!(whole(&mut v, "a.txt", 100).unwrap(), b"one\n");
}

/// Who may read what, for those who do not own it.
#[test]
fn what_is_open_to_all() {
    use std::os::unix::fs::PermissionsExt;
    let t = Temp::new("modes");
    let dir = t.0.join("files");
    for d in ["home/me/.ssh", "home/in", "etc"] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
    }
    for f in ["home/me/.ssh/key.pub", "home/in/note", "etc/shadow", "etc/fstab"] {
        std::fs::write(dir.join(f), "x\n").unwrap();
    }
    std::os::unix::fs::symlink("../home/me/.ssh/key.pub", dir.join("etc/link")).unwrap();
    for (p, mode) in [("", 0o755), ("home", 0o755), ("home/me", 0o755), ("home/me/.ssh", 0o700), ("home/me/.ssh/key.pub", 0o644), ("home/in", 0o711),
        ("home/in/note", 0o644), ("etc", 0o755), ("etc/shadow", 0o640), ("etc/fstab", 0o644)] {
        std::fs::set_permissions(dir.join(p), std::fs::Permissions::from_mode(mode)).unwrap();
    }
    let Some(img) = make(&t, &dir, "2M", &["-t", "ext4"]) else { return };
    let mut v = mount(&std::fs::read(&img).unwrap()).unwrap();
    for (p, open) in [("", true), ("home/me", true), ("home/me/.ssh", false), ("home/me/.ssh/key.pub", false), ("home/me/.ssh/../../in/note", false),
        ("home/in", false), ("home/in/note", true), ("etc/shadow", false), ("etc/fstab", true), ("etc/link", false)] {
        assert_eq!(v.open_to_all(p), Ok(open), "{p}");
        assert!(v.find(p).is_ok(), "{p}");
    }
}

/// A journal whose blocks are all one, that names a block and whose checksum
/// is wrong, does not keep jinxed at it: the sum is looked at once.
#[test]
fn a_journal_of_one_wrong_block_ends_soon() {
    const BS: usize = 4096;
    const LONG: u32 = 1 << 22;
    let t = Temp::new("loop");
    let dir = t.0.join("files");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("a"), pattern(3, 90_000)).unwrap();
    let Some(img) = make(&t, &dir, "32M", &["-t", "ext4", "-b", "4096", "-O", "^metadata_csum,^extents,^64bit"]) else { return };
    let (cmds, data) = (t.0.join("cmds"), t.0.join("data"));
    std::fs::write(&data, vec![0x55; BS]).unwrap();
    std::fs::write(&cmds, std::format!("jo -c -v 3\njw -b 5000 {}\njc\n", data.display())).unwrap();
    run("debugfs", &["-w", "-f", cmds.to_str().unwrap(), img.to_str().unwrap()]).unwrap();
    let mut b = std::fs::read(&img).unwrap();
    // Inode 8, whose map is made to lead to X only.
    let ino = u32_at(&b, BS + 8) as usize * BS + 7 * u16::from_le_bytes([b[SUPER + 0x58], b[SUPER + 0x59]]) as usize;
    let log = u32_at(&b, ino + 40) as usize * BS;
    assert_eq!(b[log..][..4], [0xC0, 0x3B, 0x39, 0x98]);
    let x = u32_at(&b, ino + 40 + 4);
    let maps = [x + 1, x + 2, x + 3];
    let mut to = x;
    for m in maps {
        b[m as usize * BS..][..BS].copy_from_slice(&to.to_le_bytes().repeat(BS / 4));
        to = m;
    }
    for (k, to) in [x; 11].into_iter().chain(maps).enumerate() {
        b[ino + 44 + 4 * k..][..4].copy_from_slice(&to.to_le_bytes());
    }
    b[ino + 4..][..4].fill(0);
    b[ino + 108..][..4].copy_from_slice(&((LONG as u64 * BS as u64 >> 32) as u32).to_le_bytes());
    // Its superblock: as long, from block 1, with checksums.
    b[log + 16..][..4].copy_from_slice(&LONG.to_be_bytes());
    b[log + 28..][..4].copy_from_slice(&1u32.to_be_bytes());
    b[log + 4..][..4].copy_from_slice(&4u32.to_be_bytes());
    b[log + 40..][..4].copy_from_slice(&0x10u32.to_be_bytes());
    b[log + 0xFC..][..4].fill(0);
    let sum = crc(!0, &b[log..][..SUPER]);
    b[log + 0xFC..][..4].copy_from_slice(&sum.to_be_bytes());
    // X: a descriptor of its first transaction, with one block.
    let seq: [u8; 4] = b[log + 24..][..4].try_into().unwrap();
    let d = &mut b[x as usize * BS..][..BS];
    d.fill(0);
    d[..4].copy_from_slice(&[0xC0, 0x3B, 0x39, 0x98]);
    d[7] = 1;
    d[8..12].copy_from_slice(&seq);
    d[12..20].copy_from_slice(&[0, 0, 0x13, 0x88, 0, 0, 0, 8]);
    let began = std::time::Instant::now();
    let said = mount(&b).map(|_| ());
    let took = began.elapsed();
    assert!(took.as_secs() < 3, "{took:?} {said:?}");
    // It was walked: not refused for its form.
    assert_eq!(said, Err(Why::Refused("it is damaged")));
}

/// Journals written by debugfs: what `after` holds that `before` does not,
/// as transactions.
#[test]
fn journals_made_by_debugfs() {
    let t = Temp::new("jbd");
    let dir = t.0.join("files");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    std::fs::write(dir.join("b.txt"), "to go\n").unwrap();
    std::fs::write(dir.join("new"), pattern(13, 9000)).unwrap();
    let path = |n: &str| t.0.join(n).to_str().unwrap().to_string();
    for (v3, args) in [(true, &["-t", "ext4", "-b", "1024"][..]), (false, &["-t", "ext3", "-b", "1024"]), (true, &["-t", "ext4", "-b", "4096"])] {
        let Some(img) = make(&t, &dir, "8M", args) else { return };
        let before = std::fs::read(&img).unwrap();
        let bs = 1024 << u32_at(&before, SUPER + 0x18);
        let debugfs = |cmds: &[String]| {
            let script = path("cmds");
            std::fs::write(&script, cmds.join("\n") + "\n").unwrap();
            run("debugfs", &["-w", "-f", &script, img.to_str().unwrap()]).unwrap().1
        };
        debugfs(&["mkdir sub".into(), "rm b.txt".into(), format!("write {} sub/copy", path("files/new"))]);
        let after = std::fs::read(&img).unwrap();
        let want = all(&mut mount(&after).unwrap()).unwrap();
        assert!(want.contains_key("sub/copy") && !want.contains_key("b.txt"));
        let changed: Vec<usize> = (0..before.len() / bs).filter(|b| before[b * bs..][..bs] != after[b * bs..][..bs]).collect();
        let list = |b: &[usize]| b.iter().map(|b| b.to_string()).collect::<Vec<_>>().join(",");
        let put = |name: &str, blocks: &[usize], of: &[u8]| {
            std::fs::write(path(name), blocks.iter().flat_map(|b| of[b * bs..][..bs].to_vec()).collect::<Vec<u8>>()).unwrap();
            format!("jw -b {} {}", list(blocks), path(name))
        };
        let junk = vec![0x55; before.len()];
        let open = if v3 { "jo -c -v 3" } else { "jo" }.to_string();
        let journal = |cmds: &[String]| {
            std::fs::write(&img, &before).unwrap();
            let said = debugfs(&[&[open.clone()], cmds, &["jc".into()]].concat());
            assert!(!said.contains("rror") && !said.contains("hile"), "{said}");
            let image = std::fs::read(&img).unwrap();
            assert!(image[SUPER + 0x60] & RECOVER as u8 != 0, "{said}");
            image
        };
        let last = *changed.last().unwrap();
        let half = changed.len() / 2;
        let name = args.join(" ");
        // In one transaction, in two, a block written twice, and an
        // unfinished one after.
        let whole = put("whole", &changed, &after);
        for (k, cmds) in [
            vec![whole.clone()],
            vec![put("first", &changed[..half], &after), put("second", &changed[half..], &after)],
            vec![put("junk", &changed, &junk), whole.clone()],
            vec![whole.clone(), put("cut", &changed, &junk).replacen("jw", "jw -c", 1)],
        ].iter().enumerate() {
            let image = journal(cmds);
            let mut v = mount(&image).unwrap_or_else(|e| panic!("{name} {k}: {e:?}"));
            same(&all(&mut v).unwrap(), &want, &format!("{name}, journal {k}"));
            // e2fsck says the same.
            let (code, said) = run("e2fsck", &["-E", "journal_only", "-y", img.to_str().unwrap()]).unwrap();
            assert!(code <= 1, "{said}");
            same(&all(&mut mount(&std::fs::read(&img).unwrap()).unwrap()).unwrap(), &want, &name);
        }
        // Revoked after, or with it: the block on the disk is the good one.
        let image = journal(&[put("junk", &changed, &junk), format!("jw -r {} /dev/null", list(&changed))]);
        let mut v = mount(&image).unwrap();
        assert!(!v.moved(last as u32));
        assert!(all(&mut v).unwrap().contains_key("b.txt"), "{name}: as before");
        let image = journal(&[format!("jw -r {} /dev/null", list(&changed)), whole.clone()]);
        same(&all(&mut mount(&image).unwrap()).unwrap(), &want, &format!("{name}, revoked before"));
        // One finished, but its list is damaged: not read as if nothing
        // had been.
        if v3 {
            let mut image = journal(&[whole.clone()]);
            let mut found = 0;
            for b in image.chunks_exact_mut(bs) {
                if b[..8] == [0xC0, 0x3B, 0x39, 0x98, 0, 0, 0, 1] {
                    b[13] ^= 0x40;
                    found += 1;
                }
            }
            assert!(found > 0);
            assert_eq!(mount(&image).err(), Some(Why::Refused("it is damaged")));
        }
    }
}

fn plain(t: &Temp, args: &[&str]) -> Option<Vec<u8>> {
    let dir = t.0.join("files");
    std::fs::create_dir_all(dir.join("folder")).unwrap();
    std::fs::write(dir.join("hello.txt"), "hello\n").unwrap();
    std::fs::write(dir.join("folder/data"), pattern(7, 50000)).unwrap();
    for i in 0..60 {
        std::fs::write(dir.join(format!("folder/{i}-with-a-long-name-to-fill-blocks")), "x").unwrap();
    }
    let _ = std::os::unix::fs::symlink("../hello.txt", dir.join("folder/link"));
    make(t, &dir, "1M", args).map(|p| std::fs::read(p).unwrap())
}

#[test]
fn what_jinxed_cannot_read_is_refused() {
    let t = Temp::new("refused");
    assert_eq!(mount(&[0; 512]).err(), Some(Why::NotExt4));
    assert_eq!(mount(&[0; 65536]).err(), Some(Why::NotExt4));
    let Some(image) = plain(&t, &["-t", "ext4", "-b", "1024", "-O", "^metadata_csum,^has_journal"]) else { return };
    let with = |at: usize, v: &[u8]| {
        let mut i = image.clone();
        i[SUPER + at..][..v.len()].copy_from_slice(v);
        mount(&i).err()
    };
    let damaged = Some(Why::Refused("its superblock is damaged"));
    assert_eq!(with(0, &[]), None);
    assert_eq!(with(0x38, &[0]), Some(Why::NotExt4));
    // Compressed, a feature not made yet, another volume's journal.
    assert_eq!(with(0x60, &[0xC3]), Some(Why::Refused("it uses a feature jinxed does not know")));
    assert_eq!(with(0x63, &[1]), Some(Why::Refused("it uses a feature jinxed does not know")));
    assert_eq!(with(0x60, &[8]), Some(Why::Refused("it is another volume's journal")));
    assert_eq!(with(0x18, &[6]), Some(Why::Refused("its blocks are larger than 4 KiB")));
    assert_eq!(with(0x60, &[0xC6]), Some(Why::Refused("it was not unmounted, and its journal is on another disk")));
    assert_eq!(with(4, &[1, 4]), Some(Why::Refused("it is larger than its partition")));
    assert_eq!(with(0x150, &[1]), Some(Why::Refused("it is larger than its partition")));
    for at in [0x20, 0x28, 0x58, 0xFE] {
        assert_eq!(with(at, &[0; 4]), damaged, "{at:#x}");
        with(at, &[0xFF; 4]);
    }
    assert_eq!(with(0x58, &[0, 8]), damaged, "an inode larger than a block");
    let take = Ext4::<_, Vec<u8>>::mount(Image { bytes: image.clone(), left: None }, |_| None);
    assert_eq!(take.err(), Some(Why::Refused("there is too little memory for it")));
    let io = Ext4::mount(Image { bytes: image, left: Some(2) }, |n| Some(vec![0; n]));
    assert_eq!(io.err(), Some(Why::Io));
    // Checksums.
    let mut sums = plain(&t, &["-t", "ext4", "-b", "1024", "-O", "^has_journal"]).unwrap();
    sums[SUPER + 0x79] ^= 1;
    assert_eq!(mount(&sums).err(), Some(Why::Refused("the checksum of its superblock is wrong")));
}

/// Goes through a volume as programs do, whatever it answers.
fn stir(v: &mut Volume) {
    let mut todo = vec![String::new()];
    let mut looked = 0;
    while let Some(dir) = todo.pop() {
        let mut names = Vec::new();
        let _ = v.list(&dir, &mut |n, folder| names.push((n.to_string(), folder)));
        names.truncate(100);
        for (n, folder) in names {
            looked += 1;
            if looked > 400 {
                return;
            }
            let p = format!("{dir}/{n}");
            let size = v.find(&p).map_or(0, |e| e.size);
            let mut buf = [0; 3000];
            for at in [0, size / 2, size.saturating_sub(9), u32::MAX - 1] {
                let _ = v.read(&p, at, &mut buf);
            }
            if folder && p.len() < 200 {
                todo.push(p);
            }
        }
    }
}

/// Damaged volumes: errors at worst; and where there are checksums, never
/// a wrong name.
#[test]
fn damage_is_never_worse_than_an_error() {
    let t = Temp::new("damage");
    let mut seed = 0x1234_5678_9ABC_DEFFu64;
    let mut random = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let mut images = vec![(true, fixture("dirty-ordered")), (true, fixture("dirty-journal")), (false, fixture("dirty-nosum"))];
    for (sums, args) in [
        (true, &["-t", "ext4", "-b", "1024", "-N", "128", "-O", "^has_journal"][..]),
        (false, &["-t", "ext4", "-b", "1024", "-N", "128", "-O", "^has_journal,^metadata_csum"]),
        (false, &["-t", "ext4", "-b", "1024", "-N", "128", "-O", "^has_journal,^metadata_csum,inline_data"]),
        (false, &["-t", "ext2", "-b", "1024", "-N", "128"]),
        (false, &["-t", "ext4", "-b", "1024", "-g", "256", "-N", "128", "-O", "^has_journal,^metadata_csum,meta_bg,^resize_inode"]),
    ] {
        images.extend(plain(&t, args).map(|i| (sums, i)));
    }
    let began = std::time::Instant::now();
    for (sums, image) in images {
        // Only blocks with something in them are worth changing.
        let full: Vec<usize> = (0..image.len() / 64).filter(|k| image[k * 64..][..64].iter().any(|&b| b != 0)).collect();
        let mut names = BTreeMap::new();
        for (p, d) in all(&mut mount(&image).unwrap()).unwrap() {
            names.insert(p, d.is_none());
        }
        for round in 0..400 {
            let mut bad = image.clone();
            for _ in 0..[1, 4, 30][round % 3] {
                let at = full[random(full.len())] * 64 + random(64);
                bad[at] = if round % 2 == 0 { bad[at] ^ 1 << random(8) } else { [0, 0xFF, 0x7F, random(256) as u8][random(4)] };
            }
            let Ok(mut v) = mount(&bad) else { continue };
            stir(&mut v);
            // One flipped bit is always seen; dirty volumes may lose their
            // last transactions.
            if sums && round % 6 == 0 && v.replay.is_none() {
                for dir in ["", "folder"] {
                    let _ = v.list(dir, &mut |n, folder| {
                        let p = if dir.is_empty() { n.to_string() } else { format!("{dir}/{n}") };
                        assert_eq!(names.get(&p), Some(&folder), "{p}");
                    });
                }
            }
        }
    }
    assert!(began.elapsed().as_secs() < 600, "a look went on for too long");
}

/// A journal's blocks are found again, however many; ones chosen to be in
/// each other's way are refused, not looked for one by one.
#[test]
fn the_table_of_a_journal() {
    let n = 50_000;
    let mut r = Replay { table: vec![0u8; 2 * n * 16], seed: None };
    for b in 0..n as u32 {
        r.add(1000 + b, 7, 1 + b, 0).unwrap();
    }
    assert!((0..n as u32).all(|b| r.find(1000 + b).is_some_and(|c| c.place == 1 + b && !c.escaped)));
    assert!(r.find(999).is_none() && r.find(1000 + n as u32).is_none());
    // The same place first for each: the hash is a multiplication by an odd
    // number, which can be undone.
    let back = (0..5).fold(0x9E37_79B1u32, |x, _| x.wrapping_mul(2u32.wrapping_sub(0x9E37_79B1u32.wrapping_mul(x))));
    let mut r = Replay { table: vec![0u8; 2 * n * 16], seed: None };
    let r = (0..n as u32 / 4).map(|h| h.wrapping_mul(back)).filter(|b| *b < 1 << 31).try_for_each(|b| r.add(b, 7, 1, 0));
    assert_eq!(r, Err(Error::Broken));
}

/// Trees and folders that loop or are too large end.
#[test]
fn what_never_ends_is_cut() {
    let t = Temp::new("loops");
    let Some(image) = plain(&t, &["-t", "ext2", "-b", "1024", "-N", "128"]) else { return };
    let v = mount(&image).unwrap();
    let table = u32_at(&image, 2 * 1024 + 8) as usize * 1024;
    let root = table + v.l.inode_size as usize;
    // The root folder: 4 GiB, each block of it the same one, through
    // pointers that point at themselves.
    let mut bad = image.clone();
    bad[root + 4..root + 8].copy_from_slice(&[0xFF; 4]);
    let first: [u8; 4] = bad[root + 0x28..root + 0x2C].try_into().unwrap();
    let own = 900u32;
    for k in 0..15 {
        bad[root + 0x28 + 4 * k..][..4].copy_from_slice(&if k < 12 { first } else { own.to_le_bytes() });
    }
    let own_at = own as usize * 1024;
    for p in bad[own_at..own_at + 1024].chunks_exact_mut(4) {
        p.copy_from_slice(&own.to_le_bytes());
    }
    let mut v = mount(&bad).unwrap();
    assert!(v.list("", &mut |_, _| ()).is_err());
    assert!(v.find("not-there").is_err());
}

#[test]
fn checksums_are_crc32c() {
    // The check value of CRC-32C, inverted at the end as there.
    assert_eq!(!crc(!0, b"123456789"), 0xE306_9283);
}

#[test]
fn extents_are_checked() {
    let node = |n: u16, max: u16, depth: u16, e: &[[u16; 6]]| {
        let mut b = [0u8; 60];
        for (to, v) in b.chunks_exact_mut(2).zip([0xF30A, n, max, depth, 0, 0].iter().chain(e.iter().flatten())) {
            to.copy_from_slice(&v.to_le_bytes());
        }
        b
    };
    let at = |b: &[u8], l| match extent(b, l, 1 << 32, None) {
        Ok(Step::At(b, n)) => (b, n),
        Ok(Step::Hole(n)) => (0, n),
        Ok(Step::Down(b, ..)) => (b, 0),
        Err(_) => (0, 0),
    };
    // Blocks 10 to 13 at 500, 20 to 29 kept but not written.
    let b = node(2, 4, 0, &[[10, 0, 4, 0, 500, 0], [20, 0, 32778, 0, 600, 0]]);
    assert_eq!([0, 10, 13, 14, 20, 29, 30].map(|l| at(&b, l)), [(0, 10), (500, 4), (503, 1), (0, 6), (0, 10), (0, 1), (0, u32::MAX - 29)]);
    assert_eq!(at(&b, u32::MAX), (0, 1));
    // More entries than room, more room than the block, too deep.
    for b in [node(3, 2, 0, &[]), node(1, 5, 0, &[]), node(1, 4, 6, &[])] {
        assert_eq!(at(&b, 0), (0, 0));
    }
    assert!(extent(&node(1, 4, 1, &[]), 0, 1 << 32, Some(0)).is_err(), "a node that is its own parent");
}
