//! jsh's text tools: `search` (grep, findstr), `first` (head), `last`
//! (tail), `count` (wc), `sort`, `unique` (uniq), and `find`'s name
//! patterns. They read files, or what the command before them in a pipe
//! wrote, a piece at a time: only `sort` holds all its text at once.

use core::fmt::Write;

use jfs::{Disk, Error, Volume};

use super::files;
use crate::fs::{self, Path};
use crate::latin;

/// Longest line taken as one: a longer one comes in pieces.
pub const LINE: usize = 1024;

/// Where text comes from: what a pipe holds, or a file.
#[derive(Clone, Copy)]
pub enum Src<'a> {
    Pipe(&'a [u8]),
    File(&'a Path),
}

/// Why text could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bad {
    Fs(Error),
    /// An arcane program, not text.
    Program,
    /// Bytes that are not text (a zero).
    NotText,
    /// More than `sort` can hold.
    TooBig,
    /// Ctrl+C.
    Stopped,
}

/// Calls `f` with `src` a piece at a time.
fn chunks<D: Disk>(src: Src<'_>, vol: &mut Volume<'_, D>, f: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), Bad> {
    let path = match src {
        Src::Pipe(b) => {
            f(b);
            return Ok(());
        }
        Src::File(p) => p.as_str(),
    };
    let mut chunk = [0u8; super::CHUNK];
    let mut offset = 0u32;
    loop {
        if fs::pause(vol) {
            return Err(Bad::Stopped);
        }
        let n = files::read(path, offset, &mut chunk, vol).map_err(Bad::Fs)?;
        if offset == 0 && chunk[..n].starts_with(b"JX\x01") {
            return Err(Bad::Program);
        }
        if chunk[..n].contains(&0) {
            return Err(Bad::NotText);
        }
        if n == 0 || !f(&chunk[..n]) {
            return Ok(());
        }
        offset = offset.saturating_add(n as u32);
    }
}

/// Calls `f` with each line of `src`, without its `\n`; `f` returns false
/// to stop.
pub fn lines<D: Disk>(src: Src<'_>, vol: &mut Volume<'_, D>, f: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), Bad> {
    let mut line = [0u8; LINE];
    let mut len = 0;
    let mut go = true;
    chunks(src, vol, &mut |piece| {
        for &b in piece {
            if b == b'\n' || len == LINE {
                go = f(&line[..len]);
                len = 0;
                if !go {
                    return false;
                }
                if b == b'\n' {
                    continue;
                }
            }
            line[len] = b;
            len += 1;
        }
        true
    })?;
    if go && len > 0 {
        f(&line[..len]);
    }
    Ok(())
}

/// Writes `line` and a new line; what is not text shows as `?`, as `cat`
/// shows it.
pub fn put(out: &mut dyn Write, mut line: &[u8]) -> core::fmt::Result {
    let mut buf = [0u8; 128];
    while !line.is_empty() {
        let n = line.len().min(buf.len());
        buf[..n].copy_from_slice(&line[..n]);
        let text = latin::clean(&mut buf[..n], n < line.len());
        out.write_str(text)?;
        line = &line[text.len()..];
    }
    out.write_str("\n")
}

fn lower(b: u8) -> u8 {
    b.to_ascii_lowercase()
}

/// Whether `hay` holds `needle` (letters of any case, with `fold`).
pub fn holds(hay: &[u8], needle: &[u8], fold: bool) -> bool {
    needle.is_empty()
        || hay.windows(needle.len()).any(|w| if fold { w.eq_ignore_ascii_case(needle) } else { w == needle })
}

/// `search`'s options.
#[derive(Clone, Copy, Default)]
pub struct Search {
    /// `-i`, `/i`: letters of any case.
    pub fold: bool,
    /// `-v`, `/v`: the lines without the text.
    pub invert: bool,
    /// `-n`, `/n`: line numbers.
    pub numbers: bool,
    /// `-c`, `/c`: how many lines, not the lines.
    pub count: bool,
}

/// The lines of `src` that hold `text`, after `name:` when given. How
/// many there were.
pub fn search<D: Disk>(
    o: Search,
    text: &str,
    src: Src<'_>,
    name: Option<&str>,
    vol: &mut Volume<'_, D>,
    out: &mut dyn Write,
) -> Result<usize, Bad> {
    let mut n = 0;
    let mut found = 0;
    lines(src, vol, &mut |line| {
        n += 1;
        if holds(line, text.as_bytes(), o.fold) == o.invert {
            return true;
        }
        found += 1;
        if o.count {
            return true;
        }
        let _ = match (name, o.numbers) {
            (Some(f), true) => write!(out, "{}:{}:", f, n),
            (Some(f), false) => write!(out, "{}:", f),
            (None, true) => write!(out, "{}:", n),
            (None, false) => Ok(()),
        };
        put(out, line).is_ok()
    })?;
    if o.count {
        let _ = match name {
            Some(f) => writeln!(out, "{}:{}", f, found),
            None => writeln!(out, "{}", found),
        };
    }
    Ok(found)
}

