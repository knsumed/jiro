//! jsh's text tools and `find` as commands: their options, the files or
//! the pipe they read, and what they say when something goes wrong.

use core::fmt::Write;

use jfs::{Disk, Error, Kind, Volume};

use super::line::QUIET;
use super::text::{self, Bad, Search, Sort, Sorter, Src};
use super::{fail, files, private, Shell, Word, MAX_ARGV};
use crate::fs::{self, Path};

/// Lines `first` and `last` show when not told.
const LINES: usize = 10;

/// The options and the other words given to a tool.
struct Given<'a> {
    /// `-x` and (for Windows' names) `/x`, by letter.
    flags: [bool; 26],
    /// `-n N`, `-N`.
    lines: Option<usize>,
    /// `search`'s text.
    text: Option<&'a str>,
    /// Files (or, for `find`, folders and its own words).
    rest: [&'a str; MAX_ARGV],
    n: usize,
}

impl Given<'_> {
    fn has(&self, c: char) -> bool {
        self.flags[(c as u8 - b'a') as usize]
    }

    fn rest(&self) -> &[&str] {
        &self.rest[..self.n]
    }
}

/// Reads options the way Linux's tools (and, with `windows`, Windows')
/// read them.
fn given<'a>(cmd: &str, windows: bool, argv: &[Word<'a>]) -> Result<Given<'a>, &'a str> {
    let mut g = Given { flags: [false; 26], lines: None, text: None, rest: [""; MAX_ARGV], n: 0 };
    let counted = matches!(cmd, "first" | "last");
    let mut i = 0;
    while i < argv.len() {
        let w = argv[i];
        let t = w.text;
        i += 1;
        let dash = !w.quoted && t.len() > 1 && t.starts_with('-') && cmd != "find";
        let slash = windows && !w.quoted && t.len() == 2 && t.starts_with('/') && t.as_bytes()[1].is_ascii_alphabetic();
        if dash {
            let body = &t[1..];
            if counted && body.bytes().all(|b| b.is_ascii_digit()) {
                g.lines = Some(body.parse().map_err(|_| t)?);
                continue;
            }
            if counted && body.starts_with('n') {
                let v = if body.len() > 1 {
                    &body[1..]
                } else {
                    i += 1;
                    argv.get(i - 1).map_or("", |w| w.text)
                };
                g.lines = Some(v.parse().map_err(|_| t)?);
                continue;
            }
            for c in body.chars() {
                if !c.is_ascii_alphabetic() {
                    return Err(t);
                }
                g.flags[(c.to_ascii_lowercase() as u8 - b'a') as usize] = true;
            }
            continue;
        }
        if slash {
            g.flags[(t.as_bytes()[1].to_ascii_lowercase() - b'a') as usize] = true;
            continue;
        }
        if cmd == "search" && g.text.is_none() {
            g.text = Some(t);
        } else if g.n < MAX_ARGV {
            g.rest[g.n] = t;
            g.n += 1;
        }
    }
    Ok(g)
}

