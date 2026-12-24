//! The DNS client: A and AAAA records through the name server DHCP gave or
//! those routers advertise (IPv6), again after one second and after two
//! (each time the next server, if there are more), three seconds in all. Answers follow CNAMEs inside the same
//! reply. Names in replies are read with compression pointers, at most 16
//! of them, so a loop ends; anything malformed reads as "name not found".

use super::ip::Hop;
use super::wire;
use super::{Addr, Error, Poll, Stack};

/// Two for a name: one for each kind of address.
pub const SLOTS: usize = 8;
const RETRY_MS: u64 = 1000;
const GIVE_UP_MS: u64 = 3000;
const SENDS: u8 = 3;
/// How long the way to the server whose turn it is may take to be found,
/// before another is asked in its place.
const PATIENCE_MS: u64 = 300;
/// A name in wire form: length-prefixed labels and a 0, at most 255 bytes.
pub const NAME: usize = 256;
const POINTERS: usize = 16;
/// CNAMEs followed in one reply.
const CNAMES: usize = 8;

/// Records: an IPv4 address, another name, an IPv6 address.
const A: u16 = 1;
const CNAME: u16 = 5;
const AAAA: u16 = 28;

const FREE: u8 = 0;
const ASKING: u8 = 1;
const DONE: u8 = 2;

pub struct Lookup {
    state: u8,
    sends: u8,
    result: Addr,
    /// Which record is asked for.
    kind: u16,
    err: Error,
    failed: bool,
    id: u16,
    port: u16,
    started: u64,
    next_at: u64,
    name: [u8; NAME],
    name_len: usize,
}

impl Lookup {
    pub fn uses(&self, port: u16) -> bool {
        self.state == ASKING && self.port == port
    }

    fn finish(&mut self, r: Result<Addr, Error>) {
        self.state = DONE;
        match r {
            Ok(ip) => self.result = ip,
            Err(e) => (self.failed, self.err) = (true, e),
        }
    }
}

/// `name` in wire form, lower case; None if it is not a host name.
pub fn encode(name: &str, out: &mut [u8; NAME]) -> Option<usize> {
    let b = name.as_bytes();
    let b = b.strip_suffix(b".").unwrap_or(b);
    if b.is_empty() || b.len() > 253 {
        return None;
    }
    let mut n = 0;
    for label in b.split(|&c| c == b'.') {
        let ok = |c: &u8| c.is_ascii_alphanumeric() || *c == b'-' || *c == b'_';
        if label.is_empty() || label.len() > 63 || !label.iter().all(ok) {
            return None;
        }
        out[n] = label.len() as u8;
        for (d, s) in out[n + 1..n + 1 + label.len()].iter_mut().zip(label) {
            *d = s.to_ascii_lowercase();
        }
        n += 1 + label.len();
    }
    out[n] = 0;
    Some(n + 1)
}

/// Reads the name at `at` in `msg` into `out` in wire form, lower case,
/// following pointers. Returns its length and where the name ends in place.
pub fn read_name(msg: &[u8], at: usize, out: &mut [u8; NAME]) -> Option<(usize, usize)> {
    let (mut p, mut end, mut hops, mut n) = (at, None, 0, 0);
    loop {
        let len = *msg.get(p)? as usize;
        if len & 0xc0 == 0xc0 {
            hops += 1;
            if hops > POINTERS {
                return None;
            }
            end.get_or_insert(p + 2);
            p = (len & 0x3f) << 8 | *msg.get(p + 1)? as usize;
            continue;
        }
        if len & 0xc0 != 0 || n + 1 + len >= NAME {
            return None;
        }
        out[n] = len as u8;
        if len == 0 {
            return Some((n + 1, end.unwrap_or(p + 1)));
        }
        let label = msg.get(p + 1..p + 1 + len)?;
        for (d, s) in out[n + 1..n + 1 + len].iter_mut().zip(label) {
            *d = s.to_ascii_lowercase();
        }
        n += 1 + len;
        p += 1 + len;
    }
}

/// The address `name` has in the reply `msg` (already matched by id), in a
/// record of `kind`, if there is one; follows CNAMEs.
pub fn answer(msg: &[u8], name: &[u8], kind: u16) -> Option<Addr> {
    let flags = wire::be16(msg, 2)?;
    if flags & 0x8000 == 0 || flags & 15 != 0 {
        return None;
    }
    let (qd, an) = (wire::be16(msg, 4)?, wire::be16(msg, 6)?);
    let mut buf = [0u8; NAME];
    let mut p = 12;
    for _ in 0..qd {
        p = read_name(msg, p, &mut buf)?.1 + 4;
    }
    let mut target = [0u8; NAME];
    let mut tlen = name.len().min(NAME);
    target[..tlen].copy_from_slice(name.get(..tlen)?);
    for _ in 0..CNAMES {
        let mut q = p;
        let mut alias = None;
        for _ in 0..an {
            let (olen, at) = read_name(msg, q, &mut buf)?;
            let (is, class, rdlen) = (wire::be16(msg, at)?, wire::be16(msg, at + 2)?, wire::be16(msg, at + 8)?);
            let rd = at + 10;
            let data = msg.get(rd..rd + rdlen as usize)?;
            q = rd + rdlen as usize;
            if buf[..olen] != target[..tlen] || class != 1 {
                continue;
            }
            if is == kind {
                match <[u8; 16]>::try_from(data) {
                    Ok(ip) if kind == AAAA => return Some(Addr(ip)),
                    _ if kind == A && data.len() == 4 => return wire::ip_at(data, 0).map(Addr::v4),
                    _ => {}
                }
            }
            if is == CNAME && alias.is_none() {
                alias = Some(rd);
            }
        }
        tlen = read_name(msg, alias?, &mut target)?.0;
    }
    None
}

