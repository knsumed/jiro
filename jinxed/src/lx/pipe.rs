//! Pipes between Linux programs: a ring of 64 KiB each, its frames taken
//! as it fills.
//!
//! A pipe has no counts of its ends: an end is open while some program
//! holds a file for it, found by looking through every program's files.
//! That is at most 64 programs of 64 files, and it can't go wrong when a
//! program is stopped in the middle of something.

use core::ptr::addr_of_mut;

use jinxed::linux::abi::{EAGAIN, EBADF, EBUSY, EFAULT, EINVAL, EMFILE, ENFILE, ENOMEM, EPERM, EPIPE, O_CLOEXEC};
use jinxed::linux::fds::Fd;
use jinxed::tasks::Slots;

use super::io::Seen;
use super::mem::user;
use super::{Lx, IO_MAX};
use crate::{process, sched};

/// Pipes in all (Wine keeps two for each thread of each program).
const MAX: usize = 256;
/// Most bytes one holds, and the bytes `write` never splits (PIPE_BUF).
const SIZE_MAX: usize = jinxed::linux::PIPE_MAX as usize;
const FRAME: usize = 4096;
const O_NONBLOCK: u64 = 0o4000;
/// Free frames jinxed keeps for itself.
const RESERVE: u64 = 1024;

#[derive(Clone, Copy)]
struct Pipe {
    /// Its frames; the first is there as long as the pipe (0: it is free),
    /// the others while there are bytes in them.
    bufs: [u64; SIZE_MAX / FRAME],
    start: usize,
    len: usize,
    /// Bytes ever taken out of it.
    gone: u64,
    /// Bytes it takes (`F_SETPIPE_SZ`): whole frames.
    size: usize,
    /// How many times a reading and a writing end were opened by name.
    opened: [u32; 2],
    /// Task slots waiting for it to change.
    waiters: Slots,
    /// Counts the pipes that used this id: an end of an older one finds
    /// nothing.
    gen: u16,
}

const FREE: Pipe = Pipe { bufs: [0; SIZE_MAX / FRAME], start: 0, len: 0, gone: 0, size: 0, opened: [0; 2], waiters: Slots::EMPTY, gen: 0 };
static mut PIPES: [Pipe; MAX] = [FREE; MAX];

fn pipes() -> &'static mut [Pipe; MAX] {
    unsafe { &mut *addr_of_mut!(PIPES) }
}

impl Pipe {
    /// The frame of the ring's byte `at`.
    fn frame(&mut self, at: usize) -> &mut u64 {
        &mut self.bufs[at % self.size / FRAME]
    }

    /// The bytes of the ring from `at` to the end of the frame it is in,
    /// which is there.
    fn piece(&mut self, at: usize) -> &'static mut [u8] {
        let off = at % FRAME;
        // SAFETY: the pipe's own frame, identity-mapped.
        unsafe { core::slice::from_raw_parts_mut(process::frame_ptr(*self.frame(at)).add(off), FRAME - off) }
    }

    /// The first `n` bytes went.
    fn took(&mut self, n: usize) {
        self.start = (self.start + n) % self.size;
        self.len -= n;
        self.gone += n as u64;
        if self.len == 0 {
            self.start = 0;
            for f in self.bufs[1..].iter_mut().filter(|f| **f != 0) {
                process::frames().free(core::mem::take(f));
            }
        }
    }

    /// Adds what it can of `data`; returns how much that was.
    fn add(&mut self, data: &[u8]) -> usize {
        let n = data.len().min(self.size - self.len);
        let mut done = 0;
        while done < n {
            let at = self.start + self.len;
            if *self.frame(at) == 0 {
                match process::frames().alloc().filter(|_| process::frames().free_count() >= RESERVE) {
                    Some(f) => *self.frame(at) = f,
                    None => break,
                }
            }
            let to = self.piece(at);
            let k = to.len().min(n - done);
            to[..k].copy_from_slice(&data[done..done + k]);
            self.len += k;
            done += k;
        }
        done
    }
}

/// Which pipes have a reading end and a writing end open (one bit each),
/// found once for a whole `Pass`.
struct Ends {
    depth: u32,
    /// Which pass it is.
    n: u32,
    done: bool,
    read: [u64; MAX / 64],
    write: [u64; MAX / 64],
}

