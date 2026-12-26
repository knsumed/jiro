//! The firewall: what the user lets in from the network, and the questions
//! about it. The stack keeps everything out that arcane did not ask for (a
//! SYN, a datagram from a machine its port sent nothing to), unless the
//! listener or the port is let in; which are, jinxed says from these rules.
//!
//! What is kept out is dropped without a word, no RST and no "port
//! unreachable": who tries learns neither that a program listens nor which
//! ports are closed. Whoever has a good reason to call waits a little
//! longer for nothing; that is the price. Pings are answered.
//!
//! The rules are in `/arcane/system/firewall.txt`, where no program writes:
//!
//! ```text
//! firewall 1
//! wall on
//! allow 22
//! allow 8000 /arcane/linux/usr/bin/python3.12
//! ```
//!
//! A port alone is open to any program that listens there (`firewall allow`
//! in jsh), else to the program at that path only (the button of the
//! question). TCP and UDP are not told apart: who trusts a program with a
//! port does not mean one of them.
//!
//! shortcut: a path says which program, not what it runs or whether it is
//! still the same file; an interpreter let in lets in all its scripts, on
//! that port. When programs are signed, or have an identity, ask for that.

use core::fmt::{self, Write};

use crate::fs::{is_within, Path};
use crate::sha256::Sha256;

pub const PATH: &str = "/arcane/system/firewall.txt";
pub const FILE_MAX: usize = 4096;
const FIRST: &str = "firewall 1";
/// The rules' part of the file, the other two lines aside.
const TEXT: usize = FILE_MAX - 32;

/// What `firewall` in jsh asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    Show,
    On(bool),
    Allow(u16),
    Close(u16),
}

/// The program at `path`, in few bytes: each socket keeps whose it is.
pub fn who(path: &str) -> u64 {
    let mut h = Sha256::new();
    h.update(path.as_bytes());
    let d = h.finish();
    u64::from_le_bytes([d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]])
}

/// Can a line of the file hold `path`?
fn fits_a_line(path: &str) -> bool {
    path.starts_with('/') && !path.chars().any(char::is_control)
}

/// The switch, and what is let in: the file's lines as they are.
pub struct Rules {
    pub on: bool,
    text: [u8; TEXT],
    len: usize,
}

impl Default for Rules {
    fn default() -> Self {
        Self::new()
    }
}

impl Rules {
    /// Closed to all.
    pub const fn new() -> Rules {
        Rules { on: true, text: [0; TEXT], len: 0 }
    }

    /// Reads the file. One that is damaged, or too long to be ours, lets
    /// nothing in.
    pub fn parse(file: &[u8]) -> Rules {
        let mut r = Rules::new();
        let mut lines = core::str::from_utf8(file).unwrap_or("").split('\n');
        if file.len() > FILE_MAX || lines.next() != Some(FIRST) {
            return r;
        }
        for line in lines {
            if line == "wall off" {
                r.on = false;
            } else if let Some((port, path)) = rule(line) {
                r.allow(port, path);
            }
        }
        r
    }

    /// The file's text.
    pub fn write(&self, out: &mut impl Write) -> fmt::Result {
        write!(out, "{}\nwall {}\n{}", FIRST, if self.on { "on" } else { "off" }, self.lines())
    }

    fn lines(&self) -> &str {
        core::str::from_utf8(&self.text[..self.len]).unwrap_or("")
    }

    /// The ports let in, each with its program ("": any).
    pub fn each(&self) -> impl Iterator<Item = (u16, &str)> {
        self.lines().split('\n').filter_map(rule)
    }

    /// May others reach program `who` on `port`?
    pub fn lets_in(&self, program: u64, port: u16) -> bool {
        !self.on || self.each().any(|(p, path)| p == port && (path.is_empty() || who(path) == program))
    }

