//! Hosts and domains: the host of an address, "same site" for third-party
//! checks, and the `domain=` / `a.com,~b.com##` lists of filter rules.

/// Two-label public suffixes: a host under one of these is registered one
/// label further down ("bbc.co.uk", not "co.uk"). This is a small part of the
/// Public Suffix List (the common country second levels and a few hosting
/// services where every subdomain belongs to someone else), not the whole
/// list: for an unknown suffix tabi takes the last two labels, so two hosts
/// under an unlisted shared suffix look like the same site. That can only make
/// `$third-party` rules apply less often, never more.
const SUFFIXES2: &[&str] = &[
    // United Kingdom, Australia, New Zealand, South Africa, Japan, Korea
    "co.uk",
    "org.uk",
    "me.uk",
    "ac.uk",
    "gov.uk",
    "ltd.uk",
    "plc.uk",
    "net.uk",
    "sch.uk",
    "nhs.uk",
    "com.au",
    "net.au",
    "org.au",
    "edu.au",
    "gov.au",
    "asn.au",
    "id.au",
    "co.nz",
    "net.nz",
    "org.nz",
    "govt.nz",
    "ac.nz",
    "co.za",
    "org.za",
    "gov.za",
    "ac.za",
    "co.jp",
    "ne.jp",
    "or.jp",
    "ac.jp",
    "go.jp",
    "ed.jp",
    "gr.jp",
    "lg.jp",
    "co.kr",
    "or.kr",
    "ne.kr",
    "go.kr",
    "ac.kr",
    // the Americas
    "com.br",
    "net.br",
    "org.br",
    "gov.br",
    "edu.br",
    "com.mx",
    "org.mx",
    "gob.mx",
    "com.ar",
    "gob.ar",
    "com.co",
    "gov.co",
    "com.pe",
    "gob.pe",
    "com.ve",
    "com.uy",
    "com.ec",
    "com.bo",
    "com.py",
    "cl.cl",
    // Asia, Middle East, Africa
    "com.cn",
    "net.cn",
    "org.cn",
    "gov.cn",
    "edu.cn",
    "com.hk",
    "org.hk",
    "com.tw",
    "org.tw",
    "gov.tw",
    "com.sg",
    "edu.sg",
    "gov.sg",
    "com.my",
    "gov.my",
    "co.id",
    "or.id",
    "go.id",
    "ac.id",
    "co.th",
    "in.th",
    "go.th",
    "com.vn",
    "gov.vn",
    "com.ph",
    "gov.ph",
    "co.in",
    "net.in",
    "org.in",
    "gov.in",
    "ac.in",
    "com.pk",
    "gov.pk",
    "com.bd",
    "com.np",
    "com.lk",
    "co.il",
    "org.il",
    "gov.il",
    "ac.il",
    "com.tr",
    "gov.tr",
    "org.tr",
    "com.sa",
    "gov.sa",
    "com.eg",
    "gov.eg",
    "com.ng",
    "gov.ng",
    "co.ke",
    "or.ke",
    "com.gh",
    "co.tz",
    "co.ug",
    "co.zw",
    "com.qa",
    "com.kw",
    "com.om",
    "com.bh",
    "co.ae",
    // Europe
    "com.ua",
    "org.ua",
    "gov.ua",
    "com.pl",
    "org.pl",
    "net.pl",
    "gov.pl",
    "co.at",
    "or.at",
    "gv.at",
    "com.gr",
    "com.cy",
    "com.mt",
    "com.ro",
    "co.hu",
    "com.es",
    "org.es",
    "gob.es",
    "com.pt",
    "co.no",
    "com.de",
    "com.ru",
    "org.ru",
    "net.ru",
    "msk.ru",
    "spb.ru",
    "com.by",
    "com.kz",
    // hosting where each subdomain is someone else's site
    "github.io",
    "gitlab.io",
    "blogspot.com",
    "appspot.com",
    "herokuapp.com",
    "netlify.app",
    "vercel.app",
    "pages.dev",
    "workers.dev",
    "web.app",
    "firebaseapp.com",
    "cloudfront.net",
    "azurewebsites.net",
    "s3.amazonaws.com",
    "wordpress.com",
    "tumblr.com",
    "neocities.org",
];

