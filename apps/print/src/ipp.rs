//! The Internet Printing Protocol (RFC 8010: how it is written, RFC 8011:
//! what it says) over HTTP/1.1. What the printer says is not trusted: its
//! answer has a longest length and a latest time.

use alloc::string::String;
use alloc::vec::Vec;
use alloc::{format, vec};

use jinxed::printers::Place;

/// The connection and the clock (the tests have their own).
pub trait Net {
    fn send(&mut self, b: &[u8]) -> Result<(), i64>;
    /// 0 at the end.
    fn receive(&mut self, b: &mut [u8]) -> Result<usize, i64>;
    fn now(&mut self) -> u64;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// `jrt::net`'s.
    Net(i64),
    /// It is no printer, or its answer makes no sense.
    Strange,
    /// HTTP's or IPP's number for no.
    Http(u16),
    Refused(u16),
}

pub const GET_PRINTER: u16 = 0x000B;
pub const PRINT_JOB: u16 = 0x0002;
pub const GET_JOB: u16 = 0x0009;

const CHARSET: u8 = 0x47;
const LANGUAGE: u8 = 0x48;
pub const URI: u8 = 0x45;
pub const KEYWORD: u8 = 0x44;
pub const NAME: u8 = 0x42;
pub const MIME: u8 = 0x49;
pub const INTEGER: u8 = 0x21;
pub const ENUM: u8 = 0x23;
pub const RESOLUTION: u8 = 0x32;

/// The longest answer read, and how long it may take.
const ANSWER_MAX: usize = 256 << 10;
const ANSWER_MS: u64 = 60_000;
const HEAD_MAX: usize = 16 << 10;
const VALUES_MAX: usize = 4096;

/// A request to the printer at `uri`: its operation, its number, and the
/// attributes after those each has. An empty name adds a value to the last.
pub fn request(op: u16, id: u32, uri: &str, more: &[(u8, &str, &[u8])]) -> Vec<u8> {
    let mut b = vec![2, 0];
    b.extend(op.to_be_bytes());
    b.extend(id.to_be_bytes());
    // The operation's attributes.
    b.push(1);
    let first: [(u8, &str, &[u8]); 3] = [(CHARSET, "attributes-charset", b"utf-8"), (LANGUAGE, "attributes-natural-language", b"en"), (URI, "printer-uri", uri.as_bytes())];
    for (tag, name, value) in first.iter().chain(more) {
        b.push(*tag);
        for part in [name.as_bytes(), value] {
            b.extend((part.len() as u16).to_be_bytes());
            b.extend(part);
        }
    }
    b.push(3);
    b
}

/// An answer's attributes.
#[derive(Debug, Default)]
pub struct Answer {
    /// The name, the kind and the bytes of each value.
    values: Vec<(String, u8, Vec<u8>)>,
}

impl Answer {
    pub fn all<'a>(&'a self, name: &'a str, tag: u8) -> impl Iterator<Item = &'a [u8]> {
        self.values.iter().filter(move |v| v.0 == name && v.1 == tag).map(|v| &v.2[..])
    }

    pub fn words<'a>(&'a self, name: &'a str, tag: u8) -> impl Iterator<Item = &'a str> {
        self.all(name, tag).filter_map(|v| core::str::from_utf8(v).ok())
    }

    pub fn number(&self, name: &str, tag: u8) -> Option<u32> {
        self.all(name, tag).next().and_then(|v| Some(u32::from_be_bytes(v.try_into().ok()?)))
    }

    /// The answer `b` to request `id`.
    pub fn read(b: &[u8], id: u32) -> Result<Answer, Error> {
        let status = match b.get(..8) {
            Some(h) if matches!(h[0], 1 | 2) && h[4..] == id.to_be_bytes() => u16::from_be_bytes([h[2], h[3]]),
            _ => return Err(Error::Strange),
        };
        if status >= 0x100 {
            return Err(Error::Refused(status));
        }
        let mut a = Answer::default();
        let mut left = &b[8..];
        let mut name = String::new();
        loop {
            let (&tag, rest) = left.split_first().ok_or(Error::Strange)?;
            left = rest;
            match tag {
                3 => return Ok(a),
                // Another group.
                0..=0xF => name.clear(),
                _ => {
                    let new = taken(&mut left)?;
                    let value = taken(&mut left)?;
                    if !new.is_empty() {
                        name = String::from_utf8_lossy(new).into_owned();
                    }
                    if a.values.len() == VALUES_MAX {
                        return Err(Error::Strange);
                    }
                    a.values.push((name.clone(), tag, value.to_vec()));
                }
            }
        }
    }
}

