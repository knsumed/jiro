//! Services: programs that jinxed starts at boot or on request, restarts
//! when they crash, and whose output goes to a log file.
//!
//! A service is one text file in /arcane/system/services, named after it:
//!
//! ```text
//! # clock.txt
//! run clock 3600
//! start at boot
//! restart on crash
//! ```
//!
//! Pure bookkeeping, tested on the host: starting tasks and writing logs is
//! done by hajime (`hajime.rs`), the arcane init, in the jinxed binary.

use core::fmt;

use crate::jsh::MAX_ARGS;
use crate::tasks::Outcome;

pub const MAX_SERVICES: usize = 16;
/// Longest service name.
pub const NAME_LEN: usize = 24;
/// Longest program name in a `run` line.
pub const PROGRAM_LEN: usize = 64;
/// How long a crashed service waits before it starts again.
pub const RESTART_DELAY_MS: u64 = 1000;
/// Crashes in a row after which a service is left alone.
pub const MAX_CRASHES: u8 = 5;
/// A service that ran this long before crashing starts counting again.
pub const CALM_MS: u64 = 60_000;
/// Past this size a log is moved to `<name>.old.txt` and a new one starts.
pub const LOG_MAX: u32 = 32 << 10;

/// A service's name: its file name without `.txt`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Name {
    buf: [u8; NAME_LEN],
    len: u8,
}

impl Name {
    pub fn new(s: &str) -> Option<Name> {
        if s.is_empty() || s.len() > NAME_LEN || !jfs::valid_name(s) || s.contains(' ') {
            return None;
        }
        let mut buf = [0; NAME_LEN];
        buf[..s.len()].copy_from_slice(s.as_bytes());
        Some(Name { buf, len: s.len() as u8 })
    }

    /// The service named by a file in the services folder (`clock.txt`).
    pub fn from_file(file: &str) -> Option<Name> {
        Name::new(file.strip_suffix(".txt")?)
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len as usize]).unwrap_or("")
    }
}

/// What a service file says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Service {
    program: [u8; PROGRAM_LEN],
    program_len: u8,
    args: [u8; MAX_ARGS],
    args_len: u8,
    /// `start at boot`
    pub boot: bool,
    /// `restart on crash`
    pub restart: bool,
}

impl Service {
    /// The program to run, as `run` would find it.
    pub fn program(&self) -> &str {
        core::str::from_utf8(&self.program[..self.program_len as usize]).unwrap_or("")
    }

    /// What follows the program on the `run` line.
    pub fn args(&self) -> &str {
        core::str::from_utf8(&self.args[..self.args_len as usize]).unwrap_or("")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseKind {
    /// A line that is none of the three.
    Unknown,
    /// No `run` line at all.
    NoRun,
    TwoRuns,
    /// The program name or its arguments are too long.
    TooLong,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseError {
    /// Counted from 1; 0 for the whole file.
    pub line: usize,
    pub kind: ParseKind,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            ParseKind::NoRun => f.write_str(lang::t!("no run line")),
            ParseKind::Unknown => lang::say!(f, "line {}: not run, start at boot or restart on crash", self.line),
            ParseKind::TwoRuns => lang::say!(f, "line {}: a second run line", self.line),
            ParseKind::TooLong => lang::say!(f, "line {}: too long", self.line),
        }
    }
}

/// Reads a service file. Blank lines and lines starting with `#` are notes.
pub fn parse(text: &str) -> Result<Service, ParseError> {
    let mut s = Service {
        program: [0; PROGRAM_LEN],
        program_len: 0,
        args: [0; MAX_ARGS],
        args_len: 0,
        boot: false,
        restart: false,
    };
    let mut has_run = false;
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim();
        let at = |kind| ParseError { line: n + 1, kind };
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut words = line.split_whitespace();
        match (words.next(), words.next(), words.next(), words.next()) {
            (Some("start"), Some("at"), Some("boot"), None) => s.boot = true,
            (Some("restart"), Some("on"), Some("crash"), None) => s.restart = true,
            (Some("run"), Some(program), ..) => {
                if has_run {
                    return Err(at(ParseKind::TwoRuns));
                }
                has_run = true;
                let args = line[3..].trim_start()[program.len()..].trim_start();
                if program.len() > PROGRAM_LEN || args.len() > MAX_ARGS {
                    return Err(at(ParseKind::TooLong));
                }
                s.program[..program.len()].copy_from_slice(program.as_bytes());
                s.program_len = program.len() as u8;
                s.args[..args.len()].copy_from_slice(args.as_bytes());
                s.args_len = args.len() as u8;
            }
            _ => return Err(at(ParseKind::Unknown)),
        }
    }
    if !has_run {
        return Err(ParseError { line: 0, kind: ParseKind::NoRun });
    }
    Ok(s)
}

