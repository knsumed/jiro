//! A Linux program's files: arcane's tree, a few devices, and jyu.
//!
//! Programs get the rights `.jx` programs have: never the account file,
//! no writes under /arcane/system.

use jinxed::fs::{self, Path};
use jinxed::linux::abi::*;
use jinxed::linux::attrs;
use jinxed::linux::fds::{Fd, MAX_FDS};
use jinxed::linux::opens::is_gone;
use jinxed::linux::procfs::{self, is_made};
use jinxed::linux::jobs::RLIMIT_FSIZE;
use jinxed::linux::pending::SIGXFSZ;
use jinxed::linux::view::{shown, View};

use super::mem::{cstr, bytes, read_into, user};
use super::opens::{self, Open};
use super::{procfs as made, shm, Lx, IO_MAX};
use crate::process::{self, Space};
use crate::sched;

/// Most bytes a hole made by writing past the end may span: jfs has none,
/// zeros are written.
const HOLE_MAX: u64 = 1 << 30;
/// Zeros for filling holes, a piece at a time.
static ZEROS: [u8; 64 << 10] = [0; 64 << 10];
/// Other tasks get a turn each time so many bytes were written.
const TURN: u64 = 1 << 20;
/// Most bytes `truncate` keeps when it shortens a file of a stick, which
/// is written again.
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
pub fn base(s: &Space, lx: &mut Lx, dirfd: i64, p: &[u8]) -> Result<Path, i64> {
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
    let mut b = [0; PATH_MAX];
    let p = cstr(lx, s.root, ptr, &mut b)?;
    target_as(s, lx, dirfd, p, last, 0)
}

/// Most bytes of a path a call takes, with its NUL (as Linux).
const PATH_MAX: usize = 4096;

/// What path `p` names, found as `resolve` (`openat2`) says.
fn target_as(s: &Space, lx: &mut Lx, dirfd: i64, p: &[u8], last: bool, resolve: u64) -> Result<Target, i64> {
    let from = base(s, lx, dirfd, p)?;
    // A name that ends in a slash is a folder's, also through a link.
    let slash = p.len() > 1 && p.ends_with(b"/");
    let t = match walk(lx.view, &from, p, last || slash, resolve)? {
        // A deleted file has no name.
        Target::Arcane(t) if is_gone(t.as_str()) && !p.is_empty() => return Err(-ENOENT),
        Target::Made(t) if (last || slash) && procfs::is_fd(t.as_str()) => {
            if resolve & (NO_MAGICLINKS | NO_SYMLINKS) != 0 {
                return Err(-ELOOP);
            }
            made::fd(t.as_str()).map(Target::Fd)?
        }
        t => t,
    };
    match t {
        t if slash && meta(lx, t).is_ok_and(|m| m.kind != Kind::Dir) => Err(-ENOTDIR),
        t => Ok(t),
    }
}

/// A Linux path (from `cwd`) in arcane's tree, links followed (`last`: the
/// last name too).
pub fn linux_path(view: Option<&View>, cwd: &Path, p: &[u8], last: bool) -> Result<Target, i64> {
    walk(view, cwd, p, last, 0)
}

