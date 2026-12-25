//! `inotify`: the files and folders programs watch, and the events waiting
//! for each of their lists. jinxed watches names, not what they name: a file
//! deleted and made again is a new one, and its watch is gone, as on Linux.
//!
//! Not told: a file opened, read, or closed without a change.

use crate::fs::same_path;
use super::abi::{EINVAL, ENOSPC};
use super::opens::moved;
use crate::fs::Path;

/// Lists (`inotify_init`) at once.
pub const LISTS: usize = 16;
/// Watches at once, all lists together.
pub const WATCHES: usize = 512;
const QUEUE: usize = 4096;
/// An event without a name.
const HEAD: usize = 16;
/// The most events a list holds.
pub const EVENTS: usize = QUEUE / HEAD;

const MODIFY: u32 = 0x2;
const ATTRIB: u32 = 0x4;
const CLOSE_WRITE: u32 = 0x8;
const MOVED_FROM: u32 = 0x40;
const MOVED_TO: u32 = 0x80;
const CREATE: u32 = 0x100;
const DELETE: u32 = 0x200;
const DELETE_SELF: u32 = 0x400;
const MOVE_SELF: u32 = 0x800;
const ALL: u32 = 0xfff;
const Q_OVERFLOW: u32 = 0x4000;
const IGNORED: u32 = 0x8000;
pub const ONLYDIR: u32 = 0x100_0000;
pub const DONT_FOLLOW: u32 = 0x200_0000;
const MASK_ADD: u32 = 0x2000_0000;
const ISDIR: u32 = 0x4000_0000;
const ONESHOT: u32 = 0x8000_0000;

/// What happened to a file or folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Did<'a> {
    Made { folder: bool },
    Wrote,
    /// Its mode or its times are others.
    Attributes,
    /// Whoever wrote it is done.
    Closed,
    Deleted { folder: bool },
    /// It has this name now.
    Renamed { to: &'a str, folder: bool },
}

#[derive(Clone, Copy)]
struct Watch {
    /// The list's number plus one; 0: free.
    list: u8,
    wd: i32,
    mask: u32,
    path: Path,
}

#[derive(Clone, Copy)]
struct List {
    used: bool,
    gen: u16,
    wd: i32,
    /// Bytes of events waiting, and where the last one starts.
    len: usize,
    last: usize,
    queue: [u8; QUEUE],
}

/// All-zeros is an empty table.
pub struct Table {
    watches: [Watch; WATCHES],
    lists: [List; LISTS],
    cookie: u32,
}

impl List {
    fn push(&mut self, wd: i32, mask: u32, cookie: u32, name: &str) {
        // The name ends with at least one 0, and the event on 16 bytes.
        let named = if name.is_empty() { 0 } else { (name.len() + 1).next_multiple_of(HEAD) };
        let mut e = [0u8; HEAD + crate::fs::MAX_PATH + 1 + HEAD];
        e[..4].copy_from_slice(&wd.to_le_bytes());
        e[4..8].copy_from_slice(&mask.to_le_bytes());
        e[8..12].copy_from_slice(&cookie.to_le_bytes());
        e[12..16].copy_from_slice(&(named as u32).to_le_bytes());
        e[HEAD..HEAD + name.len()].copy_from_slice(name.as_bytes());
        let e = &e[..HEAD + named];
        // The same again, not read yet: told once.
        if self.len > 0 && self.queue[self.last..self.len] == *e {
            return;
        }
        // Room is always left to say that events were lost.
        if self.len + e.len() > QUEUE - HEAD {
            if self.queue[self.last + 4..self.last + 8] != Q_OVERFLOW.to_le_bytes() {
                self.last = self.len;
                self.queue[self.len..self.len + HEAD].fill(0);
                self.queue[self.len..self.len + 4].fill(0xff);
                self.queue[self.len + 4..self.len + 8].copy_from_slice(&Q_OVERFLOW.to_le_bytes());
                self.len += HEAD;
            }
            return;
        }
        self.last = self.len;
        self.queue[self.len..self.len + e.len()].copy_from_slice(e);
        self.len += e.len();
    }
}

