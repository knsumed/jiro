//! What Linux keeps of a process beside its memory and files: its group
//! and session, its limits, its `umask` and `nice`, the time it used. jinxed
//! keeps one `Job` for each task (its slot), also once it ended and until
//! its parent waited for it.

use super::abi::{EACCES, EINVAL, EPERM, ESRCH};
use super::fds::MAX_FDS;
use super::pending::SIGXCPU;
use super::signal::SIGKILL;
use super::{MAX_PAGES, PAGE, STACK_SIZE};

pub const LIMITS: usize = 16;
/// The limits that jinxed applies; the others are only kept, given back and
/// inherited (a stack has always `STACK_SIZE`, there are no core files).
pub const RLIMIT_CPU: usize = 0;
pub const RLIMIT_FSIZE: usize = 1;
pub const RLIMIT_DATA: usize = 2;
pub const RLIMIT_NPROC: usize = 6;
pub const RLIMIT_NOFILE: usize = 7;
pub const RLIMIT_AS: usize = 9;
const INFINITY: u64 = u64::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Job {
    /// The task this tells of (its slot may have another one by now).
    pub id: u32,
    pub pgid: u32,
    pub sid: u32,
    /// It ran `execve`: its parent may not change its group any more.
    pub execd: bool,
    pub umask: u16,
    pub nice: i32,
    /// SCHED_OTHER, SCHED_BATCH or SCHED_IDLE.
    pub policy: u32,
    /// `ioprio_set`, PR_SET_TIMERSLACK and `personality`: only kept and told
    /// (all disk requests wait in one line, and timers are never early).
    pub ioprio: u16,
    pub slack: u32,
    pub persona: u32,
    /// The signal it asked for when its parent ends (0: none).
    pub parent_death: u32,
    pub no_new_privs: bool,
    /// It takes in what its children leave behind (PR_SET_CHILD_SUBREAPER).
    pub takes_in: bool,
    /// Its seccomp filters (`lx::seccomp`; 0: none), a thread's own.
    pub seccomp: u16,
    /// `PR_SET_NAME` (a thread's own; empty: its program's).
    pub name: [u8; 16],
    pub limits: [[u64; 2]; LIMITS],
    /// CPU time of its threads that ended, and of the children it waited
    /// for (and theirs), in ns: their own code, and jinxed for them.
    pub used: [u64; 2],
    pub children: [u64; 2],
    /// The most memory it held, and any of those children, in pages.
    pub peak: u64,
    pub children_peak: u64,
    /// The `wait4` status of a stop or a continue not told yet (0: none).
    pub event: u32,
}

/// As long as nobody said: best effort, level 4; 50 us.
const IOPRIO: u16 = 0x4004;
pub const SLACK: u32 = 50_000;

impl Job {
    /// Task `id`, that no Linux program started: alone in `group`.
    pub const fn new(id: u32, group: u32) -> Job {
        let mut limits = [[INFINITY; 2]; LIMITS];
        limits[RLIMIT_DATA] = [MAX_PAGES * PAGE; 2];
        limits[3] = [STACK_SIZE, INFINITY];
        limits[4] = [0; 2]; // no core files
        limits[RLIMIT_NOFILE] = [MAX_FDS as u64; 2];
        limits[RLIMIT_AS] = [MAX_PAGES * PAGE; 2];
        limits[13] = [0; 2]; // RLIMIT_NICE, RLIMIT_RTPRIO: no priorities to have
        limits[14] = [0; 2];
        Job {
            id, pgid: group, sid: group, execd: false, umask: 0o022, nice: 0, policy: 0, ioprio: IOPRIO, slack: SLACK, persona: 0, parent_death: 0, no_new_privs: false, takes_in: false, seccomp: 0,
            name: [0; 16], limits, used: [0; 2], children: [0; 2], peak: 0, children_peak: 0, event: 0,
        }
    }

