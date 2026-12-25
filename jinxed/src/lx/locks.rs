//! Locks on files between Linux programs: `flock`, `fcntl`'s F_SETLK and
//! open file description locks (`jinxed::linux::locks`). A program that
//! waits for one is woken whenever any lock goes, and looks again.

use core::ptr::addr_of_mut;

use jinxed::linux::abi::*;
use jinxed::linux::fds::Fd;
use jinxed::linux::locks::{deadlock, range, Lock, Locks, Owner, END};
use jinxed::tasks::{Slots, MAX_TASKS};

use super::mem::user;
use super::{opens, Lx};
use crate::{process, sched};

static mut LOCKS: Locks = Locks::new();
static mut WAITERS: Slots = Slots::EMPTY;
/// By task slot: the process waiting for a lock, and the one that has it
/// (0, 0: none).
static mut WAITS: [(u32, u32); MAX_TASKS] = [(0, 0); MAX_TASKS];

fn locks() -> &'static mut Locks {
    // SAFETY: jinxed runs one task at a time, interrupts off in the kernel.
    unsafe { &mut *addr_of_mut!(LOCKS) }
}

fn waiters() -> &'static mut Slots {
    // SAFETY: as above.
    unsafe { &mut *addr_of_mut!(WAITERS) }
}

fn waits() -> &'static mut [(u32, u32); MAX_TASKS] {
    // SAFETY: as above.
    unsafe { &mut *addr_of_mut!(WAITS) }
}

/// Is open file `other` the same file as `open`?
fn same(open: u16) -> impl Fn(u16) -> bool {
    let path = opens::get(open).path;
    move |other| other == open || opens::get(other).path == path
}

fn wake() {
    for slot in waiters().iter() {
        sched::wake_slot(slot);
    }
}

/// Drops the locks `gone` says go, and lets those who wait look again.
fn drop(gone: impl Fn(&Lock) -> bool) {
    if locks().drop(gone) {
        wake();
    }
}

/// The task in `slot` waits for no lock anymore.
pub fn unwatch(slot: usize) {
    waiters().remove(slot);
    waits()[slot] = (0, 0);
}

/// Process `pid` ended.
pub fn ended(pid: u32) {
    drop(|l| l.owner == Owner::Process(pid));
}

/// Nobody has the open file `open` any more.
pub fn freed(open: u16) {
    drop(|l| l.file == open);
}

/// Must nobody have `open` for its locks to go?
pub fn held_by(open: u16) -> bool {
    locks().all().iter().any(|l| l.owner == Owner::Flock(open) || l.owner == Owner::Open(open))
}

/// Process `lx` closes `f`: as POSIX has it, all its locks on that file go,
/// whichever descriptor they were taken through.
pub fn closed(lx: &Lx, f: &Fd) {
    if let Fd::File { open } | Fd::Dir { open } = *f {
        if !locks().all().is_empty() {
            let same = same(open);
            drop(|l| l.owner == Owner::Process(lx.leader) && same(l.file));
        }
    }
}

/// The program `lx` becomes another one: the files that close with it.
pub fn exec(lx: &Lx) {
    for (f, cloexec) in lx.fds.all() {
        if cloexec {
            closed(lx, &f);
        }
    }
}

/// Who the locks of `lx` count for.
fn by(lx: &Lx) -> u64 {
    lx.view.map_or(0, |v| core::ptr::from_ref(v) as u64)
}

/// Gives or takes back (`lock`) a lock on the file open as `fd`, once
/// nothing is in its way.
fn set(lx: &mut Lx, fd: i64, want: Lock, lock: bool, wait: bool) -> Result<i64, i64> {
    let me = sched::current_slot();
    if lock {
        while let Some(l) = locks().conflict(&want, same(want.file)) {
            if !wait {
                return Err(-EAGAIN);
            }
            if let (Owner::Process(a), Owner::Process(b)) = (want.owner, l.owner) {
                deadlock(a, b, waits())?;
                waits()[me] = (a, b);
            }
            waiters().add(me);
            let r = super::signal::block(None);
            unwatch(me);
            r?;
            // Another thread may have closed it: nobody would drop the lock.
            if !matches!(lx.fds.get(fd), Some(Fd::File { open } | Fd::Dir { open }) if *open == want.file) {
                return Err(-EBADF);
            }
        }
    }
    locks().set(&want, lock, same(want.file))?;
    // One made smaller, or to read only, may let others go on.
    wake();
    Ok(0)
}

/// `flock(fd, op)`.
pub fn flock(lx: &mut Lx, fd: i64, op: u64) -> Result<i64, i64> {
    const NB: u64 = 4;
    let write = match op & !NB {
        1 => Some(false),
        2 => Some(true),
        8 => None,
        _ => return Err(-EINVAL),
    };
    let open = match *lx.fds.get(fd).ok_or(-EBADF)? {
        Fd::File { open } | Fd::Dir { open } => open,
        // Only one could ever hold it: given.
        _ => return Ok(0),
    };
    let want = Lock { owner: Owner::Flock(open), file: open, write: write.unwrap_or(false), start: 0, last: END, by: by(lx) };
    // As on Linux, changing one's kind gives it back first.
    if let Some(w) = write {
        if locks().all().iter().any(|l| l.owner == want.owner && l.write != w) {
            set(lx, fd, want, false, false)?;
        }
    }
    set(lx, fd, want, write.is_some(), op & NB == 0)
}

