//! HTTP/1.1 (RFC 9112), the client side: building a request and reading a
//! reply that came back over a connection the server closes.
//!
//! [`parse`] is meant to be called on everything received so far: it says
//! [`HttpError::Incomplete`] until the reply is whole (Content-Length or
//! the last chunk reached), so the caller can stop reading early. A body
//! over [`MAX_BODY`] is [`HttpError::TooBig`]; [`parse_partial`] then gives
//! what arrived, cut, so tabi can show it with a notice.

use crate::url::Url;
use alloc::string::String;
use alloc::vec::Vec;

/// The name tabi gives sites: Firefox's (its ESR release, as Tor Browser
/// does), so sites send tabi the pages they send Firefox, plus tabi's own.
pub const USER_AGENT: &str = "Mozilla/5.0 (X11; arcane x86_64; rv:153.0) Gecko/20100101 Firefox/153.0 tabi/0.1";

/// The largest body tabi takes: 8 MiB.
pub const MAX_BODY: usize = 8 << 20;

/// The largest header block (status line and fields): 64 KiB.
pub const MAX_HEADER: usize = 64 << 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpError {
    /// More bytes are needed.
    Incomplete,
    /// Not an HTTP/1.x reply, or framing that cannot be trusted
    /// (conflicting Content-Length, a broken chunk size).
    Bad,
    /// The header block is over [`MAX_HEADER`] or the body over [`MAX_BODY`].
    TooBig,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    /// Field names lowercase, values trimmed, in the order received.
    pub headers: Vec<(String, String)>,
    /// The body, with chunked framing removed.
    pub body: Vec<u8>,
}

impl Response {
    /// The first value of a header field, name compared without case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// Where a redirect (301, 302, 303, 307, 308) points.
    pub fn location(&self) -> Option<&str> {
        if matches!(self.status, 301 | 302 | 303 | 307 | 308) {
            self.header("location").map(str::trim).filter(|l| !l.is_empty())
        } else {
            None
        }
    }

    /// The `charset` parameter of Content-Type, lowercase, quotes removed.
    pub fn charset(&self) -> Option<String> {
        let ct = self.header("content-type")?;
        for param in ct.split(';').skip(1) {
            let (k, v) = match param.find('=') {
                Some(i) => (&param[..i], &param[i + 1..]),
                None => continue,
            };
            if k.trim().eq_ignore_ascii_case("charset") {
                let v = v.trim().trim_matches(|c| c == '"' || c == '\'').trim();
                if !v.is_empty() {
                    return Some(v.to_ascii_lowercase());
                }
            }
        }
        None
    }

    /// The media type of Content-Type without parameters, lowercase
    /// ("text/html").
    pub fn content_type(&self) -> Option<String> {
        let ct = self.header("content-type")?;
        let t = ct.split(';').next().unwrap_or("").trim();
        if t.is_empty() { None } else { Some(t.to_ascii_lowercase()) }
    }
}

/// Bytes of an HTTP/1.1 request for `url`: Host, `Connection: close`,
/// `Accept-Encoding: identity` (tabi cannot inflate), the User-Agent, and
/// Content-Length (plus Content-Type) when there is a body or the method is
/// POST. Control characters, spaces and CR/LF in any field are removed or
/// escaped, so a page cannot add header lines.
pub fn request(method: &str, url: &Url, body: Option<&[u8]>, content_type: Option<&str>) -> Vec<u8> {
    let mut m: String = method.chars().filter(|c| c.is_ascii_alphabetic()).collect();
    m.make_ascii_uppercase();
    if m.is_empty() {
        m.push_str("GET");
    }
    let mut out = Vec::with_capacity(256 + body.map_or(0, |b| b.len()));
    out.extend_from_slice(m.as_bytes());
    out.push(b' ');
    let path = if url.path.starts_with('/') { url.path.as_str() } else { "/" };
    for &b in path.as_bytes() {
        if b <= b' ' || b >= 0x7f || b == b'#' {
            let h = b"0123456789ABCDEF";
            out.extend_from_slice(&[b'%', h[(b >> 4) as usize], h[(b & 15) as usize]]);
        } else {
            out.push(b);
        }
    }
    out.extend_from_slice(b" HTTP/1.1\r\nHost: ");
    push_field(&mut out, &url.host_port());
    out.extend_from_slice(b"\r\nUser-Agent: ");
    out.extend_from_slice(USER_AGENT.as_bytes());
    out.extend_from_slice(
        b"\r\nAccept: text/html,application/xhtml+xml,text/plain;q=0.9,text/css;q=0.8,*/*;q=0.5\r\n\
          Accept-Language: ",
    );
    out.extend_from_slice(match lang::current() {
        1 => b"fr, en;q=0.8, *;q=0.5",
        2 => b"es, en;q=0.8, *;q=0.5",
        3 => b"de, en;q=0.8, *;q=0.5",
        _ => b"en, fr;q=0.8, *;q=0.5",
    });
    out.extend_from_slice(
        b"\r\nAccept-Encoding: identity\r\nSec-GPC: 1\r\nConnection: close\r\n",
    );
    if body.is_some() || m == "POST" || m == "PUT" {
        let body = body.unwrap_or(&[]);
        if let Some(ct) = content_type {
            out.extend_from_slice(b"Content-Type: ");
            push_field(&mut out, ct);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"Content-Length: ");
        out.extend_from_slice(decimal(body.len()).as_bytes());
        out.extend_from_slice(b"\r\n\r\n");
        out.extend_from_slice(body);
    } else {
        out.extend_from_slice(b"\r\n");
    }
    out
}

