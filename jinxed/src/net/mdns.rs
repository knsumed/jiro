//! Printers of the network, by multicast DNS (RFC 6762) and DNS service
//! discovery (RFC 6763): one question, for `_ipp._tcp.local`, sent three
//! times from a port of its own, so that who has the service answers to that
//! port alone (RFC 6762, 5.1 and 6.7) and arcane joins no group. Only for
//! these few seconds, and only from port 5353 of a machine on our own
//! network, does anything come in. A printer is where its answer came from,
//! whatever address it names.
//! shortcut: IPv4 only, and answers that have all in one datagram (as the
//! RFC asks); a second question when a printer that has not turns up.

use super::dns::{encode, read_name, NAME};
use super::wire;
use super::{Addr, Mac, Stack};
use crate::printers::{Printer, URI_MAX};
use core::fmt::Write;

/// The printers kept, of those that answer.
pub const FOUND: usize = 8;
const PORT: u16 = 5353;
const GROUP: [u8; 4] = [224, 0, 0, 251];
const GROUP_MAC: Mac = [1, 0, 0x5e, 0, 0, 0xfb];
const SENDS: u8 = 3;
const AGAIN_MS: u64 = 1000;
/// How long after the last question answers may come.
const LISTEN_MS: u64 = 2500;
/// Records looked at in one message, and services.
const RECORDS: usize = 64;
const SERVICES: usize = 4;

/// Followed for one name.
const POINTERS: usize = 16;

const PTR: u16 = 12;
const TXT: u16 = 16;
const SRV: u16 = 33;

pub struct Mdns {
    /// 0: nothing is asked.
    port: u16,
    pub id: u16,
    sends: u8,
    next_at: u64,
    until: u64,
    pub found: [Printer; FOUND],
    pub n: usize,
}

impl Mdns {
    pub const NEW: Mdns = Mdns { port: 0, id: 0, sends: 0, next_at: 0, until: 0, found: [Printer::EMPTY; FOUND], n: 0 };
}

/// One record: whose it is, its kind and its data's place.
struct Record {
    name: [u8; NAME],
    len: usize,
    kind: u16,
    at: usize,
    end: usize,
}

/// The records of the message `m`, until one is cut short.
fn records(m: &[u8]) -> impl Iterator<Item = Record> + '_ {
    let count = |at| wire::be16(m, at).unwrap_or(0) as usize;
    let mut skip = [0; NAME];
    let start = (0..count(4).min(SERVICES)).try_fold(12, |at, _| Some(read_name(m, at, &mut skip)?.1 + 4));
    let mut left = (count(6) + count(8) + count(10)).min(RECORDS);
    let mut at = start;
    core::iter::from_fn(move || {
        left = left.checked_sub(1)?;
        let mut name = [0; NAME];
        let (len, p) = read_name(m, at.take()?, &mut name)?;
        let end = p + 10 + wire::be16(m, p + 8)? as usize;
        m.get(p + 10..end)?;
        at = Some(end);
        Some(Record { name, len, kind: wire::be16(m, p)?, at: p + 10, end })
    })
}

/// The printers that the answer `m` from `ip` tells of.
pub fn printers(m: &[u8], ip: [u8; 4], mut add: impl FnMut(Printer)) {
    let mut service = [0; NAME];
    let Some(n) = encode("_ipp._tcp.local", &mut service) else { return };
    let service = &service[..n];
    for r in records(m).filter(|r| r.kind == PTR && r.name[..r.len] == *service).take(SERVICES) {
        let mut name = [0; NAME];
        let Some((len, _)) = read_name(m, r.at, &mut name) else { continue };
        let own = |kind| records(m).find(|r| r.kind == kind && r.name[..r.len] == name[..len]);
        let Some(port) = own(SRV).and_then(|s| wire::be16(m.get(..s.end)?, s.at + 4)).filter(|p| *p != 0) else { continue };
        // What is not `rp=` in it, arcane asks the printer itself.
        let path = own(TXT).and_then(|t| {
            let mut left = m.get(t.at..t.end)?;
            while let Some((&n, rest)) = left.split_first() {
                let s = rest.get(..n as usize)?;
                if s.len() > 3 && s[..3].eq_ignore_ascii_case(b"rp=") {
                    return core::str::from_utf8(&s[3..]).ok();
                }
                left = &rest[n as usize..];
            }
            None
        });
        let mut uri = crate::settings::draw::Buf::<URI_MAX>::new();
        let _ = write!(uri, "ipp://{}.{}.{}.{}:{port}/{}", ip[0], ip[1], ip[2], ip[3], path.unwrap_or("ipp/print").trim_start_matches('/'));
        // The first label is the printer's name, as people see it. It was
        // made lower case: the bytes themselves are read.
        let label = label(m, r.at).unwrap_or("");
        if let Some(p) = Printer::new(uri.as_str(), label) {
            add(p);
        }
    }
}

