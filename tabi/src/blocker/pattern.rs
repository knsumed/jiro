//! Address patterns of network rules (`||ads.example.com^*/banner.`) and the
//! tokens the index keys them by.
//!
//! A pattern is literal text with `*` (any run of characters) and `^` (one
//! separator character, or the end of the address). Anchors are stripped by
//! the parser and passed as flags: `|` at the start (the address starts
//! here), `||` (the start of the host or of one of its labels), `|` at the end
//! (the address ends here).

use super::table::hash32;

/// Anchor flags.
pub const START: u8 = 1;
pub const HOST: u8 = 2;
pub const END: u8 = 4;

/// The characters tokens are made of. Both the patterns and the addresses
/// are cut into tokens the same way.
pub fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'%'
}

/// A separator for `^`: anything but a letter, a digit, `_ - . %`.
pub fn is_separator(b: u8) -> bool {
    !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'%'))
}

/// Tokens that are in nearly every address: a rule keyed by one of them
/// would be checked for nearly every request, so the parser avoids them.
const COMMON: &[&[u8]] = &[
    b"http", b"https", b"www", b"com", b"net", b"org", b"js", b"html", b"php", b"cdn", b"static", b"assets", b"jpg",
    b"png", b"gif", b"css", b"min", b"api", b"img", b"images", b"v1", b"de", b"uk", b"co", b"io",
];

pub fn is_common(tok: &[u8]) -> bool {
    COMMON.contains(&tok)
}