fn split(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some(("", name)) => ("/", name),
        Some(r) => r,
        None => (path, ""),
    }
}

impl Table {
    pub fn open(&mut self) -> Option<(u8, u16)> {
        let i = self.lists.iter().position(|l| !l.used)?;
        let l = &mut self.lists[i];
        l.used = true;
        l.gen = l.gen.wrapping_add(1);
        (l.wd, l.len, l.last) = (0, 0, 0);
        Some((i as u8, l.gen))
    }

    pub fn close(&mut self, id: usize) {
        self.lists[id].used = false;
        for w in self.watches.iter_mut().filter(|w| w.list as usize == id + 1) {
            w.list = 0;
        }
    }

    pub fn gen_of(&self, id: u8) -> Option<u16> {
        self.lists.get(id as usize).filter(|l| l.used).map(|l| l.gen)
    }

    pub fn any(&self) -> bool {
        self.watches.iter().any(|w| w.list != 0)
    }

    /// List `id` watches `path` for what `mask` says; the watch's number.
    pub fn add(&mut self, id: u8, path: &Path, mask: u32) -> Result<i32, i64> {
        if mask & ALL == 0 {
            return Err(-EINVAL);
        }
        let kept = mask & (ALL | ONESHOT);
        if let Some(w) = self.watches.iter_mut().find(|w| w.list == id + 1 && same_path(w.path.as_str(), path.as_str())) {
            w.mask = if mask & MASK_ADD != 0 { w.mask | kept } else { kept };
            return Ok(w.wd);
        }
        let w = self.watches.iter_mut().find(|w| w.list == 0).ok_or(-ENOSPC)?;
        let l = &mut self.lists[id as usize];
        l.wd = l.wd.checked_add(1).ok_or(-ENOSPC)?;
        *w = Watch { list: id + 1, wd: l.wd, mask: kept, path: *path };
        Ok(l.wd)
    }

    pub fn remove(&mut self, id: u8, wd: i32) -> Result<(), i64> {
        let i = self.watches.iter().position(|w| w.list == id + 1 && w.wd == wd).ok_or(-EINVAL)?;
        self.end(i);
        Ok(())
    }

    fn end(&mut self, i: usize) {
        let w = self.watches[i];
        self.watches[i].list = 0;
        self.lists[w.list as usize - 1].push(w.wd, IGNORED, 0, "");
    }

    /// Tells the watches of `path` (`own`) and of the folder it is in
    /// (`bits`, with its name).
    fn tell(&mut self, path: &str, own: u32, bits: u32, cookie: u32) {
        let (folder, name) = split(path);
        for i in 0..WATCHES {
            let w = self.watches[i];
            if w.list == 0 {
                continue;
            }
            let (bits, name) = match w.path.as_str() {
                p if same_path(p, path) => (own, ""),
                p if same_path(p, folder) => (bits, name),
                _ => continue,
            };
            if w.mask & bits & ALL != 0 {
                self.lists[w.list as usize - 1].push(w.wd, bits, cookie, name);
                if w.mask & ONESHOT != 0 {
                    self.end(i);
                }
            }
        }
    }

    /// The watches of `path` itself end.
    fn gone(&mut self, path: &str) {
        for i in 0..WATCHES {
            if self.watches[i].list != 0 && same_path(self.watches[i].path.as_str(), path) {
                self.end(i);
            }
        }
    }

