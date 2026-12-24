//! hajime, the arcane init: runs the services. Starts them (at boot, by `start`, after a crash),
//! keeps their output in /arcane/system/logs, and answers `services` and
//! `stop <service>`. The bookkeeping is `jinxed::services`.
//!
//! Everything here runs in jinxed, never interrupted by another task, mostly
//! in jsh's task (commands, restarts) and when a task ends.

use core::fmt::{self, Write};
use core::ptr::addr_of_mut;

use lang::{key, say, sayln, t, told, tr};

use jinxed::fs::{self, Path};
use jinxed::jsh::{self, RunError};
use jinxed::services::{self, After, Name, ParseError, Service, Services, Status, StopNow, MAX_SERVICES};
use jinxed::tasks::Outcome;

use crate::disk;
use crate::sched::{self, SpawnError};

/// Largest service file.
const FILE_MAX: usize = 1024;
/// A service's output is kept here and written to its log when this is
/// full, when the service ends, or a second later: never a disk write per
/// line, whatever a program prints.
const LINE_MAX: usize = 512;
/// The longest a service's output waits before it is written.
const FLUSH_MS: u64 = 1000;
/// Most service files seen in the folder.
const MAX_FILES: usize = 64;

static mut SERVICES: Services = Services::new();
static mut LINES: [([u8; LINE_MAX], usize); MAX_SERVICES] = [([0; LINE_MAX], 0); MAX_SERVICES];
/// When the oldest output kept in `LINES` must be written.
static mut FLUSH_AT: Option<u64> = None;

fn services() -> &'static mut Services {
    unsafe { &mut *addr_of_mut!(SERVICES) }
}

fn lines() -> &'static mut [([u8; LINE_MAX], usize); MAX_SERVICES] {
    unsafe { &mut *addr_of_mut!(LINES) }
}

/// Why a service could not start.
pub enum StartError {
    NoFile,
    TooBig,
    NotText,
    Bad(ParseError),
    NoProgram(RunError),
    ArgsTooLong,
    Spawn(SpawnError),
    TooMany,
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StartError::NoFile => say!(f, "no file in {}", fs::SERVICES_FOLDER),
            StartError::TooBig => say!(f, "its file is longer than {} bytes", FILE_MAX),
            StartError::NotText => f.write_str(t!("its file is not text")),
            StartError::Bad(e) => say!(f, "bad file: {}", e),
            StartError::NoProgram(RunError::NotAProgram) => f.write_str(t!("run: not a program")),
            StartError::NoProgram(RunError::Fs(_)) => f.write_str(t!("run: program not found")),
            StartError::NoProgram(RunError::Linux(e)) => say!(f, "{}: {}", "run", e.message()),
            StartError::ArgsTooLong => f.write_str(t!("run: arguments too long")),
            StartError::Spawn(SpawnError::TooMany) => f.write_str(t!("too many programs running")),
            StartError::Spawn(SpawnError::OutOfMemory) => f.write_str(t!("not enough memory")),
            StartError::Spawn(SpawnError::ReadError) => f.write_str(t!("disk error")),
            StartError::TooMany => f.write_str(t!("too many services")),
        }
    }
}

/// A path built from parts (folder, name, suffix).
fn path(folder: &str, name: &str, suffix: &str) -> Option<Path> {
    let mut buf = [0u8; fs::MAX_PATH];
    let parts = [folder, "/", name, suffix];
    let mut n = 0;
    for p in parts {
        buf.get_mut(n..n + p.len())?.copy_from_slice(p.as_bytes());
        n += p.len();
    }
    Path::from_str(core::str::from_utf8(&buf[..n]).ok()?)
}

