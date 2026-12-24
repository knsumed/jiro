//! URLs: parsing, resolving links against a page (RFC 3986 section 5, with
//! the WHATWG URL standard's leniency for `\` and missing slashes), and the
//! address field's guess between "go to this site" and "search for this".
//!
//! tabi knows four schemes: `https` (the only one it fetches), `http` (parsed
//! so links can be upgraded with [`Url::upgraded`]), `file` (arcane's own
//! files) and `about` (tabi's internal pages).

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    /// "https", "http", "file" or "about", lowercase.
    pub scheme: String,
    /// Lowercase ASCII (international names in punycode, IPv6 in brackets);
    /// empty for `file` and `about`.
    pub host: String,
    /// The port, the scheme's default when none was written (0 for `file`
    /// and `about`).
    pub port: u16,
    /// For http(s) and file: starts with `/`, percent-encoded, with the
    /// query (`?a=b`) if any, without the fragment. For about: the page name.
    pub path: String,
    /// What follows `#`, without the `#`.
    pub fragment: Option<String>,
}

/// What the user typed in the address field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    Url(Url),
    /// Words to search for (trimmed).
    Search(String),
}

/// The port a scheme uses when the URL names none.
pub fn default_port(scheme: &str) -> u16 {
    match scheme {
        "http" => 80,
        "https" => 443,
        _ => 0,
    }
}

impl Url {
    /// Parses an absolute URL. `None` for other schemes (`mailto:`,
    /// `javascript:` ...), a missing or invalid host, or a bad port.
    pub fn parse(input: &str) -> Option<Url> {
        let s = clean(input);
        let (scheme, rest) = split_scheme(&s)?;
        match scheme.as_str() {
            "http" | "https" => {
                let rest = rest.replace('\\', "/");
                let rest = rest.trim_start_matches('/');
                let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
                let (host, port) = parse_authority(&rest[..end], &scheme)?;
                let (path, fragment) = split_path(&rest[end..]);
                Some(Url { scheme, host, port, path, fragment })
            }
            "file" => {
                let rest = rest.replace('\\', "/");
                let mut r = rest.as_str();
                if let Some(after) = r.strip_prefix("//") {
                    // file://host/path: the host is ignored (always this machine).
                    let end = after.find(['/', '?', '#']).unwrap_or(after.len());
                    r = &after[end..];
                }
                let (path, fragment) = split_path(r);
                Some(Url { scheme, host: String::new(), port: 0, path, fragment })
            }
            "about" => {
                let (name, fragment) = match rest.find('#') {
                    Some(i) => (&rest[..i], Some(encode(&rest[i + 1..], FRAGMENT))),
                    None => (rest, None),
                };
                Some(Url { scheme, host: String::new(), port: 0, path: encode(name, PATH), fragment })
            }
            _ => None,
        }
    }

    /// Resolves a link (`href`, `src`, `action`) found on this page.
    /// `None` when it points to a scheme tabi does not know.
    pub fn join(&self, href: &str) -> Option<Url> {
        let h = clean(href);
        let special = self.scheme == "http" || self.scheme == "https" || self.scheme == "file";
        if let Some((scheme, rest)) = split_scheme(&h) {
            // "http:page.html" on an http page is relative, as in browsers.
            let relative = scheme == self.scheme
                && (scheme == "http" || scheme == "https")
                && !rest.starts_with('/')
                && !rest.starts_with('\\');
            if !relative {
                return Url::parse(&h);
            }
            return self.join(rest);
        }
        let h = if special { h.replace('\\', "/") } else { h };
        if h.starts_with("//") && special {
            let mut abs = self.scheme.clone();
            abs.push(':');
            abs.push_str(&h);
            return Url::parse(&abs);
        }
        let (before_frag, fragment) = match h.find('#') {
            Some(i) => (&h[..i], Some(encode(&h[i + 1..], FRAGMENT))),
            None => (h.as_str(), None),
        };
        let mut url = self.clone();
        url.fragment = fragment;
        if before_frag.is_empty() {
            return Some(url);
        }
        if !special {
            return None;
        }
        let base_path = self.path_only();
        let target = if before_frag.starts_with('/') {
            String::from(before_frag)
        } else if before_frag.starts_with('?') {
            let mut t = String::from(base_path);
            t.push_str(before_frag);
            t
        } else {
            let dir = match base_path.rfind('/') {
                Some(i) => &base_path[..=i],
                None => "/",
            };
            let mut t = String::from(dir);
            t.push_str(before_frag);
            t
        };
        url.path = split_path(&target).0;
        Some(url)
    }