/// The tokens of a (lowercase) pattern that every matching address contains
/// as whole tokens: the runs of token characters that are bounded on both
/// sides by a literal non-token character, `^`, or an anchor. A run next to
/// `*`, or at an unanchored end, may be part of a longer token in the address
/// and is skipped. Calls `f(hash, token)` for each.
pub fn pattern_tokens(pat: &[u8], anchors: u8, mut f: impl FnMut(u32, &[u8])) {
    let mut i = 0;
    while i < pat.len() {
        if !is_token_char(pat[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < pat.len() && is_token_char(pat[i]) {
            i += 1;
        }
        let left_ok = if start == 0 { anchors & (START | HOST) != 0 } else { pat[start - 1] != b'*' };
        let right_ok = if i == pat.len() { anchors & END != 0 } else { pat[i] != b'*' };
        if left_ok && right_ok {
            let tok = &pat[start..i];
            f(hash32(tok), tok);
        }
    }
}

/// Calls `f(hash)` for every token of a lowercase address.
pub fn url_tokens(url: &[u8], mut f: impl FnMut(u32)) {
    let mut i = 0;
    while i < url.len() {
        if !is_token_char(url[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < url.len() && is_token_char(url[i]) {
            i += 1;
        }
        f(hash32(&url[start..i]));
    }
}

/// What a pattern is matched against.
pub struct Subject<'a> {
    /// The address as given.
    pub url: &'a [u8],
    /// The same, ASCII lowercase.
    pub lower: &'a [u8],
    /// Byte range of the host in both.
    pub host: (usize, usize),
}

/// Matches one `*`-free piece of a pattern at `at`; returns where it ends.
fn piece_at(piece: &[u8], text: &[u8], at: usize, icase: bool) -> Option<usize> {
    let mut i = at;
    for &p in piece {
        if p == b'^' {
            if i == text.len() {
                continue; // the end of the address is a separator too
            }
            if !is_separator(text[i]) {
                return None;
            }
        } else {
            let p = if icase { p.to_ascii_lowercase() } else { p };
            if i == text.len() || text[i] != p {
                return None;
            }
        }
        i += 1;
    }
    Some(i)
}

/// The first place at or after `from` where `piece` matches; returns (start, end).
fn find_piece(piece: &[u8], text: &[u8], from: usize, icase: bool) -> Option<(usize, usize)> {
    let first = piece.first().copied();
    let mut s = from;
    while s <= text.len() {
        match first {
            // Jump to the next place the first literal byte occurs.
            Some(f) if f != b'^' => {
                let f = if icase { f.to_ascii_lowercase() } else { f };
                s += text[s..].iter().position(|&b| b == f)?;
            }
            _ => {}
        }
        if let Some(e) = piece_at(piece, text, s, icase) {
            return Some((s, e));
        }
        s += 1;
    }
    None
}

/// True if the pieces after the first one match from `pos` on. Each piece is
/// taken at its first occurrence, which is always the best choice for the
/// pieces after it; only the last piece of an end-anchored pattern must be
/// tried at every place, to find one that ends the address.
fn rest_matches<'p>(
    mut pieces: impl Iterator<Item = &'p [u8]> + Clone,
    text: &[u8],
    mut pos: usize,
    end: bool,
    icase: bool,
) -> bool {
    let mut piece = match pieces.next() {
        Some(p) => p,
        None => return !end || pos == text.len(),
    };
    loop {
        let next = pieces.next();
        if next.is_none() && end {
            let mut s = pos;
            while s <= text.len() {
                if piece_at(piece, text, s, icase) == Some(text.len()) {
                    return true;
                }
                s += 1;
            }
            return false;
        }
        match find_piece(piece, text, pos, icase) {
            Some((_, e)) => pos = e,
            None => return false,
        }
        match next {
            Some(p) => piece = p,
            None => return true,
        }
    }
}

/// True if the pattern (without anchors) matches the subject. With `icase`
/// the pattern is compared with the lowercase address, else with the address
/// as given.
pub fn matches(pat: &[u8], anchors: u8, icase: bool, s: &Subject) -> bool {
    let text = if icase { s.lower } else { s.url };
    let mut pieces = pat.split(|&b| b == b'*').filter(|p| !p.is_empty());
    let first = match pieces.next() {
        Some(p) => p,
        // Only stars, or nothing: matches every address (the parser only lets
        // that through for rules narrowed by their options).
        None => return true,
    };
    let end = anchors & END != 0;
    // Where the first piece may start.
    let try_at = |at: usize| match piece_at(first, text, at, icase) {
        Some(e) => rest_matches(pieces.clone(), text, e, end, icase),
        None => false,
    };
    if anchors & START != 0 {
        return try_at(0);
    }
    if anchors & HOST != 0 {
        let (hs, he) = s.host;
        if he <= hs {
            return false;
        }
        if try_at(hs) {
            return true;
        }
        return (hs + 1..he).any(|i| text[i - 1] == b'.' && try_at(i));
    }
    // Unanchored: the first occurrence is the best one, except when the
    // pattern has a single piece that must end the address.
    let single_end = end && pieces.clone().next().is_none();
    let mut from = 0;
    while let Some((st, e)) = find_piece(first, text, from, icase) {
        if rest_matches(pieces.clone(), text, e, end, icase) {
            return true;
        }
        if !single_end {
            return false;
        }
        from = st + 1;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::super::domain::host_range;
    use super::*;
    use alloc::string::String;
    use alloc::vec::Vec;

    fn m(pat: &str, anchors: u8, url: &str) -> bool {
        let lower = url.to_ascii_lowercase();
        let s = Subject { url: url.as_bytes(), lower: lower.as_bytes(), host: host_range(lower.as_bytes()) };
        matches(pat.as_bytes(), anchors, true, &s)
    }

    #[test]
    fn plain_and_wildcards() {
        assert!(m("/banner/", 0, "https://x.com/img/banner/1.gif"));
        assert!(!m("/banner/", 0, "https://x.com/img/banners/1.gif"));
        assert!(m("/ads/*.gif", 0, "https://x.com/ads/a/b.gif?x"));
        assert!(!m("/ads/*.gif", 0, "https://x.com/ads/a/b.png"));
        assert!(m("a*b*c", 0, "xxaxxbxxcxx"));
        assert!(!m("a*b*c", 0, "xxcxxbxxa"));
        assert!(m("&ad_type=", 0, "https://x.com/?q=1&AD_TYPE=2"));
    }

    #[test]
    fn separator() {
        assert!(m("example.com^", HOST, "https://example.com/"));
        assert!(m("example.com^", HOST, "https://example.com"));
        assert!(m("example.com^", HOST, "https://example.com:8000/"));
        assert!(!m("example.com^", HOST, "https://example.com.evil.net/"));
        assert!(!m("example.com^", HOST, "https://example.commerce.net/"));
        assert!(m("^foo^", 0, "https://x.com/foo?a"));
        assert!(!m("^foo^", 0, "https://x.com/foo.js"));
    }

    #[test]
    fn host_anchor() {
        assert!(m("ads.example.com^", HOST, "https://ads.example.com/x"));
        assert!(m("example.com^", HOST, "https://www.example.com/x"));
        assert!(!m("example.com^", HOST, "https://badexample.com/x"));
        assert!(!m("example.com^", HOST, "https://other.org/?u=example.com/"));
        assert!(m("doubleclick.net^*/ad/", HOST, "https://g.doubleclick.net/pagead/ad/x"));
        assert!(!m("doubleclick.net^*/ad/", HOST, "https://g.doubleclick.net/pagead/x"));
    }

    #[test]
    fn start_end_anchors() {
        assert!(m("https://ads.", START, "https://ads.x.com/"));
        assert!(!m("https://ads.", START, "http://x.com/https://ads."));
        assert!(m(".swf", END, "https://x.com/a.swf"));
        assert!(!m(".swf", END, "https://x.com/a.swf?x"));
        assert!(m("/a*.js", END, "https://x.com/a/b.js"));
        assert!(!m("/a*.js", END, "https://x.com/a/b.json"));
        // The first occurrence of a single end-anchored piece is not enough.
        assert!(m(".js", END, "https://x.js.com/a.js"));
        assert!(m("x.com/", START | END, "x.com/"));
    }

    #[test]
    fn match_case() {
        let url = "https://x.com/Ads/1.gif";
        let lower = url.to_ascii_lowercase();
        let s = Subject { url: url.as_bytes(), lower: lower.as_bytes(), host: host_range(lower.as_bytes()) };
        assert!(matches(b"/Ads/", 0, false, &s));
        assert!(!matches(b"/ads/", 0, false, &s));
        assert!(matches(b"/ADS/", 0, true, &s));
    }

    #[test]
    fn tokens() {
        let toks = |p: &str, a: u8| {
            let mut v: Vec<String> = Vec::new();
            pattern_tokens(p.as_bytes(), a, |_, t| v.push(String::from(core::str::from_utf8(t).unwrap())));
            v
        };
        assert_eq!(toks("ads.example.com^", HOST), ["ads", "example", "com"]);
        assert_eq!(toks("ads.example.com^", 0), ["example", "com"]);
        assert_eq!(toks("/banner*/ad.", 0), ["ad"]);
        assert_eq!(toks("/banner/ad", 0), ["banner"]);
        assert_eq!(toks("/banner/ad", END), ["banner", "ad"]);
    }
}
