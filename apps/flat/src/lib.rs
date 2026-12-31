//! flat: installs Flatpak applications from Flathub, signatures checked,
//! into /arcane/flat, and runs them.
//!
//! - `run flat find TEXT`: the applications with TEXT in their name.
//! - `run flat install ID`: an application and the runtime it needs; again
//!   for its newer version.
//! - `run flat run ID [ARGUMENTS]`: starts it (`run.rs`); `run flat run
//!   mousepad` will do.
//! - `run flat update`: all that is installed, to its newest version.
//! - `run flat list`, `run flat remove ID`.
//! - `run flat open NAME [FILE]`: starts what `NAME` is in the arcane menu
//!   (`menu.rs`), which lists what is installed.
//!
//! The window of `store` has it do the work: `flat job ...` says how it goes
//! in a file (`JOB`), `flat refresh` and `flat icons` get what it shows
//! (`catalogue.rs`).
//!
//! The repository and its keys are in /arcane/system/flathub.flatpakrepo,
//! Flathub's own file.
//!
//! Tests run on the host:
//! `cd apps && cargo test -p flat --target x86_64-unknown-linux-gnu`
//! (`-- --ignored` installs a real application and its runtime).
#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use jinxed::launchers::BROWSER;
use lang::{t, text};

use jrt::net::{self, Conn};
use jrt::sys;

pub mod catalogue;
mod gv;
pub mod menu;
mod pgp;
pub mod repo;
pub mod run;
#[cfg(test)]
mod tests;
pub mod wants;
mod xz;

const REPO: &str = "/arcane/system/flathub.flatpakrepo";
/// How a job goes: `doing WHAT`, `done` or `failed WHY`, then how much of
/// it is done, in percent.
pub const JOB: &str = "/arcane/flat/job";
/// The most the head of an answer may take.
const HEAD: usize = 16 << 10;

pub fn main(args: &str) -> i64 {
    let mut words: Vec<_> = args.split_whitespace().collect();
    let job = words.first() == Some(&"job");
    if job {
        words.remove(0);
    }
    let mut arcane = Arcane::new();
    arcane.job = job.then_some((String::new(), 0, 0));
    let done = match words[..] {
        // Two would write and delete the same files.
        ["install" | "remove" | "update" | "refresh", ..] if !sys::alone() => Err(t!("flat is already at work").into()),
        _ => work(&mut arcane, &words, args),
    };
    let done = done.map_err(|e| lang::tr(&e).into());
    arcane.tell(&done.as_ref().map_or_else(|e: &String| format!("failed {e}"), |()| "done".into()), 100);
    match done {
        Ok(()) => 0,
        Err(e) => {
            if !job {
                jrt::println!("{}", text!("flat: {}", e));
            }
            1
        }
    }
}

fn is_link(a: &str) -> bool {
    ["https://", "http://"].iter().any(|s| a.get(..s.len()).is_some_and(|b| b.eq_ignore_ascii_case(s)))
}

fn work(arcane: &mut Arcane, words: &[&str], args: &str) -> Result<(), String> {
    match words[..] {
        ["list"] => {
            repo::list(arcane);
            Ok(())
        }
        [how @ ("run" | "open"), id, ref rest @ ..] => {
            // A file's name may have spaces: then it is all there is.
            let line = args.trim_start()[how.len()..].trim_start()[id.len()..].trim();
            // A link is never a file: `https://a/../../b` would name one.
            let full = |a: &str| sys::file_size(a).filter(|_| !is_link(a)).and_then(|_| sys::full_path(a));
            let whole = [line];
            let rest = if !line.is_empty() && full(line).is_some() { &whole[..] } else { rest };
            // What opens links and web pages may not be here yet.
            if how == "open" && id == BROWSER && menu::owner(arcane, id).is_none() {
                return sys::spawn("/arcane/system/programs/store.jx", id).map(drop).ok_or_else(|| t!("it could not start").into());
            }
            let plan = if how == "run" {
                run::plan(arcane, id, rest, &full)
            } else {
                run::plan_open(arcane, id, Some(line).filter(|l| !l.is_empty()), &full)
            };
            match run::start(&plan?) {
                Some(code) => sys::exit(code),
                // jinxed keeps such a file from it; or something else is wrong.
                None if rest.iter().any(|a| full(a).is_some_and(|p| p.starts_with(run::STICKS))) => Err(t!("it could not start: if the file is on Windows' partition, copy it to your folder first").into()),
                None => Err(t!("it could not start").into()),
            }
        }
        ["remove", id] => repo::remove(arcane, id),
        ["find", what] => arcane.remote().and_then(|keys| repo::find(arcane, &keys, what)),
        ["install", id] => arcane.remote().and_then(|keys| repo::install(arcane, &keys, id, None)),
        ["install", id, shown] => arcane.remote().and_then(|keys| repo::install(arcane, &keys, id, Some(shown))),
        ["update"] => arcane.remote().and_then(|keys| repo::update(arcane, &keys)),
        ["refresh"] => arcane.remote().and_then(|keys| catalogue::refresh(arcane, &keys)),
        ["icons", ref ids @ ..] => arcane.remote().and_then(|_| catalogue::icons(arcane, ids)),
        _ => Err(t!("usage: run flat find TEXT, run flat install ID, run flat run ID, run flat update, run flat list, run flat remove ID").into()),
    }
}

