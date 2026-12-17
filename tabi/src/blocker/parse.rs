//! Reads one line of a filter list (Adblock Plus syntax, as EasyList and
//! EasyPrivacy write it) into a network rule or a cosmetic rule.
//!
//! The rule of thumb: a rule tabi does not fully understand is dropped, never
//! guessed at. An unknown option could narrow a rule (`$csp=...` blocks
//! nothing, it adds a header), so applying the rest of it would block pages
//! the list never meant to block.

use super::domain;
use super::pattern::{END, HOST, START};
use super::regex::Regex;

/// Request types, one bit each. The first ten are [`super::Kind`]s.
pub const T_DOCUMENT: u16 = 1 << 0;
pub const T_SUBDOCUMENT: u16 = 1 << 1;
pub const T_STYLESHEET: u16 = 1 << 2;
pub const T_IMAGE: u16 = 1 << 3;
pub const T_SCRIPT: u16 = 1 << 4;
pub const T_FONT: u16 = 1 << 5;
pub const T_MEDIA: u16 = 1 << 6;
pub const T_XHR: u16 = 1 << 7;
pub const T_POPUP: u16 = 1 << 8;
pub const T_OTHER: u16 = 1 << 9;
/// Types tabi never requests, kept so `$ping`-only rules stay narrow.
pub const T_PING: u16 = 1 << 10;
pub const T_WEBSOCKET: u16 = 1 << 11;
pub const T_OBJECT: u16 = 1 << 12;
/// Not requests: what `@@...$elemhide` and `@@...$generichide` turn off.
pub const T_ELEMHIDE: u16 = 1 << 13;
pub const T_GENERICHIDE: u16 = 1 << 14;

/// What a rule without type options applies to: every request but the page
/// itself and pop-ups (as in Adblock Plus).
pub const T_DEFAULT: u16 = T_SUBDOCUMENT
    | T_STYLESHEET
    | T_IMAGE
    | T_SCRIPT
    | T_FONT
    | T_MEDIA
    | T_XHR
    | T_OTHER
    | T_PING
    | T_WEBSOCKET
    | T_OBJECT;

/// Network rule flags.
pub const F_EXCEPTION: u16 = 1 << 0;
pub const F_IMPORTANT: u16 = 1 << 1;
pub const F_MATCH_CASE: u16 = 1 << 2;
pub const F_THIRD: u16 = 1 << 3;
pub const F_FIRST: u16 = 1 << 4;
pub const F_REGEX: u16 = 1 << 5;
pub const F_START: u16 = 1 << 6;
pub const F_HOST: u16 = 1 << 7;
pub const F_END: u16 = 1 << 8;

/// A network rule as read from one line. Ranges are byte offsets in the line.
pub struct Net {
    pub flags: u16,
    pub types: u16,
    /// The pattern without `@@`, anchors and options.
    pub pattern: (usize, usize),
    /// The value of `domain=`, if any.
    pub domains: Option<(usize, usize)>,
    pub regex: Option<Regex>,
}

impl Net {
    pub fn anchors(&self) -> u8 {
        let mut a = 0;
        if self.flags & F_START != 0 {
            a |= START;
        }
        if self.flags & F_HOST != 0 {
            a |= HOST;
        }
        if self.flags & F_END != 0 {
            a |= END;
        }
        a
    }
}

/// An element hiding rule: `domains##selector` or `domains#@#selector`.
pub struct Cosmetic {
    pub exception: bool,
    /// The domain list before `##`; empty for a generic rule.
    pub domains: (usize, usize),
    pub selector: (usize, usize),
}

pub enum Line {
    /// Comments, the `[Adblock Plus 2.0]` header, blank lines.
    Nothing,
    Net(Net),
    Cosmetic(Cosmetic),
    /// A rule tabi does not support; it is left out.
    Ignored,
}