/// The first `n` lines of `src`.
pub fn first<D: Disk>(n: usize, src: Src<'_>, vol: &mut Volume<'_, D>, out: &mut dyn Write) -> Result<(), Bad> {
    let mut left = n;
    if left == 0 {
        return Ok(());
    }
    lines(src, vol, &mut |line| {
        left -= 1;
        put(out, line).is_ok() && left > 0
    })
}

/// The last `n` lines of `src`: counted, then read again.
pub fn last<D: Disk>(n: usize, src: Src<'_>, vol: &mut Volume<'_, D>, out: &mut dyn Write) -> Result<(), Bad> {
    let mut total = 0usize;
    lines(src, vol, &mut |_| {
        total += 1;
        true
    })?;
    let skip = total.saturating_sub(n);
    let mut i = 0;
    lines(src, vol, &mut |line| {
        i += 1;
        i <= skip || put(out, line).is_ok()
    })
}

/// Lines, words and bytes in `src`.
pub fn count<D: Disk>(src: Src<'_>, vol: &mut Volume<'_, D>) -> Result<[u64; 3], Bad> {
    let mut c = [0u64; 3];
    let mut in_word = false;
    chunks(src, vol, &mut |piece| {
        for &b in piece {
            c[0] += (b == b'\n') as u64;
            let space = b.is_ascii_whitespace();
            c[1] += (!space && !in_word) as u64;
            in_word = !space;
        }
        c[2] += piece.len() as u64;
        true
    })?;
    Ok(c)
}

/// `sort`'s options.
#[derive(Clone, Copy, Default)]
pub struct Sort {
    /// `-r`, `/r`: last first.
    pub reverse: bool,
    /// `-n`: by the number the line starts with.
    pub numbers: bool,
    /// `-u`: each line once.
    pub unique: bool,
    /// `-f`: letters of any case are the same.
    pub fold: bool,
}

/// `sort`'s lines, from one source after another, kept in `text`, with
/// where each is in `spans`.
pub struct Sorter<'a> {
    text: &'a mut [u8],
    spans: &'a mut [(u32, u32)],
    used: usize,
    count: usize,
}

impl<'a> Sorter<'a> {
    pub fn new(text: &'a mut [u8], spans: &'a mut [(u32, u32)]) -> Sorter<'a> {
        Sorter { text, spans, used: 0, count: 0 }
    }

    /// Takes the lines of `src`.
    pub fn add<D: Disk>(&mut self, src: Src<'_>, vol: &mut Volume<'_, D>) -> Result<(), Bad> {
        let mut full = false;
        let Sorter { text, spans, used, count } = self;
        lines(src, vol, &mut |line| {
            if *count == spans.len() || *used + line.len() > text.len() {
                full = true;
                return false;
            }
            text[*used..*used + line.len()].copy_from_slice(line);
            spans[*count] = (*used as u32, line.len() as u32);
            *used += line.len();
            *count += 1;
            true
        })?;
        if full { Err(Bad::TooBig) } else { Ok(()) }
    }

    /// The lines taken, in order.
    pub fn out(self, o: Sort, out: &mut dyn Write) {
        let text = &*self.text;
        let get = |s: (u32, u32)| &text[s.0 as usize..(s.0 + s.1) as usize];
        // Unstable, so the place in the text decides between equal lines.
        self.spans[..self.count].sort_unstable_by(|&a, &b| {
            let c = compare(o, get(a), get(b)).then(a.0.cmp(&b.0));
            if o.reverse { c.reverse() } else { c }
        });
        let mut last: Option<(u32, u32)> = None;
        for &s in &self.spans[..self.count] {
            if o.unique && last.is_some_and(|l| compare(o, get(l), get(s)).is_eq()) {
                continue;
            }
            if put(out, get(s)).is_err() {
                break;
            }
            last = Some(s);
        }
    }
}

/// The number `line` starts with (after spaces), as `sort -n` reads it.
fn number(line: &[u8]) -> i64 {
    let s = line.iter().position(|b| !b.is_ascii_whitespace()).map_or(&[][..], |i| &line[i..]);
    let (neg, digits) = match s.first() {
        Some(b'-') => (true, &s[1..]),
        _ => (false, s),
    };
    let mut n: i64 = 0;
    for &d in digits.iter().take_while(|d| d.is_ascii_digit()) {
        n = n.saturating_mul(10).saturating_add((d - b'0') as i64);
    }
    if neg { -n } else { n }
}

