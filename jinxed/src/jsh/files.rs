//! What jsh does to files wherever they are: on jfs or on a USB stick
//! under `/arcane/usb`. Copying, moving between disks, and deleting a
//! folder with all it holds walk the folders one level at a time, with a
//! small list of names, so that a deep tree takes no more stack than a
//! flat one.

#![allow(clippy::result_large_err)]

use jfs::{Disk, Error, Kind, Volume};

use crate::fat::Change;
use crate::fs::{self, Path};
use crate::linux::notify::Did;

/// What `path` is: on a stick, or on jfs.
pub fn info<D: Disk>(path: &str, vol: &mut Volume<'_, D>) -> Result<jfs::Info, Error> {
    match fs::mounted().and_then(|m| (m.info)(path)) {
        Some(r) => r,
        None => vol.info(path),
    }
}

pub fn read<D: Disk>(path: &str, offset: u32, buf: &mut [u8], vol: &mut Volume<'_, D>) -> Result<usize, Error> {
    match fs::mounted().and_then(|m| (m.read)(path, offset, buf)) {
        Some(r) => r,
        None => vol.read(path, offset, buf),
    }
}

/// What `path` is, if some program wants to hear of changes.
fn watched<D: Disk>(path: &str, vol: &mut Volume<'_, D>) -> Option<Kind> {
    if fs::someone_watches() { info(path, vol).ok().map(|i| i.kind) } else { None }
}

/// The file at `path` (`was`: what was there) has what it was given:
/// `added` at its end, or all of it.
fn written(path: &str, was: Option<Kind>, added: Option<&[u8]>) {
    if let Some(h) = fs::holders() {
        (h.changed)(path, added);
    }
    if was.is_none() {
        fs::did(path, Did::Made { folder: false });
    }
    fs::did(path, Did::Wrote);
    fs::did(path, Did::Closed);
}

pub fn write<D: Disk>(path: &str, data: &[u8], vol: &mut Volume<'_, D>) -> Result<(), Error> {
    let was = watched(path, vol);
    fs::media_change(Change::Write(path, data)).unwrap_or_else(|| vol.write(path, data))?;
    written(path, was, None);
    Ok(())
}

pub fn append<D: Disk>(path: &str, data: &[u8], vol: &mut Volume<'_, D>) -> Result<(), Error> {
    let was = watched(path, vol);
    fs::media_change(Change::Append(path, data)).unwrap_or_else(|| vol.append(path, data))?;
    written(path, was, Some(data));
    Ok(())
}

pub fn make_folder<D: Disk>(path: &str, vol: &mut Volume<'_, D>) -> Result<(), Error> {
    fs::media_change(Change::Folder(path)).unwrap_or_else(|| vol.make_folder(path))?;
    fs::did(path, Did::Made { folder: true });
    Ok(())
}

pub fn delete<D: Disk>(path: &str, vol: &mut Volume<'_, D>) -> Result<(), Error> {
    // A file moved from a stick: its copy is on arcane's disk for sure first.
    if fs::is_media(path) {
        vol.sync()?;
    } else if let (Some(h), Some(p)) = (fs::holders(), Path::from_str(path)) {
        if (h.park)(&p) {
            return Ok(());
        }
    }
    let folder = watched(path, vol) == Some(Kind::Folder);
    fs::media_change(Change::Delete(path)).unwrap_or_else(|| vol.delete(path))?;
    fs::did(path, Did::Deleted { folder });
    Ok(())
}

/// A rename on one disk (jfs, or one stick).
pub fn rename<D: Disk>(from: &str, to: &str, vol: &mut Volume<'_, D>) -> Result<(), Error> {
    let folder = watched(from, vol) == Some(Kind::Folder);
    fs::media_change(Change::Rename(from, to)).unwrap_or_else(|| vol.rename(from, to))?;
    fs::did(from, Did::Renamed { to, folder });
    if let (Some(h), Some(from), Some(to)) = (fs::holders(), Path::from_str(from), Path::from_str(to)) {
        (h.renamed)(&from, &to);
    }
    Ok(())
}

/// `dir/name`.
pub fn join(dir: &str, name: &str) -> Result<Path, Error> {
    let mut buf = [0u8; fs::MAX_PATH];
    let sep = if dir.ends_with('/') { "" } else { "/" };
    let len = dir.len() + sep.len() + name.len();
    if len > buf.len() {
        return Err(Error::TooLong);
    }
    buf[..dir.len()].copy_from_slice(dir.as_bytes());
    buf[dir.len()..dir.len() + sep.len()].copy_from_slice(sep.as_bytes());
    buf[dir.len() + sep.len()..len].copy_from_slice(name.as_bytes());
    Path::from_str(core::str::from_utf8(&buf[..len]).map_err(|_| Error::BadName)?).ok_or(Error::TooLong)
}