/// What a service is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Never started, or stopped by the user.
    Stopped,
    /// Running as the task with this id.
    Running(u32),
    /// Its program ended by itself.
    Ended(Outcome),
    /// Crashed; starts again at this time (ms since boot).
    Restarting(u64),
    /// Crashed too often, or could not be started again.
    Failed,
}

/// What happens after a service's task ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum After {
    /// It starts again in `RESTART_DELAY_MS`.
    Restart,
    /// It crashed `MAX_CRASHES` times in a row: it stays down.
    GiveUp,
    /// Nothing: it ended or was stopped.
    Stay,
}

/// What `stop` on a service has to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopNow {
    /// Stop this task; `ended` records the rest.
    Task(u32),
    /// It was waiting to restart: it won't.
    Done,
    NotRunning,
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    name: Name,
    status: Status,
    restart: bool,
    crashes: u8,
    /// When it last started.
    since: u64,
}

/// The services jinxed knows about since boot.
pub struct Services {
    entries: [Option<Entry>; MAX_SERVICES],
}

impl Default for Services {
    fn default() -> Self {
        Services::new()
    }
}

impl Services {
    pub const fn new() -> Services {
        Services { entries: [None; MAX_SERVICES] }
    }

    fn find(&self, name: &Name) -> Option<usize> {
        self.entries.iter().position(|e| e.is_some_and(|e| e.name == *name))
    }

    pub fn status(&self, name: &Name) -> Status {
        self.find(name).and_then(|i| self.entries[i]).map_or(Status::Stopped, |e| e.status)
    }

    pub fn name(&self, i: usize) -> Option<Name> {
        self.entries[i].map(|e| e.name)
    }

    /// Records that `name` now runs as `task`. `by_hand`: started by the
    /// user (or at boot), so its count of crashes starts again. `None` if
    /// all entries hold running services.
    pub fn started(&mut self, name: Name, task: u32, restart: bool, now: u64, by_hand: bool) -> Option<usize> {
        let i = self.find(&name).or_else(|| self.entries.iter().position(|e| e.is_none())).or_else(|| {
            self.entries.iter().position(|e| {
                e.is_some_and(|e| matches!(e.status, Status::Stopped | Status::Ended(_) | Status::Failed))
            })
        })?;
        let crashes = match self.entries[i] {
            Some(e) if e.name == name && !by_hand => e.crashes,
            _ => 0,
        };
        self.entries[i] = Some(Entry { name, status: Status::Running(task), restart, crashes, since: now });
        Some(i)
    }

    /// True if `started` would find an entry for `name`.
    pub fn has_room(&self, name: &Name) -> bool {
        self.find(name).is_some()
            || self.entries.iter().any(|e| match e {
                None => true,
                Some(e) => matches!(e.status, Status::Stopped | Status::Ended(_) | Status::Failed),
            })
    }

    /// The service whose task has this id.
    pub fn by_task(&self, task: u32) -> Option<usize> {
        self.entries.iter().position(|e| e.is_some_and(|e| e.status == Status::Running(task)))
    }

    /// The task `task` ended with `outcome`. `None` if it was no service.
    pub fn ended(&mut self, task: u32, outcome: Outcome, now: u64) -> Option<(usize, After)> {
        let i = self.by_task(task)?;
        let e = self.entries[i].as_mut()?;
        let after = match outcome {
            Outcome::Crashed { .. } | Outcome::OutOfMemory if e.restart => {
                let calm = now.saturating_sub(e.since) >= CALM_MS;
                e.crashes = if calm { 1 } else { e.crashes.saturating_add(1) };
                if e.crashes >= MAX_CRASHES {
                    e.status = Status::Failed;
                    After::GiveUp
                } else {
                    e.status = Status::Restarting(now + RESTART_DELAY_MS);
                    After::Restart
                }
            }
            Outcome::Stopped => {
                e.status = Status::Stopped;
                After::Stay
            }
            o => {
                e.status = Status::Ended(o);
                After::Stay
            }
        };
        Some((i, after))
    }

