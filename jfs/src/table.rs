//! The file table as text: one line per entry.
//!
//! ```text
//! folder /arcane
//! file 81 120 /arcane/home/welcome.txt
//! link 90 10 /arcane/linux/root/.wine/dosdevices/c:
//! ```
//!
//! The path is the rest of the line, so it may hold spaces.

use crate::{Entry, Error, Kind, MAX_PATH};

/// Longest table line: `file 4294967295 4294967295 ` + path + `\n`.
pub const MAX_LINE: usize = 27 + MAX_PATH + 1;

/// Parses one line (without its `\n`): the entry, and its path.
pub fn parse_line(line: &[u8]) -> Result<(Entry, &str), Error> {
    let text = core::str::from_utf8(line).map_err(|_| Error::BadTable)?;
    let (entry, path) = if let Some(path) = text.strip_prefix("folder ") {
        (Entry::new(Kind::Folder, 0, 0), path)
    } else if let Some((kind, rest)) = text.strip_prefix("file ").map(|r| (Kind::File, r)).or_else(|| text.strip_prefix("link ").map(|r| (Kind::Link, r))) {
        let mut words = rest.splitn(3, ' ');
        let start = number(words.next())?;
        let size = number(words.next())?;
        let path = words.next().ok_or(Error::BadTable)?;
        (Entry::new(kind, start, size), path)
    } else {
        return Err(Error::BadTable);
    };
    if path.len() > MAX_PATH {
        return Err(Error::BadTable);
    }
    Ok((entry, path))
}

fn number(word: Option<&str>) -> Result<u32, Error> {
    let w = word.ok_or(Error::BadTable)?;
    if w.is_empty() || !w.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Error::BadTable);
    }
    w.parse().map_err(|_| Error::BadTable)
}

/// The length of an entry's line, with its `\n`, if its path were `path_len` long.
pub fn line_len(e: &Entry, path_len: usize) -> usize {
    match e.kind {
        Kind::Folder => 7 + path_len + 1,
        Kind::File | Kind::Link => 5 + digits(e.start) + 1 + digits(e.size) + 1 + path_len + 1,
    }
}

fn digits(mut n: u32) -> usize {
    let mut d = 1;
    while n >= 10 {
        n /= 10;
        d += 1;
    }
    d
}

/// Writes one line (with its `\n`) through `put`.
pub fn write_line(e: &Entry, path: &str, put: &mut impl FnMut(&[u8]) -> Result<(), Error>) -> Result<(), Error> {
    match e.kind {
        Kind::Folder => put(b"folder ")?,
        Kind::File | Kind::Link => {
            put(if e.kind == Kind::Link { b"link " } else { b"file " })?;
            put(decimal(e.start, &mut [0; 10]))?;
            put(b" ")?;
            put(decimal(e.size, &mut [0; 10]))?;
            put(b" ")?;
        }
    }
    put(path.as_bytes())?;
    put(b"\n")
}

pub fn decimal(mut n: u32, buf: &mut [u8; 10]) -> &[u8] {
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            return &buf[i..];
        }
    }
}