fn compare(o: Sort, a: &[u8], b: &[u8]) -> core::cmp::Ordering {
    let by_number = if o.numbers { number(a).cmp(&number(b)) } else { core::cmp::Ordering::Equal };
    let by_text = if o.fold { a.iter().map(|&c| lower(c)).cmp(b.iter().map(|&c| lower(c))) } else { a.cmp(b) };
    by_number.then(by_text)
}

/// The lines of `src`, each once when the same line follows it: with
/// `counts`, how many times before each.
pub fn unique<D: Disk>(counts: bool, fold: bool, src: Src<'_>, vol: &mut Volume<'_, D>, out: &mut dyn Write) -> Result<(), Bad> {
    let mut prev = [0u8; LINE];
    let mut prev_len = None::<usize>;
    let mut times = 0usize;
    let say = |out: &mut dyn Write, line: &[u8], times: usize| {
        if counts {
            let _ = write!(out, "{:>7} ", times);
        }
        put(out, line).is_ok()
    };
    lines(src, vol, &mut |line| {
        if let Some(n) = prev_len {
            let same = if fold { prev[..n].eq_ignore_ascii_case(line) } else { &prev[..n] == line };
            if same {
                times += 1;
                return true;
            }
            if !say(out, &prev[..n], times) {
                return false;
            }
        }
        prev[..line.len()].copy_from_slice(line);
        prev_len = Some(line.len());
        times = 1;
        true
    })?;
    if let Some(n) = prev_len {
        say(out, &prev[..n], times);
    }
    Ok(())
}

/// Whether `name` fits `pattern`: `*` stands for any text, `?` for one
/// character, as in Linux's and Windows' shells. With `fold`, letters of
/// any case.
pub fn fits(pattern: &str, name: &str, fold: bool) -> bool {
    let same = |a: char, b: char| if fold { a.eq_ignore_ascii_case(&b) } else { a == b };
    let (p, n): (&[u8], &[u8]) = (pattern.as_bytes(), name.as_bytes());
    // Back to the last `*` on a mismatch: linear in practice, and never
    // more than len(p) * len(n) steps.
    let (mut i, mut j) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while j < n.len() {
        let pc = pattern[i..].chars().next();
        let nc = name[j..].chars().next().unwrap_or('\0');
        match pc {
            Some('*') => {
                star = Some((i + 1, j));
                i += 1;
            }
            Some(c) if c == '?' || same(c, nc) => {
                i += c.len_utf8();
                j += nc.len_utf8();
            }
            _ => match star {
                Some((si, sj)) => {
                    let skip = name[sj..].chars().next().map_or(1, char::len_utf8);
                    star = Some((si, sj + skip));
                    i = si;
                    j = sj + skip;
                }
                None => return false,
            },
        }
    }
    p[i..].iter().all(|&c| c == b'*')
}

/// Whether `word` has `*` or `?` in it.
pub fn is_pattern(word: &str) -> bool {
    word.contains(['*', '?'])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns() {
        assert!(fits("*.txt", "a.txt", false));
        assert!(!fits("*.txt", "a.txt.bak", false));
        assert!(fits("a?c", "abc", false) && !fits("a?c", "ac", false));
        assert!(fits("*", "x", false) && fits(".*", ".hidden", false) && !fits(".*", "x", false));
        assert!(fits("*a*b*", "xxaxxbxx", false) && !fits("*a*b*", "xxbxxaxx", false));
        assert!(fits("*.TXT", "a.txt", true) && !fits("*.TXT", "a.txt", false));
        assert!(fits("é*", "été", false) && fits("?t?", "été", false));
        assert!(fits("**", "", false) && !fits("?", "", false));
        // Many stars and a near miss: still quick.
        let long = "a".repeat(200);
        assert!(!fits(&("*a".repeat(50) + "b"), &long, false));
    }

    #[test]
    fn numbers_at_the_start() {
        assert_eq!(number(b"  42 apples"), 42);
        assert_eq!(number(b"-7"), -7);
        assert_eq!(number(b"x"), 0);
        assert_eq!(number(b"99999999999999999999999"), i64::MAX);
    }

    #[test]
    fn holding_text() {
        assert!(holds(b"Hello world", b"world", false));
        assert!(!holds(b"Hello world", b"World", false) && holds(b"Hello world", b"WORLD", true));
        assert!(holds(b"", b"", false) && !holds(b"", b"a", false));
    }
}
