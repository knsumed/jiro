//! `inotify` (`jinxed::linux::notify` keeps what is watched) and `signalfd`:
//! files a program reads to hear of changes to files, and of its signals.

use core::ptr::null_mut;

use jinxed::fs;
use jinxed::linux::abi::{Target, PADS, EAGAIN, EFAULT, EINVAL, EMFILE, ENOENT, ENOTDIR, EBADF};
use jinxed::linux::fds::Fd;
use jinxed::linux::notify::{Did, Table, DONT_FOLLOW, LISTS, ONLYDIR};
use jinxed::linux::opens::is_gone;
use jinxed::linux::PAGE;
use jinxed::tasks::Slots;

use super::files::{errno, target, target_link};
use super::io::{self, Seen, POLLIN, POLLNVAL};
use super::mem::user;
use super::Lx;
use crate::process::{self, Space};
use crate::sched;

const NONBLOCK: u64 = 0o4000;
const CLOEXEC: u64 = 0o2000000;

/// The table, in frames taken when a program first asks for a list.
static mut TABLE: *mut Table = null_mut();
static mut WAITERS: [Slots; LISTS] = [Slots::EMPTY; LISTS];

fn table() -> Option<&'static mut Table> {
    // SAFETY: jinxed runs one task at a time; the frames, once taken, are the
    // table's for good.
    unsafe { TABLE.as_mut() }
}

fn waiters() -> &'static mut [Slots; LISTS] {
    // SAFETY: as above.
    unsafe { &mut *core::ptr::addr_of_mut!(WAITERS) }
}

/// `inotify_init1`.
pub fn init(lx: &mut Lx, flags: u64) -> Result<i64, i64> {
    if flags & !(NONBLOCK | CLOEXEC) != 0 {
        return Err(-EINVAL);
    }
    if table().is_none() {
        let pages = (size_of::<Table>() as u64).div_ceil(PAGE);
        let at = process::frames().alloc_contiguous(pages).ok_or(-EMFILE)? as *mut Table;
        // SAFETY: frames of its own; zeros are an empty table.
        unsafe {
            core::ptr::write_bytes(at, 0, 1);
            TABLE = at;
        }
    }
    let (id, gen) = table().and_then(|t| t.open()).ok_or(-EMFILE)?;
    lx.fds.open(Fd::Notify { id, gen, nonblock: flags & NONBLOCK != 0 }, flags & CLOEXEC != 0).ok_or_else(|| {
        io::collect();
        -EMFILE
    })
}

pub fn gen_of(id: u8) -> Option<u16> {
    table()?.gen_of(id)
}

fn list(lx: &mut Lx, fd: i64) -> Result<(u8, &'static mut Table), i64> {
    match *lx.fds.get(fd).ok_or(-EBADF)? {
        Fd::Notify { id, gen, .. } if gen_of(id) == Some(gen) => Ok((id, table().ok_or(-EBADF)?)),
        _ => Err(-EINVAL),
    }
}

/// `inotify_add_watch`.
pub fn add(s: &mut Space, lx: &mut Lx, a: [u64; 6]) -> Result<i64, i64> {
    let (id, t) = list(lx, a[0] as i64)?;
    let mask = a[2] as u32;
    let at = jinxed::linux::abi::AT_FDCWD;
    let what = if mask & DONT_FOLLOW != 0 { target_link(s, lx, at, a[1])? } else { target(s, lx, at, a[1])? };
    // Nothing happens to a device.
    let p = match what {
        Target::Arcane(p) => p,
        // Gamepads come and go there (`pad::plugged`).
        Target::Made(p) if p.as_str() == "/dev/input" => fs::Path::from_str(PADS).ok_or(-ENOENT)?,
        _ => return Err(-ENOENT),
    };
    let folder = process::files().info(p.as_str()).map_err(errno)?.kind == jfs::Kind::Folder;
    if mask & ONLYDIR != 0 && !folder {
        return Err(-ENOTDIR);
    }
    if !fs::someone_watches() {
        // A file closed before is not news.
        io::collect();
    }
    let wd = t.add(id, &p, mask)?;
    fs::tell_changes(true);
    Ok(wd as i64)
}

/// `inotify_rm_watch`.
pub fn remove(lx: &mut Lx, fd: i64, wd: i32) -> Result<i64, i64> {
    let (id, t) = list(lx, fd)?;
    t.remove(id, wd)?;
    fs::tell_changes(t.any());
    wake(id);
    Ok(0)
}

fn wake(id: u8) {
    io::changed();
    for slot in waiters()[id as usize].iter() {
        sched::wake_slot(slot);
    }
}

