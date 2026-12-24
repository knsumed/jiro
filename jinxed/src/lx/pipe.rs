//! Pipes between Linux programs: a 4 KiB ring each.
//!
//! A pipe has no counts of its ends: an end is open while some program
//! holds a file for it, found by looking through every program's files.
//! That is at most 64 programs of 64 files, and it can't go wrong when a
//! program is stopped in the middle of something.

use core::ptr::addr_of_mut;

use jinxed::linux::abi::{EAGAIN, EBADF, EFAULT, EMFILE, ENFILE, ENOMEM, EPIPE, O_CLOEXEC};
use jinxed::linux::fds::Fd;
use jinxed::tasks::Slots;

use super::io::Seen;
use super::mem::user;
use super::{Lx, IO_MAX};
use crate::{process, sched};

/// Pipes in all (Wine keeps two for each thread of each program).
const MAX: usize = 256;
const SIZE: usize = 4096;
const O_NONBLOCK: u64 = 0o4000;
/// Free frames jinxed keeps for itself.
const RESERVE: u64 = 1024;

#[derive(Clone, Copy)]
struct Pipe {
    /// Its frame (0: this pipe is free).
    buf: u64,
    start: usize,
    len: usize,
    /// Task slots waiting for it to change.
    waiters: Slots,
    /// Counts the pipes that used this id: an end of an older one finds
    /// nothing.
    gen: u16,
}

static mut PIPES: [Pipe; MAX] = [Pipe { buf: 0, start: 0, len: 0, waiters: Slots::EMPTY, gen: 0 }; MAX];

fn pipes() -> &'static mut [Pipe; MAX] {
    unsafe { &mut *addr_of_mut!(PIPES) }
}

fn ring(p: &Pipe) -> &'static mut [u8] {
    // SAFETY: the pipe's own frame, identity-mapped.
    unsafe { core::slice::from_raw_parts_mut(process::frame_ptr(p.buf), SIZE) }
}

/// Which pipes have a reading end and a writing end open (one bit each),
/// found once for a whole `Pass`.
struct Ends {
    depth: u32,
    done: bool,
    read: [u64; MAX / 64],
    write: [u64; MAX / 64],
}

static mut ENDS: Ends = Ends { depth: 0, done: false, read: [0; MAX / 64], write: [0; MAX / 64] };

fn ends_cache() -> &'static mut Ends {
    // SAFETY: one CPU, and jinxed is not preempted.
    unsafe { &mut *addr_of_mut!(ENDS) }
}

/// While one lasts, a look at many files (a pass of `poll`, `select` or
/// `epoll_wait`, in which no file is opened or closed and nothing waits),
/// the pipes' ends are found once for all of it, not once a file: a
/// program could ask about one pipe a thousand times a call, with
/// hundreds of programs to look in. A program ended inside one (no memory
/// for the page it asks about) never drops it: `ended` clears it.
pub struct Pass(());

impl Pass {
    pub fn begin() -> Pass {
        ends_cache().depth += 1;
        Pass(())
    }
}

impl Drop for Pass {
    fn drop(&mut self) {
        let s = ends_cache();
        s.depth -= 1;
        if s.depth == 0 {
            s.done = false;
        }
    }
}

/// Whether pipe `id` has a reading end and a writing end open.
fn ends(id: usize) -> (bool, bool) {
    let s = ends_cache();
    if s.depth == 0 {
        return ends_now(Some(id));
    }
    if !s.done {
        s.read = [0; MAX / 64];
        s.write = [0; MAX / 64];
        ends_now(None);
        ends_cache().done = true;
    }
    let s = ends_cache();
    (s.read[id / 64] >> (id % 64) & 1 != 0, s.write[id / 64] >> (id % 64) & 1 != 0)
}

