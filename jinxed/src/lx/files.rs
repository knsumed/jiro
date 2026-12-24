//! A Linux program's files: arcane's tree, a few devices, and jyu.
//!
//! Programs get the rights `.jx` programs have: never the account file,
//! no writes under /arcane/system.

use jinxed::fs::{self, Path};
use jinxed::linux::abi::*;
use jinxed::linux::fds::{Fd, MAX_FDS};
use jinxed::linux::opens::is_gone;
use jinxed::linux::procfs::{self, is_made};
use jinxed::linux::view::{shown, View};

use super::mem::{cstr, user};
use super::opens::{self, Open};
use super::{procfs as made, shm, Lx, IO_MAX};
use crate::process::{self, Space};
use crate::{rng, sched};

/// Most bytes a hole made by writing past the end may span: filling it
/// takes disk writes with everything else waiting.
const HOLE_MAX: u64 = 1 << 20;
/// Zeros for filling holes, a piece at a time (16 pieces at most).
static ZEROS: [u8; 64 << 10] = [0; 64 << 10];
/// Most bytes `truncate` keeps when it shortens a file.
const SHRINK_MAX: u64 = 1 << 20;

pub fn errno(e: jfs::Error) -> i64 {
    -match e {
        jfs::Error::NotFound => ENOENT,
        jfs::Error::NotAFolder => ENOTDIR,
        jfs::Error::IsAFolder => EISDIR,
        jfs::Error::Exists => EEXIST,
        jfs::Error::BadName | jfs::Error::IntoItself => EINVAL,
        jfs::Error::TooLong => ENAMETOOLONG,
        jfs::Error::DiskFull | jfs::Error::TableFull => ENOSPC,
        jfs::Error::NotEmpty => ENOTEMPTY,
        jfs::Error::Protected => EPERM,
        _ => EIO,
    }
}

fn files() -> &'static mut dyn process::Files {
    process::files()
}

/// The folder a relative path starts from.
fn base(s: &Space, lx: &mut Lx, dirfd: i64, p: &[u8]) -> Result<Path, i64> {
    if p.first() == Some(&b'/') || dirfd == AT_FDCWD {
        return Ok(s.cwd);
    }
    match lx.fds.get(dirfd) {
        Some(Fd::Dir { open }) => Ok(opens::get(*open).path),
        Some(_) => Err(-ENOTDIR),
        None => Err(-EBADF),
    }
}

/// What the path at `ptr` names, through the links on the way.
pub fn target(s: &Space, lx: &mut Lx, dirfd: i64, ptr: u64) -> Result<Target, i64> {
    target_at(s, lx, dirfd, ptr, true)
}

/// The same, but a link that is the last name stays itself (`lstat`...).
pub fn target_link(s: &Space, lx: &mut Lx, dirfd: i64, ptr: u64) -> Result<Target, i64> {
    target_at(s, lx, dirfd, ptr, false)
}

fn target_at(s: &Space, lx: &mut Lx, dirfd: i64, ptr: u64, last: bool) -> Result<Target, i64> {
    let p = cstr(lx, s.root, ptr, 4096)?;
    let from = base(s, lx, dirfd, p)?;
    match linux_path(lx.view, &from, p, last)? {
        // A deleted file has no name.
        Target::Arcane(t) if is_gone(t.as_str()) && !p.is_empty() => Err(-ENOENT),
        Target::Made(t) if last && procfs::is_fd(t.as_str()) => made::fd(t.as_str()).map(Target::Fd),
        t => Ok(t),
    }
}

/// A Linux path (from `cwd`) in arcane's tree, links followed (`last`: the
/// last name too).
pub fn linux_path(view: Option<&View>, cwd: &Path, p: &[u8], last: bool) -> Result<Target, i64> {
    follow(view, cwd, p, last, &mut |at, buf| link_of(at, buf))
}

/// What the link `at` names, if it is one.
fn link_of(at: &str, buf: &mut [u8]) -> Option<usize> {
    if is_made(at) {
        return made::link(at, buf);
    }
    if files().info(at).ok()?.kind != jfs::Kind::Link {
        return None;
    }
    files().read(at, 0, buf)
}

/// May a Linux program (with this view, if any) change arcane path `p`?
pub fn may_change(view: Option<&View>, p: &str) -> bool {
    let its = match view {
        Some(v) => v.may_change(p) && !is_gone(p),
        None => linux_may_write(p),
    };
    its && !fs::is_private(p) && !fs::holds_private(p) && fs::program_may_write(p)
}

/// A path in arcane's tree (not a device) that the program may change.
fn writable(lx: &Lx, t: Target) -> Result<Path, i64> {
    match t {
        Target::Arcane(p) if may_change(lx.view, p.as_str()) => Ok(p),
        Target::Arcane(_) => Err(-EACCES),
        _ => Err(-EPERM),
    }
}

/// A file's inode number: a hash of its path, in 32 bits (i386 programs'
/// `stat` refuses larger ones with EOVERFLOW).
pub fn ino(name: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in name {
        h = (h ^ *b as u64).wrapping_mul(0x100_0000_01b3);
    }
    (h ^ h >> 32) as u32 as u64 | 1
}

fn meta(lx: &Lx, t: Target) -> Result<Meta, i64> {
    let dev = |rdev| Ok(Meta { kind: Kind::Char, size: 0, ino: rdev, writable: true, rdev, mtime: super::misc::boot_unix() });
    match t {
        Target::Null => dev(0x103),
        Target::Zero => dev(0x105),
        Target::Random => dev(0x109),
        Target::Full => dev(0x107),
        Target::Tty => dev(0x500),
        Target::Snd(what) if !super::snd::there(what) => Err(-ENOENT),
        Target::Snd(what) => dev(match what {
            Snd::Control => 0x7400,
            Snd::Play => 0x7410,
            Snd::Record => 0x7418,
        }),
        Target::Made(p) => made::meta(p.as_str()),
        Target::Fd(f) => match f {
            Fd::Tty => meta(lx, Target::Tty),
            Fd::Null => meta(lx, Target::Null),
            Fd::Zero => meta(lx, Target::Zero),
            Fd::Random => meta(lx, Target::Random),
            Fd::Full => meta(lx, Target::Full),
            Fd::Pcm { id, .. } => meta(lx, Target::Snd(super::snd::what(id))),
            Fd::Ctl { .. } => meta(lx, Target::Snd(Snd::Control)),
            Fd::File { open } | Fd::Dir { open } => meta(lx, kept(opens::get(open).path)),
            f => meta_fd(f),
        },
        Target::Arcane(p) => {
            let ps = p.as_str();
            if fs::is_private(ps) {
                return Err(-ENOENT);
            }
            let i = match files().info(ps) {
                Ok(i) => i,
                Err(e) => {
                    // A socket's name lives with the socket, not on the disk.
                    let ino = super::sock::named(ps).ok_or(errno(e))?;
                    return Ok(Meta { kind: Kind::Socket, size: 0, ino, writable: true, rdev: 0, mtime: super::misc::boot_unix() });
                }
            };
            Ok(Meta {
                kind: match i.kind {
                    jfs::Kind::Folder => Kind::Dir,
                    jfs::Kind::File => Kind::File,
                    jfs::Kind::Link => Kind::Link,
                },
                size: i.size as u64,
                ino: ino(ps.as_bytes()),
                writable: fs::program_may_write(ps) && lx.view.is_none_or(|v| v.open(ps)),
                rdev: 0,
                mtime: super::misc::boot_unix(),
            })
        }
    }
}