    /// The path without the query.
    pub fn path_only(&self) -> &str {
        match self.path.find('?') {
            Some(i) => &self.path[..i],
            None => &self.path,
        }
    }

    /// The same URL without the query parameters that only follow people
    /// from site to site (Firefox's query stripping: fbclid, gclid, ...,
    /// and the utm_ campaign tags). The rest keeps its order and spelling.
    pub fn without_tracking(&self) -> Url {
        let Some(q) = self.query() else { return self.clone() };
        let kept: Vec<&str> = q.split('&').filter(|p| !p.is_empty() && !is_tracking(p)).collect();
        let mut u = self.clone();
        let mut path = String::from(self.path_only());
        if !kept.is_empty() {
            path.push('?');
            path.push_str(&kept.join("&"));
        }
        u.path = path;
        u
    }

    /// The query without `?`, if there is one.
    pub fn query(&self) -> Option<&str> {
        self.path.find('?').map(|i| &self.path[i + 1..])
    }

    /// The same URL with its query replaced by `query` (already encoded,
    /// without `?`; empty removes it) and no fragment: a GET form's target.
    pub fn with_query(&self, query: &str) -> Url {
        let mut u = self.clone();
        let mut p = String::from(self.path_only());
        if !query.is_empty() {
            p.push('?');
            p.push_str(&encode(query, QUERY));
        }
        u.path = p;
        u.fragment = None;
        u
    }

    /// `true` only for https: the one scheme tabi fetches from the network.
    pub fn is_secure(&self) -> bool {
        self.scheme == "https"
    }

    /// The https version of an http URL (port 80 becomes 443, any other
    /// port is kept). Other URLs are returned unchanged.
    pub fn upgraded(&self) -> Url {
        let mut u = self.clone();
        if u.scheme == "http" {
            u.scheme = String::from("https");
            if u.port == 80 {
                u.port = 443;
            }
        }
        u
    }

    /// `host` or `host:port` when the port is not the default: the HTTP
    /// Host header.
    pub fn host_port(&self) -> String {
        let mut s = self.host.clone();
        if self.port != default_port(&self.scheme) {
            s.push(':');
            push_num(&mut s, self.port as u32);
        }
        s
    }

    /// The URL without its fragment, to compare pages.
    pub fn without_fragment(&self) -> Url {
        let mut u = self.clone();
        u.fragment = None;
        u
    }
}

impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.scheme.as_str() {
            "about" => write!(f, "about:{}", self.path)?,
            "file" => write!(f, "file://{}", self.path)?,
            _ => write!(f, "{}://{}{}", self.scheme, self.host_port(), self.path)?,
        }
        if let Some(frag) = &self.fragment {
            write!(f, "#{}", frag)?;
        }
        Ok(())
    }
}

/// Reads the address field: a URL to open or words to search.
/// "wikipedia.org", "example.com/a?b" and "localhost:8443" are sites (always
/// https: tabi never guesses plain http), "/arcane/home/notes.html" is an arcane
/// file, "how to x" and "rust" are searches.
pub fn from_input(text: &str) -> Input {
    let t = text.trim();
    if t.is_empty() {
        return Input::Search(String::new());
    }
    let lower = t.to_ascii_lowercase();
    let has_scheme = ["https:", "http:", "file:", "about:"].iter().any(|p| lower.starts_with(p));
    if has_scheme && !t.contains(char::is_whitespace) {
        return match Url::parse(t) {
            Some(u) => Input::Url(u),
            None => Input::Search(String::from(t)),
        };
    }
    if t.contains(char::is_whitespace) {
        return Input::Search(String::from(t));
    }
    if t.starts_with('/') {
        let mut s = String::from("file://");
        s.push_str(t);
        if let Some(u) = Url::parse(&s) {
            return Input::Url(u);
        }
    }
    if looks_like_host(t) {
        let mut s = String::from("https://");
        s.push_str(t);
        if let Some(u) = Url::parse(&s) {
            return Input::Url(u);
        }
    }
    Input::Search(String::from(t))
}

