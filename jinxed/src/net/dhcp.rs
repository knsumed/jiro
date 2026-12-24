//! The DHCP client (RFC 2131): DISCOVER, OFFER, REQUEST, ACK, with the
//! broadcast flag so that answers come to the broadcast address. It keeps
//! the subnet mask, the router and the first name server. From half of the
//! lease on it asks to keep the address (a broadcast REQUEST, so any server
//! of the network may answer); a NAK, or the end of the lease, starts again
//! from nothing.
//! shortcut: the cable of a USB adapter is not watched, so on another
//! network its address changes when the lease ends; needs its interrupt
//! endpoint.

use super::wire::{self, Route};
use super::{Config, Ip, Stack};

const RETRY_MS: u64 = 2000;
/// After this long with no address there may be no server.
const LATE_MS: u64 = 5000;
/// Between two REQUESTs to renew a lease, at most.
const RENEW_MS: u64 = 60_000;
/// The shortest lease jinxed believes, in seconds.
const MIN_LEASE: u32 = 60;
/// REQUESTs sent before going back to DISCOVER.
const REQUESTS: u8 = 3;
/// The fixed part of a message, then the magic cookie.
const OPTIONS_AT: usize = 240;
const COOKIE: [u8; 4] = [99, 130, 83, 99];
/// BOOTP's smallest message.
const MIN_LEN: usize = 300;

const DISCOVER: u8 = 1;
const OFFER: u8 = 2;
const REQUEST: u8 = 3;
const ACK: u8 = 5;
const NAK: u8 = 6;

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Selecting = 0,
    Requesting,
    Bound,
}

pub struct Client {
    phase: Phase,
    xid: u32,
    /// When the first DISCOVER went; 0: not yet.
    since: u64,
    next_at: u64,
    sends: u8,
    offer: Ip,
    server: Ip,
    /// When to start renewing the lease and when it ends, once bound.
    renew_at: u64,
    ends_at: u64,
}

/// The options jinxed reads; zero addresses when missing.
#[derive(Default)]
pub struct Opts {
    pub kind: u8,
    pub mask: Ip,
    pub router: Ip,
    pub dns: Ip,
    pub server: Ip,
    /// Seconds; None if missing or for ever.
    pub lease: Option<u32>,
}

/// Reads the options after the cookie; None if one runs past the end.
pub fn options(b: &[u8]) -> Option<Opts> {
    let mut o = Opts::default();
    let mut i = 0;
    loop {
        let code = match b.get(i) {
            None | Some(255) => return Some(o),
            Some(0) => {
                i += 1;
                continue;
            }
            Some(&c) => c,
        };
        let len = *b.get(i + 1)? as usize;
        let v = b.get(i + 2..i + 2 + len)?;
        let ip = wire::ip_at(v, 0).unwrap_or([0; 4]);
        match code {
            53 => o.kind = *v.first().unwrap_or(&0),
            1 => o.mask = ip,
            3 => o.router = ip,
            6 => o.dns = ip,
            54 => o.server = ip,
            51 => o.lease = wire::be32(v, 0).filter(|&s| s != u32::MAX),
            _ => {}
        }
        i += 2 + len;
    }
}

impl Client {
    pub fn start(&mut self, xid: u32) {
        *self = Client {
            phase: Phase::Selecting,
            xid,
            since: 0,
            next_at: 0,
            sends: 0,
            offer: [0; 4],
            server: [0; 4],
            renew_at: 0,
            ends_at: 0,
        };
    }

    pub fn late(&self, now: u64) -> bool {
        self.since != 0 && now >= self.since.saturating_add(LATE_MS)
    }
}

