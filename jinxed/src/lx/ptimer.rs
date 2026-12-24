//! `timer_create` and its family: clocks that send a signal when they ring,
//! to a program or to one of its threads (C libraries make timers that
//! start threads out of these; vim ends a slow search with one).

use jinxed::linux::abi::{read_timespec, timespec, EAGAIN, EFAULT, EINVAL};
use jinxed::linux::pending::{Info, SIGALRM};
use jinxed::linux::signal::NSIG;

use super::mem::user;
use super::misc::{mono_ns, real_ns};
use super::{signal, Lx};
use crate::sched;

/// Timers a program has at once.
pub const MAX: usize = 16;
const ABSTIME: u64 = 1;
/// `sigev_notify`: how a program hears it (nothing: it asks).
const SIGEV_SIGNAL: u32 = 0;
const SIGEV_NONE: u32 = 1;
const SIGEV_THREAD_ID: u32 = 4;
const SI_TIMER: i32 = -2;

/// All zeros: not used.
#[derive(Clone, Copy)]
pub struct Timer {
    used: bool,
    /// Real time (else the boot clock).
    real: bool,
    /// 0: none.
    sig: u32,
    /// The thread that gets it (0: any).
    thread: u32,
    value: u64,
    /// When it rings next, in jinxed's ms (0: not armed), and then every
    /// `every` ms (0: once).
    at: u64,
    every: u64,
    /// Rings since its last signal, which was still waiting.
    over: u32,
}

pub fn create(lx: &mut Lx, root: u64, clock: u64, event: u64, out: u64) -> Result<i64, i64> {
    // The CPU time clocks (2, 3) run no slower here than the others.
    if clock > 11 || clock == 10 {
        return Err(-EINVAL);
    }
    let id = lx.timers.iter().position(|t| !t.used).ok_or(-EAGAIN)?;
    let (mut value, mut sig, mut how, mut thread) = (id as u64, SIGALRM, SIGEV_SIGNAL, 0);
    if event != 0 {
        let b = user(lx, root, event, 20, false).ok_or(-EFAULT)?;
        let w = |k: usize| u32::from_le_bytes(b[k..k + 4].try_into().unwrap());
        (value, sig, how, thread) = (w(0) as u64 | (w(4) as u64) << 32, w(8), w(12), w(16));
    }
    match how {
        SIGEV_NONE => sig = 0,
        SIGEV_SIGNAL => thread = 0,
        SIGEV_THREAD_ID if sched::slot_of(thread).is_some_and(|s| sched::linux_of(s) == lx as *const Lx as u64) => {}
        _ => return Err(-EINVAL),
    }
    if how != SIGEV_NONE && !(1..=NSIG as u32).contains(&sig) {
        return Err(-EINVAL);
    }
    user(lx, root, out, 4, true).ok_or(-EFAULT)?.copy_from_slice(&(id as u32).to_le_bytes());
    lx.timers[id] = Timer { used: true, real: matches!(clock, 0 | 5 | 8 | 11), sig, thread, value, at: 0, every: 0, over: 0 };
    Ok(0)
}

/// A program that is forked has none of its parent's.
pub fn none(lx: &mut Lx) {
    lx.timers.iter_mut().for_each(|t| t.used = false);
}

fn timer(lx: &mut Lx, id: u64) -> Result<&mut Timer, i64> {
    lx.timers.get_mut(id as u32 as usize).filter(|t| t.used).ok_or(-EINVAL)
}

/// The interval, and the time left.
fn left(t: &Timer) -> [u8; 32] {
    let mut b = [0; 32];
    b[..16].copy_from_slice(&timespec(t.every * 1_000_000));
    let ms = if t.at == 0 { 0 } else { t.at.saturating_sub(sched::now_ms()).max(1) };
    b[16..].copy_from_slice(&timespec(ms * 1_000_000));
    b
}

pub fn settime(lx: &mut Lx, root: u64, id: u64, flags: u64, new: u64, old: u64) -> Result<i64, i64> {
    let b: [u8; 32] = user(lx, root, new, 32, false).ok_or(-EFAULT)?.try_into().unwrap();
    let every = read_timespec(b[..16].try_into().unwrap()).ok_or(-EINVAL)?;
    let value = read_timespec(b[16..].try_into().unwrap()).ok_or(-EINVAL)?;
    let before = left(timer(lx, id)?);
    if old != 0 {
        user(lx, root, old, 32, true).ok_or(-EFAULT)?.copy_from_slice(&before);
    }
    let t = timer(lx, id)?;
    let clock = if flags & ABSTIME == 0 { 0 } else if t.real { real_ns() } else { mono_ns() };
    (t.every, t.over) = (every.div_ceil(1_000_000), 0);
    t.at = if value == 0 { 0 } else { sched::now_ms() + value.saturating_sub(clock).div_ceil(1_000_000).max(1) };
    Ok(0)
}

pub fn gettime(lx: &mut Lx, root: u64, id: u64, out: u64) -> Result<i64, i64> {
    let b = left(timer(lx, id)?);
    user(lx, root, out, 32, true).ok_or(-EFAULT)?.copy_from_slice(&b);
    Ok(0)
}

pub fn overrun(lx: &mut Lx, id: u64) -> Result<i64, i64> {
    Ok(timer(lx, id)?.over as i64)
}

pub fn delete(lx: &mut Lx, id: u64) -> Result<i64, i64> {
    timer(lx, id)?.used = false;
    Ok(0)
}

/// The clock is at `now` (ms): the timers of the program at `at` that ring
/// send their signals.
pub fn tick(at: u64, lx: &mut Lx, now: u64) {
    for i in 0..MAX {
        let t = &mut lx.timers[i];
        if !t.used || t.at == 0 || t.at > now {
            continue;
        }
        t.at = if t.every == 0 { 0 } else { now + t.every };
        let t = *t;
        let slot = if t.thread == 0 { None } else { sched::slot_of(t.thread).filter(|&s| sched::linux_of(s) == at) };
        if t.sig == 0 || t.thread != 0 && slot.is_none() {
            continue;
        }
        // `si_timerid`, `si_overrun` and `si_value` are where the others
        // keep who sent it.
        let info = Info { sig: t.sig, code: SI_TIMER, pid: i as u32, uid: 0, status: t.value as i32, high: (t.value >> 32) as u32 };
        let over = signal::again(lx, slot, &info);
        lx.timers[i].over = over.unwrap_or(0);
        if over.is_none() {
            signal::send(at, slot, info, false);
        }
    }
}
