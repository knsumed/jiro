//! The ad blocker: decides which requests go out and which elements are
//! hidden, from filter lists in Adblock Plus syntax (EasyList, EasyPrivacy,
//! and the user's own rules). Written for tabi from scratch.
//!
//! Network rules are kept in one text arena (the rule as written) plus a
//! small fixed-size record each. The index cuts every pattern into tokens
//! (runs of letters, digits and `%`), keeps the rule under its rarest token,
//! and on a check looks only at the rules under the tokens of the address.
//! Rules with no usable token (and `/regex/` rules) sit in one extra list
//! that every check walks.
//!
//! Decisions, in order:
//! 1. The user turned the blocker off for the page's site
//!    ([`Blocker::set_site_allowed`]): allow.
//! 2. An `$important` rule matches: block, unless the page is allowed by an
//!    `@@...$document` rule or an `@@...$important` exception matches.
//! 3. A blocking rule matches: block, unless the page is allowed by an
//!    `@@...$document` rule or an `@@` exception matches the request.
//! 4. Otherwise allow.
//!
//! The page the user opened ([`Kind::Document`]) is only ever blocked by a
//! rule that says `$document`; rules with no type apply to the requests a
//! page makes, never to pages or pop-ups.
//!
//! "Third-party" compares registrable domains, worked out with a short list
//! of public suffixes ([`domain`]): `cdn.example.com` on `www.example.com`
//! is first-party, `bbc.co.uk` on `itv.co.uk` is third-party.

mod cosmetic;
mod domain;
mod parse;
mod pattern;
mod regex;
mod table;
#[cfg(test)]
mod tests;

use alloc::string::String;
use alloc::vec::Vec;

use cosmetic::Cosmetics;
use parse::*;
use pattern::Subject;
use regex::Regex;
use table::{hash64, Table};

/// What a request fetches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The page itself (the address the user typed or followed).
    Document,
    /// A page in a frame.
    Subdocument,
    Stylesheet,
    Image,
    Script,
    Font,
    Media,
    Xhr,
    /// A page opened in a new window or tab by the page.
    Popup,
    Other,
}

impl Kind {
    fn bit(self) -> u16 {
        match self {
            Kind::Document => T_DOCUMENT,
            Kind::Subdocument => T_SUBDOCUMENT,
            Kind::Stylesheet => T_STYLESHEET,
            Kind::Image => T_IMAGE,
            Kind::Script => T_SCRIPT,
            Kind::Font => T_FONT,
            Kind::Media => T_MEDIA,
            Kind::Xhr => T_XHR,
            Kind::Popup => T_POPUP,
            Kind::Other => T_OTHER,
        }
    }
}

/// One request to check.
#[derive(Clone, Copy, Debug)]
pub struct Request<'a> {
    /// The full address, "https://host/path?query".
    pub url: &'a str,
    /// The host of the page that makes the request ("" for the page itself).
    pub page_host: &'a str,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    /// Blocked by `rule` (the rule as written in its list).
    Block {
        rule: String,
    },
    /// A blocking rule matched but an exception (`@@`) or the page's
    /// `@@...$document` rule lets it through.
    Exception,
}

/// Which list a rule comes from: it decides how a block is counted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListKind {
    /// EasyList: ads.
    Ads,
    /// EasyPrivacy: trackers.
    Privacy,
    /// Rules the user wrote.
    User,
}

/// How a blocked request is counted in [`PageStats`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Ad,
    Tracker,
    Popup,
}

/// What the blocker did on one page; the shield shows it. The app resets it
/// when a new page starts loading and adds the hidden elements itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PageStats {
    pub ads: u32,
    pub trackers: u32,
    pub popups: u32,
    /// Elements hidden by element hiding rules.
    pub hidden: u32,
}

impl PageStats {
    pub fn reset(&mut self) {
        *self = PageStats::default();
    }

    pub fn add(&mut self, c: Category) {
        match c {
            Category::Ad => self.ads += 1,
            Category::Tracker => self.trackers += 1,
            Category::Popup => self.popups += 1,
        }
    }

    /// Requests blocked on the page.
    pub fn blocked(&self) -> u32 {
        self.ads + self.trackers + self.popups
    }
}

/// The list a rule came from, in the flags above the parser's.
const F_LIST_SHIFT: u16 = 12;
const F_LIST_MASK: u16 = 3 << F_LIST_SHIFT;

