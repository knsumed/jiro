//! ARP: a small cache of the addresses on our subnet that we talk to,
//! requests for the ones we need (at most one a second each), and replies
//! to requests for our own address.

use super::wire::{self, Arp};
use super::{Ip, Mac, Stack};

pub const ENTRIES: usize = 8;
const REASK_MS: u64 = 1000;

const FREE: u8 = 0;
const ASKED: u8 = 1;
const KNOWN: u8 = 2;

#[derive(Clone, Copy)]
struct Entry {
    state: u8,
    ip: Ip,
    mac: Mac,
    asked: u64,
    used: u64,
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

impl Cache {
    pub fn find(&mut self, ip: Ip, now: u64) -> Find {
        if let Some(e) = self.e.iter_mut().find(|e| e.state != FREE && e.ip == ip) {
            e.used = now;
            if e.state == KNOWN {
                return Find::Known(e.mac);
            }
            if now >= e.asked.saturating_add(REASK_MS) {
                e.asked = now;
                return Find::Ask;
            }
            return Find::Wait;
        }
        *self.victim() = Entry { state: ASKED, ip, mac: [0; 6], asked: now, used: now };
        Find::Ask
    }

    /// Records that `ip` is at `mac`: always if we asked for it, and as a new
    /// entry only if `insert`.
    pub fn learn(&mut self, ip: Ip, mac: Mac, now: u64, insert: bool) {
        let e = match self.e.iter_mut().position(|e| e.state != FREE && e.ip == ip) {
            Some(i) => &mut self.e[i],
            None if insert => self.victim(),
            None => return,
        };
        *e = Entry { state: KNOWN, ip, mac, asked: now, used: now };
    }

    /// A free entry, or else the one used longest ago.
    fn victim(&mut self) -> &mut Entry {
        let i = match self.e.iter().position(|e| e.state == FREE) {
            Some(i) => i,
            None => (0..ENTRIES).min_by_key(|&i| self.e[i].used).unwrap_or(0),
        };
        &mut self.e[i]
    }
}

impl Stack {
    pub(super) fn arp_in(&mut self, p: &[u8], now: u64) {
        let Some(a) = wire::arp(p) else { return };
        if !self.bound || a.spa == [0; 4] || a.sha[0] & 1 != 0 || !self.unicast(a.spa) {
            return;
        }
        let to_us = a.tpa == self.cfg.ip;
        self.arp.learn(a.spa, a.sha, now, to_us);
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
