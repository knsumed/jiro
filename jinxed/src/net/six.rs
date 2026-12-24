//! What IPv6 needs besides IPv4's parts: neighbour discovery (RFC 4861, on
//! the cache of `arp.rs`), addresses made from what routers advertise
//! (RFC 4862), each asked for first in case somebody has it, name servers
//! from the same advertisements (RFC 8106), the groups jinxed listens to
//! (MLDv2, RFC 3810: switches ask), and the size packets may have.
//!
//! No address says which card this is: the last half of each is random,
//! and the global ones are replaced every day (RFC 8981), the old one
//! staying a day more for the connections that have it.
//!
//! Not here: redirects, route options, DHCPv6 (a network that gives
//! addresses only that way gives jinxed none).

use super::arp::Advert;
use super::wire::{self, Packet, Route};
use super::{Addr, Mac, Stack, MTU};

const PREFIXES: usize = 4;
/// The link's own address, and two for each prefix: today's and the last.
const ADDRS: usize = 1 + 2 * PREFIXES;
const ROUTERS: usize = 4;
const SERVERS: usize = 3;
const PATHS: usize = 8;
const ANSWERS: usize = 4;

/// The prefix number of the link's own address.
const LINK: u8 = 0xff;
/// The least any IPv6 link carries.
pub const MIN_MTU: u16 = 1280;
const HOUR_MS: u64 = 3_600_000;
/// Between two questions to routers, at most, while there is none: one may
/// come (with a cable that nobody watches, on USB).
const ROUTERS_MAX_MS: u64 = 60_000;
const DAY_MS: u64 = 24 * HOUR_MS;
/// An address is replaced this long before it is old: the next one must be
/// asked for.
const AHEAD_MS: u64 = 5000;
/// How long a question about our own address waits for "it is mine", and
/// one to routers, the first time.
const DAD_MS: u64 = 1000;
const ROUTERS_MS: u64 = 4000;
/// First messages wait a random time up to this: many machines may start
/// at once.
const SPREAD_MS: u64 = 500;
/// Addresses tried on a prefix when others have them already.
const TRIES: u8 = 3;
/// How long a smaller size of the way to an address is remembered.
const PATH_MS: u64 = 600_000;

const QUERY: u8 = 130;
const ROUTER_ASK: u8 = 133;
const ROUTER_SAYS: u8 = 134;
const ASK: u8 = 135;
const SAYS: u8 = 136;
const REPORT: u8 = 143;

const OPT_FROM: u8 = 1;
const OPT_AT: u8 = 2;
const OPT_NONCE: u8 = 14;

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Is {
    #[default]
    Free = 0,
    /// Being asked for: not ours yet.
    Trying,
    Ready,
}

#[derive(Clone, Copy)]
struct Local {
    is: Is,
    /// Trying: the question went out.
    asked: bool,
    /// Its place in `prefixes`, or `LINK`.
    prefix: u8,
    addr: Addr,
    /// In the question, to know our own if it comes back (RFC 7527).
    nonce: [u8; 6],
    /// Trying: when to ask, then when it is ours.
    at: u64,
    /// When it is no longer used for new connections, and no longer ours.
    old_at: u64,
    gone_at: u64,
}

#[derive(Clone, Copy)]
struct Prefix {
    addr: Addr,
    len: u8,
    tries: u8,
    /// Until when its addresses are on this link, until when ours in it
    /// are new, and until when they are ours; 0: not at all.
    link: u64,
    new: u64,
    valid: u64,
}

#[derive(Clone, Copy)]
struct Router {
    addr: Addr,
    /// 0: none here.
    until: u64,
    /// 0 to 2, from the router (RFC 4191).
    rank: u8,
}

/// A name server, or (`mtu`) the size of packets on the way to `addr`.
#[derive(Clone, Copy)]
struct Until {
    addr: Addr,
    until: u64,
    mtu: u16,
}

/// Somebody asked for our address `ip`.
#[derive(Clone, Copy)]
struct Answer {
    live: bool,
    ip: Addr,
    /// Who; `Addr::NODES` for one looking for a free address.
    to: Addr,
    mac: Mac,
}