/// arcane itself, and the repository's site.
pub struct Arcane {
    host: String,
    port: u16,
    /// The repository's folder on the site, with a `/` at its end.
    base: String,
    /// Kept from one download to the next.
    conn: Option<Conn>,
    /// A job for `store`: what `JOB` says, how much of it is done, and when
    /// that was written.
    job: Option<(String, u64, u64)>,
    /// What of the download came before this file, and the size of it all.
    at: (u64, u64),
}

/// Why a download failed, and whether to try again.
struct Failed(String, bool);

impl From<i64> for Failed {
    fn from(code: i64) -> Failed {
        let again = matches!(code, net::CLOSED | net::TIMED_OUT | net::REFUSED | net::NOT_FOUND | net::BUSY);
        Failed(net::error_text(code).into(), again)
    }
}

impl Arcane {
    pub fn new() -> Arcane {
        Arcane { host: String::new(), port: 443, base: String::new(), conn: None, job: None, at: (0, 0) }
    }

    /// Writes how the job goes.
    fn tell(&mut self, what: &str, percent: u64) {
        if let Some((said, part, when)) = &mut self.job {
            (*said, *part, *when) = (what.into(), percent, sys::time_ms());
            let _ = sys::make_folder(repo::FLAT); // not there before the first job
            sys::write_file(JOB, format!("{what}\n{percent}\n").as_bytes());
        }
    }

    /// `n` bytes of a file of `size` came.
    fn came(&mut self, n: usize, size: usize) {
        let (before, all) = match self.at {
            // How much there is to come was not said: a large file counts.
            (_, 0) if size > 1 << 20 => (0, size as u64),
            at => at,
        };
        let percent = (((before + n as u64) * 100).checked_div(all).unwrap_or(0)).min(99);
        if let Some((said, part, when)) = &self.job {
            // Each time is a write to the disk.
            if percent > *part && sys::time_ms() - when > 500 {
                self.tell(&said.clone(), percent);
            }
        }
    }

    fn remote(&mut self) -> Result<Vec<pgp::Key>, String> {
        let bad = || text!("{} is missing or damaged", REPO);
        let mut text = Vec::new();
        sys::read_file(REPO, &mut text);
        let (url, keys) = core::str::from_utf8(&text).ok().and_then(repo::remote).ok_or_else(bad)?;
        let (site, base) = url.strip_prefix("https://").and_then(|u| u.split_once('/')).ok_or_else(bad)?;
        let (host, port) = site.split_once(':').unwrap_or((site, "443"));
        (self.host, self.port) = (host.into(), port.parse().map_err(|_| bad())?);
        self.base = format!("/{}/", base.trim_end_matches('/'));
        Ok(keys)
    }

