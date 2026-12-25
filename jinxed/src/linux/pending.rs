//! Signals one Linux program sends another (`kill`, `tkill`, `tgkill`), a
//! child's end (SIGCHLD), a timer (SIGALRM), a broken pipe (SIGPIPE): which
//! wait for their thread or process, what each does by default, and which
//! interrupted calls start again after a handler.
//!
//! As on Linux, a signal already waiting is not queued twice, but for the
//! real-time ones: each of those arrives, in the order they were sent (while
//! there is room to remember them, `KEPT`).

use super::signal::{bit, Action, Fault, SA_RESTART, SIG_DFL, SIG_IGN, SIGKILL, SIGSTOP};

pub const SIGHUP: u32 = 1;
pub const SIGINT: u32 = 2;
pub const SIGQUIT: u32 = 3;
pub const SIGABRT: u32 = 6;
pub const SIGUSR1: u32 = 10;
pub const SIGUSR2: u32 = 12;
pub const SIGPIPE: u32 = 13;
pub const SIGXCPU: u32 = 24;
pub const SIGXFSZ: u32 = 25;
pub const SIGALRM: u32 = 14;
pub const SIGVTALRM: u32 = 26;
pub const SIGPROF: u32 = 27;
pub const SIGTERM: u32 = 15;
pub const SIGCHLD: u32 = 17;
pub const SIGCONT: u32 = 18;
pub const SIGTSTP: u32 = 20;
pub const SIGTTIN: u32 = 21;
pub const SIGTTOU: u32 = 22;
pub const SIGURG: u32 = 23;
pub const SIGWINCH: u32 = 28;

/// `si_code`: sent by `kill`, by `tkill`/`tgkill`, by jinxed itself.
pub const SI_USER: i32 = 0;
pub const SI_TKILL: i32 = -6;
pub const SI_KERNEL: i32 = 0x80;
/// `si_code` of SIGCHLD: the child exited, or a signal ended it.
pub const CLD_EXITED: i32 = 1;
pub const CLD_KILLED: i32 = 2;
/// A signal stopped it, or it goes on (`SA_NOCLDSTOP`: not told).
pub const CLD_STOPPED: i32 = 5;
pub const CLD_CONTINUED: i32 = 6;

/// What a signal does when the program asked nothing for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Default {
    /// Ends the program.
    Term,
    Ignore,
    /// Stops it until SIGCONT.
    Stop,
    /// Lets a stopped program go on.
    Cont,
}

pub fn default_of(sig: u32) -> Default {
    match sig {
        SIGCHLD | SIGURG | SIGWINCH => Default::Ignore,
        SIGSTOP | SIGTSTP | SIGTTIN | SIGTTOU => Default::Stop,
        SIGCONT => Default::Cont,
        _ => Default::Term,
    }
}

/// What happens when `sig` reaches a program with `action` for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Ignore,
    /// Its handler runs.
    Handle,
    Term,
    Stop,
    Cont,
}

pub fn effect(action: &Action, sig: u32) -> Effect {
    if sig == SIGKILL {
        return Effect::Term;
    }
    if sig == SIGSTOP {
        return Effect::Stop;
    }
    match action.handler {
        SIG_IGN => Effect::Ignore,
        SIG_DFL => match default_of(sig) {
            Default::Term => Effect::Term,
            Default::Ignore => Effect::Ignore,
            Default::Stop => Effect::Stop,
            Default::Cont => Effect::Cont,
        },
        _ => Effect::Handle,
    }
}

/// Who sent a signal and why (`siginfo`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Info {
    pub sig: u32,
    pub code: i32,
    /// The sender's process id (or the child's, for SIGCHLD).
    pub pid: u32,
    pub uid: u32,
    /// SIGCHLD: the child's exit code or the signal that ended it. Else
    /// `si_value`, what `sigqueue` gives with a signal (as 64 bits: the
    /// 32 after a `si_status` are padding).
    pub status: i64,
    /// `si_errno` (`Fault::errno`).
    pub errno: i32,
}