    /// A service whose restart time has come. It counts as stopped until
    /// it is `started` again (or `failed`, if it can't be).
    pub fn due(&mut self, now: u64) -> Option<usize> {
        let i = self.entries.iter().position(|e| matches!(e, Some(e) if matches!(e.status, Status::Restarting(at) if at <= now)))?;
        if let Some(e) = self.entries[i].as_mut() {
            e.status = Status::Stopped;
        }
        Some(i)
    }

    /// The next restart time, if a service waits for one.
    pub fn next_due(&self) -> Option<u64> {
        self.entries
            .iter()
            .filter_map(|e| match e {
                Some(Entry { status: Status::Restarting(at), .. }) => Some(*at),
                _ => None,
            })
            .min()
    }

    /// `name` could not be started: it shows as failed.
    pub fn failed_to_start(&mut self, name: Name) {
        if let Some(i) = self.find(&name).or_else(|| self.entries.iter().position(|e| e.is_none())) {
            self.entries[i] = Some(Entry { name, status: Status::Failed, restart: false, crashes: 0, since: 0 });
        }
    }

    /// The service at `i` could not be started again.
    pub fn failed(&mut self, i: usize) {
        if let Some(e) = self.entries[i].as_mut() {
            e.status = Status::Failed;
        }
    }

