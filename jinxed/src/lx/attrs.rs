//! Times and modes of files (`jinxed::linux::attrs`) for Linux programs:
//! `chmod`, `chown`, `utimensat`, `umask`, and what `stat` tells of them.

use jinxed::fs::{self, Path};
use jinxed::linux::abi::*;
use jinxed::linux::attrs::{self, in_stat, in_statx, times, Attr, Attrs};
use jinxed::linux::fds::Fd;
use jinxed::linux::notify::Did;
use jinxed::linux::PAGE;

use super::mem::user;
use super::misc::{boot_unix, real_ns};
use super::{files, jobs, opens, Lx};
use crate::process::{self, Space};

/// The table, in frames taken at the first change.
static mut TABLE: *mut Attrs = core::ptr::null_mut();

/// `None` while there is no table: none was made, or (`make`) memory is short.
fn table(make: bool) -> Option<&'static mut Attrs> {
    // SAFETY: jinxed runs one task at a time; the frames are the table's for
    // good, and zeros are an empty table.
    unsafe {
        if TABLE.is_null() && make {
            let pages = (size_of::<Attrs>() as u64).div_ceil(PAGE);
            if process::frames().free_count() < 8 * pages {
                return None;
            }
            let at = process::frames().alloc_contiguous(pages)? as *mut Attrs;
            core::ptr::write_bytes(at as *mut u8, 0, size_of::<Attrs>());
            TABLE = at;
        }
        TABLE.as_mut()
    }
}

/// Something came to the folder of `path`, or went.
fn folder_of(t: &mut Attrs, path: &str) {
    if let Some(p) = Path::from_str(jfs::parent(path)) {
        let e = t.entry(&p, boot_ns());
        e.mtime = real_ns();
        e.ctime = e.mtime;
    }
}

fn boot_ns() -> u64 {
    boot_unix() * 1_000_000_000
}

/// `path` changed (`fs::did`).
pub fn changed(path: &str, what: Did) {
    let (Some(t), Some(p)) = (table(true), Path::from_str(path)) else { return };
    match what {
        Did::Closed | Did::Attributes => {}
        Did::Wrote | Did::Made { .. } => {
            // On a stick, told of every write while nobody watches (`Tree::watched`).
            if matches!(what, Did::Made { .. }) && t.get(path).is_none() {
                folder_of(t, path);
            }
            let now = real_ns();
            let e = if what == Did::Wrote { t.entry(&p, now) } else { t.fresh(&p, now) };
            (e.mtime, e.ctime) = (now, now);
        }
        Did::Deleted { .. } => {
            t.remove(path);
            folder_of(t, path);
        }
        Did::Renamed { to, .. } => {
            if let Some(q) = Path::from_str(to) {
                let folder = process::files().info(to).is_ok_and(|i| i.kind == jfs::Kind::Folder);
                // Even one never asked about keeps its number.
                t.entry(&p, boot_ns());
                t.rename(&p, &q, folder);
                folder_of(t, to);
            }
            folder_of(t, path);
        }
    }
}

/// Changes what is kept of the thing at `p` (a change of its own: `ctime`).
fn change(p: &Path, f: impl FnOnce(&mut Attr)) -> Result<i64, i64> {
    let e = table(true).ok_or(-ENOMEM)?.entry(p, boot_ns());
    f(e);
    e.ctime = real_ns();
    Ok(0)
}

/// A program just made the file or folder `p`, asking for `mode`.
pub fn made(lx: &Lx, p: &Path, mode: u64) {
    let _ = change(p, |a| a.mode = Some(mode as u16 & 0o7777 & !jobs::of(lx).umask));
}

/// May its owner do `want` (4 read, 2 write, 1 run) with `p`? Yes unless
/// a program gave it a mode that says no.
pub fn may(p: &Path, want: u16) -> Result<(), i64> {
    let mode = table(false).and_then(|t| t.get(p.as_str())).and_then(|a| a.mode);
    if mode.is_some_and(|m| m >> 6 & want != want) { Err(-EACCES) } else { Ok(()) }
}

/// Puts what is known of `p` in the `stat` (or `statx`) of it in `b`.
pub fn tell(p: &Path, b: &mut [u8]) {
    let Some(a) = table(false).and_then(|t| t.get(p.as_str())) else { return };
    if let Ok(b) = <&mut [u8; 144]>::try_from(&mut *b) {
        in_stat(b, a);
    } else if let Ok(b) = <&mut [u8; 256]>::try_from(b) {
        in_statx(b, a);
    }
}

/// The inode number of what is at `path`.
pub fn ino(path: &str) -> u64 {
    table(false).and_then(|t| t.get(path)).map_or_else(|| attrs::ino(path), |a| a.ino) as u64
}

/// `umask`.
pub fn umask(lx: &Lx, new: u64) -> i64 {
    core::mem::replace(&mut jobs::of(lx).umask, new as u16 & 0o777) as i64
}