impl Info {
    /// One jinxed sends itself (no sender).
    pub fn kernel(sig: u32) -> Info {
        Info { sig, code: SI_KERNEL, ..Info::default() }
    }

    /// As a signal frame holds it (`si_pid` and `si_uid` where a fault's
    /// address goes).
    pub fn to_fault(&self) -> Fault {
        Fault { sig: self.sig, code: self.code, addr: self.pid as u64 | (self.uid as u64) << 32, trapno: 0, error: 0, cr2: 0, status: self.status, errno: self.errno }
    }

    /// `siginfo_t` as `rt_sigtimedwait` and `waitid` write it.
    pub fn to_bytes(&self) -> [u8; 128] {
        let mut b = [0; 128];
        b[0..4].copy_from_slice(&(self.sig as i32).to_le_bytes());
        b[4..8].copy_from_slice(&self.errno.to_le_bytes());
        b[8..12].copy_from_slice(&self.code.to_le_bytes());
        b[16..20].copy_from_slice(&self.pid.to_le_bytes());
        b[20..24].copy_from_slice(&self.uid.to_le_bytes());
        b[24..32].copy_from_slice(&self.status.to_le_bytes());
        b
    }

    /// The size of what `to_signalfd` gives.
    pub const FD_SIZE: usize = 128;

    /// `signalfd_siginfo`, as a `signalfd` reads it.
    pub fn to_signalfd(&self) -> [u8; Self::FD_SIZE] {
        let mut b = [0; Self::FD_SIZE];
        b[0..4].copy_from_slice(&self.sig.to_le_bytes());
        b[8..12].copy_from_slice(&self.code.to_le_bytes());
        b[12..16].copy_from_slice(&self.pid.to_le_bytes());
        b[16..20].copy_from_slice(&self.uid.to_le_bytes());
        // `ssi_status`, and `ssi_int` and `ssi_ptr`: one of them is meant.
        b[40..44].copy_from_slice(&self.status.to_le_bytes()[..4]);
        b[44..48].copy_from_slice(&self.status.to_le_bytes()[..4]);
        b[48..56].copy_from_slice(&self.status.to_le_bytes());
        b
    }
}

/// How many senders a thread or process remembers at once (more signals
/// still wait, without who sent them).
const KEPT: usize = 16;

/// Signals waiting for a thread, or for any thread of a process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pending {
    set: u64,
    info: [Info; KEPT],
}

impl Pending {
    pub const NONE: Pending = Pending { set: 0, info: [Info { sig: 0, code: 0, pid: 0, uid: 0, status: 0, errno: 0 }; KEPT] };

    /// The signals waiting, as a signal set.
    pub fn set(&self) -> u64 {
        self.set
    }

    /// `i` waits now (a signal already waiting stays as it was; a real-time
    /// one waits behind it).
    pub fn add(&mut self, i: Info) {
        if i.sig == 0 || i.sig > 64 || (self.set & bit(i.sig) != 0 && i.sig < RTMIN) {
            return;
        }
        self.set |= bit(i.sig);
        if let Some(e) = self.info.iter_mut().find(|e| e.sig == 0) {
            *e = i;
        }
    }

    /// The timer whose signal is `i` rings again (`uid` rings more than once): if the last one still
    /// waits, that one counts it (`si_overrun`), and tells how many.
    pub fn again(&mut self, i: &Info) -> Option<u32> {
        let e = self.info.iter_mut().find(|e| (e.sig, e.code, e.pid) == (i.sig, i.code, i.pid))?;
        e.uid = e.uid.saturating_add(i.uid).saturating_add(1).min(i32::MAX as u32);
        Some(e.uid)
    }

