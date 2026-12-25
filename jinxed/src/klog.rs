//! jinxed's own messages, kept in memory that a restart does not clear: after
//! a panic, or a stop without a word, the next start has them. Two halves, each
//! with one start's lines: a header, then a ring of text.
//!
//! What is kept may be shown to others (`report`), so nothing personal goes
//! in: `scrub` takes out names of files, addresses and what is quoted.

use core::fmt::Write;

/// What a half takes, its header first.
pub const HALF: usize = 64 << 10;
const HEAD: usize = 64;
const ROOM: usize = HALF - HEAD;
const MAGIC: u64 = 0x474F_4C4E_4143_5241; // "ARCANLOG"
/// The longest line kept.
pub const LINE: usize = 240;

/// How a start ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// It did not say: it goes on, or it stopped without a word.
    None = 1,
    Panic = 2,
    /// Turned off or restarted, or its lines were read since.
    Clean = 3,
}

/// A half's header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Head {
    /// Which start this is, of those that memory has seen.
    pub start: u64,
    /// Bytes written in all; the ring has the last `ROOM`.
    pub written: u64,
    pub end: End,
}

impl Head {
    /// Told from what else was in the memory, or from bits that faded.
    fn check(&self) -> u64 {
        [self.start, self.written, self.end as u64]
            .iter()
            .fold(MAGIC, |h, v| (h ^ v).wrapping_mul(0x0000_0100_0000_01B3).rotate_left(29))
    }

    pub fn read(half: &[u8; HALF]) -> Option<Head> {
        let u = |at: usize| u64::from_le_bytes(half[at..at + 8].try_into().unwrap());
        let end = match u(24) {
            1 => End::None,
            2 => End::Panic,
            3 => End::Clean,
            _ => return None,
        };
        let h = Head { start: u(8), written: u(16), end };
        (u(0) == MAGIC && u(32) == h.check()).then_some(h)
    }

    pub fn write(&self, half: &mut [u8; HALF]) {
        for (i, v) in [MAGIC, self.start, self.written, self.end as u64, self.check()].into_iter().enumerate() {
            half[8 * i..8 * i + 8].copy_from_slice(&v.to_le_bytes());
        }
    }

    /// Where in a half the next byte goes.
    pub fn place(&self) -> usize {
        HEAD + (self.written % ROOM as u64) as usize
    }

    /// Adds `text` to `half`, and says so there.
    pub fn add(&mut self, half: &mut [u8; HALF], text: &[u8]) {
        for &b in text {
            half[self.place()] = b;
            self.written += 1;
        }
        self.write(half);
    }

    /// The lines of `half`, the oldest first (of what the ring still has).
    pub fn lines(&self, half: &[u8; HALF], mut f: impl FnMut(&str)) {
        let from = self.written.saturating_sub(ROOM as u64);
        let mut line = [0u8; LINE];
        let mut n = 0;
        // The ring starts in the middle of a line.
        let mut whole = from == 0;
        for at in from..self.written {
            match half[HEAD + (at % ROOM as u64) as usize] {
                b'\n' => {
                    if core::mem::replace(&mut whole, true) {
                        f(core::str::from_utf8(&line[..n]).unwrap_or(""));
                    }
                    n = 0;
                }
                // Memory may have faded: never anything but text.
                b if n < LINE => {
                    line[n] = if (b' '..=b'~').contains(&b) { b } else { b'?' };
                    n += 1;
                }
                _ => {}
            }
        }
        if n > 0 && whole {
            f(core::str::from_utf8(&line[..n]).unwrap_or(""));
        }
    }
}

/// Which half a new start writes in: not the one the last start did. And that
/// one, if there is one.
pub fn next(a: Option<Head>, b: Option<Head>) -> (usize, Option<usize>, u64) {
    let start = |h: Option<Head>| h.map_or(0, |h| h.start);
    let last = match (a, b) {
        (None, None) => None,
        _ => Some((start(b) > start(a)) as usize),
    };
    (last.map_or(0, |l| 1 - l), last, start(a).max(start(b)).wrapping_add(1).max(1))
}

