//! A terminal as Linux programs know it, between the keys (or the program
//! that holds the other end of a pseudo-terminal) and the ones that read
//! it: lines are typed, corrected and echoed here, and the keys that send
//! signals are found. jyu's own terminal and every `/dev/pts` have one.
//!
//! `termios` says how: a program may ask for the keys as they come.

use crate::screen::width;

use super::pending::{SIGINT, SIGQUIT, SIGTSTP};

/// `c_iflag`.
const INLCR: u32 = 0o100;
const IGNCR: u32 = 0o200;
const ICRNL: u32 = 0o400;
const IXON: u32 = 0o2000;
const IUTF8: u32 = 0o40000;
/// `c_oflag`.
const OPOST: u32 = 1;
const ONLCR: u32 = 4;
/// `c_lflag`.
const ISIG: u32 = 1;
const ICANON: u32 = 2;
const ECHO: u32 = 0o10;
const ECHOE: u32 = 0o20;
const ECHOK: u32 = 0o40;
const ECHONL: u32 = 0o100;
const NOFLSH: u32 = 0o200;
const TOSTOP: u32 = 0o400;
const ECHOCTL: u32 = 0o1000;
const ECHOKE: u32 = 0o4000;
const IEXTEN: u32 = 0o100000;
/// Places in `c_cc`.
const VINTR: usize = 0;
const VQUIT: usize = 1;
const VERASE: usize = 2;
const VKILL: usize = 3;
const VEOF: usize = 4;
const VTIME: usize = 5;
const VMIN: usize = 6;
const VSTART: usize = 8;
const VSTOP: usize = 9;
const VSUSP: usize = 10;
const VEOL: usize = 11;
const VWERASE: usize = 14;
const VLNEXT: usize = 15;
const VEOL2: usize = 16;

/// `struct termios` as jinxed's `ioctl`s take it, and the longer one with two
/// speeds after it (`termios2`).
pub const TERMIOS: usize = 36;
pub const TERMIOS2: usize = 44;
const SPEED: u32 = 38400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Termios {
    iflag: u32,
    oflag: u32,
    cflag: u32,
    lflag: u32,
    line: u8,
    cc: [u8; 19],
}

/// A line at a time, with echo: how every terminal starts.
pub const COOKED: Termios = Termios {
    iflag: ICRNL | IXON | IUTF8,
    oflag: OPOST | ONLCR,
    cflag: 0xF | 0x30 | 0x80, // B38400 CS8 CREAD
    lflag: ISIG | ICANON | ECHO | ECHOE | ECHOK | ECHOCTL | ECHOKE | IEXTEN,
    line: 0,
    // ^C ^\ DEL ^U ^D, no time, one byte, ^Q ^S ^Z, no end of line, ^R ^O ^W ^V.
    cc: [3, 28, 127, 21, 4, 0, 1, 0, 17, 19, 26, 0, 18, 15, 23, 22, 0, 0, 0],
};

impl Termios {
    pub fn from_bytes(b: &[u8]) -> Termios {
        let w = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let mut cc = [0; 19];
        cc.copy_from_slice(&b[17..TERMIOS]);
        Termios { iflag: w(0), oflag: w(4), cflag: w(8), lflag: w(12), line: b[16], cc }
    }