const GETLK: u64 = 5;
const SETLKW: u64 = 7;
const OFD_GETLK: u64 = 36;
const OFD_SETLKW: u64 = 38;

/// `fcntl`'s lock commands (GETLK, SETLK and SETLKW, in this order); `None` if `cmd` is none of them.
pub fn fcntl(lx: &mut Lx, root: u64, fd: i64, cmd: u64, arg: u64) -> Option<Result<i64, i64>> {
    // An i386 program's F_GETLK64... take 64-bit offsets, the others 32-bit
    // ones, in its own layout.
    let (cmd, wide) = match cmd {
        12..=14 if lx.compat => (cmd - 12 + GETLK, true),
        GETLK..=SETLKW => (cmd, !lx.compat),
        OFD_GETLK..=OFD_SETLKW => (cmd, true),
        _ => return None,
    };
    Some(posix(lx, root, fd, cmd, arg, wide))
}

fn posix(lx: &mut Lx, root: u64, fd: i64, cmd: u64, arg: u64, wide: bool) -> Result<i64, i64> {
    // Where l_start, l_len and l_pid are (l_type and l_whence: 0 and 2).
    let (start, len, pid, size) = match (lx.compat, wide) {
        (false, _) => (8, 16, 24, 32),
        (true, true) => (4, 12, 20, 24),
        (true, false) => (4, 8, 12, 16),
    };
    let mut b = [0u8; 32];
    let b = &mut b[..size as usize];
    // (Only GETLK writes it: some keep it in memory that can't be written.)
    b.copy_from_slice(user(lx, root, arg, size, false).ok_or(-EFAULT)?);
    let word = |b: &[u8], at: usize| {
        if wide { i64::from_le_bytes(b[at..at + 8].try_into().unwrap()) } else { i32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as i64 }
    };
    let kind = i16::from_le_bytes([b[0], b[1]]);
    let ofd = cmd >= OFD_GETLK;
    if ofd && b[pid..pid + 4] != [0; 4] {
        return Err(-EINVAL);
    }
    let open = match *lx.fds.get(fd).ok_or(-EBADF)? {
        Fd::File { open } => open,
        // Nothing keeps one for these: none is ever in the way.
        _ if matches!(cmd, GETLK | OFD_GETLK) => {
            user(lx, root, arg, 2, true).ok_or(-EFAULT)?.copy_from_slice(&2u16.to_le_bytes());
            return Ok(0);
        }
        _ => return Ok(0),
    };
    let o = *opens::get(open);
    let base = match i16::from_le_bytes([b[2], b[3]]) {
        0 => 0,
        1 => o.pos,
        2 => process::files().info(o.path.as_str()).map_err(super::files::errno)?.size as u64,
        _ => return Err(-EINVAL),
    };
    let (from, last) = range(base, word(b, start), word(b, len))?;
    let write = match kind {
        0 => Some(false),
        1 => Some(true),
        2 if !matches!(cmd, GETLK | OFD_GETLK) => None,
        _ => return Err(-EINVAL),
    };
    let owner = if ofd { Owner::Open(open) } else { Owner::Process(lx.leader) };
    let want = Lock { owner, file: open, write: write.unwrap_or(false), start: from, last, by: by(lx) };
    if matches!(cmd, GETLK | OFD_GETLK) {
        match locks().conflict(&want, same(open)) {
            None => b[..2].copy_from_slice(&2u16.to_le_bytes()),
            Some(l) => {
                b[..2].copy_from_slice(&(l.write as u16).to_le_bytes());
                b[2..4].fill(0);
                let l_len = if l.last == END { 0 } else { l.last - l.start + 1 };
                for (at, v) in [(start, l.start), (len, l_len)] {
                    if wide {
                        b[at..at + 8].copy_from_slice(&v.to_le_bytes());
                    } else {
                        b[at..at + 4].copy_from_slice(&i32::try_from(v).map_err(|_| -EOVERFLOW)?.to_le_bytes());
                    }
                }
                let who = if let Owner::Process(p) = l.owner { p as i32 } else { -1 };
                b[pid..pid + 4].copy_from_slice(&who.to_le_bytes());
            }
        }
        user(lx, root, arg, size, true).ok_or(-EFAULT)?.copy_from_slice(b);
        return Ok(0);
    }
    let access = o.flags & O_ACCMODE;
    if (write == Some(true) && access == O_RDONLY) || (write == Some(false) && access == O_WRONLY) {
        return Err(-EBADF);
    }
    set(lx, fd, want, write.is_some(), matches!(cmd, SETLKW | OFD_SETLKW))
}