    pub fn happened(&mut self, path: &str, did: Did) {
        let dir = |folder: bool| if folder { ISDIR } else { 0 };
        match did {
            Did::Made { folder } => self.tell(path, 0, CREATE | dir(folder), 0),
            Did::Wrote => self.tell(path, MODIFY, MODIFY, 0),
            Did::Attributes => self.tell(path, ATTRIB, ATTRIB, 0),
            Did::Closed => self.tell(path, CLOSE_WRITE, CLOSE_WRITE, 0),
            Did::Deleted { folder } => {
                // (It has one name less.)
                self.tell(path, ATTRIB, 0, 0);
                self.tell(path, DELETE_SELF, DELETE | dir(folder), 0);
                self.gone(path);
            }
            Did::Renamed { to, folder } => {
                // What had the name `to` is gone.
                if !same_path(path, to) {
                    self.tell(to, DELETE_SELF, 0, 0);
                    self.gone(to);
                }
                self.cookie = self.cookie.wrapping_add(1).max(1);
                self.tell(path, 0, MOVED_FROM | dir(folder), self.cookie);
                self.tell(to, 0, MOVED_TO | dir(folder), self.cookie);
                self.tell(path, MOVE_SELF, 0, 0);
                let (Some(from), Some(to)) = (Path::from_str(path), Path::from_str(to)) else { return };
                for w in self.watches.iter_mut().filter(|w| w.list != 0) {
                    if let Some(new) = moved(&w.path, &from, &to) {
                        w.path = new;
                    }
                }
            }
        }
    }

    /// Bytes of events waiting in list `id`.
    pub fn waiting(&self, id: u8) -> usize {
        self.lists[id as usize].len
    }