    pub fn to_bytes(&self) -> [u8; TERMIOS2] {
        let mut b = [0; TERMIOS2];
        for (at, v) in [(0, self.iflag), (4, self.oflag), (8, self.cflag), (12, self.lflag), (36, SPEED), (40, SPEED)] {
            b[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
        b[16] = self.line;
        b[17..TERMIOS].copy_from_slice(&self.cc);
        b
    }

    /// Ctrl+S holds the output, Ctrl+Q lets it go on.
    pub fn stops(&self) -> bool {
        self.iflag & IXON != 0
    }

    /// Lines, not bytes, are read.
    pub fn canonical(&self) -> bool {
        self.lflag & ICANON != 0
    }

    /// Programs not in front may not write.
    pub fn tostop(&self) -> bool {
        self.lflag & TOSTOP != 0
    }

    /// For bytes: how many to wait for, and for how long (ms).
    pub fn wait(&self) -> (usize, u64) {
        (self.cc[VMIN] as usize, self.cc[VTIME] as u64 * 100)
    }
}

/// What is typed and not read yet, at most.
pub const ROOM: usize = 4096;

pub struct Tty {
    termios: Termios,
    /// `struct winsize`: rows, columns, and pixels.
    pub size: [u16; 4],
    /// The processes in front (their group), and the session it belongs to.
    pub group: u32,
    pub session: u32,
    /// A ring: what was typed, from `head`.
    typed: [u8; ROOM],
    head: usize,
    len: usize,
    /// How much of it is whole lines.
    ready: usize,
    /// One bit a place in `typed`: the end of a line that has no character
    /// (Ctrl+D).
    ends: [u64; ROOM / 64],
    /// The next key is typed as it is (Ctrl+V).
    literal: bool,
    /// Output is held (Ctrl+S).
    pub held: bool,
    /// The column output is at.
    column: usize,
    /// How many cells each tab in `typed` took when it was echoed.
    tabs: [u8; ROOM],
}

impl Tty {
    pub const fn new() -> Tty {
        Tty {
            termios: COOKED,
            size: [0; 4],
            group: 0,
            session: 0,
            typed: [0; ROOM],
            head: 0,
            len: 0,
            ready: 0,
            ends: [0; ROOM / 64],
            literal: false,
            held: false,
            column: 0,
            tabs: [0; ROOM],
        }
    }

    pub fn termios(&self) -> &Termios {
        &self.termios
    }

    pub fn set_termios(&mut self, t: Termios) {
        if t.canonical() && !self.termios.canonical() {
            // What waits was typed as bytes: it is read as it is.
            self.ready = self.len;
        }
        if t.iflag & IXON == 0 {
            self.held = false;
        }
        self.termios = t;
    }

    /// For another program: as `new`, but for its size.
    pub fn restart(&mut self) {
        self.flush();
        (self.termios, self.held, self.column) = (COOKED, false, 0);
        (self.group, self.session) = (0, 0);
    }

    /// What was typed and not read goes.
    pub fn flush(&mut self) {
        (self.len, self.ready, self.literal) = (0, 0, false);
    }

    /// Does the byte `b` send a signal, or is it one like another?
    pub fn signals(&self, b: u8) -> bool {
        self.on(ISIG) && [VINTR, VQUIT, VSUSP].iter().any(|&key| self.is(b, key))
    }

    fn on(&self, flag: u32) -> bool {
        self.termios.lflag & flag != 0
    }

    fn is(&self, b: u8, key: usize) -> bool {
        // 0 is no key (`_POSIX_VDISABLE`).
        b != 0 && self.termios.cc[key] == b
    }

    fn place(&self, i: usize) -> usize {
        (self.head + i) % ROOM
    }

    fn end_at(&self, i: usize) -> bool {
        let p = self.place(i);
        self.ends[p / 64] >> (p % 64) & 1 != 0
    }

    fn push(&mut self, b: u8, end: bool) {
        if self.len < ROOM {
            let p = self.place(self.len);
            self.typed[p] = b;
            self.ends[p / 64] = self.ends[p / 64] & !(1 << (p % 64)) | (end as u64) << (p % 64);
            self.len += 1;
        }
    }

    /// Is there room for one more byte? The end of a line has always one,
    /// so whoever types does not wait for a line nobody ends.
    pub fn room(&self) -> bool {
        self.len < ROOM || self.termios.canonical() && self.ready == 0
    }

    /// Bytes that can be read now (`FIONREAD`).
    pub fn waiting(&self) -> usize {
        if self.termios.canonical() { self.ready } else { self.len }
    }

    /// Would `read` give something?
    pub fn readable(&self) -> bool {
        self.waiting() >= if self.termios.canonical() || self.termios.cc[VTIME] != 0 { 1 } else { (self.termios.cc[VMIN] as usize).max(1) }
    }

    /// One byte typed. What it echoes goes to `out`; the signal it sends
    /// to the processes in front is given back.
    pub fn input(&mut self, b: u8, out: &mut dyn FnMut(&[u8])) -> Option<u32> {
        let iflag = self.termios.iflag;
        let mut b = b;
        if core::mem::take(&mut self.literal) {
            self.add(b, out);
            return None;
        }
        if iflag & IXON != 0 && (self.is(b, VSTART) || self.is(b, VSTOP)) {
            self.held = !self.is(b, VSTART);
            return None;
        }
        if self.on(ISIG) {
            for (key, signal) in [(VINTR, SIGINT), (VQUIT, SIGQUIT), (VSUSP, SIGTSTP)] {
                if self.is(b, key) {
                    if !self.on(NOFLSH) {
                        self.flush();
                    }
                    self.held = false;
                    self.echo(b, out);
                    return Some(signal);
                }
            }
        }
        match b {
            b'\r' if iflag & IGNCR != 0 => return None,
            b'\r' if iflag & ICRNL != 0 => b = b'\n',
            b'\n' if iflag & INLCR != 0 => b = b'\r',
            _ => {}
        }
        if !self.termios.canonical() {
            self.add(b, out);
            return None;
        }
        let more = self.on(IEXTEN);
        if self.is(b, VERASE) {
            self.erase(out);
        } else if more && self.is(b, VWERASE) {
            // The spaces, then the word before them.
            for spaces in [true, false] {
                while self.last().is_some_and(|c| matches!(c, b' ' | b'\t') == spaces) {
                    self.erase(out);
                }
            }
        } else if self.is(b, VKILL) {
            if self.on(ECHOE) && self.on(ECHOKE) {
                while self.last().is_some() {
                    self.erase(out);
                }
            } else {
                self.len = self.ready;
                self.echo(b, out);
                if self.on(ECHO) && self.on(ECHOK) {
                    self.output(b"\n", out);
                }
            }
        } else if more && self.is(b, VLNEXT) {
            self.literal = true;
            if self.on(ECHO) && self.on(ECHOCTL) {
                self.output(b"^\x08", out);
            }
        } else if self.is(b, VEOF) {
            self.push(0, true);
            self.ready = self.len;
        } else if b == b'\n' || self.is(b, VEOL) || more && self.is(b, VEOL2) {
            self.push(b, false);
            self.ready = self.len;
            if self.on(ECHO | ECHONL) {
                self.output(&[b], out);
            }
        } else {
            self.add(b, out);
        }
        None
    }

    /// `b` as itself. The end of a line keeps the last place.
    fn add(&mut self, b: u8, out: &mut dyn FnMut(&[u8])) {
        if self.termios.canonical() && self.len >= ROOM - 1 {
            return;
        }
        let (place, from) = (self.place(self.len), self.column);
        self.push(b, false);
        self.echo(b, out);
        // shortcut: a wide letter counts for one column, so a tab after it is
        // rubbed out a cell off; decode what is written if that shows.
        self.tabs[place] = self.column.saturating_sub(from) as u8;
    }

    fn echo(&mut self, b: u8, out: &mut dyn FnMut(&[u8])) {
        if !self.on(ECHO) {
            return;
        }
        if self.on(ECHOCTL) && b.is_ascii_control() && b != b'\t' && b != b'\n' {
            self.output(&[b'^', b ^ 0x40], out);
        } else {
            self.output(&[b], out);
        }
    }

    /// The last byte of the line being typed.
    fn last(&self) -> Option<u8> {
        (self.len > self.ready).then(|| self.typed[self.place(self.len - 1)])
    }

    /// The last letter of the line being typed goes.
    fn erase(&mut self, out: &mut dyn FnMut(&[u8])) {
        let mut letter = [0u8; 4];
        let mut n = 0;
        while let Some(b) = self.last() {
            self.len -= 1;
            letter.copy_within(0..3, 1);
            letter[0] = b;
            n += 1;
            if n == 4 || self.termios.iflag & IUTF8 == 0 || b & 0xC0 != 0x80 {
                break;
            }
        }
        if n == 0 || !self.on(ECHO) {
            return;
        }
        if !self.on(ECHOE) {
            let key = self.termios.cc[VERASE];
            return self.echo(key, out);
        }
        let cells = match core::str::from_utf8(&letter[..n]).ok().and_then(|s| s.chars().next()) {
            Some('\t') => self.tabs[self.place(self.len)] as usize,
            Some(c) if c.is_control() => 2 * self.on(ECHOCTL) as usize,
            Some(c) => width(c),
            None => 1,
        };
        for _ in 0..cells {
            self.output(b"\x08 \x08", out);
        }
    }

    /// What a program writes, as it goes to the screen.
    pub fn output(&mut self, data: &[u8], out: &mut dyn FnMut(&[u8])) {
        let lines = self.termios.oflag & OPOST != 0 && self.termios.oflag & ONLCR != 0;
        for piece in data.split_inclusive(|&b| b == b'\n') {
            let end = piece.last() == Some(&b'\n');
            for &b in piece {
                self.column = match b {
                    b'\r' => 0,
                    8 => self.column.saturating_sub(1),
                    b'\n' if lines => 0,
                    b'\t' => (self.column / 8 + 1) * 8,
                    0..0x20 | 0x7F..0xC0 => self.column,
                    _ => self.column.saturating_add(1),
                };
            }
            if end && lines {
                out(&piece[..piece.len() - 1]);
                out(b"\r\n");
            } else {
                out(piece);
            }
        }
    }

    /// Takes what can be read, a line at most: how many bytes of `to`. 0:
    /// the end of input was typed (or nothing was: see `readable`).
    pub fn read(&mut self, to: &mut [u8]) -> usize {
        let lines = self.termios.canonical();
        let mut n = 0;
        while self.waiting() > 0 {
            if self.end_at(0) {
                // After a line that filled `to`, it ends that line.
                self.take();
                if lines {
                    break;
                }
                continue;
            }
            if n == to.len() {
                break;
            }
            let b = self.take();
            to[n] = b;
            n += 1;
            if lines && (b == b'\n' || self.is(b, VEOL) || self.is(b, VEOL2)) {
                break;
            }
        }
        n
    }

    fn take(&mut self) -> u8 {
        let b = self.typed[self.head];
        self.head = (self.head + 1) % ROOM;
        self.len -= 1;
        self.ready = self.ready.saturating_sub(1);
        b
    }

    /// The line being typed, letter by letter, when nobody will read it.
    pub fn unread(&self, mut f: impl FnMut(char)) {
        let (mut b, mut n) = ([0u8; 4], 0);
        for i in self.ready..self.len {
            b[n] = self.typed[self.place(i)];
            n += 1;
            match core::str::from_utf8(&b[..n]) {
                Ok(s) => s.chars().for_each(&mut f),
                Err(e) if e.error_len().is_none() && n < 4 => continue,
                Err(_) => {}
            }
            n = 0;
        }
    }
}

impl Default for Tty {
    fn default() -> Tty {
        Tty::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct T {
        t: Tty,
        shown: String,
    }

    fn tty() -> T {
        T { t: Tty::new(), shown: String::new() }
    }

    impl T {
        /// Types `s`: what shows, and the signals.
        fn types(&mut self, s: &str) -> (String, Vec<u32>) {
            let mut shown = Vec::new();
            let signals = s.bytes().filter_map(|b| self.t.input(b, &mut |o| shown.extend_from_slice(o))).collect();
            self.shown = String::from_utf8(shown).unwrap();
            (self.shown.clone(), signals)
        }

        fn reads(&mut self, n: usize) -> String {
            let mut b = vec![0; n];
            let n = self.t.read(&mut b);
            String::from_utf8(b[..n].to_vec()).unwrap()
        }

        fn raw(&mut self) {
            let mut b = self.t.termios.to_bytes();
            // As `cfmakeraw`.
            b[0..4].copy_from_slice(&0u32.to_le_bytes());
            b[4..8].copy_from_slice(&0u32.to_le_bytes());
            b[12..16].copy_from_slice(&0u32.to_le_bytes());
            self.t.set_termios(Termios::from_bytes(&b));
        }
    }

    #[test]
    fn a_line_at_a_time() {
        let mut t = tty();
        assert_eq!(t.types("cat\x7f\x7fé日x\x7f\x7f").0, "cat\x08 \x08\x08 \x08é日x\x08 \x08\x08 \x08\x08 \x08");
        assert!(!t.t.readable());
        assert_eq!(t.types("\r").0, "\r\n");
        assert_eq!((t.t.readable(), t.t.waiting()), (true, 4));
        t.types("two\nthree");
        assert_eq!([t.reads(100), t.reads(2), t.reads(100)], ["cé\n", "tw", "o\n"]);
        assert!(!t.t.readable());
        assert_eq!(t.reads(9), "", "a line with no end");
        let mut left = String::new();
        t.t.unread(|c| left.push(c));
        assert_eq!(left, "three");
        // A word, then all of it; rubbing out nothing shows nothing.
        t.types("\x15the big  dog  ");
        assert_eq!(t.types("\x17").0, "\x08 \x08".repeat(5));
        assert_eq!(t.types("\x15").0, "\x08 \x08".repeat(9));
        assert_eq!(t.types("\x7f\x17\x15").0, "");
    }

    #[test]
    fn the_end_of_input() {
        let mut t = tty();
        t.types("\x04");
        assert!(t.t.readable());
        assert_eq!((t.reads(10), t.t.readable()), ("".into(), false));
        // In the middle of a line: what is there, with no new line.
        t.types("ab\x04cd\n");
        assert_eq!([t.reads(2), t.reads(9)], ["ab", "cd\n"], "no empty read between");
        // Ctrl+V gives the next key as it is.
        assert_eq!(t.types("\x16\x04\x03").0, "^\x08^D^C");
        t.types("\x16\x04\n");
        assert_eq!(t.reads(9), "\x04\n");
    }

    #[test]
    fn tabs_and_control_keys_rub_out_whole() {
        let mut t = tty();
        t.t.output(b"\x1b> ", &mut |_| {});
        assert_eq!(t.types("a\t\x01").0, "a\t^A");
        assert_eq!(t.types("\x7f\x7f\x7f").0, "\x08 \x08".repeat(2 + 5 + 1));
        // Each its own cells: from 2 to 8, to 16, then past a letter.
        assert_eq!(t.types("\t\tab\t\x15").0, "\t\tab\t".to_string() + &"\x08 \x08".repeat(6 + 8 + 2 + 6));
    }

    #[test]
    fn a_line_of_tabs_goes_at_once() {
        // 1 MiB of them: walking the line for each tab would take minutes
        // here (and jinxed is not preempted meanwhile).
        let mut t = Tty::new();
        let at = std::time::Instant::now();
        for _ in 0..256 {
            (1..ROOM).for_each(|_| _ = t.input(b'\t', &mut |_| {}));
            t.input(21, &mut |_| {});
            assert_eq!((t.len, t.column), (0, 0));
        }
        assert!(at.elapsed().as_secs() < 5, "{:?}", at.elapsed());
    }

    #[test]
    fn keys_that_send_signals() {
        let mut t = tty();
        assert_eq!(t.types("half\x03"), ("half^C".into(), vec![2]));
        assert_eq!(t.types("\x1a\x1c").1, [20, 3]);
        assert_eq!(t.t.waiting(), 0, "what was typed goes");
        t.types("\x13x");
        assert!(t.t.held);
        t.types("\x11");
        assert!(!t.t.held);
        t.raw();
        assert_eq!(t.types("\x03\x1a\x13\r\x7f\x04"), ("".into(), vec![]));
        assert_eq!((t.reads(99), t.t.held), ("x\x03\x1a\x13\r\x7f\x04".into(), false));
    }

    #[test]
    fn bytes_as_they_come() {
        let mut t = tty();
        t.types("typed");
        t.raw();
        assert_eq!((t.t.readable(), t.reads(3), t.reads(9)), (true, "typ".into(), "ed".into()));
        let mut b = t.t.termios().to_bytes();
        (b[17 + VMIN], b[17 + VTIME]) = (3, 2);
        t.t.set_termios(Termios::from_bytes(&b));
        assert_eq!(t.t.termios().wait(), (3, 200));
        assert_eq!(t.t.termios().to_bytes(), b);
        b[17 + VTIME] = 0;
        t.t.set_termios(Termios::from_bytes(&b));
        t.types("ab");
        assert!(!t.t.readable());
        t.types("c");
        assert!(t.t.readable());
        // Back to lines: the bytes that wait can be read.
        t.t.set_termios(COOKED);
        assert_eq!((t.t.readable(), t.reads(9)), (true, "abc".into()));
        // A full one takes no more, and says so.
        t.raw();
        t.types(&"x".repeat(ROOM + 5));
        assert!(!t.t.room() && t.t.waiting() == ROOM);
        assert_eq!(t.reads(1), "x");
        assert!(t.t.room());
        // A line that is too long can still be ended.
        let mut t = tty();
        t.types(&"y".repeat(ROOM + 5));
        assert!(t.t.room());
        t.types("\n");
        assert_eq!(t.reads(2 * ROOM).len(), ROOM);
    }

    #[test]
    fn what_programs_write() {
        let mut t = tty();
        let show = |t: &mut T, s: &str| {
            let mut out = Vec::new();
            t.t.output(s.as_bytes(), &mut |o| out.extend_from_slice(o));
            String::from_utf8(out).unwrap()
        };
        assert_eq!(show(&mut t, "a\nb\n\nc"), "a\r\nb\r\n\r\nc");
        t.raw();
        assert_eq!(show(&mut t, "a\nb"), "a\nb");
    }

    #[test]
    fn anything_typed_at_any_time() {
        let mut t = tty();
        let mut seed = 0x9E37_79B9u32;
        for i in 0..200_000u32 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            t.t.input((seed >> 24) as u8, &mut |_| {});
            if seed >> 8 & 0xFF == 0 {
                t.t.read(&mut vec![0; (seed >> 16 & 0x1FFF) as usize]);
            }
            if i % 7000 == 0 {
                let mut b = t.t.termios().to_bytes();
                b[(seed >> 4) as usize % TERMIOS] = (seed >> 12) as u8;
                t.t.set_termios(Termios::from_bytes(&b));
            }
            assert!(t.t.ready <= t.t.len && t.t.len <= ROOM);
        }
    }
}