/// What `stat` tells of an open file that has no path.
pub fn meta_fd(f: Fd) -> Result<Meta, i64> {
    let made = |kind, ino: u64| Ok(Meta { kind, size: 0, ino, writable: true, rdev: 0, mtime: super::misc::boot_unix() });
    match f {
        Fd::Pipe { id, write, .. } => Ok(Meta { writable: write, ..made(Kind::Fifo, 0x1000 + id as u64)? }),
        Fd::Sock { id, .. } => made(Kind::Socket, super::sock::ino(id)),
        Fd::Inet { id, .. } => made(Kind::Socket, super::inet::ino(id)),
        Fd::Mem { id, gen, .. } => Ok(memory(id, gen)),
        Fd::Epoll { id, .. } | Fd::Event { id, .. } | Fd::Timer { id, .. } | Fd::Notify { id, .. } => made(Kind::File, 0x4000 + id as u64),
        Fd::Signals { .. } => made(Kind::File, 0x5000),
        _ => Err(-EBADF),
    }
}

/// What `stat` tells of a memfd, by a name in /dev/shm or without.
pub fn memory(id: u8, gen: u16) -> Meta {
    let size = super::memfd::size(id, gen).unwrap_or(0);
    Meta { kind: Kind::File, size, ino: 0x3000 + id as u64, writable: true, rdev: procfs::SHM_DEV, mtime: super::misc::boot_unix() }
}

fn fd_meta(s: &Space, lx: &mut Lx, fd: i64) -> Result<Meta, i64> {
    let t = if fd == AT_FDCWD { kept(s.cwd) } else { Target::Fd(*lx.fds.get(fd).ok_or(-EBADF)?) };
    meta(lx, t)
}

pub fn open(s: &mut Space, lx: &mut Lx, dirfd: i64, ptr: u64, flags: u32) -> Result<i64, i64> {
    let name = cstr(lx, s.root, ptr, 4096)?;
    if let Some(r) = super::netconf::open(lx, name, flags) {
        return r;
    }
    let excl_new = flags & (O_CREAT | O_EXCL) == O_CREAT | O_EXCL;
    let t = target_at(s, lx, dirfd, ptr, flags & O_NOFOLLOW == 0 && !excl_new)?;
    if let Target::Arcane(p) = t {
        if let Ok(i) = files().info(p.as_str()) {
            if i.kind == jfs::Kind::Link {
                return Err(if excl_new { -EEXIST } else { -ELOOP });
            }
        }
    }
    let acc = flags & O_ACCMODE;
    let fd = match t {
        Target::Null => Fd::Null,
        Target::Zero => Fd::Zero,
        Target::Random => Fd::Random,
        Target::Full => Fd::Full,
        Target::Tty => Fd::Tty,
        Target::Snd(what) => super::snd::open(what, flags & 0o4000 != 0)?,
        // What another file is (a memfd shared again, often): that file
        // again, from its start.
        Target::Fd(f) => match f {
            _ if excl_new => return Err(-EEXIST),
            Fd::Mem { id, gen, ro, .. } => Fd::Mem { id, gen, pos: 0, ro: ro || acc == O_RDONLY },
            Fd::File { open } => {
                let Open { path, flags: was, .. } = *opens::get(open);
                Fd::File { open: opens::new(&path, if was & O_ACCMODE == O_RDONLY { was } else { flags })? }
            }
            Fd::Dir { open } => Fd::Dir { open: opens::new(&opens::get(open).path.clone(), flags)? },
            // It holds numbers that are its program's own.
            Fd::Epoll { .. } => return Err(-ENXIO),
            // As Linux: what has no file behind it is not opened again.
            Fd::Sock { .. } | Fd::Inet { .. } | Fd::Event { .. } | Fd::Timer { .. } | Fd::Notify { .. } | Fd::Signals { .. } => return Err(-ENXIO),
            // Another stream, if there is room for one.
            Fd::Pcm { id, .. } => super::snd::open(super::snd::what(id), flags & 0o4000 != 0)?,
            Fd::Ctl { .. } => super::snd::open(Snd::Control, flags & 0o4000 != 0)?,
            // The end asked for; to read and write, which jinxed's pipes
            // have no end for, the same one.
            Fd::Pipe { id, gen, write, .. } => {
                Fd::Pipe { id, gen, write: if acc == O_RDWR { write } else { acc == O_WRONLY }, nonblock: flags & super::pipe::O_NONBLOCK as u32 != 0 }
            }
            f => f,
        },
        Target::Made(p) => made::open(lx, &p, flags)?,
        Target::Arcane(p) => {
            let ps = p.as_str();
            if fs::is_private(ps) {
                return Err(-EACCES);
            }
            let changes = acc != O_RDONLY || flags & (O_CREAT | O_TRUNC) != 0;
            let excl = flags & (O_CREAT | O_EXCL) == O_CREAT | O_EXCL;
            match files().info(ps) {
                Ok(i) if i.kind == jfs::Kind::Folder => {
                    if excl {
                        return Err(-EEXIST);
                    }
                    if acc != O_RDONLY {
                        return Err(-EISDIR);
                    }
                    Fd::Dir { open: opens::new(&p, flags)? }
                }
                Ok(_) => {
                    if excl {
                        return Err(-EEXIST);
                    }
                    if flags & O_DIRECTORY != 0 {
                        return Err(-ENOTDIR);
                    }
                    if changes {
                        writable(lx, t)?;
                    }
                    if flags & O_TRUNC != 0 && acc != O_RDONLY {
                        files().create(ps, &[]).map_err(errno)?;
                    }
                    Fd::File { open: opens::new(&p, flags)? }
                }
                Err(jfs::Error::NotFound) if flags & O_CREAT != 0 => {
                    writable(lx, t)?;
                    files().create(ps, &[]).map_err(errno)?;
                    Fd::File { open: opens::new(&p, flags)? }
                }
                Err(e) => return Err(errno(e)),
            }
        }
    };
    lx.fds.open(fd, flags & O_CLOEXEC != 0).ok_or_else(|| {
        super::io::dirty();
        -EMFILE
    })
}

fn set_pos(lx: &mut Lx, fd: i64, to: u64) {
    match lx.fds.get(fd) {
        Some(Fd::File { open }) => opens::get(*open).pos = to,
        Some(Fd::Mem { pos, .. }) => *pos = to,
        _ => {}
    }
}