    /// Lets others in on `port`: to the program at `path`, or to any (""),
    /// which takes the place of the rules for one. False if there is no room.
    pub fn allow(&mut self, port: u16, path: &str) -> bool {
        if port == 0 || !path.is_empty() && !fits_a_line(path) {
            return false;
        }
        if self.each().any(|(p, of)| p == port && (of.is_empty() || of == path)) {
            return true;
        }
        if path.is_empty() {
            self.keep(|_, p, _| p != port);
        }
        let mut line = Line { text: &mut self.text, len: self.len };
        let sep = if path.is_empty() { "" } else { " " };
        if writeln!(line, "allow {}{}{}", port, sep, path).is_err() {
            return false;
        }
        self.len = line.len;
        true
    }

    /// Nobody is let in on `port` any more. False if nobody was.
    pub fn close(&mut self, port: u16) -> bool {
        self.keep(|_, p, _| p != port)
    }

    /// Takes the `i`th rule away.
    pub fn remove(&mut self, i: usize) -> bool {
        self.keep(|k, _, _| k != i)
    }

    /// Takes the rules for the program at `path`, or for all in it, away.
    pub fn forget(&mut self, path: &str) -> bool {
        self.keep(|_, _, of| of.is_empty() || !is_within(of, path))
    }

    /// Only the rules `f` says yes to stay. True if one went.
    fn keep(&mut self, f: impl Fn(usize, u16, &str) -> bool) -> bool {
        let (mut from, mut to, mut i) = (0, 0, 0);
        while let Some(n) = self.text[from..self.len].iter().position(|&b| b == b'\n') {
            let line = core::str::from_utf8(&self.text[from..from + n]).unwrap_or("");
            if rule(line).is_some_and(|(port, path)| f(i, port, path)) {
                self.text.copy_within(from..from + n + 1, to);
                to += n + 1;
            }
            (from, i) = (from + n + 1, i + 1);
        }
        let went = to < self.len;
        self.len = to;
        went
    }
}

/// `allow PORT` or `allow PORT PATH`.
fn rule(line: &str) -> Option<(u16, &str)> {
    let rest = line.strip_prefix("allow ")?;
    let (port, path) = match rest.split_once(' ') {
        Some((port, path)) if fits_a_line(path) => (port, path),
        Some(_) => return None,
        None => (rest, ""),
    };
    Some((port.parse().ok().filter(|&p| p != 0)?, path))
}

/// What is written goes in whole or not at all: the length is the caller's
/// to keep.
struct Line<'a> {
    text: &'a mut [u8],
    len: usize,
}

impl Write for Line<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.text.get_mut(self.len..self.len + s.len()).ok_or(fmt::Error)?.copy_from_slice(s.as_bytes());
        self.len += s.len();
        Ok(())
    }
}

/// Questions that wait for the user at once, how many one program may ask
/// between two starts, and how many are remembered so as not to be asked
/// again.
const OPEN: usize = 3;
const EACH: usize = 4;
const TOLD: usize = 64;

/// The programs that listened on a closed port and that the user was told
/// of: once for a program and a port, and few at a time whatever they do.
pub struct Questions {
    told: [(u64, u16); TOLD],
    n: usize,
    open: [Option<(u32, Path, u16)>; OPEN],
    last: u32,
}

impl Default for Questions {
    fn default() -> Self {
        Self::new()
    }
}

impl Questions {
    pub const fn new() -> Questions {
        Questions { told: [(0, 0); TOLD], n: 0, open: [const { None }; OPEN], last: 0 }
    }

