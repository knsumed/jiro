//! POSIX message queues (`mq_open` and theirs): files with a name of their
//! own that hold letters, the most urgent first. A queue lasts until its name
//! is deleted and nobody has it open; programs kept apart have their own.

use core::ptr::addr_of_mut;

use jinxed::linux::abi::*;
use jinxed::linux::fds::Fd;
use jinxed::linux::ipc::{room, Letters, Want, MAX, MQ_LETTERS, MQ_SIZE};
use jinxed::linux::pending::Info;
use jinxed::linux::view::View;
use jinxed::linux::PAGE;
use jinxed::tasks::Slots;

use super::io::{self, Seen, POLLIN, POLLNVAL, POLLOUT};
use super::mem::{bytes, cstr, user};
use super::{misc, shm, signal, Lx};
use crate::{process, sched};

/// Queues a program kept apart may have.
const OF_VIEW: usize = 8;
const NAME_MAX: usize = 255;
const PRIO_MAX: u64 = 32768;
const SI_MESGQ: i32 = -3;
const NONBLOCK: u64 = 0o4000;
const CLOEXEC: u64 = 0o2000000;

#[derive(Clone, Copy)]
struct Queue {
    /// Its frames (0: free): its name, then its letters.
    at: u64,
    pages: u64,
    gen: u16,
    /// 0: its name is deleted.
    name: u8,
    scope: usize,
    mode: u32,
    letters: Letters,
    most: u64,
    size: u64,
    /// Who is told when a letter comes to the empty queue (0: nobody), the
    /// signal (0: none), and the value that comes with it.
    tell: (u32, u32, i64),
    /// Those that wait for a letter, and for room (or for any change).
    readers: Slots,
    waiters: Slots,
}

const FREE: Queue = Queue {
    at: 0, pages: 0, gen: 0, name: 0, scope: 0, mode: 0, letters: Letters::EMPTY, most: 0, size: 0, tell: (0, 0, 0), readers: Slots::EMPTY, waiters: Slots::EMPTY,
};

static mut ALL: [Queue; MAX] = [FREE; MAX];

fn all() -> &'static mut [Queue; MAX] {
    // SAFETY: jinxed runs one task at a time, interrupts off in the kernel.
    unsafe { &mut *addr_of_mut!(ALL) }
}

/// The queue's name, and the room for its letters.
fn parts(q: &Queue) -> (&'static mut [u8], &'static mut [u8]) {
    // SAFETY: the frames `open` took for this queue.
    unsafe { core::slice::from_raw_parts_mut(process::frame_ptr(q.at), (q.pages * PAGE) as usize) }.split_at_mut(NAME_MAX + 1)
}

fn get(id: u8, gen: u16) -> Result<&'static mut Queue, i64> {
    all().get_mut(id as usize).filter(|q| q.at != 0 && q.gen == gen).ok_or(-EBADF)
}

pub fn gen_of(id: u8) -> Option<u16> {
    all().get(id as usize).filter(|q| q.at != 0).map(|q| q.gen)
}

fn wake(q: &Queue) {
    io::changed();
    for slot in q.readers.iter().chain(q.waiters.iter()) {
        sched::wake_slot(slot);
    }
}

fn name<'a>(lx: &mut Lx, root: u64, at: u64, buf: &'a mut [u8; NAME_MAX + 1]) -> Result<&'a [u8], i64> {
    let name = cstr(lx, root, at, buf)?;
    match name {
        b"" => Err(-ENOENT),
        b"." | b".." => Err(-EACCES),
        n if n.contains(&b'/') => Err(-EACCES),
        n => Ok(n),
    }
}

fn find(view: Option<&View>, name: &[u8]) -> Option<usize> {
    all().iter().position(|q| q.at != 0 && q.name as usize == name.len() && q.scope == shm::scope(view) && &parts(q).0[..name.len()] == name)
}