/// Pseudo-classes of extended selectors (Adblock Plus, uBlock Origin,
/// AdGuard) that no CSS engine knows. A selector with one is dropped: a CSS
/// parser that skipped only the unknown part could hide far too much.
const PROCEDURAL: &[&str] = &[
    ":-abp-",
    ":has-text(",
    ":contains(",
    ":xpath(",
    ":style(",
    ":remove(",
    ":remove-attr(",
    ":remove-class(",
    ":upward(",
    ":nth-ancestor(",
    ":matches-css",
    ":matches-attr(",
    ":matches-path(",
    ":matches-prop(",
    ":matches-media(",
    ":min-text-length(",
    ":watch-attr(",
    ":others(",
    ":if(",
    ":if-not(",
    ":shadow",
    ":properties(",
];

pub fn parse(line: &str) -> Line {
    let line = line.trim();
    if line.is_empty() || line.starts_with('!') || line.starts_with('[') {
        return Line::Nothing;
    }
    if let Some(c) = cosmetic(line) {
        return c;
    }
    match network(line) {
        Some(n) => Line::Net(n),
        None => Line::Ignored,
    }
}

/// Recognises `##`, `#@#` and the extended forms (`#?#`, `#$#`, `#%#`,
/// `##+js`, `##^`), which are ignored. Returns None if the line is a network
/// rule.
fn cosmetic(line: &str) -> Option<Line> {
    let p = line.find('#')?;
    let rest = &line[p..];
    let (exception, sep_len) = if rest.starts_with("##") {
        (false, 2)
    } else if rest.starts_with("#@#") {
        (true, 3)
    } else if ["#?#", "#$#", "#%#", "#@?#", "#@$#", "#@%#", "#$?#", "#@$?#"].iter().any(|s| rest.starts_with(s)) {
        // Only ignore it if the part before looks like a domain list.
        let doms = &line[..p];
        return if doms.is_empty() || domain::valid_list(doms, ',') { Some(Line::Ignored) } else { None };
    } else {
        return None;
    };
    let doms = &line[..p];
    if !doms.is_empty() && !domain::valid_list(doms, ',') {
        // "/path#anchor##x" is not a cosmetic rule; nor a valid network one
        // with '##' in it, as far as tabi is concerned.
        return if doms.contains(['/', '|', '^', '$']) { None } else { Some(Line::Ignored) };
    }
    let sel_start = p + sep_len;
    let sel = line[sel_start..].trim();
    if sel.is_empty()
        || sel.starts_with('+')
        || sel.starts_with('^')
        || sel.contains(['{', '}'])
        || PROCEDURAL.iter().any(|x| sel.contains(x))
    {
        return Some(Line::Ignored);
    }
    let sel_start = sel_start + (line[sel_start..].len() - line[sel_start..].trim_start().len());
    Some(Line::Cosmetic(Cosmetic { exception, domains: (0, p), selector: (sel_start, sel_start + sel.len()) }))
}

/// Splits off the options: the text after the last `$`, if it reads as an
/// option list (`$` also appears in addresses and in regexes).
fn split_options(line: &str) -> (usize, Option<usize>) {
    // A regex rule: its options start after the regex's closing "/$". The
    // options may hold regexes too (`header=etag:/^W.../`), so the last
    // '$' is not the place.
    let at = if line.starts_with("@@") { 2 } else { 0 };
    if line[at..].starts_with('/') {
        let b = line.as_bytes();
        for p in at + 1..b.len().saturating_sub(2) {
            if b[p] == b'/' && b[p + 1] == b'$' && (b[p + 2].is_ascii_alphabetic() || b[p + 2] == b'~') {
                return (p + 1, Some(p + 2));
            }
        }
    }
    let Some(d) = line.rfind('$') else {
        return (line.len(), None);
    };
    let opts = &line[d + 1..];
    let looks_like_options = !opts.is_empty()
        && opts.split(',').all(|o| {
            let name = o.split('=').next().unwrap_or("");
            let name = name.strip_prefix('~').unwrap_or(name);
            !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        });
    // A regex rule ends in '/' before its options; "/ab$/" has none.
    if looks_like_options {
        (d, Some(d + 1))
    } else {
        (line.len(), None)
    }
}