    /// Its child (or thread) `id`, just started.
    pub fn child(&self, id: u32) -> Job {
        Job { id, execd: false, parent_death: 0, takes_in: false, used: [0; 2], children: [0; 2], peak: 0, children_peak: 0, event: 0, ..*self }
    }

    /// It waited for its child `c`.
    pub fn waited(&mut self, c: &Job) {
        self.children = plus(self.children, plus(c.used, c.children));
        self.children_peak = self.children_peak.max(c.peak).max(c.children_peak);
    }

    /// It used `ns` of CPU time: the signal its RLIMIT_CPU sends now, SIGXCPU
    /// each second past the soft limit and SIGKILL at the hard one.
    pub fn over_cpu(&mut self, ns: u64) -> Option<u32> {
        let (secs, l) = (ns / 1_000_000_000, &mut self.limits[RLIMIT_CPU]);
        if secs >= l[1] {
            return Some(SIGKILL);
        }
        if secs < l[0] {
            return None;
        }
        l[0] = secs + 1;
        Some(SIGXCPU)
    }

    /// `setrlimit`: a program may lower a limit, never raise its ceiling.
    pub fn set_limit(&mut self, which: usize, new: [u64; 2]) -> Result<(), i64> {
        let l = self.limits.get_mut(which).ok_or(-EINVAL)?;
        if new[0] > new[1] {
            return Err(-EINVAL);
        }
        if new[1] > l[1] {
            return Err(-EPERM);
        }
        *l = new;
        Ok(())
    }
}

pub fn plus(a: [u64; 2], b: [u64; 2]) -> [u64; 2] {
    [a[0] + b[0], a[1] + b[1]]
}

/// `setpgid`: may process `me` put `target` (itself, or `child`: one of its
/// children) in group `pgid`? `there`: is there such a group in its session?
pub fn may_join(me: &Job, target: &Job, child: bool, pgid: u32, there: bool) -> Result<(), i64> {
    if target.id != me.id && !child {
        return Err(-ESRCH);
    }
    if child && target.execd {
        return Err(-EACCES);
    }
    // A session's leader stays; and nobody leaves the session.
    if target.sid == target.id || target.sid != me.sid || (pgid != target.id && !there) {
        return Err(-EPERM);
    }
    Ok(())
}

/// Which children `wait4` and `waitid` wait for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Who {
    Any,
    Pid(u32),
    Group(u32),
}

impl Who {
    /// `wait4`'s first argument, from a process of group `mine`.
    pub fn from_pid(pid: i32, mine: u32) -> Who {
        match pid {
            -1 => Who::Any,
            0 => Who::Group(mine),
            1.. => Who::Pid(pid as u32),
            _ => Who::Group(pid.unsigned_abs()),
        }
    }

    pub fn is(&self, id: u32, pgid: u32) -> bool {
        match *self {
            Who::Any => true,
            Who::Pid(p) => p == id,
            Who::Group(g) => g == pgid,
        }
    }
}

/// The `wait4` status of a process stopped by `sig`, and of one going on.
pub fn stopped(sig: u32) -> u32 {
    sig << 8 | 0x7f
}
pub const CONTINUED: u32 = 0xffff;