/// Text that comes in pieces, made into lines worth keeping.
pub struct Lines {
    buf: [u8; LINE],
    n: usize,
}

impl Lines {
    pub const NEW: Lines = Lines { buf: [0; LINE], n: 0 };

    /// `f` with each line that `s` ends, without its newline.
    pub fn feed(&mut self, s: &str, mut f: impl FnMut(&str)) {
        for c in s.chars() {
            match c {
                '\n' => {
                    let line = core::str::from_utf8(&self.buf[..self.n]).unwrap_or("");
                    if keep(line) {
                        f(line);
                    }
                    self.n = 0;
                }
                '\r' => {}
                c if self.n < LINE => {
                    self.buf[self.n] = if (' '..='~').contains(&c) { c as u8 } else { b'?' };
                    self.n += 1;
                }
                _ => {}
            }
        }
    }
}

/// What starts the messages that say what somebody does, or where they are.
const PRIVATE: [&str; 9] =
    ["login:", "notification:", "installer:", "settings:", "region:", "wallpaper:", "time zone:", "hajime:", "clock:"];

fn keep(line: &str) -> bool {
    !line.trim().is_empty() && !PRIVATE.iter().any(|p| line.starts_with(p))
}

/// Writes `line` without what is somebody's: a path, and all after it (names
/// have spaces); what is between quotes; network addresses; mail addresses.
pub fn scrub(line: &str, out: &mut dyn Write) -> core::fmt::Result {
    let mut quoted = false;
    for (i, word) in line.split(' ').enumerate() {
        if i > 0 && !quoted {
            out.write_char(' ')?;
        }
        if quoted || word.contains('"') {
            if !quoted {
                out.write_str(&word[..word.find('"').unwrap_or(0)])?;
                out.write_str("<text>")?;
            }
            quoted ^= word.matches('"').count() % 2 == 1;
            continue;
        }
        if is_path(word) {
            return out.write_str("<path>");
        }
        let bare = word.trim_matches(|c: char| matches!(c, ',' | ';' | '.' | '(' | ')' | '[' | ']'));
        match address(bare.split_once('/').map_or(bare, |(a, _)| a)) {
            Some(what) => {
                let at = word.find(bare).unwrap_or(0);
                write!(out, "{}<{}>{}", &word[..at], what, &word[at + bare.len()..])?;
            }
            None => out.write_str(word)?,
        }
    }
    Ok(())
}

fn is_path(word: &str) -> bool {
    word.contains("/arcane") || word.contains('\\') || word.find('/').is_some_and(|at| {
        // "=/x", "(/x": but not "I/O", "src/main.rs:12".
        !word[..at].ends_with(|c: char| c.is_ascii_alphanumeric()) && word.len() > at + 1
    })
}