/// The file or folder a call names, which must be there: `path` from
/// `dirfd`, or what `dirfd` is (`path` null, or empty with AT_EMPTY_PATH).
/// `None`: not one arcane keeps (a device, a pipe...).
fn named(s: &Space, lx: &mut Lx, dirfd: i64, path: u64, flags: u64) -> Result<Option<Path>, i64> {
    if flags & !(AT_SYMLINK_NOFOLLOW | AT_EMPTY_PATH) != 0 {
        return Err(-EINVAL);
    }
    if path == 0 || flags & AT_EMPTY_PATH != 0 && user(lx, s.root, path, 1, false).ok_or(-EFAULT)?[0] == 0 {
        return match *lx.fds.get(dirfd).ok_or(-EBADF)? {
            Fd::File { open } | Fd::Dir { open } => Ok(Some(opens::get(open).path)),
            _ => Ok(None),
        };
    }
    let t = if flags & AT_SYMLINK_NOFOLLOW != 0 { files::target_link(s, lx, dirfd, path)? } else { files::target(s, lx, dirfd, path)? };
    let Target::Arcane(p) = t else { return Ok(None) };
    if fs::is_private(p.as_str()) {
        return Err(-ENOENT);
    }
    match process::files().info(p.as_str()) {
        Ok(_) => Ok(Some(p)),
        Err(_) if super::sock::named(p.as_str()).is_some() => Ok(None),
        Err(e) => Err(files::errno(e)),
    }
}

/// `chmod`, `fchmod` (`path` 0), `fchmodat2`.
pub fn chmod(s: &Space, lx: &mut Lx, dirfd: i64, path: u64, mode: u64, flags: u64) -> Result<i64, i64> {
    let Some(p) = named(s, lx, dirfd, path, flags)? else { return Ok(0) };
    if process::files().info(p.as_str()).is_ok_and(|i| i.kind == jfs::Kind::Link) {
        return Err(-EOPNOTSUPP);
    }
    if !files::may_change(lx.view, p.as_str()) {
        return Err(-EPERM);
    }
    change(&p, |a| a.mode = Some(mode as u16 & 0o7777))?;
    fs::did(p.as_str(), Did::Attributes);
    Ok(0)
}

/// `chown` and the like: everything is the one user's, and stays so.
pub fn chown(s: &Space, lx: &mut Lx, dirfd: i64, path: u64, ids: [u64; 2], flags: u64) -> Result<i64, i64> {
    named(s, lx, dirfd, path, flags)?;
    if ids.iter().all(|&i| i as u32 == UID || i as u32 == u32::MAX) { Ok(0) } else { Err(-EPERM) }
}

/// `utimensat`: `spec` points to two `timespec`s (0: now).
pub fn utimens(s: &Space, lx: &mut Lx, dirfd: i64, path: u64, spec: u64, flags: u64) -> Result<i64, i64> {
    let b: Option<[u8; 32]> = if spec == 0 { None } else { Some(user(lx, s.root, spec, 32, false).ok_or(-EFAULT)?.try_into().unwrap()) };
    let t = times(b.as_ref(), real_ns()).ok_or(-EINVAL)?;
    set_times(s, lx, dirfd, path, t, flags)
}

/// `utime` (seconds) and `utimes`, `futimesat` (`micros`): older forms.
pub fn utime(s: &Space, lx: &mut Lx, dirfd: i64, path: u64, at: u64, micros: bool) -> Result<i64, i64> {
    let now = real_ns();
    let mut t = [Some(now); 2];
    if at != 0 {
        let step = if micros { 16 } else { 8 };
        let b = user(lx, s.root, at, 2 * step, false).ok_or(-EFAULT)?;
        let w = |k: usize| i64::from_le_bytes(b[k..k + 8].try_into().unwrap());
        for (k, t) in t.iter_mut().enumerate() {
            let k = k * step as usize;
            let us = if micros { w(k + 8) } else { 0 };
            if !(0..1_000_000).contains(&us) {
                return Err(-EINVAL);
            }
            *t = Some((w(k).max(0) as u64).saturating_mul(1_000_000_000).saturating_add(us as u64 * 1000));
        }
    }
    set_times(s, lx, dirfd, path, t, 0)
}

fn set_times(s: &Space, lx: &mut Lx, dirfd: i64, path: u64, t: [Option<u64>; 2], flags: u64) -> Result<i64, i64> {
    let Some(p) = named(s, lx, dirfd, path, flags)? else { return Ok(0) };
    if t == [None, None] {
        return Ok(0);
    }
    if !files::may_change(lx.view, p.as_str()) {
        return Err(-EPERM);
    }
    change(&p, |a| {
        a.atime = t[0].unwrap_or(a.atime);
        a.mtime = t[1].unwrap_or(a.mtime);
    })?;
    fs::did(p.as_str(), Did::Attributes);
    Ok(0)
}
