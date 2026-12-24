//! Wire formats: reading and writing Ethernet, ARP, IPv4, ICMP, UDP and TCP
//! headers, and the Internet checksum. Readers check every length and give
//! None for anything short or inconsistent; writers fill a frame buffer the
//! caller sized (1514 bytes), with the payload already in place.

use super::{Ip, Mac};

pub const BROADCAST: Mac = [0xff; 6];
pub const ETH_IP: u16 = 0x0800;
pub const ETH_ARP: u16 = 0x0806;
pub const ICMP: u8 = 1;
pub const TCP: u8 = 6;
pub const UDP: u8 = 17;

/// Where the IPv4 header starts in a frame.
pub const IP_AT: usize = 14;
/// Where the UDP, TCP or ICMP header starts (jinxed sends no IP options).
pub const L4_AT: usize = 34;
/// Where a UDP payload starts.
pub const UDP_DATA: usize = 42;
/// Where a TCP payload starts in a segment without options.
pub const TCP_DATA: usize = 54;

pub const FIN: u8 = 1;
pub const SYN: u8 = 2;
pub const RST: u8 = 4;
pub const PSH: u8 = 8;
pub const ACK: u8 = 16;

fn bytes<const N: usize>(b: &[u8], at: usize) -> Option<[u8; N]> {
    b.get(at..at.checked_add(N)?)?.try_into().ok()
}

pub fn be16(b: &[u8], at: usize) -> Option<u16> {
    bytes(b, at).map(u16::from_be_bytes)
}

pub fn be32(b: &[u8], at: usize) -> Option<u32> {
    bytes(b, at).map(u32::from_be_bytes)
}

pub fn ip_at(b: &[u8], at: usize) -> Option<Ip> {
    bytes(b, at)
}

/// Copies `v` to `b[at..]`; does nothing if it would not fit.
pub fn put(b: &mut [u8], at: usize, v: &[u8]) {
    if let Some(d) = at.checked_add(v.len()).and_then(|end| b.get_mut(at..end)) {
        d.copy_from_slice(v);
    }
}

pub fn put16(b: &mut [u8], at: usize, v: u16) {
    put(b, at, &v.to_be_bytes());
}

pub fn put32(b: &mut [u8], at: usize, v: u32) {
    put(b, at, &v.to_be_bytes());
}

/// Adds `data` to a ones' complement sum, as big-endian 16-bit words (an odd
/// last byte is padded with zero).
pub fn sum(mut acc: u64, data: &[u8]) -> u64 {
    let mut words = data.chunks_exact(2);
    for w in &mut words {
        acc += u16::from_be_bytes([w[0], w[1]]) as u64;
    }
    if let [last] = words.remainder() {
        acc += (*last as u64) << 8;
    }
    acc
}

/// Folds a sum to 16 bits and complements it: the checksum to write, or 0
/// when checking data that includes its checksum.
pub fn fold(mut acc: u64) -> u16 {
    while acc >> 16 != 0 {
        acc = (acc & 0xffff) + (acc >> 16);
    }
    !(acc as u16)
}

/// The sum of the TCP/UDP pseudo-header.
pub fn pseudo(src: Ip, dst: Ip, proto: u8, len: usize) -> u64 {
    sum(sum(0, &src), &dst) + proto as u64 + len as u64
}

/// True if `a` comes after `b` in sequence space.
pub fn after(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

pub struct Eth<'a> {
    pub dst: Mac,
    pub src: Mac,
    pub kind: u16,
    pub data: &'a [u8],
}

pub fn eth(f: &[u8]) -> Option<Eth<'_>> {
    Some(Eth { dst: bytes(f, 0)?, src: bytes(f, 6)?, kind: be16(f, 12)?, data: f.get(14..)? })
}

