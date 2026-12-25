//! Processes to one another: groups and sessions (`setpgid`, `setsid`),
//! waiting for children (`wait4`, `waitid`, a stop or a continue too), the
//! CPU time and memory they used, their limits, names and priorities
//! (`jinxed::linux::jobs`), and files that name a process (`pidfd`).

use core::ptr::addr_of_mut;

use jinxed::linux::abi::*;
use jinxed::linux::fds::Fd;
use jinxed::linux::jobs::{may_join, plus, rusage, stopped, Job, Who, CONTINUED, LIMITS, RLIMIT_NOFILE, SLACK};
use jinxed::linux::pending::{self as pend, Info};
use jinxed::linux::signal::NSIG;
use jinxed::tasks::{Slots, WaitChild, JSH, MAX_TASKS};

use super::mem::{bytes, user};
use super::{proc, ptrace, signal, Lx};
use crate::process::Space;
use crate::{cputime, sched};

/// By task slot (built when first asked for: zeros name no task).
static mut JOBS: [core::mem::MaybeUninit<Job>; MAX_TASKS] = [const { core::mem::MaybeUninit::zeroed() }; MAX_TASKS];
/// Tasks waiting for a process they have a `pidfd` of.
static mut WATCHERS: Slots = Slots::EMPTY;

fn watchers() -> &'static mut Slots {
    // SAFETY: jinxed runs one task at a time, interrupts off in the kernel.
    unsafe { &mut *addr_of_mut!(WATCHERS) }
}

/// What is kept of the task in `slot`.
pub fn at(slot: usize) -> &'static mut Job {
    // SAFETY: as above; zeros are a valid `Job` (numbers and `false`).
    let j = unsafe { (*addr_of_mut!(JOBS))[slot].assume_init_mut() };
    let id = sched::id_of(slot);
    if j.id != id {
        *j = Job::new(id, sched::group_in(slot));
    }
    j
}

/// What is kept of the program `lx`.
pub fn of(lx: &Lx) -> &'static mut Job {
    at(sched::slot_of(lx.leader).unwrap_or(sched::current_slot()))
}

/// The task in `slot` started as a copy of the one in `parent`.
pub fn started(slot: usize, parent: usize) {
    let mut new = at(parent).child(sched::id_of(slot));
    // Its filters are those of the thread that makes it, not its program's.
    let me = at(sched::current_slot());
    (new.seccomp, new.no_new_privs) = (me.seccomp, me.no_new_privs);
    *at(slot) = new;
}

/// The running program becomes another one (`execve`).
pub fn exec(lx: &Lx) {
    let j = of(lx);
    j.execd = true;
    j.name = [0; 16];
}

/// The task in `slot` of the program `lx` is ending: its time goes to its
/// program's, and with its main thread the program is over for those who
/// wait for it and for its children.
pub fn ending(slot: usize, lx: &Lx) {
    let id = sched::id_of(slot);
    let leader = if lx.leader == 0 { slot } else { sched::any_slot(lx.leader).unwrap_or(slot) };
    let j = at(leader);
    j.used = plus(j.used, cputime::of(slot));
    j.peak = j.peak.max(lx.peak);
    if leader != slot {
        return;
    }
    super::locks::ended(id);
    for s in watchers().iter() {
        sched::wake_slot(s);
    }
    super::io::changed();
    for s in 1..MAX_TASKS {
        if sched::parent_slot(s) == slot && sched::linux_of(s) != 0 && !sched::is_thread(s) && at(s).parent_death != 0 {
            signal::send_to(s, Info { pid: id, uid: UID, ..Info::kernel(at(s).parent_death) });
        }
    }
}

pub fn unwatch(slot: usize) {
    watchers().remove(slot);
}

/// The program at `linux` stopped (by `sig`) or goes on (0): its parent
/// may wait for that, and gets SIGCHLD.
pub fn told(linux: u64, sig: u32) {
    let Some(slot) = sched::slot_of(signal::lx_at(linux).leader) else { return };
    // Its tracer hears it from the thread itself.
    if ptrace::traced(slot) && ptrace::tracer(slot) == sched::id_of(sched::parent_slot(slot)) {
        return;
    }
    at(slot).event = if sig == 0 { CONTINUED } else { stopped(sig) };
    let parent = sched::parent_slot(slot);
    sched::wake_parent(parent);
    let (code, status) = if sig == 0 { (pend::CLD_CONTINUED, pend::SIGCONT) } else { (pend::CLD_STOPPED, sig) };
    signal::child_stopped(parent, Info { sig: pend::SIGCHLD, code, pid: sched::id_of(slot), uid: UID, status: status as i64, errno: 0 });
}