    /// Takes the events that fit whole in `out`; `EINVAL` if the first
    /// does not.
    pub fn read(&mut self, id: u8, out: &mut [u8]) -> Result<usize, i64> {
        let l = &mut self.lists[id as usize];
        let mut n = 0;
        while n < l.len {
            let named = u32::from_le_bytes(l.queue[n + 12..n + 16].try_into().unwrap()) as usize;
            if n + HEAD + named > out.len() {
                break;
            }
            n += HEAD + named;
        }
        if n == 0 && l.len > 0 {
            return Err(-EINVAL);
        }
        out[..n].copy_from_slice(&l.queue[..n]);
        l.queue.copy_within(n..l.len, 0);
        l.len -= n;
        l.last = l.last.saturating_sub(n);
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::{String, ToString};
    use std::vec::Vec;

    fn table() -> std::boxed::Box<Table> {
        // SAFETY: all-zeros is an empty table.
        unsafe { std::boxed::Box::new_zeroed().assume_init() }
    }

    fn p(s: &str) -> Path {
        Path::from_str(s).unwrap()
    }

    fn events(t: &mut Table, id: u8) -> Vec<(i32, u32, String)> {
        let mut b = [0u8; QUEUE];
        let n = t.read(id, &mut b).unwrap();
        let (mut at, mut all) = (0, Vec::new());
        while at < n {
            let u = |o: usize| u32::from_le_bytes(b[at + o..at + o + 4].try_into().unwrap());
            let len = u(12) as usize;
            let name = core::str::from_utf8(&b[at + 16..at + 16 + len]).unwrap().trim_end_matches('\0').to_string();
            all.push((u(0) as i32, u(4), name));
            at += 16 + len;
        }
        all
    }

    #[test]
    fn a_folder_tells_what_happens_in_it() {
        let mut t = table();
        let (id, _) = t.open().unwrap();
        let wd = t.add(id, &p("/a"), ALL).unwrap();
        t.happened("/a/x", Did::Made { folder: false });
        t.happened("/a/x", Did::Wrote);
        t.happened("/a/x", Did::Wrote);
        t.happened("/a/x", Did::Closed);
        t.happened("/a/b/deep", Did::Wrote);
        t.happened("/ab", Did::Wrote);
        t.happened("/a/d", Did::Made { folder: true });
        t.happened("/a/x", Did::Deleted { folder: false });
        let x = || "x".to_string();
        assert_eq!(events(&mut t, id), [
            (wd, CREATE, x()), (wd, MODIFY, x()), (wd, CLOSE_WRITE, x()),
            (wd, CREATE | ISDIR, "d".to_string()), (wd, DELETE, x()),
        ]);
        assert_eq!(t.waiting(id), 0);
        let own = t.add(id, &p("/a/y"), ATTRIB | DELETE_SELF).unwrap();
        t.happened("/a/y", Did::Attributes);
        t.happened("/a/y", Did::Deleted { folder: false });
        let y = || "y".to_string();
        assert_eq!(events(&mut t, id), [
            (wd, ATTRIB, y()), (own, ATTRIB, String::new()), (wd, DELETE, y()), (own, DELETE_SELF, String::new()), (own, IGNORED, String::new()),
        ]);
    }

    #[test]
    fn a_save_over_a_watched_file_ends_its_watch() {
        let mut t = table();
        let (id, _) = t.open().unwrap();
        let dir = t.add(id, &p("/a"), MOVED_FROM | MOVED_TO).unwrap();
        let file = t.add(id, &p("/a/x"), ALL).unwrap();
        t.happened("/a/.tmp", Did::Renamed { to: "/a/x", folder: false });
        assert_eq!(events(&mut t, id), [
            (file, DELETE_SELF, String::new()), (file, IGNORED, String::new()),
            (dir, MOVED_FROM, ".tmp".to_string()), (dir, MOVED_TO, "x".to_string()),
        ]);
        assert_eq!(t.remove(id, file), Err(-EINVAL));
    }

    #[test]
    fn on_a_stick_case_does_not_matter() {
        let (mut t, id) = (table(), 0);
        t.open();
        t.add(id, &Path::from_str("/arcane/usb/usb0/Notes.txt").unwrap(), ALL).unwrap();
        t.happened("/arcane/usb/usb0/notes.txt", Did::Wrote);
        assert!(t.waiting(id) > 0);
        // A new case for its name is not its end.
        t.happened("/arcane/usb/usb0/Notes.txt", Did::Renamed { to: "/arcane/usb/usb0/NOTES.txt", folder: false });
        assert!(t.any());
        t.happened("/arcane/usb/usb0/notes.TXT", Did::Deleted { folder: false });
        assert!(!t.any());
    }

    #[test]
    fn a_watch_follows_a_rename() {
        let mut t = table();
        let (id, _) = t.open().unwrap();
        let f = t.add(id, &p("/a/x"), ALL).unwrap();
        t.happened("/a", Did::Renamed { to: "/b", folder: true });
        t.happened("/b/x", Did::Wrote);
        t.happened("/a/x", Did::Wrote);
        assert_eq!(events(&mut t, id), [(f, MODIFY, String::new())]);
        // Watched again: the same number, another mask.
        assert_eq!(t.add(id, &p("/b/x"), CLOSE_WRITE), Ok(f));
        t.happened("/b/x", Did::Wrote);
        assert_eq!(t.waiting(id), 0);
        assert_eq!(t.add(id, &p("/b/x"), 0), Err(-EINVAL));
    }

    #[test]
    fn a_full_queue_says_so_once_and_lists_are_apart() {
        let mut t = table();
        let (id, gen) = t.open().unwrap();
        let (other, _) = t.open().unwrap();
        t.add(id, &p("/a"), ALL).unwrap();
        t.add(other, &p("/b"), ALL | ONESHOT).unwrap();
        for i in 0..1000 {
            t.happened(&std::format!("/a/{i}"), Did::Wrote);
        }
        let e = events(&mut t, id);
        assert_eq!(e.iter().filter(|e| e.1 == Q_OVERFLOW && e.0 == -1).count(), 1);
        assert_eq!(e.last().unwrap().1, Q_OVERFLOW);
        t.happened("/a/1", Did::Wrote);
        assert_eq!(events(&mut t, id).len(), 1);
        // Told once, then over; too small a buffer is refused.
        t.happened("/b/1", Did::Wrote);
        t.happened("/b/2", Did::Wrote);
        assert_eq!(t.read(other, &mut [0; 8]), Err(-EINVAL));
        assert_eq!(events(&mut t, other).len(), 2);
        t.close(id as usize);
        assert_eq!(t.gen_of(id), None);
        assert!(!t.any());
        assert_ne!(t.open().unwrap(), (id, gen));
    }
}