/// Most names read from a folder at a time, and their bytes.
const BATCH: usize = 64;
const BATCH_BYTES: usize = 8192;

/// Most names looked at by one copy or delete: a folder is read again for
/// each batch of its names, and a stick's folder may hold 65536; past
/// this, the copy or delete stops rather than keep arcane for long.
const WORK_MAX: usize = 1_000_000;

/// Some names of a folder.
pub(super) struct Batch {
    bytes: [u8; BATCH_BYTES],
    /// Where each name ends in `bytes`, and whether it is a folder.
    ends: [usize; BATCH],
    folders: [bool; BATCH],
    count: usize,
    /// Whether the folder has names past this batch, or was not read yet.
    more: bool,
    /// Names looked at so far.
    work: usize,
}

impl Batch {
    pub(super) fn new() -> Batch {
        Batch { bytes: [0; BATCH_BYTES], ends: [0; BATCH], folders: [false; BATCH], count: 0, more: true, work: 0 }
    }

    /// The next names wanted are another folder's.
    fn again(&mut self) {
        self.count = 0;
        self.more = true;
    }

    /// Reads the names of `folder` that come after `done` (from the first
    /// one, without it). Not by number: others may add and delete names
    /// meanwhile, and one would be passed over. A name too long for a path
    /// is an error: what it names cannot be copied or deleted.
    pub(super) fn fill<D: Disk>(&mut self, folder: &Path, done: Option<&Path>, vol: &mut Volume<'_, D>) -> Result<(), Failed> {
        let done = done.map(|p| jfs::name(p.as_str()));
        self.count = 0;
        self.more = false;
        let mut k = 0;
        let mut used = 0;
        let mut long = false;
        let mut found = done.is_none();
        let mut take = |name: &str, folder: bool| {
            k += 1;
            if !found || self.more {
                found |= done == Some(name);
                return;
            }
            if name.len() > fs::MAX_PATH {
                long = true;
            } else if self.count == BATCH || used + name.len() > BATCH_BYTES {
                self.more = true;
            } else {
                self.bytes[used..used + name.len()].copy_from_slice(name.as_bytes());
                used += name.len();
                self.ends[self.count] = used;
                self.folders[self.count] = folder;
                self.count += 1;
            }
        };
        match fs::mounted().and_then(|m| (m.list)(folder.as_str(), &mut take)) {
            Some(r) => at(r, folder)?,
            None => at(vol.list(folder.as_str(), |name, kind| take(name, kind == Kind::Folder)), folder)?,
        }
        self.work += k;
        if !found {
            return Err(Failed::Changed(*folder));
        }
        if long {
            return at(Err(Error::TooLong), folder);
        }
        if self.work > WORK_MAX {
            return at(Err(Error::Io), folder);
        }
        Ok(())
    }

    /// The `j`-th name of this batch.
    pub(super) fn get(&self, j: usize) -> Option<(&str, bool)> {
        if j >= self.count {
            return None;
        }
        let from = if j == 0 { 0 } else { self.ends[j - 1] };
        Some((core::str::from_utf8(&self.bytes[from..self.ends[j]]).unwrap_or(""), self.folders[j]))
    }
}

/// Why a copy, a delete or a walk did not go to its end.
#[derive(Debug)]
#[allow(clippy::large_enum_variant)] // no heap to box the path in
pub enum Failed {
    /// What went wrong, and on which path.
    At(Error, Path),
    /// A program changed this path meanwhile.
    Changed(Path),
    /// Ctrl+C.
    Stopped,
}

fn at<T>(r: Result<T, Error>, path: &Path) -> Result<T, Failed> {
    r.map_err(|e| Failed::At(e, *path))
}

/// Between two pieces of work: Err to stop.
fn pause<D: Disk>(vol: &mut Volume<'_, D>) -> Result<(), Failed> {
    if fs::pause(vol) { Err(Failed::Stopped) } else { Ok(()) }
}