impl Stack {
    pub(super) fn dhcp_out(&mut self, now: u64, out: &mut [u8]) -> Option<usize> {
        if self.dhcp.phase == Phase::Bound && now >= self.dhcp.ends_at {
            self.dhcp_again();
        }
        if now < self.dhcp.next_at || self.dhcp.phase == Phase::Bound && now < self.dhcp.renew_at {
            return None;
        }
        let renew = self.dhcp.phase == Phase::Bound;
        if renew {
            self.dhcp.xid = self.random() as u32;
        }
        let ours = if renew { self.cfg.ip } else { [0; 4] };
        let d = &mut self.dhcp;
        if d.phase == Phase::Requesting && d.sends >= REQUESTS {
            d.phase = Phase::Selecting;
            d.sends = 0;
        }
        let wait = if renew { RENEW_MS.min((d.ends_at - now) / 2).max(RETRY_MS) } else { RETRY_MS };
        d.next_at = now.saturating_add(wait);
        d.sends = d.sends.saturating_add(1);
        if d.since == 0 {
            d.since = now.max(1);
        }
        let m = out.get_mut(wire::UDP_DATA..wire::UDP_DATA + MIN_LEN)?;
        m.fill(0);
        m[..4].copy_from_slice(&[1, 1, 6, 0]);
        wire::put32(m, 4, d.xid);
        wire::put16(m, 10, 0x8000);
        wire::put(m, 12, &ours);
        wire::put(m, 28, &self.mac);
        wire::put(m, OPTIONS_AT - 4, &COOKIE);
        let mut o = OPTIONS_AT;
        let kind = if d.phase == Phase::Selecting { DISCOVER } else { REQUEST };
        for opt in [&[53, 1, kind][..], &[55, 3, 1, 3, 6]] {
            wire::put(m, o, opt);
            o += opt.len();
        }
        if d.phase == Phase::Requesting {
            for (code, ip) in [(50, d.offer), (54, d.server)] {
                wire::put(m, o, &[code, 4, ip[0], ip[1], ip[2], ip[3]]);
                o += 6;
            }
        }
        m[o] = 255;
        let r = Route { src_mac: self.mac, dst_mac: wire::BROADCAST, src: ours.into(), dst: [255; 4].into() };
        Some(wire::put_udp(out, &r, 68, 67, MIN_LEN))
    }

    /// The cable was put in: asks for an address, or whether the one there
    /// is still good.
    pub(super) fn dhcp_cable(&mut self, now: u64) {
        if self.bound {
            (self.dhcp.renew_at, self.dhcp.next_at) = (now, now);
        } else {
            self.dhcp_again();
        }
    }

    /// Without an address again: a new DISCOVER at once. Connections made
    /// before wait for the next address, and time out if it is another one.
    pub(super) fn dhcp_again(&mut self) {
        let xid = self.random() as u32;
        self.dhcp.start(xid);
        self.bound = false;
        // The next network's router may have the address of this one's.
        self.arp.forget();
    }

    pub(super) fn dhcp_in(&mut self, m: &[u8], now: u64) {
        let d = &mut self.dhcp;
        if d.phase == Phase::Bound && now < d.renew_at
            || m.first() != Some(&2)
            || wire::be32(m, 4) != Some(d.xid)
            || m.get(28..34) != Some(&self.mac[..])
            || m.get(OPTIONS_AT - 4..OPTIONS_AT) != Some(&COOKIE[..])
        {
            return;
        }
        let Some(o) = m.get(OPTIONS_AT..).and_then(options) else { return };
        let yiaddr = wire::ip_at(m, 16).unwrap_or([0; 4]);
        let asked = if d.phase == Phase::Bound { self.cfg.ip } else { d.offer };
        match (d.phase, o.kind) {
            (Phase::Selecting, OFFER) if host(yiaddr) => {
                d.phase = Phase::Requesting;
                d.offer = yiaddr;
                d.server = if o.server != [0; 4] { o.server } else { wire::ip_at(m, 20).unwrap_or([0; 4]) };
                d.next_at = 0;
                d.sends = 0;
            }
            (Phase::Requesting | Phase::Bound, ACK) if yiaddr == asked => {
                d.phase = Phase::Bound;
                d.next_at = 0;
                let lease = o.lease.map(|s| s.max(MIN_LEASE) as u64 * 1000);
                d.renew_at = lease.map_or(u64::MAX, |ms| now.saturating_add(ms / 2));
                d.ends_at = lease.map_or(u64::MAX, |ms| now.saturating_add(ms));
                let m = u32::from_be_bytes(o.mask);
                let sane = m.leading_ones() + m.trailing_zeros() == 32 && (8..=30).contains(&m.leading_ones());
                let mask = if sane { o.mask } else { [255, 255, 255, 0] };
                // A server could name the broadcast address or ourselves.
                let other = |ip: Ip| if host(ip) && ip != yiaddr { ip } else { [0; 4] };
                self.cfg = Config { ip: yiaddr, mask, gateway: other(o.router), dns: other(o.dns) };
                self.bound = true;
            }
            (Phase::Requesting, NAK) => {
                d.phase = Phase::Selecting;
                d.next_at = 0;
                d.sends = 0;
            }
            (Phase::Bound, NAK) => self.dhcp_again(),
            _ => {}
        }
    }
}

/// True if `ip` can be one machine's address: not zero, loopback,
/// multicast or broadcast.
fn host(ip: Ip) -> bool {
    ip[0] != 0 && ip[0] != 127 && ip[0] < 224
}