const WNOHANG: u64 = 1;
const WUNTRACED: u64 = 2;
const WEXITED: u64 = 4;
const WCONTINUED: u64 = 8;
const WNOWAIT: u64 = 0x100_0000;
/// `__WNOTHREAD`, `__WALL`, `__WCLONE`: every child is a plain one here.
const WLINUX: u64 = 0xE000_0000;

/// Waits for a child: its id, its status and what it used.
fn wait(lx: &Lx, who: Who, options: u64) -> Result<Option<(u32, u32, Job)>, i64> {
    loop {
        let mut pick = |slot: usize, id: u32| who.is(id, at(slot).pgid);
        let keep = options & WNOWAIT != 0 || options & WEXITED == 0;
        let is = |id: u32, pgid: u32| who.is(id, pgid);
        if let Some((id, status)) = ptrace::waited(lx.leader, options & WNOWAIT != 0, is) {
            return Ok(Some((id, status, sched::any_slot(id).map_or(Job::new(id, id), |s| *at(s)))));
        }
        match sched::wait_child(lx.leader, keep, &mut pick) {
            WaitChild::Done(slot, id, o) if options & WEXITED != 0 => {
                let c = *at_id(slot, id);
                if !keep {
                    of(lx).waited(&c);
                }
                return Ok(Some((id, proc::status(o), c)));
            }
            WaitChild::NoChild if !ptrace::traces(lx.leader, is) => return Err(-ECHILD),
            _ => {}
        }
        let me = sched::slot_of(lx.leader).unwrap_or(0);
        for s in 1..MAX_TASKS {
            if sched::linux_of(s) == 0 || sched::parent_slot(s) != me || sched::is_thread(s) || !who.is(sched::id_of(s), at(s).pgid) {
                continue;
            }
            let j = at(s);
            if j.event != 0 && options & (if j.event == CONTINUED { WCONTINUED } else { WUNTRACED }) != 0 {
                let e = j.event;
                if options & WNOWAIT == 0 {
                    j.event = 0;
                }
                return Ok(Some((j.id, e, *j)));
            }
        }
        if options & WNOHANG != 0 {
            return Ok(None);
        }
        if signal::interrupted() {
            return Err(-EINTR);
        }
        sched::block_for_child(lx.leader);
    }
}

/// What was kept of task `id`, that was in `slot`: its slot may be free.
fn at_id(slot: usize, id: u32) -> &'static mut Job {
    // SAFETY: as `at`.
    let j = unsafe { (*addr_of_mut!(JOBS))[slot].assume_init_mut() };
    if j.id != id {
        *j = Job::new(id, id);
    }
    j
}

pub fn wait4(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    if a[2] & !(WNOHANG | WUNTRACED | WCONTINUED | WLINUX) != 0 {
        return Err(-EINVAL);
    }
    for (at, len) in [(a[1], 4), (a[3], 144)] {
        if at != 0 {
            user(lx, root, at, len, true).ok_or(-EFAULT)?;
        }
    }
    if a[0] as i32 == i32::MIN {
        return Err(-ESRCH);
    }
    let who = Who::from_pid(a[0] as i32, of(lx).pgid);
    let Some((id, status, job)) = wait(lx, who, a[2] | WEXITED)? else { return Ok(0) };
    if a[1] != 0 {
        user(lx, root, a[1], 4, true).ok_or(-EFAULT)?.copy_from_slice(&status.to_le_bytes());
    }
    if a[3] != 0 {
        let r = rusage(plus(job.used, job.children), job.peak.max(job.children_peak));
        user(lx, root, a[3], 144, true).ok_or(-EFAULT)?.copy_from_slice(&r);
    }
    Ok(id as i64)
}

