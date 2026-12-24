//! The rest of a Linux program's calls: time, identity, limits, signals.

use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use jinxed::clock;
use jinxed::linux::abi::{self, nr, EFAULT, EINVAL, EPERM, ESRCH};

use super::mem::user;
use super::{Lx, IO_MAX};
use crate::process::Space;
use crate::{process, rng, rtc, sched};

static BOOT_UNIX: AtomicU64 = AtomicU64::new(0);

/// The time arcane started, in seconds since 1970 (from the clock).
pub fn boot_unix() -> u64 {
    let mut t = BOOT_UNIX.load(Relaxed);
    if t == 0 {
        let now = rtc::utc().unix().max(0) as u64;
        t = now.saturating_sub(sched::now_ms() / 1000).max(1);
        BOOT_UNIX.store(t, Relaxed);
    }
    t
}

/// The clock was set: the time arcane started is worked out again.
pub fn clock_moved() {
    BOOT_UNIX.store(0, Relaxed);
    AHEAD.store(0, Relaxed);
}

pub fn mono_ns() -> u64 {
    sched::now_ms() * 1_000_000
}

/// How far the clock of the ticks is behind the CMOS clock, in ms: ticks
/// are lost while jinxed works for more than 10 ms with interrupts off.
static AHEAD: AtomicU64 = AtomicU64::new(0);
/// When (jinxed's ms) the two were last compared.
static COMPARED: AtomicU64 = AtomicU64::new(0);
const COMPARE_MS: u64 = 60_000;

/// The time, in ns since 1970. Never goes back.
/// shortcut: only the real time catches up, `mono_ns` and sleeps still lose
/// those ticks; to fix them, count time with a calibrated TSC.
pub fn real_ns() -> u64 {
    let now = sched::now_ms();
    let ticks = boot_unix() * 1000 + now;
    if now >= COMPARED.load(Relaxed) + COMPARE_MS {
        COMPARED.store(now, Relaxed);
        let cmos = rtc::utc().unix().max(0) as u64 * 1000;
        AHEAD.store(clock::ahead(AHEAD.load(Relaxed), ticks, cmos), Relaxed);
    }
    (ticks + AHEAD.load(Relaxed)) * 1_000_000
}

fn put(lx: &mut Lx, root: u64, at: u64, bytes: &[u8]) -> i64 {
    match user(lx, root, at, bytes.len() as u64, true) {
        Some(d) => {
            d.copy_from_slice(bytes);
            0
        }
        None => -EFAULT,
    }
}

fn read16(lx: &mut Lx, root: u64, at: u64) -> Option<[u8; 16]> {
    user(lx, root, at, 16, false).map(|b| b.try_into().unwrap())
}

/// Sleeps `ns`; a signal ends it early (EINTR, and what was left goes to
/// `rem`, if not 0).
fn sleep_ns(lx: &mut Lx, root: u64, ns: u64, rem: u64) -> i64 {
    if ns == 0 {
        sched::yield_now();
        return 0;
    }
    let until = sched::now_ms().saturating_add(ns.div_ceil(1_000_000));
    while sched::now_ms() < until {
        if super::signal::block(Some(until)).is_err() {
            if rem != 0 && put(lx, root, rem, &abi::timespec((until - sched::now_ms()) * 1_000_000)) != 0 {
                return -EFAULT;
            }
            return -abi::EINTR;
        }
    }
    0
}

