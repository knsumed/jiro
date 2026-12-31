//! Counters (`eventfd`) and clocks that ring (`timerfd`): files a program
//! reads to wait for something, often through `epoll`.

use core::ptr::addr_of_mut;

use jinxed::linux::abi::{read_timespec, timespec, EAGAIN, EFAULT, EINVAL, EMFILE, ENOMEM};
use jinxed::linux::fds::Fd;
use jinxed::tasks::Slots;

use super::io::{Seen, POLLIN, POLLNVAL, POLLOUT};
use super::mem::user;
use super::misc::{clock_ns, counts_sleep};
use super::Lx;
use crate::sched;

pub const MAX: usize = 256;
const NONBLOCK: u64 = 0o4000;
const CLOEXEC: u64 = 0o2000000;
const SEMAPHORE: u64 = 1;
const ABSTIME: u64 = 1;

#[derive(Clone, Copy)]
struct Counter {
    used: bool,
    gen: u16,
    count: u64,
    semaphore: bool,
    waiters: Slots,
}

#[derive(Clone, Copy)]
struct Timer {
    used: bool,
    gen: u16,
    clock: u64,
    /// `at` comes nearer while the machine sleeps.
    sleeps: bool,
    /// When it rings next, in `now_ns`'s ns (0: not armed).
    at: u64,
    /// Then every `every` ns (0: once).
    every: u64,
    /// Rings not read yet, before `at`.
    rung: u64,
    /// Task slots waiting for it: another thread may set it meanwhile.
    waiters: Slots,
}

static mut COUNTERS: [Counter; MAX] = [Counter { used: false, gen: 0, count: 0, semaphore: false, waiters: Slots::EMPTY }; MAX];
static mut TIMERS: [Timer; MAX] = [Timer { used: false, gen: 0, clock: 0, sleeps: false, at: 0, every: 0, rung: 0, waiters: Slots::EMPTY }; MAX];

fn counters() -> &'static mut [Counter; MAX] {
    unsafe { &mut *addr_of_mut!(COUNTERS) }
}

fn timers() -> &'static mut [Timer; MAX] {
    unsafe { &mut *addr_of_mut!(TIMERS) }
}

fn counter(id: u8, gen: u16) -> Option<&'static mut Counter> {
    counters().get_mut(id as usize).filter(|c| c.used && c.gen == gen)
}

fn timer(id: u8, gen: u16) -> Option<&'static mut Timer> {
    timers().get_mut(id as usize).filter(|t| t.used && t.gen == gen)
}

pub fn event_gen(id: u8) -> Option<u16> {
    counters().get(id as usize).filter(|c| c.used).map(|c| c.gen)
}

pub fn timer_gen(id: u8) -> Option<u16> {
    timers().get(id as usize).filter(|t| t.used).map(|t| t.gen)
}

fn opened(lx: &mut Lx, fd: Fd, flags: u64) -> Result<i64, i64> {
    lx.fds.open(fd, flags & CLOEXEC != 0).ok_or_else(|| {
        super::io::collect();
        -EMFILE
    })
}

/// `eventfd2`.
pub fn eventfd(lx: &mut Lx, init: u64, flags: u64) -> Result<i64, i64> {
    if flags & !(NONBLOCK | CLOEXEC | SEMAPHORE) != 0 {
        return Err(-EINVAL);
    }
    let id = counters().iter().position(|c| !c.used).ok_or(-ENOMEM)?;
    let c = &mut counters()[id];
    let gen = c.gen.wrapping_add(1);
    *c = Counter { used: true, gen, count: init as u32 as u64, semaphore: flags & SEMAPHORE != 0, waiters: Slots::EMPTY };
    opened(lx, Fd::Event { id: id as u8, gen, nonblock: flags & NONBLOCK != 0 }, flags)
}

fn wake(w: &mut Slots) {
    super::io::changed();
    for slot in w.iter() {
        sched::wake_slot(slot);
    }
}

/// Err(EINTR): a signal came first.
fn wait_on(id: u8) -> Result<(), i64> {
    if super::signal::interrupted() {
        return Err(-jinxed::linux::abi::EINTR);
    }
    let me = sched::current_slot();
    counters()[id as usize].waiters.add(me);
    sched::block(None);
    counters()[id as usize].waiters.remove(me);
    Ok(())
}

const LIMIT: u64 = u64::MAX - 1;