    /// The program at `path` listens on `port`, which is closed: the number
    /// of the question to put to the user, if it is one to put. `waits` says
    /// whether an earlier one is still there to be answered.
    pub fn ask(&mut self, path: &Path, port: u16, waits: impl Fn(u32) -> bool) -> Option<u32> {
        for q in self.open.iter_mut().filter(|q| q.as_ref().is_some_and(|q| !waits(q.0))) {
            *q = None;
        }
        let who = who(path.as_str());
        if !fits_a_line(path.as_str()) || self.told.contains(&(who, port)) || self.told.iter().filter(|t| t.0 == who).count() >= EACH {
            return None;
        }
        let place = self.open.iter_mut().find(|q| q.is_none())?;
        self.last = self.last.wrapping_add(1);
        *place = Some((self.last, *path, port));
        self.told[self.n % TOLD] = (who, port);
        self.n = self.n.wrapping_add(1);
        Some(self.last)
    }

    /// The program at `path` is another now: it may be asked about anew.
    pub fn forget(&mut self, path: &str) {
        let who = who(path);
        self.told.iter_mut().filter(|t| t.0 == who).for_each(|t| *t = (0, 0));
    }

    /// Question `id` is answered: the program and the port it was about.
    pub fn take(&mut self, id: u32) -> Option<(Path, u16)> {
        let q = self.open.iter_mut().find(|q| q.as_ref().is_some_and(|q| q.0 == id))?.take()?;
        Some((q.1, q.2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(r: &Rules) -> String {
        let mut s = String::new();
        r.write(&mut s).unwrap();
        s
    }

    #[test]
    fn rules_are_kept_and_read_back() {
        let mut r = Rules::parse(b"");
        assert!(r.on && r.each().next().is_none() && !r.lets_in(who("/a"), 80));
        assert!(r.allow(8000, "/arcane/home/my server") && r.allow(8000, "/b") && r.allow(22, ""));
        assert!(r.allow(8000, "/b") && r.allow(22, "/b"), "there already");
        assert_eq!(text(&r), "firewall 1\nwall on\nallow 8000 /arcane/home/my server\nallow 8000 /b\nallow 22\n");
        let mut r = Rules::parse(text(&r).as_bytes());
        assert_eq!(r.each().collect::<Vec<_>>(), [(8000, "/arcane/home/my server"), (8000, "/b"), (22, "")]);
        assert!(r.lets_in(who("/b"), 8000) && r.lets_in(who("/c"), 22));
        assert!(!r.lets_in(who("/c"), 8000) && !r.lets_in(who("/b"), 8001));
        assert!(r.remove(0) && !r.remove(2));
        assert_eq!(r.each().collect::<Vec<_>>(), [(8000, "/b"), (22, "")]);
        assert!(r.allow(8000, "") && r.lets_in(who("/c"), 8000));
        assert_eq!(r.each().count(), 2, "any program: the rule for one goes");
        assert!(r.close(8000) && !r.close(8000) && !r.lets_in(who("/b"), 8000));
        r.on = false;
        assert!(r.lets_in(who("/b"), 8000));
        assert!(!Rules::parse(text(&r).as_bytes()).on);
    }

    #[test]
    fn what_is_replaced_has_no_leave() {
        let mut r = Rules::parse(b"firewall 1\nwall on\nallow 1 /p/a\nallow 2 /p/a\nallow 2 /p/ab\nallow 22\n");
        assert!(!r.forget("/p/a/x") && !r.forget("/q") && r.forget("/p/a") && !r.forget("/p/a"));
        assert_eq!(text(&r), "firewall 1\nwall on\nallow 2 /p/ab\nallow 22\n");
        assert!(r.forget("/p"), "with its folder");
        assert_eq!(text(&r), "firewall 1\nwall on\nallow 22\n");
        let (mut q, a) = (Questions::new(), Path::from_str("/p/a").unwrap());
        assert!(q.ask(&a, 1, |_| false).is_some() && q.ask(&a, 1, |_| false).is_none());
        q.forget("/p/a");
        assert!(q.ask(&a, 1, |_| false).is_some(), "it is another program");
    }

    #[test]
    fn the_doors_of_one_program_are_apart() {
        // As the camera and the microphone have it (`camera`).
        let mut r = Rules::parse(b"firewall 1\nwall on\nallow 1 /a\nallow 2 /b\n");
        let of = |r: &Rules, p: &str| [1, 2].map(|door| r.lets_in(who(p), door));
        assert_eq!((of(&r, "/a"), of(&r, "/b")), ([true, false], [false, true]));
        assert!(r.allow(2, "/a") && r.remove(0));
        assert_eq!((of(&r, "/a"), of(&r, "/b")), ([false, true], [false, true]));
        let mut q = Questions::new();
        let a = Path::from_str("/a").unwrap();
        let (see, hear) = (q.ask(&a, 1 << 8 | 1, |_| true).unwrap(), q.ask(&a, 2 << 8 | 1, |_| true).unwrap());
        assert_eq!((q.take(hear), q.take(hear), q.take(see)), (Some((a, 2 << 8 | 1)), None, Some((a, 1 << 8 | 1))));
    }

    #[test]
    fn a_bad_file_lets_nothing_in() {
        for bad in ["wall off\nallow 1", "firewall 2\nwall off\nallow 1", "firewall 1 \nwall off"] {
            let r = Rules::parse(bad.as_bytes());
            assert!(r.on && r.each().next().is_none(), "{bad:?}");
        }
        assert!(Rules::parse(b"firewall 1\nwall off\n\xff").on);
        let lines = "allow\nallow \nallow 0\nallow 65536\nallow -1\nallow 80 relative\nallow 80 /a\tb\n allow 80\nallow 80  /a\nwall offf\nallow x";
        let r = Rules::parse(format!("firewall 1\n{lines}").as_bytes());
        assert!(r.on);
        assert_eq!(r.each().collect::<Vec<_>>(), []);
        // Cut at its longest, the last rule would name another program.
        let long = format!("firewall 1\nallow 1\n{}", "x".repeat(FILE_MAX));
        assert!(Rules::parse(long.as_bytes()).each().next().is_none());
    }

    #[test]
    fn a_full_list_takes_no_more_and_no_half() {
        let mut r = Rules::new();
        let path = format!("/{}", "p".repeat(200));
        let n = (1..).take_while(|&p| r.allow(p, &path)).count();
        assert!(n > 15);
        let before = text(&r);
        assert!(before.len() <= FILE_MAX && !r.allow(9999, &path) && text(&r) == before);
        assert_eq!(text(&Rules::parse(before.as_bytes())), before);
        for bad in ["relative", "/a\nallow 1", "/a\r"] {
            assert!(!Rules::new().allow(1, bad));
        }
        assert!(!Rules::new().allow(0, ""));
    }

    #[test]
    fn questions_come_once_and_never_in_a_flood() {
        let p = |s: &str| Path::from_str(s).unwrap();
        let mut q = Questions::new();
        let one = q.ask(&p("/a"), 80, |_| true).unwrap();
        assert_eq!(q.ask(&p("/a"), 80, |_| true), None, "once for a program and a port");
        assert!(q.ask(&p("/b"), 80, |_| true).is_some() && q.ask(&p("/a"), 81, |_| true).is_some());
        assert_eq!(q.ask(&p("/c"), 80, |_| true), None, "three wait");
        assert_eq!(q.take(one), Some((p("/a"), 80)));
        assert_eq!((q.take(one), q.take(0)), (None, None));
        assert!(q.ask(&p("/c"), 80, |_| true).is_some(), "it was not told of before");
        // Nobody can answer the others any more.
        assert!(q.ask(&p("/a"), 82, |_| false).is_some() && q.ask(&p("/a"), 83, |_| false).is_some());
        assert_eq!(q.ask(&p("/a"), 84, |_| false), None, "four of one program");
        assert_eq!(q.ask(&p("/x\ny"), 1, |_| false), None);
        for i in 0..500 {
            q.ask(&p(&format!("/{i}")), 80, |_| false);
        }
        assert!(q.take(q.last).is_some());
    }
}