/// `struct rusage`: CPU time in ns, at most `pages` of memory.
pub fn rusage(cpu: [u64; 2], pages: u64) -> [u8; 144] {
    let mut b = [0u8; 144];
    for (b, ns) in b.chunks_exact_mut(16).zip(cpu) {
        b[..8].copy_from_slice(&(ns / 1_000_000_000).to_le_bytes());
        b[8..].copy_from_slice(&(ns % 1_000_000_000 / 1000).to_le_bytes());
    }
    b[32..40].copy_from_slice(&(pages * PAGE / 1024).to_le_bytes());
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_as_setpgid_allows() {
        let shell = Job::new(10, 10);
        let kid = shell.child(11);
        let other = Job::new(20, 20);
        assert_eq!(may_join(&shell, &kid, true, 11, false), Ok(()));
        assert_eq!(may_join(&kid, &kid, false, 11, false), Ok(()));
        assert_eq!(may_join(&kid, &kid, false, 99, false), Err(-EPERM), "no such group");
        assert_eq!(may_join(&shell, &kid, true, 99, true), Ok(()));
        assert_eq!(may_join(&shell, &shell, false, 10, true), Err(-EPERM), "a session leader");
        assert_eq!(may_join(&shell, &other, false, 20, true), Err(-ESRCH));
        assert_eq!(may_join(&shell, &Job { execd: true, ..kid }, true, 11, false), Err(-EACCES));
        assert_eq!(may_join(&shell, &Job { sid: 11, ..kid }, true, 11, true), Err(-EPERM));
        assert_eq!(may_join(&shell, &Job { sid: 12, ..kid }, true, 11, true), Err(-EPERM));
    }

    #[test]
    fn a_child_keeps_what_linux_keeps() {
        let mut p = Job::new(1, 1);
        (p.umask, p.nice, p.used, p.event, p.parent_death, p.execd) = (0o77, 5, [9, 1], 3, 9, true);
        p.set_limit(RLIMIT_NOFILE, [64, 100]).unwrap();
        let c = p.child(2);
        assert_eq!((c.id, c.pgid, c.sid, c.umask, c.nice, c.limits), (2, 1, 1, 0o77, 5, p.limits));
        assert_eq!((c.used, c.event, c.parent_death, c.execd), ([0; 2], 0, 0, false));
        p.waited(&Job { used: [4, 1], children: [3, 2], peak: 7, children_peak: 8, ..c });
        assert_eq!((p.used, p.children, p.children_peak), ([9, 1], [7, 3], 8));
    }

    #[test]
    fn limits_only_go_down() {
        let mut j = Job::new(1, 1);
        assert_eq!(j.set_limit(RLIMIT_NOFILE, [10, 5]), Err(-EINVAL));
        assert_eq!(j.set_limit(RLIMIT_NOFILE, [10, MAX_FDS as u64 + 1]), Err(-EPERM));
        assert_eq!(j.set_limit(LIMITS, [0, 0]), Err(-EINVAL));
        assert_eq!(j.set_limit(RLIMIT_NOFILE, [10, 20]), Ok(()));
        assert_eq!(j.set_limit(RLIMIT_NOFILE, [20, 20]), Ok(()));
        assert_eq!(j.set_limit(RLIMIT_NOFILE, [20, 21]), Err(-EPERM));
        assert_eq!(j.set_limit(0, [u64::MAX, u64::MAX]), Ok(()));
    }

    #[test]
    fn time_used_up() {
        const S: u64 = 1_000_000_000;
        let mut j = Job::new(1, 1);
        assert_eq!(j.over_cpu(u64::MAX), None, "no limit");
        j.set_limit(RLIMIT_CPU, [2, 4]).unwrap();
        assert_eq!([2 * S - 1, 2 * S, 2 * S + 1, 3 * S, 4 * S].map(|t| j.over_cpu(t)), [None, Some(SIGXCPU), None, Some(SIGXCPU), Some(SIGKILL)]);
    }

    #[test]
    fn who_is_waited_for() {
        assert_eq!(Who::from_pid(-1, 5), Who::Any);
        assert!(Who::from_pid(0, 5).is(9, 5) && !Who::from_pid(0, 5).is(9, 6));
        assert!(Who::from_pid(9, 5).is(9, 1) && !Who::from_pid(9, 5).is(8, 5));
        assert!(Who::from_pid(-7, 5).is(9, 7));
        assert_eq!(Who::from_pid(i32::MIN, 5), Who::Group(1 << 31));
        assert_eq!((stopped(19) & 0xff, stopped(19) >> 8), (0x7f, 19));
    }

    #[test]
    fn resource_use() {
        let b = rusage([3_000_045_000, 7_000_000_000], 3);
        assert_eq!((b[0], b[8], b[16], b[24], b[32]), (3, 45, 7, 0, 12));
    }
}