pub fn put_eth(out: &mut [u8], dst: Mac, src: Mac, kind: u16) {
    put(out, 0, &dst);
    put(out, 6, &src);
    put16(out, 12, kind);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arp {
    pub op: u16,
    pub sha: Mac,
    pub spa: Ip,
    pub tha: Mac,
    pub tpa: Ip,
}

/// An Ethernet/IPv4 ARP packet.
pub fn arp(p: &[u8]) -> Option<Arp> {
    if be16(p, 0)? != 1 || be16(p, 2)? != ETH_IP || be16(p, 4)? != 0x0604 {
        return None;
    }
    Some(Arp { op: be16(p, 6)?, sha: bytes(p, 8)?, spa: bytes(p, 14)?, tha: bytes(p, 18)?, tpa: bytes(p, 24)? })
}

/// Writes an ARP frame; returns its length (42).
pub fn put_arp(out: &mut [u8], dst: Mac, src: Mac, a: &Arp) -> usize {
    put_eth(out, dst, src, ETH_ARP);
    put(out, 14, &[0, 1, 8, 0, 6, 4]);
    put16(out, 20, a.op);
    put(out, 22, &a.sha);
    put(out, 28, &a.spa);
    put(out, 32, &a.tha);
    put(out, 38, &a.tpa);
    42
}

pub struct Ipv4<'a> {
    pub src: Ip,
    pub dst: Ip,
    pub proto: u8,
    pub data: &'a [u8],
}

/// An IPv4 packet with a good header checksum, not a fragment, whose total
/// length fits in `p` (anything after it is padding).
pub fn ipv4(p: &[u8]) -> Option<Ipv4<'_>> {
    let vihl = *p.first()?;
    let hl = (vihl & 15) as usize * 4;
    let total = be16(p, 2)? as usize;
    if vihl >> 4 != 4 || hl < 20 || total < hl || total > p.len() {
        return None;
    }
    // More fragments, or an offset: jinxed does not reassemble.
    if be16(p, 6)? & 0x3fff != 0 || fold(sum(0, p.get(..hl)?)) != 0 {
        return None;
    }
    Some(Ipv4 { src: bytes(p, 12)?, dst: bytes(p, 16)?, proto: *p.get(9)?, data: p.get(hl..total)? })
}

/// Who a packet goes from and to, on the wire and in IP.
#[derive(Clone, Copy, Debug)]
pub struct Route {
    pub src_mac: Mac,
    pub dst_mac: Mac,
    pub src: Ip,
    pub dst: Ip,
}

/// Writes the Ethernet and IPv4 headers (no options, don't fragment, TTL
/// 64) for `len` bytes already at `L4_AT`; returns the frame length.
pub fn put_ip(out: &mut [u8], r: &Route, proto: u8, len: usize) -> usize {
    put_eth(out, r.dst_mac, r.src_mac, ETH_IP);
    let total = (20 + len) as u16;
    let mut h = [0x45, 0, 0, 0, 0, 0, 0x40, 0, 64, proto, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    h[2..4].copy_from_slice(&total.to_be_bytes());
    h[12..16].copy_from_slice(&r.src);
    h[16..20].copy_from_slice(&r.dst);
    let ck = fold(sum(0, &h));
    h[10..12].copy_from_slice(&ck.to_be_bytes());
    put(out, IP_AT, &h);
    L4_AT + len
}

/// Fills in the checksum of the `len`-byte ICMP message at `L4_AT` and its
/// headers; returns the frame length.
pub fn put_icmp(out: &mut [u8], r: &Route, len: usize) -> usize {
    put16(out, L4_AT + 2, 0);
    let ck = fold(sum(0, out.get(L4_AT..L4_AT + len).unwrap_or(&[])));
    put16(out, L4_AT + 2, ck);
    put_ip(out, r, ICMP, len)
}

pub struct Udp<'a> {
    pub sport: u16,
    pub dport: u16,
    pub data: &'a [u8],
}

/// A UDP datagram whose length fits and whose checksum (if any) is good.
pub fn udp<'a>(ip: &Ipv4<'a>) -> Option<Udp<'a>> {
    let p = ip.data;
    let len = be16(p, 4)? as usize;
    if len < 8 || len > p.len() {
        return None;
    }
    let d = p.get(..len)?;
    if be16(p, 6)? != 0 && fold(sum(pseudo(ip.src, ip.dst, UDP, len), d)) != 0 {
        return None;
    }
    Some(Udp { sport: be16(p, 0)?, dport: be16(p, 2)?, data: d.get(8..)? })
}

