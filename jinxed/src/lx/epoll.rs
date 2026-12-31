//! `epoll`: a list of a program's files to wait on together. Readiness is
//! level-triggered, or edge-triggered (`EPOLLET`): an entry is given again
//! only when it gains a kind of readiness, or when something changed since
//! it was last given (`io::changes`; may be some other file: a spare event,
//! never a lost one). A socket that stays writable is not given forever.

use core::ptr::addr_of_mut;

use jinxed::linux::abi::{EBADF, EEXIST, EFAULT, EINVAL, ELOOP, EMFILE, ENOENT, ENOMEM, ENOSPC, EPERM};
use jinxed::linux::fds::Fd;
use jinxed::linux::PAGE;
use jinxed::tasks::Slots;

use super::io::{self, Seen};
use super::mem::user;
use super::pipe::Pass;
use super::Lx;
use crate::{process, sched};

pub const MAX: usize = 256;
/// Frames of a list, and as many entries as they hold.
const FRAMES: u64 = 2;
const ENTRIES: usize = (FRAMES * PAGE) as usize / size_of::<Entry>();
const CLOEXEC: u64 = 0o2000000;
const ADD: u64 = 1;
const DEL: u64 = 2;
const MOD: u64 = 3;
const ERR_HUP: u32 = 0x18;
const ONESHOT: u32 = 1 << 30;
const EDGE: u32 = 1 << 31;
/// Lists in lists: one list may hold others, which are then looked at
/// without their own lists (each look costs ENTRIES^DEPTH, interrupts off).
const DEPTH: u32 = 2;

#[derive(Clone, Copy)]
struct Entry {
    /// -1: free. The number it was added under, and what it names: the
    /// list may be shared (fork) with a program that closed its own copy,
    /// or where the number means something else.
    fd: i32,
    file: Fd,
    events: u32,
    data: u64,
    /// Edge-triggered: what was ready when last looked at, and
    /// `io::changes()` when it was last given.
    last: u32,
    stamp: u32,
}

#[derive(Clone, Copy)]
struct Ep {
    /// The frames its entries are in (0: free).
    list: u64,
    gen: u16,
    /// Tasks waiting on the list: an entry added or armed again while
    /// they wait must wake them (they watch only the files it had).
    waiters: Slots,
    /// What `events`, `watch` and `deadline` found in it, by depth, and in
    /// which `Pass`: a `poll` may ask of one list a thousand times.
    told: [Told; DEPTH as usize],
}

#[derive(Clone, Copy)]
struct Told {
    events: (u32, i16),
    watched: u32,
    deadline: (u32, Option<u64>),
}

const UNTOLD: [Told; DEPTH as usize] = [Told { events: (0, 0), watched: 0, deadline: (0, None) }; DEPTH as usize];

const FREE: Entry = Entry { fd: -1, file: Fd::Free, events: 0, data: 0, last: 0, stamp: 0 };
static mut EPS: [Ep; MAX] = [Ep { list: 0, gen: 0, waiters: Slots::EMPTY, told: UNTOLD }; MAX];

impl Ep {
    fn list(&mut self) -> &'static mut [Entry; ENTRIES] {
        // SAFETY: frames of its own, filled in `create`, while it is used.
        unsafe { &mut *(self.list as *mut [Entry; ENTRIES]) }
    }
}

fn eps() -> &'static mut [Ep; MAX] {
    unsafe { &mut *addr_of_mut!(EPS) }
}

fn get(id: u8, gen: u16) -> Option<&'static mut Ep> {
    eps().get_mut(id as usize).filter(|e| e.list != 0 && e.gen == gen)
}

pub fn gen_of(id: u8) -> Option<u16> {
    eps().get(id as usize).filter(|e| e.list != 0).map(|e| e.gen)
}

/// `epoll_create1`.
pub fn create(lx: &mut Lx, flags: u64) -> Result<i64, i64> {
    if flags & !CLOEXEC != 0 {
        return Err(-EINVAL);
    }
    let id = eps().iter().position(|e| e.list == 0).ok_or(-EMFILE)?;
    let e = &mut eps()[id];
    let gen = e.gen.wrapping_add(1);
    *e = Ep { list: process::frames().alloc_contiguous(FRAMES).ok_or(-ENOMEM)?, gen, waiters: Slots::EMPTY, told: UNTOLD };
    // SAFETY: its frames, just taken: nothing in it is read before.
    unsafe { (e.list as *mut Entry).cast::<[Entry; ENTRIES]>().write([FREE; ENTRIES]) };
    lx.fds.open(Fd::Epoll { id: id as u8, gen }, flags & CLOEXEC != 0).ok_or_else(|| {
        io::collect();
        -EMFILE
    })
}

fn of(lx: &mut Lx, epfd: i64) -> Result<(u8, u16), i64> {
    match lx.fds.get(epfd) {
        Some(Fd::Epoll { id, gen }) => Ok((*id, *gen)),
        Some(_) => Err(-EINVAL),
        None => Err(-EBADF),
    }
}

