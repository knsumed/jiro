//! The rest of a Linux program's calls: time, identity, limits, signals.

use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use jinxed::clock;
use jinxed::linux::abi::{self, nr, EFAULT, EINVAL, EPERM};
use jinxed::linux::{ADDR_NO_RANDOMIZE, READ_IMPLIES_EXEC};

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
        t = now.saturating_sub(sched::boot_ms() / 1000).max(1);
        BOOT_UNIX.store(t, Relaxed);
    }
    t
}

/// The clock was set: the time arcane started is worked out again.
pub fn clock_moved() {
    BOOT_UNIX.store(0, Relaxed);
    AHEAD.store(0, Relaxed);
    COMPARED.store(0, Relaxed);
}

pub fn mono_ns() -> u64 {
    sched::now_ns()
}

/// What `clock` says (CLOCK_REALTIME, _MONOTONIC, _BOOTTIME and their like).
pub fn clock_ns(clock: u64) -> u64 {
    match clock {
        0 | 8 | 11 => real_ns(),
        7 | 9 => sched::boot_ns(),
        // Those that go by the ticks, as Linux's.
        5 => sched::boot_ms() * 1_000_000 + since_boot_ns(),
        6 => sched::now_ms() * 1_000_000,
        _ => mono_ns(),
    }
}

/// Whether a wait for a time of `clock` goes on while the machine sleeps:
/// one for the boot clock, and one for a moment (`absolute`) of the real time.
pub fn counts_sleep(clock: u64, absolute: bool) -> bool {
    match clock {
        0 | 5 | 8 | 11 => absolute,
        7 | 9 => true,
        _ => false,
    }
}

/// How far the clock of the ticks is behind the CMOS clock, in ms.
static AHEAD: AtomicU64 = AtomicU64::new(0);
/// When (jinxed's ms) the two were last compared.
static COMPARED: AtomicU64 = AtomicU64::new(0);
const COMPARE_MS: u64 = 60_000;

/// The time, in ns since 1970. Never goes back.
pub fn real_ns() -> u64 {
    let start = since_boot_ns();
    sched::boot_ns() + start
}

/// The time arcane started, in ns since 1970, kept in step with the CMOS clock.
fn since_boot_ns() -> u64 {
    let now = sched::now_ms();
    let ticks = boot_unix() * 1000 + sched::boot_ms();
    if now >= COMPARED.load(Relaxed) + COMPARE_MS {
        COMPARED.store(now, Relaxed);
        let cmos = rtc::utc().unix().max(0) as u64 * 1000;
        AHEAD.store(clock::ahead(AHEAD.load(Relaxed), ticks, cmos), Relaxed);
    }
    (boot_unix() * 1000 + AHEAD.load(Relaxed)) * 1_000_000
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
    let until = mono_ns().saturating_add(ns);
    while mono_ns() < until {
        if super::signal::block(Some(until.div_ceil(1_000_000))).is_err() {
            if rem != 0 && put(lx, root, rem, &abi::timespec(until.saturating_sub(mono_ns()))) != 0 {
                return -EFAULT;
            }
            return -abi::EINTR;
        }
    }
    0
}

/// Sleeps until `clock` says `ns`: one that goes on while the machine sleeps
/// is looked at again each second, as `now_ms` stops then.
fn sleep_until(clock: u64, ns: u64) -> i64 {
    while let Some(left) = ns.checked_sub(clock_ns(clock)).filter(|&l| l > 0) {
        let left = if counts_sleep(clock, true) { left.min(1_000_000_000) } else { left };
        if super::signal::block(Some(sched::after_ns(left))).is_err() {
            return -abi::EINTR;
        }
    }
    0
}