/// Writes a UDP header for `len` bytes already at `UDP_DATA`, then the IP
/// and Ethernet headers; returns the frame length.
pub fn put_udp(out: &mut [u8], r: &Route, sport: u16, dport: u16, len: usize) -> usize {
    let ulen = 8 + len;
    put16(out, L4_AT, sport);
    put16(out, L4_AT + 2, dport);
    put16(out, L4_AT + 4, ulen as u16);
    put16(out, L4_AT + 6, 0);
    let ck = fold(sum(pseudo(r.src, r.dst, UDP, ulen), out.get(L4_AT..L4_AT + ulen).unwrap_or(&[])));
    put16(out, L4_AT + 6, if ck == 0 { 0xffff } else { ck });
    put_ip(out, r, UDP, ulen)
}

/// The fields of a TCP header jinxed reads or writes. `mss` 0: no option;
/// `scale` is the window scale option's shift plus 1, 0: no option.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TcpHead {
    pub sport: u16,
    pub dport: u16,
    pub seq: u32,
    pub ack: u32,
    pub flags: u8,
    pub window: u16,
    pub mss: u16,
    pub scale: u8,
}

pub struct Tcp<'a> {
    pub h: TcpHead,
    pub data: &'a [u8],
}

/// A TCP segment with a good checksum and a data offset inside it.
pub fn tcp<'a>(ip: &Ipv4<'a>) -> Option<Tcp<'a>> {
    let p = ip.data;
    if fold(sum(pseudo(ip.src, ip.dst, TCP, p.len()), p)) != 0 {
        return None;
    }
    let off = (*p.get(12)? >> 4) as usize * 4;
    if off < 20 || off > p.len() {
        return None;
    }
    let (mss, scale) = tcp_options(p.get(20..off)?);
    let h = TcpHead {
        sport: be16(p, 0)?,
        dport: be16(p, 2)?,
        seq: be32(p, 4)?,
        ack: be32(p, 8)?,
        flags: *p.get(13)?,
        window: be16(p, 14)?,
        mss,
        scale,
    };
    Some(Tcp { h, data: p.get(off..)? })
}

/// The MSS option's value and the window scale's shift plus 1; 0 for each
/// that is missing.
fn tcp_options(o: &[u8]) -> (u16, u8) {
    let (mut mss, mut scale) = (0, 0);
    let mut i = 0;
    while let Some(&kind) = o.get(i) {
        match kind {
            0 => break,
            1 => i += 1,
            _ => {
                let len = *o.get(i + 1).unwrap_or(&0) as usize;
                if len < 2 {
                    break;
                }
                if kind == 2 && len == 4 {
                    mss = be16(o, i + 2).unwrap_or(0);
                }
                if kind == 3 && len == 3 {
                    // RFC 7323: a shift past 14 counts as 14.
                    scale = o.get(i + 2).map_or(0, |s| s.min(&14) + 1);
                }
                i += len;
            }
        }
    }
    (mss, scale)
}

/// Where the payload of a segment with header `h` goes.
pub fn tcp_data_at(h: &TcpHead) -> usize {
    TCP_DATA + if h.mss != 0 { 4 } else { 0 } + if h.scale != 0 { 4 } else { 0 }
}

/// Writes a TCP header for `len` bytes already at `tcp_data_at(h)`, then the
/// IP and Ethernet headers; returns the frame length.
pub fn put_tcp(out: &mut [u8], r: &Route, h: &TcpHead, len: usize) -> usize {
    let hl = tcp_data_at(h) - L4_AT;
    put16(out, L4_AT, h.sport);
    put16(out, L4_AT + 2, h.dport);
    put32(out, L4_AT + 4, h.seq);
    put32(out, L4_AT + 8, h.ack);
    put(out, L4_AT + 12, &[(hl as u8 / 4) << 4, h.flags]);
    put16(out, L4_AT + 14, h.window);
    put32(out, L4_AT + 16, 0);
    if h.mss != 0 {
        put(out, TCP_DATA, &[2, 4]);
        put16(out, TCP_DATA + 2, h.mss);
    }
    if h.scale != 0 {
        put(out, L4_AT + hl - 4, &[1, 3, 3, h.scale - 1]);
    }
    let seg = hl + len;
    let ck = fold(sum(pseudo(r.src, r.dst, TCP, seg), out.get(L4_AT..L4_AT + seg).unwrap_or(&[])));
    put16(out, L4_AT + 16, ck);
    put_ip(out, r, TCP, seg)
}