/// No rule (end of a chain).
const NONE: u32 = u32::MAX;

/// One network rule. 24 bytes; the text lives in the arena.
#[derive(Clone, Copy)]
struct Rule {
    /// The rule as written: arena range.
    text: u32,
    text_len: u32,
    /// Start of the `domain=` value in the arena (it ends at ',' or at the
    /// end of the rule); 0 when there is none.
    domains: u32,
    /// The pattern: offset from `text`, and length. For a regex rule,
    /// `pat_len` is the index in `Blocker::regexes`.
    pat: u16,
    pat_len: u16,
    types: u16,
    flags: u16,
    /// Next rule under the same token.
    next: u32,
}

/// Rules keyed by token.
struct Index {
    /// Token hash -> bucket number.
    map: Table<u32>,
    /// Bucket: (first rule, number of rules).
    buckets: Vec<(u32, u32)>,
    /// Rules with no usable token.
    rest: u32,
    rest_len: u32,
}

impl Index {
    fn new() -> Index {
        Index { map: Table::new(), buckets: Vec::new(), rest: NONE, rest_len: 0 }
    }

    fn bytes(&self) -> usize {
        self.map.bytes() + self.buckets.capacity() * 8
    }

    fn count(&self, token: u32) -> u32 {
        self.map.get(token).map_or(0, |b| self.buckets[b as usize].1)
    }

    /// Links `rules[id]` in under `token` (None: no usable token).
    fn insert(&mut self, rules: &mut [Rule], id: u32, token: Option<u32>) {
        match token {
            None => {
                rules[id as usize].next = self.rest;
                self.rest = id;
                self.rest_len += 1;
            }
            Some(t) => {
                let n = self.buckets.len() as u32;
                let b = *self.map.entry(t, n);
                if b == n {
                    self.buckets.push((NONE, 0));
                }
                let bucket = &mut self.buckets[b as usize];
                rules[id as usize].next = bucket.0;
                bucket.0 = id;
                bucket.1 += 1;
            }
        }
    }
}

/// A request, prepared once for all the rules it is checked against.
struct Ctx<'a> {
    subject: Subject<'a>,
    /// Host of the page, lowercase.
    page: &'a str,
    third: bool,
    /// Type bits the rule must share.
    types: u16,
}

/// The ad blocker.
pub struct Blocker {
    /// Every rule as written, one after the other.
    arena: String,
    rules: Vec<Rule>,
    regexes: Vec<Regex>,
    block: Index,
    important: Index,
    exceptions: Index,
    cosmetics: Cosmetics,
    /// Hashes of the rules `$badfilter` rules cancel.
    badfilters: Table<u64>,
    /// Sites where the user turned the blocker off.
    allowed: Vec<String>,
    ignored: usize,
}

impl Default for Blocker {
    fn default() -> Blocker {
        Blocker::new()
    }
}

fn lowercase(s: &str) -> Vec<u8> {
    s.bytes().map(|b| b.to_ascii_lowercase()).collect()
}

/// The host of a domain name as typed: lowercase, no trailing dot, no port.
fn clean_host(h: &str) -> String {
    let mut h = h.trim().to_ascii_lowercase();
    if let Some(c) = h.find(':').filter(|_| !h.starts_with('[')) {
        h.truncate(c);
    }
    while h.ends_with('.') {
        h.pop();
    }
    h
}


/// The lines of a list that apply to tabi. uBlock Origin's lists hold
/// `!#if TOKEN` ... `!#else` ... `!#endif` blocks for its builds (env_firefox,
/// env_chromium, env_mobile, cap_html_filtering, ext_ubol, ...): tabi is
/// none of them, so every token is false and `!TOKEN` true. `a && b`,
/// `a || b` are read too. Other `!#` lines (`!#include`) are comments.
pub fn active_lines(text: &str) -> impl Iterator<Item = &str> {
    // One entry per open `!#if`: is its branch taken?
    let mut open: Vec<bool> = Vec::new();
    text.lines().filter(move |line| {
        let t = line.trim();
        if let Some(cond) = t.strip_prefix("!#if ") {
            open.push(condition(cond));
            return false;
        }
        if t == "!#else" {
            if let Some(top) = open.last_mut() {
                *top = !*top;
            }
            return false;
        }
        if t == "!#endif" {
            open.pop();
            return false;
        }
        open.iter().all(|&on| on)
    })
}