/// A file in memory that holds `text`, to read from its start.
pub fn text(text: &[u8]) -> Result<Fd, i64> {
    let (id, gen) = super::memfd::new_unnamed(text.len() as u64)?;
    let mut piece = [0u8; 512];
    for (i, part) in text.chunks(512).enumerate() {
        let piece = &mut piece[..part.len()];
        piece.copy_from_slice(part);
        if super::memfd::copy(id, gen, i as u64 * 512, piece, true) < part.len() {
            return Err(-ENOMEM);
        }
    }
    Ok(Fd::Mem { id, gen, pos: 0, ro: true })
}

/// The Linux program `id`, just started, reads `from` as its standard
/// input.
pub fn set_input(id: u32, from: Fd) {
    let Some(at) = sched::slot_of(id).map(sched::linux_of).filter(|&at| at != 0) else { return };
    if let Some(fd) = super::signal::lx_at(at).fds.get(0) {
        *fd = from;
    }
}

pub fn read(s: &mut Space, lx: &mut Lx, fd: i64, buf: u64, len: u64, at: Option<u64>) -> Result<i64, i64> {
    let len = len.min(IO_MAX);
    let root = s.root;
    match *lx.fds.get(fd).ok_or(-EBADF)? {
        Fd::Tty if at.is_some() => Err(-ESPIPE),
        Fd::Tty => super::tty::read(lx, root, buf, len),
        Fd::Pipe { .. } if at.is_some() => Err(-ESPIPE),
        Fd::Pipe { write: true, .. } => Err(-EBADF),
        Fd::Pipe { id, gen, nonblock, .. } => super::pipe::read(lx, root, id, gen, nonblock, buf, len),
        Fd::Sock { .. } if at.is_some() => Err(-ESPIPE),
        Fd::Sock { .. } => super::sock::read(lx, root, fd, buf, len),
        Fd::Inet { .. } if at.is_some() => Err(-ESPIPE),
        Fd::Inet { .. } => super::inet::read(lx, root, fd, buf, len),
        Fd::Mem { id, gen, pos, .. } => {
            let n = super::memfd::read(lx, root, id, gen, at.unwrap_or(pos), buf, len)?;
            if at.is_none() {
                set_pos(lx, fd, pos + n as u64);
            }
            Ok(n)
        }
        Fd::Event { id, gen, nonblock } => super::event::read_event(lx, root, id, gen, nonblock, buf, len),
        Fd::Timer { id, gen, nonblock } => super::event::read_timer(lx, root, id, gen, nonblock, buf, len),
        Fd::Notify { id, gen, nonblock } => super::notify::read(lx, root, id, gen, nonblock, buf, len),
        Fd::Signals { mask, nonblock } => super::notify::read_signals(lx, root, mask, nonblock, buf, len),
        Fd::Ctl { .. } => super::snd::read_events(lx, root, fd, buf, len),
        Fd::Epoll { .. } | Fd::Pcm { .. } => Err(-EINVAL),
        Fd::Null => Ok(0),
        Fd::Zero | Fd::Full => {
            user(lx, root, buf, len, true).ok_or(-EFAULT)?.fill(0);
            Ok(len as i64)
        }
        Fd::Random => {
            rng::bytes(user(lx, root, buf, len, true).ok_or(-EFAULT)?);
            Ok(len as i64)
        }
        Fd::Dir { .. } => Err(-EISDIR),
        Fd::File { open } => {
            let Open { path, pos, flags } = *opens::get(open);
            if flags & O_ACCMODE == O_WRONLY {
                return Err(-EBADF);
            }
            let from = at.unwrap_or(pos);
            if made::is_long(path.as_str()) {
                let mut text = [0u8; jinxed::linux::PAGE as usize];
                let n = made::read(path.as_str(), from, &mut text[..len.min(jinxed::linux::PAGE) as usize])?;
                user(lx, root, buf, n as u64, true).ok_or(-EFAULT)?.copy_from_slice(&text[..n]);
                if at.is_none() {
                    set_pos(lx, fd, from + n as u64);
                }
                return Ok(n as i64);
            }
            let dest = user(lx, root, buf, len, true).ok_or(-EFAULT)?;
            let n = match u32::try_from(from) {
                _ if is_made(path.as_str()) => made::read(path.as_str(), from, dest)?,
                Ok(f) => files().read(path.as_str(), f, dest).ok_or(-EIO)?,
                Err(_) => 0,
            };
            if at.is_none() {
                set_pos(lx, fd, from + n as u64);
            }
            Ok(n as i64)
        }
        Fd::Free => Err(-EBADF),
    }
}

/// Writes `data` at `at` in the file `path`, growing it as needed.
fn write_at(path: &str, at: u64, data: &[u8]) -> Result<(), i64> {
    let size = files().info(path).map_err(errno)?.size as u64;
    let end = at.checked_add(data.len() as u64).ok_or(-EFBIG)?;
    if end > u32::MAX as u64 || at > size + HOLE_MAX {
        return Err(-EFBIG);
    }
    let mut size_now = size;
    while size_now < at {
        let n = (at - size_now).min(ZEROS.len() as u64);
        files().append(path, &ZEROS[..n as usize]).map_err(errno)?;
        size_now += n;
    }
    let inside = size_now.saturating_sub(at).min(data.len() as u64) as usize;
    if inside > 0 {
        files().put(path, at as u32, &data[..inside]).map_err(errno)?;
    }
    if inside < data.len() {
        files().append(path, &data[inside..]).map_err(errno)?;
    }
    Ok(())
}

