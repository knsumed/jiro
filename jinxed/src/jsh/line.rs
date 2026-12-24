//! A command line as Linux's and Windows' shells read it: commands joined
//! by `|`, `&&`, `||`, `;` and `&`, each with `>`, `>>` or `<` after it;
//! and the writers that take a command's output where it goes.

use core::fmt::Write;

/// How a command is joined to the one after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Join {
    /// `|`: what it shows goes to the next one.
    Pipe,
    /// `&&`: the next one runs if it went well.
    And,
    /// `||`: the next one runs if it did not.
    Or,
    /// `;` (or Windows' `&`): the next one runs anyway.
    Then,
    /// The end of the line.
    End,
}

/// Where a quote opened at `i` ends (the byte after it), or the line's end.
fn past_quote(line: &[u8], i: usize) -> usize {
    let q = line[i];
    line[i + 1..].iter().position(|&b| b == q).map_or(line.len(), |k| i + k + 2)
}

/// The first command of `line`, how it is joined to the rest, and the
/// rest. Quoted text is never split.
pub fn split(line: &str) -> (&str, Join, &str) {
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let two = b.get(i + 1).copied();
        let (join, len) = match b[i] {
            b'"' | b'\'' => {
                i = past_quote(b, i);
                continue;
            }
            b'|' if two == Some(b'|') => (Join::Or, 2),
            b'|' => (Join::Pipe, 1),
            b'&' if two == Some(b'&') => (Join::And, 2),
            b'&' | b';' => (Join::Then, 1),
            _ => {
                i += 1;
                continue;
            }
        };
        return (&line[..i], join, &line[i + len..]);
    }
    (line, Join::End, "")
}

/// Where a command's output goes, and where its input comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Redirect<'a> {
    /// `> file` (false) or `>> file` (true: added to the end).
    pub to: Option<(&'a str, bool)>,
    /// `< file`.
    pub from: Option<&'a str>,
}

/// What is wrong with a line, said before any of it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrong {
    /// No command before or after `|`, `&&` or `||`, or before `>` or `<`.
    Missing(&'static str),
    /// `>`, `>>` or `<` with no file after it.
    NoFile(&'static str),
    /// Two of `>`, or two of `<`, or a word after the file.
    Unclear,
}

/// The command without its `>`, `>>` and `<`, which come after its words.
pub fn redirects(cmd: &str) -> Result<(&str, Redirect<'_>), Wrong> {
    let b = cmd.as_bytes();
    let mut i = 0;
    while i < b.len() && !matches!(b[i], b'>' | b'<') {
        i = if matches!(b[i], b'"' | b'\'') { past_quote(b, i) } else { i + 1 };
    }
    let words = &cmd[..i.min(b.len())];
    let mut r = Redirect::default();
    while i < b.len() {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let (what, len) = match (b[i], b.get(i + 1)) {
            (b'>', Some(b'>')) => (">>", 2),
            (b'>', _) => (">", 1),
            (b'<', _) => ("<", 1),
            _ => return Err(Wrong::Unclear),
        };
        i += len;
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let file = match b.get(i) {
            Some(&q @ (b'"' | b'\'')) => {
                let close = b[i + 1..].iter().position(|&c| c == q).map_or(b.len(), |k| i + 1 + k);
                let inner = &cmd[i + 1..close];
                i = (close + 1).min(b.len());
                inner
            }
            Some(c) if !matches!(c, b'>' | b'<') => {
                let start = i;
                while i < b.len() && !b[i].is_ascii_whitespace() && !matches!(b[i], b'>' | b'<' | b'"' | b'\'') {
                    i += 1;
                }
                &cmd[start..i]
            }
            _ => return Err(Wrong::NoFile(what)),
        };
        if file.is_empty() {
            return Err(Wrong::NoFile(what));
        }
        match what {
            "<" if r.from.is_none() => r.from = Some(file),
            ">" | ">>" if r.to.is_none() => r.to = Some((file, what == ">>")),
            _ => return Err(Wrong::Unclear),
        }
    }
    Ok((words, r))
}

/// Checks the whole line before any of it runs.
pub fn check(line: &str) -> Result<(), Wrong> {
    let mut rest = line;
    let mut before: Option<Join> = None;
    loop {
        let (cmd, join, after) = split(rest);
        let (words, r) = redirects(cmd)?;
        let named = |j: Join| match j {
            Join::Pipe => "|",
            Join::And => "&&",
            _ => "||",
        };
        // `a ;` and `;` alone are fine; `| a`, `a |`, `a && && b`, `> f`
        // are not.
        if words.trim().is_empty() {
            if r.to.is_some() || r.from.is_some() {
                return Err(Wrong::Missing(if r.to.is_some() { ">" } else { "<" }));
            }
            if let Some(j @ (Join::Pipe | Join::And | Join::Or)) = before {
                return Err(Wrong::Missing(named(j)));
            }
            if matches!(join, Join::Pipe | Join::And | Join::Or) {
                return Err(Wrong::Missing(named(join)));
            }
        }
        if join == Join::End {
            return Ok(());
        }
        before = Some(join);
        rest = after;
    }
}

/// Starts a line that says something went wrong: `Watch` sends it to the
/// screen, never into a pipe or a file, and remembers that it was said.
pub const ERR: char = '\u{1}';

/// `sayln!` of an error.
#[macro_export]
macro_rules! bad {
    ($out:expr, $s:expr $(, $a:expr)* $(,)?) => {
        $out.write_char($crate::jsh::ERR).and_then(|()| lang::sayln!($out, $s $(, $a)*))
    };
}
/// Says, with nothing shown, that a command did not go well (`search`
/// finding nothing).
pub const QUIET: char = '\u{2}';

/// A command's output: what it says goes to `out`, what went wrong to
/// `err` (the screen; `None`: `out` too).
pub struct Watch<'a> {
    pub out: &'a mut dyn Write,
    pub err: Option<&'a mut dyn Write>,
    /// Whether something went wrong.
    pub bad: bool,
    in_err: bool,
}