fn push_field(out: &mut Vec<u8>, v: &str) {
    out.extend(v.bytes().filter(|&b| b >= b' ' && b != 0x7f));
}

fn decimal(mut n: usize) -> String {
    let mut digits = Vec::new();
    loop {
        digits.push(b'0' + (n % 10) as u8);
        n /= 10;
        if n == 0 {
            break;
        }
    }
    digits.iter().rev().map(|&d| d as char).collect()
}

/// Reads a whole reply. See the module comment.
pub fn parse(raw: &[u8]) -> Result<Response, HttpError> {
    parse_inner(raw, false)
}

/// Like [`parse`], for a reply that will get no more bytes (the reader hit
/// its cap or the server stopped mid-body): a body that is short or too big
/// is returned as far as it goes (at most [`MAX_BODY`] bytes). The header
/// block must still be whole and valid.
pub fn parse_partial(raw: &[u8]) -> Result<Response, HttpError> {
    parse_inner(raw, true)
}

/// True if `raw` is a whole reply whose end its own framing gives
/// (Content-Length, chunked, or no body at all). A reply that ends when
/// the server closes is whole only if the connection ended properly: when
/// it was cut (no TLS close_notify), the reply may be cut too.
pub fn framed(raw: &[u8]) -> bool {
    match parse(raw) {
        Ok(r) => {
            r.status == 204
                || r.status == 304
                || (100..200).contains(&r.status)
                || r.header("content-length").is_some()
                || r.header("transfer-encoding").is_some_and(|t| t.to_ascii_lowercase().contains("chunked"))
        }
        Err(_) => false,
    }
}

fn parse_inner(raw: &[u8], partial: bool) -> Result<Response, HttpError> {
    let mut start = 0;
    // A few interim 1xx replies (100 Continue) may come first.
    for _ in 0..8 {
        let (status, headers, body_start) = parse_head(&raw[start..])?;
        let rest = &raw[start + body_start..];
        if (100..200).contains(&status) && status != 101 {
            start += body_start;
            continue;
        }
        let mut resp = Response { status, headers, body: Vec::new() };
        if (100..200).contains(&status) || status == 204 || status == 304 {
            return Ok(resp);
        }
        let chunked = resp
            .header("transfer-encoding")
            .map(|te| te.rsplit(',').next().unwrap_or("").trim().eq_ignore_ascii_case("chunked"))
            .unwrap_or(false);
        if chunked {
            resp.body = dechunk(rest, partial)?;
            return Ok(resp);
        }
        let mut length: Option<usize> = None;
        for (n, v) in &resp.headers {
            if n != "content-length" {
                continue;
            }
            for part in v.split(',') {
                let part = part.trim();
                if part.is_empty() || part.len() > 18 || !part.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(HttpError::Bad);
                }
                let len = part.bytes().fold(0usize, |a, b| a * 10 + (b - b'0') as usize);
                if length.is_some_and(|l| l != len) {
                    return Err(HttpError::Bad);
                }
                length = Some(len);
            }
        }
        match length {
            Some(len) => {
                if len > MAX_BODY && !partial {
                    return Err(HttpError::TooBig);
                }
                let want = len.min(MAX_BODY);
                if rest.len() < want && !partial {
                    return Err(HttpError::Incomplete);
                }
                resp.body = rest[..want.min(rest.len())].to_vec();
            }
            None => {
                // Delimited by the server closing the connection.
                if rest.len() > MAX_BODY && !partial {
                    return Err(HttpError::TooBig);
                }
                resp.body = rest[..rest.len().min(MAX_BODY)].to_vec();
            }
        }
        return Ok(resp);
    }
    Err(HttpError::Bad)
}