fn looks_like_host(t: &str) -> bool {
    let end = t.find(['/', '?', '#']).unwrap_or(t.len());
    let auth = &t[..end];
    if auth.contains('@') || auth.is_empty() {
        return false;
    }
    let (host, port) = match auth.rfind(':') {
        Some(i) if !auth.starts_with('[') => (&auth[..i], Some(&auth[i + 1..])),
        _ => (auth, None),
    };
    if let Some(p) = port {
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    let host = host.trim_end_matches('.');
    if host.eq_ignore_ascii_case("localhost") || (host.starts_with('[') && host.ends_with(']')) {
        return true;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 || labels.iter().any(|l| l.is_empty()) {
        return false;
    }
    if labels.len() == 4 && labels.iter().all(|l| l.len() <= 3 && l.bytes().all(|b| b.is_ascii_digit())) {
        return true;
    }
    let ok_chars = labels.iter().all(|l| l.chars().all(|c| c.is_alphanumeric() || c == '-'));
    let tld = labels[labels.len() - 1];
    ok_chars && tld.chars().count() >= 2 && tld.chars().all(|c| c.is_alphabetic())
}

/// Query parameters that exist to track people: Firefox's query stripping
/// list, plus Google Analytics' utm_ tags (stripped by any name).
const TRACKING: &[&str] = &[
    "fbclid", "gclid", "dclid", "gbraid", "wbraid", "msclkid", "yclid", "ysclid", "twclid", "ttclid", "igshid",
    "mc_eid", "oly_anon_id", "oly_enc_id", "__s", "vero_id", "_hsenc", "__hssc", "__hstc", "__hsfp",
    "hsctatracking", "mkt_tok", "_openstat", "wickedid", "srsltid",
];

/// True for `name=value` (or `name`) whose name is a tracking parameter.
fn is_tracking(param: &str) -> bool {
    let name = percent_decode(param.split('=').next().unwrap_or("")).to_ascii_lowercase();
    name.starts_with("utm_") || TRACKING.contains(&name.as_str())
}


/// Form encoding (application/x-www-form-urlencoded): letters, digits and
/// `*-._` stay, space becomes `+`, every other byte of the UTF-8 is `%XX`.
pub fn encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => out.push(b as char),
            b' ' => out.push('+'),
            _ => push_pct(&mut out, b),
        }
    }
    out
}

/// Undoes `%XX` escapes (and nothing else); invalid UTF-8 becomes U+FFFD.
pub fn percent_decode(s: &str) -> String {
    String::from_utf8_lossy(&decoded(s)).into_owned()
}

/// The bytes `s` stands for.
pub(crate) fn decoded(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn push_pct(out: &mut String, b: u8) {
    const H: &[u8; 16] = b"0123456789ABCDEF";
    out.push('%');
    out.push(H[(b >> 4) as usize] as char);
    out.push(H[(b & 15) as usize] as char);
}

fn push_num(s: &mut String, mut n: u32) {
    let mut buf = [0u8; 10];
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    for &d in &buf[i..] {
        s.push(d as char);
    }
}

/// Leading and trailing spaces and controls go; tabs and newlines inside
/// are removed (as browsers do with hrefs split over lines).
fn clean(s: &str) -> String {
    s.trim_matches(|c: char| c <= ' ').chars().filter(|&c| c != '\t' && c != '\n' && c != '\r').collect()
}

/// "scheme:rest" with the scheme lowercased, if `s` starts with a scheme.
fn split_scheme(s: &str) -> Option<(String, &str)> {
    let colon = s.find(':')?;
    let scheme = &s[..colon];
    let mut chars = scheme.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic() || !chars.all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) {
        return None;
    }
    Some((scheme.to_ascii_lowercase(), &s[colon + 1..]))
}

