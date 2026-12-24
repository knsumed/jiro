//! The neighbours: a small cache of the addresses on our subnet that we
//! talk to, for ARP and IPv6 (`six.rs`), requests for the ones we need (at
//! most one a second each), and ARP's replies to requests for our own
//! address.

use super::wire::{self, Arp};
use super::{Addr, Ip, Mac, Stack};

pub const ENTRIES: usize = 16;
const REASK_MS: u64 = 1000;
/// How long an IPv6 neighbour is believed to be there after it said so.
const REACHABLE_MS: u64 = 30_000;
/// Questions with no answer after which one is not there.
const PROBES: u8 = 3;

const FREE: u8 = 0;
const ASKED: u8 = 1;
const KNOWN: u8 = 2;

#[derive(Clone, Copy)]
struct Entry {
    state: u8,
    ip: Addr,
    mac: Mac,
    asked: u64,
    used: u64,
    /// IPv6: until when its last answer to us counts, and questions sent
    /// since then without an answer (all of them, while it is only ASKED).
    sure: u64,
    probes: u8,
}

pub struct Cache {
    e: [Entry; ENTRIES],
}

/// What the cache says about an address.
pub enum Find {
    Known(Mac),
    /// Send a request now.
    Ask,
    /// A request went out less than a second ago.
    Wait,
}

/// What an IPv6 neighbour's advertisement says.
pub struct Advert {
    pub ip: Addr,
    pub mac: Option<Mac>,
    /// It answers our question; it takes the place of what we know.
    pub solicited: bool,
    pub replaces: bool,
}

impl Cache {
    pub fn forget(&mut self) {
        self.e.iter_mut().for_each(|e| e.state = FREE);
    }

    /// The IPv4 addresses it knows.
    pub fn known(&self) -> impl Iterator<Item = (Ip, Mac)> + '_ {
        self.e.iter().filter(|e| e.state == KNOWN).filter_map(|e| Some((e.ip.as_v4()?, e.mac)))
    }

    fn entry(&mut self, ip: Addr) -> Option<&mut Entry> {
        self.e.iter_mut().find(|e| e.state != FREE && e.ip == ip)
    }

    pub fn find(&mut self, ip: Addr, now: u64) -> Find {
        if let Some(e) = self.entry(ip) {
            e.used = now;
            if e.state == KNOWN {
                return Find::Known(e.mac);
            }
            if now >= e.asked.saturating_add(REASK_MS) {
                e.asked = now;
                e.probes = e.probes.saturating_add(1);
                return Find::Ask;
            }
            return Find::Wait;
        }
        // Every entry may be a request still waiting for its answer: then
        // this address waits its turn, or with more next hops than entries
        // they would push each other out and be asked for again forever.
        let Some(e) = self.victim(now) else { return Find::Wait };
        *e = Entry { state: ASKED, ip, mac: [0; 6], asked: now, used: now, sure: 0, probes: 1 };
        Find::Ask
    }

    /// Records that `ip` is at `mac`: always if we asked for it, and as a new
    /// entry only if `insert`.
    pub fn learn(&mut self, ip: Addr, mac: Mac, now: u64, insert: bool) {
        let e = match self.e.iter_mut().position(|e| e.state != FREE && e.ip == ip) {
            Some(i) => &mut self.e[i],
            None if insert => match self.victim(now) {
                Some(e) => e,
                None => return,
            },
            None => return,
        };
        // What an IPv6 neighbour says by itself does not prove that it
        // hears us: it is asked as soon as it is used.
        let sure = if e.state == KNOWN && e.ip == ip && e.mac == mac { e.sure } else { 0 };
        *e = Entry { state: KNOWN, ip, mac, asked: now, used: now, sure, probes: 0 };
    }

    /// Takes in an advertisement (RFC 4861, 7.2.5): only of an address we
    /// asked for.
    pub fn advertised(&mut self, a: &Advert, now: u64) {
        let Some(e) = self.entry(a.ip) else { return };
        let mac = match a.mac {
            Some(m) => m,
            None if e.state == KNOWN => e.mac,
            None => return,
        };
        if e.state == KNOWN && mac != e.mac && !a.replaces {
            e.sure = 0;
            return;
        }
        if a.solicited {
            (e.sure, e.probes) = (now.saturating_add(REACHABLE_MS), 0);
        } else if mac != e.mac {
            e.sure = 0;
        }
        (e.state, e.mac) = (KNOWN, mac);
    }

    /// An IPv6 neighbour in use that did not answer for a while: it is
    /// asked again, at the address we have; one that stays silent is
    /// forgotten.
    pub fn doubt(&mut self, now: u64) -> Option<(Addr, Mac)> {
        for e in self.e.iter_mut() {
            if e.state != KNOWN || e.ip.is_v4() || e.used < e.sure || now < e.sure {
                continue;
            }
            if e.probes > 0 && now < e.asked.saturating_add(REASK_MS) {
                continue;
            }
            if e.probes >= PROBES {
                *e = Entry { state: ASKED, asked: now, ..*e };
                continue;
            }
            e.probes += 1;
            e.asked = now;
            return Some((e.ip, e.mac));
        }
        None
    }

    /// Was `ip` asked for again and again, with no answer?
    pub fn silent(&self, ip: Addr) -> bool {
        self.e.iter().any(|e| e.state == ASKED && e.ip == ip && e.probes >= PROBES)
    }

    /// A free entry, or else the one used longest ago, but never a request
    /// sent less than a second ago.
    fn victim(&mut self, now: u64) -> Option<&mut Entry> {
        let young = |e: &Entry| e.state == ASKED && now < e.asked.saturating_add(REASK_MS);
        let i = match self.e.iter().position(|e| e.state == FREE) {
            Some(i) => i,
            None => (0..ENTRIES).filter(|&i| !young(&self.e[i])).min_by_key(|&i| self.e[i].used)?,
        };
        Some(&mut self.e[i])
    }
}

impl Stack {
    /// The machines of our subnet it knows.
    pub fn neighbours(&self) -> impl Iterator<Item = (Ip, Mac)> + '_ {
        self.arp.known()
    }

    pub(super) fn arp_in(&mut self, p: &[u8], now: u64) {
        let Some(a) = wire::arp(p) else { return };
        // Nobody else is at our address, and no card has a zero address.
        let bogus = a.sha[0] & 1 != 0 || a.sha == [0; 6] || a.spa == self.cfg.ip;
        if !self.bound || a.spa == [0; 4] || bogus || !self.unicast(a.spa.into()) {
            return;
        }
        let to_us = a.tpa == self.cfg.ip;
        self.arp.learn(a.spa.into(), a.sha, now, to_us);
        if to_us && a.op == 1 && self.reply_len == 0 {
            let r = Arp { op: 2, sha: self.mac, spa: self.cfg.ip, tha: a.sha, tpa: a.spa };
            self.reply_len = wire::put_arp(&mut self.reply, a.sha, self.mac, &r);
        }
    }

    /// An ARP request for `ip` in `out`; returns its length.
    pub(super) fn arp_request(&mut self, ip: Ip, out: &mut [u8]) -> usize {
        let r = Arp { op: 1, sha: self.mac, spa: self.cfg.ip, tha: [0; 6], tpa: ip };
        wire::put_arp(out, wire::BROADCAST, self.mac, &r)
    }
}