/// A `!#if` condition with every token false.
fn condition(c: &str) -> bool {
    c.split("||").any(|any| {
        any.split("&&").all(|term| {
            let term = term.trim().trim_matches(|ch| ch == '(' || ch == ')').trim();
            // A token alone is false; `!token` is true.
            term.starts_with('!')
        })
    })
}

impl Blocker {
    pub fn new() -> Blocker {
        Blocker {
            arena: String::new(),
            rules: Vec::new(),
            regexes: Vec::new(),
            block: Index::new(),
            important: Index::new(),
            exceptions: Index::new(),
            cosmetics: Cosmetics::new(),
            badfilters: Table::new(),
            allowed: Vec::new(),
            ignored: 0,
        }
    }

    /// Adds the rules of a filter list (Adblock Plus syntax, one rule a
    /// line). Lines tabi cannot use are skipped and counted in
    /// [`Blocker::ignored`].
    pub fn add_list(&mut self, text: &str, list: ListKind) {
        // `$badfilter` rules cancel a rule that may come before them.
        if text.contains("badfilter") {
            for line in active_lines(text).filter(|l| l.contains("badfilter")) {
                if let Some(target) = parse::badfilter_target(line) {
                    self.badfilters.insert(hash64(target.as_bytes()), 1);
                }
            }
        }
        let list_bits = (match list {
            ListKind::Ads => 0,
            ListKind::Privacy => 1,
            ListKind::User => 2,
        }) << F_LIST_SHIFT;
        for line in active_lines(text) {
            let line = line.trim();
            if self.badfilters.len() > 0 && self.badfilters.get(hash64(line.as_bytes())).is_some() {
                self.ignored += 1;
                continue;
            }
            match parse::parse(line) {
                parse::Line::Nothing => {}
                parse::Line::Ignored => self.ignored += 1,
                parse::Line::Net(n) => self.add_net(line, n, list_bits),
                parse::Line::Cosmetic(c) => {
                    let base = self.arena.len();
                    self.arena.push_str(line);
                    let doms = (base + c.domains.0, base + c.domains.1);
                    let sel = (base + c.selector.0, base + c.selector.1);
                    self.cosmetics.add(&self.arena, doms, sel, c.exception);
                }
            }
        }
        self.arena.shrink_to_fit();
        self.rules.shrink_to_fit();
        self.regexes.shrink_to_fit();
        for index in [&mut self.block, &mut self.important, &mut self.exceptions] {
            index.buckets.shrink_to_fit();
        }
        self.cosmetics.shrink();
    }

    fn add_net(&mut self, line: &str, n: parse::Net, list_bits: u16) {
        if self.arena.len() + line.len() >= u32::MAX as usize {
            self.ignored += 1;
            return;
        }
        let base = self.arena.len() as u32;
        self.arena.push_str(line);
        let id = self.rules.len() as u32;
        let mut rule = Rule {
            text: base,
            text_len: line.len() as u32,
            domains: n.domains.map_or(0, |(s, _)| base + s as u32),
            pat: n.pattern.0 as u16,
            pat_len: (n.pattern.1 - n.pattern.0) as u16,
            types: n.types,
            flags: n.flags | list_bits,
            next: NONE,
        };
        let anchors = n.anchors();
        if let Some(re) = n.regex {
            if self.regexes.len() >= u16::MAX as usize {
                self.ignored += 1;
                return;
            }
            rule.pat_len = self.regexes.len() as u16;
            self.regexes.push(re);
        }
        self.rules.push(rule);
        let index = if n.flags & F_EXCEPTION != 0 {
            &mut self.exceptions
        } else if n.flags & F_IMPORTANT != 0 {
            &mut self.important
        } else {
            &mut self.block
        };
        // The rarest token of the pattern; common ones only as a last resort.
        let mut best: Option<(u32, bool, usize, u32)> = None; // (count, common, -len, hash)
        if n.flags & F_REGEX == 0 {
            let pat = lowercase(&line[n.pattern.0..n.pattern.1]);
            pattern::pattern_tokens(&pat, anchors, |h, tok| {
                let common = pattern::is_common(tok);
                let c = index.count(h);
                let better = match best {
                    None => true,
                    Some((bc, bcommon, blen, _)) => {
                        (common, c, usize::MAX - tok.len()) < (bcommon, bc, usize::MAX - blen)
                    }
                };
                if better {
                    best = Some((c, common, tok.len(), h));
                }
            });
        }
        index.insert(&mut self.rules, id, best.map(|b| b.3));
    }