/// All of it; zeros are a start from nothing.
pub struct Six {
    addrs: [Local; ADDRS],
    prefixes: [Prefix; PREFIXES],
    routers: [Router; ROUTERS],
    servers: [Until; SERVERS],
    paths: [Until; PATHS],
    answers: [Answer; ANSWERS],
    /// The link's, if a router says so; 0: `MTU`.
    mtu: u16,
    /// Tries for the link's own address.
    tries: u8,
    /// Questions to routers since the last had one, and when the next goes.
    asked: u8,
    ask_at: u64,
    /// Reports of our groups still to send, and when.
    reports: u8,
    report_at: u64,
}

/// Seconds as a router gives them, from `now`: all ones is for ever.
fn until(seconds: u32, now: u64) -> u64 {
    if seconds == u32::MAX { u64::MAX } else { now.saturating_add(seconds as u64 * 1000) }
}

/// Calls `f` with each option of a neighbour discovery message; None if one
/// is empty or goes past the end.
fn options<'a>(mut b: &'a [u8], mut f: impl FnMut(u8, &'a [u8])) -> Option<()> {
    while !b.is_empty() {
        let len = *b.get(1)? as usize * 8;
        let o = b.get(..len).filter(|o| !o.is_empty())?;
        f(o[0], o);
        b = &b[len..];
    }
    Some(())
}

/// The card's address in option `kind`, if it can be one.
fn card_in(b: &[u8], kind: u8) -> Option<Mac> {
    let mut mac = None;
    options(b, |k, o| {
        if k == kind {
            mac = Some([o[2], o[3], o[4], o[5], o[6], o[7]]);
        }
    })?;
    mac.filter(|m| m[0] & 1 == 0 && *m != [0; 6])
}

impl Six {
    /// Another network: nothing is known of it.
    pub fn forget(&mut self) {
        // SAFETY: numbers, bools and an enum whose zero is `Free`.
        unsafe { (self as *mut Six).write_bytes(0, 1) };
    }

    /// The cable was put in, maybe on another network. Our addresses may be
    /// somebody's there, and are not for new connections until a router
    /// says so again.
    pub fn cable_in(&mut self, now: u64) {
        self.routers.iter_mut().for_each(|r| r.until = 0);
        (self.asked, self.ask_at, self.tries) = (0, now, 0);
        self.prefixes.iter_mut().for_each(|p| (p.new, p.tries) = (0, 0));
        for l in self.addrs.iter_mut().filter(|l| l.is != Is::Free) {
            (l.is, l.asked, l.at) = (Is::Trying, false, now);
        }
        (self.reports, self.report_at) = (2, now);
    }

    pub fn ours(&self, a: Addr) -> bool {
        self.addrs.iter().any(|l| l.is == Is::Ready && l.addr == a)
    }

    /// Is `a` a group jinxed is in?
    pub fn listens(&self, a: Addr) -> bool {
        a == Addr::NODES || self.addrs.iter().any(|l| l.is != Is::Free && l.addr.solicited() == a)
    }

    #[cfg(test)]
    pub fn prefixes_used(&self) -> usize {
        self.prefixes.iter().filter(|p| (p.link | p.valid) != 0).count()
    }

    fn on_link(&self, a: Addr, now: u64) -> bool {
        a.link_local() || self.prefixes.iter().any(|p| now < p.link && a.within(p.addr, p.len as u32))
    }

    /// Our addresses that are not only for the link.
    fn wide(&self) -> impl Iterator<Item = &Local> {
        self.addrs.iter().filter(|l| l.is == Is::Ready && l.prefix != LINK)
    }

    /// The link's own address, once it is ours.
    fn link(&self) -> Option<Addr> {
        self.addrs.iter().find(|l| l.is == Is::Ready && l.prefix == LINK).map(|l| l.addr)
    }

    /// An address and a way out are being looked for, or have only just
    /// begun to be: what fails now may work in a moment.
    fn starting(&self) -> bool {
        self.asked < 2 && self.routers.iter().all(|r| r.until == 0)
            || self.addrs.iter().any(|l| l.is == Is::Trying && l.prefix != LINK)
    }

    /// When a local address is no longer for new connections: its own time
    /// or its prefix's.
    fn old_at(&self, l: &Local) -> u64 {
        self.prefixes.get(l.prefix as usize).map_or(u64::MAX, |p| p.new.min(l.old_at))
    }

    fn gone_at(&self, l: &Local) -> u64 {
        self.prefixes.get(l.prefix as usize).map_or(u64::MAX, |p| p.valid.min(l.gone_at))
    }

    /// Somebody else has the address in place `i`.
    fn taken(&mut self, i: usize) {
        let l = &mut self.addrs[i];
        l.is = Is::Free;
        let tries = self.prefixes.get_mut(l.prefix as usize).map_or(&mut self.tries, |p| &mut p.tries);
        *tries += 1;
    }