fn address(w: &str) -> Option<&'static str> {
    let hex = |s: &str, most: usize| s.len() <= most && s.bytes().all(|b| b.is_ascii_hexdigit());
    if w.contains('@') && w.contains('.') {
        return Some("mail");
    }
    if [':', '-'].iter().any(|&c| w.split(c).count() == 6 && w.split(c).all(|p| p.len() == 2 && hex(p, 2))) {
        return Some("mac");
    }
    let v4 = w.split_once(':').map_or(w, |(a, _)| a);
    if v4.split('.').count() == 4 && v4.split('.').all(|p| p.parse::<u8>().is_ok()) {
        return Some("ip");
    }
    if (w.contains("::") || w.split(':').count() > 3) && w.split(':').all(|p| hex(p, 4)) {
        return Some("ip");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn half() -> Box<[u8; HALF]> {
        vec![0u8; HALF].into_boxed_slice().try_into().unwrap()
    }

    fn lines(h: Head, half: &[u8; HALF]) -> Vec<String> {
        let mut v = Vec::new();
        h.lines(half, |l| v.push(l.to_string()));
        v
    }

    #[test]
    fn what_was_written_is_read_after_a_restart() {
        let mut m = half();
        assert_eq!(Head::read(&m), None);
        let mut h = Head { start: 1, written: 0, end: End::None };
        h.write(&mut m);
        h.add(&mut m, b"one\n");
        h.add(&mut m, b"two\nthr");
        h.end = End::Panic;
        h.write(&mut m);
        let was = Head::read(&m).unwrap();
        assert_eq!(was, h);
        assert_eq!(lines(was, &m), ["one", "two", "thr"]);
        m[17] ^= 4;
        assert_eq!(Head::read(&m), None, "a bit of the header faded");
    }

    #[test]
    fn a_full_ring_has_the_last_lines_whole() {
        let mut m = half();
        let mut h = Head { start: 1, written: 0, end: End::None };
        for i in 0..20_000 {
            h.add(&mut m, format!("line {i}\n").as_bytes());
        }
        let all = lines(h, &m);
        assert_eq!(all.last().unwrap(), "line 19999");
        let first: usize = all[0].strip_prefix("line ").unwrap().parse().unwrap();
        assert_eq!(all.len(), 20_000 - first);
        // Faded, or never written: still text, still an end.
        m[100] = 0;
        m[101] = 0xC3;
        assert!(lines(h, &m).iter().all(|l| l.bytes().all(|b| (b' '..=b'~').contains(&b))));
        let wrong = Head { written: u64::MAX, ..h };
        assert!(lines(wrong, &m).len() < HALF);
    }

    #[test]
    fn starts_take_turns() {
        let h = |start| Some(Head { start, written: 0, end: End::None });
        assert_eq!(next(None, None), (0, None, 1));
        assert_eq!(next(h(1), None), (1, Some(0), 2));
        assert_eq!(next(h(1), h(2)), (0, Some(1), 3));
        assert_eq!(next(h(3), h(2)), (1, Some(0), 4));
        assert_eq!(next(None, h(7)), (0, Some(1), 8));
    }

    #[test]
    fn pieces_become_lines() {
        let mut l = Lines::NEW;
        let mut got = Vec::new();
        for s in ["usb: ", "xHCI", "\nlogin: wrong password\n\n", "caf\u{e9}\n", "time zone: Europe/Paris\nx"] {
            l.feed(s, |s| got.push(s.to_string()));
        }
        assert_eq!(got, ["usb: xHCI", "caf?"]);
        l.feed(&"y".repeat(1000), |_| panic!());
        l.feed("\n", |s| assert_eq!(s.len(), LINE));
    }

    #[test]
    fn nothing_personal_stays() {
        let s = |l: &str| {
            let mut o = String::new();
            scrub(l, &mut o).unwrap();
            o
        };
        for (line, want) in [
            ("network: e1000, 52:54:00:12:34:56", "network: e1000, <mac>"),
            ("network: 10.0.2.15, gateway 10.0.2.2, dns 10.0.2.3", "network: <ip>, gateway <ip>, dns <ip>"),
            ("network: fec0::3bb1:a7e:caa2:3a0b, router fe80::2", "network: <ip>, router <ip>"),
            ("cannot read /arcane/home/my secret.txt (3)", "cannot read <path>"),
            ("in=/home/x y", "<path>"),
            ("see https://a.example/b", "see <path>"),
            ("a \"private name\" b", "a <text> b"),
            ("name=\"x\" b", "name=<text> b"),
            ("an \"end that never comes", "an <text>"),
            ("mail me@example.org now", "mail <mail> now"),
            ("at src/main.rs:12", "at src/main.rs:12"),
            ("I/O error, 12:34:56, 0x1f/0x2, 2 / 3", "I/O error, 12:34:56, 0x1f/0x2, 2 / 3"),
            ("pci 00:1f.2 8086:2922", "pci 00:1f.2 8086:2922"),
            ("programs: on (ring 3, syscalls at 0x4a)", "programs: on (ring 3, syscalls at 0x4a)"),
            ("from 10.0.0.1:80 (fe80::1/64).", "from <ip> (<ip>)."),
            ("", ""),
        ] {
            assert_eq!(s(line), want, "{line}");
        }
    }
}