type Fields = Vec<(String, String)>;

/// Status, fields and where the body starts.
fn parse_head(raw: &[u8]) -> Result<(u16, Fields, usize), HttpError> {
    // The end of the header block: an empty line (CRLF CRLF, or bare LFs).
    let limit = raw.len().min(MAX_HEADER);
    let mut end = None;
    let mut i = 0;
    while i < limit {
        if raw[i] == b'\n' {
            if raw.get(i + 1) == Some(&b'\n') {
                end = Some((i, i + 2));
                break;
            }
            if raw.get(i + 1) == Some(&b'\r') && raw.get(i + 2) == Some(&b'\n') {
                end = Some((i, i + 3));
                break;
            }
        }
        i += 1;
    }
    let (head_end, body_start) = match end {
        Some(e) => e,
        None if raw.len() >= MAX_HEADER => return Err(HttpError::TooBig),
        None => {
            // Not whole yet; but reject garbage early.
            let n = raw.len().min(5);
            if raw[..n] != b"HTTP/"[..n] {
                return Err(HttpError::Bad);
            }
            return Err(HttpError::Incomplete);
        }
    };
    let head = &raw[..head_end];
    let mut lines = head.split(|&b| b == b'\n').map(|l| l.strip_suffix(b"\r").unwrap_or(l));
    let status_line = lines.next().ok_or(HttpError::Bad)?;
    let status = parse_status_line(status_line)?;
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if line[0] == b' ' || line[0] == b'\t' {
            // Obsolete line folding: continues the previous field.
            if let Some((_, v)) = headers.last_mut() {
                let more = text(trim(line));
                if !more.is_empty() {
                    v.push(' ');
                    v.push_str(&more);
                }
            }
            continue;
        }
        let colon = match line.iter().position(|&b| b == b':') {
            Some(c) => c,
            None => continue,
        };
        let name = &line[..colon];
        if name.is_empty() || !name.iter().all(|&b| is_token(b)) {
            continue;
        }
        if headers.len() >= 256 {
            return Err(HttpError::TooBig);
        }
        let mut n = text(name);
        n.make_ascii_lowercase();
        headers.push((n, text(trim(&line[colon + 1..]))));
    }
    Ok((status, headers, body_start))
}

fn parse_status_line(line: &[u8]) -> Result<u16, HttpError> {
    let rest = line.strip_prefix(b"HTTP/").ok_or(HttpError::Bad)?;
    let sp = rest.iter().position(|&b| b == b' ').ok_or(HttpError::Bad)?;
    let version = &rest[..sp];
    if version.len() != 3 || !version[0].is_ascii_digit() || version[1] != b'.' || !version[2].is_ascii_digit() {
        return Err(HttpError::Bad);
    }
    let code = &rest[sp + 1..];
    if code.len() < 3 || !code[..3].iter().all(|b| b.is_ascii_digit()) || code.get(3).is_some_and(|&b| b != b' ') {
        return Err(HttpError::Bad);
    }
    let n = code[..3].iter().fold(0u16, |a, &b| a * 10 + (b - b'0') as u16);
    if !(100..=599).contains(&n) {
        return Err(HttpError::Bad);
    }
    Ok(n)
}

fn is_token(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}

fn trim(mut s: &[u8]) -> &[u8] {
    while let [b' ' | b'\t', r @ ..] = s {
        s = r;
    }
    while let [r @ .., b' ' | b'\t'] = s {
        s = r;
    }
    s
}

/// Field bytes as text: UTF-8 when valid, else each byte as Latin-1.
fn text(b: &[u8]) -> String {
    match core::str::from_utf8(b) {
        Ok(s) => String::from(s),
        Err(_) => b.iter().map(|&c| c as char).collect(),
    }
}

