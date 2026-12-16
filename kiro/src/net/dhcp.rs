//! The DHCP client (RFC 2131): DISCOVER, OFFER, REQUEST, ACK, with the
//! broadcast flag so that answers come to the broadcast address. It keeps
//! the subnet mask, the router and the first name server; leases are not
//! renewed (they outlive a session).

use super::wire::{self, Route};
use super::{Config, Ip, Stack};

const RETRY_MS: u64 = 2000;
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
    next_at: u64,
    sends: u8,
    offer: Ip,
    server: Ip,
}

/// The options kiro reads; zero addresses when missing.
#[derive(Default)]
pub struct Opts {
    pub kind: u8,
    pub mask: Ip,
    pub router: Ip,
    pub dns: Ip,
    pub server: Ip,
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
            _ => {}
        }
        i += 2 + len;
    }
}

impl Client {
    pub fn start(&mut self, xid: u32) {
        *self = Client { phase: Phase::Selecting, xid, next_at: 0, sends: 0, offer: [0; 4], server: [0; 4] };
    }
}

impl Stack {
    pub(super) fn dhcp_out(&mut self, now: u64, out: &mut [u8]) -> Option<usize> {
        let d = &mut self.dhcp;
        if d.phase == Phase::Bound || now < d.next_at {
            return None;
        }
        if d.phase == Phase::Requesting && d.sends >= REQUESTS {
            d.phase = Phase::Selecting;
            d.sends = 0;
        }
        d.next_at = now.saturating_add(RETRY_MS);
        d.sends = d.sends.saturating_add(1);
        let m = out.get_mut(wire::UDP_DATA..wire::UDP_DATA + MIN_LEN)?;
        m.fill(0);
        m[..4].copy_from_slice(&[1, 1, 6, 0]);
        wire::put32(m, 4, d.xid);
        wire::put16(m, 10, 0x8000);
        wire::put(m, 28, &self.mac);
        wire::put(m, OPTIONS_AT - 4, &COOKIE);
        let mut o = OPTIONS_AT;
        let kind = if d.phase == Phase::Selecting { DISCOVER } else { REQUEST };
        for opt in [&[53, 1, kind][..], &[55, 3, 1, 3, 6]] {
            wire::put(m, o, opt);
            o += opt.len();
        }
        if kind == REQUEST {
            for (code, ip) in [(50, d.offer), (54, d.server)] {
                wire::put(m, o, &[code, 4, ip[0], ip[1], ip[2], ip[3]]);
                o += 6;
            }
        }
        m[o] = 255;
        let r = Route { src_mac: self.mac, dst_mac: wire::BROADCAST, src: [0; 4], dst: [255; 4] };
        Some(wire::put_udp(out, &r, 68, 67, MIN_LEN))
    }

    pub(super) fn dhcp_in(&mut self, m: &[u8]) {
        let d = &mut self.dhcp;
        if d.phase == Phase::Bound
            || m.first() != Some(&2)
            || wire::be32(m, 4) != Some(d.xid)
            || m.get(28..34) != Some(&self.mac[..])
            || m.get(OPTIONS_AT - 4..OPTIONS_AT) != Some(&COOKIE[..])
        {
            return;
        }
        let Some(o) = m.get(OPTIONS_AT..).and_then(options) else { return };
        let yiaddr = wire::ip_at(m, 16).unwrap_or([0; 4]);
        match (d.phase, o.kind) {
            (Phase::Selecting, OFFER) if host(yiaddr) => {
                d.phase = Phase::Requesting;
                d.offer = yiaddr;
                d.server = if o.server != [0; 4] { o.server } else { wire::ip_at(m, 20).unwrap_or([0; 4]) };
                d.next_at = 0;
                d.sends = 0;
            }
            (Phase::Requesting, ACK) if yiaddr == d.offer => {
                d.phase = Phase::Bound;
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
            _ => {}
        }
    }
}

/// True if `ip` can be one machine's address: not zero, loopback,
/// multicast or broadcast.
fn host(ip: Ip) -> bool {
    ip[0] != 0 && ip[0] != 127 && ip[0] < 224
}