pub fn waitid(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    let (kind, id, mut options) = (a[0], a[1] as u32, a[3]);
    if options & !(WNOHANG | WUNTRACED | WEXITED | WCONTINUED | WNOWAIT | WLINUX) != 0 || options & (WEXITED | WUNTRACED | WCONTINUED) == 0 {
        return Err(-EINVAL);
    }
    let mut nonblock = false;
    let who = match kind {
        0 => Who::Any,
        1 if id != 0 => Who::Pid(id),
        2 => Who::Group(if id == 0 { of(lx).pgid } else { id }),
        3 => match lx.fds.get(id as i32 as i64) {
            Some(Fd::Pid { id, nonblock: n }) => {
                nonblock = *n;
                Who::Pid(*id)
            }
            _ => return Err(-EBADF),
        },
        _ => return Err(-EINVAL),
    };
    if a[2] != 0 {
        user(lx, root, a[2], 128, true).ok_or(-EFAULT)?;
    }
    let hang = options & WNOHANG == 0;
    if nonblock {
        options |= WNOHANG;
    }
    let got = wait(lx, who, options)?;
    if got.is_none() && nonblock && hang {
        return Err(-EAGAIN);
    }
    if a[2] != 0 {
        let info = got.map_or([0; 128], |(id, st, _)| {
            let (code, status) = match st {
                CONTINUED => (pend::CLD_CONTINUED, pend::SIGCONT),
                _ if st & 0xff == 0x7f && ptrace::traces(lx.leader, |t, _| t == id) => (4, st >> 8), // CLD_TRAPPED
                _ if st & 0xff == 0x7f => (pend::CLD_STOPPED, st >> 8),
                _ if st & 0x7f == 0 => (pend::CLD_EXITED, st >> 8),
                _ => (pend::CLD_KILLED, st & 0x7f),
            };
            Info { sig: pend::SIGCHLD, code, pid: id, uid: UID, status: status as i64, errno: 0 }.to_bytes()
        });
        user(lx, root, a[2], 128, true).ok_or(-EFAULT)?.copy_from_slice(&info);
    }
    if a[4] != 0 {
        let r = got.map_or([0; 144], |(_, _, j)| rusage(plus(j.used, j.children), j.peak.max(j.children_peak)));
        user(lx, root, a[4], 144, true).ok_or(-EFAULT)?.copy_from_slice(&r);
    }
    Ok(0)
}

/// The slot of process `pid` (0: the caller), if the program may know of
/// it: one of those jsh started with it, ended ones too.
pub fn process(lx: &Lx, pid: u64) -> Result<usize, i64> {
    let pid = pid as u32;
    let id = if pid == 0 { lx.leader } else { pid };
    let slot = sched::any_slot(id).ok_or(-ESRCH)?;
    if slot == jinxed::tasks::JSH || sched::group_in(slot) != sched::current_group() { Err(-ESRCH) } else { Ok(slot) }
}

/// The same for a call that is about one thread: 0 is the calling one.
fn thread(lx: &Lx, id: u64) -> Result<usize, i64> {
    if id as u32 == 0 { Ok(sched::current_slot()) } else { process(lx, id) }
}

/// The CPU time, in ns, of the program whose main thread is in `leader`.
pub fn cpu(leader: usize) -> cputime::Spent {
    let mut sum = at(leader).used;
    sched::each_thread(sched::linux_of(leader), |s| sum = plus(sum, cputime::of(s)));
    sum
}

/// CPU time in ns: of the calling program, or only its thread.
pub fn cpu_of(lx: &Lx, thread: bool) -> cputime::Spent {
    let me = sched::current_slot();
    if thread { cputime::of(me) } else { cpu(sched::slot_of(lx.leader).unwrap_or(me)) }
}

/// The same, all together.
pub fn cpu_ns(lx: &Lx, thread: bool) -> u64 {
    cpu_of(lx, thread).iter().sum()
}

/// The time a clock with a number of its own tells: how long a program ran,
/// or one of its threads (`clock_getcpuclockid`, `pthread_getcpuclockid`).
pub fn clock_of(lx: &Lx, clock: u64) -> Option<u64> {
    let c = clock as i32;
    if c >= 0 || c & 3 == 3 {
        return None;
    }
    let slot = process(lx, !(c >> 3) as u64).ok()?;
    let spent = if c & 4 != 0 { cputime::of(slot) } else if sched::is_thread(slot) { return None } else { cpu(slot) };
    Some(spent.iter().sum())
}