impl Shell {
    /// `search`, `first`, `last`, `count`, `sort`, `unique` and `find`.
    /// `input`: what came through a pipe; `text` and `spans`: room for
    /// `sort`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn tool<D: Disk>(
        &self,
        cmd: &str,
        typed: &str,
        windows: bool,
        argv: &[Word<'_>],
        input: Option<&[u8]>,
        sort_room: (&mut [u8], &mut [(u32, u32)]),
        vol: &mut Volume<'_, D>,
        out: &mut dyn Write,
    ) -> core::fmt::Result {
        // Windows' `find "text" file` looks for text; Linux's `find` names.
        // (`find "text" file`, `find /i "text"`: a quoted first word or a
        // `/x`, and none of Linux's `-name`.)
        let windows_find = cmd == "find"
            && windows
            && argv.first().is_some_and(|w| w.quoted || (w.text.len() == 2 && w.text.starts_with('/')))
            && !argv.iter().any(|w| !w.quoted && w.text.starts_with('-'));
        let cmd = if windows_find { "search" } else { cmd };
        if cmd == "find" {
            return self.find(typed, argv, vol, out);
        }
        let g = match given(cmd, windows, argv) {
            Ok(g) => g,
            Err(bad) => return writeln!(out, "\u{1}{}: what is {}?", typed, bad),
        };
        if cmd == "search" && g.text.is_none() {
            return writeln!(out, "\u{1}usage: {} <text> [file...]", typed);
        }
        if g.n == 0 && input.is_none() {
            return writeln!(out, "\u{1}usage: {} [file...] (or after |)", typed);
        }
        let mut sorter = Sorter::new(sort_room.0, sort_room.1);
        let mut found = 0usize;
        let mut totals = [0u64; 3];
        let many = g.n > 1;
        // The pipe when no file is named.
        let pipe_only = g.n == 0;
        for k in 0..g.n.max(1) {
            let (src, name, path);
            if pipe_only {
                src = Src::Pipe(input.unwrap_or(&[]));
                name = None;
            } else {
                name = Some(g.rest()[k]);
                path = match self.path(g.rest()[k]) {
                    Ok(p) => p,
                    Err(e) => {
                        fail(out, typed, e, g.rest()[k])?;
                        continue;
                    }
                };
                if fs::is_private(path.as_str()) {
                    private(out, typed)?;
                    continue;
                }
                if matches!(files::info(path.as_str(), vol), Ok(i) if i.kind == Kind::Folder) {
                    fail(out, typed, Error::IsAFolder, g.rest()[k])?;
                    continue;
                }
                src = Src::File(&path);
            }
            let r = match cmd {
                "search" => {
                    let o = Search { fold: g.has('i'), invert: g.has('v'), numbers: g.has('n'), count: g.has('c') };
                    let shown = if many { name } else { None };
                    text::search(o, g.text.unwrap_or(""), src, shown, vol, out).map(|n| found += n)
                }
                "first" | "last" => {
                    if many {
                        let _ = writeln!(out, "{}==> {} <==", if k > 0 { "\n" } else { "" }, name.unwrap_or(""));
                    }
                    let n = g.lines.unwrap_or(LINES);
                    if cmd == "first" { text::first(n, src, vol, out) } else { text::last(n, src, vol, out) }
                }
                "count" => text::count(src, vol).map(|c| {
                    for (t, v) in totals.iter_mut().zip(c) {
                        *t += v;
                    }
                    let _ = counts(&g, c, name, out);
                }),
                "sort" => sorter.add(src, vol),
                _ => text::unique(g.has('c'), g.has('i'), src, vol, out),
            };
            let what = name.unwrap_or("the text");
            match r {
                Ok(()) => {}
                Err(Bad::Fs(e)) => fail(out, typed, e, what)?,
                // The end of the line says so.
                Err(Bad::Stopped) => return Ok(()),
                Err(Bad::Program) => writeln!(out, "\u{1}{}: {} is a program", typed, what)?,
                Err(Bad::NotText) => writeln!(out, "\u{1}{}: {} is not text", typed, what)?,
                Err(Bad::TooBig) => {
                    return writeln!(out, "\u{1}{}: more than {} KiB or {} lines", typed, super::PIPE / 1024, super::SORT_LINES)
                }
            }
        }
        match cmd {
            "search" if found == 0 => out.write_char(QUIET),
            "count" if many => counts(&g, totals, Some("total"), out),
            "sort" => {
                let o = Sort { reverse: g.has('r'), numbers: g.has('n'), unique: g.has('u'), fold: g.has('f') };
                sorter.out(o, out);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// `find [folder...] [-name pattern] [-iname pattern] [-type f|d]`:
    /// the names in the folders and all they hold, as Linux shows them.
    fn find<D: Disk>(&self, typed: &str, argv: &[Word<'_>], vol: &mut Volume<'_, D>, out: &mut dyn Write) -> core::fmt::Result {
        let mut tops = [""; MAX_ARGV];
        let mut n = 0;
        let mut pattern: Option<(&str, bool)> = None;
        let mut kind: Option<bool> = None;
        let mut i = 0;
        while i < argv.len() {
            let t = argv[i].text;
            let value = argv.get(i + 1).map(|w| w.text);
            match (t, value) {
                ("-name" | "-iname", Some(v)) => pattern = Some((v, t == "-iname")),
                ("-type", Some("f")) => kind = Some(false),
                ("-type", Some("d")) => kind = Some(true),
                _ if t.starts_with('-') && !argv[i].quoted => return writeln!(out, "\u{1}{}: what is {}?", typed, t),
                _ => {
                    if n < MAX_ARGV {
                        tops[n] = t;
                        n += 1;
                    }
                    i += 1;
                    continue;
                }
            }
            i += 2;
        }
        if n == 0 {
            tops[0] = ".";
            n = 1;
        }
        let mut stop = false;
        for &top in &tops[..n] {
            let path = match self.path(top) {
                Ok(p) => p,
                Err(e) => {
                    fail(out, typed, e, top)?;
                    continue;
                }
            };
            let info = match files::info(path.as_str(), vol) {
                Ok(i) => i,
                Err(e) => {
                    fail(out, typed, e, top)?;
                    continue;
                }
            };
            // As typed, then what is below: `./pics/a.txt`.
            let shown = top.trim_end_matches(['/', '\\']);
            let skip = if path.as_str() == "/" { 0 } else { path.as_str().len() };
            let mut show = |p: &Path, folder: bool| -> bool {
                let name = jfs::name(p.as_str());
                let fits = pattern.is_none_or(|(pat, fold)| text::fits(pat, name, fold));
                if !fits || kind.is_some_and(|k| k != folder) {
                    return true;
                }
                let below = &p.as_str()[skip.min(p.as_str().len())..];
                let r = if shown.is_empty() && below.is_empty() { writeln!(out, "/") } else { writeln!(out, "{}{}", shown, below) };
                stop = r.is_err();
                !stop
            };
            if fs::is_private(path.as_str()) || !show(&path, info.kind == Kind::Folder) {
                continue;
            }
            if info.kind == Kind::Folder {
                match files::walk(&path, vol, &mut show) {
                    Ok(()) => {}
                    Err(files::Failed::At(e, at)) => fail(out, typed, e, at.as_str())?,
                    Err(files::Failed::Stopped) => break,
                }
            }
            if stop {
                break;
            }
        }
        Ok(())
    }
}

/// `count`'s line: what was asked (all when nothing was), then the name.
fn counts(g: &Given<'_>, c: [u64; 3], name: Option<&str>, out: &mut dyn Write) -> core::fmt::Result {
    let all = !g.has('l') && !g.has('w') && !g.has('c');
    let mut first = true;
    for (i, letter) in ['l', 'w', 'c'].into_iter().enumerate() {
        if all || g.has(letter) {
            write!(out, "{}{:>7}", if first { "" } else { " " }, c[i])?;
            first = false;
        }
    }
    match name {
        Some(n) => writeln!(out, " {}", n),
        None => writeln!(out),
    }
}