pub fn call(s: &mut Space, lx: &mut Lx, n: u64, a: [u64; 6]) -> Option<i64> {
    let root = s.root;
    Some(match n {
        nr::UNAME => put(lx, root, a[0], &abi::uname()),
        nr::GETUID | nr::GETGID | nr::GETEUID | nr::GETEGID => abi::UID as i64,
        nr::SET_ROBUST_LIST if a[1] != 24 => -EINVAL,
        nr::SET_ROBUST_LIST => super::proc::set_robust_list(a[0]),
        nr::GET_ROBUST_LIST => super::result(super::proc::robust_list(lx, root, a)),
        // Not here: C libraries do without the first, libuv without io_uring
        // (its three calls).
        nr::RSEQ | 425..=427 => -abi::ENOSYS,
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
            0x1021..=0x1023 => xcomp(lx, root, a[0], a[1]),
            // ARCH_GET_CPUID, ARCH_SET_CPUID: `cpuid` always answers.
            0x1011 => 1,
            0x1012 => -abi::ENODEV,
            _ => -EINVAL,
        },
        nr::SYSINFO => {
            let f = process::frames();
            let (high_free, high) = f.high_counts();
            let tasks = sched::tasks().count() as u16;
            let mut info = abi::sysinfo(sched::boot_ms() / 1000, (f.total_count() + high) * 4096, (f.free_count() + high_free) * 4096, tasks);
            // The loads: in 1/65536 here.
            for (i, load) in crate::cputime::load().0.iter().enumerate() {
                info[8 + i * 8..16 + i * 8].copy_from_slice(&(load << 5).to_le_bytes());
            }
            put(lx, root, a[0], &info)
        }
        nr::CLOCK_GETTIME => match a[0] {
            c @ (0 | 1 | 4..=9 | 11) => put(lx, root, a[1], &abi::timespec(clock_ns(c))),
            2 | 3 => put(lx, root, a[1], &abi::timespec(super::jobs::cpu_ns(lx, a[0] == 3))),
            c => match super::jobs::clock_of(lx, c) {
                Some(ns) => put(lx, root, a[1], &abi::timespec(ns)),
                None => -EINVAL,
            },
        },
        nr::CLOCK_GETRES => {
            if a[0] > 11 && super::jobs::clock_of(lx, a[0]).is_none() {
                -EINVAL
            } else if a[1] == 0 {
                0
            } else {
                // How finely waits end, as Linux without fine timers says.
                put(lx, root, a[1], &abi::timespec(1_000_000_000 / crate::arch::pit::HZ))
            }
        }
        nr::GETTIMEOFDAY => {
            // (The time zone is the C library's.)
            if a[1] != 0 && put(lx, root, a[1], &[0; 8]) != 0 {
                -EFAULT
            } else if a[0] == 0 {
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
            // An absolute time leaves nothing to tell.
            Some(Some(ns)) if a[1] & 1 != 0 => sleep_until(a[0], ns),
            Some(Some(ns)) if counts_sleep(a[0], false) => {
                let until = clock_ns(a[0]).saturating_add(ns);
                let r = sleep_until(a[0], until);
                let left = until.saturating_sub(clock_ns(a[0]));
                if r != 0 && a[3] != 0 && put(lx, root, a[3], &abi::timespec(left)) != 0 { -EFAULT } else { r }
            }
            Some(Some(ns)) => sleep_ns(lx, root, ns, a[3]),
        },
        // GRND_NONBLOCK, GRND_RANDOM, GRND_INSECURE (not the last two at once).
        nr::GETRANDOM if a[2] & !7 != 0 || a[2] & 6 == 6 => -EINVAL,
        nr::GETRANDOM => random(lx, root, a[0], a[1].min(IO_MAX)).unwrap_or_else(|e| e),
        nr::SCHED_YIELD => {
            sched::yield_now();
            0
        }
        // The other CPUs have barriers in what they answer. The first two
        // are for all programs, the others for this one.
        nr::MEMBARRIER => {
            // GLOBAL, GLOBAL_EXPEDITED, PRIVATE_EXPEDITED, its SYNC_CORE, and
            // the calls that register for them.
            const ALL: u64 = 0x7f;
            match a[0] {
                _ if a[1] != 0 => -EINVAL,
                0 => ALL as i64,
                1 | 2 => {
                    crate::cpus::flush_all();
                    0
                }
                c if c & ALL == c && c.is_power_of_two() => {
                    crate::cpus::flush(root);
                    0
                }
                _ => -EINVAL,
            }
        }
        nr::GETRESUID | nr::GETRESGID => {
            let id = abi::UID.to_le_bytes();
            for at in [a[0], a[1], a[2]] {
                if put(lx, root, at, &id) != 0 {
                    return Some(-EFAULT);
                }
            }
            0
        }
        nr::SETUID | nr::SETGID => if a[0] as u32 == abi::UID { 0 } else if a[0] as i32 == -1 { -EINVAL } else { -EPERM },
        nr::SETRESUID | nr::SETRESGID => {
            if [a[0], a[1], a[2]].iter().all(|&v| v as u32 == abi::UID || v as i32 == -1) { 0 } else { -EPERM }
        }
        nr::SETREUID | nr::SETREGID => {
            if [a[0], a[1]].iter().all(|&v| v as u32 == abi::UID || v as i32 == -1) { 0 } else { -EPERM }
        }
        // They return what it was, whether it changed or not.
        nr::SETFSUID | nr::SETFSGID => abi::UID as i64,
        // The one of all: `id` and others look for their own there.
        nr::GETGROUPS => match a[0] as i32 {
            0 => 1,
            1.. => if put(lx, root, a[1], &abi::UID.to_le_bytes()) == 0 { 1 } else { -EFAULT },
            _ => -EINVAL,
        },
        nr::SETGROUPS => -EPERM,
        nr::CAPGET | nr::CAPSET => (|| {
            // The version tells how long the sets are: 32 bits, or 64.
            const VERSIONS: [u32; 3] = [0x1998_0330, 0x2007_1026, 0x2008_0522];
            let Some(b) = user(lx, root, a[0], 8, true) else { return -EFAULT };
            let version = u32::from_le_bytes(b[..4].try_into().unwrap());
            if !VERSIONS.contains(&version) {
                b[..4].copy_from_slice(&VERSIONS[2].to_le_bytes());
                return if n == nr::CAPGET && a[1] == 0 { 0 } else { -EINVAL };
            }
            let pid = i32::from_le_bytes(b[4..].try_into().unwrap());
            if n == nr::CAPGET {
                if pid < 0 {
                    return -EINVAL;
                }
                if let Err(e) = super::jobs::process(lx, pid as u64) {
                    return e;
                }
            } else if pid != 0 && pid as u32 != sched::current_id() {
                return -EPERM;
            }
            if a[1] == 0 {
                return if n == nr::CAPGET { 0 } else { -EFAULT };
            }
            let len = if version == VERSIONS[0] { 12 } else { 24 };
            if n == nr::CAPGET {
                return put(lx, root, a[1], &[0u8; 24][..len]);
            }
            // None may be taken; to give up those there are not is fine.
            match user(lx, root, a[1], len as u64, false) {
                Some(sets) if sets.iter().all(|b| *b == 0) => 0,
                Some(_) => -EPERM,
                None => -EFAULT,
            }
        })(),
        // What only root may do, which nobody is here: syslog, vhangup,
        // (setns: no namespaces, `clone` says the same),
        // pivot_root, chroot, acct to setdomainname, iopl, ioperm, modules,
        // kexec, open_by_handle_at, setns, bpf.
        103 | 153 | 155 | 161 | 163..=173 | 175 | 176 | 246 | 304 | 308 | 313 | 320 | 321 => -EPERM,
        // PER_LINUX with these two or not, or (-1) only asked for.
        nr::PERSONALITY => {
            let was = lx.persona as i64;
            match a[0] as u32 {
                u32::MAX => {}
                p if p & !(ADDR_NO_RANDOMIZE | READ_IMPLIES_EXEC) == 0 => lx.persona = p,
                _ => return Some(-EINVAL),
            }
            was
        }
        // No extended attributes on jfs (Wine asks for DOS ones).
        nr::XATTR_FIRST..=nr::XATTR_LAST => -abi::EOPNOTSUPP,
        nr::MLOCK | nr::MUNLOCK => super::result(super::mem::mlock(lx, root, a[0], a[1], n == nr::MLOCK)),
        nr::MLOCK2 if a[2] > 1 => -EINVAL,
        nr::MLOCK2 => super::result(super::mem::mlock(lx, root, a[0], a[1], a[2] == 0)),
        nr::MLOCKALL if a[0] == 0 || a[0] > 7 => -EINVAL,
        nr::MLOCKALL | nr::MUNLOCKALL => 0,
        nr::MSYNC => super::result(super::shared::msync(lx, a[0], a[1], a[2])),
        // It always succeeds.
        nr::SYNC => super::files::sync(lx, None).map_or(0, |_| 0),
        // Only an account that may: nobody.
        nr::CLOCK_SETTIME => -EPERM,
        nr::ADJTIMEX => timex(lx, root, a[0]),
        nr::CLOCK_ADJTIME if a[0] != 0 => -abi::EOPNOTSUPP,
        nr::CLOCK_ADJTIME => timex(lx, root, a[1]),
        _ => return None,
    })
}