fn put(lx: &mut Lx, root: u64, at: u64, bytes: &[u8]) -> Result<i64, i64> {
    user(lx, root, at, bytes.len() as u64, true).ok_or(-EFAULT)?.copy_from_slice(bytes);
    Ok(0)
}

fn setpgid(lx: &Lx, pid: u64, pgid: u64) -> Result<i64, i64> {
    if (pgid as i32) < 0 || (pid as i32) < 0 {
        return Err(-EINVAL);
    }
    let me = process(lx, 0)?;
    let slot = process(lx, pid)?;
    let target = *at(slot);
    let pgid = if pgid == 0 { target.id } else { pgid as u32 };
    let there = signal::in_session(pgid, target.sid);
    may_join(at(me), &target, sched::parent_slot(slot) == me && !sched::is_thread(slot), pgid, there)?;
    at(slot).pgid = pgid;
    Ok(0)
}

/// `setsid`: a session and a group of its own, with no terminal, unless it
/// leads a group.
fn setsid(lx: &mut Lx) -> Result<i64, i64> {
    let id = lx.leader;
    if (1..MAX_TASKS).any(|s| sched::linux_of(s) != 0 && !sched::is_thread(s) && at(s).pgid == id) {
        return Err(-EPERM);
    }
    let j = of(lx);
    (j.pgid, j.sid) = (id, id);
    lx.tty = (0, 0);
    Ok(id as i64)
}

/// `prlimit64(pid, resource, new, old)`.
fn prlimit(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    let slot = process(lx, a[0])?;
    let which = usize::try_from(a[1]).ok().filter(|w| *w < LIMITS).ok_or(-EINVAL)?;
    let old = at(slot).limits[which];
    if a[2] != 0 {
        let b = user(lx, root, a[2], 16, false).ok_or(-EFAULT)?;
        let w = |k: usize| u64::from_le_bytes(b[k..k + 8].try_into().unwrap());
        at(slot).set_limit(which, [w(0), w(8)])?;
        let linux = sched::linux_of(slot);
        if which == RLIMIT_NOFILE && linux != 0 {
            signal::lx_at(linux).fds.set_limit(w(0) as usize);
        }
    }
    if a[3] != 0 {
        let mut b = [0u8; 16];
        b[..8].copy_from_slice(&old[0].to_le_bytes());
        b[8..].copy_from_slice(&old[1].to_le_bytes());
        put(lx, root, a[3], &b)?;
    }
    Ok(0)
}

/// Those `getpriority` and `setpriority` name.
fn priorities(lx: &Lx, which: u64, who: u64) -> Result<impl Iterator<Item = &'static mut Job>, i64> {
    let one = match which {
        0 => Some(process(lx, who)?),
        1 | 2 => None,
        _ => return Err(-EINVAL),
    };
    let group = if which == 1 && who != 0 { who as u32 } else { of(lx).pgid };
    let mine = sched::current_group();
    let all = (1..MAX_TASKS).filter(move |&s| match one {
        Some(o) => s == o,
        None => sched::linux_of(s) != 0 && !sched::is_thread(s) && sched::group_in(s) == mine && (which == 2 || at(s).pgid == group),
    });
    Ok(all.map(at))
}

fn prctl(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    let me = sched::current_slot();
    match a[0] {
        1 if a[1] <= NSIG as u64 => {
            of(lx).parent_death = a[1] as u32;
            Ok(0)
        }
        2 => put(lx, root, a[1], &of(lx).parent_death.to_le_bytes()),
        3 => Ok(1), // GET_DUMPABLE
        4 | 8 if a[1] <= 1 => Ok(0), // SET_DUMPABLE, SET_KEEPCAPS: nothing to dump or keep
        7 => Ok(0), // GET_KEEPCAPS
        21 => Ok(super::seccomp::mode(me).0 as i64),
        22 => super::seccomp::set(lx, root, a),
        15 => {
            let mut name = [0u8; 15];
            // As far as it can be read: a short name may end a page.
            for (k, c) in name.iter_mut().enumerate() {
                *c = user(lx, root, a[1] + k as u64, 1, false).ok_or(-EFAULT)?[0];
                if *c == 0 {
                    break;
                }
            }
            rename(me, &name);
            Ok(0)
        }
        16 => {
            let name = name(me);
            put(lx, root, a[1], &name)
        }
        23 if a[1] <= 40 => Ok(0), // CAPBSET_READ: no capabilities
        25 => put(lx, root, a[1], &1u32.to_le_bytes()), // GET_TSC: it can be read
        26 if a[1] == 1 => Ok(0),
        29 => {
            at(me).slack = if a[1] == 0 { SLACK } else { a[1].min(i32::MAX as u64) as u32 };
            Ok(0)
        }
        30 => Ok(at(me).slack as i64),
        36 => {
            of(lx).takes_in = a[1] != 0;
            Ok(0)
        }
        37 => put(lx, root, a[1], &(of(lx).takes_in as u32).to_le_bytes()),
        38 if a[1..5] == [1, 0, 0, 0] => {
            at(me).no_new_privs = true;
            Ok(0)
        }
        39 if a[1..5] == [0; 4] => Ok(at(me).no_new_privs as i64),
        _ => Err(-EINVAL), // SET_VMA...
    }
}