pub fn call(s: &mut Space, lx: &mut Lx, n: u64, a: [u64; 6]) -> Option<i64> {
    let root = s.root;
    let me = sched::current_id() as i64;
    Some(match n {
        nr::UNAME => put(lx, root, a[0], &abi::uname()),
        nr::GETPGRP => lx.pgid as i64,
        nr::GETPGID | nr::GETSID => super::result(super::proc::group_of(lx, a[0], n == nr::GETSID)),
        nr::SETSID => super::result(super::proc::setsid(lx)),
        nr::SETPGID => super::result(super::proc::setpgid(lx, a[0], a[1])),
        nr::GETUID | nr::GETGID | nr::GETEUID | nr::GETEGID => abi::UID as i64,
        nr::SET_ROBUST_LIST => 0,
        nr::RSEQ => -abi::ENOSYS,
        nr::ARCH_PRCTL => match a[0] {
            // ARCH_SET_FS: only user addresses (a bad one would fault in jinxed).
            0x1002 if a[1] < 0x8000_0000_0000 => {
                sched::set_fs_base(a[1]);
                0
            }
            0x1002 => -EPERM,
            0x1003 => put(lx, root, a[1], &sched::fs_base().to_le_bytes()),
            // ARCH_SET_GS, ARCH_GET_GS: the same for GS.
            0x1001 if a[1] < 0x8000_0000_0000 => {
                sched::set_gs_base(a[1]);
                0
            }
            0x1001 => -EPERM,
            0x1004 => put(lx, root, a[1], &sched::gs_base().to_le_bytes()),
            _ => -EINVAL,
        },
        nr::GETRLIMIT => rlimit(lx, root, a[0], a[1]),
        nr::PRLIMIT64 => {
            if a[0] != 0 && a[0] as i64 != me {
                -ESRCH
            } else if a[3] != 0 {
                rlimit(lx, root, a[1], a[3])
            } else {
                0
            }
        }
        nr::SYSINFO => {
            let f = process::frames();
            let (high_free, high) = f.high_counts();
            let info = abi::sysinfo(sched::now_ms() / 1000, (f.total_count() + high) * 4096, (f.free_count() + high_free) * 4096, 1);
            put(lx, root, a[0], &info)
        }
        nr::CLOCK_GETTIME => match a[0] {
            0 | 5 | 8 | 11 => put(lx, root, a[1], &abi::timespec(real_ns())),
            1..=4 | 6 | 7 | 9 => put(lx, root, a[1], &abi::timespec(mono_ns())),
            _ => -EINVAL,
        },
        nr::CLOCK_GETRES => {
            if a[1] == 0 {
                0
            } else {
                put(lx, root, a[1], &abi::timespec(10_000_000))
            }
        }
        nr::GETTIMEOFDAY => {
            if a[0] == 0 {
                0
            } else {
                let ns = real_ns();
                let mut tv = [0u8; 16];
                tv[..8].copy_from_slice(&(ns / 1_000_000_000).to_le_bytes());
                tv[8..].copy_from_slice(&(ns % 1_000_000_000 / 1000).to_le_bytes());
                put(lx, root, a[0], &tv)
            }
        }
        nr::TIME => {
            let t = real_ns() / 1_000_000_000;
            if a[0] != 0 && put(lx, root, a[0], &t.to_le_bytes()) != 0 {
                return Some(-EFAULT);
            }
            t as i64
        }
        nr::NANOSLEEP => match read16(lx, root, a[0]).map(|t| abi::read_timespec(&t)) {
            None => -EFAULT,
            Some(None) => -EINVAL,
            Some(Some(ns)) => sleep_ns(lx, root, ns, a[1]),
        },
        nr::CLOCK_NANOSLEEP => match read16(lx, root, a[2]).map(|t| abi::read_timespec(&t)) {
            None => -EFAULT,
            Some(None) => -EINVAL,
            Some(Some(ns)) => {
                let ns = if a[1] & 1 != 0 {
                    let now = if matches!(a[0], 0 | 5 | 8 | 11) { real_ns() } else { mono_ns() };
                    ns.saturating_sub(now)
                } else {
                    ns
                };
                // An absolute time leaves nothing to tell.
                sleep_ns(lx, root, ns, if a[1] & 1 != 0 { 0 } else { a[3] })
            }
        },
        nr::GETRANDOM => match user(lx, root, a[0], a[1].min(IO_MAX), true) {
            Some(d) => {
                rng::bytes(d);
                d.len() as i64
            }
            None => -EFAULT,
        },
        nr::SCHED_YIELD => {
            sched::yield_now();
            0
        }
        nr::SCHED_GETAFFINITY => {
            if a[1] < 8 {
                -EINVAL
            } else {
                match put(lx, root, a[2], &1u64.to_le_bytes()) {
                    0 => 8,
                    e => e,
                }
            }
        }
        nr::PRCTL => match a[0] {
            1 | 4 | 8 | 38 => 0,                 // PDEATHSIG, SET_DUMPABLE, SET_KEEPCAPS, NO_NEW_PRIVS
            3 => 1,                              // GET_DUMPABLE
            15 => 0,                             // SET_NAME
            16 => put(lx, root, a[1], b"arcane\0"), // GET_NAME
            _ => -EINVAL,                        // SET_VMA, SET_SECCOMP...
        },
        // No sandbox here: a program that wants one goes on without.
        nr::SECCOMP => -EINVAL,
        // One processor: every barrier is already there.
        nr::MEMBARRIER => match a[0] {
            0 => 1 | 8 | 16, // QUERY: GLOBAL, PRIVATE_EXPEDITED, REGISTER_PRIVATE_EXPEDITED
            1 | 8 | 16 => 0,
            _ => -EINVAL,
        },
        nr::GETPRIORITY => 20,
        // No I/O priorities: the default (best effort, level 4), as Linux.
        nr::IOPRIO_GET => 0x4004,
        nr::IOPRIO_SET => 0,
        nr::SETPRIORITY | nr::SCHED_SETPARAM | nr::SCHED_SETSCHEDULER | nr::SCHED_SETAFFINITY => 0,
        nr::SCHED_GETSCHEDULER => 0,
        nr::SCHED_GETPARAM => put(lx, root, a[1], &[0u8; 4]),
        nr::SCHED_GET_PRIORITY_MAX | nr::SCHED_GET_PRIORITY_MIN => 0,
        nr::GETRESUID | nr::GETRESGID => {
            let id = abi::UID.to_le_bytes();
            for at in [a[0], a[1], a[2]] {
                if put(lx, root, at, &id) != 0 {
                    return Some(-EFAULT);
                }
            }
            0
        }
        nr::SETUID | nr::SETGID | nr::SETRESUID | nr::SETRESGID => {
            if [a[0], a[1], a[2]].iter().all(|&v| v as u32 == abi::UID || v as i32 == -1) { 0 } else { -EPERM }
        }
        // The one it had.
        nr::SETFSUID | nr::SETFSGID => abi::UID as i64,
        nr::GETGROUPS => 0,
        nr::CAPGET => {
            if a[1] != 0 { put(lx, root, a[1], &[0u8; 24]) } else { 0 }
        }
        nr::GETRUSAGE => {
            let mut r = [0u8; 144];
            let t = sched::now_ms();
            r[0..8].copy_from_slice(&(t / 1000).to_le_bytes());
            r[8..16].copy_from_slice(&((t % 1000) * 1000).to_le_bytes());
            put(lx, root, a[1], &r)
        }
        // The program's time and its children's: jinxed counts none of it
        // apart; the answer is the clock in ticks of 1/100 s.
        nr::TIMES => {
            if a[0] != 0 && put(lx, root, a[0], &[0u8; 32]) != 0 {
                return Some(-EFAULT);
            }
            (sched::now_ms() / 10) as i64
        }
        // No extended attributes on jfs (Wine asks for DOS ones).
        nr::XATTR_FIRST..=nr::XATTR_LAST => -abi::EOPNOTSUPP,
        nr::MLOCK | nr::MUNLOCK => 0,
        nr::MSYNC | nr::SYNC => super::files::sync().unwrap_or_else(|e| e),
        _ => return None,
    })
}

fn rlimit(lx: &mut Lx, root: u64, res: u64, at: u64) -> i64 {
    let (cur, max) = match res {
        3 => (jinxed::linux::STACK_SIZE, jinxed::linux::STACK_SIZE),
        7 => (jinxed::linux::fds::MAX_FDS as u64, jinxed::linux::fds::MAX_FDS as u64),
        2 | 9 => (jinxed::linux::MAX_PAGES * 4096, jinxed::linux::MAX_PAGES * 4096),
        _ => (u64::MAX, u64::MAX),
    };
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&cur.to_le_bytes());
    b[8..].copy_from_slice(&max.to_le_bytes());
    put(lx, root, at, &b)
}