/// `epoll_ctl`.
pub fn ctl(lx: &mut Lx, root: u64, epfd: i64, op: u64, fd: i64, ev: u64) -> Result<i64, i64> {
    let (id, gen) = of(lx, epfd)?;
    let target = *lx.fds.get(fd).ok_or(-EBADF)?;
    if fd == epfd {
        return Err(-EINVAL);
    }
    if let Fd::Epoll { id: tid, gen: tg } = target {
        // Itself through another number (as Linux: EINVAL), or a list
        // that holds lists.
        if (tid, tg) == (id, gen) {
            return Err(-EINVAL);
        }
        if get(tid, tg).is_some_and(|t| t.list().iter().any(|x| matches!(x.file, Fd::Epoll { .. }))) {
            return Err(-ELOOP);
        }
    }
    if matches!(target, Fd::File { .. } | Fd::Dir { .. }) {
        return Err(-EPERM); // as Linux: plain files are always ready
    }
    let (events, data) = if op == DEL {
        (0, 0)
    } else {
        let b = user(lx, root, ev, 12, false).ok_or(-EFAULT)?;
        (u32::from_le_bytes(b[..4].try_into().unwrap()), u64::from_le_bytes(b[4..12].try_into().unwrap()))
    };
    let e = get(id, gen).ok_or(-EBADF)?;
    let list = e.list();
    let at = list.iter().position(|x| x.fd == fd as i32 && x.file.same(&target));
    match (op, at) {
        (ADD, Some(_)) => Err(-EEXIST),
        (ADD, None) => {
            let mut free = list.iter().position(|x| x.fd < 0);
            if free.is_none() {
                let _pass = Pass::begin();
                for x in list.iter_mut().filter(|x| file(lx, x).is_none()) {
                    *x = FREE;
                }
                free = list.iter().position(|x| x.fd < 0);
            }
            let free = free.ok_or(-ENOSPC)?;
            list[free] = Entry { fd: fd as i32, file: target, events, data, last: 0, stamp: 0 };
            wake(e);
            Ok(0)
        }
        (MOD, Some(i)) => {
            list[i] = Entry { fd: fd as i32, file: target, events, data, last: 0, stamp: 0 };
            wake(e);
            Ok(0)
        }
        (DEL, Some(i)) => {
            list[i] = FREE;
            Ok(0)
        }
        (MOD | DEL, None) => Err(-ENOENT),
        _ => Err(-EINVAL),
    }
}

/// Those waiting on list `e` look at it again (it has a new entry, or one
/// armed again, which may be ready already). Not `io::changed`: that
/// would give the other edge-triggered entries a spare event.
fn wake(e: &mut Ep) {
    for slot in e.waiters.iter() {
        sched::wake_slot(slot);
    }
}

/// The task in `slot` waits on no list anymore.
pub fn ended(slot: usize) {
    for e in eps().iter_mut() {
        e.waiters.remove(slot);
    }
}

/// What entry `x` watches, as `lx` has it now if it does. `None`: nobody
/// has it open any more. In a `Pass`: it may ask for the ends of pipes.
fn file(lx: &mut Lx, x: &Entry) -> Option<Fd> {
    let open = match (lx.fds.get(x.fd as i64), x.file) {
        (Some(f), _) if f.same(&x.file) => return Some(*f),
        (_, Fd::Pipe { id, gen, write, .. }) => super::pipe::held(id, gen, write),
        _ => io::alive(&x.file),
    };
    open.then_some(x.file)
}

/// `lx` closed its file `fd`, `f`: its lists forget it if nobody else has
/// it. Only for files jinxed keeps nothing of: `file` tells of the others.
pub fn forget(lx: &mut Lx, fd: i64, f: &Fd) {
    if f.collected() || matches!(f, Fd::File { .. } | Fd::Dir { .. }) {
        return;
    }
    let mut held = None;
    // Each list once (a program may hold many copies of one: dup), and
    // only live ones: at most MAX.
    let mut lists = [(0u8, 0u16); MAX];
    let mut n = 0;
    for (f, _) in lx.fds.all() {
        if let Fd::Epoll { id, gen } = f {
            if n < MAX && !lists[..n].contains(&(id, gen)) && get(id, gen).is_some() {
                lists[n] = (id, gen);
                n += 1;
            }
        }
    }
    for &(id, gen) in &lists[..n] {
        if let Some(e) = get(id, gen) {
            for x in e.list().iter_mut().filter(|x| x.fd == fd as i32 && x.file.same(f)) {
                if !*held.get_or_insert_with(|| io::held(f)) {
                    *x = FREE;
                }
            }
        }
    }
}