    /// Takes the lowest signal waiting among `from` (a signal set).
    pub fn take(&mut self, from: u64) -> Option<Info> {
        let ready = self.set & from;
        if ready == 0 {
            return None;
        }
        let sig = ready.trailing_zeros() + 1;
        let Some(k) = self.info.iter().position(|e| e.sig == sig) else {
            self.set &= !bit(sig);
            return Some(Info::kernel(sig));
        };
        let i = core::mem::take(&mut self.info[k]);
        // The rest keep their order.
        self.info[k..].rotate_left(1);
        if !self.info.iter().any(|e| e.sig == sig) {
            self.set &= !bit(sig);
        }
        Some(i)
    }

    /// Forgets the signals of `set` (now ignored, or SIGCONT and the stop
    /// signals cancelling each other).
    pub fn remove(&mut self, set: u64) {
        self.set &= !set;
        for e in self.info.iter_mut() {
            if e.sig != 0 && set & bit(e.sig) != 0 {
                *e = Info::default();
            }
        }
        // No holes: what comes next goes behind what waits.
        let mut n = 0;
        for k in 0..KEPT {
            if self.info[k].sig != 0 {
                self.info.swap(n, k);
                n += 1;
            }
        }
    }
}

/// The first real-time signal (C libraries keep two for themselves).
pub const RTMIN: u32 = 32;

/// The stop signals.
pub const STOPS: u64 = bit(SIGSTOP) | bit(SIGTSTP) | bit(SIGTTIN) | bit(SIGTTOU);

/// Calls Linux never starts again after a handler, SA_RESTART or not
/// (they wait for a time, or for signals themselves).
const NO_RESTART: [u64; 17] = [7, 23, 34, 35, 65, 69, 70, 220, 128, 130, 230, 232, 270, 271, 281, 441, 0xffff];