/// Bytes with their length before them.
fn taken<'a>(b: &mut &'a [u8]) -> Result<&'a [u8], Error> {
    let n = b.get(..2).map(|n| u16::from_be_bytes([n[0], n[1]]) as usize).ok_or(Error::Strange)?;
    let v = b.get(2..2 + n).ok_or(Error::Strange)?;
    *b = &b[2 + n..];
    Ok(v)
}

/// Sends the request `head`, and the document after it, to `at`; gives what
/// came back.
pub fn post(net: &mut impl Net, at: &Place, head: &[u8], document: &[u8]) -> Result<Vec<u8>, Error> {
    let host = if at.host.contains(':') { format!("[{}]", at.host) } else { at.host.into() };
    let first = format!(
        "POST {} HTTP/1.1\r\nHost: {host}:{}\r\nUser-Agent: arcane\r\nContent-Type: application/ipp\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        at.path,
        at.port,
        head.len() + document.len()
    );
    // Together, if they are short: some printers read no further than the
    // first segment.
    net.send(&[first.as_bytes(), head].concat()).map_err(Error::Net)?;
    for part in document.chunks(64 << 10) {
        net.send(part).map_err(Error::Net)?;
    }
    let until = net.now() + ANSWER_MS;
    let mut got = Vec::new();
    loop {
        // One that says "go on" first says the rest after it.
        if let Some(n) = got.windows(4).take(HEAD_MAX).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&got[..n]).into_owned();
            let status = head.strip_prefix("HTTP/1.").and_then(|h| h.get(2..5)).and_then(|s| s.parse().ok()).ok_or(Error::Strange)?;
            match status {
                100 => {
                    got.drain(..n + 4);
                    continue;
                }
                200 => return body(net, &head, got.split_off(n + 4), until),
                s => return Err(Error::Http(s)),
            }
        }
        if got.len() > HEAD_MAX || !more(net, &mut got, until)? {
            return Err(Error::Strange);
        }
    }
}

/// Reads on; false at the end.
fn more(net: &mut impl Net, got: &mut Vec<u8>, until: u64) -> Result<bool, Error> {
    if net.now() > until {
        return Err(Error::Net(jrt::net::TIMED_OUT));
    }
    let mut b = [0; 4096];
    let n = net.receive(&mut b).map_err(Error::Net)?;
    got.extend(&b[..n]);
    Ok(n > 0)
}