impl<'a> Watch<'a> {
    pub fn new(out: &'a mut dyn Write, err: Option<&'a mut dyn Write>) -> Watch<'a> {
        Watch { out, err, bad: false, in_err: false }
    }
}

impl Write for Watch<'_> {
    fn write_str(&mut self, mut s: &str) -> core::fmt::Result {
        while !s.is_empty() {
            if let Some(rest) = s.strip_prefix(ERR) {
                self.bad = true;
                self.in_err = true;
                s = rest;
                continue;
            }
            if let Some(rest) = s.strip_prefix(QUIET) {
                self.bad = true;
                s = rest;
                continue;
            }
            // Up to the next mark, or the end of an error line.
            let mut end = s.find([ERR, QUIET]).unwrap_or(s.len());
            if self.in_err {
                if let Some(nl) = s[..end].find('\n') {
                    end = nl + 1;
                }
            }
            let piece = &s[..end];
            let to: &mut dyn Write = match (&mut self.err, self.in_err) {
                (Some(e), true) => &mut **e,
                _ => &mut *self.out,
            };
            // An error line is said even when the pipe is full.
            let r = to.write_str(piece);
            if self.in_err && piece.ends_with('\n') {
                self.in_err = false;
            }
            if r.is_err() && !self.in_err {
                return r;
            }
            s = &s[end..];
        }
        Ok(())
    }
}

/// Output kept for a pipe or a file, up to the room there is.
pub struct Capture<'a> {
    buf: &'a mut [u8],
    pub len: usize,
    /// Whether more was written than there is room for.
    pub over: bool,
}

impl<'a> Capture<'a> {
    pub fn new(buf: &'a mut [u8]) -> Capture<'a> {
        Capture { buf, len: 0, over: false }
    }
}

impl Write for Capture<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let room = self.buf.len() - self.len;
        if s.len() > room {
            let n = s.floor_char_boundary(room);
            self.buf[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
            self.len += n;
            self.over = true;
            return Err(core::fmt::Error);
        }
        self.buf[self.len..self.len + s.len()].copy_from_slice(s.as_bytes());
        self.len += s.len();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::string::String;

    #[test]
    fn lines_split_where_they_should() {
        assert_eq!(split("ls | search a"), ("ls ", Join::Pipe, " search a"));
        assert_eq!(split("a || b"), ("a ", Join::Or, " b"));
        assert_eq!(split("a&&b"), ("a", Join::And, "b"));
        assert_eq!(split("a; b"), ("a", Join::Then, " b"));
        assert_eq!(split("dir & cls"), ("dir ", Join::Then, " cls"));
        assert_eq!(split("echo \"a | b\" | c"), ("echo \"a | b\" ", Join::Pipe, " c"));
        assert_eq!(split("echo 'x;y'"), ("echo 'x;y'", Join::End, ""));
        assert_eq!(split("echo \"open | "), ("echo \"open | ", Join::End, ""));
    }

    #[test]
    fn redirects_are_read() {
        assert_eq!(redirects("ls > f.txt"), Ok(("ls ", Redirect { to: Some(("f.txt", false)), from: None })));
        assert_eq!(redirects("ls>>f"), Ok(("ls", Redirect { to: Some(("f", true)), from: None })));
        assert_eq!(
            redirects("sort < in.txt > \"out file\""),
            Ok(("sort ", Redirect { to: Some(("out file", false)), from: Some("in.txt") }))
        );
        assert_eq!(redirects("echo \"a > b\""), Ok(("echo \"a > b\"", Redirect::default())));
        assert_eq!(redirects("ls >"), Err(Wrong::NoFile(">")));
        assert_eq!(redirects("ls > >"), Err(Wrong::NoFile(">")));
        assert_eq!(redirects("ls > \"\""), Err(Wrong::NoFile(">")));
        assert_eq!(redirects("ls > a > b"), Err(Wrong::Unclear));
        assert_eq!(redirects("ls > a b"), Err(Wrong::Unclear));
    }

    #[test]
    fn lines_are_checked_first() {
        assert_eq!(check("ls | search a && echo ok; ls"), Ok(()));
        assert_eq!(check("ls;"), Ok(()));
        assert_eq!(check(";"), Ok(()));
        assert_eq!(check("ls |"), Err(Wrong::Missing("|")));
        assert_eq!(check("| ls"), Err(Wrong::Missing("|")));
        assert_eq!(check("a && && b"), Err(Wrong::Missing("&&")));
        assert_eq!(check("a || ; b"), Err(Wrong::Missing("||")));
        assert_eq!(check("> f"), Err(Wrong::Missing(">")));
        assert_eq!(check("ls > \"a b\""), Ok(()));
        assert_eq!(check("ls > f | x"), Ok(()));
    }

    #[test]
    fn errors_go_to_the_screen() {
        let mut pipe = String::new();
        let mut screen = String::new();
        let mut w = Watch::new(&mut pipe, Some(&mut screen));
        let _ = write!(w, "a\n{}cat: x: not found\nb\n", ERR);
        let _ = write!(w, "{}", QUIET);
        assert!(w.bad);
        assert_eq!(pipe, "a\nb\n");
        assert_eq!(screen, "cat: x: not found\n");
    }

    #[test]
    fn captures_stop_at_their_room() {
        let mut buf = [0u8; 4];
        let mut c = Capture::new(&mut buf);
        assert!(c.write_str("ab").is_ok());
        assert!(c.write_str("cé").is_err());
        assert!(c.over && c.len == 3);
    }
}
