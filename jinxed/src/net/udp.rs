//! UDP for programs: the ports they hold, datagrams that came for those
//! ports (the kernel takes them with `udp_take` after each frame), and
//! datagrams waiting for their next hop to go out. One datagram fits one
//! frame: jinxed neither fragments nor reassembles.
//!
//! Only those a port sent to in the last minutes may send to it, unless
//! others are let in (`wall`): the stack remembers whom (`Talk`).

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
/// Peers remembered, of all the ports.
pub const TALKS: usize = 256;
/// How long the answers of one may take (RFC 4787, REQ-5, asks for as much
/// of routers that translate addresses).
const TALK_MS: u64 = 5 * 60_000;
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
    /// What came was asked for.
    asked: bool,
    data: [u8; MAX],
}

/// A port sent to a machine: that one may answer until then.
#[derive(Clone, Copy)]
pub struct Talk {
    /// The port's place in `udp_ports`, plus 1; 0: free.
    from: u8,
    ip: Addr,
    rport: u16,
    until: u64,
    /// Among all that was sent.
    seq: u64,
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
    /// Our port sent to that one a short while ago.
    pub asked: bool,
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
        (self.udp_ports[slot], self.udp_let_in[slot]) = (port, false);
        Ok(port)
    }

    /// Whether others may send to our port `port` unasked.
    pub fn udp_let_in(&mut self, port: u16, yes: bool) {
        if let Some(i) = self.udp_slot(port) {
            self.udp_let_in[i] = yes;
        }
    }

    fn udp_slot(&self, port: u16) -> Option<usize> {
        self.udp_ports.iter().position(|&p| p == port && port != 0)
    }

    /// Port `slot` sends to `to`, which may answer from now on.
    fn talk(&mut self, slot: usize, to: (Addr, u16), now: u64) {
        let from = slot as u8 + 1;
        let known = self.talks.iter().position(|t| t.from == from && (t.ip, t.rport) == to);
        let free = || self.talks.iter().position(|t| t.from == 0 || t.until <= now);
        let i = known.or_else(free).unwrap_or_else(|| {
            // The oldest of the port that has the most: one that sends to
            // the whole world does not cut the others off.
            let mut has = [0u16; PORTS + 1];
            self.talks.iter().for_each(|t| has[t.from as usize] += 1);
            let most = |t: &Talk| u16::MAX - has[t.from as usize];
            (0..TALKS).min_by_key(|&i| (most(&self.talks[i]), self.talks[i].seq)).unwrap_or(0)
        });
        self.talks[i] = Talk { from, ip: to.0, rport: to.1, until: now.saturating_add(TALK_MS), seq: self.udp_seq };
    }

    /// Did port `slot` send to `peer` lately?
    pub(super) fn talks_to(&self, slot: usize, peer: (Addr, u16), now: u64) -> bool {
        self.talks.iter().any(|t| t.from as usize == slot + 1 && (t.ip, t.rport) == peer && now < t.until)
    }

    /// Gives port `port` back; what came for it and was not taken is dropped.
    pub fn udp_close(&mut self, port: u16) {
        if port == 0 {
            return;
        }
        if let Some(i) = self.udp_slot(port) {
            self.udp_ports[i] = 0;
            for t in self.talks.iter_mut().filter(|t| t.from as usize == i + 1) {
                t.from = 0;
            }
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
        if data.len() > self.udp_max(ip, now_ms) || rport == 0 || !self.unicast(ip) || self.ours(ip) || !self.ours(own) {
            return Err(Error::BadArgument);
        }
        let slot = self.udp_slot(lport).ok_or(Error::BadArgument)?;
        let seq = self.udp_seq;
        // The oldest place: the others still say what went (`udp_went`).
        let d = self.outbox.iter_mut().filter(|d| !d.live).min_by_key(|d| d.seq).ok_or(Error::Busy)?;
        (d.live, d.ip, d.own, d.rport, d.lport, d.at, d.seq, d.len) = (true, ip, own, rport, lport, now_ms, seq, data.len() as u16);
        d.data[..data.len()].copy_from_slice(data);
        self.udp_seq += 1;
        self.talk(slot, (ip, rport), now_ms);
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
        Some(Received { lport: d.lport, dst: d.own, src: d.ip, sport: d.rport, len, asked: d.asked })
    }

    /// A datagram `from` a machine `to` us: true if a program holds its
    /// port. It is kept if that one asked for it, or lets others in.
    pub(super) fn udp_in(&mut self, from: (Addr, u16), to: (Addr, u16), data: &[u8], now: u64) -> bool {
        let Some(slot) = self.udp_slot(to.1) else { return false };
        let asked = self.talks_to(slot, from, now);
        if !asked && !self.open && !self.udp_let_in[slot] {
            return true;
        }
        let seq = self.udp_seq;
        // A full inbox drops it, as a full socket would.
        if let Some(d) = self.inbox.iter_mut().find(|d| !d.live) {
            let n = data.len().min(MAX);
            (d.live, d.ip, d.own, d.rport, d.lport, d.seq, d.len, d.asked) = (true, from.0, to.0, from.1, to.1, seq, n as u16, asked);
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