/// `path` changed (`fs::did`).
pub fn did(path: &str, did: Did) {
    if !matches!(did, Did::Attributes | Did::Closed) {
        for p in [path, if let Did::Renamed { to, .. } = did { to } else { path }] {
            crate::camera::changed(p);
            crate::firewall::forget(p);
        }
    }
    super::attrs::changed(path, did);
    if let Did::Made { .. } = did {
        super::opens::shift(path, super::files::place(path), true);
    }
    if !fs::someone_watches() {
        return;
    }
    let Some(t) = table() else { return };
    let did = match did {
        // Deleted, but kept for who has it open (`opens::park`).
        Did::Renamed { to, folder } if is_gone(to) => Did::Deleted { folder },
        d => d,
    };
    if is_gone(path) || fs::is_private(path) {
        return;
    }
    t.happened(path, did);
    for id in 0..LISTS as u8 {
        if t.waiting(id) > 0 {
            wake(id);
        }
    }
    fs::tell_changes(t.any());
}

pub fn events(id: u8, gen: u16) -> i16 {
    match table().filter(|t| t.gen_of(id) == Some(gen)) {
        None => POLLNVAL,
        Some(t) if t.waiting(id) > 0 => POLLIN,
        Some(_) => 0,
    }
}

/// `ioctl(FIONREAD)`.
pub fn waiting(id: u8, gen: u16) -> usize {
    table().filter(|t| t.gen_of(id) == Some(gen)).map_or(0, |t| t.waiting(id))
}

pub fn watch(id: u8) {
    waiters()[id as usize].add(sched::current_slot());
}

/// The task in `slot` waits for no list anymore.
pub fn ended(slot: usize) {
    for w in waiters().iter_mut() {
        w.remove(slot);
    }
}

pub fn read(lx: &mut Lx, root: u64, id: u8, gen: u16, nonblock: bool, buf: u64, len: u64) -> Result<i64, i64> {
    loop {
        let t = table().filter(|t| t.gen_of(id) == Some(gen)).ok_or(-EINVAL)?;
        if t.waiting(id) > 0 {
            let len = len.min(t.waiting(id) as u64);
            let out = user(lx, root, buf, len, true).ok_or(-EFAULT)?;
            return t.read(id, out).map(|n| n as i64);
        }
        if nonblock {
            return Err(-EAGAIN);
        }
        watch(id);
        io::wait(None)?;
    }
}

/// Frees the lists nothing holds.
pub fn sweep(seen: &Seen) {
    let Some(t) = table() else { return };
    for id in 0..LISTS {
        if t.gen_of(id as u8).is_some() && !seen.notify(id) {
            wake(id as u8);
            t.close(id);
        }
    }
    fs::tell_changes(t.any());
}

/// `signalfd4(fd, mask, size, flags)`.
pub fn signalfd(lx: &mut Lx, root: u64, fd: i64, mask: u64, size: u64, flags: u64) -> Result<i64, i64> {
    use jinxed::linux::signal::{SET_SIZE, UNBLOCKABLE};
    if size != SET_SIZE || flags & !(NONBLOCK | CLOEXEC) != 0 {
        return Err(-EINVAL);
    }
    let b = user(lx, root, mask, 8, false).ok_or(-EFAULT)?;
    let mask = u64::from_le_bytes(b.try_into().unwrap()) & !UNBLOCKABLE;
    if fd as i32 != -1 {
        // Other signals for the same file.
        return match lx.fds.get(fd).ok_or(-EBADF)? {
            Fd::Signals { mask: m, .. } => {
                *m = mask;
                Ok(fd)
            }
            _ => Err(-EINVAL),
        };
    }
    lx.fds.open(Fd::Signals { mask, nonblock: flags & NONBLOCK != 0 }, flags & CLOEXEC != 0).ok_or(-EMFILE)
}

/// A `signalfd_siginfo` for each signal of `mask` waiting for the program.
pub fn read_signals(lx: &mut Lx, root: u64, mask: u64, nonblock: bool, buf: u64, len: u64) -> Result<i64, i64> {
    const SIZE: u64 = jinxed::linux::pending::Info::FD_SIZE as u64;
    if len < SIZE {
        return Err(-EINVAL);
    }
    let len = len / SIZE * SIZE;
    // Before a signal is taken: it would be lost.
    user(lx, root, buf, len, true).ok_or(-EFAULT)?;
    loop {
        let mut n = 0;
        while n < len {
            let Some(i) = super::signal::take(lx, mask) else { break };
            user(lx, root, buf + n, SIZE, true).ok_or(-EFAULT)?.copy_from_slice(&i.to_signalfd());
            n += SIZE;
        }
        if n > 0 {
            return Ok(n as i64);
        }
        if nonblock {
            return Err(-EAGAIN);
        }
        super::signal::watch(mask);
        io::wait(None)?;
    }
}