/// The first label of the name at `at`, as it is written.
fn label(m: &[u8], mut at: usize) -> Option<&str> {
    for _ in 0..POINTERS {
        let n = *m.get(at)? as usize;
        if n & 0xc0 != 0xc0 {
            return core::str::from_utf8(m.get(at + 1..at + 1 + n)?).ok();
        }
        at = (n & 0x3f) << 8 | *m.get(at + 1)? as usize;
    }
    None
}

impl Stack {
    /// Looks for printers for a few seconds, anew.
    pub fn find_printers(&mut self, now: u64) {
        let (port, id) = (self.ephemeral(), self.random() as u16);
        let m = &mut self.mdns;
        (m.port, m.id, m.sends, m.n, m.next_at) = (port, id, 0, 0, now);
        m.until = now + AGAIN_MS * (SENDS as u64 - 1) + LISTEN_MS;
    }

    /// The printers that answered, and whether more may.
    pub fn printers(&self, now: u64) -> (&[Printer], bool) {
        (&self.mdns.found[..self.mdns.n], self.mdns.port != 0 && now < self.mdns.until)
    }

    pub(super) fn mdns_out(&mut self, now: u64, out: &mut [u8]) -> Option<usize> {
        if self.mdns.port == 0 || now >= self.mdns.until {
            self.mdns.port = 0;
            return None;
        }
        if self.mdns.sends >= SENDS || now < self.mdns.next_at || !self.bound {
            return None;
        }
        self.mdns.sends += 1;
        self.mdns.next_at = now + AGAIN_MS;
        let mut name = [0; NAME];
        let n = encode("_ipp._tcp.local", &mut name)?;
        let at = wire::UDP_DATA;
        wire::put(out, at, &[0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
        wire::put16(out, at, self.mdns.id);
        wire::put(out, at + 12, &name[..n]);
        wire::put(out, at + 12 + n, &[0, PTR as u8, 0, 1]);
        let r = self.route(GROUP_MAC, Addr::v4(self.cfg.ip), Addr::v4(GROUP));
        Some(wire::put_udp(out, &r, self.mdns.port, PORT, 12 + n + 4))
    }

    /// Whether the question's port is `port`.
    pub(super) fn mdns_uses(&self, port: u16) -> bool {
        self.mdns.port == port && port != 0
    }

    /// A datagram to the question's port: an answer, or nothing.
    pub(super) fn mdns_in(&mut self, src: (Addr, u16), m: &[u8], now: u64) {
        let Some(ip) = src.0.as_v4() else { return };
        let near = (0..4).all(|i| (ip[i] ^ self.cfg.ip[i]) & self.cfg.mask[i] == 0);
        if !near || src.1 != PORT || now >= self.mdns.until || wire::be16(m, 0) != Some(self.mdns.id) || m.get(2).is_none_or(|f| f & 0x80 == 0) {
            return;
        }
        let q = &mut self.mdns;
        printers(m, ip, |p| {
            if q.n < FOUND && !q.found[..q.n].iter().any(|f| f.uri() == p.uri()) {
                q.found[q.n] = p;
                q.n += 1;
            }
        });
    }
}
