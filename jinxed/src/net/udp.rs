//! UDP for programs: the ports they hold, datagrams that came for those
//! ports (the kernel takes them with `udp_take` after each frame), and
//! datagrams waiting for their next hop to go out. One datagram fits one
//! frame: jinxed neither fragments nor reassembles.

use super::ip::Hop;
use super::wire;
use super::{Addr, Error, Stack, MTU};

/// Ports programs may hold at once.
pub const PORTS: usize = 32;
/// The largest datagram: what fits in one frame (20 bytes less over IPv6).
pub const MAX: usize = MTU - 28;
/// Datagrams that came and were not taken yet.
pub const INBOX: usize = 16;
/// Datagrams waiting to go.
pub const OUTBOX: usize = 8;
/// How long a datagram may wait for ARP before it is dropped.
const OUT_MS: u64 = 3000;
/// The DHCP client's port, never given to a program.
const DHCP_CLIENT: u16 = 68;

#[derive(Clone, Copy)]
pub struct Datagram {
    live: bool,
    /// The other end: where it came from, or where it goes.
    ip: Addr,
    /// This end's address.
    own: Addr,
    rport: u16,
    lport: u16,
    /// When it was queued (outgoing) and its place in line.
    at: u64,
    seq: u64,
    len: u16,
    data: [u8; MAX],
}

/// A datagram taken from the inbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Received {
    /// Our port it came to.
    pub lport: u16,
    pub dst: Addr,
    pub src: Addr,
    pub sport: u16,
    pub len: usize,
}

impl Stack {
    /// Takes UDP port `port` for a program (0: a free one picked at
    /// random). Busy if it is taken or no port is left.
    pub fn udp_open(&mut self, port: u16) -> Result<u16, Error> {
        let slot = self.udp_ports.iter().position(|p| *p == 0).ok_or(Error::Busy)?;
        let port = match port {
            0 => self.ephemeral(),
            DHCP_CLIENT => return Err(Error::Busy),
            p if self.udp_ports.contains(&p) || self.lookups.iter().any(|l| l.uses(p)) => return Err(Error::Busy),
            p => p,
        };
        self.udp_ports[slot] = port;
        Ok(port)
    }

    /// Gives port `port` back; what came for it and was not taken is dropped.
    pub fn udp_close(&mut self, port: u16) {
        if port == 0 {
            return;
        }
        for p in self.udp_ports.iter_mut().filter(|p| **p == port) {
            *p = 0;
        }
        for d in self.inbox.iter_mut().chain(self.outbox.iter_mut()).filter(|d| d.lport == port) {
            d.live = false;
        }
    }

    pub(super) fn udp_uses(&self, port: u16) -> bool {
        self.udp_ports.contains(&port)
    }

    /// Did a datagram go from `own` to `peer`, among the last ones?
    pub(super) fn udp_went(&self, own: (Addr, u16), peer: (Addr, u16)) -> bool {
        own.1 != 0 && self.udp_uses(own.1) && self.outbox.iter().any(|d| !d.live && (d.own, d.lport) == own && (d.ip, d.rport) == peer)
    }

    /// Queues `data` from our port `lport` to `ip`:`rport`.
    pub fn udp_send(&mut self, lport: u16, ip: impl Into<Addr>, rport: u16, data: &[u8], now_ms: u64) -> Result<(), Error> {
        self.udp_send_from((Addr::ANY, lport), (ip.into(), rport), data, now_ms)
    }