pub fn write(lx: &mut Lx, root: u64, fd: i64, buf: u64, len: u64, at: Option<u64>) -> Result<i64, i64> {
    let len = len.min(IO_MAX);
    let f = *lx.fds.get(fd).ok_or(-EBADF)?;
    match f {
        Fd::Pipe { .. } if at.is_some() => return Err(-ESPIPE),
        Fd::Pipe { write: false, .. } => return Err(-EBADF),
        Fd::Pipe { id, gen, nonblock, .. } => return super::pipe::write(lx, root, id, gen, nonblock, buf, len),
        Fd::Sock { .. } if at.is_some() => return Err(-ESPIPE),
        Fd::Sock { .. } => return super::sock::write(lx, root, fd, buf, len),
        Fd::Inet { .. } if at.is_some() => return Err(-ESPIPE),
        Fd::Inet { .. } => return super::inet::write(lx, root, fd, buf, len),
        Fd::Mem { ro: true, .. } => return Err(-EBADF),
        Fd::Mem { id, gen, pos, .. } => {
            let n = super::memfd::write(lx, root, id, gen, at.unwrap_or(pos), buf, len)?;
            if at.is_none() {
                set_pos(lx, fd, pos + n as u64);
            }
            return Ok(n);
        }
        Fd::Event { id, gen, nonblock } => return super::event::write_event(lx, root, id, gen, nonblock, buf, len),
        Fd::Timer { .. } | Fd::Epoll { .. } | Fd::Notify { .. } | Fd::Signals { .. } | Fd::Pcm { .. } | Fd::Ctl { .. } => return Err(-EINVAL),
        _ => {}
    }
    let data = user(lx, root, buf, len, false).ok_or(-EFAULT)?;
    match f {
        Fd::Tty if at.is_some() => Err(-ESPIPE),
        Fd::Tty => {
            // jyu lets other tasks run while it writes, and one of them may
            // unmap the buffer: copy it a piece at a time, checked each time.
            let mut done = 0;
            let mut piece = [0u8; 1024];
            while done < len {
                let n = (len - done).min(piece.len() as u64);
                let src = user(lx, root, buf + done, n, false).ok_or(-EFAULT)?;
                piece[..n as usize].copy_from_slice(src);
                super::tty::write(&piece[..n as usize]);
                done += n;
            }
            let _ = data;
            Ok(len as i64)
        }
        Fd::Null | Fd::Zero | Fd::Random => Ok(len as i64),
        Fd::Full => Err(-ENOSPC),
        Fd::Dir { .. } | Fd::Pipe { .. } => Err(-EBADF),
        Fd::Sock { .. } | Fd::Inet { .. } | Fd::Mem { .. } | Fd::Event { .. } | Fd::Timer { .. } | Fd::Epoll { .. } | Fd::Notify { .. } | Fd::Signals { .. } | Fd::Pcm { .. } | Fd::Ctl { .. } => Err(-EBADF),
        Fd::File { open } => {
            let Open { path, pos, flags } = *opens::get(open);
            if flags & O_ACCMODE == O_RDONLY {
                return Err(-EBADF);
            }
            let p = path.as_str();
            if is_made(p) {
                return made::write(p, data).map(|_| len as i64);
            }
            let to = match at {
                Some(a) => a,
                None if flags & O_APPEND != 0 => files().info(p).map_err(errno)?.size as u64,
                None => pos,
            };
            write_at(p, to, data)?;
            if at.is_none() {
                set_pos(lx, fd, to + len);
            }
            Ok(len as i64)
        }
        Fd::Free => Err(-EBADF),
    }
}

/// `readv` and `writev`.
/// `readv`/`writev`, and with `at` `preadv`/`pwritev` (the file offset is
/// left as it is).
pub fn vector(s: &mut Space, lx: &mut Lx, fd: i64, iov: u64, count: u64, out: bool, pos: Option<u64>) -> Result<i64, i64> {
    if pos.is_some_and(|a| a > i64::MAX as u64) {
        return Err(-EINVAL);
    }
    if count > 1024 {
        return Err(-EINVAL);
    }
    let mut total: i64 = 0;
    for i in 0..count {
        let at = iov.checked_add(i * 16).ok_or(-EFAULT)?;
        let entry = user(lx, s.root, at, 16, false).ok_or(-EFAULT)?;
        let base = u64::from_le_bytes(entry[0..8].try_into().unwrap());
        let len = u64::from_le_bytes(entry[8..16].try_into().unwrap());
        if len == 0 {
            continue;
        }
        let off = pos.map(|a| a + total as u64);
        let r = if out { write(lx, s.root, fd, base, len, off) } else { read(s, lx, fd, base, len, off) };
        match r {
            Ok(n) => {
                total += n;
                if (n as u64) < len {
                    break;
                }
            }
            Err(e) if total == 0 => return Err(e),
            Err(_) => break,
        }
    }
    Ok(total)
}

pub fn stat(s: &mut Space, lx: &mut Lx, dirfd: i64, ptr: u64, buf: u64, flags: u64, x: bool) -> Result<i64, i64> {
    let name = if ptr == 0 { b"" } else { cstr(lx, s.root, ptr, 4096)? };
    let empty = name.is_empty();
    // A folder named through a link is no link itself.
    let last = flags & AT_SYMLINK_NOFOLLOW == 0 || [&b"/"[..], b"/.", b"/.."].iter().any(|e| name.ends_with(e));
    let m = if empty && flags & AT_EMPTY_PATH != 0 {
        fd_meta(s, lx, dirfd)?
    } else {
        let t = target_at(s, lx, dirfd, ptr, last)?;
        meta(lx, t)?
    };
    if x {
        user(lx, s.root, buf, 256, true).ok_or(-EFAULT)?.copy_from_slice(&statx(&m));
    } else {
        user(lx, s.root, buf, 144, true).ok_or(-EFAULT)?.copy_from_slice(&jinxed::linux::abi::stat(&m));
    }
    Ok(0)
}