/// Removes chunked framing. Chunk extensions and trailer fields are skipped.
fn dechunk(mut rest: &[u8], partial: bool) -> Result<Vec<u8>, HttpError> {
    let mut body = Vec::new();
    loop {
        let nl = match rest.iter().take(1024).position(|&b| b == b'\n') {
            Some(i) => i,
            None if rest.len() >= 1024 => return Err(HttpError::Bad),
            None => return if partial { Ok(body) } else { Err(HttpError::Incomplete) },
        };
        let line = rest[..nl].strip_suffix(b"\r").unwrap_or(&rest[..nl]);
        let size_part = line.split(|&b| b == b';').next().unwrap_or(&[]);
        let size_part = trim(size_part);
        if size_part.is_empty() || size_part.len() > 15 {
            return Err(HttpError::Bad);
        }
        let mut size = 0usize;
        for &b in size_part {
            let d = match b {
                b'0'..=b'9' => b - b'0',
                b'a'..=b'f' => b - b'a' + 10,
                b'A'..=b'F' => b - b'A' + 10,
                _ => return Err(HttpError::Bad),
            };
            size = size * 16 + d as usize;
        }
        rest = &rest[nl + 1..];
        if size == 0 {
            // Trailer fields up to an empty line; a reply cut here is whole
            // enough, as all the data has come.
            return Ok(body);
        }
        if body.len() + size > MAX_BODY {
            if partial {
                let room = MAX_BODY - body.len();
                body.extend_from_slice(&rest[..room.min(rest.len())]);
                return Ok(body);
            }
            return Err(HttpError::TooBig);
        }
        if rest.len() < size {
            if partial {
                body.extend_from_slice(rest);
                return Ok(body);
            }
            return Err(HttpError::Incomplete);
        }
        body.extend_from_slice(&rest[..size]);
        rest = &rest[size..];
        // The CRLF after the data.
        if rest.starts_with(b"\r\n") {
            rest = &rest[2..];
        } else if rest.starts_with(b"\n") {
            rest = &rest[1..];
        } else if rest.is_empty() || rest == b"\r" {
            return if partial { Ok(body) } else { Err(HttpError::Incomplete) };
        } else {
            return Err(HttpError::Bad);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req_text(m: &str, url: &str, body: Option<&[u8]>, ct: Option<&str>) -> String {
        String::from_utf8(request(m, &Url::parse(url).unwrap(), body, ct)).unwrap()
    }

    #[test]
    fn get_request() {
        let r = req_text("get", "https://Example.com/a?b=c#frag", None, None);
        assert!(r.starts_with("GET /a?b=c HTTP/1.1\r\nHost: example.com\r\n"), "{r}");
        assert!(r.contains("\r\nUser-Agent: Mozilla/5.0 (X11; arcane x86_64; rv:153.0) Gecko/20100101 Firefox/153.0 tabi/0.1\r\n"));
        // Global Privacy Control, as Firefox sends it: do not sell or share.
        assert!(r.contains("\r\nSec-GPC: 1\r\n"));
        assert!(!r.contains("Referer") && !r.contains("Cookie"));
        assert!(r.contains("\r\nAccept-Encoding: identity\r\n"));
        assert!(r.contains("\r\nConnection: close\r\n"));
        assert!(r.contains("\r\nAccept: text/html"));
        assert!(!r.contains("Content-Length"));
        assert!(r.ends_with("\r\n\r\n"));
    }

    #[test]
    fn port_in_host_header() {
        let r = req_text("GET", "https://a.org:8443/", None, None);
        assert!(r.contains("\r\nHost: a.org:8443\r\n"));
    }

    #[test]
    fn post_request() {
        let r = req_text("POST", "https://a.org/f", Some(b"q=a+b"), Some("application/x-www-form-urlencoded"));
        assert!(r.starts_with("POST /f HTTP/1.1\r\n"));
        assert!(r.contains("\r\nContent-Type: application/x-www-form-urlencoded\r\n"));
        assert!(r.ends_with("\r\nContent-Length: 5\r\n\r\nq=a+b"), "{r}");
        let empty = req_text("POST", "https://a.org/f", None, None);
        assert!(empty.ends_with("Content-Length: 0\r\n\r\n"));
    }

    #[test]
    fn request_cannot_be_split() {
        let mut url = Url::parse("https://a.org/").unwrap();
        url.path = String::from("/x HTTP/1.1\r\nEvil: 1\r\n");
        url.host = String::from("a.org\r\nEvil: 2");
        let r = String::from_utf8(request("G\r\nET", &url, None, Some("a\r\nb"))).unwrap();
        assert!(!r.contains("\r\nEvil"), "{r}");
        assert!(r.starts_with("GET /x%20HTTP/1.1%0D%0AEvil:%201%0D%0A HTTP/1.1\r\n"), "{r}");
    }

    #[test]
    fn content_length_reply() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=\"ISO-8859-1\"\r\nContent-Length: 5\r\n\r\nhelloEXTRA";
        let r = parse(raw).unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.body, b"hello");
        assert_eq!(r.header("CONTENT-type"), Some("text/html; charset=\"ISO-8859-1\""));
        assert_eq!(r.charset().as_deref(), Some("iso-8859-1"));
        assert_eq!(r.content_type().as_deref(), Some("text/html"));
        assert_eq!(parse(&raw[..raw.len() - 8]), Err(HttpError::Incomplete));
    }

    #[test]
    fn incomplete_head() {
        assert_eq!(parse(b""), Err(HttpError::Incomplete));
        assert_eq!(parse(b"HTT"), Err(HttpError::Incomplete));
        assert_eq!(parse(b"HTTP/1.1 200 OK\r\nA: b\r\n"), Err(HttpError::Incomplete));
        assert_eq!(parse(b"SSH-2.0-x\r\n"), Err(HttpError::Bad));
    }

    #[test]
    fn bad_status_lines() {
        for raw in [
            &b"HTTP/1.1 2000 OK\r\n\r\n"[..],
            b"HTTP/1.1 20 OK\r\n\r\n",
            b"HTTP/1.1 abc\r\n\r\n",
            b"HTTP/11 200 OK\r\n\r\n",
            b"HTTP/1.1 099 x\r\n\r\n",
            b"<html>\n\n",
        ] {
            assert_eq!(parse(raw), Err(HttpError::Bad));
        }
        assert_eq!(parse(b"HTTP/1.0 404\r\n\r\nnot found").unwrap().status, 404);
    }

    #[test]
    fn close_delimited() {
        let r = parse(b"HTTP/1.0 200 OK\nServer: x\n\nall the rest").unwrap();
        assert_eq!(r.body, b"all the rest");
        assert_eq!(r.header("server"), Some("x"));
    }

    #[test]
    fn chunked() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5;ext=1\r\nhello\r\n7\r\n, world\r\n0\r\nTrailer: x\r\n\r\n";
        let r = parse(raw).unwrap();
        assert_eq!(r.body, b"hello, world");
        // Every cut before the last chunk is incomplete, never an error.
        let last = raw.len() - b"0\r\nTrailer: x\r\n\r\n".len();
        for n in 0..last {
            assert_eq!(parse(&raw[..n]), Err(HttpError::Incomplete), "cut at {n}");
        }
        assert_eq!(parse_partial(&raw[..last - 4]).unwrap().body, b"hello, wor");
    }

    #[test]
    fn chunked_wins_over_length() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nok\r\n0\r\n\r\n";
        assert_eq!(parse(raw).unwrap().body, b"ok");
    }

    #[test]
    fn bad_chunks() {
        let head = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        for tail in [&b"zz\r\n"[..], b"5\r\nhelloXX", b"ffffffffffffffffffff\r\n", b"\r\n"] {
            let mut raw = head.clone();
            raw.extend_from_slice(tail);
            assert_eq!(parse(&raw), Err(HttpError::Bad), "{:?}", core::str::from_utf8(tail));
        }
    }

    #[test]
    fn endless_chunks_are_too_big() {
        let mut raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        let chunk = alloc::vec![b'a'; 0x10000];
        while raw.len() < MAX_BODY + 0x20000 {
            raw.extend_from_slice(b"10000\r\n");
            raw.extend_from_slice(&chunk);
            raw.extend_from_slice(b"\r\n");
        }
        assert_eq!(parse(&raw), Err(HttpError::TooBig));
        assert_eq!(parse_partial(&raw).unwrap().body.len(), MAX_BODY);
    }

    #[test]
    fn huge_length_is_too_big() {
        assert_eq!(parse(b"HTTP/1.1 200 OK\r\nContent-Length: 99999999999\r\n\r\nx"), Err(HttpError::TooBig));
        let r = parse_partial(b"HTTP/1.1 200 OK\r\nContent-Length: 99999999999\r\n\r\nxyz").unwrap();
        assert_eq!(r.body, b"xyz");
    }

    #[test]
    fn conflicting_lengths() {
        assert_eq!(parse(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab"), Err(HttpError::Bad));
        assert_eq!(parse(b"HTTP/1.1 200 OK\r\nContent-Length: 2, 2\r\n\r\nab").unwrap().body, b"ab");
        assert_eq!(parse(b"HTTP/1.1 200 OK\r\nContent-Length: -1\r\n\r\nab"), Err(HttpError::Bad));
    }

    #[test]
    fn header_block_cap() {
        let mut raw = b"HTTP/1.1 200 OK\r\n".to_vec();
        while raw.len() < MAX_HEADER + 10 {
            raw.extend_from_slice(b"X-Pad: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\r\n");
        }
        assert_eq!(parse(&raw), Err(HttpError::TooBig));
    }

    #[test]
    fn fuzz_never_panics() {
        const P: &[&[u8]] = &[
            b"HTTP/1.1 200 OK\r\n", b"HTTP/1.0 301 x\n", b"Content-Length: ", b"Transfer-Encoding: chunked\r\n",
            b"5", b"0", b"ff", b"\r\n", b"\n", b":", b" ", b";", b"hello", b",", b"\xff", b"-1", b"99999999999999999999",
        ];
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for _ in 0..5000 {
            let mut raw = Vec::new();
            for _ in 0..(next() % 20) {
                if next() % 6 == 0 {
                    raw.push(next() as u8);
                } else {
                    raw.extend_from_slice(P[(next() % P.len() as u64) as usize]);
                }
            }
            for r in [parse(&raw), parse_partial(&raw)].into_iter().flatten() {
                assert!(r.body.len() <= MAX_BODY);
                let _ = (r.location(), r.charset(), r.content_type());
            }
        }
    }

    #[test]
    fn redirects() {
        let r = parse(b"HTTP/1.1 301 Moved\r\nLocation:  /new \r\nContent-Length: 0\r\n\r\n").unwrap();
        assert_eq!(r.location(), Some("/new"));
        let ok = parse(b"HTTP/1.1 200 OK\r\nLocation: /x\r\nContent-Length: 0\r\n\r\n").unwrap();
        assert_eq!(ok.location(), None);
    }

    #[test]
    fn interim_and_bodiless() {
        let r = parse(b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").unwrap();
        assert_eq!((r.status, r.body.as_slice()), (200, &b"ok"[..]));
        let r = parse(b"HTTP/1.1 304 Not Modified\r\nContent-Length: 50\r\n\r\n").unwrap();
        assert!(r.body.is_empty());
        let r = parse(b"HTTP/1.1 204 No Content\r\n\r\n").unwrap();
        assert_eq!(r.status, 204);
    }

    #[test]
    fn odd_fields() {
        let raw = b"HTTP/1.1 200 OK\r\nX-Folded: a\r\n  b\r\nno colon line\r\nBad Name: x\r\nX-Latin: caf\xe9\r\nContent-Length: 0\r\n\r\n";
        let r = parse(raw).unwrap();
        assert_eq!(r.header("x-folded"), Some("a b"));
        assert_eq!(r.header("bad name"), None);
        assert_eq!(r.header("x-latin"), Some("caf\u{e9}"));
        let r = parse(b"HTTP/1.1 200 OK\r\nContent-Type: text/html;charset=UTF-8\r\n\r\n").unwrap();
        assert_eq!(r.charset().as_deref(), Some("utf-8"));
        let r = parse(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n").unwrap();
        assert_eq!(r.charset(), None);
    }

    #[test]
    fn framed_replies() {
        assert!(framed(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi"));
        assert!(framed(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhi\r\n0\r\n\r\n"));
        assert!(framed(b"HTTP/1.1 304 Not Modified\r\n\r\n"));
        // Cut short, or only ended by the close: not known to be whole.
        assert!(!framed(b"HTTP/1.1 200 OK\r\nContent-Length: 20\r\n\r\nhi"));
        assert!(!framed(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n20\r\nhi"));
        assert!(!framed(b"HTTP/1.0 200 OK\r\n\r\nhi"));
    }
}