/// The host of a lowercase address: between "://" and the first '/', '?',
/// '#', without user info and port. Returns the byte range in `url`.
pub fn host_range(url: &[u8]) -> (usize, usize) {
    let start = match find(url, b"://") {
        Some(i) => i + 3,
        None => return (0, 0),
    };
    let mut end = start;
    while end < url.len() && !matches!(url[end], b'/' | b'?' | b'#') {
        end += 1;
    }
    let mut s = start;
    // user:pass@host
    if let Some(at) = url[start..end].iter().rposition(|&b| b == b'@') {
        s = start + at + 1;
    }
    let mut e = end;
    if s < e && url[s] == b'[' {
        // [v6]:port
        if let Some(close) = url[s..e].iter().position(|&b| b == b']') {
            e = s + close + 1;
        }
    } else if let Some(colon) = url[s..e].iter().position(|&b| b == b':') {
        e = s + colon;
    }
    // A trailing dot names the same host.
    if e > s && url[e - 1] == b'.' {
        e -= 1;
    }
    (s, e)
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn is_ip(host: &str) -> bool {
    host.starts_with('[') || (!host.is_empty() && host.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
}

/// The public suffix of `host` as far as tabi knows: "co.uk" for
/// "www.bbc.co.uk", "com" for "example.com", the whole host for an IP.
pub fn public_suffix(host: &str) -> &str {
    if is_ip(host) {
        return host;
    }
    let mut dots = host.rmatch_indices('.');
    let last = match dots.next() {
        Some((i, _)) => i,
        None => return host,
    };
    let two = match dots.next() {
        Some((i, _)) => &host[i + 1..],
        None => host,
    };
    if SUFFIXES2.contains(&two) {
        two
    } else {
        &host[last + 1..]
    }
}

/// The registrable domain ("eTLD+1"): "bbc.co.uk" for "www.bbc.co.uk",
/// "example.com" for "a.b.example.com", the host itself for an IP or a host
/// that is only a suffix.
pub fn site(host: &str) -> &str {
    let suffix = public_suffix(host);
    if suffix.len() >= host.len() {
        return host;
    }
    let rest = &host[..host.len() - suffix.len() - 1];
    match rest.rfind('.') {
        Some(i) => &host[i + 1..],
        None => host,
    }
}

/// True if both hosts belong to the same registrable domain: a request from
/// "www.example.com" to "cdn.example.com" is first-party.
pub fn same_site(a: &str, b: &str) -> bool {
    site(a) == site(b)
}

/// True if `host` is `domain` or one of its subdomains.
pub fn is_under(host: &str, domain: &str) -> bool {
    host.len() >= domain.len()
        && host.ends_with(domain)
        && (host.len() == domain.len() || host.as_bytes()[host.len() - domain.len() - 1] == b'.')
}

/// Whether one entry of a domain list names `host`. Entries are lowercase
/// domains ("example.com", applies to subdomains too) or entities
/// ("google.*": google.com, www.google.co.uk, ...).
fn entry_matches(entry: &str, host: &str) -> bool {
    if let Some(name) = entry.strip_suffix(".*") {
        let suffix = public_suffix(host);
        if suffix.len() >= host.len() {
            return false;
        }
        let rest = &host[..host.len() - suffix.len() - 1];
        is_under(rest, name)
    } else {
        is_under(host, entry)
    }
}

/// Checks that a domain list (separated by `sep`) is one tabi understands:
/// no empty entries, no `/regex/` entries, no characters a host cannot have.
pub fn valid_list(list: &str, sep: char) -> bool {
    !list.is_empty()
        && list.split(sep).all(|e| {
            let d = e.strip_prefix('~').unwrap_or(e);
            let d = d.strip_suffix(".*").unwrap_or(d);
            !d.is_empty()
                && !d.starts_with('.')
                && d.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_' || b >= 0x80)
        })
}

/// True if the list has at least one entry without '~'.
pub fn has_positive(list: &str, sep: char) -> bool {
    list.split(sep).any(|e| !e.starts_with('~'))
}

/// Applies a domain list to the page `host`. The most specific entry that
/// names the host decides: `a.com|~b.a.com` applies on a.com and c.a.com but
/// not on b.a.com. If no entry names the host, the rule applies only when the
/// list has no positive entries (`~a.com` alone means "everywhere but a.com").
/// Entries are compared without regard to ASCII case.
pub fn list_applies(list: &str, sep: char, host: &str) -> bool {
    let mut best: Option<(usize, bool)> = None;
    let mut positive = false;
    for e in list.split(sep) {
        let (neg, d) = match e.strip_prefix('~') {
            Some(d) => (true, d),
            None => (false, e),
        };
        positive |= !neg;
        let lower;
        let d = if d.bytes().any(|b| b.is_ascii_uppercase()) {
            lower = d.to_ascii_lowercase();
            lower.as_str()
        } else {
            d
        };
        if entry_matches(d, host) {
            let len = d.len();
            // On a tie, the negation wins (never over-block).
            if best.is_none_or(|(l, n)| len > l || (len == l && neg && !n)) {
                best = Some((len, neg));
            }
        }
    }
    match best {
        Some((_, neg)) => !neg,
        None => !positive,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts() {
        fn h(u: &str) -> &str {
            let (s, e) = host_range(u.as_bytes());
            &u[s..e]
        }
        assert_eq!(h("https://www.example.com/a/b?c"), "www.example.com");
        assert_eq!(h("http://user:pw@ads.example.com:8080/x"), "ads.example.com");
        assert_eq!(h("https://example.com"), "example.com");
        assert_eq!(h("https://example.com.?x"), "example.com");
        assert_eq!(h("https://[::1]:80/"), "[::1]");
        assert_eq!(h("about:blank"), "");
    }

    #[test]
    fn sites() {
        assert_eq!(site("www.bbc.co.uk"), "bbc.co.uk");
        assert_eq!(site("a.b.example.com"), "example.com");
        assert_eq!(site("example.com"), "example.com");
        assert_eq!(site("co.uk"), "co.uk");
        assert_eq!(site("localhost"), "localhost");
        assert_eq!(site("192.168.1.10"), "192.168.1.10");
        assert_eq!(site("user.github.io"), "user.github.io");
        assert!(same_site("www.example.com", "cdn.example.com"));
        assert!(!same_site("a.github.io", "b.github.io"));
        assert!(!same_site("bbc.co.uk", "itv.co.uk"));
        assert!(!same_site("10.0.0.1", "10.0.0.2"));
    }

    #[test]
    fn lists() {
        assert!(list_applies("example.com", '|', "example.com"));
        assert!(list_applies("example.com", '|', "www.example.com"));
        assert!(!list_applies("example.com", '|', "badexample.com"));
        assert!(!list_applies("example.com", '|', "example.org"));
        assert!(list_applies("~example.com", '|', "example.org"));
        assert!(!list_applies("~example.com", '|', "www.example.com"));
        assert!(list_applies("a.com|~b.a.com", '|', "c.a.com"));
        assert!(!list_applies("a.com|~b.a.com", '|', "b.a.com"));
        assert!(!list_applies("a.com|~b.a.com", '|', "x.b.a.com"));
        assert!(list_applies("~a.com|x.a.com", '|', "x.a.com"));
        assert!(list_applies("google.*", ',', "www.google.co.uk"));
        assert!(list_applies("google.*", ',', "google.com"));
        assert!(!list_applies("google.*", ',', "notgoogle.com"));
        assert!(!list_applies("google.*", ',', "google.example.com"));
        assert!(list_applies("Example.COM", ',', "example.com"));
        assert!(valid_list("a.com|~b.com|c.*", '|'));
        assert!(!valid_list("/re/", '|'));
        assert!(!valid_list("a.com||b.com", '|'));
    }
}
