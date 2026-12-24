//! Addresses of both kinds in one type: an IPv4 address is kept as the
//! IPv6 address `::ffff:a.b.c.d` (RFC 4291, 2.5.5.2), as programs with a
//! socket for both see it. All zeros is `::`.

use super::{Ip, Mac};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Addr(pub [u8; 16]);

impl From<Ip> for Addr {
    fn from(ip: Ip) -> Addr {
        Addr::v4(ip)
    }
}

impl PartialEq<Ip> for Addr {
    fn eq(&self, ip: &Ip) -> bool {
        *self == Addr::v4(*ip)
    }
}

impl Addr {
    /// Any address: `::`, and `0.0.0.0`.
    pub const ANY: Addr = Addr([0; 16]);
    pub const ANY4: Addr = Addr::v4([0; 4]);
    /// This machine: `::1`, and `127.0.0.1`.
    pub const LOCAL: Addr = Addr([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
    pub const LOCAL4: Addr = Addr::v4([127, 0, 0, 1]);
    /// All nodes, all routers and all MLDv2 routers of the link.
    pub const NODES: Addr = Addr::group(1);
    pub const ROUTERS: Addr = Addr::group(2);
    pub const REPORTS: Addr = Addr::group(0x16);

    pub const fn v4(ip: Ip) -> Addr {
        Addr([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, ip[0], ip[1], ip[2], ip[3]])
    }

    const fn group(n: u8) -> Addr {
        Addr([0xff, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, n])
    }

    pub fn as_v4(self) -> Option<Ip> {
        let a = self.0;
        (a[..10] == [0; 10] && a[10..12] == [0xff; 2]).then_some([a[12], a[13], a[14], a[15]])
    }

    pub fn is_v4(self) -> bool {
        self.as_v4().is_some()
    }

    pub fn unspecified(self) -> bool {
        self == Addr::ANY || self == Addr::ANY4
    }

    pub fn loopback(self) -> bool {
        self == Addr::LOCAL || self.as_v4().is_some_and(|ip| ip[0] == 127)
    }

    pub fn multicast(self) -> bool {
        self.0[0] == 0xff || self.as_v4().is_some_and(|ip| ip[0] >> 4 == 14)
    }

    pub fn link_local(self) -> bool {
        self.within(Addr([0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]), 10)
    }

    /// How many first bits it has in common with `other`.
    pub fn common(self, other: Addr) -> u32 {
        (u128::from_be_bytes(self.0) ^ u128::from_be_bytes(other.0)).leading_zeros()
    }

    pub fn within(self, prefix: Addr, len: u32) -> bool {
        self.common(prefix) >= len
    }

    /// The group whose members are asked who has this address.
    pub fn solicited(self) -> Addr {
        let mut g = Addr::group(1).0;
        (g[11], g[12]) = (1, 0xff);
        g[13..].copy_from_slice(&self.0[13..]);
        Addr(g)
    }

    /// The Ethernet address of an IPv6 group.
    pub fn group_mac(self) -> Mac {
        [0x33, 0x33, self.0[12], self.0[13], self.0[14], self.0[15]]
    }

    /// How far it is known: the old site-local addresses, the private ones
    /// (ULA), and the world's. IPv6 goes first only between two of a kind
    /// (RFC 6724's scopes and labels, for what jinxed can have).
    pub fn reach(self) -> u8 {
        match self.0 {
            [0xfe, b, ..] if b >> 6 == 3 => 1,
            [a, ..] if a & 0xfe == 0xfc => 2,
            _ => 3,
        }
    }

    /// Reads `10.0.2.2` or `2001:db8::1`; no zone, no brackets.
    pub fn parse(s: &str) -> Option<Addr> {
        if !s.contains(':') {
            return super::Stack::parse_ip(s).map(Addr::v4);
        }
        let (left, right) = match s.split_once("::") {
            Some((l, r)) => (l, Some(r)),
            None => (s, None),
        };
        let mut a = [0u8; 16];
        let n = groups(left, &mut a, right.is_none())?;
        match right {
            None => (n == 16).then_some(Addr(a)),
            Some(r) => {
                let mut b = [0u8; 16];
                let m = groups(r, &mut b, true)?;
                // `::` stands for at least one group.
                if n + m > 14 {
                    return None;
                }
                a[16 - m..].copy_from_slice(&b[..m]);
                Some(Addr(a))
            }
        }
    }
}

/// Reads groups between colons into `out`, how many bytes; the last may be
/// a dotted IPv4 address if `end` (the text ends the address).
fn groups(s: &str, out: &mut [u8; 16], end: bool) -> Option<usize> {
    if s.is_empty() {
        return Some(0);
    }
    let mut n = 0;
    let mut parts = s.split(':').peekable();
    while let Some(p) = parts.next() {
        if end && parts.peek().is_none() && p.contains('.') {
            out.get_mut(n..n + 4)?.copy_from_slice(&super::Stack::parse_ip(p)?);
            return Some(n + 4);
        }
        if p.is_empty() || p.len() > 4 || !p.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        out.get_mut(n..n + 2)?.copy_from_slice(&u16::from_str_radix(p, 16).ok()?.to_be_bytes());
        n += 2;
    }
    Some(n)
}

/// As RFC 5952 writes them: the longest run of zeros is `::`.
impl core::fmt::Display for Addr {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        if let Some([a, b, c, d]) = self.as_v4() {
            return write!(f, "{a}.{b}.{c}.{d}");
        }
        let g: [u16; 8] = core::array::from_fn(|i| u16::from_be_bytes([self.0[2 * i], self.0[2 * i + 1]]));
        let run = |at: usize| g[at..].iter().take_while(|x| **x == 0).count();
        // The first of the longest; one zero alone is written.
        let (at, len) = (0..8).map(|i| (i, run(i))).rev().max_by_key(|r| r.1).filter(|r| r.1 > 1).unwrap_or((8, 0));
        for (i, x) in g.iter().enumerate() {
            if i == at {
                f.write_str("::")?;
            } else if i < at || i >= at + len {
                write!(f, "{}{x:x}", if i == 0 || i == at + len { "" } else { ":" })?;
            }
        }
        Ok(())
    }
}

/// Does a socket bound to `bound` (`::` or `0.0.0.0`: any address) hear
/// what comes to `to`? One bound to `::` hears IPv4 too, unless `only6`.
pub fn hears(bound: Addr, only6: bool, to: Addr) -> bool {
    match bound {
        Addr::ANY => !(only6 && to.is_v4()),
        Addr::ANY4 => to.is_v4(),
        a => a == to,
    }
}

/// Would two sockets on one port, bound so, both hear the same address?
pub fn clash(a: (Addr, bool), b: (Addr, bool)) -> bool {
    let both = |to: Addr| !to.unspecified() && hears(a.0, a.1, to) && hears(b.0, b.1, to);
    [a.0, b.0, Addr::LOCAL, Addr::LOCAL4].into_iter().any(both)
}
