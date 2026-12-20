//! What jsh does to files wherever they are: on jfs or on a USB stick
//! under `/jiro/usb`. Copying, moving between disks, and deleting a
//! folder with all it holds walk the folders one level at a time, with a
//! small list of names, so that a deep tree takes no more stack than a
//! flat one.

#![allow(clippy::result_large_err)]

use jfs::{Disk, Error, Kind, Volume};

use crate::fat::Change;
use crate::fs::{self, Path};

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

pub fn write<D: Disk>(path: &str, data: &[u8], vol: &mut Volume<'_, D>) -> Result<(), Error> {
    fs::media_change(Change::Write(path, data)).unwrap_or_else(|| vol.write(path, data))
}

pub fn append<D: Disk>(path: &str, data: &[u8], vol: &mut Volume<'_, D>) -> Result<(), Error> {
    fs::media_change(Change::Append(path, data)).unwrap_or_else(|| vol.append(path, data))
}

pub fn make_folder<D: Disk>(path: &str, vol: &mut Volume<'_, D>) -> Result<(), Error> {
    fs::media_change(Change::Folder(path)).unwrap_or_else(|| vol.make_folder(path))
}

pub fn delete<D: Disk>(path: &str, vol: &mut Volume<'_, D>) -> Result<(), Error> {
    fs::media_change(Change::Delete(path)).unwrap_or_else(|| vol.delete(path))
}

/// A rename on one disk (jfs, or one stick).
pub fn rename<D: Disk>(from: &str, to: &str, vol: &mut Volume<'_, D>) -> Result<(), Error> {
    fs::media_change(Change::Rename(from, to)).unwrap_or_else(|| vol.rename(from, to))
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

/// Names read from a folder at a time.
const BATCH: usize = 16;

/// Some names of a folder, from the `start`-th one.
struct Batch {
    names: [[u8; fs::MAX_PATH]; BATCH],
    lens: [usize; BATCH],
    folders: [bool; BATCH],
    start: usize,
    count: usize,
}

impl Batch {
    fn new() -> Batch {
        Batch { names: [[0; fs::MAX_PATH]; BATCH], lens: [0; BATCH], folders: [false; BATCH], start: 0, count: 0 }
    }

    /// Reads the names of `folder` from the `start`-th one. A name too long
    /// for a path is an error: what it names cannot be copied or deleted.
    fn fill<D: Disk>(&mut self, folder: &str, start: usize, vol: &mut Volume<'_, D>) -> Result<(), Error> {
        self.start = start;
        self.count = 0;
        let mut k = 0;
        let mut long = false;
        let mut take = |name: &str, folder: bool| {
            if k >= start && k < start + BATCH {
                let i = k - start;
                if name.len() > fs::MAX_PATH {
                    long = true;
                } else {
                    self.names[i][..name.len()].copy_from_slice(name.as_bytes());
                    self.lens[i] = name.len();
                    self.folders[i] = folder;
                    self.count = i + 1;
                }
            }
            k += 1;
        };
        match fs::mounted().and_then(|m| (m.list)(folder, &mut take)) {
            Some(r) => r?,
            None => vol.list(folder, |name, kind| take(name, kind == Kind::Folder))?,
        }
        if long {
            return Err(Error::TooLong);
        }
        Ok(())
    }

    /// The `i`-th name of the folder, if this batch holds it.
    fn get(&self, i: usize) -> Option<(&str, bool)> {
        let j = i.checked_sub(self.start).filter(|&j| j < self.count)?;
        Some((core::str::from_utf8(&self.names[j][..self.lens[j]]).unwrap_or(""), self.folders[j]))
    }
}

/// What went wrong, and on which path.
pub type Failed = (Error, Path);

fn at<T>(r: Result<T, Error>, path: &Path) -> Result<T, Failed> {
    r.map_err(|e| (e, *path))
}

/// Copies file `src` to `dst` (made, or replaced), a piece at a time.
pub fn copy_file<D: Disk>(src: &Path, dst: &Path, vol: &mut Volume<'_, D>) -> Result<(), Failed> {
    let size = at(info(src.as_str(), vol), src)?.size;
    let mut buf = [0u8; 2048];
    let mut done = 0u32;
    let n = at(read(src.as_str(), 0, &mut buf, vol), src)?;
    at(write(dst.as_str(), &buf[..n], vol), dst)?;
    done += n as u32;
    while done < size && n > 0 {
        let n = at(read(src.as_str(), done, &mut buf, vol), src)?;
        if n == 0 {
            break;
        }
        at(append(dst.as_str(), &buf[..n], vol), dst)?;
        done += n as u32;
    }
    Ok(())
}

/// Copies folder `src` and all it holds to `dst` (made).
pub fn copy_tree<D: Disk>(src: &Path, dst: &Path, vol: &mut Volume<'_, D>) -> Result<(), Failed> {
    at(make_folder(dst.as_str(), vol), dst)?;
    let mut from = *src;
    let mut to = *dst;
    // Where each open folder is: the index of the next name in it.
    let mut next = [0usize; fs::MAX_DEPTH];
    let mut depth = 0;
    let mut batch = Batch::new();
    let mut fresh = false;
    loop {
        let i = next[depth];
        if !fresh || batch.get(i).is_none() && i >= batch.start + BATCH {
            at(batch.fill(from.as_str(), i, vol), &from)?;
            fresh = true;
        }
        let Some((name, folder)) = batch.get(i) else {
            // This folder is done: back to the one holding it.
            if depth == 0 {
                return Ok(());
            }
            depth -= 1;
            next[depth] += 1;
            from = at(Path::from_str(jfs::parent(from.as_str())).ok_or(Error::TooLong), &from)?;
            to = at(Path::from_str(jfs::parent(to.as_str())).ok_or(Error::TooLong), &to)?;
            fresh = false;
            continue;
        };
        let s = at(join(from.as_str(), name), &from)?;
        let d = at(join(to.as_str(), name), &to)?;
        if !folder {
            copy_file(&s, &d, vol)?;
            next[depth] += 1;
            continue;
        }
        if depth + 1 >= fs::MAX_DEPTH {
            return Err((Error::TooLong, s));
        }
        at(make_folder(d.as_str(), vol), &d)?;
        depth += 1;
        next[depth] = 0;
        from = s;
        to = d;
        fresh = false;
    }
}

/// Deletes folder `path` and all it holds.
pub fn delete_tree<D: Disk>(path: &Path, vol: &mut Volume<'_, D>) -> Result<(), Failed> {
    let top = *path;
    let mut at_now = *path;
    let mut batch = Batch::new();
    // Each pass deletes the files a batch holds, or goes into its first
    // folder; a folder found empty is deleted, and the walk goes back up.
    // A name that cannot be deleted stops it, so it always ends.
    loop {
        at(batch.fill(at_now.as_str(), 0, vol), &at_now)?;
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
            if folder {
                into = Some(p);
                break;
            }
            at(delete(p.as_str(), vol), &p)?;
        }
        if let Some(p) = into {
            at_now = p;
        }
    }
}
