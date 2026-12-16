//! The file table as text: one line per entry.
//!
//! ```text
//! folder /jiro
//! file 81 120 /jiro/home/welcome.txt
//! ```

use crate::{Entry, Error, Kind, MAX_PATH};

/// Longest table line: `file 4294967295 4294967295 ` + path.
pub const MAX_LINE: usize = 27 + MAX_PATH;

/// Parses one line (without its `\n`).
pub fn parse_line(line: &[u8]) -> Result<Entry, Error> {
    let text = core::str::from_utf8(line).map_err(|_| Error::BadTable)?;
    let mut words = text.split(' ');
    let entry = match words.next() {
        Some("folder") => {
            let path = words.next().ok_or(Error::BadTable)?;
            Entry::new(Kind::Folder, 0, 0, path)
        }
        Some("file") => {
            let start = number(words.next())?;
            let size = number(words.next())?;
            let path = words.next().ok_or(Error::BadTable)?;
            Entry::new(Kind::File, start, size, path)
        }
        _ => return Err(Error::BadTable),
    };
    if words.next().is_some() {
        return Err(Error::BadTable);
    }
    entry.ok_or(Error::BadTable)
}

fn number(word: Option<&str>) -> Result<u32, Error> {
    let w = word.ok_or(Error::BadTable)?;
    if w.is_empty() || !w.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Error::BadTable);
    }
    w.parse().map_err(|_| Error::BadTable)
}

/// Writes one line (with its `\n`) through `put`.
pub fn write_line(e: &Entry, put: &mut impl FnMut(&[u8]) -> Result<(), Error>) -> Result<(), Error> {
    match e.kind {
        Kind::Folder => put(b"folder ")?,
        Kind::File => {
            put(b"file ")?;
            put(decimal(e.start, &mut [0; 10]))?;
            put(b" ")?;
            put(decimal(e.size, &mut [0; 10]))?;
            put(b" ")?;
        }
    }
    put(e.path().as_bytes())?;
    put(b"\n")
}

fn decimal(mut n: u32, buf: &mut [u8; 10]) -> &[u8] {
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