/// Copies file `src` to `dst` (made, or replaced), through `buf`. A copy
/// that does not end leaves no `dst`, or the one that was there.
pub fn copy_file<D: Disk>(src: &Path, dst: &Path, buf: &mut [u8], vol: &mut Volume<'_, D>) -> Result<(), Failed> {
    let there = match info(dst.as_str(), vol) {
        Ok(_) => true,
        Err(Error::NotFound) => false,
        Err(e) => return at(Err(e), dst),
    };
    // The old file goes only once the new one is whole.
    let to = if there { at(free_name(dst, vol), dst)? } else { *dst };
    if let Err(e) = copy_pieces(src, &to, buf, vol) {
        let _ = delete(to.as_str(), vol);
        return Err(e);
    }
    if there && !fs::is_media(dst.as_str()) {
        // At once, whenever power is lost.
        if let Err(e) = vol.replace(to.as_str(), dst.as_str()) {
            let _ = delete(to.as_str(), vol);
            return at(Err(e), dst);
        }
        fs::did(to.as_str(), Did::Renamed { to: dst.as_str(), folder: false });
        if let Some(h) = fs::holders() {
            (h.changed)(dst.as_str(), None);
        }
    } else if there {
        if let Err(e) = delete(dst.as_str(), vol) {
            let _ = delete(to.as_str(), vol);
            return at(Err(e), dst);
        }
        // From here `to` is the only one: kept if it cannot be renamed.
        at(rename(to.as_str(), dst.as_str(), vol), &to)?;
    }
    Ok(())
}

/// A name nothing has, in the folder of `path`.
fn free_name<D: Disk>(path: &Path, vol: &mut Volume<'_, D>) -> Result<Path, Error> {
    for n in b'1'..=b'9' {
        let name = [b'~', b'c', b'o', b'p', b'y', n];
        let p = join(jfs::parent(path.as_str()), core::str::from_utf8(&name).unwrap_or(""))?;
        match info(p.as_str(), vol) {
            Err(Error::NotFound) => return Ok(p),
            Err(e) => return Err(e),
            Ok(_) => {}
        }
    }
    Err(Error::Exists)
}

/// The content of `src` into the new file `dst`.
fn copy_pieces<D: Disk>(src: &Path, dst: &Path, buf: &mut [u8], vol: &mut Volume<'_, D>) -> Result<(), Failed> {
    // On jfs the two share their sectors until one changes. (Not on an old
    // jfs, which says so before anything is made.)
    if !fs::is_media(src.as_str()) && !fs::is_media(dst.as_str()) {
        match vol.share(dst.as_str(), src.as_str()) {
            Err(Error::Protected) => {}
            r => {
                at(r, dst)?;
                written(dst.as_str(), None, None);
                return Ok(());
            }
        }
    }
    let mut done = 0u32;
    loop {
        // To where `src` ends now: it may have grown since the last piece.
        let n = at(read(src.as_str(), done, buf, vol), src)?;
        if done == 0 {
            at(write(dst.as_str(), &buf[..n], vol), dst)?;
        } else if at(info(dst.as_str(), vol), dst)?.size != done {
            // Adding to a file deleted meanwhile would make one without its
            // start.
            return Err(Failed::Changed(*dst));
        } else if n > 0 {
            at(append(dst.as_str(), &buf[..n], vol), dst)?;
        }
        done += n as u32;
        if n < buf.len() {
            return Ok(());
        }
        pause(vol)?;
    }
}

/// Copies folder `src` and all it holds to `dst` (made).
pub fn copy_tree<D: Disk>(src: &Path, dst: &Path, buf: &mut [u8], vol: &mut Volume<'_, D>) -> Result<(), Failed> {
    at(make_folder(dst.as_str(), vol), dst)?;
    let mut from = *src;
    let mut to = *dst;
    let mut depth = 0;
    let mut batch = Batch::new();
    // The next name in `batch`, and the last one of `from` that is done.
    let mut i = 0;
    let mut done: Option<Path> = None;
    loop {
        pause(vol)?;
        if batch.get(i).is_none() && batch.more {
            batch.fill(&from, done.as_ref(), vol)?;
            i = 0;
        }
        let Some((name, folder)) = batch.get(i) else {
            // This folder is done: back to the one holding it.
            if depth == 0 {
                return Ok(());
            }
            depth -= 1;
            done = Some(from);
            batch.again();
            from = at(Path::from_str(jfs::parent(from.as_str())).ok_or(Error::TooLong), &from)?;
            to = at(Path::from_str(jfs::parent(to.as_str())).ok_or(Error::TooLong), &to)?;
            continue;
        };
        let s = at(join(from.as_str(), name), &from)?;
        let d = at(join(to.as_str(), name), &to)?;
        // Never the account file, nor onto it (callers check: this is the
        // second line).
        if fs::is_private(s.as_str()) || fs::is_private(d.as_str()) {
            return Err(Failed::At(Error::Protected, s));
        }
        if !folder {
            copy_file(&s, &d, buf, vol)?;
            done = Some(s);
            i += 1;
            continue;
        }
        if depth + 1 >= fs::MAX_DEPTH {
            return Err(Failed::At(Error::TooLong, s));
        }
        at(make_folder(d.as_str(), vol), &d)?;
        depth += 1;
        done = None;
        batch.again();
        from = s;
        to = d;
    }
}