    /// Number of rules in use (network and element hiding).
    pub fn rules(&self) -> usize {
        self.rules.len() + self.cosmetics.rules()
    }

    /// Number of rules left out because tabi does not support them.
    pub fn ignored(&self) -> usize {
        self.ignored
    }

    /// Heap bytes held by the blocker: rule text, records, index, selectors.
    pub fn memory(&self) -> usize {
        self.arena.capacity()
            + self.rules.capacity() * core::mem::size_of::<Rule>()
            + self.regexes.capacity() * core::mem::size_of::<Regex>()
            + self.regexes.iter().map(|r| r.bytes()).sum::<usize>()
            + self.block.bytes()
            + self.important.bytes()
            + self.exceptions.bytes()
            + self.cosmetics.bytes()
            + self.badfilters.bytes()
    }

    /// Turns the blocker off (`allowed`) or back on for a site: its pages
    /// and the pages of its subdomains load everything and hide nothing.
    pub fn set_site_allowed(&mut self, host: &str, allowed: bool) {
        let host = clean_host(host);
        self.allowed.retain(|h| *h != host);
        if allowed && !host.is_empty() {
            self.allowed.push(host);
        }
    }

    /// True if the user turned the blocker off for this page's site.
    pub fn site_allowed(&self, host: &str) -> bool {
        let host = clean_host(host);
        self.allowed.iter().any(|a| domain::is_under(&host, a))
    }

    fn text(&self, r: &Rule) -> &str {
        &self.arena[r.text as usize..(r.text + r.text_len) as usize]
    }

    fn applies(&self, r: &Rule, c: &Ctx) -> bool {
        if r.types & c.types == 0 {
            return false;
        }
        if (r.flags & F_THIRD != 0 && !c.third) || (r.flags & F_FIRST != 0 && c.third) {
            return false;
        }
        // Regexes are slow to run: the cheap domain test goes first.
        if r.flags & F_REGEX != 0 && !self.domains_apply(r, c) {
            return false;
        }
        let icase = r.flags & F_MATCH_CASE == 0;
        let ok = if r.flags & F_REGEX != 0 {
            let re = &self.regexes[r.pat_len as usize];
            re.is_match(if re.icase() { c.subject.lower } else { c.subject.url })
        } else {
            let s = (r.text + r.pat as u32) as usize;
            let pat = &self.arena.as_bytes()[s..s + r.pat_len as usize];
            let mut anchors = 0;
            if r.flags & F_START != 0 {
                anchors |= pattern::START;
            }
            if r.flags & F_HOST != 0 {
                anchors |= pattern::HOST;
            }
            if r.flags & F_END != 0 {
                anchors |= pattern::END;
            }
            pattern::matches(pat, anchors, icase, &c.subject)
        };
        ok && (r.flags & F_REGEX != 0 || self.domains_apply(r, c))
    }

    /// The rule's `domain=` list (if any) allows this page.
    fn domains_apply(&self, r: &Rule, c: &Ctx) -> bool {
        if r.domains == 0 {
            return true;
        }
        let rest = &self.arena[r.domains as usize..(r.text + r.text_len) as usize];
        let list = &rest[..rest.find(',').unwrap_or(rest.len())];
        domain::list_applies(list, '|', c.page)
    }

    /// The first rule of `index` that applies, looking under each token.
    fn find(&self, index: &Index, tokens: &[u32], c: &Ctx, want: u16) -> Option<u32> {
        let walk = |mut id: u32| {
            while id != NONE {
                let r = &self.rules[id as usize];
                if r.flags & want == want && self.applies(r, c) {
                    return Some(id);
                }
                id = r.next;
            }
            None
        };
        if index.map.len() > 0 {
            for &t in tokens {
                if let Some(b) = index.map.get(t) {
                    if let Some(id) = walk(index.buckets[b as usize].0) {
                        return Some(id);
                    }
                }
            }
        }
        walk(index.rest)
    }

