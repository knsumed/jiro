//! What Linux programs were told or asked about files that jfs does not
//! keep: when they were read, written and changed, their mode and their
//! inode number. jinxed
//! keeps it in memory, by path, until it stops.
//!
//! shortcut: a file whose entry is not here (made before this start, or
//! pushed out by `MAX` later ones) shows the time arcane started and the mode
//! its place gives it; keep both on the disk once a jfs line can hold them.

use crate::fs::{is_within, Path};

use super::opens::moved;

pub const MAX: usize = 16384;
const NOW: u64 = 0x3fff_ffff;
const OMIT: u64 = 0x3fff_fffe;

/// Times in ns since 1970.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Attr {
    pub atime: u64,
    pub mtime: u64,
    pub ctime: u64,
    /// The mode's low 12 bits, if a program gave it.
    pub mode: Option<u16>,
    /// Its inode number: goes with it to another name.
    pub ino: u32,
}

struct Entry {
    /// The next one in its bucket, plus one.
    next: u16,
    used: bool,
    attr: Attr,
    path: Path,
}

/// All-zeros is an empty table (5 MiB: in frames of its own).
pub struct Attrs {
    /// The first entry of each bucket, plus one.
    heads: [u16; MAX],
    all: [Entry; MAX],
    /// Where the next new entry goes: the oldest, once all are taken.
    hand: usize,
    /// How many files `fresh` gave a number.
    made: u32,
}

fn hash(path: &str) -> u32 {
    let h = path.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
    (h ^ h >> 32) as u32
}

fn bucket(path: &str) -> usize {
    hash(path) as usize % MAX
}

/// The inode number of a file no program made or moved since the start, in
/// 32 bits (i386 programs' `stat` refuses larger ones with EOVERFLOW).
/// Always odd: `fresh` gives even ones.
pub fn ino(path: &str) -> u32 {
    hash(path) | 1
}

impl Attrs {
    fn find(&self, path: &str) -> Option<usize> {
        let mut at = self.heads[bucket(path)] as usize;
        while at != 0 {
            let e = &self.all[at - 1];
            if e.path.as_str() == path {
                return Some(at - 1);
            }
            at = e.next as usize;
        }
        None
    }

    pub fn get(&self, path: &str) -> Option<&Attr> {
        self.find(path).map(|i| &self.all[i].attr)
    }

    fn unlink(&mut self, i: usize) {
        let next = self.all[i].next;
        let b = bucket(self.all[i].path.as_str());
        let mut at = self.heads[b] as usize;
        if at == i + 1 {
            self.heads[b] = next;
        } else {
            while at != 0 && self.all[at - 1].next as usize != i + 1 {
                at = self.all[at - 1].next as usize;
            }
            if at != 0 {
                self.all[at - 1].next = next;
            }
        }
        self.all[i].used = false;
    }

    fn link(&mut self, i: usize, path: &Path) {
        let b = bucket(path.as_str());
        self.all[i].path = *path;
        self.all[i].used = true;
        self.all[i].next = self.heads[b];
        self.heads[b] = i as u16 + 1;
    }

    /// The entry of `path`, made now if it has none (all times `new`).
    pub fn entry(&mut self, path: &Path, new: u64) -> &mut Attr {
        let i = self.find(path.as_str()).unwrap_or_else(|| {
            let i = self.hand;
            self.hand = (i + 1) % MAX;
            if self.all[i].used {
                self.unlink(i);
            }
            self.link(i, path);
            self.all[i].attr = Attr { atime: new, mtime: new, ctime: new, mode: None, ino: ino(path.as_str()) };
            i
        });
        &mut self.all[i].attr
    }

    /// The entry of `path`, a file just made: if new, with a number no file
    /// had, for the one of this name before may still be open (musl knows
    /// semaphores by it).
    pub fn fresh(&mut self, path: &Path, new: u64) -> &mut Attr {
        if self.find(path.as_str()).is_none() {
            self.made = self.made.wrapping_add(1);
            // Above what pipes, sockets and the like have.
            let ino = (0x10000 + (self.made as u64 * 2) % 0xfffe_0000) as u32;
            self.entry(path, new).ino = ino;
        }
        self.entry(path, new)
    }