/// Reads and checks the file of service `name`.
pub fn read(name: &Name) -> Result<Service, StartError> {
    let p = path(fs::SERVICES_FOLDER, name.as_str(), ".txt").ok_or(StartError::NoFile)?;
    let size = disk::files().info(p.as_str()).map_err(|_| StartError::NoFile)?.size;
    if size as usize > FILE_MAX {
        return Err(StartError::TooBig);
    }
    let mut buf = [0u8; FILE_MAX];
    let n = disk::files().read(p.as_str(), 0, &mut buf).map_err(|_| StartError::NoFile)?;
    let text = core::str::from_utf8(&buf[..n]).map_err(|_| StartError::NotText)?;
    services::parse(text).map_err(StartError::Bad)
}

fn start(name: Name, by_hand: bool) -> Result<u32, StartError> {
    let service = read(&name)?;
    if !services().has_room(&name) {
        return Err(StartError::TooMany);
    }
    // Only from the programs folder (or a full path): a program dropped in
    // the home folder can't take a service's place.
    let programs = Path::from_str(fs::PROGRAMS_FOLDER).unwrap_or(Path::root());
    let mut program = jsh::find_program(&programs, service.program(), disk::files()).map_err(StartError::NoProgram)?;
    if !program.set_args(service.args()) {
        return Err(StartError::ArgsTooLong);
    }
    let home = Path::from_str(fs::HOME).unwrap_or(Path::root());
    let id = sched::spawn(&program, &home, true).map_err(StartError::Spawn)?;
    let Some(i) = services().started(name, id, service.restart, sched::now_ms(), by_hand) else {
        let _ = sched::stop(id);
        return Err(StartError::TooMany);
    };
    lines()[i].1 = 0;
    note(&name, told!("started as task {}", id));
    Ok(id)
}

/// Starts the services marked `start at boot` (none in safe mode);
/// reports to `out`.
pub fn boot(out: &mut impl Write, safe: bool) {
    let files = disk::files();
    match files.info(fs::LOGS_FOLDER) {
        Ok(i) if i.kind == jfs::Kind::Folder => {}
        Ok(_) => {
            let _ = sayln!(out, "hajime: {} is not a folder: no logs", fs::LOGS_FOLDER);
        }
        Err(_) => {
            if files.make_folder(fs::LOGS_FOLDER).is_err() {
                let _ = sayln!(out, "hajime: can't make {}: no logs", fs::LOGS_FOLDER);
            }
        }
    }
    let mut names = [("", jfs::Kind::File); MAX_FILES];
    let n = disk::files().names(fs::SERVICES_FOLDER, &mut names).unwrap_or(0);
    let mut found = [None; MAX_FILES];
    for (slot, (file, _)) in found.iter_mut().zip(names[..n].iter()) {
        *slot = Name::from_file(file);
    }
    if safe {
        let _ = sayln!(out, "hajime: safe mode: no service started at boot");
        return;
    }
    let mut started = 0;
    for name in found.iter().flatten() {
        match read(name) {
            Ok(s) if !s.boot => continue,
            Err(e) => {
                let _ = sayln!(out, "{}: {}: {}", "hajime", name.as_str(), e);
                continue;
            }
            Ok(_) => {}
        }
        match start(*name, true) {
            Ok(id) => {
                started += 1;
                let _ = sayln!(out, "hajime: {} started at boot (task {})", name.as_str(), id);
            }
            Err(e) => {
                let _ = sayln!(out, "hajime: can't start {}: {}", name.as_str(), e);
                services().failed_to_start(*name);
                note(name, told!("can't start: {}", e));
            }
        }
    }
    if started == 0 {
        let _ = sayln!(out, "hajime: no service started at boot");
    }
}

/// `start <name>`
pub fn start_command(name: Name, out: &mut impl Write) {
    let _ = match services().status(&name) {
        Status::Running(id) => sayln!(out, "start: {} is already running (task {})", name.as_str(), id),
        _ => match start(name, true) {
            Ok(id) => sayln!(out, "{} started (task {})", name.as_str(), id),
            Err(e) => sayln!(out, "{}: {}: {}", "start", name.as_str(), e),
        },
    };
}