/// Moves `src` to `dst` (not there yet) on another disk: a copy, then the
/// original goes, unless a program changed something in it meanwhile.
pub fn move_across<D: Disk>(src: &Path, dst: &Path, folder: bool, buf: &mut [u8], vol: &mut Volume<'_, D>) -> Result<(), Failed> {
    fs::watch(Some(*src));
    let mut r = if folder { copy_tree(src, dst, buf, vol) } else { copy_file(src, dst, buf, vol) };
    if r.is_ok() {
        r = match folder {
            _ if fs::was_touched() => Err(Failed::Changed(*src)),
            true => delete_tree(src, Some(dst), vol),
            false => at(delete(src.as_str(), vol), src),
        };
    }
    fs::watch(None);
    r
}

/// Err unless the file `p`, below `top`, is as long below `copy`, and
/// nothing was changed since the move began.
fn copied<D: Disk>(p: &Path, top: &Path, copy: &Path, vol: &mut Volume<'_, D>) -> Result<(), Failed> {
    let below = &p.as_str()[top.as_str().len()..];
    let twin = at(join(copy.as_str(), below.trim_start_matches('/')), p)?;
    let size = at(info(p.as_str(), vol), p)?.size;
    if fs::was_touched() {
        return Err(Failed::Changed(*p));
    }
    match info(twin.as_str(), vol) {
        Ok(i) if i.kind != Kind::Folder && i.size == size => Ok(()),
        _ => Err(Failed::Changed(*p)),
    }
}

/// Deletes folder `path` and all it holds. After a move to `copy`, stops
/// at a file that is not there: a program made it since.
pub fn delete_tree<D: Disk>(path: &Path, copy: Option<&Path>, vol: &mut Volume<'_, D>) -> Result<(), Failed> {
    let top = *path;
    let mut at_now = *path;
    let mut batch = Batch::new();
    // Each pass deletes the files a batch holds, or goes into its first
    // folder; a folder found empty is deleted, and the walk goes back up.
    // A name that cannot be deleted stops it, so it always ends.
    loop {
        pause(vol)?;
        batch.fill(&at_now, None, vol)?;
        if batch.count == 0 {
            at(delete(at_now.as_str(), vol), &at_now)?;
            if at_now == top {
                return Ok(());
            }
            at_now = at(Path::from_str(jfs::parent(at_now.as_str())).ok_or(Error::TooLong), &at_now)?;
            continue;
        }
        let mut into = None;
        for i in 0..batch.count {
            let Some((name, folder)) = batch.get(i) else { break };
            let p = at(join(at_now.as_str(), name), &at_now)?;
            if fs::is_private(p.as_str()) {
                return Err(Failed::At(Error::Protected, p));
            }
            if folder {
                into = Some(p);
                break;
            }
            if let Some(copy) = copy {
                copied(&p, &top, copy, vol)?;
            }
            at(delete(p.as_str(), vol), &p)?;
            pause(vol)?;
        }
        if let Some(p) = into {
            at_now = p;
        }
    }
}

/// Calls `f` with each name below folder `top`, and whether it is a
/// folder, a folder before what it holds; `f` returns false to stop. The
/// account file is never shown.
pub fn walk<D: Disk>(top: &Path, vol: &mut Volume<'_, D>, f: &mut dyn FnMut(&Path, bool) -> bool) -> Result<(), Failed> {
    let mut from = *top;
    let mut depth = 0;
    let mut batch = Batch::new();
    // As in `copy_tree`.
    let mut i = 0;
    let mut done: Option<Path> = None;
    loop {
        pause(vol)?;
        if batch.get(i).is_none() && batch.more {
            batch.fill(&from, done.as_ref(), vol)?;
            i = 0;
        }
        let Some((name, folder)) = batch.get(i) else {
            if depth == 0 {
                return Ok(());
            }
            depth -= 1;
            done = Some(from);
            batch.again();
            from = at(Path::from_str(jfs::parent(from.as_str())).ok_or(Error::TooLong), &from)?;
            continue;
        };
        let p = at(join(from.as_str(), name), &from)?;
        i += 1;
        done = Some(p);
        if fs::is_private(p.as_str()) {
            continue;
        }
        if !f(&p, folder) {
            return Ok(());
        }
        if folder {
            if depth + 1 >= fs::MAX_DEPTH {
                return Err(Failed::At(Error::TooLong, p));
            }
            depth += 1;
            done = None;
            batch.again();
            from = p;
        }
    }
}