    fn ask(&mut self, path: &str, max: usize) -> Result<Option<Vec<u8>>, Failed> {
        let conn = match self.conn.take() {
            Some(c) => c,
            None => net::connect(&self.host, self.port, true)?,
        };
        let ask = format!("GET {}{path} HTTP/1.1\r\nHost: {}\r\nUser-Agent: arcane-flat\r\n\r\n", self.base, self.host);
        conn.send(ask.as_bytes())?;
        let mut piece = alloc::vec![0; HEAD];
        let mut got = Vec::new();
        let end = loop {
            if let Some(i) = got.windows(4).position(|w| w == b"\r\n\r\n") {
                break i;
            }
            let n = conn.receive(&mut piece)?;
            if n == 0 || got.len() > HEAD {
                return Err(net::CLOSED.into());
            }
            got.extend_from_slice(&piece[..n]);
        };
        let head = answer(&got[..end]).ok_or(Failed(t!("the site's answer makes no sense").into(), false))?;
        if head.size > max {
            return Err(Failed(text!("a file of {} MB is too large for flat", head.size / 1_000_000), false));
        }
        let mut body = Vec::with_capacity(head.size);
        body.extend_from_slice(&got[end + 4..]);
        while body.len() < head.size {
            let n = conn.receive(&mut piece)?;
            if n == 0 {
                return Err(net::CLOSED.into());
            }
            body.extend_from_slice(&piece[..n]);
            self.came(body.len(), head.size);
        }
        body.truncate(head.size);
        if head.keep {
            self.conn = Some(conn);
        }
        match head.status {
            200 => Ok(Some(body)),
            404 => Ok(None),
            s => Err(Failed(text!("the site answered {} for {}", s, path), s >= 500 || s == 429)),
        }
    }
}

#[derive(Debug, PartialEq)]
struct Answer {
    status: u16,
    size: usize,
    /// The connection can be used again.
    keep: bool,
}

/// An answer's head. It must say how long the body is, as for any file.
fn answer(head: &[u8]) -> Option<Answer> {
    let mut lines = core::str::from_utf8(head).ok()?.split("\r\n");
    let (version, rest) = lines.next()?.split_once(' ')?;
    let mut a = Answer { status: rest.get(..3)?.parse().ok()?, size: usize::MAX, keep: version == "HTTP/1.1" };
    for (name, value) in lines.filter_map(|l| l.split_once(':')) {
        if name.eq_ignore_ascii_case("content-length") {
            a.size = value.trim().parse().ok()?;
        } else if name.eq_ignore_ascii_case("connection") && value.trim().eq_ignore_ascii_case("close") {
            a.keep = false;
        }
    }
    (a.size != usize::MAX).then_some(a)
}

impl repo::Host for Arcane {
    fn get(&mut self, path: &str, max: usize) -> Result<Option<Vec<u8>>, String> {
        let mut tries = 0;
        loop {
            match self.ask(path, max) {
                Ok(b) => return Ok(b),
                Err(Failed(_, true)) if tries < 5 => {
                    // The first may only be an old connection that ended.
                    sys::sleep(tries * 2000);
                    tries += 1;
                }
                Err(Failed(why, _)) => return Err(format!("{}: {why}", self.host)),
            }
        }
    }

    fn read(&mut self, path: &str) -> Option<Vec<u8>> {
        let mut b = Vec::new();
        sys::read_file(path, &mut b).then_some(b)
    }

    fn list(&mut self, folder: &str) -> Option<Vec<String>> {
        sys::list(folder)
    }

    fn write(&mut self, path: &str, data: &[u8]) -> bool {
        sys::write_file(path, data)
    }

    fn append(&mut self, path: &str, data: &[u8]) -> Result<(), i64> {
        sys::append(path, data)
    }

    fn make_folder(&mut self, path: &str) -> Result<(), i64> {
        sys::make_folder(path)
    }

    fn make_link(&mut self, path: &str, to: &str) -> Result<(), i64> {
        sys::make_link(path, to)
    }

    fn delete(&mut self, path: &str) -> Result<(), i64> {
        sys::delete(path)
    }

    fn say(&mut self, line: &str) {
        if self.job.is_none() {
            jrt::println!("{}", line);
        } else if !line.starts_with(' ') {
            self.tell(&format!("doing {line}"), 0);
        }
    }

    fn at(&mut self, got: u64, size: u64) {
        self.at = (got, size);
    }

    fn unused(&mut self, folder: &str) -> bool {
        sys::unused(folder)
    }
}