/// host and port from "user:pass@host:port".
fn parse_authority(auth: &str, scheme: &str) -> Option<(String, u16)> {
    let hp = match auth.rfind('@') {
        Some(i) => &auth[i + 1..],
        None => auth,
    };
    let (host, port) = if hp.starts_with('[') {
        let close = hp.find(']')?;
        let after = &hp[close + 1..];
        let port = match after.strip_prefix(':') {
            Some(p) => Some(p),
            None if after.is_empty() => None,
            None => return None,
        };
        let inner = &hp[1..close];
        if inner.is_empty() || !inner.chars().all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.') {
            return None;
        }
        let mut h = String::from("[");
        h.push_str(&inner.to_ascii_lowercase());
        h.push(']');
        (h, port)
    } else {
        let (h, p) = match hp.rfind(':') {
            Some(i) => (&hp[..i], Some(&hp[i + 1..])),
            None => (hp, None),
        };
        (host_to_ascii(&percent_decode(h))?, p)
    };
    let port = match port {
        None | Some("") => default_port(scheme),
        Some(p) => {
            if p.len() > 5 || !p.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let n: u32 = p.bytes().fold(0, |a, b| a * 10 + (b - b'0') as u32);
            if n > 65535 {
                return None;
            }
            n as u16
        }
    };
    Some((host, port))
}

/// Lowercases a host name and turns international labels into punycode
/// ("café.fr" → "xn--caf-dma.fr"). `None` for an empty or invalid name.
fn host_to_ascii(h: &str) -> Option<String> {
    if h.is_empty() || h.len() > 253 * 4 {
        return None;
    }
    let mut out = String::new();
    for (i, label) in h.split('.').enumerate() {
        if i > 0 {
            out.push('.');
        }
        if label.is_ascii() {
            for c in label.chars() {
                let c = c.to_ascii_lowercase();
                // Forbidden host code points (WHATWG) and controls.
                if c <= ' ' || "#%/:<>?@[\\]^|\u{7f}".contains(c) {
                    return None;
                }
                out.push(c);
            }
        } else {
            let lower: String = label.chars().flat_map(|c| c.to_lowercase()).collect();
            if lower.chars().any(|c| c <= ' ' || "#%/:<>?@[\\]^|\u{7f}".contains(c)) {
                return None;
            }
            out.push_str("xn--");
            punycode(&lower, &mut out)?;
        }
    }
    if out.len() > 253 || out.trim_matches('.').is_empty() {
        return None;
    }
    Some(out)
}

/// RFC 3492 punycode encoding of one label.
fn punycode(label: &str, out: &mut String) -> Option<()> {
    const BASE: u32 = 36;
    const TMIN: u32 = 1;
    const TMAX: u32 = 26;
    fn digit(d: u32) -> char {
        (if d < 26 { b'a' + d as u8 } else { b'0' + (d - 26) as u8 }) as char
    }
    fn adapt(mut delta: u32, points: u32, first: bool) -> u32 {
        delta = if first { delta / 700 } else { delta / 2 };
        delta += delta / points;
        let mut k = 0;
        while delta > ((BASE - TMIN) * TMAX) / 2 {
            delta /= BASE - TMIN;
            k += BASE;
        }
        k + (BASE - TMIN + 1) * delta / (delta + 38)
    }
    let cps: Vec<u32> = label.chars().map(|c| c as u32).collect();
    if cps.len() > 63 {
        return None;
    }
    let basic = cps.iter().filter(|&&c| c < 0x80).count() as u32;
    for &c in &cps {
        if c < 0x80 {
            out.push(c as u8 as char);
        }
    }
    if basic > 0 {
        out.push('-');
    }
    let (mut n, mut delta, mut bias, mut h) = (0x80u32, 0u32, 72u32, basic);
    while (h as usize) < cps.len() {
        let m = *cps.iter().filter(|&&c| c >= n).min()?;
        delta = delta.checked_add((m - n).checked_mul(h + 1)?)?;
        n = m;
        for &c in &cps {
            if c < n {
                delta = delta.checked_add(1)?;
            }
            if c == n {
                let mut q = delta;
                let mut k = BASE;
                loop {
                    let t = if k <= bias { TMIN } else if k >= bias + TMAX { TMAX } else { k - bias };
                    if q < t {
                        break;
                    }
                    out.push(digit(t + (q - t) % (BASE - t)));
                    q = (q - t) / (BASE - t);
                    k += BASE;
                }
                out.push(digit(q));
                bias = adapt(delta, h + 1, h == basic);
                delta = 0;
                h += 1;
            }
        }
        delta = delta.checked_add(1)?;
        n = n.checked_add(1)?;
    }
    Some(())
}