pub fn read_event(lx: &mut Lx, root: u64, id: u8, gen: u16, nonblock: bool, buf: u64, len: u64) -> Result<i64, i64> {
    super::io::changed();
    if len < 8 {
        return Err(-EINVAL);
    }
    user(lx, root, buf, 8, true).ok_or(-EFAULT)?;
    loop {
        let c = counter(id, gen).ok_or(-EINVAL)?;
        if c.count > 0 {
            let v = if c.semaphore { 1 } else { c.count };
            c.count -= v;
            wake(&mut c.waiters);
            user(lx, root, buf, 8, true).ok_or(-EFAULT)?.copy_from_slice(&v.to_le_bytes());
            return Ok(8);
        }
        if nonblock {
            return Err(-EAGAIN);
        }
        wait_on(id)?;
    }
}

pub fn write_event(lx: &mut Lx, root: u64, id: u8, gen: u16, nonblock: bool, buf: u64, len: u64) -> Result<i64, i64> {
    if len < 8 {
        return Err(-EINVAL);
    }
    let v = u64::from_le_bytes(user(lx, root, buf, 8, false).ok_or(-EFAULT)?.try_into().unwrap());
    if v == u64::MAX {
        return Err(-EINVAL);
    }
    loop {
        let c = counter(id, gen).ok_or(-EINVAL)?;
        if c.count <= LIMIT - v {
            c.count += v;
            wake(&mut c.waiters);
            return Ok(8);
        }
        if nonblock {
            return Err(-EAGAIN);
        }
        wait_on(id)?;
    }
}

pub fn event_events(id: u8, gen: u16) -> i16 {
    match counter(id, gen) {
        None => POLLNVAL,
        Some(c) => (if c.count > 0 { POLLIN } else { 0 }) | (if c.count < LIMIT { POLLOUT } else { 0 }),
    }
}

pub fn watch_event(id: u8) {
    counters()[id as usize].waiters.add(sched::current_slot());
}

pub fn watch_timer(id: u8) {
    timers()[id as usize].waiters.add(sched::current_slot());
}

/// The task in `slot` waits for no counter or timer anymore.
pub fn ended(slot: usize) {
    for c in counters().iter_mut() {
        c.waiters.remove(slot);
    }
    for t in timers().iter_mut() {
        t.waiters.remove(slot);
    }
}

/// `timerfd_create`.
pub fn timerfd(lx: &mut Lx, clock: u64, flags: u64) -> Result<i64, i64> {
    if flags & !(NONBLOCK | CLOEXEC) != 0 {
        return Err(-EINVAL);
    }
    if !matches!(clock, 0 | 1 | 7..=9) {
        return Err(-EINVAL);
    }
    let id = timers().iter().position(|t| !t.used).ok_or(-ENOMEM)?;
    let t = &mut timers()[id];
    let gen = t.gen.wrapping_add(1);
    *t = Timer { used: true, gen, clock, sleeps: false, at: 0, every: 0, rung: 0, waiters: Slots::EMPTY };
    opened(lx, Fd::Timer { id: id as u8, gen, nonblock: flags & NONBLOCK != 0 }, flags)
}

/// Counts the rings up to now.
fn tick(t: &mut Timer) {
    let now = sched::now_ns();
    if t.at == 0 || now < t.at {
        return;
    }
    if t.every == 0 {
        t.rung += 1;
        t.at = 0;
    } else {
        let n = (now - t.at) / t.every + 1;
        t.rung = t.rung.saturating_add(n);
        t.at = t.at.saturating_add(n * t.every);
    }
}

/// What `timerfd_gettime` tells: the interval and the time left, in ns.
fn current(t: &mut Timer) -> [u8; 32] {
    tick(t);
    let mut out = [0u8; 32];
    out[..16].copy_from_slice(&timespec(t.every));
    let left = if t.at == 0 { 0 } else { t.at.saturating_sub(sched::now_ns()).max(1) };
    out[16..].copy_from_slice(&timespec(left));
    out
}

fn timer_of(lx: &mut Lx, fd: i64) -> Result<(u8, u16), i64> {
    match lx.fds.get(fd) {
        Some(Fd::Timer { id, gen, .. }) => Ok((*id, *gen)),
        Some(_) => Err(-EINVAL),
        None => Err(-jinxed::linux::abi::EBADF),
    }
}