    /// True if an `@@` rule with one of the `types` (`$document`,
    /// `$elemhide`, `$generichide`) matches the page `host` (lowercase).
    fn page_excepted(&self, host: &str, types: u16) -> bool {
        let mut url = String::with_capacity(host.len() + 9);
        url.push_str("https://");
        url.push_str(host);
        url.push('/');
        let b = url.as_bytes();
        let subject = Subject { url: b, lower: b, host: (8, 8 + host.len()) };
        let c = Ctx { subject, page: host, third: false, types };
        let mut tokens = Vec::new();
        pattern::url_tokens(b, |h| tokens.push(h));
        self.find(&self.exceptions, &tokens, &c, 0).is_some()
    }

    /// Decides whether a request may go out.
    pub fn check(&self, req: &Request) -> Verdict {
        self.check_detailed(req).0
    }

    /// Like [`Blocker::check`], and counts a block in `stats`.
    pub fn check_with_stats(&self, req: &Request, stats: &mut PageStats) -> Verdict {
        let (v, c) = self.check_detailed(req);
        if let Some(c) = c {
            stats.add(c);
        }
        v
    }

    /// The verdict and, for a block, how to count it: a pop-up, else a
    /// tracker if the rule comes from EasyPrivacy, else an ad.
    pub fn check_detailed(&self, req: &Request) -> (Verdict, Option<Category>) {
        match self.decide(req) {
            None => (Verdict::Allow, None),
            Some((_, true)) => (Verdict::Exception, None),
            Some((id, false)) => {
                let r = &self.rules[id as usize];
                let cat = if req.kind == Kind::Popup {
                    Category::Popup
                } else if (r.flags & F_LIST_MASK) >> F_LIST_SHIFT == 1 {
                    Category::Tracker
                } else {
                    Category::Ad
                };
                (Verdict::Block { rule: String::from(self.text(r)) }, Some(cat))
            }
        }
    }

    /// None: no blocking rule matched. Some((rule, excepted)).
    fn decide(&self, req: &Request) -> Option<(u32, bool)> {
        let lower = lowercase(req.url);
        let web = ["http://", "https://", "ws://", "wss://"].iter().any(|s| lower.starts_with(s.as_bytes()));
        if !web {
            return None;
        }
        let host = domain::host_range(&lower);
        let req_host = core::str::from_utf8(&lower[host.0..host.1]).unwrap_or("");
        let page_owned;
        let page = if req.page_host.is_empty() || req.kind == Kind::Document {
            req_host
        } else {
            page_owned = clean_host(req.page_host);
            page_owned.as_str()
        };
        if !self.allowed.is_empty() && self.allowed.iter().any(|a| domain::is_under(page, a)) {
            return None;
        }
        let c = Ctx {
            subject: Subject { url: req.url.as_bytes(), lower: &lower, host },
            page,
            third: !domain::same_site(req_host, page),
            types: req.kind.bit(),
        };
        let mut tokens: Vec<u32> = Vec::with_capacity(32);
        pattern::url_tokens(&lower, |h| tokens.push(h));
        tokens.sort_unstable();
        tokens.dedup();

        let excepted = |important: bool| {
            if self.page_excepted(page, T_DOCUMENT) {
                return true;
            }
            let want = if important { F_IMPORTANT } else { 0 };
            self.find(&self.exceptions, &tokens, &c, want).is_some()
        };
        if let Some(id) = self.find(&self.important, &tokens, &c, 0) {
            return Some((id, excepted(true)));
        }
        if let Some(id) = self.find(&self.block, &tokens, &c, 0) {
            return Some((id, excepted(false)));
        }
        None
    }

    /// The selectors of the elements to hide on a page of `host`: the generic
    /// ones (unless an `@@...$generichide` rule matches the page) and those
    /// for the host and its parent domains, minus `#@#` exceptions. Empty if
    /// the site is allowed or an `@@...$document` / `$elemhide` rule matches.
    pub fn hidden_selectors(&self, host: &str) -> Vec<String> {
        let mut out = Vec::new();
        self.for_each_hidden_selector(host, |s| out.push(String::from(s)));
        out
    }

    /// Like [`Blocker::hidden_selectors`], without copying the selectors.
    pub fn for_each_hidden_selector(&self, host: &str, f: impl FnMut(&str)) {
        let host = clean_host(host);
        if self.allowed.iter().any(|a| domain::is_under(&host, a)) {
            return;
        }
        if self.page_excepted(&host, T_DOCUMENT | T_ELEMHIDE) {
            return;
        }
        let generic = !self.page_excepted(&host, T_GENERICHIDE);
        self.cosmetics.for_each(&self.arena, &host, generic, f);
    }
}