/// `stop <name>`
pub fn stop_command(name: Name, out: &mut impl Write) {
    let _ = match services().stop(&name) {
        StopNow::Task(id) => {
            let _ = sched::stop(id);
            sayln!(out, "{} stopped", name.as_str())
        }
        StopNow::Done => {
            note(&name, t!("stopped"));
            sayln!(out, "{} stopped", name.as_str())
        }
        StopNow::NotRunning => sayln!(out, "stop: {} is not running", name.as_str()),
    };
}

/// `services`: every service file and what it is doing.
pub fn list(out: &mut impl Write) {
    let mut names = [("", jfs::Kind::File); MAX_FILES];
    let n = disk::files().names(fs::SERVICES_FOLDER, &mut names).unwrap_or(0);
    let mut found = [None; MAX_FILES];
    for (slot, (file, _)) in found.iter_mut().zip(names[..n].iter()) {
        *slot = Name::from_file(file);
    }
    if found.iter().all(Option::is_none) {
        let _ = sayln!(out, "no services: add one in {}", fs::SERVICES_FOLDER);
        return;
    }
    let _ = sayln!(out, "service          state");
    for name in found.iter().flatten() {
        let file = read(name);
        let _ = write!(out, "{:<15}  ", name.as_str());
        let _ = match (services().status(name), &file) {
            (Status::Stopped, Err(e)) => write!(out, "{}", e),
            (Status::Stopped, Ok(_)) => say!(out, "stopped"),
            (Status::Running(id), _) => say!(out, "running (task {})", id),
            (Status::Ended(o), _) => write!(out, "{}", Ended(o)),
            (Status::Restarting(_), _) => say!(out, "restarting"),
            (Status::Failed, _) => say!(out, "failed (see {}/{}.txt)", fs::LOGS_FOLDER, name.as_str()),
        };
        let _ = match file {
            Ok(s) if s.boot => sayln!(out, ", at boot"),
            _ => writeln!(out),
        };
    }
}

/// The services for the settings page: name, state, at boot.
pub fn rows(out: &mut [jinxed::settings::Service]) -> usize {
    let mut names = [("", jfs::Kind::File); MAX_FILES];
    let n = disk::files().names(fs::SERVICES_FOLDER, &mut names).unwrap_or(0);
    let mut k = 0;
    for (file, _) in names[..n].iter() {
        let Some(name) = Name::from_file(file) else { continue };
        if k == out.len() {
            break;
        }
        let file = read(&name);
        let (running, state) = match services().status(&name) {
            Status::Running(_) => (true, key!("running")),
            Status::Stopped if file.is_err() => (false, key!("broken file")),
            Status::Stopped => (false, key!("stopped")),
            Status::Ended(Outcome::Exited(0)) => (false, key!("done")),
            Status::Ended(_) => (false, key!("ended")),
            Status::Restarting(_) => (true, key!("restarting")),
            Status::Failed => (false, key!("failed")),
        };
        out[k] = jinxed::settings::Service {
            name: jinxed::settings::Name::new(name.as_str()),
            running,
            at_boot: file.is_ok_and(|s| s.boot),
            state,
        };
        k += 1;
    }
    k
}

/// How a task ended, in words.
struct Ended(Outcome);

impl fmt::Display for Ended {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Outcome::Exited(0) => f.write_str(t!("done")),
            Outcome::Exited(code) => say!(f, "exited with code {}", code),
            Outcome::Crashed { name, rip, cr2 } if name == "page fault" => {
                say!(f, "crashed: page fault at {} (address {})", format_args!("{:#x}", rip), format_args!("{:#x}", cr2))
            }
            Outcome::Crashed { name, rip, .. } => say!(f, "crashed: {} at {}", tr(name), format_args!("{:#x}", rip)),
            Outcome::OutOfMemory => f.write_str(t!("ran out of memory")),
            Outcome::Stopped => f.write_str(t!("stopped")),
            Outcome::Killed(sig) => say!(f, "killed by signal {}", sig),
        }
    }
}