/// The ends of pipe `only` (the look stops once both are found), or
/// (None) of every pipe, noted in the cache.
fn ends_now(only: Option<usize>) -> (bool, bool) {
    let (mut r, mut w) = (false, false);
    // True: nothing more to find.
    let mut note = |fd: &Fd| {
        if let Fd::Pipe { id: i, gen: g, write, .. } = *fd {
            let i = i as usize;
            if i >= MAX || pipes()[i].gen != g || only.is_some_and(|o| o != i) {
                return false;
            }
            if only.is_none() {
                let s = ends_cache();
                let set = if write { &mut s.write } else { &mut s.read };
                set[i / 64] |= 1 << (i % 64);
            }
            if write { w = true } else { r = true }
        }
        only.is_some() && r && w
    };
    for lx in super::all() {
        for (fd, _) in lx.fds.all() {
            if note(&fd) {
                return (true, true);
            }
        }
    }
    // An end on its way to a program over a socket is open too.
    let _ = super::sock::carries(&mut note) || super::bus::carries(&mut note);
    (r, w)
}

/// Bytes waiting to be read (FIONREAD).
pub fn queued(id: u8, gen: u16) -> usize {
    pipes().get(id as usize).filter(|p| p.buf != 0 && p.gen == gen).map_or(0, |p| p.len)
}

pub fn gen_of(id: u8) -> Option<u16> {
    pipes().get(id as usize).filter(|p| p.buf != 0).map(|p| p.gen)
}

fn wake(p: &Pipe) {
    super::io::changed();
    for slot in p.waiters.iter() {
        sched::wake_slot(slot);
    }
}

/// Frees the pipes nobody holds and wakes whoever waits on the others (an
/// end may have closed). `io::collect` calls it.
pub fn sweep(seen: &Seen) {
    for id in 0..MAX {
        let p = pipes()[id];
        if p.buf == 0 {
            continue;
        }
        if !seen.pipe(id) {
            process::frames().free(p.buf);
            pipes()[id] = Pipe { buf: 0, start: 0, len: 0, waiters: Slots::EMPTY, gen: p.gen };
        }
        wake(&p);
    }
}

/// The task in `slot` waits for no pipe anymore. Nothing calls this during
/// a `Pass`, so one still open here belongs to a program that ended in it.
pub fn ended(slot: usize) {
    let s = ends_cache();
    (s.depth, s.done) = (0, false);
    for p in pipes().iter_mut() {
        p.waiters.remove(slot);
    }
}

/// `pipe2`: makes a pipe and writes its two files at `at`.
pub fn create(lx: &mut Lx, root: u64, at: u64, flags: u64) -> Result<i64, i64> {
    user(lx, root, at, 8, true).ok_or(-EFAULT)?;
    let id = pipes().iter().position(|p| p.buf == 0).ok_or(-ENFILE)?;
    if process::frames().free_count() < RESERVE {
        return Err(-ENOMEM);
    }
    let buf = process::frames().alloc().ok_or(-ENOMEM)?;
    let gen = pipes()[id].gen.wrapping_add(1);
    pipes()[id] = Pipe { buf, start: 0, len: 0, waiters: Slots::EMPTY, gen };
    let (cloexec, nonblock) = (flags & O_CLOEXEC as u64 != 0, flags & O_NONBLOCK != 0);
    let r = lx.fds.open(Fd::Pipe { id: id as u8, gen, write: false, nonblock }, cloexec);
    let w = r.and_then(|_| lx.fds.open(Fd::Pipe { id: id as u8, gen, write: true, nonblock }, cloexec));
    let (Some(r), Some(w)) = (r, w) else {
        if let Some(r) = r {
            lx.fds.close(r);
        }
        super::io::collect();
        return Err(-EMFILE);
    };
    let out = user(lx, root, at, 8, true).ok_or(-EFAULT)?;
    out[..4].copy_from_slice(&(r as i32).to_le_bytes());
    out[4..].copy_from_slice(&(w as i32).to_le_bytes());
    Ok(0)
}

/// Blocks the running task until pipe `id` changes.
/// Err(EINTR): a signal came first.
fn wait(id: usize) -> Result<(), i64> {
    if super::signal::interrupted() {
        return Err(-jinxed::linux::abi::EINTR);
    }
    let me = sched::current_slot();
    pipes()[id].waiters.add(me);
    sched::block(None);
    pipes()[id].waiters.remove(me);
    Ok(())
}

