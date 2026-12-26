//! IP in and out, both kinds. What comes in is checked and sorted by
//! protocol; what goes out finds its next hop (the host itself on our
//! subnet, else the router) through ARP or neighbour discovery. ICMP:
//! replies to pings sent to us, our pings, and what routers say of packets
//! that could not go on.

use super::wire::{self, Packet, Route};
use super::{six, Addr, Error, Mac, Poll, Stack, MTU};

pub const SLOTS: usize = 4;
/// How long a ping waits for its reply.
pub const PING_MS: u64 = 2000;
const PING_DATA: &[u8; 32] = b"abcdefghijklmnopqrstuvwabcdefghi";

const FREE: u8 = 0;
const WAITING: u8 = 1;
const DONE: u8 = 2;

#[derive(Clone, Copy)]
pub struct Ping {
    state: u8,
    sent: bool,
    ip: Addr,
    seq: u16,
    started: u64,
    sent_at: u64,
    rtt: u64,
}

/// Where a packet for an address goes next.
pub enum Hop {
    Mac(Mac),
    /// The question who has it is in the frame buffer: send that instead.
    Sent(usize),
    /// Not yet: no address, or ARP is still waiting.
    Wait,
}

impl Stack {
    /// Frees the pings nobody asked about for `ABANDON_MS`.
    pub(super) fn ping_sweep(&mut self, now: u64) {
        for p in self.pings.iter_mut() {
            if p.state != FREE && now >= p.started.saturating_add(super::ABANDON_MS) {
                p.state = FREE;
            }
        }
    }

    /// Is `a` this machine?
    pub fn ours(&self, a: Addr) -> bool {
        a.loopback() || self.bound && a == self.cfg.ip || self.six.ours(a)
    }

    /// Takes in one frame from the card.
    pub fn receive(&mut self, frame: &[u8], now_ms: u64) {
        self.take(frame, now_ms, false);
    }

    /// Takes in a frame from the card, or from ourselves (`own`).
    pub(super) fn take(&mut self, frame: &[u8], now: u64, own: bool) {
        let Some(e) = wire::eth(frame) else { return };
        if e.dst != self.mac && e.dst != wire::BROADCAST && e.dst[..2] != [0x33; 2] {
            return;
        }
        let ip = match e.kind {
            wire::ETH_ARP => return self.arp_in(e.data, now),
            wire::ETH_IP => wire::ipv4(e.data),
            wire::ETH_IP6 => wire::ipv6(e.data),
            _ => None,
        };
        let Some(ip) = ip else { return };
        // Nobody else has our address, and nothing from this machine to
        // itself comes from outside.
        if !own && (self.ours(ip.src) || ip.dst.loopback()) || ip.src.multicast() {
            return;
        }
        let to_us = self.ours(ip.dst);
        let ours = match ip.dst.as_v4() {
            Some(to) if self.bound => to_us || to == [255; 4] || to == self.subnet_broadcast(),
            Some(_) => to_us || ip.proto == wire::UDP,
            None => to_us || self.six.listens(ip.dst),
        };
        if !ours {
            return;
        }
        match ip.proto {
            wire::ICMP | wire::ICMP6 => self.icmp_in(e.src, &ip, to_us, now),
            wire::UDP => {
                if let Some(u) = wire::udp(&ip) {
                    if u.sport == 67 && u.dport == 68 && ip.dst.is_v4() {
                        self.dhcp_in(u.data, now);
                    } else if to_us && self.udp_in((ip.src, u.sport), (ip.dst, u.dport), u.data, now) {
                        // A program's port.
                    } else if to_us && self.mdns_uses(u.dport) {
                        self.mdns_in((ip.src, u.sport), u.data, now);
                    } else if u.sport == 53 && to_us {
                        self.dns_in(ip.src, u.dport, u.data, now);
                    }
                }
            }
            wire::TCP if to_us => {
                if let Some(t) = wire::tcp(&ip) {
                    self.tcp_in(&ip, &t, own, now);
                }
            }
            _ => {}
        }
    }

