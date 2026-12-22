//! IPv4 in and out. What comes in is checked and sorted by protocol; what
//! goes out finds its next hop (the host itself on our subnet, else the
//! gateway) through ARP. ICMP: replies to pings sent to us, and our pings.

use super::wire::{self, Route};
use super::{Error, Ip, Mac, Poll, Stack, MTU};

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
    ip: Ip,
    seq: u16,
    started: u64,
    sent_at: u64,
    rtt: u64,
}

/// Where a packet for an address goes next.
pub enum Hop {
    Mac(Mac),
    /// An ARP request for it is in the frame buffer: send that instead.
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

    /// Takes in one frame from the card.
    pub fn receive(&mut self, frame: &[u8], now_ms: u64) {
        let Some(e) = wire::eth(frame) else { return };
        if e.dst != self.mac && e.dst != wire::BROADCAST {
            return;
        }
        match e.kind {
            wire::ETH_ARP => self.arp_in(e.data, now_ms),
            wire::ETH_IP => self.ip_in(e.src, e.data, now_ms),
            _ => {}
        }
    }

    fn ip_in(&mut self, src_mac: Mac, p: &[u8], now: u64) {
        let Some(ip) = wire::ipv4(p) else { return };
        let to_us = self.bound && ip.dst == self.cfg.ip;
        let ours = if self.bound {
            to_us || ip.dst == [255; 4] || ip.dst == self.subnet_broadcast()
        } else {
            ip.proto == wire::UDP
        };
        if !ours {
            return;
        }
        match ip.proto {
            wire::ICMP => self.icmp_in(src_mac, &ip, to_us, now),
            wire::UDP => {
                if let Some(u) = wire::udp(&ip) {
                    if u.sport == 67 && u.dport == 68 {
                        self.dhcp_in(u.data, now);
                    } else if to_us && self.udp_in(ip.src, u.sport, u.dport, u.data) {
                        // A program's port.
                    } else if u.sport == 53 && to_us {
                        self.dns_in(ip.src, u.dport, u.data);
                    }
                }
            }
            wire::TCP if to_us => {
                if let Some(t) = wire::tcp(&ip) {
                    self.tcp_in(ip.src, &t, now);
                }
            }
            _ => {}
        }
    }

    fn icmp_in(&mut self, src_mac: Mac, ip: &wire::Ipv4, to_us: bool, now: u64) {
        let m = ip.data;
        if m.len() < 8 || wire::fold(wire::sum(0, m)) != 0 {
            return;
        }
        let (kind, id, seq) = (m[0], wire::be16(m, 4).unwrap_or(0), wire::be16(m, 6).unwrap_or(0));
        if kind == 8 && to_us && self.reply_len == 0 && m.len() <= MTU - 20 && src_mac[0] & 1 == 0 {
            let r = Route { src_mac: self.mac, dst_mac: src_mac, src: self.cfg.ip, dst: ip.src };
            wire::put(&mut self.reply, wire::L4_AT, m);
            self.reply[wire::L4_AT] = 0;
            self.reply_len = wire::put_icmp(&mut self.reply, &r, m.len());
        } else if kind == 0 && id == self.ping_id {
            let hit = self.pings.iter_mut().find(|p| p.state == WAITING && p.sent && p.seq == seq && p.ip == ip.src);
            if let Some(p) = hit {
                p.state = DONE;
                p.rtt = now.saturating_sub(p.sent_at);
            }
        }
    }

    /// The next hop for `dst`; may put an ARP request in `out`.
    pub(super) fn hop(&mut self, dst: Ip, now: u64, out: &mut [u8]) -> Hop {
        if dst == [255; 4] {
            return Hop::Mac(wire::BROADCAST);
        }
        if !self.bound {
            return Hop::Wait;
        }
        let c = self.cfg;
        let local = (0..4).all(|i| dst[i] & c.mask[i] == c.ip[i] & c.mask[i]);
        let next = if local { dst } else { c.gateway };
        if next == [0; 4] {
            return Hop::Wait;
        }
        match self.arp.find(next, now) {
            super::arp::Find::Known(m) => Hop::Mac(m),
            super::arp::Find::Ask => Hop::Sent(self.arp_request(next, out)),
            super::arp::Find::Wait => Hop::Wait,
        }
    }

    /// The route from us to `dst` through `mac`.
    pub(super) fn route(&self, mac: Mac, dst: Ip) -> Route {
        Route { src_mac: self.mac, dst_mac: mac, src: self.cfg.ip, dst }
    }

    /// Starts a ping (an ICMP echo request) to `ip`; returns its slot.
    pub fn ping(&mut self, ip: Ip, now_ms: u64) -> Result<u8, Error> {
        if !self.bound {
            return Err(Error::NoNetwork);
        }
        if !self.unicast(ip) {
            return Err(Error::BadArgument);
        }
        let i = self.pings.iter().position(|p| p.state == FREE).ok_or(Error::Busy)?;
        self.ping_seq = self.ping_seq.wrapping_add(1);
        // We answer ourselves at once.
        let state = if ip == self.cfg.ip { DONE } else { WAITING };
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
            let mac = match self.hop(p.ip, now, out) {
                Hop::Mac(m) => m,
                Hop::Sent(n) => return Some(n),
                Hop::Wait => continue,
            };
            let at = wire::L4_AT;
            wire::put(out, at, &[8, 0, 0, 0]);
            wire::put16(out, at + 4, self.ping_id);
            wire::put16(out, at + 6, p.seq);
            wire::put(out, at + 8, PING_DATA);
            self.pings[i].sent = true;
            self.pings[i].sent_at = now;
            return Some(wire::put_icmp(out, &self.route(mac, p.ip), 8 + PING_DATA.len()));
        }
        None
    }
}