impl Stack {
    /// Frees the lookups nobody asked about for `ABANDON_MS`: their task
    /// was stopped in the middle.
    pub(super) fn dns_sweep(&mut self, now: u64) {
        for l in self.lookups.iter_mut() {
            if l.state != FREE && now >= l.started.saturating_add(super::ABANDON_MS) {
                l.state = FREE;
            }
        }
    }

    /// Starts looking up `name` (or reads an address); returns its slot. An
    /// IPv4 address, unless there is only IPv6.
    pub fn lookup(&mut self, name: &str, now_ms: u64) -> Result<u8, Error> {
        self.ask_for(name, if self.bound || !self.online6(now_ms) { A } else { AAAA }, now_ms)
    }

    /// `lookup` for an IPv6 address.
    pub fn lookup6(&mut self, name: &str, now_ms: u64) -> Result<u8, Error> {
        self.ask_for(name, AAAA, now_ms)
    }

    /// The name servers there are.
    fn servers(&self, now: u64) -> impl Iterator<Item = Addr> + '_ {
        let v4 = (self.bound && self.cfg.dns != [0; 4]).then(|| Addr::v4(self.cfg.dns));
        v4.into_iter().chain(self.servers6(now))
    }

    fn ask_for(&mut self, name: &str, kind: u16, now_ms: u64) -> Result<u8, Error> {
        let free = self.lookups.iter().position(|l| l.state == FREE);
        if let Some(ip) = Addr::parse(name) {
            let i = free.ok_or(Error::Busy)?;
            self.lookups[i].state = DONE;
            self.lookups[i].failed = false;
            self.lookups[i].result = ip;
            self.lookups[i].started = now_ms;
            return Ok(i as u8);
        }
        if self.servers(now_ms).next().is_none() {
            return Err(Error::NoNetwork);
        }
        let mut wire_name = [0u8; NAME];
        let len = encode(name, &mut wire_name).ok_or(Error::BadArgument)?;
        let i = free.ok_or(Error::Busy)?;
        let (id, port) = (self.random() as u16, self.ephemeral());
        let l = &mut self.lookups[i];
        (l.state, l.sends, l.failed, l.id, l.port, l.kind) = (ASKING, 0, false, id, port, kind);
        (l.started, l.next_at, l.name, l.name_len) = (now_ms, now_ms, wire_name, len);
        Ok(i as u8)
    }

    /// The answer for the lookup in `slot`; frees the slot when Ready.
    pub fn lookup_poll(&mut self, slot: u8, now_ms: u64) -> Poll<Result<Addr, Error>> {
        let Some(l) = self.lookups.get_mut(slot as usize) else { return Poll::Ready(Err(Error::BadArgument)) };
        let r = match l.state {
            DONE if l.failed => Err(l.err),
            DONE => Ok(l.result),
            ASKING if now_ms >= l.started.saturating_add(GIVE_UP_MS) => Err(Error::TimedOut),
            ASKING => return Poll::Pending,
            _ => return Poll::Ready(Err(Error::BadArgument)),
        };
        l.state = FREE;
        Poll::Ready(r)
    }

    /// Nobody waits for the lookup in `slot` any more.
    pub fn lookup_drop(&mut self, slot: u8) {
        if let Some(l) = self.lookups.get_mut(slot as usize) {
            l.state = FREE;
        }
    }

    pub(super) fn dns_out(&mut self, now: u64, out: &mut [u8]) -> Option<usize> {
        for i in 0..SLOTS {
            let l = &self.lookups[i];
            if l.state != ASKING || l.sends >= SENDS || now < l.next_at {
                continue;
            }
            let (turn, patient) = (l.sends as usize, now < l.next_at.saturating_add(PATIENCE_MS));
            let n = self.servers(now).count();
            let mut found = None;
            for k in 0..n {
                let Some(server) = self.servers(now).nth((turn + k) % n) else { break };
                let Some(from) = self.from(server, now) else { continue };
                match self.hop(server, now, out) {
                    Hop::Mac(m) => found = Some((m, from, server)),
                    Hop::Sent(n) => return Some(n),
                    Hop::Wait if patient => {}
                    Hop::Wait => continue,
                }
                break;
            }
            let Some((mac, from, server)) = found else { continue };
            let l = &mut self.lookups[i];
            l.sends += 1;
            l.next_at = now.saturating_add(RETRY_MS);
            let at = wire::UDP_DATA;
            wire::put(out, at, &[0, 0, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
            wire::put16(out, at, l.id);
            wire::put(out, at + 12, &l.name[..l.name_len]);
            wire::put(out, at + 12 + l.name_len, &[0, l.kind as u8, 0, 1]);
            let len = 12 + l.name_len + 4;
            let port = l.port;
            return Some(wire::put_udp(out, &self.route(mac, from, server), port, 53, len));
        }
        None
    }

    pub(super) fn dns_in(&mut self, src: Addr, dport: u16, msg: &[u8], now: u64) {
        if !self.servers(now).any(|s| s == src) {
            return;
        }
        let Some(l) = self.lookups.iter_mut().find(|l| l.uses(dport)) else { return };
        if wire::be16(msg, 0) != Some(l.id) || wire::be16(msg, 2).unwrap_or(0) & 0x8000 == 0 {
            return;
        }
        let r = answer(msg, &l.name[..l.name_len], l.kind).ok_or(Error::NotFound);
        l.finish(r);
    }
}