/// `mq_open(name, flags, mode, attr)`.
pub fn open(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    const CREAT: u64 = 0o100;
    const EXCL: u64 = 0o200;
    let (flags, access) = (a[1], a[1] & 3);
    let mut buf = [0; NAME_MAX + 1];
    let name = name(lx, root, a[0], &mut buf)?;
    if access == 3 {
        return Err(-EINVAL);
    }
    // Before a queue is made for nobody.
    let fd = lx.fds.open(Fd::Null, flags & CLOEXEC != 0).ok_or(-EMFILE)?;
    let opened = (|| {
        if let Some(i) = find(lx.view, name) {
            if flags & (CREAT | EXCL) == CREAT | EXCL {
                return Err(-EEXIST);
            }
            // 4: read, 2: write.
            let how = [4, 2, 6][access as usize];
            return if how & !(all()[i].mode >> 6) != 0 { Err(-EACCES) } else { Ok(i) };
        }
        if flags & CREAT == 0 {
            return Err(-ENOENT);
        }
        let (mut most, mut size) = (MQ_LETTERS, MQ_SIZE);
        if a[3] != 0 {
            let b: [u8; 64] = bytes(lx, root, a[3]).ok_or(-EFAULT)?;
            let w = |k: usize| u64::from_le_bytes(b[k..k + 8].try_into().unwrap());
            (most, size) = (w(8), w(16));
            if most == 0 || most > MQ_LETTERS || size == 0 || size > MQ_SIZE {
                return Err(-EINVAL);
            }
        }
        io::collect();
        let scope = shm::scope(lx.view);
        if scope != 0 && all().iter().filter(|q| q.at != 0 && q.scope == scope).count() >= OF_VIEW {
            return Err(-ENOSPC);
        }
        let i = all().iter().position(|q| q.at == 0).ok_or(-ENOSPC)?;
        let pages = (NAME_MAX as u64 + 1 + most * room(size as usize) as u64).div_ceil(PAGE);
        let at = process::frames().alloc_big(pages).ok_or(-ENOMEM)?;
        let q = &mut all()[i];
        *q = Queue { at, pages, gen: q.gen.wrapping_add(1), name: name.len() as u8, scope, mode: a[2] as u32 & 0o777 & !(super::jobs::of(lx).umask as u32), most, size, ..FREE };
        parts(q).0[..name.len()].copy_from_slice(name);
        Ok(i)
    })();
    match opened {
        Ok(i) => {
            let file = Fd::Queue { id: i as u8, gen: all()[i].gen, read: access != 1, write: access != 0, nonblock: flags & NONBLOCK != 0 };
            if let Some(f) = lx.fds.get(fd) {
                *f = file;
            }
            Ok(fd)
        }
        Err(e) => {
            lx.fds.close(fd);
            Err(e)
        }
    }
}

/// `mq_unlink`.
pub fn unlink(lx: &mut Lx, root: u64, at: u64) -> Result<i64, i64> {
    let mut buf = [0; NAME_MAX + 1];
    let name = name(lx, root, at, &mut buf)?;
    all()[find(lx.view, name).ok_or(-ENOENT)?].name = 0;
    io::collect();
    Ok(0)
}

/// The queue `fd` is, and its marks: may it read, write, must it not wait.
fn of(lx: &mut Lx, fd: u64) -> Result<(u8, u16, bool, bool, bool), i64> {
    match lx.fds.get(fd as i32 as i64) {
        Some(&mut Fd::Queue { id, gen, read, write, nonblock }) => Ok((id, gen, read, write, nonblock)),
        _ => Err(-EBADF),
    }
}

/// When to give up, of the time at `at` (0: never), as jinxed counts.
fn until(lx: &mut Lx, root: u64, at: u64) -> Result<Option<u64>, i64> {
    if at == 0 {
        return Ok(None);
    }
    let b: [u8; 16] = user(lx, root, at, 16, false).ok_or(-EFAULT)?.try_into().unwrap();
    let ns = read_timespec(&b).ok_or(-EINVAL)?.saturating_sub(misc::real_ns());
    Ok(Some(sched::now_ms().saturating_add(ns.div_ceil(1_000_000))))
}

fn wait(id: u8, gen: u16, reader: bool, until: Option<u64>) -> Result<(), i64> {
    if until.is_some_and(|u| u <= sched::now_ms()) {
        return Err(-ETIMEDOUT);
    }
    let me = sched::current_slot();
    let on = |q: &'static mut Queue| if reader { &mut q.readers } else { &mut q.waiters };
    on(get(id, gen)?).add(me);
    let r = signal::block(until);
    if let Ok(q) = get(id, gen) {
        on(q).remove(me);
    }
    r
}

/// `mq_timedsend(fd, data, len, priority, until)`.
pub fn send(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    if a[3] as u32 as u64 >= PRIO_MAX {
        return Err(-EINVAL);
    }
    let until = until(lx, root, a[4])?;
    let (id, gen, _, write, nonblock) = of(lx, a[0])?;
    if !write {
        return Err(-EBADF);
    }
    if a[2] > get(id, gen)?.size {
        return Err(-EMSGSIZE);
    }
    loop {
        let data = user(lx, root, a[1], a[2], false).ok_or(-EFAULT)?;
        let q = get(id, gen)?;
        if q.letters.count < q.most && q.letters.add(parts(q).1, a[3] as u32 as i64, data) {
            if q.letters.count == 1 && q.readers.is_empty() {
                let (who, sig, value) = core::mem::take(&mut q.tell);
                if let Some(slot) = sched::slot_of(who).filter(|_| who != 0 && sig != 0) {
                    let info = Info { sig, code: SI_MESGQ, pid: lx.leader, uid: UID, status: value, errno: 0 };
                    signal::send(sched::linux_of(slot), None, info, false);
                }
            }
            wake(q);
            return Ok(0);
        }
        if nonblock {
            return Err(-EAGAIN);
        }
        wait(id, gen, false, until)?;
    }
}