    fn icmp_in(&mut self, src_mac: Mac, ip: &Packet, to_us: bool, now: u64) {
        let m = ip.data;
        let v4 = ip.dst.is_v4();
        if (ip.proto == wire::ICMP) != v4 || m.len() < 8 || wire::icmp_sum(ip.src, ip.dst, m) != 0 {
            return;
        }
        let (kind, id, seq) = (m[0], wire::be16(m, 4).unwrap_or(0), wire::be16(m, 6).unwrap_or(0));
        let head = if v4 { wire::HEAD4 } else { wire::HEAD6 };
        let (ask, answer) = if v4 { (8, 0) } else { (128, 129) };
        if kind == ask && to_us && self.reply_len == 0 && m.len() <= MTU - head && src_mac[0] & 1 == 0 {
            let r = Route { src_mac: self.mac, dst_mac: src_mac, src: ip.dst, dst: ip.src };
            wire::put(&mut self.reply, wire::L4_AT, m);
            self.reply[wire::L4_AT] = answer;
            self.reply_len = wire::put_icmp(&mut self.reply, &r, m.len());
        } else if kind == answer && id == self.ping_id {
            let hit = self.pings.iter_mut().find(|p| p.state == WAITING && p.sent && p.seq == seq && p.ip == ip.src);
            if let Some(p) = hit {
                p.state = DONE;
                p.rtt = now.saturating_sub(p.sent_at);
            }
        } else if to_us && kind == if v4 { 3 } else { 1 } && !(v4 && m[1] == 4) {
            // Nobody listens there, or there is no way.
            let none = m[1] == if v4 { 3 } else { 4 };
            self.returned(&m[8..], v4, Err(if none { Error::Refused } else { Error::NoNetwork }), now);
        } else if to_us && kind == if v4 { 3 } else { 2 } {
            // Too big for a link on the way. Never less than every link
            // carries (IPv6), or than a host must take (IPv4).
            let size = if v4 { seq as u32 } else { wire::be32(m, 4).unwrap_or(0) };
            let least = if v4 { 576 } else { six::MIN_MTU as u32 };
            self.returned(&m[8..], v4, Ok(size.clamp(least, MTU as u32) as u16), now);
        } else if !v4 && kind > 129 {
            self.six_in(src_mac, ip, now);
        }
    }

    /// The start `p` of a packet of ours came back with what happened to
    /// it: `Ok`, the size that would have passed. Anyone can send this, so
    /// it must name something we did send.
    fn returned(&mut self, p: &[u8], v4: bool, what: Result<u16, Error>, now: u64) {
        let at = |i: usize| p.get(i..i + 16)?.try_into().ok().map(Addr);
        let (proto, l4, src, dst) = if v4 {
            let head = p.first().map_or(0, |b| (b & 15) as usize * 4);
            (p.get(9), head, wire::ip_at(p, 12).map(Addr::v4), wire::ip_at(p, 16).map(Addr::v4))
        } else {
            (p.get(6), wire::HEAD6, at(8), at(24))
        };
        let (Some(&proto), Some(src), Some(dst)) = (proto, src, dst) else { return };
        let (Some(sport), Some(dport), Some(seq)) = (wire::be16(p, l4), wire::be16(p, l4 + 2), wire::be32(p, l4 + 4)) else {
            return;
        };
        if !self.ours(src) {
            return;
        }
        let sent = match proto {
            wire::TCP => self.tcp_sent((src, sport), (dst, dport), seq),
            wire::UDP => self.udp_went((src, sport), (dst, dport)),
            _ => false,
        };
        match what {
            Ok(mtu) if sent => {
                if mtu < self.mtu_to(dst, now) {
                    self.path_is(dst, mtu, now);
                }
                // Known already too: this connection may have begun before.
                // What is said of a datagram, with no number in it that is
                // hard to guess, does not touch connections.
                if proto == wire::TCP {
                    self.tcp_smaller(dst, self.mtu_to(dst, now));
                }
            }
            Err(e) if sent && proto == wire::TCP => self.tcp_no_way((src, sport), (dst, dport), e),
            _ => {}
        }
    }