const PATH: u8 = 0;
const QUERY: u8 = 1;
const FRAGMENT: u8 = 2;

/// A file's path as the path of a URL: `percent_decode` gives it back.
pub fn encode_path(s: &str) -> String {
    encode(&s.replace('%', "%25").replace('?', "%3F"), PATH)
}

/// Percent-encodes what may not appear raw in a URL part: controls, space,
/// non-ASCII (as UTF-8 bytes) and a few ASCII characters. `%` is kept, so
/// already-encoded text is not encoded twice.
fn encode(s: &str, part: u8) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        let escape = b <= b' '
            || b >= 0x7f
            || b == b'"'
            || b == b'<'
            || b == b'>'
            || (b == b'`' && part != QUERY)
            || (part == PATH && (b == b'{' || b == b'}'))
            || (part == QUERY && b == b'\'')
            || (part != FRAGMENT && b == b'#');
        if escape {
            push_pct(&mut out, b);
        } else {
            out.push(b as char);
        }
    }
    out
}

/// "/a/../b?q#f" → ("/b?q" normalised and encoded, Some("f")).
fn split_path(s: &str) -> (String, Option<String>) {
    let (before, fragment) = match s.find('#') {
        Some(i) => (&s[..i], Some(encode(&s[i + 1..], FRAGMENT))),
        None => (s, None),
    };
    let (path, query) = match before.find('?') {
        Some(i) => (&before[..i], Some(&before[i + 1..])),
        None => (before, None),
    };
    let mut out = remove_dots(&encode(path, PATH));
    if let Some(q) = query {
        out.push('?');
        out.push_str(&encode(q, QUERY));
    }
    (out, fragment)
}