/// Who takes in the children of the task in `slot` when it ends: the nearest
/// Linux program above it that asked to (PR_SET_CHILD_SUBREAPER), or jsh.
pub fn heir(slot: usize) -> usize {
    let mut s = slot;
    // (No longer way up than there are tasks.)
    for _ in 0..MAX_TASKS {
        s = sched::parent_slot(s);
        if s == JSH || sched::linux_of(s) == 0 || sched::linux_of(slot) == 0 {
            break;
        }
        if at(s).takes_in && !sched::is_thread(s) {
            return s;
        }
    }
    JSH
}

/// The task in `slot` calls itself `to` (15 bytes at most, up to a 0).
pub fn rename(slot: usize, to: &[u8]) {
    let mut name = [0u8; 16];
    let n = to.iter().position(|c| *c == 0).unwrap_or(to.len()).min(15);
    name[..n].copy_from_slice(&to[..n]);
    at(slot).name = name;
}

/// The name of the task in `slot`, as `PR_GET_NAME` gives it.
pub fn name(slot: usize) -> [u8; 16] {
    let mut n = at(slot).name;
    if n[0] == 0 {
        for (d, c) in n[..15].iter_mut().zip(sched::name_of(slot).bytes()) {
            *d = c;
        }
    }
    n
}

const RR: u64 = 2;

/// A policy a program without rights may ask for: SCHED_OTHER, SCHED_BATCH,
/// SCHED_IDLE (jinxed gives them all the same turns).
fn policy(p: u64, priority: u32) -> Result<u32, i64> {
    // SCHED_RESET_ON_FORK
    let p = p & !0x4000_0000;
    match p {
        0 | 3 | 5 if priority == 0 => Ok(p as u32),
        1 | RR | 6 if (1..=99).contains(&priority) || p == 6 => Err(-EPERM),
        _ => Err(-EINVAL),
    }
}

/// `sched_getattr`/`sched_setattr`: `struct sched_attr` as it was first.
const ATTR: u64 = 48;