/// `timerfd_settime`.
pub fn settime(lx: &mut Lx, root: u64, fd: i64, flags: u64, new: u64, old: u64) -> Result<i64, i64> {
    let (id, gen) = timer_of(lx, fd)?;
    if flags & !3 != 0 {
        return Err(-EINVAL);
    }
    let b: [u8; 32] = user(lx, root, new, 32, false).ok_or(-EFAULT)?.try_into().unwrap();
    let every = read_timespec(b[..16].try_into().unwrap()).ok_or(-EINVAL)?;
    let value = read_timespec(b[16..].try_into().unwrap()).ok_or(-EINVAL)?;
    let t = timer(id, gen).ok_or(-EINVAL)?;
    let before = current(t);
    if old != 0 {
        user(lx, root, old, 32, true).ok_or(-EFAULT)?.copy_from_slice(&before);
    }
    let t = timer(id, gen).ok_or(-EINVAL)?;
    let now = sched::now_ns();
    t.rung = 0;
    t.sleeps = counts_sleep(t.clock, flags & ABSTIME != 0);
    t.every = every;
    t.at = if value == 0 {
        0
    } else if flags & ABSTIME != 0 {
        now.saturating_add(value.saturating_sub(clock_ns(t.clock)))
    } else {
        now.saturating_add(value)
    }
    .max(if value == 0 { 0 } else { 1 });
    // Whoever waits for it counts the time again.
    wake(&mut t.waiters);
    Ok(0)
}

/// The machine slept for `ms`: the timers that count that are nearer.
pub fn slept(ms: u64) {
    for t in timers().iter_mut().filter(|t| t.used && t.sleeps && t.at != 0) {
        t.at = t.at.saturating_sub(ms * 1_000_000).max(1);
        wake(&mut t.waiters);
    }
}

/// `timerfd_gettime`.
pub fn gettime(lx: &mut Lx, root: u64, fd: i64, out: u64) -> Result<i64, i64> {
    let (id, gen) = timer_of(lx, fd)?;
    let v = current(timer(id, gen).ok_or(-EINVAL)?);
    user(lx, root, out, 32, true).ok_or(-EFAULT)?.copy_from_slice(&v);
    Ok(0)
}

pub fn read_timer(lx: &mut Lx, root: u64, id: u8, gen: u16, nonblock: bool, buf: u64, len: u64) -> Result<i64, i64> {
    super::io::changed();
    if len < 8 {
        return Err(-EINVAL);
    }
    user(lx, root, buf, 8, true).ok_or(-EFAULT)?;
    loop {
        let t = timer(id, gen).ok_or(-EINVAL)?;
        tick(t);
        if t.rung > 0 {
            let n = t.rung;
            t.rung = 0;
            user(lx, root, buf, 8, true).ok_or(-EFAULT)?.copy_from_slice(&n.to_le_bytes());
            return Ok(8);
        }
        if nonblock {
            return Err(-EAGAIN);
        }
        let until = if t.at == 0 { None } else { Some(t.at.div_ceil(1_000_000)) };
        watch_timer(id);
        let r = super::signal::block(until);
        timers()[id as usize].waiters.remove(sched::current_slot());
        r?;
    }
}

pub fn timer_events(id: u8, gen: u16) -> i16 {
    match timer(id, gen) {
        None => POLLNVAL,
        Some(t) => {
            tick(t);
            if t.rung > 0 { POLLIN } else { 0 }
        }
    }
}

/// When the timer rings next (jinxed's ms).
pub fn timer_deadline(id: u8, gen: u16) -> Option<u64> {
    timer(id, gen).and_then(|t| if t.at == 0 { None } else { Some(t.at.div_ceil(1_000_000)) })
}

/// Frees the counters and timers nothing holds.
pub fn sweep(seen: &Seen) {
    for (id, c) in counters().iter_mut().enumerate() {
        if c.used && !seen.event(id) {
            wake(&mut c.waiters);
            *c = Counter { used: false, gen: c.gen, count: 0, semaphore: false, waiters: Slots::EMPTY };
        }
    }
    for (id, t) in timers().iter_mut().enumerate() {
        if t.used && !seen.timer(id) {
            wake(&mut t.waiters);
            *t = Timer { used: false, gen: t.gen, clock: 0, sleeps: false, at: 0, every: 0, rung: 0, waiters: Slots::EMPTY };
        }
    }
}