/// `mq_timedreceive(fd, buffer, len, priority, until)`.
pub fn receive(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    let until = until(lx, root, a[4])?;
    let (id, gen, read, _, nonblock) = of(lx, a[0])?;
    if !read {
        return Err(-EBADF);
    }
    if a[2] < get(id, gen)?.size {
        return Err(-EMSGSIZE);
    }
    loop {
        let q = get(id, gen)?;
        let buf = parts(q).1;
        if let Some((at, prio, data)) = q.letters.find(buf, Want::Highest) {
            if a[3] != 0 {
                user(lx, root, a[3], 4, true).ok_or(-EFAULT)?.copy_from_slice(&(prio as u32).to_le_bytes());
            }
            let n = data.len();
            user(lx, root, a[1], n as u64, true).ok_or(-EFAULT)?.copy_from_slice(data);
            q.letters.remove(buf, at);
            wake(q);
            return Ok(n as i64);
        }
        if nonblock {
            return Err(-EAGAIN);
        }
        wait(id, gen, true, until)?;
    }
}

/// `mq_notify(fd, sigevent)`. (Not SIGEV_THREAD, for which C libraries want
/// a netlink socket.)
pub fn notify(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    let mut tell = (0, 0, 0);
    if a[1] != 0 {
        let b = user(lx, root, a[1], 64, false).ok_or(-EFAULT)?;
        let w = |k: usize| u32::from_le_bytes(b[k..k + 4].try_into().unwrap());
        let value = i64::from_le_bytes(b[..8].try_into().unwrap());
        tell = match (w(12), w(8)) {
            (0, sig) if (1..=64).contains(&sig) => (lx.leader, sig, value),
            (1, _) => (lx.leader, 0, 0),
            _ => return Err(-EINVAL),
        };
    }
    let (id, gen, ..) = of(lx, a[0])?;
    let q = get(id, gen)?;
    // One that ended is told no more.
    let taken = q.tell.0 != 0 && sched::slot_of(q.tell.0).is_some();
    match a[1] {
        0 if q.tell.0 == lx.leader => q.tell = (0, 0, 0),
        0 => {}
        _ if taken => return Err(-EBUSY),
        _ => q.tell = tell,
    }
    Ok(0)
}

/// `mq_getsetattr(fd, new, old)`.
pub fn attr(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    let (id, gen, _, _, was) = of(lx, a[0])?;
    let q = get(id, gen)?;
    if a[1] != 0 {
        let flags = u64::from_le_bytes(user(lx, root, a[1], 64, false).ok_or(-EFAULT)?[..8].try_into().unwrap());
        if flags & !NONBLOCK != 0 {
            return Err(-EINVAL);
        }
        if let Some(Fd::Queue { nonblock, .. }) = lx.fds.get(a[0] as i32 as i64) {
            *nonblock = flags != 0;
        }
    }
    if a[2] != 0 {
        let mut b = [0u8; 64];
        for (b, v) in b.chunks_exact_mut(8).zip([if was { NONBLOCK } else { 0 }, q.most, q.size, q.letters.count]) {
            b.copy_from_slice(&v.to_le_bytes());
        }
        user(lx, root, a[2], 64, true).ok_or(-EFAULT)?.copy_from_slice(&b);
    }
    Ok(0)
}

pub fn events(id: u8, gen: u16) -> i16 {
    match get(id, gen) {
        Err(_) => POLLNVAL,
        Ok(q) => (if q.letters.count > 0 { POLLIN } else { 0 }) | (if q.letters.count < q.most { POLLOUT } else { 0 }),
    }
}

pub fn watch(id: u8) {
    all()[id as usize].waiters.add(sched::current_slot());
}

/// The task in `slot` waits for no queue any more.
pub fn ended(slot: usize) {
    for q in all().iter_mut() {
        q.readers.remove(slot);
        q.waiters.remove(slot);
    }
}

/// Frees those without a name nobody has open.
pub fn sweep(seen: &Seen) {
    for (id, q) in all().iter_mut().enumerate() {
        if q.at != 0 && q.name == 0 && !seen.queue(id) {
            process::frames().free_contiguous(q.at, q.pages);
            *q = Queue { gen: q.gen, ..FREE };
        }
    }
}

/// The last program with this view ended: so do its names.
pub fn forget(view: &View) {
    for q in all().iter_mut().filter(|q| q.scope == shm::scope(Some(view))) {
        q.name = 0;
    }
}
