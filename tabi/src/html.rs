//! HTML → [`Dom`]: bytes are decoded to text ([`decode`]), cut into tokens
//! ([`tokenizer`]) and built into a tree ([`tree`]) the way the WHATWG HTML
//! standard describes, minus what a browser without JavaScript does not
//! need. The parser never fails and never panics: any input gives a
//! document with `html`, `head` and `body`.
//!
//! Limits, so a hostile page cannot exhaust arcane: elements nest at most
//! [`MAX_DEPTH`] deep (deeper ones become siblings), and a document holds at
//! most [`MAX_NODES`] nodes (parsing stops there). Nothing here recurses.

pub mod forms;
pub mod tokenizer;
pub mod tree;

use crate::dom::Dom;
use crate::entities::windows_1252;
use alloc::borrow::Cow;
use alloc::string::String;

pub use forms::{form_of, forms, selected_option, submission, Field, FieldKind, Form};

/// The deepest an element can nest (the `html` element is depth 1).
pub const MAX_DEPTH: usize = 256;

/// The most nodes in one document: with its styles and layout, about
/// 20 MiB at worst (a program on arcane has 64 MiB).
pub const MAX_NODES: usize = 60_000;

/// Parses a page. `charset` is the one from the HTTP Content-Type, if any.
pub fn parse(src: &[u8], charset: Option<&str>) -> Dom {
    let text = decode(src, charset);
    parse_str(&text)
}

/// Parses text that is already decoded.
pub fn parse_str(text: &str) -> Dom {
    let text = preprocess(text);
    tree::build(&text)
}

/// Text encodings tabi reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    /// Also used for ISO-8859-1, Latin-1 and ASCII, as browsers do.
    Windows1252,
    /// ISO-8859-15: Latin-1 with the euro sign and seven other letters.
    Latin9,
    Utf16Le,
    Utf16Be,
}

/// The encoding for a charset label ("utf-8", "ISO-8859-1", "latin1"...).
/// `None` for labels tabi does not know.
pub fn encoding_for_label(label: &str) -> Option<Encoding> {
    let l = label.trim().trim_matches(|c| c == '"' || c == '\'').trim().to_ascii_lowercase();
    match l.as_str() {
        "utf-8" | "utf8" | "unicode-1-1-utf-8" | "unicode11utf8" | "unicode20utf8" | "x-unicode20utf8" => {
            Some(Encoding::Utf8)
        }
        "windows-1252" | "cp1252" | "x-cp1252" | "iso-8859-1" | "iso8859-1" | "iso88591" | "iso_8859-1"
        | "iso_8859-1:1987" | "latin1" | "l1" | "ibm819" | "cp819" | "csisolatin1" | "iso-ir-100" | "us-ascii"
        | "ascii" | "ansi_x3.4-1968" => Some(Encoding::Windows1252),
        "iso-8859-15" | "iso8859-15" | "iso885915" | "iso_8859-15" | "latin9" | "latin-9" | "l9" => Some(Encoding::Latin9),
        "utf-16le" | "utf-16" => Some(Encoding::Utf16Le),
        "utf-16be" => Some(Encoding::Utf16Be),
        _ => None,
    }
}

/// Which encoding a page uses: a byte order mark first, then the HTTP
/// charset, then a `<meta charset>` near the top, else UTF-8.
pub fn sniff(src: &[u8], charset: Option<&str>) -> Encoding {
    if src.starts_with(b"\xEF\xBB\xBF") {
        return Encoding::Utf8;
    }
    if src.starts_with(b"\xFF\xFE") {
        return Encoding::Utf16Le;
    }
    if src.starts_with(b"\xFE\xFF") {
        return Encoding::Utf16Be;
    }
    if let Some(e) = charset.and_then(encoding_for_label) {
        return e;
    }
    match prescan(src).and_then(|l| encoding_for_label(&l)) {
        // A page cannot be UTF-16 if its meta tag was readable as ASCII.
        Some(Encoding::Utf16Le) | Some(Encoding::Utf16Be) => Encoding::Utf8,
        Some(e) => e,
        None => Encoding::Utf8,
    }
}