/// The body of an answer, of which `got` is there: in chunks, as long as it
/// says, or until the end.
fn body(net: &mut impl Net, head: &str, mut got: Vec<u8>, until: u64) -> Result<Vec<u8>, Error> {
    let field = |name: &str| head.lines().filter_map(|l| l.split_once(':')).find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim());
    let long = match field("content-length") {
        Some(n) => Some(n.parse::<usize>().map_err(|_| Error::Strange)?),
        None => None,
    };
    if field("transfer-encoding").is_some_and(|e| e.eq_ignore_ascii_case("chunked")) {
        let mut out = Vec::new();
        let mut at = 0;
        loop {
            let line = got[at..].windows(2).position(|w| w == b"\r\n");
            let size = match line {
                Some(n) => {
                    let s = core::str::from_utf8(&got[at..at + n]).ok().and_then(|s| usize::from_str_radix(s.split(';').next()?.trim(), 16).ok());
                    Some((s.filter(|s| *s <= ANSWER_MAX).ok_or(Error::Strange)?, at + n + 2))
                }
                None => None,
            };
            match size {
                Some((0, _)) => return Ok(out),
                Some((n, from)) if got.len() >= from + n + 2 => {
                    out.extend(&got[from..from + n]);
                    at = from + n + 2;
                }
                _ => {
                    if got.len() > ANSWER_MAX || !more(net, &mut got, until)? {
                        return Err(Error::Strange);
                    }
                }
            }
        }
    }
    while long.is_none_or(|n| got.len() < n) {
        if got.len() > ANSWER_MAX || long.is_some_and(|n| n > ANSWER_MAX) {
            return Err(Error::Strange);
        }
        if !more(net, &mut got, until)? {
            break;
        }
    }
    if long.is_some_and(|n| got.len() < n) { Err(Error::Strange) } else { Ok(got) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A printer that says this, some bytes at a time.
    pub struct Said {
        pub back: Vec<u8>,
        pub at: usize,
        pub step: usize,
        pub sent: Vec<u8>,
        pub time: u64,
    }

    impl Net for Said {
        fn send(&mut self, b: &[u8]) -> Result<(), i64> {
            self.sent.extend(b);
            Ok(())
        }
        fn receive(&mut self, b: &mut [u8]) -> Result<usize, i64> {
            let n = self.step.min(self.back.len() - self.at).min(b.len());
            b[..n].copy_from_slice(&self.back[self.at..self.at + n]);
            self.at += n;
            self.time += 100;
            Ok(n)
        }
        fn now(&mut self) -> u64 {
            self.time
        }
    }

    fn said(back: &[u8], step: usize) -> Said {
        Said { back: back.to_vec(), at: 0, step, sent: Vec::new(), time: 0 }
    }

    const AT: Place = Place { host: "10.0.2.2", port: 631, path: "/ipp/print" };

    #[test]
    fn a_request_is_as_the_rfc_has_it() {
        let b = request(GET_JOB, 7, "ipp://a/", &[(INTEGER, "job-id", &[0, 0, 1, 2]), (KEYWORD, "requested-attributes", b"a"), (KEYWORD, "", b"b")]);
        let want = b"\x02\0\0\x09\0\0\0\x07\x01\x47\0\x12attributes-charset\0\x05utf-8\x48\0\x1battributes-natural-language\0\x02en\x45\0\x0bprinter-uri\0\x08ipp://a/\x21\0\x06job-id\0\x04\0\0\x01\x02\x44\0\x14requested-attributes\0\x01a\x44\0\0\0\x01b\x03";
        assert_eq!(b, want);
    }

    #[test]
    fn answers_come_in_any_way_http_has() {
        for back in ["HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhellomore", "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\ntransfer-encoding: Chunked\r\n\r\n2;x=y\r\nhe\r\n3\r\nllo\r\n0\r\n\r\n", "HTTP/1.0 200 OK\r\n\r\nhello"] {
            for step in [5, 7, 4096] {
                let mut n = said(back.as_bytes(), step);
                let got = post(&mut n, &AT, b"head", b"document").unwrap();
                assert_eq!(&got[..5], b"hello", "{back} {step}");
                let sent = String::from_utf8(n.sent).unwrap();
                assert!(sent.starts_with("POST /ipp/print HTTP/1.1\r\nHost: 10.0.2.2:631\r\n") && sent.contains("\r\nContent-Length: 12\r\n") && sent.ends_with("\r\n\r\nheaddocument"));
            }
        }
    }

    #[test]
    fn a_printer_that_lies_is_let_go() {
        let endless = [&b"HTTP/1.1 200 OK\r\n\r\n"[..], &vec![7; 1 << 20]].concat();
        let heads = vec![b'a'; 1 << 20];
        let short = b"HTTP/1.1 200 OK\r\nContent-Length: 99\r\n\r\nhello";
        let huge = b"HTTP/1.1 200 OK\r\nContent-Length: 99999999999\r\n\r\nhello";
        let chunk = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffff\r\nx";
        for b in [&endless[..], &heads, short, huge, chunk, b"", b"HTTP/1.1 ", b"HTTP/1.1 200 OK\r\nContent-Length: -1\r\n\r\n"] {
            assert_eq!(post(&mut said(b, 4096), &AT, b"", b""), Err(Error::Strange));
        }
        assert_eq!(post(&mut said(b"HTTP/1.1 404 No\r\n\r\n", 99), &AT, b"", b""), Err(Error::Http(404)));
        // A byte now and then is not waited for.
        assert_eq!(post(&mut said(&heads, 1), &AT, b"", b""), Err(Error::Net(jrt::net::TIMED_OUT)));
    }

    #[test]
    fn answers_are_read_and_broken_ones_refused() {
        let mut b = vec![2, 0, 0, 0, 0, 0, 0, 7, 1];
        b.extend(b"\x47\0\x12attributes-charset\0\x05utf-8\x04\x49\0\x03fmt\0\x03a/b\x49\0\0\0\x03c/d\x23\0\x05state\0\x04\0\0\0\x03\x03");
        let a = Answer::read(&b, 7).unwrap();
        assert_eq!(a.words("fmt", MIME).collect::<Vec<_>>(), ["a/b", "c/d"]);
        assert_eq!((a.number("state", ENUM), a.number("fmt", MIME), a.number("state", INTEGER)), (Some(3), None, None));
        assert!(matches!(Answer::read(&b, 8), Err(Error::Strange)));
        for n in 0..b.len() {
            assert!(matches!(Answer::read(&b[..n], 7), Err(Error::Strange)));
        }
        b[2..4].copy_from_slice(&[4, 0x0A]);
        assert!(matches!(Answer::read(&b, 7), Err(Error::Refused(0x040A))));
        let mut many = vec![2, 0, 0, 0, 0, 0, 0, 7, 1];
        many.extend([0x44, 0, 0, 0, 0].repeat(VALUES_MAX + 1));
        many.push(3);
        assert!(matches!(Answer::read(&many, 7), Err(Error::Strange)));
    }
}