pub fn call(s: &mut Space, lx: &mut Lx, n: u64, a: [u64; 6]) -> Option<i64> {
    let root = s.root;
    Some(super::result(match n {
        // (All but SCHED_YIELD and the priorities, by number.)
        nr::SCHED_SETPARAM | nr::SCHED_GETPARAM | nr::SCHED_SETSCHEDULER | nr::SCHED_GETSCHEDULER | nr::SCHED_RR_GET_INTERVAL if (a[0] as i32) < 0 => Err(-EINVAL),
        nr::SCHED_SETPARAM | nr::SCHED_GETPARAM if a[1] == 0 => Err(-EINVAL),
        nr::IOPRIO_GET => match a[0].checked_sub(1).map(|w| priorities(lx, w, a[1])).ok_or(-EINVAL) {
            // The highest: the lowest number.
            Ok(Ok(all)) => all.map(|j| j.ioprio as i64).min().ok_or(-ESRCH),
            Ok(Err(e)) | Err(e) => Err(e),
        },
        nr::IOPRIO_SET => (|| {
            // Its class (none, real time, best effort, idle) and level.
            match (a[2] >> 13, a[2] & 0x1fff) {
                (0, 0) | (2, 0..=7) | (3, _) => {}
                (1, 0..=7) => return Err(-EPERM),
                _ => return Err(-EINVAL),
            }
            let mut r = Err(-ESRCH);
            for j in priorities(lx, a[0].checked_sub(1).ok_or(-EINVAL)?, a[1])? {
                j.ioprio = a[2] as u16;
                r = Ok(0);
            }
            r
        })(),
        nr::GETPGRP => Ok(of(lx).pgid as i64),
        nr::GETPGID => process(lx, a[0]).map(|s| at(s).pgid as i64),
        nr::GETSID => process(lx, a[0]).map(|s| at(s).sid as i64),
        nr::SETPGID => setpgid(lx, a[0], a[1]),
        nr::SETSID => setsid(lx),
        nr::WAIT4 => wait4(lx, root, a),
        nr::WAITID => waitid(lx, root, a),
        nr::GETRLIMIT => prlimit(lx, root, [0, a[0], 0, a[1], 0, 0]),
        nr::SETRLIMIT => prlimit(lx, root, [0, a[0], a[1], 0, 0, 0]),
        nr::PRLIMIT64 => prlimit(lx, root, a),
        nr::PRCTL => prctl(lx, root, a),
        nr::GETRUSAGE => {
            let j = of(lx);
            let (c, pages) = match a[0] as i32 {
                0 => (cpu_of(lx, false), j.peak.max(lx.peak)),
                1 => (cpu_of(lx, true), j.peak.max(lx.peak)),
                -1 => (j.children, j.children_peak),
                _ => return Some(-EINVAL),
            };
            put(lx, root, a[1], &rusage(c, pages))
        }
        // In ticks of 1/100 s; the answer is the clock in the same.
        nr::TIMES => {
            let mut b = [0u8; 32];
            let all = cpu_of(lx, false).into_iter().chain(of(lx).children);
            for (b, ns) in b.chunks_exact_mut(8).zip(all) {
                b.copy_from_slice(&(ns / 10_000_000).to_le_bytes());
            }
            let r = if a[0] == 0 { Ok(0) } else { put(lx, root, a[0], &b) };
            r.map(|_| (sched::now_ms() / 10) as i64)
        }
        nr::GETPRIORITY => match priorities(lx, a[0], a[1]) {
            Ok(all) => all.map(|j| 20 - j.nice as i64).max().ok_or(-ESRCH),
            Err(e) => Err(e),
        },
        nr::SETPRIORITY => match priorities(lx, a[0], a[1]) {
            Ok(all) => {
                let (nice, mut r) = ((a[2] as i32).clamp(-20, 19), Err(-ESRCH));
                for j in all {
                    if nice < j.nice {
                        return Some(-EACCES);
                    }
                    j.nice = nice;
                    r = Ok(0);
                }
                r
            }
            Err(e) => Err(e),
        },
        nr::SCHED_GETSCHEDULER => process(lx, a[0]).map(|s| at(s).policy as i64),
        nr::SCHED_SETSCHEDULER => (|| {
            let slot = process(lx, a[0])?;
            let p = u32::from_le_bytes(user(lx, root, a[2], 4, false).ok_or(-EFAULT)?.try_into().unwrap());
            at(slot).policy = policy(a[1], p)?;
            Ok(0)
        })(),
        nr::SCHED_GETPARAM => process(lx, a[0]).and_then(|_| put(lx, root, a[1], &[0; 4])),
        nr::SCHED_SETPARAM => (|| {
            process(lx, a[0])?;
            // The policies there are have no other priority.
            if user(lx, root, a[1], 4, false).ok_or(-EFAULT)?.iter().any(|b| *b != 0) { Err(-EINVAL) } else { Ok(0) }
        })(),
        nr::SCHED_GET_PRIORITY_MAX | nr::SCHED_GET_PRIORITY_MIN => match a[0] {
            1 | RR => Ok(if n == nr::SCHED_GET_PRIORITY_MAX { 99 } else { 1 }),
            0 | 3 | 5 | 6 => Ok(0),
            _ => Err(-EINVAL),
        },
        nr::SCHED_RR_GET_INTERVAL => process(lx, a[0]).and_then(|_| put(lx, root, a[1], &timespec(10_000_000))),
        nr::SCHED_GETATTR => (|| {
            let slot = process(lx, a[0])?;
            if a[2] < ATTR || a[2] > 4096 || a[3] != 0 {
                return Err(-EINVAL);
            }
            let mut b = [0u8; ATTR as usize];
            b[..4].copy_from_slice(&(ATTR as u32).to_le_bytes());
            b[4..8].copy_from_slice(&at(slot).policy.to_le_bytes());
            b[16..20].copy_from_slice(&at(slot).nice.to_le_bytes());
            put(lx, root, a[1], &b)
        })(),
        nr::SCHED_SETATTR => (|| {
            let slot = process(lx, a[0])?;
            let b: [u8; ATTR as usize] = bytes(lx, root, a[1]).ok_or(-EFAULT)?;
            let w = |k: usize| u32::from_le_bytes(b[k..k + 4].try_into().unwrap());
            let (p, nice) = (policy(w(4) as u64, w(20))?, w(16) as i32);
            let j = at(slot);
            if nice < j.nice {
                return Err(-EPERM);
            }
            (j.policy, j.nice) = (p, nice.min(19));
            Ok(0)
        })(),
        nr::SCHED_GETAFFINITY => thread(lx, a[0]).and_then(|slot| if a[1] < 8 || a[1] % 8 != 0 { Err(-EINVAL) } else { put(lx, root, a[2], &sched::allowed(slot).to_le_bytes()).map(|_| 8) }),
        nr::SCHED_SETAFFINITY => (|| {
            let slot = thread(lx, a[0])?;
            // Room for more CPUs than there can be: the rest says nothing.
            let given = user(lx, root, a[2], a[1].min(8), false).ok_or(-EFAULT)?;
            let mut b = [0; 8];
            b[..given.len()].copy_from_slice(given);
            if sched::allow(slot, u64::from_le_bytes(b)) { Ok(0) } else { Err(-EINVAL) }
        })(),
        nr::GETCPU => {
            let mut r = Ok(0);
            for (p, n) in [(a[0], crate::cpus::me() as u32), (a[1], 0)] {
                if p != 0 {
                    r = r.and(put(lx, root, p, &n.to_le_bytes()));
                }
            }
            r
        }
        nr::PIDFD_OPEN => (|| {
            let nonblock = a[1] & 0o4000 != 0;
            if a[1] & !0o4000 != 0 || a[0] as i32 <= 0 {
                return Err(-EINVAL);
            }
            let slot = process(lx, a[0])?;
            if sched::is_thread(slot) {
                return Err(-EINVAL);
            }
            lx.fds.open(Fd::Pid { id: sched::id_of(slot), nonblock }, true).ok_or(-EMFILE)
        })(),
        nr::PIDFD_SEND_SIGNAL => (|| {
            let id = pid_of(lx, a[0])?;
            if a[3] != 0 {
                return Err(-EINVAL);
            }
            let info = if a[2] == 0 { None } else { Some(signal::given(lx, root, a[2], a[1], id)?) };
            signal::kill_one(lx, id, None, a[1], info)
        })(),
        nr::PIDFD_GETFD => (|| {
            let id = pid_of(lx, a[0])?;
            if a[2] != 0 {
                return Err(-EINVAL);
            }
            let slot = process(lx, id as u64)?;
            let other = sched::linux_of(slot);
            if other == 0 {
                return Err(-ESRCH);
            }
            let other = signal::lx_at(other);
            // Not across the walls of a program kept apart.
            if !match (lx.view, other.view) {
                (None, None) => true,
                (Some(a), Some(b)) => core::ptr::eq(a, b),
                _ => false,
            } {
                return Err(-EPERM);
            }
            let f = *other.fds.get(a[1] as i32 as i64).ok_or(-EBADF)?;
            lx.fds.open(f, true).ok_or(-EMFILE)
        })(),
        _ => return super::misc::call(s, lx, n, a),
    }))
}

fn pid_of(lx: &mut Lx, fd: u64) -> Result<u32, i64> {
    match lx.fds.get(fd as i32 as i64) {
        Some(Fd::Pid { id, .. }) => Ok(*id),
        // Its folder in /proc, as before there was `pidfd_open`.
        Some(Fd::Dir { open }) => super::opens::get(*open).path.as_str().strip_prefix("/proc/").and_then(|p| p.parse().ok()).ok_or(-EBADF),
        _ => Err(-EBADF),
    }
}

/// Is the process of a `pidfd` over (`poll`: readable)?
pub fn is_over(id: u32) -> bool {
    sched::has_ended(id)
}

/// The running task wants to hear when a process ends.
pub fn watch() {
    watchers().add(sched::current_slot());
}