/// The entries of list `id` with what is ready of each (for an
/// edge-triggered one, only if it is news). `look` (`epoll_wait`) notes
/// what each edge-triggered entry has now.
fn ready(lx: &mut Lx, id: u8, gen: u16, depth: u32, look: bool, mut f: impl FnMut(usize, u32) -> bool) {
    let Some(e) = get(id, gen) else { return };
    let list = e.list();
    let _pass = Pass::begin();
    for i in 0..ENTRIES {
        let x = list[i];
        if x.fd < 0 || x.events & !(ONESHOT | EDGE) == 0 {
            continue;
        }
        let Some(file) = file(lx, &x) else {
            list[i] = FREE;
            continue;
        };
        let r = io::of(lx, &file, depth + 1) as u16 as u32 & (x.events | ERR_HUP);
        if x.events & EDGE != 0 {
            let news = r & !x.last != 0 || (r != 0 && x.stamp != io::changes());
            if look {
                list[i].last = r;
            }
            if !news {
                continue;
            }
        }
        if r != 0 && !f(i, r) {
            return;
        }
    }
}

/// `poll` events of a list: readable when one of its files is ready.
pub fn events(lx: &mut Lx, id: u8, gen: u16, depth: u32) -> i16 {
    if depth >= DEPTH {
        return 0;
    }
    let pass = Pass::number();
    if let Some((_, r)) = get(id, gen).map(|e| e.told[depth as usize].events).filter(|t| pass != 0 && t.0 == pass) {
        return r;
    }
    let mut any = false;
    ready(lx, id, gen, depth, false, |_, _| {
        any = true;
        false
    });
    let r = if any { io::POLLIN } else { 0 };
    if let Some(e) = get(id, gen) {
        e.told[depth as usize].events = (pass, r);
    }
    r
}

pub fn watch(lx: &mut Lx, id: u8, gen: u16, depth: u32) {
    if depth >= DEPTH {
        return;
    }
    let Some(e) = get(id, gen) else { return };
    let (pass, told) = (Pass::number(), &mut e.told[depth as usize].watched);
    if pass != 0 && core::mem::replace(told, pass) == pass {
        return;
    }
    e.waiters.add(sched::current_slot());
    let list = e.list();
    let _pass = Pass::begin();
    for x in list.iter().filter(|x| x.fd >= 0) {
        if let Some(f) = file(lx, x) {
            io::watch(lx, &f, depth + 1);
        }
    }
}

pub fn deadline(lx: &mut Lx, id: u8, gen: u16, depth: u32) -> Option<u64> {
    if depth >= DEPTH {
        return None;
    }
    let pass = Pass::number();
    let e = get(id, gen)?;
    if pass != 0 && e.told[depth as usize].deadline.0 == pass {
        return e.told[depth as usize].deadline.1;
    }
    let list = e.list();
    let _pass = Pass::begin();
    let mut at = None;
    for x in list.iter().filter(|x| x.fd >= 0) {
        if let Some(f) = file(lx, x) {
            at = io::earlier(at, io::deadline(lx, &f, depth + 1));
        }
    }
    get(id, gen)?.told[depth as usize].deadline = (pass, at);
    at
}

/// `epoll_wait`: `timeout` in ms (none: forever).
pub fn wait(lx: &mut Lx, root: u64, epfd: i64, out: u64, max: u64, timeout: Option<u64>) -> Result<i64, i64> {
    let (id, gen) = of(lx, epfd)?;
    // As Linux: any count up to INT_MAX / 12 (glib and Rust ask 1024);
    // at most a list's worth is ready at once here.
    if max == 0 || max > i32::MAX as u64 / 12 {
        return Err(-EINVAL);
    }
    let max = max.min(ENTRIES as u64);
    user(lx, root, out, max * 12, true).ok_or(-EFAULT)?;
    let until = timeout.map(|t| sched::after_ns(t.saturating_mul(1_000_000)));
    loop {
        let mut got = [(0usize, 0u32); ENTRIES];
        let mut n = 0;
        ready(lx, id, gen, 0, true, |i, r| {
            got[n] = (i, r);
            n += 1;
            (n as u64) < max
        });
        if n > 0 {
            let bytes = user(lx, root, out, n as u64 * 12, true).ok_or(-EFAULT)?;
            let list = get(id, gen).ok_or(-EBADF)?.list();
            for (b, &(i, r)) in bytes.chunks_exact_mut(12).zip(&got[..n]) {
                b[..4].copy_from_slice(&r.to_le_bytes());
                b[4..].copy_from_slice(&list[i].data.to_le_bytes());
                list[i].stamp = io::changes();
                if list[i].events & ONESHOT != 0 {
                    list[i].events = ONESHOT; // off until `EPOLL_CTL_MOD`
                }
            }
            return Ok(n as i64);
        }
        if until.is_some_and(|u| u <= sched::now_ms()) {
            return Ok(0);
        }
        watch(lx, id, gen, 0);
        let dl = deadline(lx, id, gen, 0);
        io::wait(io::earlier(until, dl))?;
    }
}

/// Frees the lists nothing holds.
pub fn sweep(seen: &Seen) {
    for (id, e) in eps().iter_mut().enumerate() {
        if e.list != 0 && !seen.ep(id) {
            process::frames().free_contiguous(core::mem::take(&mut e.list), FRAMES);
        }
    }
}