fn network(line: &str) -> Option<Net> {
    let mut flags = 0u16;
    let mut start = 0;
    if line.starts_with("@@") {
        flags |= F_EXCEPTION;
        start = 2;
    }
    let (pat_end, opts) = split_options(line);
    if pat_end < start {
        return None;
    }

    // Options.
    let mut types = 0u16;
    let mut not_types = 0u16;
    let mut domains = None;
    let mut badfilter = false;
    if let Some(o) = opts {
        let mut at = o;
        for opt in line[o..].split(',') {
            let here = at;
            at += opt.len() + 1;
            let (neg, name) = match opt.strip_prefix('~') {
                Some(n) => (true, n),
                None => (false, opt),
            };
            let (name, value) = match name.find('=') {
                Some(e) => (&name[..e], Some(&name[e + 1..])),
                None => (name, None),
            };
            let lname = name.to_ascii_lowercase();
            let ty = match lname.as_str() {
                "document" | "doc" => T_DOCUMENT,
                "subdocument" | "frame" => T_SUBDOCUMENT,
                "stylesheet" | "css" => T_STYLESHEET,
                "image" => T_IMAGE,
                "script" => T_SCRIPT,
                "font" => T_FONT,
                "media" => T_MEDIA,
                "xmlhttprequest" | "xhr" => T_XHR,
                "popup" => T_POPUP,
                "other" => T_OTHER,
                "ping" | "beacon" => T_PING,
                "websocket" => T_WEBSOCKET,
                "object" | "object-subrequest" => T_OBJECT,
                "elemhide" | "ehide" => T_ELEMHIDE,
                "generichide" | "ghide" => T_GENERICHIDE,
                _ => 0,
            };
            if ty != 0 {
                if value.is_some() {
                    return None;
                }
                if neg {
                    not_types |= ty;
                } else {
                    types |= ty;
                }
                continue;
            }
            match (lname.as_str(), neg, value) {
                ("third-party" | "3p", false, None) | ("first-party" | "1p", true, None) => flags |= F_THIRD,
                ("third-party" | "3p", true, None) | ("first-party" | "1p", false, None) => flags |= F_FIRST,
                ("important", false, None) => flags |= F_IMPORTANT,
                ("match-case", false, None) => flags |= F_MATCH_CASE,
                ("match-case", true, None) => {}
                ("badfilter", false, None) => badfilter = true,
                ("domain" | "from", false, Some(v)) => {
                    if domains.is_some() || !domain::valid_list(v, '|') {
                        return None;
                    }
                    let vs = here + name.len() + 1;
                    domains = Some((vs, vs + v.len()));
                }
                // csp, redirect, rewrite, removeparam, header, method,
                // denyallow, to, all, sitekey, genericblock, ...
                _ => return None,
            }
        }
    }
    // `$badfilter` rules cancel another rule; the blocker handles them
    // before parsing (see `Blocker::add_list`), here they are dropped.
    if badfilter {
        return None;
    }
    if flags & F_THIRD != 0 && flags & F_FIRST != 0 {
        return None;
    }
    let hide = T_ELEMHIDE | T_GENERICHIDE;
    if (types | not_types) & hide != 0 && (flags & F_EXCEPTION == 0 || not_types & hide != 0) {
        return None; // page-level options only make sense on exceptions
    }
    let types = if types == 0 { T_DEFAULT & !not_types } else { types & !not_types };
    if types == 0 {
        return None; // can never apply
    }

    // A pattern that matches every address is only allowed for rules
    // limited to some sites (`$popup,domain=example.com`).
    let narrowed = domains.is_some_and(|(a, b)| domain::has_positive(&line[a..b], '|'));

    // Pattern.
    let mut ps = start;
    let mut pe = pat_end;
    let pat = &line[ps..pe];
    let mut regex = None;
    if pat.len() >= 2 && pat.starts_with('/') && pat.ends_with('/') {
        let icase = flags & F_MATCH_CASE == 0;
        let re = Regex::new(&pat[1..pat.len() - 1], icase).ok()?;
        if re.is_match(b"") && !narrowed {
            return None; // "//", "/a*/": matches everything
        }
        regex = Some(re);
        flags |= F_REGEX;
        ps += 1;
        pe -= 1;
    } else {
        if line[ps..pe].starts_with("||") {
            flags |= F_HOST;
            ps += 2;
        } else if line[ps..pe].starts_with('|') {
            flags |= F_START;
            ps += 1;
        }
        if pe > ps && line[ps..pe].ends_with('|') {
            flags |= F_END;
            pe -= 1;
        }
        // Stars at the ends add nothing, but undo the anchor next to them.
        while pe > ps && line.as_bytes()[ps] == b'*' {
            if flags & F_HOST != 0 {
                return None; // "||*x": not a host anchor any more
            }
            flags &= !F_START;
            ps += 1;
        }
        while pe > ps && line.as_bytes()[pe - 1] == b'*' {
            flags &= !F_END;
            pe -= 1;
        }
        let p = &line[ps..pe];
        if p.len() > u16::MAX as usize {
            return None;
        }
        if p.bytes().all(|b| b == b'^') && !narrowed {
            return None;
        }
        if flags & F_HOST != 0 && p.is_empty() {
            return None;
        }
    }
    Some(Net { flags, types, pattern: (ps, pe), domains, regex })
}