    /// Prefix `o` of a router's advertisement.
    fn prefix_in(&mut self, o: &[u8], now: u64) {
        let (len, flags) = (o[2], o[3]);
        let (valid, new) = (wire::be32(o, 4).unwrap_or(0), wire::be32(o, 8).unwrap_or(0));
        let Some(Ok(bytes)) = o.get(16..32).map(<[u8; 16]>::try_from) else { return };
        let mask = u128::MAX.checked_shl(128 - len.min(128) as u32).unwrap_or(0);
        let addr = Addr((u128::from_be_bytes(bytes) & mask).to_be_bytes());
        if len > 128 || new > valid || addr.link_local() || addr.multicast() || addr.within(Addr::ANY, 8) {
            return;
        }
        let known = self.prefixes.iter().position(|p| p.len == len && p.addr == addr && (p.link | p.valid) != 0);
        let Some(i) = known.or_else(|| self.prefixes.iter().position(|p| (p.link | p.valid) == 0)) else { return };
        let p = &mut self.prefixes[i];
        if known.is_none() {
            *p = Prefix { addr, len, tries: 0, link: 0, new: 0, valid: 0 };
        }
        if flags & 0x80 != 0 {
            p.link = if valid == 0 { 0 } else { until(valid, now) };
        }
        // We make 64 bits.
        if flags & 0x40 != 0 && len == 64 {
            // Nobody may take our addresses away at once (RFC 4862, 5.5.3).
            let floor = p.valid.min(now.saturating_add(2 * HOUR_MS));
            p.valid = if valid == 0 { floor } else { until(valid, now).max(floor) };
            p.new = if new == 0 { 0 } else { until(new, now) };
        }
    }
}

/// `list` with `addr` until `until` (0: without it).
fn keep(list: &mut [Until], addr: Addr, until: u64, mtu: u16) {
    let at = list.iter().position(|s| s.until != 0 && s.addr == addr);
    if let Some(s) = at.or_else(|| list.iter().position(|s| s.until == 0)).map(|i| &mut list[i]) {
        *s = Until { addr, until, mtu };
    }
}

impl Stack {
    /// The address we send from to reach `to`; None: there is no way.
    pub fn from(&self, to: Addr, now: u64) -> Option<Addr> {
        if self.ours(to) {
            return Some(to);
        }
        if to.is_v4() {
            return self.bound.then_some(self.cfg.ip.into());
        }
        let x = &self.six;
        if to.link_local() {
            return x.link();
        }
        self.next6(to, now)?;
        let best = |l: &&Local| (now < x.old_at(l), l.addr.reach() == to.reach(), l.addr.common(to));
        x.wide().max_by_key(best).map(|l| l.addr)
    }

    /// Should `to`, an IPv6 address, be tried before an IPv4 one? Only
    /// with an address of ours of the same reach, and a way there.
    pub fn first6(&self, to: Addr, now: u64) -> bool {
        self.from(to, now).is_some_and(|a| a.reach() == to.reach())
    }

    /// IPv6 goes past the link.
    pub fn online6(&self, now: u64) -> bool {
        self.router6(now).is_some() && self.six.wide().next().is_some()
    }

    /// Not yet, but it may come in a moment.
    pub fn starting6(&self) -> bool {
        self.six.starting()
    }