    pub fn stop(&mut self, name: &Name) -> StopNow {
        let Some(e) = self.find(name).and_then(|i| self.entries[i].as_mut()) else { return StopNow::NotRunning };
        match e.status {
            Status::Running(task) => StopNow::Task(task),
            Status::Restarting(_) => {
                e.status = Status::Stopped;
                StopNow::Done
            }
            _ => StopNow::NotRunning,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CRASH: Outcome = Outcome::Crashed { name: "divide error", rip: 0, cr2: 0 };

    fn name(s: &str) -> Name {
        Name::new(s).unwrap()
    }

    #[test]
    fn a_full_service_file() {
        let s = parse("# my clock\n\nrun clock  3600 extra\n  start at boot\nrestart   on crash\n").unwrap();
        assert_eq!(s.program(), "clock");
        assert_eq!(s.args(), "3600 extra");
        assert!(s.boot && s.restart);
        let s = parse("run hello").unwrap();
        assert_eq!((s.program(), s.args(), s.boot, s.restart), ("hello", "", false, false));
    }

    #[test]
    fn bad_service_files() {
        let err = |t: &str| parse(t).unwrap_err();
        assert_eq!(err("run a\nfly away\n"), ParseError { line: 2, kind: ParseKind::Unknown });
        assert_eq!(err("run\n"), ParseError { line: 1, kind: ParseKind::Unknown });
        assert_eq!(err("start at boot now\nrun a"), ParseError { line: 1, kind: ParseKind::Unknown });
        assert_eq!(err("# nothing\n"), ParseError { line: 0, kind: ParseKind::NoRun });
        assert_eq!(err("run a\nrun b\n"), ParseError { line: 2, kind: ParseKind::TwoRuns });
        let long = format!("run a {}", "x".repeat(MAX_ARGS + 1));
        assert_eq!(err(&long), ParseError { line: 1, kind: ParseKind::TooLong });
        assert_eq!(err("run a\nfly").to_string(), "line 2: not run, start at boot or restart on crash");
        assert_eq!(err("").to_string(), "no run line");
    }

    #[test]
    fn names() {
        assert_eq!(Name::from_file("clock.txt").unwrap().as_str(), "clock");
        assert!(Name::from_file("clock").is_none());
        assert!(Name::new("").is_none());
        assert!(Name::new("a/b").is_none());
        assert!(Name::new("a b").is_none());
        assert!(Name::new(&"x".repeat(NAME_LEN + 1)).is_none());
    }

    #[test]
    fn a_crash_restarts_after_a_delay() {
        let mut s = Services::new();
        let i = s.started(name("clock"), 3, true, 1000, true).unwrap();
        assert_eq!(s.ended(3, CRASH, 2000), Some((i, After::Restart)));
        assert_eq!(s.status(&name("clock")), Status::Restarting(3000));
        assert_eq!(s.next_due(), Some(3000));
        assert_eq!(s.due(2999), None);
        assert_eq!(s.due(3000), Some(i));
        assert_eq!(s.due(3000), None, "once");
        assert_eq!(s.next_due(), None);
        s.started(name("clock"), 4, true, 3000, false).unwrap();
        assert_eq!(s.status(&name("clock")), Status::Running(4));
    }

    #[test]
    fn five_quick_crashes_and_it_stays_down() {
        let mut s = Services::new();
        let mut now = 0;
        for task in 1..=5u32 {
            s.started(name("bad"), task, true, now, task == 1).unwrap();
            now += 10;
            let after = s.ended(task, CRASH, now).unwrap().1;
            assert_eq!(after, if task < 5 { After::Restart } else { After::GiveUp });
            now += RESTART_DELAY_MS;
            if task < 5 {
                assert!(s.due(now).is_some());
            }
        }
        assert_eq!(s.status(&name("bad")), Status::Failed);
        assert_eq!(s.next_due(), None);
        // Started by hand: it gets five more tries.
        s.started(name("bad"), 9, true, now, true).unwrap();
        assert_eq!(s.ended(9, CRASH, now + 1).unwrap().1, After::Restart);
    }

    #[test]
    fn a_long_run_forgets_old_crashes() {
        let mut s = Services::new();
        s.started(name("x"), 1, true, 0, true);
        for task in 2..=5u32 {
            s.ended(task - 1, CRASH, 1);
            s.due(u64::MAX);
            s.started(name("x"), task, true, 2, false);
        }
        assert_eq!(s.ended(5, CRASH, 2 + CALM_MS).unwrap().1, After::Restart, "ran a minute: counts from 1");
    }

    #[test]
    fn only_crashes_restart() {
        let mut s = Services::new();
        s.started(name("a"), 1, true, 0, true);
        assert_eq!(s.ended(1, Outcome::Exited(3), 5).unwrap().1, After::Stay);
        assert_eq!(s.status(&name("a")), Status::Ended(Outcome::Exited(3)));
        s.started(name("a"), 2, true, 0, true);
        assert_eq!(s.ended(2, Outcome::Stopped, 5).unwrap().1, After::Stay);
        assert_eq!(s.status(&name("a")), Status::Stopped);
        s.started(name("b"), 3, false, 0, true);
        assert_eq!(s.ended(3, CRASH, 5).unwrap().1, After::Stay, "no restart on crash line");
        assert_eq!(s.ended(77, CRASH, 5), None, "not a service");
    }

    #[test]
    fn stopping() {
        let mut s = Services::new();
        assert_eq!(s.stop(&name("a")), StopNow::NotRunning);
        s.started(name("a"), 1, true, 0, true);
        assert_eq!(s.stop(&name("a")), StopNow::Task(1));
        s.ended(1, CRASH, 0);
        assert_eq!(s.stop(&name("a")), StopNow::Done, "waiting to restart");
        assert_eq!(s.due(u64::MAX), None, "and it won't");
        assert_eq!(s.status(&name("a")), Status::Stopped);
        s.failed_to_start(name("b"));
        assert_eq!(s.status(&name("b")), Status::Failed);
        assert_eq!(s.stop(&name("b")), StopNow::NotRunning);
    }

    #[test]
    fn the_table_keeps_running_services() {
        let mut s = Services::new();
        for k in 0..MAX_SERVICES {
            assert!(s.started(name(&format!("s{}", k)), k as u32 + 1, false, 0, true).is_some());
        }
        assert!(!s.has_room(&name("more")));
        assert!(s.has_room(&name("s3")), "a known one keeps its entry");
        assert!(s.started(name("more"), 99, false, 0, true).is_none(), "all running");
        s.ended(1, Outcome::Exited(0), 0);
        let i = s.started(name("more"), 99, false, 0, true).unwrap();
        assert_eq!(s.name(i), Some(name("more")), "took the entry of an ended one");
        assert_eq!(s.by_task(99), Some(i));
    }
}