    /// The same from one of our addresses (`Addr::ANY`: the best one).
    pub fn udp_send_from(&mut self, own: (Addr, u16), to: (Addr, u16), data: &[u8], now_ms: u64) -> Result<(), Error> {
        let ((own, lport), (ip, rport)) = (own, to);
        let best = self.from(ip, now_ms).ok_or(Error::NoNetwork)?;
        let own = if own.unspecified() { best } else { own };
        if data.len() > self.udp_max(ip, now_ms) || rport == 0 || lport == 0 || !self.udp_uses(lport) || !self.unicast(ip) || self.ours(ip) || !self.ours(own) {
            return Err(Error::BadArgument);
        }
        let seq = self.udp_seq;
        // The oldest place: the others still say what went (`udp_went`).
        let d = self.outbox.iter_mut().filter(|d| !d.live).min_by_key(|d| d.seq).ok_or(Error::Busy)?;
        (d.live, d.ip, d.own, d.rport, d.lport, d.at, d.seq, d.len) = (true, ip, own, rport, lport, now_ms, seq, data.len() as u16);
        d.data[..data.len()].copy_from_slice(data);
        self.udp_seq += 1;
        Ok(())
    }

    /// The largest datagram that can go to `ip`: jinxed cuts none in pieces.
    pub fn udp_max(&self, ip: Addr, now_ms: u64) -> usize {
        let head = if ip.is_v4() { wire::HEAD4 } else { wire::HEAD6 };
        self.mtu_to(ip, now_ms) as usize - head - 8
    }

    /// Is there room to queue a datagram?
    pub fn udp_room(&self) -> bool {
        self.outbox.iter().any(|d| !d.live)
    }

    /// The oldest datagram that came for a program's port, into `out`
    /// (cut to its size; `len` is the whole datagram's).
    pub fn udp_take(&mut self, out: &mut [u8]) -> Option<Received> {
        let d = self.inbox.iter_mut().filter(|d| d.live).min_by_key(|d| d.seq)?;
        d.live = false;
        let len = d.len as usize;
        let n = len.min(out.len());
        out[..n].copy_from_slice(&d.data[..n]);
        Some(Received { lport: d.lport, dst: d.own, src: d.ip, sport: d.rport, len })
    }

    /// A datagram to us: kept if a program holds its port (true then).
    pub(super) fn udp_in(&mut self, src: Addr, sport: u16, dst: Addr, dport: u16, data: &[u8]) -> bool {
        if dport == 0 || !self.udp_uses(dport) {
            return false;
        }
        let seq = self.udp_seq;
        // A full inbox drops it, as a full socket would.
        if let Some(d) = self.inbox.iter_mut().find(|d| !d.live) {
            let n = data.len().min(MAX);
            (d.live, d.ip, d.own, d.rport, d.lport, d.seq, d.len) = (true, src, dst, sport, dport, seq, n as u16);
            d.data[..n].copy_from_slice(&data[..n]);
            self.udp_seq += 1;
        }
        true
    }

    /// Drops datagrams whose next hop did not answer in time.
    pub(super) fn udp_sweep(&mut self, now: u64) {
        for d in self.outbox.iter_mut().filter(|d| d.live && now >= d.at.saturating_add(OUT_MS)) {
            d.live = false;
        }
    }

    /// The oldest datagram whose next hop is known, in `out` (or the
    /// question it needs). Datagrams to one place keep their order.
    pub(super) fn udp_out(&mut self, now: u64, out: &mut [u8]) -> Option<usize> {
        let mut order = [0usize; OUTBOX];
        let mut n = 0;
        for (i, d) in self.outbox.iter().enumerate() {
            if d.live && now < d.at.saturating_add(OUT_MS) {
                order[n] = i;
                n += 1;
            }
        }
        order[..n].sort_unstable_by_key(|&i| self.outbox[i].seq);
        for &i in &order[..n] {
            let (ip, own, lport, rport, len) = {
                let d = &self.outbox[i];
                (d.ip, d.own, d.lport, d.rport, d.len as usize)
            };
            let mac = match self.hop(ip, now, out) {
                Hop::Mac(m) => m,
                Hop::Sent(n) => return Some(n),
                Hop::Wait => continue,
            };
            self.outbox[i].live = false;
            wire::put(out, wire::UDP_DATA, &self.outbox[i].data[..len]);
            return Some(wire::put_udp(out, &self.route(mac, own, ip), lport, rport, len));
        }
        None
    }
}