/// `adjtimex`: how the clock is kept in step, only to read.
fn timex(lx: &mut Lx, root: u64, at: u64) -> i64 {
    const SINGLESHOT: u32 = 0x8000;
    const READONLY: u32 = 0x2000;
    const UNSYNC: u32 = 0x40;
    const TIME_ERROR: i64 = 5;
    let Some(b) = user(lx, root, at, 208, true) else { return -EFAULT };
    let modes = u32::from_le_bytes(b[..4].try_into().unwrap());
    if modes & SINGLESHOT != 0 {
        // ADJ_OFFSET_SS_READ alone asks for nothing to change.
        if modes & 1 == 0 {
            return -EINVAL;
        }
        if modes & READONLY == 0 {
            return -EPERM;
        }
    } else if modes != 0 {
        return -EPERM;
    }
    b.fill(0);
    let ns = real_ns();
    // maxerror and esterror (as Linux when nothing keeps its clock in step),
    // constant, precision, tolerance, the time, tick.
    for (k, v) in [(24, 16_000_000), (32, 16_000_000), (48, 2), (56, 1), (64, 32_768_000), (72, ns / 1_000_000_000), (80, ns % 1_000_000_000 / 1000), (88, 10_000)] {
        b[k..k + 8].copy_from_slice(&u64::to_le_bytes(v));
    }
    b[..4].copy_from_slice(&modes.to_le_bytes());
    b[40..44].copy_from_slice(&UNSYNC.to_le_bytes());
    TIME_ERROR
}