/// Bytes to text in the page's encoding. Invalid UTF-8 becomes U+FFFD.
pub fn decode(src: &[u8], charset: Option<&str>) -> String {
    match sniff(src, charset) {
        Encoding::Utf8 => {
            let s = src.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(src);
            String::from_utf8_lossy(s).into_owned()
        }
        Encoding::Windows1252 => src.iter().map(|&b| windows_1252(b)).collect(),
        Encoding::Latin9 => src
            .iter()
            .map(|&b| match b {
                0xA4 => '€',
                0xA6 => 'Š',
                0xA8 => 'š',
                0xB4 => 'Ž',
                0xB8 => 'ž',
                0xBC => 'Œ',
                0xBD => 'œ',
                0xBE => 'Ÿ',
                _ => b as char,
            })
            .collect(),
        Encoding::Utf16Le | Encoding::Utf16Be => {
            let le = sniff(src, charset) == Encoding::Utf16Le;
            let s = if src.starts_with(b"\xFF\xFE") || src.starts_with(b"\xFE\xFF") { &src[2..] } else { src };
            let units = s.chunks(2).map(|c| {
                let (a, b) = (c[0], *c.get(1).unwrap_or(&0));
                if le { u16::from_le_bytes([a, b]) } else { u16::from_be_bytes([a, b]) }
            });
            char::decode_utf16(units).map(|r| r.unwrap_or('\u{FFFD}')).collect()
        }
    }
}

/// Looks for `<meta charset=x>` or `<meta http-equiv=Content-Type
/// content="...; charset=x">` in the first 4 KiB (skipping comments).
pub fn prescan(src: &[u8]) -> Option<String> {
    let b = &src[..src.len().min(4096)];
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'<' {
            i += 1;
            continue;
        }
        if b[i..].starts_with(b"<!--") {
            i += 4 + find(&b[i + 4..], b"-->")? + 3;
            continue;
        }
        let is_meta = b.len() >= i + 6
            && b[i + 1..i + 5].eq_ignore_ascii_case(b"meta")
            && matches!(b[i + 5], b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' | b'/');
        if !is_meta {
            i += 1;
            continue;
        }
        // Read the attributes of this meta tag.
        let mut j = i + 5;
        let mut charset: Option<String> = None;
        let mut content: Option<String> = None;
        let mut http_equiv_ct = false;
        loop {
            while j < b.len() && matches!(b[j], b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' | b'/') {
                j += 1;
            }
            if j >= b.len() || b[j] == b'>' {
                break;
            }
            let ns = j;
            while j < b.len() && !matches!(b[j], b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' | b'/' | b'>' | b'=') {
                j += 1;
            }
            let name = String::from_utf8_lossy(&b[ns..j]).to_ascii_lowercase();
            while j < b.len() && matches!(b[j], b' ' | b'\t' | b'\n' | b'\r' | b'\x0c') {
                j += 1;
            }
            let mut value = String::new();
            if j < b.len() && b[j] == b'=' {
                j += 1;
                while j < b.len() && matches!(b[j], b' ' | b'\t' | b'\n' | b'\r' | b'\x0c') {
                    j += 1;
                }
                if j < b.len() && (b[j] == b'"' || b[j] == b'\'') {
                    let q = b[j];
                    let vs = j + 1;
                    let ve = b[vs..].iter().position(|&c| c == q).map(|p| vs + p).unwrap_or(b.len());
                    value = String::from_utf8_lossy(&b[vs..ve]).into_owned();
                    j = (ve + 1).min(b.len());
                } else {
                    let vs = j;
                    while j < b.len() && !matches!(b[j], b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' | b'>') {
                        j += 1;
                    }
                    value = String::from_utf8_lossy(&b[vs..j]).into_owned();
                }
            }
            match name.as_str() {
                "charset" if charset.is_none() => charset = Some(value),
                "content" if content.is_none() => content = Some(value),
                "http-equiv" => http_equiv_ct = value.trim().eq_ignore_ascii_case("content-type"),
                _ => {}
            }
        }
        if let Some(c) = charset {
            if !c.trim().is_empty() {
                return Some(String::from(c.trim()));
            }
        }
        if http_equiv_ct {
            if let Some(c) = content.as_deref().and_then(charset_in_content) {
                return Some(c);
            }
        }
        i = j;
    }
    None
}

/// The charset in a `content="text/html; charset=x"` value.
fn charset_in_content(content: &str) -> Option<String> {
    let lower = content.to_ascii_lowercase();
    let at = lower.find("charset")?;
    let rest = lower[at + 7..].trim_start();
    let rest = rest.strip_prefix('=')?.trim_start();
    let rest = rest.trim_start_matches(['"', '\'']);
    let end = rest.find(|c: char| c == ';' || c == '"' || c == '\'' || c.is_whitespace()).unwrap_or(rest.len());
    if end == 0 { None } else { Some(String::from(&rest[..end])) }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// CR LF and lone CR become LF; NUL becomes U+FFFD (HTML's input stream
/// preprocessing).
fn preprocess(text: &str) -> Cow<'_, str> {
    if !text.bytes().any(|b| b == b'\r' || b == 0) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\n');
            }
            '\0' => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests;