/// `statfs`/`fstatfs` (`path` or `fd`): what Linux tells of a plain disk.
/// shortcut: a USB stick's figures are made up, until `media` counts its
/// free clusters.
pub fn statfs(s: &mut Space, lx: &mut Lx, path: Option<u64>, fd: i64, buf: u64) -> Result<i64, i64> {
    let t = match path {
        Some(p) => target(s, lx, AT_FDCWD, p)?,
        None => Target::Fd(*lx.fds.get(fd).ok_or(-EBADF)?),
    };
    meta(lx, t)?;
    let t = if let Target::Fd(Fd::File { open } | Fd::Dir { open }) = t { kept(opens::get(open).path) } else { t };
    let memory = || {
        let (blocks, free) = super::memfd::space();
        (procfs::place("/dev/shm").1, blocks, free)
    };
    let (kind, blocks, free) = match t {
        Target::Made(p) if procfs::place(p.as_str()).0 == procfs::SHM_DEV => memory(),
        Target::Fd(Fd::Mem { .. }) => memory(),
        Target::Made(p) => (procfs::place(p.as_str()).1, 0, 0),
        Target::Arcane(p) if fs::same_disk(p.as_str(), "/arcane") => {
            let u = crate::disk::files().usage();
            (0xEF53, u.sectors as u64 / 8, (u.sectors - u.used) as u64 / 8)
        }
        _ => (0xEF53, 1 << 20, 1 << 19),
    };
    let mut b = [0u8; 120];
    let fields: [(usize, u64); 9] =
        [(0, kind), (8, 4096), (16, blocks), (24, free), (32, free), (40, 1 << 16), (48, 1 << 15), (64, 255), (72, 4096)];
    for (at, v) in fields {
        b[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }
    user(lx, s.root, buf, 120, true).ok_or(-EFAULT)?.copy_from_slice(&b);
    Ok(0)
}

pub fn lseek(lx: &mut Lx, fd: i64, off: i64, whence: u64) -> Result<i64, i64> {
    match lx.fds.get(fd).ok_or(-EBADF)? {
        Fd::File { open } => {
            let Open { path, pos, .. } = opens::get(*open);
            let from = match whence {
                0 => 0,
                1 => *pos as i64,
                2 if is_made(path.as_str()) => return Err(-EINVAL),
                2 => files().info(path.as_str()).map_err(errno)?.size as i64,
                _ => return Err(-EINVAL),
            };
            let to = from.checked_add(off).filter(|t| *t >= 0).ok_or(-EINVAL)?;
            *pos = to as u64;
            Ok(to)
        }
        Fd::Dir { open } if off == 0 && whence == 0 => {
            opens::get(*open).pos = 0;
            Ok(0)
        }
        Fd::Mem { id, gen, pos, .. } => {
            let from = match whence {
                0 => 0,
                1 => *pos as i64,
                2 => super::memfd::size(*id, *gen).unwrap_or(0) as i64,
                _ => return Err(-EINVAL),
            };
            let to = from.checked_add(off).filter(|t| *t >= 0).ok_or(-EINVAL)?;
            *pos = to as u64;
            Ok(to)
        }
        Fd::Null | Fd::Zero | Fd::Random | Fd::Full => Ok(0),
        _ => Err(-ESPIPE),
    }
}

pub fn access(s: &mut Space, lx: &mut Lx, dirfd: i64, ptr: u64, mode: u64) -> Result<i64, i64> {
    let t = target(s, lx, dirfd, ptr)?;
    let m = meta(lx, t)?;
    if mode & 2 != 0 && !m.writable {
        return Err(-EACCES);
    }
    Ok(0)
}

pub fn getdents(lx: &mut Lx, root: u64, fd: i64, buf: u64, len: u64) -> Result<i64, i64> {
    let (folder, from) = match lx.fds.get(fd) {
        Some(Fd::Dir { open }) => {
            let o = opens::get(*open);
            (o.path, o.pos as u32)
        }
        Some(_) => return Err(-ENOTDIR),
        None => return Err(-EBADF),
    };
    let out = user(lx, root, buf, len.min(IO_MAX), true).ok_or(-EFAULT)?;
    if is_made(folder.as_str()) {
        let (mut used, mut next, mut full) = (0, from as u64, false);
        made::list(folder.as_str(), next, |name, kind, n| match dirent64(&mut out[used..], ino(name.as_bytes()), n + 1, kind, name.as_bytes()) {
            Some(k) => {
                (used, next) = (used + k, n + 1);
                true
            }
            None => {
                full = true;
                false
            }
        })?;
        if used == 0 && full {
            return Err(-EINVAL);
        }
        if let Some(Fd::Dir { open }) = lx.fds.get(fd) {
            opens::get(*open).pos = next;
        }
        return Ok(used as i64);
    }
    // The trees jinxed makes are in the program's `/`, whatever is on the disk.
    let top = shown(lx.view, folder.as_str()).as_str() == "/";
    let (mut used, mut index, mut full) = (0usize, 0u32, false);
    let mut add = |name: &[u8], kind: Kind| {
        if full {
            return;
        }
        if index >= from {
            match dirent64(&mut out[used..], ino(name), index as u64 + 1, kind, name) {
                Some(n) => used += n,
                None => {
                    full = true;
                    return;
                }
            }
        }
        index += 1;
    };
    add(b".", Kind::Dir);
    add(b"..", Kind::Dir);
    let made = |name: &str| top && matches!(name, "proc" | "sys" | "dev");
    for name in ["proc", "sys", "dev"].iter().filter(|n| made(n)) {
        add(name.as_bytes(), Kind::Dir);
    }
    let dir = folder.as_str();
    files().list(dir, &mut |name, is_folder| {
        let mut whole = [0u8; 2 * fs::MAX_PATH + 1];
        let parts = [dir.as_bytes(), b"/", name.as_bytes()];
        let mut n = 0;
        for p in parts {
            let k = p.len().min(whole.len() - n);
            whole[n..n + k].copy_from_slice(&p[..k]);
            n += k;
        }
        let whole = core::str::from_utf8(&whole[..n]).unwrap_or("");
        let whole = if dir == "/" { &whole[1..] } else { whole };
        if !fs::is_private(whole) && !is_gone(whole) && !made(name) {
            add(name.as_bytes(), if is_folder { Kind::Dir } else { Kind::File });
        }
    });
    if used == 0 && full {
        return Err(-EINVAL);
    }
    if let Some(Fd::Dir { open }) = lx.fds.get(fd) {
        opens::get(*open).pos = index as u64;
    }
    Ok(used as i64)
}

pub fn getcwd(s: &mut Space, lx: &mut Lx, buf: u64, size: u64) -> Result<i64, i64> {
    let cwd = s.cwd;
    let cwd = shown(lx.view, cwd.as_str());
    let b = cwd.as_str().as_bytes();
    let n = b.len() as u64 + 1;
    if size < n {
        return Err(-ERANGE);
    }
    let out = user(lx, s.root, buf, n, true).ok_or(-EFAULT)?;
    out[..b.len()].copy_from_slice(b);
    out[b.len()] = 0;
    Ok(n as i64)
}

fn enter(s: &mut Space, lx: &Lx, t: Target) -> Result<i64, i64> {
    match (t, meta(lx, t)?.kind) {
        (Target::Arcane(p) | Target::Made(p), Kind::Dir) => {
            s.cwd = p;
            Ok(0)
        }
        _ => Err(-ENOTDIR),
    }
}

pub fn chdir(s: &mut Space, lx: &mut Lx, ptr: u64) -> Result<i64, i64> {
    let t = match target(s, lx, AT_FDCWD, ptr)? {
        Target::Fd(Fd::Dir { open }) => kept(opens::get(open).path),
        t => t,
    };
    enter(s, lx, t)
}

pub fn fchdir(s: &mut Space, lx: &mut Lx, fd: i64) -> Result<i64, i64> {
    match *lx.fds.get(fd).ok_or(-EBADF)? {
        Fd::Dir { open } => enter(s, lx, kept(opens::get(open).path)),
        _ => Err(-ENOTDIR),
    }
}

pub fn mkdir(s: &mut Space, lx: &mut Lx, dirfd: i64, ptr: u64) -> Result<i64, i64> {
    let t = target_link(s, lx, dirfd, ptr)?;
    if !matches!(t, Target::Arcane(_)) {
        return Err(if meta(lx, t).is_ok() { -EEXIST } else { -EACCES });
    }
    let p = writable(lx, t)?;
    files().make_folder(p.as_str()).map_err(errno)?;
    Ok(0)
}

pub fn unlink(s: &mut Space, lx: &mut Lx, dirfd: i64, ptr: u64, flags: u64) -> Result<i64, i64> {
    let t = target_link(s, lx, dirfd, ptr)?;
    if let Target::Made(p) = t {
        return made::unlink(lx, p.as_str(), flags & AT_REMOVEDIR != 0);
    }
    let p = writable(lx, t)?;
    let folder = match files().info(p.as_str()) {
        Ok(i) => i.kind == jfs::Kind::Folder,
        Err(_) if flags & AT_REMOVEDIR == 0 && super::sock::unname(p.as_str()) => return Ok(0),
        Err(e) => return Err(errno(e)),
    };
    match (folder, flags & AT_REMOVEDIR != 0) {
        (true, false) => Err(-EISDIR),
        (false, true) => Err(-ENOTDIR),
        (true, true) => files().delete(p.as_str()).map(|_| 0).map_err(errno),
        (false, false) => delete_file(&p).map(|_| 0),
    }
}

/// Deletes the file (or link) at `p`; a program that still has it open or
/// mapped keeps it.
fn delete_file(p: &Path) -> Result<(), i64> {
    if opens::park(p).is_some() {
        return Ok(());
    }
    files().delete(p.as_str()).map_err(errno)
}

/// The name in /dev/shm that `t` is.
fn shared(t: &Target) -> Option<&str> {
    if let Target::Made(p) = t { shm::name_in(p.as_str()) } else { None }
}

pub fn rename(s: &mut Space, lx: &mut Lx, d1: i64, p1: u64, d2: i64, p2: u64, flags: u32) -> Result<i64, i64> {
    // Two names cannot change places here (RENAME_EXCHANGE).
    if flags & !RENAME_NOREPLACE != 0 {
        return Err(-EINVAL);
    }
    let from = target_link(s, lx, d1, p1)?;
    let to = target_link(s, lx, d2, p2)?;
    match (shared(&from), shared(&to)) {
        (Some(a), Some(b)) => return shm::rename(lx.view, a, b, flags & RENAME_NOREPLACE == 0),
        (None, None) => {}
        // Another disk, for mv: it copies.
        _ => return Err(-EXDEV),
    }
    let from = writable(lx, from)?;
    let to = writable(lx, to)?;
    if from == to {
        return Ok(0);
    }
    // Between disks (jfs and a stick, or two sticks): refused before
    // anything is deleted, as Linux does, so that mv copies instead.
    if !fs::same_disk(from.as_str(), to.as_str()) {
        return Err(-EXDEV);
    }
    let from_folder = files().info(from.as_str()).map_err(errno)?.kind == jfs::Kind::Folder;
    let same = fs::same_path(from.as_str(), to.as_str());
    if !same && fs::is_within(to.as_str(), from.as_str()) {
        return Err(-EINVAL);
    }
    // Linux replaces what `to` names.
    match files().info(to.as_str()) {
        // The same file of a stick, in other letters.
        Ok(_) if same => {}
        Ok(_) if flags & RENAME_NOREPLACE != 0 => return Err(-EEXIST),
        Ok(i) => {
            let to_folder = i.kind == jfs::Kind::Folder;
            if to_folder && !from_folder {
                return Err(-EISDIR);
            }
            if !to_folder && from_folder {
                return Err(-ENOTDIR);
            }
            // shortcut: a program that has `to` open keeps it under another
            // name, so for a moment the disk has no `to`; one table write
            // for both names when power cuts there matter.
            let Some(kept) = opens::park(&to) else {
                files().replace(from.as_str(), to.as_str()).map_err(errno)?;
                opens::rename(&from, &to);
                return Ok(0);
            };
            if let Err(e) = files().rename(from.as_str(), to.as_str()) {
                if files().rename(kept.as_str(), to.as_str()).is_ok() {
                    opens::rename(&kept, &to);
                }
                return Err(errno(e));
            }
            opens::rename(&from, &to);
            return Ok(0);
        }
        Err(jfs::Error::NotFound) => {}
        Err(e) => return Err(errno(e)),
    }
    files().rename(from.as_str(), to.as_str()).map_err(errno)?;
    opens::rename(&from, &to);
    Ok(0)
}

/// `fsync` and `fdatasync`, `syncfs`, and for all files `sync` and `msync`.
pub fn sync() -> Result<i64, i64> {
    files().sync().map(|_| 0).map_err(errno)
}

pub fn readlink(s: &mut Space, lx: &mut Lx, dirfd: i64, ptr: u64, buf: u64, size: u64) -> Result<i64, i64> {
    let mut to = [0u8; fs::MAX_PATH];
    let at = match target_link(s, lx, dirfd, ptr)? {
        Target::Arcane(p) => p,
        Target::Made(p) => {
            made::meta(p.as_str())?;
            let n = made::link(p.as_str(), &mut to).ok_or(-EINVAL)?.min(size as usize);
            user(lx, s.root, buf, n as u64, true).ok_or(-EFAULT)?.copy_from_slice(&to[..n]);
            return Ok(n as i64);
        }
        _ => return Err(-EINVAL),
    };
    if fs::is_private(at.as_str()) {
        return Err(-ENOENT);
    }
    match files().info(at.as_str()).map_err(errno)?.kind {
        jfs::Kind::Link => {
            let n = files().read(at.as_str(), 0, &mut to).ok_or(-EIO)?.min(size as usize);
            user(lx, s.root, buf, n as u64, true).ok_or(-EFAULT)?.copy_from_slice(&to[..n]);
            Ok(n as i64)
        }
        _ => Err(-EINVAL),
    }
}

/// `symlink`/`symlinkat`: the link at `ptr` (from `dirfd`) naming `to`.
pub fn symlink(s: &mut Space, lx: &mut Lx, to: u64, dirfd: i64, ptr: u64) -> Result<i64, i64> {
    let mut name = [0u8; fs::MAX_PATH];
    let t = cstr(lx, s.root, to, 4096)?;
    if t.is_empty() {
        return Err(-ENOENT);
    }
    let n = t.len();
    name.get_mut(..n).ok_or(-ENAMETOOLONG)?.copy_from_slice(t);
    let p = target_link(s, lx, dirfd, ptr)?;
    let p = writable(lx, p)?;
    files().make_link(p.as_str(), &name[..n]).map_err(errno)?;
    Ok(0)
}

fn truncate(p: &str, len: u64) -> Result<i64, i64> {
    let size = files().info(p).map_err(errno)?.size as u64;
    if len > size {
        write_at(p, len, &[])?;
    } else if len == 0 {
        files().create(p, &[]).map_err(errno)?;
    } else if len < size {
        if len > SHRINK_MAX {
            return Err(-EFBIG);
        }
        let pages = len.div_ceil(jinxed::linux::PAGE);
        let at = process::frames().alloc_contiguous(pages).ok_or(-ENOMEM)?;
        // SAFETY: fresh identity-mapped frames, `len` bytes.
        let buf = unsafe { core::slice::from_raw_parts_mut(at as *mut u8, len as usize) };
        let r = match files().read(p, 0, buf) {
            Some(n) if n == buf.len() => files().create(p, buf).map_err(errno),
            _ => Err(-EIO),
        };
        process::frames().free_contiguous(at, pages);
        r?;
    }
    Ok(0)
}

pub fn truncate_path(s: &mut Space, lx: &mut Lx, ptr: u64, len: u64) -> Result<i64, i64> {
    let p = target(s, lx, AT_FDCWD, ptr)?;
    if let Some(name) = shared(&p) {
        let (id, gen) = shm::get(lx.view, name).ok_or(-ENOENT)?;
        return super::memfd::resize(id, gen, len).map(|_| 0);
    }
    let p = writable(lx, p)?;
    truncate(p.as_str(), len)
}

pub fn ftruncate(lx: &mut Lx, fd: i64, len: u64) -> Result<i64, i64> {
    match *lx.fds.get(fd).ok_or(-EBADF)? {
        Fd::File { open } => {
            let Open { path, flags, .. } = opens::get(open);
            if *flags & O_ACCMODE == O_RDONLY {
                return Err(-EBADF);
            }
            truncate(path.as_str(), len)
        }
        Fd::Mem { ro: true, .. } => Err(-EINVAL),
        Fd::Mem { id, gen, .. } => super::memfd::resize(id, gen, len).map(|_| 0),
        _ => Err(-EINVAL),
    }
}

/// `fallocate`: memfds grow; files are left as they are.
pub fn fallocate(lx: &mut Lx, fd: i64, mode: u64, off: u64, len: u64) -> Result<i64, i64> {
    match *lx.fds.get(fd).ok_or(-EBADF)? {
        Fd::Mem { ro: true, .. } => Err(-EBADF),
        Fd::Mem { id, gen, .. } if mode == 0 => {
            let end = off.checked_add(len).ok_or(-EFBIG)?;
            if end > super::memfd::size(id, gen).unwrap_or(0) {
                super::memfd::resize(id, gen, end)?;
            }
            Ok(0)
        }
        Fd::Mem { .. } | Fd::File { .. } => Err(-EOPNOTSUPP),
        _ => Err(-ENODEV),
    }
}

pub fn dup2(lx: &mut Lx, old: i64, new: i64, flags: u64, plain: bool) -> Result<i64, i64> {
    lx.fds.get(old).ok_or(-EBADF)?;
    if old == new {
        return if plain { Ok(new) } else { Err(-EINVAL) };
    }
    if !(0..MAX_FDS as i64).contains(&new) {
        return Err(-EBADF);
    }
    super::epoll::forget(lx, new);
    let collected = lx.fds.get(new).is_some_and(|f| opens::to_collect(f));
    let r = lx.fds.dup(old, Some(new), flags & O_CLOEXEC as u64 != 0).ok_or(-EBADF);
    if collected {
        super::io::collect();
    }
    r
}

/// How a file is open (`O_RDONLY`...).
pub fn open_flags(f: Fd) -> u32 {
    match f {
        Fd::File { open } => opens::get(open).flags & (O_ACCMODE | O_APPEND),
        Fd::Pipe { write, nonblock, .. } => (if write { O_WRONLY } else { O_RDONLY }) | if nonblock { 0o4000 } else { 0 },
        Fd::Sock { nonblock, .. } | Fd::Inet { nonblock, .. } | Fd::Event { nonblock, .. } | Fd::Timer { nonblock, .. } | Fd::Notify { nonblock, .. } | Fd::Signals { nonblock, .. } | Fd::Pcm { nonblock, .. } | Fd::Ctl { nonblock, .. } => O_RDWR | if nonblock { 0o4000 } else { 0 },
        Fd::Dir { .. } => O_RDONLY | O_DIRECTORY,
        _ => O_RDWR,
    }
}

pub fn fcntl(lx: &mut Lx, root: u64, fd: i64, cmd: u64, arg: u64) -> Result<i64, i64> {
    let f = *lx.fds.get(fd).ok_or(-EBADF)?;
    match cmd {
        // F_GETLK, F_OFD_GETLK: one user and no locks kept, so nothing is
        // ever in the way (l_type F_UNLCK).
        5 | 36 => {
            let lock = super::mem::user(lx, root, arg, 32, true).ok_or(-EFAULT)?;
            lock[..2].copy_from_slice(&2u16.to_le_bytes());
            Ok(0)
        }
        // F_OFD_SETLK, F_OFD_SETLKW: granted, as F_SETLK(W) below.
        37 | 38 => Ok(0),
        0 | 1030 => lx.fds.open_from(f, (arg as usize).min(MAX_FDS), cmd == 1030).ok_or(-EMFILE),
        1 => Ok(lx.fds.cloexec(fd).unwrap_or(false) as i64),
        2 => {
            lx.fds.set_cloexec(fd, arg & 1 != 0);
            Ok(0)
        }
        3 => Ok(open_flags(f) as i64),
        4 => {
            match lx.fds.get(fd) {
                Some(Fd::File { open }) => {
                    let flags = &mut opens::get(*open).flags;
                    *flags = (*flags & !O_APPEND) | (arg as u32 & O_APPEND);
                }
                Some(Fd::Pipe { nonblock, .. } | Fd::Sock { nonblock, .. } | Fd::Inet { nonblock, .. } | Fd::Event { nonblock, .. } | Fd::Timer { nonblock, .. } | Fd::Notify { nonblock, .. } | Fd::Signals { nonblock, .. } | Fd::Pcm { nonblock, .. } | Fd::Ctl { nonblock, .. }) => {
                    *nonblock = arg & 0o4000 != 0
                }
                _ => {}
            }
            Ok(0)
        }
        6 | 7 => Ok(0),
        // F_ADD_SEALS, F_GET_SEALS
        1033 | 1034 => match f {
            Fd::Mem { id, gen, .. } if cmd == 1033 => {
                super::memfd::add_seals(id, gen, arg as u32, super::mem::mapped_writable(id, gen))
            }
            Fd::Mem { id, gen, .. } => Ok(super::memfd::seals(id, gen) as i64),
            _ => Err(-EINVAL),
        },
        _ => Err(-EINVAL),
    }
}

pub fn ioctl(lx: &mut Lx, root: u64, fd: i64, req: u64, arg: u64) -> Result<i64, i64> {
    // FIONREAD on a pipe or a Unix socket: the bytes waiting (Firefox's
    // Wayland proxy asks); FIONBIO: non-blocking or not.
    const FIONREAD: u64 = 0x541B;
    const FIONBIO: u64 = 0x5421;
    match *lx.fds.get(fd).ok_or(-EBADF)? {
        Fd::Inet { .. } => return super::inet::ioctl(lx, root, fd, req, arg),
        Fd::Pcm { .. } => return super::snd::pcm(lx, root, fd, req, arg),
        Fd::Ctl { .. } => return super::snd::control(lx, root, fd, req, arg),
        Fd::Pipe { id, gen, .. } | Fd::Sock { id, gen, .. } if req == FIONREAD => {
            let n = match *lx.fds.get(fd).unwrap() {
                Fd::Pipe { .. } => super::pipe::queued(id, gen),
                _ => super::sock::queued(id, gen),
            };
            user(lx, root, arg, 4, true).ok_or(-EFAULT)?.copy_from_slice(&(n as i32).to_le_bytes());
            return Ok(0);
        }
        Fd::Notify { id, gen, .. } if req == FIONREAD => {
            let n = super::notify::waiting(id, gen) as i32;
            user(lx, root, arg, 4, true).ok_or(-EFAULT)?.copy_from_slice(&n.to_le_bytes());
            return Ok(0);
        }
        Fd::Pipe { .. } | Fd::Sock { .. } if req == FIONBIO => {
            let on = user(lx, root, arg, 4, false).ok_or(-EFAULT)?.iter().any(|b| *b != 0);
            if let Some(Fd::Pipe { nonblock, .. } | Fd::Sock { nonblock, .. }) = lx.fds.get(fd) {
                *nonblock = on;
            }
            return Ok(0);
        }
        _ => {}
    }
    if *lx.fds.get(fd).ok_or(-EBADF)? != Fd::Tty {
        return Err(-ENOTTY);
    }
    let mut put = |bytes: &[u8]| -> Result<i64, i64> {
        user(lx, root, arg, bytes.len() as u64, true).ok_or(-EFAULT)?.copy_from_slice(bytes);
        Ok(0)
    };
    match req {
        0x5401 => put(&termios()),
        0x5413 => {
            let (rows, cols) = crate::console::screen().size();
            put(&winsize(rows as u16, cols as u16))
        }
        0x540F => put(&(sched::current_group() as i32).to_le_bytes()),
        0x5402..=0x5404 | 0x5410 | 0x5414 | 0x5421 => Ok(0),
        _ => Err(-ENOTTY),
    }
}

/// `poll`: waits until one of the files is ready, or `timeout` ms (none:
/// forever).
pub fn poll(lx: &mut Lx, root: u64, fds: u64, n: u64, timeout: Option<u64>) -> Result<i64, i64> {
    let r = poll_inner(lx, root, fds, n, timeout);
    super::io::unwatch(sched::current_slot());
    r
}

fn poll_inner(lx: &mut Lx, root: u64, fds: u64, n: u64, timeout: Option<u64>) -> Result<i64, i64> {
    // As Linux: no more than the files a program may have.
    if n > MAX_FDS as u64 {
        return Err(-EINVAL);
    }
    let until = timeout.map(|t| sched::now_ms().saturating_add(t));
    loop {
        let mut ready = 0;
        let mut deadline = None;
        let pass = super::pipe::Pass::begin();
        for i in 0..n {
            let e = user(lx, root, fds + i * 8, 8, true).ok_or(-EFAULT)?;
            let fd = i32::from_le_bytes(e[0..4].try_into().unwrap()) as i64;
            let events = i16::from_le_bytes(e[4..6].try_into().unwrap());
            let revents: i16 = match lx.fds.get(fd).copied() {
                _ if fd < 0 => 0,
                None => super::io::POLLNVAL,
                Some(f) => {
                    let r = super::io::of(lx, &f, 0) & (events | 0x38);
                    if r == 0 {
                        super::io::watch(lx, &f, 0);
                        deadline = super::io::earlier(deadline, super::io::deadline(lx, &f, 0));
                    }
                    r
                }
            };
            let e = user(lx, root, fds + i * 8, 8, true).ok_or(-EFAULT)?;
            e[6..8].copy_from_slice(&revents.to_le_bytes());
            if revents != 0 {
                ready += 1;
            }
        }
        drop(pass);
        if ready > 0 || until.is_some_and(|u| u <= sched::now_ms()) {
            return Ok(ready);
        }
        super::io::wait(super::io::earlier(until, deadline))?;
    }
}

/// `select` (a `timeval`) and `pselect6` (a `timespec`; its signal mask
/// is not applied): `poll` with bit sets of up to `MAX_FDS` files. The
/// time left is not written back.
pub fn select(lx: &mut Lx, root: u64, a: [u64; 6], spec: bool) -> Result<i64, i64> {
    let n = a[0] as i32;
    if n < 0 || n as usize > MAX_FDS {
        return Err(-EINVAL);
    }
    let timeout = match a[4] {
        0 => None,
        t => {
            let b: [u8; 16] = user(lx, root, t, 16, false).ok_or(-EFAULT)?.try_into().unwrap();
            if spec {
                Some(read_timespec(&b).ok_or(-EINVAL)?.div_ceil(1_000_000))
            } else {
                let (s, us) = (i64::from_le_bytes(b[..8].try_into().unwrap()), i64::from_le_bytes(b[8..].try_into().unwrap()));
                if s < 0 || !(0..1_000_000).contains(&us) {
                    return Err(-EINVAL);
                }
                Some((s as u64).saturating_mul(1000).saturating_add((us as u64).div_ceil(1000)))
            }
        }
    };
    let r = select_inner(lx, root, n as usize, [a[1], a[2], a[3]], timeout);
    super::io::unwatch(sched::current_slot());
    r
}

fn select_inner(lx: &mut Lx, root: u64, n: usize, sets: [u64; 3], timeout: Option<u64>) -> Result<i64, i64> {
    const WORDS: usize = MAX_FDS / 64;
    let words = n.div_ceil(64);
    // What was asked: read, write, exceptional conditions.
    let mut want = [[0u64; WORDS]; 3];
    for (k, at) in sets.iter().enumerate() {
        if *at != 0 {
            let b = user(lx, root, *at, words as u64 * 8, false).ok_or(-EFAULT)?;
            for w in 0..words {
                want[k][w] = u64::from_le_bytes(b[w * 8..w * 8 + 8].try_into().unwrap());
            }
            if n % 64 != 0 {
                want[k][words - 1] &= (1u64 << (n % 64)) - 1;
            }
        }
    }
    let until = timeout.map(|t| sched::now_ms().saturating_add(t));
    loop {
        let mut got = [[0u64; WORDS]; 3];
        let mut ready = 0;
        let mut deadline = None;
        let pass = super::pipe::Pass::begin();
        for fd in 0..n {
            let (w, bit) = (fd / 64, 1u64 << (fd % 64));
            let asked = [0, 1, 2].map(|k| want[k][w] & bit != 0);
            if !asked.iter().any(|x| *x) {
                continue;
            }
            let f = lx.fds.get(fd as i64).copied().ok_or(-EBADF)?;
            let r = super::io::of(lx, &f, 0);
            // POLLIN|POLLHUP|POLLERR, POLLOUT|POLLERR, POLLPRI.
            let is = [r & (super::io::POLLIN | super::io::POLLHUP | 0x8) != 0, r & (super::io::POLLOUT | 0x8) != 0, r & 0x2 != 0];
            let mut any = false;
            for k in 0..3 {
                if asked[k] && is[k] {
                    got[k][w] |= bit;
                    ready += 1;
                    any = true;
                }
            }
            if !any {
                super::io::watch(lx, &f, 0);
                deadline = super::io::earlier(deadline, super::io::deadline(lx, &f, 0));
            }
        }
        drop(pass);
        if ready > 0 || until.is_some_and(|u| u <= sched::now_ms()) {
            for (k, at) in sets.iter().enumerate() {
                if *at != 0 {
                    let b = user(lx, root, *at, words as u64 * 8, true).ok_or(-EFAULT)?;
                    for w in 0..words {
                        b[w * 8..w * 8 + 8].copy_from_slice(&got[k][w].to_le_bytes());
                    }
                }
            }
            return Ok(ready);
        }
        super::io::wait(super::io::earlier(until, deadline))?;
    }
}

/// `ppoll`: `poll` with a `timespec` (null: forever).
pub fn ppoll(lx: &mut Lx, root: u64, fds: u64, n: u64, ts: u64) -> Result<i64, i64> {
    let timeout = if ts == 0 {
        None
    } else {
        let b: [u8; 16] = user(lx, root, ts, 16, false).ok_or(-EFAULT)?.try_into().unwrap();
        Some(read_timespec(&b).ok_or(-EINVAL)?.div_ceil(1_000_000))
    };
    poll(lx, root, fds, n, timeout)
}
