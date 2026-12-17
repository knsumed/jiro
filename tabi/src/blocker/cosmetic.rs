//! Element hiding rules: `##sel` (generic, every site), `a.com,~b.a.com##sel`
//! (specific), `#@#sel` and `a.com#@#sel` (exceptions).
//!
//! Selectors stay in the blocker's text arena; this module keeps offsets.
//! Specific rules are reached through a table from each domain they name
//! (and from "name.*" for entity rules such as `google.*##.ad`), so a page
//! only looks at the rules for its host and the host's parent domains.

use alloc::vec::Vec;

use super::domain;
use super::table::{hash64, Table};

#[derive(Clone, Copy)]
struct Sel {
    off: u32,
    len: u32,
    hash: u64,
}

#[derive(Clone, Copy)]
struct Specific {
    sel: Sel,
    /// The domain list before `##`, in the arena.
    doms: u32,
    doms_len: u32,
    exception: bool,
}

/// No node.
const NONE: u32 = u32::MAX;

pub struct Cosmetics {
    generic: Vec<Sel>,
    /// Hashes of the generic selectors, to keep each one once.
    generic_seen: Table<u64>,
    specific: Vec<Specific>,
    /// Chains of specific rules per domain: (rule, next node).
    nodes: Vec<(u32, u32)>,
    by_domain: Table<u64>,
    /// Specific rules with only `~domain` entries: checked on every page.
    negated: Vec<u32>,
    /// `#@#sel` with no domain: the selector is never used.
    global_exceptions: Table<u64>,
}

fn text(arena: &str, s: Sel) -> &str {
    &arena[s.off as usize..(s.off + s.len) as usize]
}

impl Cosmetics {
    pub fn new() -> Cosmetics {
        Cosmetics {
            generic: Vec::new(),
            generic_seen: Table::new(),
            specific: Vec::new(),
            nodes: Vec::new(),
            by_domain: Table::new(),
            negated: Vec::new(),
            global_exceptions: Table::new(),
        }
    }

    pub fn rules(&self) -> usize {
        self.generic.len() + self.specific.len() + self.global_exceptions.len()
    }

    pub fn bytes(&self) -> usize {
        self.generic.capacity() * core::mem::size_of::<Sel>()
            + self.generic_seen.bytes()
            + self.specific.capacity() * core::mem::size_of::<Specific>()
            + self.nodes.capacity() * 8
            + self.by_domain.bytes()
            + self.negated.capacity() * 4
            + self.global_exceptions.bytes()
    }

    pub fn shrink(&mut self) {
        self.generic.shrink_to_fit();
        self.specific.shrink_to_fit();
        self.nodes.shrink_to_fit();
        self.negated.shrink_to_fit();
    }

    /// Adds a rule whose domain list (possibly empty) and selector are at
    /// the given arena ranges.
    pub fn add(&mut self, arena: &str, doms: (usize, usize), sel: (usize, usize), exception: bool) {
        let s = &arena[sel.0..sel.1];
        let sel = Sel { off: sel.0 as u32, len: (sel.1 - sel.0) as u32, hash: hash64(s.as_bytes()) };
        if doms.0 == doms.1 {
            if exception {
                self.global_exceptions.insert(sel.hash, 1);
            } else {
                let seen = self.generic_seen.entry(sel.hash, 0);
                if *seen == 0 {
                    *seen = 1;
                    self.generic.push(sel);
                }
            }
            return;
        }
        let list = &arena[doms.0..doms.1];
        let id = self.specific.len() as u32;
        self.specific.push(Specific { sel, doms: doms.0 as u32, doms_len: (doms.1 - doms.0) as u32, exception });
        if !domain::has_positive(list, ',') {
            self.negated.push(id);
            return;
        }
        for d in list.split(',').filter(|d| !d.starts_with('~')) {
            let key = hash64(d.to_ascii_lowercase().as_bytes());
            let head = self.by_domain.entry(key, NONE);
            self.nodes.push((id, *head));
            *head = self.nodes.len() as u32 - 1;
        }
    }

    /// Calls `f` with every selector to hide on `host` (lowercase). Without
    /// `generic`, only the rules naming a domain are used (`$generichide`).
    pub fn for_each(&self, arena: &str, host: &str, generic: bool, mut f: impl FnMut(&str)) {
        // The rules reachable from the host, its parent domains, and its
        // entity names ("www.google.co.uk" -> "www.google.*", "google.*").
        let mut ids: Vec<u32> = Vec::new();
        let walk = |key: &[u8], ids: &mut Vec<u32>| {
            let mut n = self.by_domain.get(hash64(key)).unwrap_or(NONE);
            while n != NONE {
                let (id, next) = self.nodes[n as usize];
                ids.push(id);
                n = next;
            }
        };
        let mut d = host;
        loop {
            walk(d.as_bytes(), &mut ids);
            match d.find('.') {
                Some(i) => d = &d[i + 1..],
                None => break,
            }
        }
        let suffix = domain::public_suffix(host);
        if suffix.len() < host.len() {
            let mut rest = &host[..host.len() - suffix.len() - 1];
            let mut key = Vec::new();
            loop {
                key.clear();
                key.extend_from_slice(rest.as_bytes());
                key.extend_from_slice(b".*");
                walk(&key, &mut ids);
                match rest.find('.') {
                    Some(i) => rest = &rest[i + 1..],
                    None => break,
                }
            }
        }
        ids.extend_from_slice(&self.negated);
        ids.sort_unstable();
        ids.dedup();

        let mut hide: Vec<Sel> = Vec::new();
        let mut except: Vec<u64> = Vec::new();
        for &id in &ids {
            let r = self.specific[id as usize];
            let list = &arena[r.doms as usize..(r.doms + r.doms_len) as usize];
            let negated_only = !domain::has_positive(list, ',');
            if !domain::list_applies(list, ',', host) {
                continue;
            }
            if r.exception {
                except.push(r.sel.hash);
            } else if generic || !negated_only {
                // `~a.com##sel` counts as generic for `$generichide`.
                hide.push(r.sel);
            }
        }
        except.sort_unstable();
        let allowed = |h: u64| self.global_exceptions.get(h).is_none() && except.binary_search(&h).is_err();
        let mut shown: Vec<u64> = Vec::new();
        for s in hide {
            if allowed(s.hash) && !shown.contains(&s.hash) {
                shown.push(s.hash);
                f(text(arena, s));
            }
        }
        if generic {
            shown.sort_unstable();
            for &s in &self.generic {
                if allowed(s.hash) && shown.binary_search(&s.hash).is_err() {
                    f(text(arena, s));
                }
            }
        }
    }
}