static mut ENDS: Ends = Ends { depth: 0, n: 0, done: false, read: [0; MAX / 64], write: [0; MAX / 64] };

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
        let s = ends_cache();
        s.depth += 1;
        if s.depth == 1 {
            s.n = s.n.wrapping_add(1).max(1);
        }
        Pass(())
    }

    /// The number of the pass going on (0: none).
    pub fn number() -> u32 {
        let s = ends_cache();
        if s.depth > 0 { s.n } else { 0 }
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

/// Does a program (or a message) hold this end of pipe `id`?
pub fn held(id: u8, gen: u16, write: bool) -> bool {
    gen_of(id) == Some(gen) && {
        let (r, w) = ends(id as usize);
        if write { w } else { r }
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
        let (i, reads, writes) = match *fd {
            Fd::Pipe { id, gen, write, .. } if gen_of(id) == Some(gen) => (id as usize, !write, write),
            Fd::Fifo { id, gen, .. } if gen_of(id) == Some(gen) => (id as usize, true, true),
            _ => return false,
        };
        if only.is_some_and(|o| o != i) {
            return false;
        }
        if only.is_none() {
            let s = ends_cache();
            s.read[i / 64] |= (reads as u64) << (i % 64);
            s.write[i / 64] |= (writes as u64) << (i % 64);
        }
        r |= reads;
        w |= writes;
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
    pipes().get(id as usize).filter(|p| p.bufs[0] != 0 && p.gen == gen).map_or(0, |p| p.len)
}

pub fn gen_of(id: u8) -> Option<u16> {
    pipes().get(id as usize).filter(|p| p.bufs[0] != 0).map(|p| p.gen)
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
        if p.bufs[0] == 0 {
            continue;
        }
        if !seen.pipe(id) {
            for f in p.bufs.into_iter().filter(|f| *f != 0) {
                process::frames().free(f);
            }
            pipes()[id] = Pipe { gen: p.gen, ..FREE };
            super::fifo::freed(id as u8, p.gen);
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

/// A new pipe; a descriptor must name it before the next `collect`.
pub fn new() -> Result<(u8, u16), i64> {
    let id = pipes().iter().position(|p| p.bufs[0] == 0).ok_or(-ENFILE)?;
    if process::frames().free_count() < RESERVE {
        return Err(-ENOMEM);
    }
    let buf = process::frames().alloc().ok_or(-ENOMEM)?;
    // (0: no pipe, for `fifo`.)
    let gen = pipes()[id].gen.wrapping_add(1).max(1);
    pipes()[id] = Pipe { size: SIZE_MAX, gen, ..FREE };
    pipes()[id].bufs[0] = buf;
    Ok((id as u8, gen))
}

/// `pipe2`: makes a pipe and writes its two files at `at`.
pub fn create(lx: &mut Lx, root: u64, at: u64, flags: u64) -> Result<i64, i64> {
    // (O_DIRECT, packets, is not there.)
    if flags & !(O_CLOEXEC as u64 | O_NONBLOCK) != 0 {
        return Err(-EINVAL);
    }
    user(lx, root, at, 8, true).ok_or(-EFAULT)?;
    let (id, gen) = new()?;
    let (cloexec, nonblock) = (flags & O_CLOEXEC as u64 != 0, flags & O_NONBLOCK != 0);
    let r = lx.fds.open(Fd::Pipe { id, gen, write: false, nonblock }, cloexec);
    let w = r.and_then(|_| lx.fds.open(Fd::Pipe { id, gen, write: true, nonblock }, cloexec));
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
fn same(id: usize, gen: u16) -> Result<&'static mut Pipe, i64> {
    pipes().get_mut(id).filter(|p| p.bufs[0] != 0 && p.gen == gen).ok_or(-EBADF)
}

/// An end was opened by name (`fifo`), and is in the program's table: waits
/// until the other one has been too (not with `nonblock`).
pub fn meet(id: u8, gen: u16, write: bool, nonblock: bool) -> Result<(), i64> {
    let id = id as usize;
    let p = same(id, gen)?;
    p.opened[write as usize] = p.opened[write as usize].wrapping_add(1);
    let other = p.opened[!write as usize];
    wake(p);
    loop {
        let (r, w) = ends(id);
        // It may have come and gone.
        if nonblock || if write { r } else { w } || same(id, gen)?.opened[!write as usize] != other {
            return Ok(());
        }
        wait(id)?;
    }
}

/// `F_GETPIPE_SZ`, and `F_SETPIPE_SZ` with `to`: up to 64 KiB.
pub fn size(id: u8, gen: u16, to: Option<u64>) -> Result<i64, i64> {
    let p = same(id as usize, gen)?;
    if let Some(to) = to {
        if to > 1 << 31 {
            return Err(-EINVAL);
        }
        let to = to.max(1).next_multiple_of(FRAME as u64).next_power_of_two() as usize;
        if to > SIZE_MAX {
            return Err(-EPERM);
        }
        if p.len > 0 && to != p.size {
            return Err(-EBUSY);
        }
        p.size = to;
    }
    Ok(p.size as i64)
}

/// Has it a reading end open?
pub fn is_read(id: u8) -> bool {
    ends(id as usize).0
}

/// The room in the pipe, once there is some (it has a reading end).
pub fn room(id: u8, gen: u16, nonblock: bool) -> Result<usize, i64> {
    let id = id as usize;
    loop {
        let p = same(id, gen)?;
        if !ends(id).0 {
            return Err(-EPIPE);
        }
        if p.len < p.size {
            return Ok(p.size - p.len);
        }
        if nonblock {
            return Err(-EAGAIN);
        }
        wait(id)?;
    }
}

/// The first `n` bytes, looked at with `take`, went.
/// Bytes ever taken out of it.
pub fn gone(id: u8, gen: u16) -> u64 {
    same(id as usize, gen).map_or(0, |p| p.gone)
}

/// Lets go of the `n` bytes `take` gave when `gone` was `at`, but for those
/// another took since.
pub fn consume(id: u8, gen: u16, n: usize, at: u64) {
    if let Ok(p) = same(id as usize, gen) {
        let n = n.saturating_sub((p.gone - at) as usize);
        p.took(n.min(p.len));
        wake(p);
    }
}

pub fn read(lx: &mut Lx, root: u64, id: u8, gen: u16, nonblock: bool, buf: u64, len: u64) -> Result<i64, i64> {
    let n = take(lx, root, id, gen, nonblock, buf, len)?;
    consume(id, gen, n as usize, gone(id, gen));
    Ok(n)
}

/// Copies the pipe's first bytes to `buf`; they stay in it (`consume`).
pub fn take(lx: &mut Lx, root: u64, id: u8, gen: u16, nonblock: bool, buf: u64, len: u64) -> Result<i64, i64> {
    let id = id as usize;
    let len = len.min(IO_MAX) as usize;
    loop {
        let p = same(id, gen)?;
        if p.len > 0 && len > 0 {
            let n = len.min(p.len);
            let dest = user(lx, root, buf, n as u64, true).ok_or(-EFAULT)?;
            let mut done = 0;
            while done < n {
                let from = p.piece(p.start + done);
                let k = from.len().min(n - done);
                dest[done..done + k].copy_from_slice(&from[..k]);
                done += k;
            }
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
        let room = p.size - p.len;
        // Few bytes go in together, or not yet.
        if room > 0 && done < len && (len > FRAME || room >= len) {
            let n = room.min(len - done);
            let src = user(lx, root, buf + done as u64, n as u64, false).ok_or(-EFAULT)?;
            done += p.add(src);
            wake(p);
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
    let n = p.add(data);
    wake(p);
    n
}

/// `poll` events of a pipe end: POLLIN, POLLOUT, POLLERR, POLLHUP.
pub fn events(id: u8, gen: u16, write: bool) -> i16 {
    let Ok(p) = same(id as usize, gen) else { return 0x20 }; // POLLNVAL
    let (r, w) = ends(id as usize);
    if write {
        if !r { 0x8 } else if p.size - p.len >= FRAME.min(p.size) { 0x4 } else { 0 }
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