/// RFC 3986 5.2.4: removes "." and ".." segments; the result starts with '/'.
fn remove_dots(path: &str) -> String {
    let mut segs: Vec<&str> = Vec::new();
    let mut trailing = false;
    let body = path.strip_prefix('/').unwrap_or(path);
    if !path.is_empty() {
        for seg in body.split('/') {
            trailing = false;
            if seg == "." || seg.eq_ignore_ascii_case("%2e") {
                trailing = true;
            } else if seg == ".."
                || seg.eq_ignore_ascii_case(".%2e")
                || seg.eq_ignore_ascii_case("%2e.")
                || seg.eq_ignore_ascii_case("%2e%2e")
            {
                segs.pop();
                trailing = true;
            } else {
                segs.push(seg);
            }
        }
    }
    let mut out = String::with_capacity(path.len() + 1);
    out.push('/');
    out.push_str(&segs.join("/"));
    if trailing && !out.ends_with('/') {
        out.push('/');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap_or_else(|| panic!("{s} should parse"))
    }

    #[test]
    fn parse_parts() {
        let x = u("HTTPS://Example.COM:8443/a/b?x=1&y=2#top");
        assert_eq!(x.scheme, "https");
        assert_eq!(x.host, "example.com");
        assert_eq!(x.port, 8443);
        assert_eq!(x.path, "/a/b?x=1&y=2");
        assert_eq!(x.fragment.as_deref(), Some("top"));
        assert_eq!(x.to_string(), "https://example.com:8443/a/b?x=1&y=2#top");
    }

    #[test]
    fn defaults() {
        let x = u("https://example.com");
        assert_eq!((x.port, x.path.as_str(), x.fragment.clone()), (443, "/", None));
        assert_eq!(x.to_string(), "https://example.com/");
        assert_eq!(u("http://a.b").port, 80);
        assert_eq!(u("https://a.b:443/").to_string(), "https://a.b/");
        assert_eq!(u("https://a.b:/x").port, 443);
    }

    #[test]
    fn userinfo_and_ipv6() {
        assert_eq!(u("https://me:pw@host.org/").host, "host.org");
        let x = u("https://[::1]:8443/x");
        assert_eq!((x.host.as_str(), x.port), ("[::1]", 8443));
        assert_eq!(x.to_string(), "https://[::1]:8443/x");
    }

    #[test]
    fn rejects() {
        for bad in [
            "",
            "example.com",
            "mailto:a@b.c",
            "javascript:alert(1)",
            "https://",
            "https://a.b:99999/",
            "https://a.b:12x/",
            "https://a b/",
            "https://[zz]/",
            "1http://x",
        ] {
            assert_eq!(Url::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn lenient_like_browsers() {
        assert_eq!(u("  https://a.org/x  ").path, "/x");
        assert_eq!(u("https:\\\\a.org\\x\\y").to_string(), "https://a.org/x/y");
        assert_eq!(u("https:a.org/p").to_string(), "https://a.org/p");
        assert_eq!(u("https://a.org/x\n/y").path, "/x/y");
        assert_eq!(u("https:///a.org/x").to_string(), "https://a.org/x");
    }

    #[test]
    fn encoding_of_paths() {
        assert_eq!(u("https://a.org/caf\u{e9} au lait").path, "/caf%C3%A9%20au%20lait");
        assert_eq!(u("https://a.org/%41b").path, "/%41b");
        assert_eq!(u("https://a.org/?q=a b&r=\"x\"").path, "/?q=a%20b&r=%22x%22");
    }

    #[test]
    fn international_hosts_become_punycode() {
        assert_eq!(u("https://café.fr/").host, "xn--caf-dma.fr");
        assert_eq!(u("https://bücher.de/").host, "xn--bcher-kva.de");
        assert_eq!(u("https://MÜNCHEN.de/").host, "xn--mnchen-3ya.de");
        assert_eq!(u("https://例え.jp/").host, "xn--r8jz45g.jp");
    }

    #[test]
    fn dot_segments() {
        assert_eq!(u("https://a.org/a/b/../c/./d").path, "/a/c/d");
        assert_eq!(u("https://a.org/a/b/..").path, "/a/");
        assert_eq!(u("https://a.org/../../x").path, "/x");
        assert_eq!(u("https://a.org/a/%2e%2E/b").path, "/b");
        assert_eq!(u("https://a.org/a/.?q").path, "/a/?q");
    }

    #[test]
    fn file_and_about() {
        let f = u("file:///arcane/home/a.html#x");
        assert_eq!((f.scheme.as_str(), f.host.as_str(), f.port), ("file", "", 0));
        assert_eq!(f.path, "/arcane/home/a.html");
        assert_eq!(f.to_string(), "file:///arcane/home/a.html#x");
        assert_eq!(u("file:/arcane/x").path, "/arcane/x");
        let a = u("about:blank");
        assert_eq!((a.scheme.as_str(), a.path.as_str()), ("about", "blank"));
        assert_eq!(a.to_string(), "about:blank");
        assert_eq!(u("ABOUT:start#t").to_string(), "about:start#t");
    }

    // RFC 3986 section 5.4.1 normal examples (base http://a/b/c/d;p?q).
    #[test]
    fn rfc3986_normal_examples() {
        let base = u("http://a/b/c/d;p?q");
        let cases = [
            ("g", "http://a/b/c/g"),
            ("./g", "http://a/b/c/g"),
            ("g/", "http://a/b/c/g/"),
            ("/g", "http://a/g"),
            ("//g", "http://g/"),
            ("?y", "http://a/b/c/d;p?y"),
            ("g?y", "http://a/b/c/g?y"),
            ("#s", "http://a/b/c/d;p?q#s"),
            ("g#s", "http://a/b/c/g#s"),
            ("g?y#s", "http://a/b/c/g?y#s"),
            (";x", "http://a/b/c/;x"),
            ("g;x", "http://a/b/c/g;x"),
            ("g;x?y#s", "http://a/b/c/g;x?y#s"),
            ("", "http://a/b/c/d;p?q"),
            (".", "http://a/b/c/"),
            ("./", "http://a/b/c/"),
            ("..", "http://a/b/"),
            ("../", "http://a/b/"),
            ("../g", "http://a/b/g"),
            ("../..", "http://a/"),
            ("../../", "http://a/"),
            ("../../g", "http://a/g"),
        ];
        for (href, want) in cases {
            assert_eq!(base.join(href).map(|x| x.to_string()).as_deref(), Some(want), "{href}");
        }
    }

    #[test]
    fn rfc3986_abnormal_examples() {
        let base = u("http://a/b/c/d;p?q");
        let cases = [
            ("../../../g", "http://a/g"),
            ("../../../../g", "http://a/g"),
            ("/./g", "http://a/g"),
            ("/../g", "http://a/g"),
            ("g.", "http://a/b/c/g."),
            (".g", "http://a/b/c/.g"),
            ("g..", "http://a/b/c/g.."),
            ("..g", "http://a/b/c/..g"),
            ("./../g", "http://a/b/g"),
            ("./g/.", "http://a/b/c/g/"),
            ("g/./h", "http://a/b/c/g/h"),
            ("g/../h", "http://a/b/c/h"),
            ("g;x=1/./y", "http://a/b/c/g;x=1/y"),
            ("g;x=1/../y", "http://a/b/c/y"),
            ("g?y/./x", "http://a/b/c/g?y/./x"),
            ("g#s/../x", "http://a/b/c/g#s/../x"),
            ("http:g", "http://a/b/c/g"),
        ];
        for (href, want) in cases {
            assert_eq!(base.join(href).map(|x| x.to_string()).as_deref(), Some(want), "{href}");
        }
    }

    #[test]
    fn join_other_cases() {
        let base = u("https://html.duckduckgo.com/html/?q=rust#x");
        assert_eq!(base.join("").unwrap().to_string(), "https://html.duckduckgo.com/html/?q=rust");
        assert_eq!(
            base.join("//duckduckgo.com/l/?uddg=x").unwrap().to_string(),
            "https://duckduckgo.com/l/?uddg=x"
        );
        assert_eq!(base.join("https://other.org").unwrap().to_string(), "https://other.org/");
        assert_eq!(base.join("http://other.org/a").unwrap().scheme, "http");
        assert_eq!(base.join("mailto:x@y.z"), None);
        assert_eq!(base.join("javascript:void(0)"), None);
        assert_eq!(base.join("\\x").unwrap().to_string(), "https://html.duckduckgo.com/x");
        assert_eq!(base.join("  /a b  ").unwrap().path, "/a%20b");
        let f = u("file:///arcane/home/docs/a.html");
        assert_eq!(f.join("b.html").unwrap().to_string(), "file:///arcane/home/docs/b.html");
        assert_eq!(f.join("../x.txt").unwrap().path, "/arcane/home/x.txt");
        let a = u("about:start");
        assert_eq!(a.join("#top").unwrap().to_string(), "about:start#top");
        assert_eq!(a.join("x"), None);
        assert_eq!(a.join("https://a.org/").unwrap().host, "a.org");
    }

    #[test]
    fn query_helpers() {
        let x = u("https://a.org/s?old=1#f");
        assert_eq!(x.path_only(), "/s");
        assert_eq!(x.query(), Some("old=1"));
        assert_eq!(x.with_query("q=a+b").to_string(), "https://a.org/s?q=a+b");
        assert_eq!(x.with_query("").to_string(), "https://a.org/s");
        assert_eq!(u("https://a.org/").query(), None);
    }

    #[test]
    fn https_only_helpers() {
        assert!(u("https://a.org/").is_secure());
        assert!(!u("http://a.org/").is_secure());
        assert!(!u("file:///x").is_secure());
        assert_eq!(u("http://a.org/x?y#z").upgraded().to_string(), "https://a.org/x?y#z");
        let p80 = u("http://a.org:80/").upgraded();
        assert_eq!((p80.port, p80.to_string()), (443, "https://a.org/".into()));
        assert_eq!(u("http://a.org:8080/").upgraded().to_string(), "https://a.org:8080/");
        assert_eq!(u("https://a.org:444/").upgraded(), u("https://a.org:444/"));
        assert_eq!(u("file:///x").upgraded(), u("file:///x"));
    }

    #[test]
    fn address_field() {
        let url = |s: &str| match from_input(s) {
            Input::Url(u) => u.to_string(),
            Input::Search(q) => {
                let mut r = String::from("search:");
                r.push_str(&q);
                r
            }
        };
        assert_eq!(url("wikipedia.org"), "https://wikipedia.org/");
        assert_eq!(url("  fr.wikipedia.org/wiki/Café "), "https://fr.wikipedia.org/wiki/Caf%C3%A9");
        assert_eq!(url("example.com:8443/x"), "https://example.com:8443/x");
        assert_eq!(url("localhost:8443"), "https://localhost:8443/");
        assert_eq!(url("10.0.2.2"), "https://10.0.2.2/");
        assert_eq!(url("http://example.com/"), "http://example.com/");
        assert_eq!(url("https://example.com/a"), "https://example.com/a");
        assert_eq!(url("/arcane/home/a.html"), "file:///arcane/home/a.html");
        assert_eq!(url("about:blank"), "about:blank");
        assert_eq!(url("how to x"), "search:how to x");
        assert_eq!(url("rust"), "search:rust");
        assert_eq!(url("c++"), "search:c++");
        assert_eq!(url("a.b"), "search:a.b");
        assert_eq!(url("3.14"), "search:3.14");
        assert_eq!(url("what is example.com"), "search:what is example.com");
        assert_eq!(url("user@mail.com"), "search:user@mail.com");
        assert_eq!(url(""), "search:");
        assert_eq!(url("café.fr"), "https://xn--caf-dma.fr/");
    }

    #[test]
    fn form_encoding() {
        assert_eq!(encode_query("a b&c=d"), "a+b%26c%3Dd");
        assert_eq!(encode_query("café"), "caf%C3%A9");
        assert_eq!(encode_query("*-._~"), "*-._%7E");
        assert_eq!(encode_query("1+1"), "1%2B1");
    }

    #[test]
    fn fuzz_parse_join_and_round_trip() {
        const P: &[&str] = &[
            "https:", "http:", "file:", "about:", "//", "/", "\\", "?", "#", "@", ":", ".", "..", "a", "b.org", "[",
            "]", "::1", "%", "%2e", "%41", " ", "\t", "é", "例", "8080", "99999", "x=y&z", "\u{0}", "\u{7f}", "-",
        ];
        let mut x: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let base = u("https://a.org/b/c?d#e");
        for _ in 0..5000 {
            let mut s = String::new();
            for _ in 0..(next() % 12) {
                s.push_str(P[(next() % P.len() as u64) as usize]);
            }
            if let Some(p) = Url::parse(&s) {
                let again = Url::parse(&p.to_string());
                assert_eq!(again.as_ref(), Some(&p), "{s:?} -> {p}");
            }
            if let Some(j) = base.join(&s) {
                assert_eq!(Url::parse(&j.to_string()).as_ref(), Some(&j), "{s:?} -> {j}");
            }
            let _ = from_input(&s);
            let _ = percent_decode(&s);
            let _ = encode_query(&s);
        }
    }

    #[test]
    fn decoding() {
        assert_eq!(percent_decode("a%20b%C3%A9%zz%4"), "a b\u{e9}%zz%4");
        assert_eq!(percent_decode("%FF"), "\u{FFFD}");
        assert_eq!(percent_decode("%"), "%");
    }

    #[test]
    fn tracking_parameters_go() {
        let u = Url::parse("https://a.com/p?id=4&utm_source=x&fbclid=abc&UTM_Medium=y&q=a%20b#top").unwrap();
        let s = u.without_tracking();
        assert_eq!(s.path, "/p?id=4&q=a%20b");
        assert_eq!(s.fragment.as_deref(), Some("top"));
        assert_eq!(Url::parse("https://a.com/?gclid=1&msclkid=2").unwrap().without_tracking().path, "/");
        // Encoded names are still seen; other names are kept as they are.
        assert_eq!(Url::parse("https://a.com/?%66bclid=1&utmost=2").unwrap().without_tracking().path, "/?utmost=2");
        assert_eq!(Url::parse("https://a.com/x").unwrap().without_tracking().path, "/x");
    }
}