    pub fn remove(&mut self, path: &str) {
        if let Some(i) = self.find(path) {
            self.unlink(i);
        }
    }

    /// `from` is `to` now, with what is in it if it is a folder.
    pub fn rename(&mut self, from: &Path, to: &Path, folder: bool) {
        self.remove(to.as_str());
        if !folder {
            if let Some(i) = self.find(from.as_str()) {
                self.unlink(i);
                self.link(i, to);
            }
            return;
        }
        for i in 0..MAX {
            if !self.all[i].used || !is_within(self.all[i].path.as_str(), from.as_str()) {
                continue;
            }
            let new = moved(&self.all[i].path, from, to);
            self.unlink(i);
            if let Some(p) = new {
                self.link(i, &p);
            }
        }
    }
}

/// `utimensat`'s two `timespec`s (`None`: both now), at `now`: the new
/// access and write times (`None`: left as it is).
pub fn times(b: Option<&[u8; 32]>, now: u64) -> Option<[Option<u64>; 2]> {
    let Some(b) = b else { return Some([Some(now); 2]) };
    let mut out = [None; 2];
    for (k, t) in out.iter_mut().enumerate() {
        let s = i64::from_le_bytes(b[k * 16..k * 16 + 8].try_into().unwrap());
        let ns = u64::from_le_bytes(b[k * 16 + 8..k * 16 + 16].try_into().unwrap());
        *t = match ns {
            NOW => Some(now),
            OMIT => None,
            // Before 1970 there is nothing: such a file is as old as can be.
            0..1_000_000_000 => Some((s.max(0) as u64).saturating_mul(1_000_000_000).saturating_add(ns)),
            _ => return None,
        };
    }
    Some(out)
}

fn put(b: &mut [u8], at: usize, ns: u64) {
    b[at..at + 8].copy_from_slice(&(ns / 1_000_000_000).to_le_bytes());
    b[at + 8..at + 16].copy_from_slice(&(ns % 1_000_000_000).to_le_bytes());
}

/// Puts what is known of a file in its `struct stat`.
pub fn in_stat(b: &mut [u8; 144], a: &Attr) {
    if let Some(m) = a.mode {
        let was = u32::from_le_bytes(b[24..28].try_into().unwrap());
        b[24..28].copy_from_slice(&(was & !0o7777 | m as u32).to_le_bytes());
    }
    for (at, t) in [(72, a.atime), (88, a.mtime), (104, a.ctime)] {
        put(b, at, t);
    }
}