/// A call `nr` a signal interrupted (it returned EINTR): should it start
/// again once `action`'s handler returns?
pub fn restarts(nr: u64, action: &Action) -> bool {
    action.flags & SA_RESTART != 0 && !NO_RESTART.contains(&nr)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::signal::SA_RESTORER;

    fn from(pid: u32, sig: u32) -> Info {
        Info { sig, code: SI_USER, pid, uid: 1000, ..Info::default() }
    }

    #[test]
    fn defaults_are_linux_ones() {
        assert_eq!(default_of(SIGTERM), Default::Term);
        assert_eq!(default_of(SIGUSR1), Default::Term);
        assert_eq!(default_of(40), Default::Term);
        assert_eq!(default_of(SIGCHLD), Default::Ignore);
        assert_eq!(default_of(SIGWINCH), Default::Ignore);
        assert_eq!(default_of(SIGTSTP), Default::Stop);
        assert_eq!(default_of(SIGCONT), Default::Cont);
    }

    #[test]
    fn kill_and_stop_cannot_be_caught_or_ignored() {
        let caught = Action { handler: 0x4000, flags: SA_RESTORER, ..Action::default() };
        let ignored = Action { handler: SIG_IGN, ..Action::default() };
        assert_eq!(effect(&caught, SIGKILL), Effect::Term);
        assert_eq!(effect(&ignored, SIGKILL), Effect::Term);
        assert_eq!(effect(&ignored, SIGSTOP), Effect::Stop);
        assert_eq!(effect(&caught, SIGTERM), Effect::Handle);
        assert_eq!(effect(&ignored, SIGTERM), Effect::Ignore);
        assert_eq!(effect(&Action::default(), SIGCHLD), Effect::Ignore);
        assert_eq!(effect(&Action::default(), SIGINT), Effect::Term);
    }

    #[test]
    fn a_signal_waits_once_and_lowest_goes_first() {
        let mut p = Pending::NONE;
        p.add(from(7, SIGUSR2));
        p.add(from(8, SIGUSR1));
        p.add(from(9, SIGUSR1));
        assert_eq!(p.set(), bit(SIGUSR1) | bit(SIGUSR2));
        assert_eq!(p.take(!0), Some(from(8, SIGUSR1)), "the first sender is kept");
        assert_eq!(p.take(!bit(SIGUSR2)), None, "only from the set asked");
        assert_eq!(p.take(!0), Some(from(7, SIGUSR2)));
        assert_eq!(p.take(!0), None);
    }

    #[test]
    fn real_time_signals_queue_in_order() {
        let mut p = Pending::NONE;
        for pid in 1..=3 {
            p.add(from(pid, 40));
            p.add(from(pid, SIGUSR1));
        }
        p.add(from(9, 36));
        p.remove(bit(SIGUSR1));
        let got: std::vec::Vec<_> = core::iter::from_fn(|| p.take(!0)).map(|i| (i.sig, i.pid)).collect();
        assert_eq!(got, [(36, 9), (40, 1), (40, 2), (40, 3)]);
        assert_eq!(p, Pending::NONE);
        // Too many: those with no room are not told, nothing breaks.
        for pid in 0..100 {
            p.add(from(pid, 50));
        }
        assert_eq!(core::iter::from_fn(|| p.take(!0)).count(), KEPT);
    }

    #[test]
    fn senders_beyond_what_is_kept_still_arrive() {
        let mut p = Pending::NONE;
        for s in 34..34 + KEPT as u32 + 2 {
            p.add(from(s, s));
        }
        for s in 34..34 + KEPT as u32 {
            assert_eq!(p.take(!0).unwrap().pid, s);
        }
        assert_eq!(p.take(!0), Some(Info::kernel(34 + KEPT as u32)));
        assert_eq!(p.take(!0), Some(Info::kernel(35 + KEPT as u32)));
        p.add(from(1, 0));
        p.add(from(1, 65));
        assert_eq!(p.set(), 0, "no signal 0 or above 64");
    }

    #[test]
    fn removed_signals_free_their_sender() {
        let mut p = Pending::NONE;
        p.add(from(3, SIGTSTP));
        p.remove(STOPS);
        assert_eq!(p.set(), 0);
        p.add(from(4, SIGTSTP));
        assert_eq!(p.take(!0), Some(from(4, SIGTSTP)));
    }

    #[test]
    fn info_reads_as_linux_siginfo() {
        let i = Info { sig: SIGCHLD, code: CLD_EXITED, pid: 42, uid: 1000, status: 3, errno: 0 };
        let b = i.to_bytes();
        assert_eq!(&b[0..4], &17i32.to_le_bytes());
        assert_eq!(&b[8..12], &1i32.to_le_bytes());
        assert_eq!(&b[16..20], &42u32.to_le_bytes());
        assert_eq!(&b[20..24], &1000u32.to_le_bytes());
        assert_eq!(&b[24..28], &3i32.to_le_bytes());
        // A timer's, that rang three times before it was heard.
        let t = Info { code: -2, pid: 1, uid: 0, ..Info::kernel(40) };
        let mut p = Pending::NONE;
        assert_eq!(p.again(&t), None);
        p.add(t);
        assert_eq!((p.again(&t), p.again(&t), p.again(&Info { pid: 2, ..t })), (Some(1), Some(2), None));
        assert_eq!(p.take(u64::MAX).map(|i| i.uid), Some(2));
        let f = i.to_fault();
        assert_eq!((f.addr, f.status), (42 | 1000 << 32, 3));
    }

    #[test]
    fn only_sa_restart_handlers_restart_and_never_sleeps() {
        let r = Action { handler: 0x4000, flags: SA_RESTORER | SA_RESTART, ..Action::default() };
        let plain = Action { handler: 0x4000, flags: SA_RESTORER, ..Action::default() };
        assert!(restarts(0, &r), "read");
        assert!(restarts(61, &r), "wait4");
        assert!(!restarts(0, &plain));
        assert!(!restarts(35, &r), "nanosleep");
        assert!(!restarts(232, &r), "epoll_wait");
        assert!(!restarts(7, &r), "poll");
    }
}