    /// Our IPv6 addresses, the link's own too.
    pub fn addrs6(&self) -> impl Iterator<Item = Addr> + '_ {
        self.six.addrs.iter().filter(|l| l.is == Is::Ready).map(|l| l.addr)
    }

    /// The router used: one that answers, then the one it says to prefer.
    pub fn router6(&self, now: u64) -> Option<Addr> {
        let live = self.six.routers.iter().rev().filter(|r| now < r.until);
        live.max_by_key(|r| (!self.arp.silent(r.addr), r.rank)).map(|r| r.addr)
    }

    /// The name servers routers named.
    pub fn servers6(&self, now: u64) -> impl Iterator<Item = Addr> + '_ {
        self.six.servers.iter().filter(move |s| now < s.until).map(|s| s.addr)
    }

    /// Where a packet for `to`, not on this machine, goes next.
    pub(super) fn next6(&self, to: Addr, now: u64) -> Option<Addr> {
        if self.six.on_link(to, now) { Some(to) } else { self.router6(now) }
    }

    /// The largest packet for `to`.
    pub fn mtu_to(&self, to: Addr, now: u64) -> u16 {
        let link = if to.is_v4() || self.six.mtu == 0 { MTU as u16 } else { self.six.mtu };
        self.six.paths.iter().find(|p| now < p.until && p.addr == to).map_or(link, |p| p.mtu.min(link))
    }

    /// A router said packets for `to` may only have `mtu` bytes.
    pub(super) fn path_is(&mut self, to: Addr, mtu: u16, now: u64) {
        let paths = &mut self.six.paths;
        // When all are in use, the one that ends first makes room.
        if paths.iter().all(|p| p.until != 0 && p.addr != to) {
            if let Some(p) = paths.iter_mut().min_by_key(|p| p.until) {
                p.until = 0;
            }
        }
        keep(paths, to, now.saturating_add(PATH_MS), mtu);
    }

    /// Runs the timers.
    pub(super) fn six_tick(&mut self, now: u64) {
        let x = &mut self.six;
        let had = x.routers.iter().any(|r| r.until != 0);
        x.routers.iter_mut().filter(|r| now >= r.until).for_each(|r| r.until = 0);
        x.servers.iter_mut().chain(&mut x.paths).filter(|s| now >= s.until).for_each(|s| s.until = 0);
        if had && x.routers.iter().all(|r| r.until == 0) {
            (x.asked, x.ask_at) = (0, now);
        }
        for i in 0..ADDRS {
            let l = x.addrs[i];
            if now >= x.gone_at(&l) {
                x.addrs[i].is = Is::Free;
            } else if l.is == Is::Trying && l.asked && now >= l.at {
                x.addrs[i].is = Is::Ready;
            }
        }
        for p in x.prefixes.iter_mut() {
            for t in [&mut p.link, &mut p.new, &mut p.valid] {
                *t = if now >= *t { 0 } else { *t };
            }
        }
        let soon = now.saturating_add(AHEAD_MS);
        let mut wanted = [LINK; PREFIXES + 1];
        for (i, w) in wanted[1..].iter_mut().enumerate() {
            *w = i as u8;
        }
        for n in wanted {
            let x = &self.six;
            let (tries, new) = x.prefixes.get(n as usize).map_or((x.tries, u64::MAX), |p| (p.tries, p.new));
            let have = |l: &Local| l.is != Is::Free && l.prefix == n && (l.is == Is::Trying || soon < x.old_at(l));
            if tries < TRIES && soon < new && !x.addrs.iter().any(have) {
                self.new_local(n, now);
            }
        }
    }

    /// Makes an address of prefix `n`, to be asked for.
    fn new_local(&mut self, n: u8, now: u64) {
        let Some(i) = self.six.addrs.iter().position(|l| l.is == Is::Free) else { return };
        let mut a = self.six.prefixes.get(n as usize).map_or(0xfe80 << 112, |p| u128::from_be_bytes(p.addr.0));
        // The last halves kept for groups of machines (RFC 5453) are left.
        let id = loop {
            let id = self.random();
            if id != 0 && id >> 24 != 0x02_005e_fffe && id >> 7 != 0x01fb_ffff_ffff_ffff {
                break id;
            }
        };
        a |= id as u128;
        let nonce = self.random().to_be_bytes();
        let at = now.saturating_add(self.random() % SPREAD_MS);
        // Not all of the network's at the same moment.
        let old_at = now.saturating_add(DAY_MS - self.random() % (DAY_MS / 5 * 2));
        self.six.addrs[i] = Local {
            is: Is::Trying,
            asked: false,
            prefix: n,
            addr: Addr(a.to_be_bytes()),
            nonce: [nonce[0], nonce[1], nonce[2], nonce[3], nonce[4], nonce[5]],
            at,
            old_at,
            gone_at: old_at.saturating_add(DAY_MS),
        };
        // In its group before it is asked for.
        (self.six.reports, self.six.report_at) = (2, at);
    }

    /// Message `m` of neighbour discovery or MLD from `ip.src`, whose
    /// checksum is good.
    pub(super) fn six_in(&mut self, src_mac: Mac, ip: &Packet, now: u64) {
        let m = ip.data;
        if m[0] == QUERY {
            // Routers ask on the link only; the answers are spread.
            if ip.hops == 1 && ip.src.link_local() && m.len() >= 24 {
                let at = now.saturating_add(self.random() % 1000);
                let x = &mut self.six;
                (x.reports, x.report_at) = (x.reports.max(1), at);
            }
            return;
        }
        // From this link, in one piece (RFC 6980).
        if ip.hops != 255 || m[1] != 0 || !ip.plain {
            return;
        }
        match m[0] {
            ROUTER_SAYS if m.len() >= 16 && ip.src.link_local() => self.router_in(ip.src, m, now),
            ASK | SAYS if m.len() >= 24 => {
                let Ok(about) = <[u8; 16]>::try_from(&m[8..24]).map(Addr) else { return };
                if about.multicast() || options(&m[24..], |_, _| ()).is_none() {
                    return;
                }
                if m[0] == ASK { self.asked_for(src_mac, ip, about, now) } else { self.told(ip, about, now) }
            }
            _ => {}
        }
    }

    /// Someone asks who has `about`.
    fn asked_for(&mut self, src_mac: Mac, ip: &Packet, about: Addr, now: u64) {
        let o = &ip.data[24..];
        let i = self.six.addrs.iter().position(|l| l.is != Is::Free && l.addr == about);
        let looking = ip.src == Addr::ANY;
        if looking && ip.dst != about.solicited() {
            return;
        }
        let Some(i) = i else { return };
        if self.six.addrs[i].is == Is::Trying {
            // Two machines want it, unless the question is our own.
            let mut mine = false;
            _ = options(o, |k, b| mine |= k == OPT_NONCE && b[2..] == self.six.addrs[i].nonce);
            if looking && !mine {
                self.six.taken(i);
            }
            return;
        }
        let (to, mac) = if looking { (Addr::NODES, Addr::NODES.group_mac()) } else { (ip.src, src_mac) };
        if !looking {
            if mac[0] & 1 != 0 || ip.src.multicast() || !self.six.on_link(ip.src, now) {
                return;
            }
            if let Some(m) = card_in(o, OPT_FROM) {
                self.arp.learn(ip.src, m, now, true);
            }
        }
        if let Some(a) = self.six.answers.iter_mut().find(|a| !a.live) {
            *a = Answer { live: true, ip: about, to, mac };
        }
    }

    /// Someone says it has `about`.
    fn told(&mut self, ip: &Packet, about: Addr, now: u64) {
        let flags = ip.data[4];
        let solicited = flags & 0x40 != 0;
        if solicited && ip.dst.multicast() {
            return;
        }
        match self.six.addrs.iter().position(|l| l.is != Is::Free && l.addr == about) {
            // What is ours already stays so.
            Some(i) if self.six.addrs[i].is == Is::Trying => self.six.taken(i),
            Some(_) => {}
            None => {
                let mac = card_in(&ip.data[24..], OPT_AT);
                self.arp.advertised(&Advert { ip: about, mac, solicited, replaces: flags & 0x20 != 0 }, now);
            }
        }
    }

    /// A router says what this network is.
    fn router_in(&mut self, src: Addr, m: &[u8], now: u64) {
        let o = &m[16..];
        if options(o, |_, _| ()).is_none() {
            return;
        }
        let life = wire::be16(m, 6).unwrap_or(0) as u32;
        let rank = match m[5] >> 3 & 3 {
            1 => 2,
            3 => 0,
            _ => 1,
        };
        let x = &mut self.six;
        let at = x.routers.iter().position(|r| r.until != 0 && r.addr == src);
        if let Some(r) = at.or_else(|| x.routers.iter().position(|r| r.until == 0)).map(|i| &mut x.routers[i]) {
            *r = Router { addr: src, until: if life == 0 { 0 } else { until(life, now) }, rank };
        }
        _ = options(o, |k, o| match (k, o.len()) {
            (3, 32) => x.prefix_in(o, now),
            (5, 8) => {
                if let Some(mtu) = wire::be32(o, 4).filter(|v| (MIN_MTU as u32..=MTU as u32).contains(v)) {
                    x.mtu = mtu as u16;
                }
            }
            (25, 24..) => {
                let life = wire::be32(o, 4).unwrap_or(0);
                for a in o[8..].chunks_exact(16) {
                    let Ok(a) = <[u8; 16]>::try_from(a).map(Addr) else { continue };
                    if !(a.multicast() || a.unspecified() || a.loopback() || a.is_v4()) {
                        keep(&mut x.servers, a, if life == 0 { 0 } else { until(life, now) }, 0);
                    }
                }
            }
            _ => {}
        });
        if let Some(mac) = card_in(o, OPT_FROM) {
            self.arp.learn(src, mac, now, life != 0);
        }
    }

    /// Our own message, if one is to go.
    pub(super) fn six_out(&mut self, now: u64, out: &mut [u8]) -> Option<usize> {
        let at = wire::L4_AT;
        let own = self.mac;
        let link = self.six.link();
        let route = move |src: Addr, to: Addr, mac: Mac| Route { src_mac: own, dst_mac: mac, src, dst: to };
        // Reports first: a switch may send a group only where one was.
        if self.six.reports > 0 && now >= self.six.report_at {
            self.six.reports -= 1;
            self.six.report_at = now.saturating_add(1000);
            wire::put(out, at + 8, &[REPORT, 0, 0, 0, 0, 0, 0, 0]);
            let mut n = 0;
            for l in self.six.addrs.iter().filter(|l| l.is != Is::Free) {
                // "I listen to all that is sent to it": from now on.
                wire::put(out, at + 16 + 20 * n, &[4, 0, 0, 0]);
                wire::put(out, at + 20 + 20 * n, &l.addr.solicited().0);
                n += 1;
            }
            wire::put16(out, at + 14, n as u16);
            let r = route(link.unwrap_or(Addr::ANY), Addr::REPORTS, Addr::REPORTS.group_mac());
            return Some(wire::put_icmp_alert(out, &r, 8 + 20 * n));
        }
        if let Some(a) = self.six.answers.iter_mut().find(|a| a.live) {
            a.live = false;
            let a = *a;
            // It replaces what they know, and answers if they asked.
            wire::put(out, at, &[SAYS, 0, 0, 0, if a.to == Addr::NODES { 0x20 } else { 0x60 }, 0, 0, 0]);
            wire::put(out, at + 8, &a.ip.0);
            wire::put(out, at + 24, &[OPT_AT, 1]);
            wire::put(out, at + 26, &own);
            return Some(wire::put_icmp_hops(out, &route(a.ip, a.to, a.mac), 32, 255));
        }
        if let Some(l) = self.six.addrs.iter_mut().find(|l| l.is == Is::Trying && !l.asked && now >= l.at) {
            (l.asked, l.at) = (true, now.saturating_add(DAD_MS));
            let to = l.addr.solicited();
            wire::put(out, at, &[ASK, 0, 0, 0, 0, 0, 0, 0]);
            wire::put(out, at + 8, &l.addr.0);
            wire::put(out, at + 24, &[OPT_NONCE, 1]);
            wire::put(out, at + 26, &l.nonce);
            return Some(wire::put_icmp_hops(out, &route(Addr::ANY, to, to.group_mac()), 32, 255));
        }
        if self.six.routers.iter().all(|r| r.until == 0) && now >= self.six.ask_at {
            // Later and later: there may never be one (RFC 7559).
            let x = &mut self.six;
            x.ask_at = now.saturating_add((ROUTERS_MS << x.asked.min(10)).min(ROUTERS_MAX_MS));
            x.asked = x.asked.saturating_add(1);
            wire::put(out, at, &[ROUTER_ASK, 0, 0, 0, 0, 0, 0, 0, OPT_FROM, 1]);
            wire::put(out, at + 10, &own);
            let r = route(link.unwrap_or(Addr::ANY), Addr::ROUTERS, Addr::ROUTERS.group_mac());
            return Some(wire::put_icmp_hops(out, &r, if link.is_some() { 16 } else { 8 }, 255));
        }
        let (ip, mac) = self.arp.doubt(now)?;
        Some(self.solicit(ip, Some(mac), now, out))
    }

    /// The question who has `about`, in `out`: to the one we think has it,
    /// or to its group.
    pub(super) fn solicit(&mut self, about: Addr, mac: Option<Mac>, now: u64, out: &mut [u8]) -> usize {
        let at = wire::L4_AT;
        wire::put(out, at, &[ASK, 0, 0, 0, 0, 0, 0, 0]);
        wire::put(out, at + 8, &about.0);
        wire::put(out, at + 24, &[OPT_FROM, 1]);
        wire::put(out, at + 26, &self.mac);
        let (dst, dst_mac) = mac.map_or((about.solicited(), about.solicited().group_mac()), |m| (about, m));
        let src = self.from(about, now).or(self.addrs6().next()).unwrap_or(Addr::ANY);
        wire::put_icmp_hops(out, &Route { src_mac: self.mac, dst_mac, src, dst }, 32, 255)
    }

}