/// The same in a `struct statx` (its times end with 32 bits of ns, which
/// the 8 bytes of `put` fill with the padding after them).
pub fn in_statx(b: &mut [u8; 256], a: &Attr) {
    if let Some(m) = a.mode {
        let was = u16::from_le_bytes([b[28], b[29]]);
        b[28..30].copy_from_slice(&(was & !0o7777 | m).to_le_bytes());
    }
    // Access, change and write: a birth time is not kept (`stx_mask`).
    for (at, t) in [(64, a.atime), (96, a.ctime), (112, a.mtime)] {
        put(b, at, t);
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::boxed::Box;
    use std::format;

    fn table() -> Box<Attrs> {
        // SAFETY: zeros are an empty table (`Path` is bytes and a length).
        unsafe { Box::new_zeroed().assume_init() }
    }

    fn p(s: &str) -> Path {
        Path::from_str(s).unwrap()
    }

    #[test]
    fn kept_by_path_moved_and_forgotten() {
        let mut t = table();
        assert_eq!(t.get("/a"), None);
        t.entry(&p("/d/a"), 5).mode = Some(0o640);
        t.entry(&p("/d/e/b"), 6).mtime = 7;
        t.entry(&p("/db"), 8);
        assert_eq!(t.entry(&p("/d/a"), 9).atime, 5, "found again, not made again");
        t.entry(&p("/x"), 1);
        t.rename(&p("/d/a"), &p("/x"), false);
        assert_eq!((t.get("/d/a"), t.get("/x").unwrap().mode), (None, Some(0o640)));
        t.rename(&p("/d"), &p("/f"), true);
        assert_eq!(t.get("/f/e/b").unwrap().mtime, 7);
        assert!(t.get("/d/e/b").is_none() && t.get("/db").is_some(), "/db is not in /d");
        t.remove("/f/e/b");
        assert_eq!(t.get("/f/e/b"), None);
    }

    #[test]
    fn the_oldest_goes_when_it_is_full() {
        let mut t = table();
        for i in 0..MAX as u64 + 10 {
            t.entry(&p(&format!("/f{i}")), i);
        }
        for i in 0..MAX as u64 + 10 {
            assert_eq!(t.get(&format!("/f{i}")).map(|a| a.mtime), (i >= 10).then_some(i));
        }
        // Every bucket still ends (none names an entry twice).
        for i in 0..MAX as u64 + 10 {
            t.remove(&format!("/f{i}"));
        }
        assert!(t.heads.iter().all(|h| *h == 0) && t.all.iter().all(|e| !e.used));
    }

    #[test]
    fn numbers_go_with_the_file() {
        let mut t = table();
        let (a, b) = (p("/shm/tmp"), p("/shm/a"));
        let first = t.fresh(&a, 1).ino;
        assert_eq!((t.fresh(&a, 2).ino, first % 2), (first, 0));
        t.rename(&a, &b, false);
        assert_eq!(t.get("/shm/a").unwrap().ino, first);
        assert!(![first, ino("/shm/tmp")].contains(&t.fresh(&a, 3).ino), "the same name, another file");
        assert_eq!(t.entry(&p("/old"), 4).ino, ino("/old"));
        t.made = u32::MAX;
        assert!(t.fresh(&p("/last"), 5).ino >= 0x10000);
    }

    #[test]
    fn times_as_utimensat_takes_them() {
        let spec = |v: [i64; 4]| -> [u8; 32] { core::array::from_fn(|i| v[i / 8].to_le_bytes()[i % 8]) };
        assert_eq!(times(None, 9), Some([Some(9), Some(9)]));
        assert_eq!(times(Some(&spec([1, 2, 3, OMIT as i64])), 9), Some([Some(1_000_000_002), None]));
        assert_eq!(times(Some(&spec([1, NOW as i64, -5, 0])), 9), Some([Some(9), Some(0)]));
        assert_eq!(times(Some(&spec([1, 1_000_000_000, 0, 0])), 9), None);
        assert_eq!(times(Some(&spec([0, -1, 0, 0])), 9), None);
        assert_eq!(times(Some(&spec([i64::MAX, 0, 0, 0])), 9), Some([Some(u64::MAX), Some(0)]), "no overflow");
    }

    #[test]
    fn stat_shows_them() {
        let a = Attr { atime: 1_000_000_002, mtime: 3_000_000_004, ctime: 5_000_000_006, mode: Some(0o4750), ino: 1 };
        let mut b = [0u8; 144];
        b[24..28].copy_from_slice(&0o100700u32.to_le_bytes());
        in_stat(&mut b, &a);
        assert_eq!(u32::from_le_bytes(b[24..28].try_into().unwrap()), 0o104750);
        assert_eq!((b[72], b[80], b[88], b[96], b[104], b[112]), (1, 2, 3, 4, 5, 6));
        let mut x = [0u8; 256];
        x[28..30].copy_from_slice(&0o100700u16.to_le_bytes());
        in_statx(&mut x, &a);
        assert_eq!((x[64], x[72], x[96], x[104], x[112], x[120]), (1, 2, 5, 6, 3, 4));
        assert_eq!(u16::from_le_bytes([x[28], x[29]]), 0o104750);
    }
}