/// Random bytes at `buf`, in pieces: they take long to make, and the others
/// go on between.
pub fn random(lx: &mut Lx, root: u64, buf: u64, len: u64) -> Result<i64, i64> {
    const PIECE: u64 = 64 << 10;
    let mut done = 0;
    loop {
        let n = (len - done).min(PIECE);
        match user(lx, root, buf.checked_add(done).ok_or(-EFAULT)?, n, true) {
            Some(d) => rng::bytes(d),
            None if done > 0 => return Ok(done as i64),
            None => return Err(-EFAULT),
        }
        done += n;
        if done == len {
            return Ok(done as i64);
        }
        sched::yield_now();
    }
}

/// `arch_prctl` about the registers the CPU can save: those there are
/// (ARCH_GET_XCOMP_SUPP), those the program may use (ARCH_GET_XCOMP_PERM), and
/// asking for one more (ARCH_REQ_XCOMP_PERM: AMX's, which are not offered).
pub fn xcomp(lx: &mut Lx, root: u64, code: u64, a: u64) -> i64 {
    const MOST: u64 = 18;
    match code {
        0x1023 if a > MOST => -EINVAL,
        0x1023 => -abi::EOPNOTSUPP,
        _ => put(lx, root, a, &crate::arch::fpu::features().to_le_bytes()),
    }
}