    /// The next hop for `dst`; may put the question who has it in `out`.
    pub(super) fn hop(&mut self, dst: Addr, now: u64, out: &mut [u8]) -> Hop {
        if self.ours(dst) {
            // `transmit` gives it back to us.
            return Hop::Mac(self.mac);
        }
        if self.shut {
            return Hop::Wait;
        }
        let next = match dst.as_v4() {
            Some(_) if !self.bound => None,
            Some(ip) => {
                let c = self.cfg;
                let local = (0..4).all(|i| ip[i] & c.mask[i] == c.ip[i] & c.mask[i]);
                Some(if local { ip } else { c.gateway }).filter(|n| *n != [0; 4]).map(Addr::v4)
            }
            None => self.next6(dst, now),
        };
        let Some(next) = next else { return Hop::Wait };
        match self.arp.find(next, now) {
            super::arp::Find::Known(m) => Hop::Mac(m),
            super::arp::Find::Ask => Hop::Sent(match next.as_v4() {
                Some(ip) => self.arp_request(ip, out),
                None => self.solicit(next, None, now, out),
            }),
            super::arp::Find::Wait => Hop::Wait,
        }
    }

    /// The route from our address `src` to `dst` through `mac`.
    pub(super) fn route(&self, mac: Mac, src: Addr, dst: Addr) -> Route {
        Route { src_mac: self.mac, dst_mac: mac, src, dst }
    }

    /// Starts a ping (an ICMP echo request) to `ip`; returns its slot.
    pub fn ping(&mut self, ip: impl Into<Addr>, now_ms: u64) -> Result<u8, Error> {
        let ip = ip.into();
        self.from(ip, now_ms).ok_or(Error::NoNetwork)?;
        if !self.unicast(ip) {
            return Err(Error::BadArgument);
        }
        let i = self.pings.iter().position(|p| p.state == FREE).ok_or(Error::Busy)?;
        self.ping_seq = self.ping_seq.wrapping_add(1);
        // We answer ourselves at once.
        let state = if self.ours(ip) { DONE } else { WAITING };
        self.pings[i] = Ping { state, sent: false, ip, seq: self.ping_seq, started: now_ms, sent_at: now_ms, rtt: 0 };
        Ok(i as u8)
    }

    /// The round trip of the ping in `slot`, in ms; frees the slot when Ready.
    pub fn ping_poll(&mut self, slot: u8, now_ms: u64) -> Poll<Result<u64, Error>> {
        let Some(p) = self.pings.get_mut(slot as usize) else { return Poll::Ready(Err(Error::BadArgument)) };
        let r = match p.state {
            DONE => Ok(p.rtt),
            WAITING if now_ms >= p.started.saturating_add(PING_MS) => Err(Error::TimedOut),
            WAITING => return Poll::Pending,
            _ => return Poll::Ready(Err(Error::BadArgument)),
        };
        p.state = FREE;
        Poll::Ready(r)
    }

    pub(super) fn ping_out(&mut self, now: u64, out: &mut [u8]) -> Option<usize> {
        for i in 0..SLOTS {
            let p = self.pings[i];
            if p.state != WAITING || p.sent || now >= p.started.saturating_add(PING_MS) {
                continue;
            }
            let Some(from) = self.from(p.ip, now) else { continue };
            let mac = match self.hop(p.ip, now, out) {
                Hop::Mac(m) => m,
                Hop::Sent(n) => return Some(n),
                Hop::Wait => continue,
            };
            let at = wire::L4_AT;
            wire::put(out, at, &[if p.ip.is_v4() { 8 } else { 128 }, 0, 0, 0]);
            wire::put16(out, at + 4, self.ping_id);
            wire::put16(out, at + 6, p.seq);
            wire::put(out, at + 8, PING_DATA);
            self.pings[i].sent = true;
            self.pings[i].sent_at = now;
            return Some(wire::put_icmp(out, &self.route(mac, from, p.ip), 8 + PING_DATA.len()));
        }
        None
    }
}