/// Pipe `id` is still the one of generation `gen` (it may have been
/// freed and made again while the caller waited).
fn same(id: usize, gen: u16) -> Result<Pipe, i64> {
    let p = pipes()[id];
    if p.buf == 0 || p.gen != gen {
        return Err(-EBADF);
    }
    Ok(p)
}

pub fn read(lx: &mut Lx, root: u64, id: u8, gen: u16, nonblock: bool, buf: u64, len: u64) -> Result<i64, i64> {
    let id = id as usize;
    let len = len.min(IO_MAX) as usize;
    loop {
        let p = same(id, gen)?;
        if p.len > 0 && len > 0 {
            let n = len.min(p.len);
            let dest = user(lx, root, buf, n as u64, true).ok_or(-EFAULT)?;
            let r = ring(&p);
            for (k, b) in dest.iter_mut().enumerate() {
                *b = r[(p.start + k) % SIZE];
            }
            let q = &mut pipes()[id];
            q.start = (q.start + n) % SIZE;
            q.len -= n;
            wake(q);
            return Ok(n as i64);
        }
        if len == 0 || !ends(id).1 {
            return Ok(0);
        }
        if nonblock {
            return Err(-EAGAIN);
        }
        wait(id)?;
    }
}

pub fn write(lx: &mut Lx, root: u64, id: u8, gen: u16, nonblock: bool, buf: u64, len: u64) -> Result<i64, i64> {
    let id = id as usize;
    let len = len.min(IO_MAX) as usize;
    let mut done = 0;
    loop {
        let p = match same(id, gen) {
            Ok(p) => p,
            Err(e) => return if done > 0 { Ok(done as i64) } else { Err(e) },
        };
        if !ends(id).0 {
            return if done > 0 { Ok(done as i64) } else { Err(-EPIPE) };
        }
        let room = SIZE - p.len;
        if room > 0 && done < len {
            let n = room.min(len - done);
            let src = user(lx, root, buf + done as u64, n as u64, false).ok_or(-EFAULT)?;
            let r = ring(&p);
            for (k, b) in src.iter().enumerate() {
                r[(p.start + p.len + k) % SIZE] = *b;
            }
            let q = &mut pipes()[id];
            q.len += n;
            done += n;
            wake(q);
        }
        if done == len {
            return Ok(done as i64);
        }
        if nonblock {
            return if done > 0 { Ok(done as i64) } else { Err(-EAGAIN) };
        }
        if let Err(e) = wait(id) {
            return if done > 0 { Ok(done as i64) } else { Err(e) };
        }
    }
}

/// What pipe `id` has room for of `data`, from jinxed.
pub fn put(id: u8, gen: u16, data: &[u8]) -> usize {
    let id = id as usize;
    let Ok(p) = same(id, gen) else { return 0 };
    let n = data.len().min(SIZE - p.len);
    let r = ring(&p);
    for (k, b) in data[..n].iter().enumerate() {
        r[(p.start + p.len + k) % SIZE] = *b;
    }
    let q = &mut pipes()[id];
    q.len += n;
    wake(q);
    n
}

/// `poll` events of a pipe end: POLLIN, POLLOUT, POLLERR, POLLHUP.
pub fn events(id: u8, gen: u16, write: bool) -> i16 {
    let Ok(p) = same(id as usize, gen) else { return 0x20 }; // POLLNVAL
    let (r, w) = ends(id as usize);
    if write {
        if !r { 0x8 } else if p.len < SIZE { 0x4 } else { 0 }
    } else if p.len > 0 {
        0x1
    } else if !w {
        0x10
    } else {
        0
    }
}

/// The running task wants to hear when pipe `id` changes (`poll`).
pub fn watch(id: u8) {
    pipes()[id as usize].waiters.add(sched::current_slot());
}