/// The text of a `$badfilter` rule without that option: the rule it cancels.
/// Returns None if the line is not one.
pub fn badfilter_target(line: &str) -> Option<alloc::string::String> {
    let line = line.trim();
    let d = line.rfind('$')?;
    let opts: alloc::vec::Vec<&str> = line[d + 1..].split(',').collect();
    if !opts.iter().any(|o| o.eq_ignore_ascii_case("badfilter")) {
        return None;
    }
    let mut out = alloc::string::String::from(&line[..d]);
    let rest: alloc::vec::Vec<&str> = opts.into_iter().filter(|o| !o.eq_ignore_ascii_case("badfilter")).collect();
    if !rest.is_empty() {
        out.push('$');
        out.push_str(&rest.join(","));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(line: &str) -> Net {
        match parse(line) {
            Line::Net(n) => n,
            _ => panic!("not a network rule: {line}"),
        }
    }

    fn ignored(line: &str) -> bool {
        matches!(parse(line), Line::Ignored)
    }

    #[test]
    fn comments_and_header() {
        assert!(matches!(parse("! Title: EasyList"), Line::Nothing));
        assert!(matches!(parse("[Adblock Plus 2.0]"), Line::Nothing));
        assert!(matches!(parse("   "), Line::Nothing));
    }

    #[test]
    fn anchors_and_options() {
        let l = "||pagead2.googlesyndication.com^$third-party";
        let n = net(l);
        assert_eq!(&l[n.pattern.0..n.pattern.1], "pagead2.googlesyndication.com^");
        assert_eq!(n.flags & (F_HOST | F_THIRD), F_HOST | F_THIRD);
        assert_eq!(n.types, T_DEFAULT);
        let l = "@@||disqus.com/embed/comments/$subdocument";
        let n = net(l);
        assert!(n.flags & F_EXCEPTION != 0);
        assert_eq!(n.types, T_SUBDOCUMENT);
        let l = "/ad/images/*$image,domain=~studiocalling.it";
        let n = net(l);
        assert_eq!(&l[n.pattern.0..n.pattern.1], "/ad/images/");
        assert_eq!(&l[n.domains.unwrap().0..n.domains.unwrap().1], "~studiocalling.it");
        let n = net("/adhandler/*$~subdocument");
        assert_eq!(n.types, T_DEFAULT & !T_SUBDOCUMENT);
        let n = net("|https://ads.$popup");
        assert_eq!(n.flags & F_START, F_START);
        assert_eq!(n.types, T_POPUP);
        let n = net(".swf|");
        assert_eq!(n.flags & F_END, F_END);
        let n = net("/Ads/sponsor.$stylesheet,match-case");
        assert!(n.flags & F_MATCH_CASE != 0);
    }

    #[test]
    fn unsupported_options_drop_the_rule() {
        assert!(ignored("||thegay.com^$csp=default-src 'self'"));
        assert!(ignored("||googletagmanager.com/gtag/js$important,redirect=googletagmanager_gtm.js,script"));
        assert!(ignored("||x.com^$rewrite=abp-resource:blank-js"));
        assert!(ignored("||x.com^$removeparam=utm_source"));
        // Options that hold a regex of their own: still seen, and ignored.
        assert!(ignored(r#"/^https:\/\/[a-z]{7}\.com\/[a-z]{5}$/$script,3p,header=etag:/^W\/"[0-9a-f]{64}"$/"#));
        assert!(ignored(r#"/^https:\/\/x\.com\//$script,header=via:/, 1\.1 google$/"#));
        assert!(ignored("||x.com^$method=post"));
        assert!(ignored("||x.com^$generichide")); // page options on a blocking rule
        assert!(ignored("||x.com^$third-party,~third-party"));
        assert!(ignored("||x.com^$domain=/re/"));
        assert!(ignored("$third-party")); // would block every third-party request
        assert!(ignored("/(?=lookahead)/"));
        assert!(ignored("//"));
        assert!(ignored("/a*/$image"));
        assert!(matches!(parse("/a*/$image,domain=x.com"), Line::Net(_)));
    }

    #[test]
    fn empty_pattern_needs_narrowing() {
        assert!(matches!(parse("$websocket,domain=pornhub.com|redtube.com"), Line::Net(_)));
        assert!(matches!(parse("$popup,third-party,domain=example.com"), Line::Net(_)));
        assert!(matches!(parse("*$script,domain=a.com"), Line::Net(_)));
        assert!(ignored("*"));
    }

    #[test]
    fn regex_rules() {
        let l = r"/^https?:\/\/(35|104)\.(\d){1,3}\.(\d){1,3}\.(\d){1,3}\//$popup,third-party";
        let n = net(l);
        assert!(n.flags & F_REGEX != 0);
        assert!(n.regex.is_some());
        assert_eq!(n.types, T_POPUP);
        let n = net("/foo$/");
        assert!(n.flags & F_REGEX != 0);
    }

    #[test]
    fn cosmetics() {
        let l = "example.com,~foo.example.com##.ad-box";
        match parse(l) {
            Line::Cosmetic(c) => {
                assert!(!c.exception);
                assert_eq!(&l[c.domains.0..c.domains.1], "example.com,~foo.example.com");
                assert_eq!(&l[c.selector.0..c.selector.1], ".ad-box");
            }
            _ => panic!(),
        }
        match parse("###ad_banner") {
            Line::Cosmetic(c) => assert_eq!(c.selector, (2, 12)),
            _ => panic!(),
        }
        assert!(matches!(parse("#@#.ad"), Line::Cosmetic(Cosmetic { exception: true, .. })));
        assert!(ignored("rome2rio.com#?##hotel-list-wrapper li:has-text(Ad)"));
        assert!(ignored("madewell.com##+js(cookie-remover, dns_cookie)"));
        assert!(ignored("anikore.jp##html[class^=\"loading\"]:style(visibility: visible !important;)"));
        assert!(ignored("example.com#$#abort-on-property-read x"));
        assert!(ignored("example.com##div:has-text(Sponsored)"));
        // A '#' in an address is not a cosmetic rule.
        assert!(matches!(parse("||example.com/#ad"), Line::Net(_)));
    }

    #[test]
    fn badfilter() {
        assert!(ignored("@@||ekitan.com/transit/js/ticket-analytics.js$badfilter,~third-party"));
        assert_eq!(
            badfilter_target("@@||ekitan.com/transit/js/ticket-analytics.js$badfilter,~third-party").unwrap(),
            "@@||ekitan.com/transit/js/ticket-analytics.js$~third-party"
        );
        assert_eq!(badfilter_target("||x.com^$badfilter").unwrap(), "||x.com^");
        assert!(badfilter_target("||x.com^$script").is_none());
    }
}