/// The same; `resolve`: NO_SYMLINKS refuses links, BENEATH any step out of
/// `cwd`.
fn walk(view: Option<&View>, cwd: &Path, p: &[u8], last: bool, resolve: u64) -> Result<Target, i64> {
    let refused = core::cell::Cell::new(None);
    let step = |at: &str, p: &[u8]| {
        if resolve & BENEATH != 0 && leaves(cwd.as_str(), at, p) {
            refused.set(refused.get().or(Some(-EXDEV)));
        }
    };
    let mut link = |at: &str, buf: &mut [u8]| {
        let n = link_of(at, buf)?;
        if resolve & NO_SYMLINKS != 0 {
            refused.set(refused.get().or(Some(-ELOOP)));
        }
        step(jfs::parent(at), &buf[..n]);
        Some(n)
    };
    let mut to = |from: &Path, p: &[u8], last: bool| {
        step(from.as_str(), p);
        let t = follow(view, from, p, last, &mut link);
        refused.get().map_or(t, Err)
    };
    // `..` after a name leaves the folder that name leads to, which a link
    // may have elsewhere.
    let (mut from, mut p) = (*cwd, jinxed::linux::abi::text(p)?.as_bytes());
    while let Some(k) = up(p) {
        let at = match to(&from, &p[..k], true)? {
            Target::Arcane(at) if files().info(at.as_str()).is_ok_and(|i| i.kind != jfs::Kind::Folder) => return Err(-ENOTDIR),
            Target::Made(at) if made::meta(at.as_str())?.kind != Kind::Dir => return Err(-ENOTDIR),
            Target::Arcane(at) | Target::Made(at) => at,
            _ => return Err(-ENOTDIR),
        };
        (from, p) = (at, &p[k + 1..]);
    }
    match to(&from, p, last)? {
        t if resolve & BENEATH == 0 => Ok(t),
        Target::Arcane(t) if fs::is_within(t.as_str(), cwd.as_str()) => Ok(Target::Arcane(t)),
        Target::Made(t) if fs::is_within(t.as_str(), cwd.as_str()) => Ok(Target::Made(t)),
        _ => Err(-EXDEV),
    }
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

/// The same, for a name to come, go or change: its folder's mode must let
/// the program too.
fn placed(lx: &Lx, t: Target) -> Result<Path, i64> {
    let p = writable(lx, t)?;
    Path::from_str(jfs::parent(p.as_str())).map_or(Ok(()), |f| super::attrs::may(&f, 3))?;
    Ok(p)
}

fn meta(lx: &Lx, t: Target) -> Result<Meta, i64> {
    let dev = |rdev| Ok(Meta { kind: Kind::Char, size: 0, ino: rdev, writable: true, rdev, mtime: super::misc::boot_unix() });
    match t {
        Target::Null => dev(0x103),
        Target::Zero => dev(0x105),
        Target::Random => dev(0x109),
        Target::Full => dev(0x107),
        Target::Tty => dev(0x500),
        Target::Pad(n) if super::pad::there(n) => dev(0xD40 + n as u64),
        Target::Pad(_) => Err(-ENOENT),
        Target::Snd(what) if !super::snd::there(what) => Err(-ENOENT),
        Target::Snd(what) => dev(match what {
            Snd::Control => 0x7400,
            Snd::Play => 0x7410,
            Snd::Record => 0x7418,
        }),
        Target::Gpu if !super::drm::there(Some(lx)) => Err(-ENOENT),
        Target::Gpu => dev(jinxed::linux::drm::NODE),
        Target::Camera if !crate::camera::there() => Err(-ENOENT),
        Target::Camera => dev(81 << 8),
        Target::Made(p) => made::meta(p.as_str()),
        Target::Fd(f) => match f {
            Fd::Pty { master: true, .. } => meta(lx, Target::Ptmx),
            Fd::Tty | Fd::Pty { .. } => match super::pty::number(&f) {
                // Its name may be gone, not the file.
                Some(n) => Ok(Meta { ino: 0x8800 + n as u64, rdev: 0x8800 + n as u64, ..meta(lx, Target::Tty)? }),
                None => meta(lx, Target::Console),
            },
            Fd::Null => meta(lx, Target::Null),
            Fd::Zero => meta(lx, Target::Zero),
            Fd::Random => meta(lx, Target::Random),
            Fd::Full => meta(lx, Target::Full),
            Fd::Pcm { id, .. } => meta(lx, Target::Snd(super::snd::what(id))),
            Fd::Ctl { .. } => meta(lx, Target::Snd(Snd::Control)),
            Fd::Drm { .. } => dev(jinxed::linux::drm::NODE),
            Fd::Camera { .. } => dev(81 << 8),
            Fd::Input { id, .. } => meta(lx, Target::Pad(id)),
            Fd::File { open } | Fd::Dir { open } => meta(lx, kept(opens::get(open).path)),
            // One with a name is what `stat` of the name tells.
            Fd::Pipe { id, gen, .. } | Fd::Fifo { id, gen, .. } => match super::fifo::path_of(id, gen).filter(|p| super::fifo::named(p.as_str())) {
                Some(p) => meta(lx, Target::Arcane(p)),
                None => meta_fd(f),
            },
            f => meta_fd(f),
        },
        Target::Console => dev(0x501),
        Target::Ptmx => dev(0x502),
        Target::Pts(n) if super::pty::exists(lx.view, n) => dev(0x8800 + n as u64),
        Target::Pts(_) => Err(-ENOENT),
        Target::Arcane(p) => {
            let ps = p.as_str();
            if fs::is_private(ps) {
                return Err(-ENOENT);
            }
            let i = match files().info(ps) {
                Ok(i) => i,
                Err(e) => {
                    if super::fifo::named(ps) {
                        return Ok(Meta { kind: Kind::Fifo, size: 0, ino: super::attrs::ino(ps), writable: true, rdev: 0, mtime: super::misc::boot_unix() });
                    }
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
                ino: super::attrs::ino(ps),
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
        Fd::Fifo { id, .. } => made(Kind::Fifo, 0x1000 + id as u64),
        Fd::Sock { id, .. } => made(Kind::Socket, super::sock::ino(id)),
        Fd::Inet { id, .. } => made(Kind::Socket, super::inet::ino(id)),
        Fd::Mem { id, gen, .. } => Ok(memory(id, gen)),
        Fd::Epoll { id, .. } | Fd::Event { id, .. } | Fd::Timer { id, .. } | Fd::Notify { id, .. } | Fd::Queue { id, .. } => made(Kind::File, 0x4000 + id as u64),
        Fd::Signals { .. } | Fd::Pid { .. } => made(Kind::File, 0x5000),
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

/// `open`: `mode` is for a file it makes.
pub fn open(s: &mut Space, lx: &mut Lx, dirfd: i64, ptr: u64, flags: u32, mode: u64) -> Result<i64, i64> {
    open_as(s, lx, dirfd, ptr, flags, mode, 0)
}

/// What O_PATH may come with; Linux forgets the rest, how to open it too.
const WITH_PATH: u32 = O_PATH | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC;

/// `open`, the path found as `resolve` (`openat2`) says.
fn open_as(s: &mut Space, lx: &mut Lx, dirfd: i64, ptr: u64, flags: u32, mode: u64, resolve: u64) -> Result<i64, i64> {
    let flags = if flags & O_PATH != 0 { flags & WITH_PATH } else { flags };
    let mut b = [0; PATH_MAX];
    let name = cstr(lx, s.root, ptr, &mut b)?;
    if resolve & BENEATH != 0 && name.first() == Some(&b'/') {
        return Err(-EXDEV);
    }
    if let Some(r) = super::netconf::open(lx, name, flags) {
        return r;
    }
    let excl_new = flags & (O_CREAT | O_EXCL) == O_CREAT | O_EXCL;
    let t = target_as(s, lx, dirfd, name, flags & O_NOFOLLOW == 0 && !excl_new, resolve)?;
    if let Target::Arcane(p) = t {
        if let Ok(i) = files().info(p.as_str()) {
            if i.kind == jfs::Kind::Link {
                return Err(if excl_new { -EEXIST } else { -ELOOP });
            }
        }
    }
    let acc = flags & O_ACCMODE;
    let fd = match t {
        Target::Null | Target::Zero | Target::Random | Target::Full | Target::Tty | Target::Snd(_) | Target::Gpu | Target::Camera if flags & O_DIRECTORY != 0 => return Err(-ENOTDIR),
        Target::Null => Fd::Null,
        Target::Zero => Fd::Zero,
        Target::Random => Fd::Random,
        Target::Full => Fd::Full,
        Target::Tty => super::pty::open_own(lx, flags as u64)?,
        Target::Console => Fd::Tty,
        Target::Ptmx => super::pty::open_master(lx, flags as u64)?,
        Target::Pts(n) => super::pty::open_slave(lx, n, flags as u64)?,
        Target::Pad(n) => super::pad::open(n, flags)?,
        Target::Snd(what) => super::snd::open(what, flags & 0o4000 != 0)?,
        Target::Gpu => super::drm::open(lx, flags & O_NONBLOCK != 0)?,
        Target::Camera => super::video::open(flags & O_NONBLOCK != 0)?,
        // What another file is (a memfd shared again, often): that file
        // again, from its start.
        Target::Fd(f) => match f {
            _ if excl_new => return Err(-EEXIST),
            Fd::Mem { id, gen, ro, .. } if flags & O_TRUNC != 0 && !ro && acc != O_RDONLY => {
                super::memfd::resize(id, gen, 0)?;
                Fd::Mem { id, gen, pos: 0, ro }
            }
            Fd::Mem { id, gen, ro, .. } => Fd::Mem { id, gen, pos: 0, ro: ro || acc == O_RDONLY },
            Fd::File { open } => {
                let Open { path, flags: was, .. } = *opens::get(open);
                if acc != O_RDONLY && was & O_ACCMODE == O_RDONLY {
                    writable(lx, kept(path))?;
                }
                super::attrs::may(&path, if flags & O_PATH != 0 { 0 } else { [4, 2, 6, 0][acc as usize] })?;
                Fd::File { open: opens::new(&path, flags)? }
            }
            Fd::Dir { open } => {
                let path = opens::get(open).path;
                super::attrs::may(&path, if flags & O_PATH != 0 { 0 } else { 4 })?;
                Fd::Dir { open: opens::new(&path, flags)? }
            }
            // It holds numbers that are its program's own.
            Fd::Epoll { .. } => return Err(-ENXIO),
            // As Linux: what has no file behind it is not opened again.
            Fd::Sock { .. } | Fd::Inet { .. } | Fd::Event { .. } | Fd::Timer { .. } | Fd::Notify { .. } | Fd::Queue { .. } | Fd::Signals { .. } | Fd::Pid { .. } => return Err(-ENXIO),
            // Another stream, if there is room for one.
            Fd::Pcm { id, .. } => super::snd::open(super::snd::what(id), flags & 0o4000 != 0)?,
            Fd::Ctl { .. } => super::snd::open(Snd::Control, flags & 0o4000 != 0)?,
            // Another context.
            Fd::Drm { .. } => super::drm::open(lx, flags & O_NONBLOCK != 0)?,
            Fd::Camera { .. } => super::video::open(flags & O_NONBLOCK != 0)?,
            Fd::Input { id, .. } => super::pad::open(id, flags)?,
            // The end asked for.
            Fd::Pipe { id, gen, .. } | Fd::Fifo { id, gen, .. } => {
                let nonblock = flags & O_NONBLOCK != 0;
                if acc == O_RDWR { Fd::Fifo { id, gen, nonblock } } else { Fd::Pipe { id, gen, write: acc == O_WRONLY, nonblock } }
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
                    if flags & O_PATH == 0 {
                        super::attrs::may(&p, 4)?;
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
                    super::attrs::may(&p, if flags & O_PATH != 0 { 0 } else { [4, 2, 6, 0][acc as usize] })?;
                    if flags & O_TRUNC != 0 && acc != O_RDONLY {
                        files().create(ps, &[]).map_err(errno)?;
                    }
                    Fd::File { open: opens::new(&p, flags)? }
                }
                Err(jfs::Error::NotFound) if super::fifo::named(ps) => {
                    super::attrs::may(&p, [4, 2, 6, 0][acc as usize])?;
                    return if excl { Err(-EEXIST) } else if flags & O_DIRECTORY != 0 { Err(-ENOTDIR) } else { super::fifo::open(lx, ps, if flags & O_PATH != 0 { flags | O_NONBLOCK } else { flags }) };
                }
                Err(jfs::Error::NotFound) if flags & O_CREAT != 0 => {
                    if name.ends_with(b"/") {
                        return Err(-EISDIR);
                    }
                    placed(lx, t)?;
                    files().create(ps, &[]).map_err(errno)?;
                    super::attrs::made(lx, &p, mode);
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

pub fn set_pos(lx: &mut Lx, fd: i64, to: u64) {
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
        Fd::Tty | Fd::Pty { .. } if at.is_some() => Err(-ESPIPE),
        f @ (Fd::Tty | Fd::Pty { .. }) => super::pty::read(lx, root, &f, buf, len),
        Fd::Pipe { .. } | Fd::Fifo { .. } if at.is_some() => Err(-ESPIPE),
        Fd::Pipe { write: true, .. } => Err(-EBADF),
        Fd::Pipe { id, gen, nonblock, .. } | Fd::Fifo { id, gen, nonblock } => super::pipe::read(lx, root, id, gen, nonblock, buf, len),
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
        // (Not a text of its state, as on Linux: `mq_getattr` tells it.)
        Fd::Queue { .. } => Err(-EINVAL),
        Fd::Signals { mask, nonblock } => super::notify::read_signals(lx, root, mask, nonblock, buf, len),
        Fd::Ctl { .. } => super::snd::read_events(lx, root, fd, buf, len),
        Fd::Input { .. } => super::pad::read(lx, root, fd, buf, len),
        Fd::Epoll { .. } | Fd::Pcm { .. } | Fd::Drm { .. } | Fd::Camera { .. } | Fd::Pid { .. } => Err(-EINVAL),
        Fd::Null => Ok(0),
        Fd::Zero | Fd::Full => {
            user(lx, root, buf, len, true).ok_or(-EFAULT)?.fill(0);
            Ok(len as i64)
        }
        Fd::Random => super::misc::random(lx, root, buf, len),
        Fd::Dir { .. } => Err(-EISDIR),
        Fd::File { open } => {
            let Open { path, pos, flags, .. } = *opens::get(open);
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

/// Writes `data` at `at` in the file at `path`, which has all the bytes
/// before.
fn write_at(path: &Path, at: u64, data: &[u8]) -> Result<(), i64> {
    let p = path.as_str();
    let size = files().info(p).map_err(errno)?.size as u64;
    if at.checked_add(data.len() as u64).is_none_or(|end| end > u32::MAX as u64) || at > size {
        return Err(-EFBIG);
    }
    let inside = (size - at).min(data.len() as u64) as usize;
    if inside > 0 {
        files().put(p, at as u32, &data[..inside]).map_err(errno)?;
    }
    if inside < data.len() {
        files().append(p, &data[inside..]).map_err(errno)?;
    }
    Ok(())
}

/// Makes a file `to` bytes long, with zeros, if it is shorter. Other tasks
/// have their turns meanwhile, so `path` tells each time where it is now
/// (`None`: no longer open). It is as it was if that fails before they had
/// one: after, what is there may be theirs.
fn grow(to: u64, mut path: impl FnMut() -> Option<Path>) -> Result<(), i64> {
    let size_of = |p: &Path| files().info(p.as_str()).map(|i| i.size as u64).map_err(errno);
    let p = path().ok_or(-EBADF)?;
    let was = size_of(&p)?;
    if to > u32::MAX as u64 || to > was + HOLE_MAX {
        return Err(-EFBIG);
    }
    let u = crate::disk::files().usage();
    if !fs::is_media(p.as_str()) && to.saturating_sub(was) > (u.sectors - u.used) as u64 * 512 {
        return Err(-ENOSPC);
    }
    let (mut turn, mut alone) = (0, true);
    loop {
        let p = path().ok_or(-EBADF)?;
        let size = size_of(&p)?;
        if size >= to {
            return Ok(());
        }
        let n = (to - size).min(ZEROS.len() as u64);
        if let Err(e) = files().append(p.as_str(), &ZEROS[..n as usize]) {
            if alone {
                let _ = files().shrink(p.as_str(), was as u32);
            }
            return Err(errno(e));
        }
        turn += n;
        if turn >= TURN {
            (turn, alone) = (0, false);
            sched::yield_now();
        }
    }
}

/// How many of `len` bytes from `at` on the program's RLIMIT_FSIZE lets a
/// file have: at least one, or it hears of it (SIGXFSZ).
fn allowed(lx: &Lx, at: u64, len: u64) -> Result<u64, i64> {
    let most = super::jobs::of(lx).limits[RLIMIT_FSIZE][0];
    if at >= most && len > 0 {
        super::signal::raise(SIGXFSZ);
        return Err(-EFBIG);
    }
    Ok(len.min(most - at.min(most)))
}

/// May the file at `path` be made `to` bytes long (`allowed`)?
fn may_reach(lx: &Lx, path: &Path, to: u64) -> Result<(), i64> {
    let size = files().info(path.as_str()).map_err(errno)?.size as u64;
    if to > size { allowed(lx, to - 1, 1).map(|_| ()) } else { Ok(()) }
}

/// Is `fd` still that open file? Another may have its index since.
fn is_open(lx: &mut Lx, fd: i64, open: u16, gen: u32) -> bool {
    matches!(lx.fds.get(fd), Some(Fd::File { open: o }) if *o == open) && opens::get(open).gen == gen
}

/// `grow`, for the file open as `fd` (`opens`: `open`, of `gen`).
fn grow_fd(lx: &mut Lx, fd: i64, open: u16, gen: u32, to: u64) -> Result<(), i64> {
    grow(to, || is_open(lx, fd, open, gen).then(|| opens::get(open).path))
}

pub fn write(lx: &mut Lx, root: u64, fd: i64, buf: u64, len: u64, at: Option<u64>) -> Result<i64, i64> {
    let len = len.min(IO_MAX);
    let f = *lx.fds.get(fd).ok_or(-EBADF)?;
    match f {
        Fd::Tty | Fd::Pty { .. } if at.is_some() => return Err(-ESPIPE),
        Fd::Tty | Fd::Pty { .. } => return super::pty::write(lx, root, &f, buf, len),
        Fd::Pipe { .. } | Fd::Fifo { .. } if at.is_some() => return Err(-ESPIPE),
        Fd::Pipe { write: false, .. } => return Err(-EBADF),
        Fd::Pipe { id, gen, nonblock, .. } | Fd::Fifo { id, gen, nonblock } => return super::pipe::write(lx, root, id, gen, nonblock, buf, len),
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
        Fd::Timer { .. } | Fd::Epoll { .. } | Fd::Notify { .. } | Fd::Queue { .. } | Fd::Signals { .. } | Fd::Pid { .. } | Fd::Pcm { .. } | Fd::Ctl { .. } | Fd::Drm { .. } | Fd::Camera { .. } | Fd::Input { .. } => return Err(-EINVAL),
        _ => {}
    }
    let mut data = user(lx, root, buf, len, false).ok_or(-EFAULT)?;
    match f {
        Fd::Null | Fd::Zero | Fd::Random => Ok(len as i64),
        Fd::Full => Err(-ENOSPC),
        Fd::Tty | Fd::Pty { .. } | Fd::Dir { .. } | Fd::Pipe { .. } | Fd::Fifo { .. } => Err(-EBADF),
        Fd::Sock { .. } | Fd::Inet { .. } | Fd::Mem { .. } | Fd::Event { .. } | Fd::Timer { .. } | Fd::Epoll { .. } | Fd::Notify { .. } | Fd::Queue { .. } | Fd::Signals { .. } | Fd::Pid { .. } | Fd::Pcm { .. } | Fd::Ctl { .. } | Fd::Drm { .. } | Fd::Camera { .. } | Fd::Input { .. } => Err(-EBADF),
        Fd::File { open } => {
            let Open { path, pos, flags, .. } = *opens::get(open);
            if flags & O_ACCMODE == O_RDONLY {
                return Err(-EBADF);
            }
            let p = path.as_str();
            if is_made(p) {
                // They take a few letters.
                let mut b = [0; 64];
                let b = b.get_mut(..data.len()).ok_or(-EINVAL)?;
                if !read_into(lx, root, buf, b) {
                    return Err(-EFAULT);
                }
                return made::write(p, b).map(|_| len as i64);
            }
            let to = match at {
                // (As Linux: also a write that says where.)
                _ if flags & O_APPEND != 0 => files().info(p).map_err(errno)?.size as u64,
                Some(a) => a,
                None => pos,
            };
            let len = allowed(lx, to, len)?;
            data = &mut data[..len as usize];
            let mut path = path;
            if to > files().info(p).map_err(errno)?.size as u64 && len > 0 {
                grow_fd(lx, fd, open, opens::get(open).gen, to)?;
                path = opens::get(open).path;
                data = user(lx, root, buf, len, false).ok_or(-EFAULT)?;
            }
            write_at(&path, to, data)?;
            if at.is_none() {
                set_pos(lx, fd, to + len);
            }
            Ok(len as i64)
        }
        Fd::Free => Err(-EBADF),
    }
}

/// `readv`/`writev`, and with `pos` `preadv`/`pwritev` (the file offset is
/// left as it is). `append` (`RWF_APPEND`): each part goes to the end the
/// file has then.
pub fn vector(s: &mut Space, lx: &mut Lx, fd: i64, iov: u64, count: u64, out: bool, pos: Option<u64>, append: bool) -> Result<i64, i64> {
    if pos.is_some_and(|a| a > i64::MAX as u64) {
        return Err(-EINVAL);
    }
    if count > 1024 {
        return Err(-EINVAL);
    }
    // The open file, and which of its table's: `fd` may be another's once a
    // part had to wait or the program's other threads ran.
    let which = |lx: &mut Lx| lx.fds.get(fd).map(|f| (*f, if let Fd::File { open } = *f { opens::get(open).gen } else { 0 }));
    let first = which(lx).ok_or(-EBADF)?;
    if user(lx, s.root, iov, count * 16, false).ok_or(-EFAULT)?.chunks_exact(16).any(|e| e[15] & 0x80 != 0) {
        return Err(-EINVAL);
    }
    // Sockets that keep messages apart: all of it is one.
    let whole = match first.0 {
        Fd::Sock { .. } if pos.is_none() => super::sock::vector(lx, s.root, fd, iov, count, out)?,
        Fd::Inet { .. } if pos.is_none() => super::inet::vector(lx, s.root, fd, iov, count, out)?,
        _ => None,
    };
    if let Some(n) = whole {
        return Ok(n);
    }
    let (mut total, mut turn) = (0i64, 0);
    for i in 0..count {
        // The others go on between: it may be a GiB in all.
        if turn >= IO_MAX {
            turn = 0;
            sched::yield_now();
        }
        if total > 0 {
            // What came is not kept waiting for more of it.
            if !which(lx).is_some_and(|(f, gen)| f.same(&first.0) && gen == first.1)
                || !out && super::io::of(lx, &first.0, 0) & super::io::POLLIN == 0
            {
                break;
            }
        }
        let mut part = || {
            let entry = user(lx, s.root, iov + i * 16, 16, false).ok_or(-EFAULT)?;
            let base = u64::from_le_bytes(entry[0..8].try_into().unwrap());
            let len = u64::from_le_bytes(entry[8..16].try_into().unwrap());
            if len == 0 {
                return Ok((0, 0));
            }
            let mut off = pos.map(|a| a + total as u64);
            let mut end = None;
            if let (true, Fd::File { open }) = (append, first.0) {
                end = Some(files().info(opens::get(open).path.as_str()).map_err(errno)?.size as u64);
                off = end;
            }
            let n = if out { write(lx, s.root, fd, base, len, off)? } else { read(s, lx, fd, base, len, off)? };
            if let (Some(end), None) = (end, pos) {
                set_pos(lx, fd, end + n as u64);
            }
            Ok((n, len))
        };
        match part() {
            Ok((n, len)) => {
                (total, turn) = (total + n, turn + n as u64);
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

/// `preadv2` and `pwritev2` (`flags` RWF_*).
pub fn vector2(s: &mut Space, lx: &mut Lx, a: [u64; 6], out: bool) -> Result<i64, i64> {
    const SYNC: u64 = 2 | 4;
    const NOWAIT: u64 = 8;
    const APPEND: u64 = 0x10;
    let (fd, flags) = (a[0] as i64, a[5]);
    // (RWF_HIPRI, 1, is for disks polled by programs.)
    if flags & !(1 | SYNC | NOWAIT | if out { APPEND } else { 0 }) != 0 {
        return Err(-EOPNOTSUPP);
    }
    let f = *lx.fds.get(fd).ok_or(-EBADF)?;
    let pos = (a[3] as i64 != -1).then_some(a[3]);
    if flags & NOWAIT != 0 && super::io::of(lx, &f, 0) & if out { super::io::POLLOUT } else { super::io::POLLIN } == 0 {
        return Err(-EAGAIN);
    }
    let n = vector(s, lx, fd, a[1], a[2], out, pos, flags & APPEND != 0)?;
    // (All files are synced at once: `fd` may be another's by now.)
    if out && flags & SYNC != 0 && matches!(f, Fd::File { .. }) {
        sync(lx, None)?;
    }
    Ok(n)
}

/// `stat` and its like; `x`: `statx`, asked for `mask`.
pub fn stat(s: &mut Space, lx: &mut Lx, dirfd: i64, ptr: u64, buf: u64, flags: u64, x: Option<u64>) -> Result<i64, i64> {
    const NO_AUTOMOUNT: u64 = 0x800;
    const SYNC_TYPE: u64 = 0x6000;
    let known = AT_SYMLINK_NOFOLLOW | AT_EMPTY_PATH | NO_AUTOMOUNT | if x.is_some() { SYNC_TYPE } else { 0 };
    if flags & !known != 0 || flags & SYNC_TYPE == SYNC_TYPE || x.is_some_and(|m| m & 1 << 31 != 0) {
        return Err(-EINVAL);
    }
    let x = x.is_some();
    let mut b = [0; PATH_MAX];
    let name = if ptr == 0 { &b""[..] } else { cstr(lx, s.root, ptr, &mut b)? };
    let empty = name.is_empty();
    let (m, at) = if empty && flags & AT_EMPTY_PATH != 0 {
        let at = match lx.fds.get(dirfd) {
            Some(Fd::File { open } | Fd::Dir { open }) => Some(opens::get(*open).path),
            _ if dirfd == AT_FDCWD => Some(s.cwd),
            _ => None,
        };
        (fd_meta(s, lx, dirfd)?, at)
    } else {
        // A folder named through a link is no link itself.
        let last = flags & AT_SYMLINK_NOFOLLOW == 0 || [&b"/."[..], b"/.."].iter().any(|e| name.ends_with(e));
        let t = target_as(s, lx, dirfd, name, last, 0)?;
        let at = match t {
            Target::Arcane(p) => Some(p),
            Target::Fd(Fd::File { open } | Fd::Dir { open }) => Some(opens::get(open).path),
            _ => None,
        };
        (meta(lx, t)?, at)
    };
    let (mut old, mut new) = (jinxed::linux::abi::stat(&m), statx(&m));
    let b: &mut [u8] = if x { &mut new } else { &mut old };
    if let Some(p) = at {
        super::attrs::tell(&p, b);
    }
    user(lx, s.root, buf, b.len() as u64, true).ok_or(-EFAULT)?.copy_from_slice(b);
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
    // Names there may be, and are.
    let (mut most, mut names) = (1 << 16, 1 << 15);
    let (kind, blocks, free) = match t {
        Target::Made(p) if procfs::place(p.as_str()).0 == procfs::SHM_DEV => memory(),
        Target::Fd(Fd::Mem { .. }) => memory(),
        Target::Made(p) => (procfs::place(p.as_str()).1, 0, 0),
        Target::Arcane(p) if fs::same_disk(p.as_str(), "/arcane") => {
            let files = crate::disk::files();
            let u = files.usage();
            (most, names) = (files.max_entries() as u64, (u.files + u.folders) as u64);
            (0xEF53, u.sectors / 8, (u.sectors - u.used) / 8)
        }
        _ => (0xEF53, 1 << 20, 1 << 19),
    };
    let mut b = [0u8; 120];
    let fields: [(usize, u64); 9] =
        [(0, kind), (8, 4096), (16, blocks), (24, free), (32, free), (40, most), (48, most.saturating_sub(names)), (64, 255), (72, 4096)];
    for (at, v) in fields {
        b[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }
    user(lx, s.root, buf, 120, true).ok_or(-EFAULT)?.copy_from_slice(&b);
    Ok(0)
}

/// Where `lseek` counts from: `pos` is the file's offset, `size` its size.
/// No file here has holes: `SEEK_DATA` is where one asks, `SEEK_HOLE` the
/// end.
fn seek_from(whence: u64, off: i64, pos: u64, size: u64) -> Result<(i64, i64), i64> {
    Ok(match whence {
        0 => (0, off),
        1 => (pos as i64, off),
        2 => (size as i64, off),
        3 | 4 if off < 0 || off as u64 >= size => return Err(-ENXIO),
        3 => (0, off),
        4 => (size as i64, 0),
        _ => return Err(-EINVAL),
    })
}

pub fn lseek(lx: &mut Lx, fd: i64, off: i64, whence: u64) -> Result<i64, i64> {
    match lx.fds.get(fd).ok_or(-EBADF)? {
        Fd::File { open } => {
            let Open { path, pos, .. } = opens::get(*open);
            let size = match whence {
                2 if is_made(path.as_str()) => return Err(-EINVAL),
                2.. if !is_made(path.as_str()) => files().info(path.as_str()).map_err(errno)?.size as u64,
                _ => 0,
            };
            let (from, off) = seek_from(whence, off, *pos, size)?;
            let to = from.checked_add(off).filter(|t| *t >= 0).ok_or(-EINVAL)?;
            *pos = to as u64;
            Ok(to)
        }
        // Counted in names, as `getdents` gives them (`seekdir`).
        Fd::Dir { open } => {
            let pos = &mut opens::get(*open).pos;
            let to = match whence {
                0 => Some(off),
                1 => off.checked_add(*pos as i64),
                _ => None,
            };
            *pos = to.filter(|t| (0..=i32::MAX as i64).contains(t)).ok_or(-EINVAL)? as u64;
            Ok(*pos as i64)
        }
        Fd::Mem { id, gen, pos, .. } => {
            let (from, off) = seek_from(whence, off, *pos, super::memfd::size(*id, *gen).unwrap_or(0))?;
            let to = from.checked_add(off).filter(|t| *t >= 0).ok_or(-EINVAL)?;
            *pos = to as u64;
            Ok(to)
        }
        Fd::Null | Fd::Zero | Fd::Random | Fd::Full => Ok(0),
        _ => Err(-ESPIPE),
    }
}

pub fn access(s: &mut Space, lx: &mut Lx, dirfd: i64, ptr: u64, mode: u64) -> Result<i64, i64> {
    if mode & !7 != 0 {
        return Err(-EINVAL);
    }
    let t = target(s, lx, dirfd, ptr)?;
    let m = meta(lx, t)?;
    if mode & 2 != 0 && !m.writable {
        return Err(-EACCES);
    }
    if let Target::Arcane(p) = t {
        super::attrs::may(&p, mode as u16)?;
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
        made::list(folder.as_str(), next, |name, kind, n| match dirent64(&mut out[used..], attrs::ino(name) as u64, n + 1, kind, name.as_bytes()) {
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
    let mut add = |name: &[u8], ino: u64, kind: Kind| {
        if full {
            return;
        }
        if index >= from {
            match dirent64(&mut out[used..], ino, index as u64 + 1, kind, name) {
                Some(n) => used += n,
                None => {
                    full = true;
                    return;
                }
            }
        }
        index += 1;
    };
    let made = |name: &str| top && matches!(name, "proc" | "sys" | "dev");
    let dir = folder.as_str();
    add(b".", super::attrs::ino(dir), Kind::Dir);
    add(b"..", super::attrs::ino(jfs::parent(dir)), Kind::Dir);
    files().list(dir, &mut |name, is_folder| {
        let mut whole = [0u8; 2 * fs::MAX_PATH + 1];
        let whole = joined(dir, name, &mut whole);
        if !hidden(whole) && !made(name) {
            let link = !is_folder && files().info(whole).is_ok_and(|i| i.kind == jfs::Kind::Link);
            add(name.as_bytes(), super::attrs::ino(whole), if is_folder { Kind::Dir } else if link { Kind::Link } else { Kind::File });
        }
    });
    // (After what is on the disk, where `place` counts.)
    for name in ["proc", "sys", "dev"].iter().filter(|n| made(n)) {
        add(name.as_bytes(), attrs::ino(name) as u64, Kind::Dir);
    }
    super::fifo::list(dir, |name| add(name.as_bytes(), 1, Kind::Fifo));
    if used == 0 && full {
        return Err(-EINVAL);
    }
    if let Some(Fd::Dir { open }) = lx.fds.get(fd) {
        opens::get(*open).pos = index as u64;
    }
    Ok(used as i64)
}

/// `name` in the folder `dir`, as a path.
fn joined<'a>(dir: &str, name: &str, buf: &'a mut [u8; 2 * fs::MAX_PATH + 1]) -> &'a str {
    let mut n = 0;
    for p in [if dir == "/" { "" } else { dir }, "/", name] {
        let k = p.len().min(buf.len() - n);
        buf[n..n + k].copy_from_slice(&p.as_bytes()[..k]);
        n += k;
    }
    core::str::from_utf8(&buf[..n]).unwrap_or("")
}

/// What `getdents` never tells of.
fn hidden(path: &str) -> bool {
    fs::is_private(path) || is_gone(path)
}

/// Which one `path` is of the names `getdents` tells of its folder, if a
/// program is in the middle of reading that: whoever takes a name away or
/// makes one moves its place (`opens::shift`), else it would miss a name
/// that is still there (`rm -r` that deletes as it reads), or see one twice.
pub fn place(path: &str) -> Option<u64> {
    let dir = jfs::parent(path);
    if !opens::reads(dir) {
        return None;
    }
    // After "." and "..".
    let (mut n, mut found) = (2, false);
    files().list(dir, &mut |name, _| {
        let mut whole = [0u8; 2 * fs::MAX_PATH + 1];
        let whole = joined(dir, name, &mut whole);
        found |= whole == path;
        // shortcut: a real folder /proc, /sys or /dev is not told of, and
        // counts here; look at `made` if one is ever there.
        n += (!found && !hidden(whole)) as u64;
    });
    found.then_some(n)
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
            sched::share_cwd(&p);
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

pub fn mkdir(s: &mut Space, lx: &mut Lx, dirfd: i64, ptr: u64, mode: u64) -> Result<i64, i64> {
    let t = target_link(s, lx, dirfd, ptr)?;
    if meta(lx, t).is_ok() {
        return Err(-EEXIST);
    }
    if !matches!(t, Target::Arcane(_)) {
        return Err(-EACCES);
    }
    let p = placed(lx, t)?;
    files().make_folder(p.as_str()).map_err(errno)?;
    super::attrs::made(lx, &p, mode);
    Ok(0)
}

/// `mknodat`: empty files and named pipes.
pub fn mknod(s: &mut Space, lx: &mut Lx, dirfd: i64, ptr: u64, mode: u64) -> Result<i64, i64> {
    const FIFO: u64 = 0o010000;
    const FILE: u64 = 0o100000;
    let kind = mode & 0o170000;
    if !matches!(kind, 0 | FIFO | FILE) {
        return Err(-EPERM);
    }
    let t = target_link(s, lx, dirfd, ptr)?;
    if meta(lx, t).is_ok() {
        return Err(-EEXIST);
    }
    let p = placed(lx, t)?;
    if kind == FIFO {
        super::fifo::make(lx, &p)?;
    } else {
        files().create(p.as_str(), &[]).map_err(errno)?;
    }
    super::attrs::made(lx, &p, mode);
    Ok(0)
}

pub fn unlink(s: &mut Space, lx: &mut Lx, dirfd: i64, ptr: u64, flags: u64) -> Result<i64, i64> {
    let t = target_link(s, lx, dirfd, ptr)?;
    if let Target::Made(p) = t {
        return made::unlink(lx, p.as_str(), flags & AT_REMOVEDIR != 0);
    }
    let p = writable(lx, t)?;
    if meta(lx, t).is_ok() {
        placed(lx, t)?;
    }
    let folder = match files().info(p.as_str()) {
        Ok(i) => i.kind == jfs::Kind::Folder,
        Err(_) if flags & AT_REMOVEDIR == 0 && (super::fifo::unname(p.as_str()) || super::sock::unname(p.as_str())) => return Ok(0),
        Err(e) => return Err(errno(e)),
    };
    match (folder, flags & AT_REMOVEDIR != 0) {
        (true, false) => Err(-EISDIR),
        (false, true) => Err(-ENOTDIR),
        (true, true) => files().delete(p.as_str()).map(|_| 0).map_err(errno),
        (false, false) => delete_file(&p).map(|_| 0),
    }
}

/// `link`/`linkat`: a second name for shared memory (`shm::link`). jfs has
/// no hard links: programs copy instead (git, tar).
pub fn link(s: &mut Space, lx: &mut Lx, d1: i64, p1: u64, d2: i64, p2: u64, flags: u64) -> Result<i64, i64> {
    const FOLLOW: u64 = 0x400;
    if flags & !(FOLLOW | AT_EMPTY_PATH) != 0 {
        return Err(-EINVAL);
    }
    let from = if flags & FOLLOW != 0 { target(s, lx, d1, p1)? } else { target_link(s, lx, d1, p1)? };
    let to = target_link(s, lx, d2, p2)?;
    meta(lx, from)?;
    if meta(lx, to).is_ok() {
        return Err(-EEXIST);
    }
    match (shared(&from), shared(&to)) {
        (Some(a), Some(b)) => shm::link(lx, a, b),
        (None, None) => placed(lx, from).and(placed(lx, to)).and(Err(-EPERM)),
        _ => Err(-EXDEV),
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
    if !matches!(flags, 0 | RENAME_NOREPLACE | RENAME_EXCHANGE) {
        return Err(-EINVAL);
    }
    let from = target_link(s, lx, d1, p1)?;
    meta(lx, from)?;
    let to = target_link(s, lx, d2, p2)?;
    match (shared(&from), shared(&to)) {
        (Some(_), Some(_)) if flags == RENAME_EXCHANGE => return Err(-EINVAL),
        (Some(a), Some(b)) => return shm::rename(lx.view, a, b, flags == 0),
        (None, None) => {}
        // Another disk, for mv: it copies.
        _ => return Err(-EXDEV),
    }
    let from = placed(lx, from)?;
    let to = placed(lx, to)?;
    if from == to {
        return Ok(0);
    }
    // Between disks (jfs and a stick, or two sticks): refused before
    // anything is deleted, as Linux does, so that mv copies instead.
    if !fs::same_disk(from.as_str(), to.as_str()) {
        return Err(-EXDEV);
    }
    if files().info(to.as_str()).is_err() && super::fifo::rename(from.as_str(), &to) {
        return Ok(0);
    }
    let from_folder = files().info(from.as_str()).map_err(errno)?.kind == jfs::Kind::Folder;
    let same = fs::same_path(from.as_str(), to.as_str());
    if !same && fs::is_within(to.as_str(), from.as_str()) {
        return Err(-EINVAL);
    }
    if flags & RENAME_EXCHANGE != 0 {
        return exchange(&from, &to);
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

/// Two files or folders change places.
/// shortcut: three names given in a row; if power goes in between, one of
/// the two is found as `NAME.swap`. One table write for both when a program
/// counts on it (none of the package managers here do).
fn exchange(a: &Path, b: &Path) -> Result<i64, i64> {
    files().info(b.as_str()).map_err(errno)?;
    if fs::is_within(a.as_str(), b.as_str()) {
        return Err(-EINVAL);
    }
    let mut name = [0u8; fs::MAX_PATH + 5];
    let n = a.as_str().len();
    name[..n].copy_from_slice(a.as_str().as_bytes());
    name[n..n + 5].copy_from_slice(b".swap");
    let aside = core::str::from_utf8(&name[..n + 5]).ok().and_then(Path::from_str).ok_or(-ENAMETOOLONG)?;
    let go = |from: &Path, to: &Path| {
        files().rename(from.as_str(), to.as_str()).map_err(errno)?;
        opens::rename(from, to);
        Ok(0)
    };
    go(a, &aside)?;
    go(b, a).or_else(|e: i64| go(&aside, a).and(Err(e)))?;
    go(&aside, b).or_else(|e| go(a, b).and(go(&aside, a)).and(Err(e)))
}

/// `fsync` and `fdatasync`, `sync_file_range` and `syncfs` (`fd`), and for
/// all files `sync`.
pub fn sync(lx: &mut Lx, fd: Option<i64>) -> Result<i64, i64> {
    let path = match fd.map(|n| lx.fds.get(n).ok_or(-EBADF)).transpose()? {
        Some(Fd::File { open }) => Some(opens::get(*open).path),
        Some(Fd::Mem { .. }) => return Ok(0),
        None | Some(Fd::Dir { .. }) => None,
        _ => return Err(-EINVAL),
    };
    super::shared::write_back(path.as_ref())?;
    files().sync().map(|_| 0).map_err(errno)
}

pub fn readlink(s: &mut Space, lx: &mut Lx, dirfd: i64, ptr: u64, buf: u64, size: u64) -> Result<i64, i64> {
    if size as i32 <= 0 {
        return Err(-EINVAL);
    }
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
    let mut b = [0; fs::MAX_PATH + 1];
    let name = cstr(lx, s.root, to, &mut b)?;
    if name.is_empty() {
        return Err(-ENOENT);
    }
    let p = target_link(s, lx, dirfd, ptr)?;
    let p = placed(lx, p)?;
    files().make_link(p.as_str(), name).map_err(errno)?;
    Ok(0)
}

/// Cuts the file at `path` to `len` bytes, if it is longer.
fn shorten(path: &Path, len: u64) -> Result<i64, i64> {
    let p = path.as_str();
    let info = files().info(p).map_err(errno)?;
    if info.kind == jfs::Kind::Folder {
        return Err(-EISDIR);
    }
    let size = info.size as u64;
    if len >= size {
        return Ok(0);
    }
    if !fs::is_media(p) {
        files().shrink(p, len as u32).map_err(errno)?;
    } else if len == 0 {
        files().create(p, &[]).map_err(errno)?;
    } else {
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
    super::attrs::may(&p, 2)?;
    if len > i64::MAX as u64 {
        return Err(-EINVAL);
    }
    may_reach(lx, &p, len)?;
    shorten(&p, len)?;
    grow(len, || Some(p)).map(|_| 0)
}

pub fn ftruncate(lx: &mut Lx, fd: i64, len: u64) -> Result<i64, i64> {
    if len > i64::MAX as u64 {
        return Err(-EINVAL);
    }
    match *lx.fds.get(fd).ok_or(-EBADF)? {
        Fd::File { open } => {
            let Open { path, flags, .. } = *opens::get(open);
            if flags & O_ACCMODE == O_RDONLY {
                return Err(-EINVAL);
            }
            may_reach(lx, &path, len)?;
            shorten(&path, len)?;
            grow_fd(lx, fd, open, opens::get(open).gen, len).map(|_| 0)
        }
        Fd::Mem { ro: true, .. } => Err(-EINVAL),
        Fd::Mem { id, gen, .. } => super::memfd::resize(id, gen, len).map(|_| 0),
        _ => Err(-EINVAL),
    }
}

/// `fallocate`: room for `len` bytes from `off` on (the file grows), or
/// zeros there. Space past the end is not kept for later (KEEP_SIZE alone:
/// EOPNOTSUPP), nor is a piece cut out or put in.
pub fn fallocate(lx: &mut Lx, fd: i64, mode: u64, off: u64, len: u64) -> Result<i64, i64> {
    const KEEP_SIZE: u64 = 1;
    const PUNCH_HOLE: u64 = 2;
    const ZERO_RANGE: u64 = 0x10;
    if off > i64::MAX as u64 || len > i64::MAX as u64 || len == 0 {
        return Err(-EINVAL);
    }
    let zeros = match mode {
        0 => false,
        ZERO_RANGE => true,
        m if m == PUNCH_HOLE | KEEP_SIZE || m == ZERO_RANGE | KEEP_SIZE => true,
        _ => return Err(-EOPNOTSUPP),
    };
    let grows = mode & KEEP_SIZE == 0;
    let end = off + len;
    match *lx.fds.get(fd).ok_or(-EBADF)? {
        Fd::Mem { ro: true, .. } => Err(-EBADF),
        Fd::Mem { id, gen, .. } => {
            if super::memfd::no_writes(super::memfd::seals(id, gen)) {
                return Err(-EPERM);
            }
            let size = super::memfd::size(id, gen).unwrap_or(0);
            if zeros {
                super::memfd::clear(id, gen, off, end.min(size));
            }
            if grows && end > size {
                super::memfd::resize(id, gen, end)?;
            }
            Ok(0)
        }
        Fd::File { open } => {
            if opens::get(open).flags & O_ACCMODE == O_RDONLY {
                return Err(-EBADF);
            }
            if grows {
                let path = opens::get(open).path;
                may_reach(lx, &path, end)?;
            }
            let gen = opens::get(open).gen;
            let (mut at, mut turn) = (off, 0);
            while zeros {
                // Asked again each time, as in `grow`.
                if !is_open(lx, fd, open, gen) {
                    return Err(-EBADF);
                }
                let path = opens::get(open).path;
                let n = end.min(files().info(path.as_str()).map_err(errno)?.size as u64).saturating_sub(at).min(ZEROS.len() as u64);
                if n == 0 {
                    break;
                }
                write_at(&path, at, &ZEROS[..n as usize])?;
                (at, turn) = (at + n, turn + n);
                if turn >= TURN {
                    turn = 0;
                    if super::signal::interrupted() {
                        return Err(-EINTR);
                    }
                    sched::yield_now();
                }
            }
            if grows { grow_fd(lx, fd, open, gen, end).map(|_| 0) } else { Ok(0) }
        }
        Fd::Pipe { .. } | Fd::Fifo { .. } => Err(-ESPIPE),
        _ => Err(-ENODEV),
    }
}

/// `openat2(dirfd, path, how, size)`.
pub fn openat2(s: &mut Space, lx: &mut Lx, a: [u64; 6]) -> Result<i64, i64> {
    const SIZE: u64 = 24;
    const CREATES: u64 = O_CREAT as u64 | 0o20000000;
    const NO_XDEV: u64 = 1;
    const IN_ROOT: u64 = 0x10;
    const CACHED: u64 = 0x20;
    if a[3] < SIZE {
        return Err(-EINVAL);
    }
    if a[3] > jinxed::linux::PAGE {
        return Err(-E2BIG);
    }
    if user(lx, s.root, a[2], a[3], false).ok_or(-EFAULT)?[SIZE as usize..].iter().any(|b| *b != 0) {
        return Err(-E2BIG);
    }
    let b = bytes::<{ SIZE as usize }>(lx, s.root, a[2]).ok_or(-EFAULT)?;
    let w = |k: usize| u64::from_le_bytes(b[k..k + 8].try_into().unwrap());
    let (flags, mode, resolve) = (w(0), w(8), w(16));
    // The O_* flags there are.
    if flags & !0o37777703 != 0 || mode & !0o7777 != 0 || (mode != 0 && flags & CREATES == 0) || (flags & O_PATH as u64 != 0 && flags & !(WITH_PATH as u64) != 0) {
        return Err(-EINVAL);
    }
    if resolve & !(NO_XDEV | NO_MAGICLINKS | NO_SYMLINKS | BENEATH | IN_ROOT | CACHED) != 0 || resolve & (BENEATH | IN_ROOT) == BENEATH | IN_ROOT {
        return Err(-EINVAL);
    }
    if resolve & CACHED != 0 {
        return Err(-EAGAIN);
    }
    if resolve & IN_ROOT != 0 {
        return Err(-EOPNOTSUPP);
    }
    let dirfd = a[0] as i32 as i64;
    open_as(s, lx, dirfd, a[1], flags as u32, mode, resolve)
}

/// Does call `n` need more of a file it names by number than its place, all
/// O_PATH gives (EBADF)?
pub fn only_path(lx: &mut Lx, n: u64, a: [u64; 6]) -> bool {
    let numbers = match n {
        nr::READ | nr::WRITE | nr::PREAD64 | nr::PWRITE64 | nr::READV | nr::WRITEV | nr::PREADV | nr::PWRITEV | nr::PREADV2 | nr::PWRITEV2 => &a[..1],
        nr::LSEEK | nr::GETDENTS64 | nr::FTRUNCATE | nr::FALLOCATE | nr::IOCTL | nr::FLOCK | nr::FCHMOD | nr::FCHOWN => &a[..1],
        nr::FSYNC | nr::FDATASYNC | nr::SYNCFS | nr::SYNC_FILE_RANGE | nr::FADVISE64 | nr::READAHEAD => &a[..1],
        // F_SETFL and the locks (12 to 14: an i386 program's).
        nr::FCNTL if matches!(a[1], 4..=7 | 12..=14 | 36..=38) => &a[..1],
        nr::UTIMENSAT if a[1] == 0 => &a[..1],
        nr::SENDFILE => &a[..2],
        nr::BIND | nr::LISTEN | nr::CONNECT | nr::ACCEPT | nr::ACCEPT4 | nr::SENDTO | nr::RECVFROM | nr::SENDMSG | nr::RECVMSG | nr::SHUTDOWN => &a[..1],
        nr::GETSOCKNAME | nr::GETPEERNAME | nr::GETSOCKOPT | nr::SETSOCKOPT => &a[..1],
        nr::COPY_FILE_RANGE | nr::SPLICE => &[a[0], a[2]][..],
        nr::EPOLL_CTL => &a[2..3],
        nr::MMAP if a[3] & 0x20 == 0 => &a[4..5],
        _ => return false,
    };
    numbers.iter().any(|fd| matches!(lx.fds.get(*fd as i32 as i64), Some(Fd::File { open } | Fd::Dir { open }) if opens::get(*open).flags & O_PATH != 0))
}

/// Closes file `fd`. True: `io::collect` must look for what nobody holds.
pub fn let_go(lx: &mut Lx, fd: i64) -> bool {
    let Some(f) = lx.fds.get(fd).copied() else { return false };
    super::locks::closed(lx, &f);
    let collected = opens::to_collect(&f);
    lx.fds.close(fd);
    super::epoll::forget(lx, fd, &f);
    collected
}

pub fn dup2(lx: &mut Lx, old: i64, new: i64, flags: u64, plain: bool) -> Result<i64, i64> {
    lx.fds.get(old).ok_or(-EBADF)?;
    if old == new {
        return if plain { Ok(new) } else { Err(-EINVAL) };
    }
    if !(0..lx.fds.limit() as i64).contains(&new) {
        return Err(-EBADF);
    }
    let collected = let_go(lx, new);
    let r = lx.fds.dup(old, Some(new), flags & O_CLOEXEC as u64 != 0).ok_or(-EBADF);
    if collected {
        super::io::collect();
    }
    r
}

/// How a file is open (`O_RDONLY`...).
pub fn open_flags(f: Fd) -> u32 {
    match f {
        Fd::File { open } => opens::get(open).flags & (O_ACCMODE | O_APPEND | O_NONBLOCK | O_PATH),
        Fd::Mem { ro: true, .. } => O_RDONLY,
        Fd::Pipe { write, nonblock, .. } => (if write { O_WRONLY } else { O_RDONLY }) | if nonblock { 0o4000 } else { 0 },
        Fd::Pty { nonblock, .. } | Fd::Fifo { nonblock, .. } | Fd::Sock { nonblock, .. } | Fd::Inet { nonblock, .. } | Fd::Event { nonblock, .. } | Fd::Timer { nonblock, .. } | Fd::Notify { nonblock, .. } | Fd::Queue { nonblock, .. } | Fd::Signals { nonblock, .. } | Fd::Pid { nonblock, .. } | Fd::Pcm { nonblock, .. } | Fd::Ctl { nonblock, .. } | Fd::Drm { nonblock, .. } | Fd::Camera { nonblock, .. } | Fd::Input { nonblock, .. } => O_RDWR | if nonblock { 0o4000 } else { 0 },
        Fd::Dir { open } => O_RDONLY | O_DIRECTORY | opens::get(open).flags & O_PATH,
        _ => O_RDWR,
    }
}

pub fn fcntl(lx: &mut Lx, root: u64, fd: i64, cmd: u64, arg: u64) -> Result<i64, i64> {
    if let Some(r) = super::locks::fcntl(lx, root, fd, cmd, arg) {
        return r;
    }
    let f = *lx.fds.get(fd).ok_or(-EBADF)?;
    match cmd {
        0 | 1030 if arg as usize >= lx.fds.limit() => Err(-EINVAL),
        0 | 1030 => lx.fds.open_from(f, arg as usize, cmd == 1030).ok_or(-EMFILE),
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
                    *flags = (*flags & !(O_APPEND | O_NONBLOCK)) | (arg as u32 & (O_APPEND | O_NONBLOCK));
                }
                Some(Fd::Pipe { nonblock, .. } | Fd::Fifo { nonblock, .. } | Fd::Sock { nonblock, .. } | Fd::Inet { nonblock, .. } | Fd::Event { nonblock, .. } | Fd::Timer { nonblock, .. } | Fd::Notify { nonblock, .. } | Fd::Queue { nonblock, .. } | Fd::Signals { nonblock, .. } | Fd::Pid { nonblock, .. } | Fd::Pcm { nonblock, .. } | Fd::Ctl { nonblock, .. } | Fd::Drm { nonblock, .. } | Fd::Camera { nonblock, .. } | Fd::Input { nonblock, .. }) => {
                    *nonblock = arg & 0o4000 != 0
                }
                Some(t @ (Fd::Tty | Fd::Pty { .. })) => *t = super::pty::unblocked(*t, arg & 0o4000 != 0),
                _ => {}
            }
            Ok(0)
        }
        // F_SETPIPE_SZ, F_GETPIPE_SZ
        1031 | 1032 => match f {
            Fd::Pipe { id, gen, .. } | Fd::Fifo { id, gen, .. } => super::pipe::size(id, gen, (cmd == 1031).then_some(arg)),
            _ => Err(-EBADF),
        },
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
    // FIONCLEX, FIOCLEX: closed when another program starts, or not.
    const CLOEXEC: [u64; 2] = [0x5450, 0x5451];
    let f = *lx.fds.get(fd).ok_or(-EBADF)?;
    if req == FIONBIO {
        let on = user(lx, root, arg, 4, false).ok_or(-EFAULT)?.iter().any(|b| *b != 0);
        let flags = fcntl(lx, root, fd, 3, 0)? as u64 & !(O_NONBLOCK as u64);
        return fcntl(lx, root, fd, 4, flags | if on { O_NONBLOCK as u64 } else { 0 });
    }
    if CLOEXEC.contains(&req) {
        lx.fds.set_cloexec(fd, req == CLOEXEC[1]);
        return Ok(0);
    }
    match f {
        Fd::Inet { .. } => return super::inet::ioctl(lx, root, fd, req, arg),
        Fd::Input { .. } => return super::pad::ioctl(lx, root, fd, req, arg),
        Fd::Pcm { .. } => return super::snd::pcm(lx, root, fd, req, arg),
        Fd::Drm { .. } => return super::drm::ioctl(lx, root, fd, req, arg),
        Fd::Camera { .. } => return super::video::ioctl(lx, root, fd, req, arg),
        Fd::Ctl { .. } => return super::snd::control(lx, root, fd, req, arg),
        Fd::Pipe { id, gen, .. } | Fd::Fifo { id, gen, .. } | Fd::Sock { id, gen, .. } if req == FIONREAD => {
            let n = match f {
                Fd::Sock { .. } => super::sock::queued(id, gen),
                _ => super::pipe::queued(id, gen),
            };
            user(lx, root, arg, 4, true).ok_or(-EFAULT)?.copy_from_slice(&(n as i32).to_le_bytes());
            return Ok(0);
        }
        Fd::Notify { id, gen, .. } if req == FIONREAD => {
            let n = super::notify::waiting(id, gen) as i32;
            user(lx, root, arg, 4, true).ok_or(-EFAULT)?.copy_from_slice(&n.to_le_bytes());
            return Ok(0);
        }
        // RNDGETENTCNT: always enough.
        Fd::Random if req == 0x8004_5200 => {
            user(lx, root, arg, 4, true).ok_or(-EFAULT)?.copy_from_slice(&256u32.to_le_bytes());
            return Ok(0);
        }
        // FICLONE, FICLONERANGE: jfs shares no blocks (the caller then copies).
        Fd::File { .. } if req == 0x4004_9409 || req == 0x4020_940d => return Err(-EOPNOTSUPP),
        Fd::File { .. } | Fd::Mem { .. } if req == FIONREAD => {
            let at = lseek(lx, fd, 0, 1)?;
            let left = lseek(lx, fd, 0, 2)? - at;
            lseek(lx, fd, at, 0)?;
            user(lx, root, arg, 4, true).ok_or(-EFAULT)?.copy_from_slice(&(left.max(0) as i32).to_le_bytes());
            return Ok(0);
        }
        _ => {}
    }
    let f = *lx.fds.get(fd).ok_or(-EBADF)?;
    super::pty::ioctl(lx, root, fd, &f, req, arg)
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
    let until = timeout.map(|t| sched::after_ns(t.saturating_mul(1_000_000)));
    loop {
        let mut ready = 0;
        let mut deadline = None;
        let pass = super::pipe::Pass::begin();
        for i in 0..n {
            let e: [u8; 8] = bytes(lx, root, fds + i * 8).ok_or(-EFAULT)?;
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

/// `select` (a `timeval`) and `pselect6` (a `timespec`): `poll` with bit sets of up to `MAX_FDS` files. The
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
    // `pselect6`'s sixth argument: where its signal mask is, and its size.
    let mut mask = [0u64; 2];
    if spec && a[5] != 0 {
        let b = user(lx, root, a[5], 16, false).ok_or(-EFAULT)?;
        mask = [0, 8].map(|k| u64::from_le_bytes(b[k..k + 8].try_into().unwrap()));
    }
    let r = super::signal::masked(lx, root, mask[0], mask[1], |lx| select_inner(lx, root, n as usize, [a[1], a[2], a[3]], timeout));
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
    let until = timeout.map(|t| sched::after_ns(t.saturating_mul(1_000_000)));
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

/// `ppoll`: `poll` with a `timespec` (null: forever) and a signal mask.
pub fn ppoll(lx: &mut Lx, root: u64, [fds, n, ts, mask, size, _]: [u64; 6]) -> Result<i64, i64> {
    let timeout = if ts == 0 {
        None
    } else {
        let b: [u8; 16] = user(lx, root, ts, 16, false).ok_or(-EFAULT)?.try_into().unwrap();
        Some(read_timespec(&b).ok_or(-EINVAL)?.div_ceil(1_000_000))
    };
    super::signal::masked(lx, root, mask, size, |lx| poll(lx, root, fds, n, timeout))
}
