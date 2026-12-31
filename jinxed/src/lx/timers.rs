//! Clocks that send a signal (`timer_create`). As jinxed's others, they ring
//! at its 4 ms ticks.

use core::ptr::addr_of_mut;

use jinxed::linux::abi::{nr, read_timespec, timespec, EAGAIN, EFAULT, EINVAL, EOPNOTSUPP};
use jinxed::linux::pending::{Info, SIGALRM};
use jinxed::linux::signal::NSIG;

use super::mem::{bytes, user};
use super::misc::{clock_ns, counts_sleep};
use super::{signal, Lx};
use crate::sched;

const MAX: usize = 256;
const SI_TIMER: i32 = -2;

#[derive(Clone, Copy)]
struct Timer {
    /// The program's id (0: free).
    leader: u32,
    clock: u64,
    /// `at` comes nearer while the machine sleeps.
    sleeps: bool,
    /// The signal (0: none, it is only read), and to which thread (0: any).
    sig: u32,
    thread: u32,
    value: i64,
    /// When it rings next, in `now_ns`'s ns (0: not armed), and then every
    /// `every` ns (0: once).
    at: u64,
    every: u64,
    /// Rings the last signal stands for, besides its own.
    over: u64,
}

const FREE: Timer = Timer { leader: 0, clock: 0, sleeps: false, sig: 0, thread: 0, value: 0, at: 0, every: 0, over: 0 };
static mut ALL: [Timer; MAX] = [FREE; MAX];

fn all() -> &'static mut [Timer; MAX] {
    // SAFETY: jinxed runs one task at a time, interrupts off in the kernel.
    unsafe { &mut *addr_of_mut!(ALL) }
}

fn state(leader: u32) -> Option<(u64, &'static mut Lx)> {
    super::all_mut().find(|(_, lx)| lx.leader == leader)
}

/// The program `leader` runs another one now: its timers are gone.
pub fn exec(leader: u32) {
    for t in all().iter_mut().filter(|t| t.leader == leader) {
        *t = FREE;
    }
}

/// The machine slept for `ms`: the timers that count that are nearer.
pub fn slept(ms: u64) {
    for t in all().iter_mut().filter(|t| t.sleeps && t.at != 0) {
        t.at = t.at.saturating_sub(ms * 1_000_000).max(1);
    }
}

/// The clock is at `now` (ms).
pub fn tick(now: u64) {
    let now = now * 1_000_000;
    for (id, t) in all().iter_mut().enumerate().filter(|(_, t)| t.at != 0 && t.at <= now) {
        let rings = if t.every == 0 { 1 } else { (now - t.at) / t.every + 1 };
        t.at = if t.every == 0 { 0 } else { t.at.saturating_add(rings * t.every) };
        t.over = (rings - 1).min(i32::MAX as u64);
        let Some((at, _)) = state(t.leader) else {
            *t = FREE;
            continue;
        };
        if t.sig == 0 {
            continue;
        }
        let info = Info { sig: t.sig, code: SI_TIMER, pid: id as u32, uid: t.over as u32, status: t.value, errno: 0 };
        match t.thread {
            0 => t.over = signal::ring(at, None, info) as u64,
            who => {
                if let Some(slot) = sched::slot_of(who).filter(|&s| sched::linux_of(s) == at) {
                    t.over = signal::ring(at, Some(slot), info) as u64;
                }
            }
        }
    }
}

/// `timer_create` and those that use one.
pub fn call(lx: &mut Lx, root: u64, n: u64, a: [u64; 6]) -> Result<i64, i64> {
    if n == nr::TIMER_CREATE {
        return create(lx, root, a);
    }
    let t = all().get_mut(a[0] as u32 as usize).filter(|t| t.leader == lx.leader).ok_or(-EINVAL)?;
    let now = sched::now_ns();
    let mut current = [0u8; 32];
    current[..16].copy_from_slice(&timespec(t.every));
    current[16..].copy_from_slice(&timespec(if t.at == 0 { 0 } else { t.at.saturating_sub(now).max(1) }));
    let mut tell = |to: u64| user(lx, root, to, 32, true).ok_or(-EFAULT).map(|b| b.copy_from_slice(&current));
    match n {
        nr::TIMER_GETTIME => tell(a[1])?,
        nr::TIMER_GETOVERRUN => return Ok(t.over.min(i32::MAX as u64) as i64),
        nr::TIMER_DELETE => *t = FREE,
        _ => {
            const ABSTIME: u64 = 1;
            if a[3] != 0 {
                tell(a[3])?;
            }
            let b: [u8; 32] = user(lx, root, a[2], 32, false).ok_or(-EFAULT)?.try_into().unwrap();
            let every = read_timespec(b[..16].try_into().unwrap()).ok_or(-EINVAL)?;
            let mut value = read_timespec(b[16..].try_into().unwrap()).ok_or(-EINVAL)?;
            t.at = 0;
            t.sleeps = counts_sleep(t.clock, a[1] & ABSTIME != 0);
            if value != 0 {
                if a[1] & ABSTIME != 0 {
                    value = value.saturating_sub(clock_ns(t.clock));
                }
                t.at = now.saturating_add(value);
            }
            (t.every, t.over) = (every, 0);
        }
    }
    Ok(0)
}

/// `timer_create(clock, sigevent, id)`.
fn create(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    const SIGNAL: i32 = 0;
    const NONE: i32 = 1;
    const THREAD_ID: i32 = 4;
    let clock = match a[0] {
        c @ (0 | 1 | 7..=9 | 11) => c,
        // CPU time is only counted.
        2 | 3 => return Err(-EOPNOTSUPP),
        _ => return Err(-EINVAL),
    };
    user(lx, root, a[2], 4, true).ok_or(-EFAULT)?;
    if all().iter().all(|t| t.leader != 0) {
        for t in all().iter_mut().filter(|t| state(t.leader).is_none()) {
            *t = FREE;
        }
    }
    let id = all().iter().position(|t| t.leader == 0).ok_or(-EAGAIN)?;
    let mut t = Timer { leader: lx.leader, clock, sig: SIGALRM, value: id as i64, ..FREE };
    if a[1] != 0 {
        let b: [u8; 64] = bytes(lx, root, a[1]).ok_or(-EFAULT)?;
        let w = |k: usize| i32::from_le_bytes(b[k..k + 4].try_into().unwrap());
        t.value = i64::from_le_bytes(b[..8].try_into().unwrap());
        t.sig = w(8) as u32;
        match w(12) {
            NONE => t.sig = 0,
            how @ (SIGNAL | THREAD_ID) if (1..=NSIG).contains(&t.sig) => {
                if how == THREAD_ID {
                    t.thread = w(16) as u32;
                    if !sched::slot_of(t.thread).is_some_and(|s| sched::linux_of(s) == sched::linux_of(sched::current_slot())) {
                        return Err(-EINVAL);
                    }
                }
            }
            _ => return Err(-EINVAL),
        }
    }
    all()[id] = t;
    user(lx, root, a[2], 4, true).ok_or(-EFAULT)?.copy_from_slice(&(id as i32).to_le_bytes());
    Ok(0)
}