/// The task `id` ended. True if it was a service (then jsh says nothing:
/// its log tells).
pub fn ended(id: u32, outcome: Outcome) -> bool {
    let now = sched::now_ms();
    let Some((i, after)) = services().ended(id, outcome, now) else { return false };
    let Some(name) = services().name(i) else { return true };
    flush(i, &name);
    note(&name, format_args!("{}", Ended(outcome)));
    match after {
        After::Restart => {
            note(&name, told!("restarting in {} s", services::RESTART_DELAY_MS / 1000));
            sched::wake_jsh();
        }
        After::GiveUp => note(&name, told!("crashed {} times in a row: not restarted", services::MAX_CRASHES)),
        After::Stay => {}
    }
    true
}

/// Restarts the services whose time has come. Called by jsh's task.
pub fn poll() {
    if unsafe { FLUSH_AT }.is_some_and(|t| t <= sched::now_ms()) {
        unsafe { FLUSH_AT = None };
        for i in 0..MAX_SERVICES {
            if let Some(name) = services().name(i) {
                flush(i, &name);
            }
        }
    }
    while let Some(i) = services().due(sched::now_ms()) {
        let Some(name) = services().name(i) else { continue };
        if let Err(e) = start(name, false) {
            services().failed(i);
            note(&name, told!("can't restart: {}", e));
        }
    }
}

/// When jsh must wake to restart a service.
pub fn next_due() -> Option<u64> {
    match (services().next_due(), unsafe { FLUSH_AT }) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// True if the task `id` is a service.
pub fn is_service(id: u32) -> bool {
    services().by_task(id).is_some()
}

/// Output of the running task, if it is a service: kept for its log.
/// False if the running task is no service.
pub fn output(text: &str) -> bool {
    let Some(i) = services().by_task(sched::current_id()) else { return false };
    let Some(name) = services().name(i) else { return false };
    for &b in text.as_bytes() {
        let (buf, len) = &mut lines()[i];
        buf[*len] = b;
        *len += 1;
        if *len == LINE_MAX {
            flush(i, &name);
        }
    }
    if lines()[i].1 > 0 && unsafe { FLUSH_AT }.is_none() {
        unsafe { FLUSH_AT = Some(sched::now_ms() + FLUSH_MS) };
        sched::wake_jsh();
    }
    true
}

/// Writes what is kept of service `i`'s current line.
fn flush(i: usize, name: &Name) {
    let (buf, len) = lines()[i];
    lines()[i].1 = 0;
    if len > 0 {
        append(name, &buf[..len]);
    }
}

/// A line from jinxed in a service's log: `[12 s] started as task 3`.
fn note(name: &Name, what: impl fmt::Display) {
    if let Some(i) = (0..MAX_SERVICES).find(|&i| services().name(i) == Some(*name)) {
        flush(i, name);
    }
    let mut line = Line { buf: [0; LINE_MAX], len: 0 };
    let _ = writeln!(line, "[{} s] {}", sched::now_ms() / 1000, what);
    append(name, &line.buf[..line.len]);
}

struct Line {
    buf: [u8; LINE_MAX],
    len: usize,
}

impl Write for Line {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let n = s.len().min(LINE_MAX - 1 - self.len);
        self.buf[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

/// Adds `bytes` to the log of `name`. Past `LOG_MAX` the log becomes
/// `<name>.old.txt` (replacing the older one) and a new log starts.
/// Errors are ignored: a full disk must not stop the service.
fn append(name: &Name, bytes: &[u8]) {
    let files = disk::files();
    let (Some(log), Some(old)) =
        (path(fs::LOGS_FOLDER, name.as_str(), ".txt"), path(fs::LOGS_FOLDER, name.as_str(), ".old.txt"))
    else {
        return;
    };
    if let Ok(info) = files.info(log.as_str()) {
        if info.size as u64 + bytes.len() as u64 > services::LOG_MAX as u64 {
            let _ = files.delete(old.as_str());
            let _ = files.rename(log.as_str(), old.as_str());
        }
    }
    let _ = files.append(log.as_str(), bytes);
    disk::changed();
}
