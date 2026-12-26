use super::wire::{self, Arp, Route, TcpHead, ACK, FIN, PSH, RST, SYN};
use super::*;
use std::alloc::{alloc_zeroed, Layout};

const MAC: Mac = [0x52, 0x54, 0, 0x12, 0x34, 0x56];
const GW_MAC: Mac = [0x52, 0x55, 10, 0, 2, 2];
const DNS_MAC: Mac = [0x52, 0x55, 10, 0, 2, 3];
const HOST_MAC: Mac = [0x52, 0x55, 10, 0, 2, 9];
const IP: Ip = [10, 0, 2, 15];
const GW: Ip = [10, 0, 2, 2];
const DNS: Ip = [10, 0, 2, 3];
const HOST: Ip = [10, 0, 2, 9];
const COOKIE: [u8; 4] = [99, 130, 83, 99];

/// A stack on the heap. It is built in place on zeroed memory, as the
/// kernel does: `Box::new(Stack::new(..))` would build it on the test
/// thread's stack first.
fn stack() -> Box<Stack> {
    unsafe {
        let p = alloc_zeroed(Layout::new::<Stack>()) as *mut Stack;
        assert!(!p.is_null());
        Stack::init_in_place(p, MAC, seed(42));
        let mut s = Box::from_raw(p);
        give(&mut s, 4);
        s
    }
}

/// Gives `n` socket slots their buffers, as the kernel does.
fn give(s: &mut Stack, n: usize) {
    for _ in 0..n {
        let b: Box<Buffer> = vec![0u8; TCP_BUF].into_boxed_slice().try_into().unwrap();
        if !s.give_buffer(Box::leak(b)) {
            break;
        }
    }
}

fn seed(n: u64) -> Seed {
    let mut s = [0u8; 32];
    s[..8].copy_from_slice(&n.to_le_bytes());
    s
}

/// Every frame the stack wants to send at `now`.
fn drain(s: &mut Stack, now: u64) -> Vec<Vec<u8>> {
    let mut out = [0u8; FRAME];
    let mut v = Vec::new();
    let mut n6 = 0;
    while let Some(n) = s.transmit(now, &mut out) {
        assert!((60..=FRAME).contains(&n));
        // What IPv6 says by itself is for `tests6`.
        if out[12..14] == wire::ETH_IP6.to_be_bytes() {
            n6 += 1;
        } else {
            v.push(out[..n].to_vec());
        }
        assert!(v.len() + n6 < 200, "transmit never ends");
    }
    v
}

/// What a frame the stack sent says.
#[derive(Debug, Clone, PartialEq)]
enum Out {
    Arp(Mac, Arp),
    Udp { dst_mac: Mac, src: Ip, dst: Ip, sport: u16, dport: u16, data: Vec<u8> },
    Tcp(TcpHead, Vec<u8>),
    Icmp { dst_mac: Mac, dst: Ip, data: Vec<u8> },
    Other,
}

fn parse(f: &[u8]) -> Out {
    let e = wire::eth(f).unwrap();
    assert_eq!(e.src, MAC);
    if e.kind == wire::ETH_ARP {
        return Out::Arp(e.dst, wire::arp(e.data).unwrap());
    }
    let ip = wire::ipv4(e.data).expect("good IP header");
    match ip.proto {
        wire::UDP => {
            let u = wire::udp(&ip).expect("good UDP checksum");
            Out::Udp { dst_mac: e.dst, src: ip.src.as_v4().unwrap(), dst: ip.dst.as_v4().unwrap(), sport: u.sport, dport: u.dport, data: u.data.to_vec() }
        }
        wire::TCP => {
            assert_eq!(e.dst, GW_MAC);
            let t = wire::tcp(&ip).expect("good TCP checksum");
            Out::Tcp(t.h, t.data.to_vec())
        }
        wire::ICMP => {
            assert_eq!(wire::fold(wire::sum(0, ip.data)), 0, "good ICMP checksum");
            Out::Icmp { dst_mac: e.dst, dst: ip.dst.as_v4().unwrap(), data: ip.data.to_vec() }
        }
        _ => Out::Other,
    }
}

fn sent(s: &mut Stack, now: u64) -> Vec<Out> {
    drain(s, now).iter().map(|f| parse(f)).collect()
}

fn udp_frame(src_mac: Mac, src: Ip, sport: u16, dst: Ip, dport: u16, data: &[u8]) -> Vec<u8> {
    let mut f = vec![0u8; FRAME];
    f[wire::UDP_DATA..wire::UDP_DATA + data.len()].copy_from_slice(data);
    let dst_mac = if dst == [255; 4] { wire::BROADCAST } else { MAC };
    let n = wire::put_udp(&mut f, &Route { src_mac, dst_mac, src: src.into(), dst: dst.into() }, sport, dport, data.len());
    f.truncate(n);
    f
}

fn arp_frame(op: u16, sha: Mac, spa: Ip, tpa: Ip) -> Vec<u8> {
    let mut f = vec![0u8; 60];
    let (dst, tha) = if op == 1 { (wire::BROADCAST, [0; 6]) } else { (MAC, MAC) };
    wire::put_arp(&mut f, dst, sha, &Arp { op, sha, spa, tha, tpa });
    f
}

// DHCP

fn dhcp_msg(xid: u32, kind: u8) -> Vec<u8> {
    dhcp_msg_with(xid, kind, IP, GW, DNS)
}

/// A DHCP reply giving `yiaddr`, with `router` and `dns` in its options.
fn dhcp_msg_with(xid: u32, kind: u8, yiaddr: Ip, router: Ip, dns: Ip) -> Vec<u8> {
    let mut m = vec![0u8; 240];
    m[..4].copy_from_slice(&[2, 1, 6, 0]);
    m[4..8].copy_from_slice(&xid.to_be_bytes());
    m[16..20].copy_from_slice(&yiaddr);
    m[28..34].copy_from_slice(&MAC);
    m[236..240].copy_from_slice(&COOKIE);
    m.extend([53, 1, kind, 54, 4, 10, 0, 2, 2, 1, 4, 255, 255, 255, 0, 3, 4]);
    m.extend(router);
    m.extend([6, 4]);
    m.extend(dns);
    m.extend([51, 4, 0, 1, 0x51, 0x80, 255]);
    udp_frame(GW_MAC, GW, 67, [255; 4], 68, &m)
}

/// The DHCP message type and xid of a frame the stack sent.
fn dhcp_sent(o: &Out) -> (u8, u32, Vec<u8>) {
    let Out::Udp { dst_mac, src, dst, sport, dport, data } = o else { panic!("not UDP: {o:?}") };
    assert_eq!((*dst_mac, *src, *dst, *sport, *dport), (wire::BROADCAST, [0; 4], [255; 4], 68, 67));
    assert_eq!(&data[..3], &[1, 1, 6]);
    assert_eq!(&data[10..12], &[0x80, 0], "broadcast flag");
    assert_eq!(&data[28..34], &MAC);
    let o = dhcp::options(&data[240..]).unwrap();
    (o.kind, u32::from_be_bytes(data[4..8].try_into().unwrap()), data.clone())
}

/// A stack DHCP has configured, that does not know anyone's MAC yet.
fn bound_no_arp() -> Box<Stack> {
    let mut s = stack();
    let out = sent(&mut s, 0);
    let (_, xid, _) = dhcp_sent(&out[0]);
    s.receive(&dhcp_msg(xid, 2), 5);
    sent(&mut s, 5);
    s.receive(&dhcp_msg(xid, 5), 10);
    assert!(s.config().is_some());
    s
}

/// A configured stack that knows the gateway's and the name server's MACs.
fn bound() -> Box<Stack> {
    let mut s = bound_no_arp();
    s.receive(&arp_frame(2, GW_MAC, GW, IP), 10);
    s.receive(&arp_frame(2, DNS_MAC, DNS, IP), 10);
    assert!(drain(&mut s, 10).is_empty());
    s
}

#[test]
fn dhcp_gets_an_address() {
    let mut s = stack();
    assert_eq!(s.config(), None);
    let out = sent(&mut s, 0);
    assert_eq!(out.len(), 1);
    let (kind, xid, _) = dhcp_sent(&out[0]);
    assert_eq!(kind, 1);
    assert!(sent(&mut s, 1999).is_empty());
    let again = sent(&mut s, 2000);
    assert_eq!(again.len(), 1);
    assert_eq!(dhcp_sent(&again[0]).0, 1);
    // An offer for someone else is ignored.
    s.receive(&dhcp_msg(xid ^ 1, 2), 2100);
    assert!(sent(&mut s, 2100).is_empty());
    s.receive(&dhcp_msg(xid, 2), 2200);
    let out = sent(&mut s, 2200);
    assert_eq!(out.len(), 1);
    let (kind, rxid, m) = dhcp_sent(&out[0]);
    assert_eq!((kind, rxid), (3, xid));
    let opts = &m[240..];
    assert!(opts.windows(6).any(|w| w == [50, 4, 10, 0, 2, 15]), "requested address");
    assert!(opts.windows(6).any(|w| w == [54, 4, 10, 0, 2, 2]), "server id");
    s.receive(&dhcp_msg(xid, 5), 2300);
    assert_eq!(s.config(), Some(Config { ip: IP, mask: [255, 255, 255, 0], gateway: GW, dns: DNS }));
    assert!(sent(&mut s, 10_000).is_empty());
}

#[test]
fn dhcp_renews_its_lease() {
    // `dhcp_msg` gives 86400 seconds; bound at 10 ms.
    const HALF: u64 = 43_200_000 + 10;
    let end = 86_400_000 + 10;
    let renewal = |o: &Out| {
        let Out::Udp { src, dst, data, .. } = o else { panic!("not UDP: {o:?}") };
        let opts = dhcp::options(&data[240..]).unwrap();
        assert_eq!((*src, *dst, &data[12..16], opts.kind, opts.server), (IP, [255; 4], &IP[..], 3, [0; 4]));
        u32::from_be_bytes(data[4..8].try_into().unwrap())
    };
    let mut s = bound();
    assert!(sent(&mut s, HALF - 1).is_empty());
    let out = sent(&mut s, HALF);
    assert_eq!(out.len(), 1);
    let first = renewal(&out[0]);
    assert!(sent(&mut s, HALF + 59_000).is_empty());
    let xid = renewal(&sent(&mut s, HALF + 60_000)[0]);
    assert_ne!(first, xid);
    // Another address, or an answer to something else, is not taken.
    s.receive(&dhcp_msg_with(xid, 5, HOST, GW, DNS), HALF + 60_001);
    s.receive(&dhcp_msg(first, 5), HALF + 60_001);
    assert_eq!(sent(&mut s, HALF + 120_000).len(), 1, "still asking");
    let xid = renewal(&sent(&mut s, HALF + 180_000)[0]);
    s.receive(&dhcp_msg_with(xid, 5, IP, GW, HOST), HALF + 180_001);
    assert_eq!(s.config().unwrap().dns, HOST);
    assert!(sent(&mut s, end + 1000).is_empty(), "a whole lease again");

    // No answer: at the end of the lease the address is given up.
    let mut s = bound();
    assert!(!sent(&mut s, end - 1).is_empty());
    assert!(s.config().is_some());
    let (kind, xid, _) = dhcp_sent(&sent(&mut s, end)[0]);
    assert_eq!(kind, 1, "DISCOVER");
    assert_eq!(s.config(), None);

    // The next network may have another machine at the same address.
    s.receive(&dhcp_msg(xid, 2), end);
    sent(&mut s, end);
    s.receive(&dhcp_msg(xid, 5), end);
    s.ping(GW, end).unwrap();
    let out = sent(&mut s, end);
    assert!(matches!(&out[..], [Out::Arp(_, a)] if a.tpa == GW), "{out:?}");

    // A server that says no: at once.
    let mut s = bound();
    let xid = renewal(&sent(&mut s, HALF)[0]);
    s.receive(&dhcp_msg(xid, 6), HALF + 5);
    assert_eq!(s.config(), None);
    assert_eq!(dhcp_sent(&sent(&mut s, HALF + 5)[0]).0, 1);
}

#[test]
fn dhcp_leases_for_ever_and_very_short() {
    let with = |lease: u32| {
        let mut s = stack();
        let (_, xid, _) = dhcp_sent(&sent(&mut s, 0)[0]);
        s.receive(&dhcp_msg(xid, 2), 0);
        sent(&mut s, 0);
        let mut m = dhcp_msg(xid, 5)[wire::UDP_DATA..].to_vec();
        let n = m.len();
        m[n - 5..n - 1].copy_from_slice(&lease.to_be_bytes());
        s.receive(&udp_frame(GW_MAC, GW, 67, [255; 4], 68, &m), 0);
        assert!(s.config().is_some());
        s
    };
    assert!(sent(&mut with(u32::MAX), u64::MAX / 2).is_empty());
    let mut s = with(0);
    assert!(sent(&mut s, 29_999).is_empty(), "taken as a minute");
    assert_eq!((sent(&mut s, 30_000).len(), sent(&mut s, 45_000).len()), (1, 1), "asked twice before the end");
}

#[test]
fn dhcp_options_past_the_end_are_dropped() {
    assert!(dhcp::options(&[53, 1, 2, 1, 9, 255, 255]).is_none());
    assert!(dhcp::options(&[53]).is_none());
    assert_eq!(dhcp::options(&[0, 0, 53, 1, 5]).unwrap().kind, 5);
    let mut s = stack();
    let (_, xid, _) = dhcp_sent(&sent(&mut s, 0)[0]);
    let mut f = dhcp_msg(xid, 2);
    let n = f.len();
    f[n - 1] = 40; // the end option becomes one that runs past the end
    let f = udp_frame(GW_MAC, GW, 67, [255; 4], 68, &f[wire::UDP_DATA..]);
    s.receive(&f, 10);
    assert!(sent(&mut s, 10).is_empty());
}

// ARP

#[test]
fn arp_answers_and_resolves() {
    let mut s = bound_no_arp();
    s.receive(&arp_frame(1, HOST_MAC, HOST, IP), 20);
    let out = sent(&mut s, 20);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0], Out::Arp(HOST_MAC, Arp { op: 2, sha: MAC, spa: IP, tha: HOST_MAC, tpa: HOST }));
    // Not for us: no answer.
    s.receive(&arp_frame(1, HOST_MAC, HOST, [10, 0, 2, 99]), 20);
    assert!(sent(&mut s, 20).is_empty());

    // A packet to a host off the subnet waits for the gateway's MAC.
    s.ping([8, 8, 8, 8], 100).unwrap();
    let out = sent(&mut s, 100);
    assert_eq!(out, vec![Out::Arp(wire::BROADCAST, Arp { op: 1, sha: MAC, spa: IP, tha: [0; 6], tpa: GW })]);
    assert!(sent(&mut s, 600).is_empty(), "one request a second");
    assert_eq!(sent(&mut s, 1100).len(), 1);
    s.receive(&arp_frame(2, GW_MAC, GW, IP), 1200);
    let out = sent(&mut s, 1200);
    assert_eq!(out.len(), 1);
    let Out::Icmp { dst_mac, dst, .. } = &out[0] else { panic!("{out:?}") };
    assert_eq!((*dst_mac, *dst), (GW_MAC, [8, 8, 8, 8]));
}

// ICMP

fn echo(kind: u8, id: u16, seq: u16, dst: Ip, data: &[u8]) -> Vec<u8> {
    let mut f = vec![0u8; FRAME];
    let at = wire::L4_AT;
    f[at] = kind;
    f[at + 4..at + 6].copy_from_slice(&id.to_be_bytes());
    f[at + 6..at + 8].copy_from_slice(&seq.to_be_bytes());
    f[at + 8..at + 8 + data.len()].copy_from_slice(data);
    let dst_mac = if dst == [255; 4] { wire::BROADCAST } else { MAC };
    let n = wire::put_icmp(&mut f, &Route { src_mac: GW_MAC, dst_mac, src: GW.into(), dst: dst.into() }, 8 + data.len());
    f.truncate(n);
    f
}

#[test]
fn ping_round_trip() {
    let mut s = bound();
    let slot = s.ping(GW, 100).unwrap();
    let out = sent(&mut s, 100);
    assert_eq!(out.len(), 1);
    let Out::Icmp { dst, data, .. } = &out[0] else { panic!() };
    assert_eq!((*dst, data[0]), (GW, 8));
    let id = u16::from_be_bytes([data[4], data[5]]);
    let seq = u16::from_be_bytes([data[6], data[7]]);
    assert_eq!(s.ping_poll(slot, 120), Poll::Pending);
    s.receive(&echo(0, id, seq.wrapping_add(1), IP, &data[8..]), 125);
    assert_eq!(s.ping_poll(slot, 125), Poll::Pending, "wrong sequence number");
    s.receive(&echo(0, id, seq, IP, &data[8..]), 130);
    assert_eq!(s.ping_poll(slot, 140), Poll::Ready(Ok(30)));
    assert_eq!(s.ping_poll(slot, 140), Poll::Ready(Err(Error::BadArgument)), "slot freed");

    let slot = s.ping(GW, 1000).unwrap();
    assert_eq!(sent(&mut s, 1000).len(), 1);
    assert!(sent(&mut s, 2500).is_empty());
    assert_eq!(s.ping_poll(slot, 2999), Poll::Pending);
    assert_eq!(s.ping_poll(slot, 3000), Poll::Ready(Err(Error::TimedOut)));
}

#[test]
fn pings_to_us_are_answered_once() {
    let mut s = bound();
    s.receive(&echo(8, 7, 9, IP, b"hello there"), 5);
    let out = sent(&mut s, 5);
    assert_eq!(out.len(), 1);
    let Out::Icmp { dst_mac, dst, data } = &out[0] else { panic!() };
    assert_eq!((*dst_mac, *dst, data[0]), (GW_MAC, GW, 0));
    assert_eq!(&data[4..8], &[0, 7, 0, 9]);
    assert_eq!(&data[8..], b"hello there");
    s.receive(&echo(8, 7, 9, [255; 4], b"smurf"), 6);
    assert!(sent(&mut s, 6).is_empty(), "no answer to a broadcast ping");
}

#[test]
fn bad_arguments_and_no_network() {
    let mut s = stack();
    assert_eq!(s.ping(GW, 0), Err(Error::NoNetwork));
    assert_eq!(s.connect(GW, 80, 0), Err(Error::NoNetwork));
    assert_eq!(s.lookup("example.com", 0), Err(Error::NoNetwork));
    let mut s = bound();
    assert_eq!(s.ping([255; 4], 0), Err(Error::BadArgument));
    assert_eq!(s.ping([10, 0, 2, 255], 0), Err(Error::BadArgument));
    assert_eq!(s.connect(GW, 0, 0), Err(Error::BadArgument));
    assert_eq!(s.connect([0; 4], 80, 0), Err(Error::BadArgument));
    for name in ["", ".", "a..b", "bad name", "-ok-but-#"] {
        assert_eq!(s.lookup(name, 0), Err(Error::BadArgument), "{name:?}");
    }
    assert_eq!(s.lookup(&"a".repeat(64), 0), Err(Error::BadArgument));
    assert_eq!(s.lookup(&["abc"; 64].join("."), 0), Err(Error::BadArgument));
    assert_eq!(s.lookup_poll(9, 0), Poll::Ready(Err(Error::BadArgument)));
    assert_eq!(s.ping_poll(0, 0), Poll::Ready(Err(Error::BadArgument)));
    assert_eq!(s.recv(Socket(3), &mut [0; 4], 0), Poll::Ready(Err(Error::BadArgument)));
    assert_eq!(s.send(Socket(200), b"x", 0), Err(Error::BadArgument));
}

#[test]
fn error_codes_and_messages() {
    let all = [
        Error::NoNetwork,
        Error::NotFound,
        Error::Refused,
        Error::TimedOut,
        Error::Closed,
        Error::BadArgument,
        Error::Busy,
        Error::Untrusted,
        Error::Expired,
        Error::WrongHost,
        Error::SecureFailed,
    ];
    for (i, e) in all.iter().enumerate() {
        assert_eq!(e.code(), -(i as i64) - 1);
    }
    assert_eq!(Error::NotFound.message(), "name not found");
    assert_eq!(Error::TimedOut.message(), "timed out");
    assert_eq!(Error::SecureFailed.code(), -11);
}

#[test]
fn parse_ip_reads_dotted_addresses() {
    assert_eq!(Stack::parse_ip("10.0.2.2"), Some([10, 0, 2, 2]));
    assert_eq!(Stack::parse_ip("255.255.255.255"), Some([255; 4]));
    for bad in ["", "10.0.2", "10.0.2.2.1", "256.0.0.1", "1.2.3.-4", "1..2.3", "a.b.c.d", "1.2.3.4 ", "1000.1.1.1"] {
        assert_eq!(Stack::parse_ip(bad), None, "{bad:?}");
    }
}

// DNS

fn name(s: &str) -> Vec<u8> {
    let mut v = Vec::new();
    for l in s.split('.') {
        v.push(l.len() as u8);
        v.extend(l.as_bytes());
    }
    v.push(0);
    v
}

/// Starts a lookup and returns its slot, the query's id and source port.
fn ask(s: &mut Stack, host: &str, now: u64) -> (u8, u16, u16, Vec<u8>) {
    let slot = s.lookup(host, now).unwrap();
    let out = sent(s, now);
    assert_eq!(out.len(), 1);
    let Out::Udp { dst_mac, dst, sport, dport, data, .. } = &out[0] else { panic!("{out:?}") };
    assert_eq!((*dst_mac, *dst, *dport), (DNS_MAC, DNS, 53));
    assert_eq!(&data[2..6], &[1, 0, 0, 1], "recursion desired, one question");
    assert_eq!(&data[12..data.len() - 4], &name(&host.to_ascii_lowercase())[..]);
    (slot, u16::from_be_bytes([data[0], data[1]]), *sport, data.clone())
}

/// A reply to `query` with `rcode` and these answer records.
fn reply(query: &[u8], rcode: u8, answers: usize, records: &[u8]) -> Vec<u8> {
    let mut m = query.to_vec();
    m[2] = 0x81;
    m[3] = 0x80 | rcode;
    m[6..8].copy_from_slice(&(answers as u16).to_be_bytes());
    m.extend(records);
    m
}

fn record(owner: &[u8], kind: u16, data: &[u8]) -> Vec<u8> {
    let mut r = owner.to_vec();
    r.extend(kind.to_be_bytes());
    r.extend([0, 1, 0, 0, 0x0e, 0x10]);
    r.extend((data.len() as u16).to_be_bytes());
    r.extend(data);
    r
}

fn answer_to(s: &mut Stack, port: u16, m: &[u8], now: u64) {
    s.receive(&udp_frame(DNS_MAC, DNS, 53, IP, port, m), now);
}

#[test]
fn dns_a_record() {
    let mut s = bound();
    let (slot, id, port, q) = ask(&mut s, "Example.COM", 100);
    assert_eq!(s.lookup_poll(slot, 150), Poll::Pending);
    let mut wrong = reply(&q, 0, 1, &record(&[0xc0, 12], 1, &[1, 2, 3, 4]));
    wrong[..2].copy_from_slice(&id.wrapping_add(1).to_be_bytes());
    answer_to(&mut s, port, &wrong, 150);
    assert_eq!(s.lookup_poll(slot, 150), Poll::Pending, "wrong id");
    answer_to(&mut s, port, &reply(&q, 0, 1, &record(&[0xc0, 12], 1, &[93, 184, 216, 34])), 160);
    assert_eq!(s.lookup_poll(slot, 170), Poll::Ready(Ok([93, 184, 216, 34].into())));
    // A dotted address needs no lookup.
    let slot = s.lookup("10.0.2.2", 200).unwrap();
    assert!(sent(&mut s, 200).is_empty());
    assert_eq!(s.lookup_poll(slot, 200), Poll::Ready(Ok(GW.into())));
}

#[test]
fn dns_cname_then_a() {
    let mut s = bound();
    let (slot, _, port, q) = ask(&mut s, "www.example.com", 0);
    // Another name's A (ignored), then the alias's A, then the CNAME from
    // www.example.com to cdn.example.com: the A's owner points into the
    // CNAME's data, which comes after it.
    let other = record(&name("other.org"), 1, &[6, 6, 6, 6]);
    let alias_at = q.len() + other.len() + 16 + 12;
    let a = record(&[0xc0, alias_at as u8], 1, &[1, 2, 3, 4]);
    assert_eq!(a.len(), 16);
    let cname = record(&[0xc0, 12], 5, &[3, b'c', b'd', b'n', 0xc0, 12 + 4]);
    let recs = [other, a, cname].concat();
    answer_to(&mut s, port, &reply(&q, 0, 3, &recs), 10);
    assert_eq!(s.lookup_poll(slot, 20), Poll::Ready(Ok([1, 2, 3, 4].into())));
}

#[test]
fn dns_name_error_is_not_found() {
    let mut s = bound();
    let (slot, _, port, q) = ask(&mut s, "nothing.invalid", 0);
    answer_to(&mut s, port, &reply(&q, 3, 0, &[]), 10);
    assert_eq!(s.lookup_poll(slot, 20), Poll::Ready(Err(Error::NotFound)));
    // No error, but no address either.
    let (slot, _, port, q) = ask(&mut s, "empty.example", 30);
    answer_to(&mut s, port, &reply(&q, 0, 1, &record(&[0xc0, 12], 16, b"\x03txt")), 40);
    assert_eq!(s.lookup_poll(slot, 50), Poll::Ready(Err(Error::NotFound)));
}

#[test]
fn dns_pointer_loop_is_not_found() {
    let mut s = bound();
    let mut cases: Vec<Box<dyn Fn(usize) -> Vec<u8>>> = Vec::new();
    // An owner name that points at itself.
    cases.push(Box::new(|at| record(&[0xc0, at as u8], 1, &[1, 2, 3, 4])));
    // Two names pointing at each other.
    cases.push(Box::new(|at| {
        let mut r = vec![0xc0, at as u8 + 2, 0xc0, at as u8];
        r.extend(record(&[0xc0, at as u8], 1, &[1, 2, 3, 4]));
        r
    }));
    // A pointer past the end.
    cases.push(Box::new(|_| record(&[0xc0, 0xff], 1, &[1, 2, 3, 4])));
    // A label past the end.
    cases.push(Box::new(|_| vec![40, b'a', b'b']));
    // Record data past the end.
    cases.push(Box::new(|_| {
        let mut r = record(&[0xc0, 12], 1, &[1, 2, 3, 4]);
        r.truncate(r.len() - 2);
        r
    }));
    // A CNAME that points at itself.
    cases.push(Box::new(|at| record(&[0xc0, 12], 5, &[0xc0, at as u8 + 12])));
    for (i, case) in cases.iter().enumerate() {
        let now = i as u64 * 10;
        let (slot, _, port, q) = ask(&mut s, "loop.example", now);
        answer_to(&mut s, port, &reply(&q, 0, 2, &case(q.len())), now + 1);
        assert_eq!(s.lookup_poll(slot, now + 2), Poll::Ready(Err(Error::NotFound)), "case {i}");
    }
}

#[test]
fn dns_retries_then_times_out() {
    let mut s = bound();
    let (slot, _, _, _) = ask(&mut s, "slow.example", 0);
    assert!(sent(&mut s, 999).is_empty());
    assert_eq!(sent(&mut s, 1000).len(), 1, "again after 1 s");
    assert_eq!(sent(&mut s, 2000).len(), 1);
    assert!(sent(&mut s, 2900).is_empty());
    assert_eq!(s.lookup_poll(slot, 2999), Poll::Pending);
    assert_eq!(s.lookup_poll(slot, 3000), Poll::Ready(Err(Error::TimedOut)));
}

#[test]
fn dns_slots_run_out() {
    let mut s = bound();
    for i in 0..dns::SLOTS {
        s.lookup(&format!("h{i}.example"), 0).unwrap();
    }
    assert_eq!(s.lookup("more.example", 0), Err(Error::Busy));
}

// TCP

const PORT: u16 = 8000;
const PEER_ISN: u32 = 0xffff_fff0; // wraps soon, on purpose

fn seg(lport: u16, seq: u32, ack: u32, flags: u8, window: u16, data: &[u8]) -> Vec<u8> {
    let h = TcpHead { sport: PORT, dport: lport, seq, ack, flags, window, mss: 0, scale: 0 };
    seg_head(&h, data)
}

fn seg_head(h: &TcpHead, data: &[u8]) -> Vec<u8> {
    let mut f = vec![0u8; FRAME];
    let at = wire::tcp_data_at(h);
    f[at..at + data.len()].copy_from_slice(data);
    let n = wire::put_tcp(&mut f, &Route { src_mac: GW_MAC, dst_mac: MAC, src: GW.into(), dst: IP.into() }, h, data.len());
    f.truncate(n);
    f
}

fn tcp_out(s: &mut Stack, now: u64) -> Vec<(TcpHead, Vec<u8>)> {
    sent(s, now)
        .into_iter()
        .map(|o| match o {
            Out::Tcp(h, d) => (h, d),
            o => panic!("not TCP: {o:?}"),
        })
        .collect()
}

/// A connection to the peer: the socket, our port, our next sequence
/// number and the peer's.
struct Conn {
    s: Socket,
    lport: u16,
    seq: u32,
    peer: u32,
}

/// A connection to a peer that does not scale windows.
fn open(st: &mut Stack, now: u64) -> Conn {
    open_scaled(st, now, 0)
}

/// A connection whose peer answers with a window scale of `scale` - 1.
fn open_scaled(st: &mut Stack, now: u64, scale: u8) -> Conn {
    let s = st.connect(GW, PORT, now).unwrap();
    let out = tcp_out(st, now);
    assert_eq!(out.len(), 1);
    let syn = out[0].0;
    assert_eq!((syn.flags, syn.dport, syn.mss, syn.window, syn.scale), (SYN, PORT, 1460, 65535, 4));
    assert!(syn.sport >= 49152);
    assert_eq!(st.connected(s, now), Poll::Pending);
    let synack = TcpHead {
        sport: PORT,
        dport: syn.sport,
        seq: PEER_ISN,
        ack: syn.seq.wrapping_add(1),
        flags: SYN | ACK,
        window: 65535,
        mss: 1460,
        scale,
    };
    st.receive(&seg_head(&synack, &[]), now + 1);
    let out = tcp_out(st, now + 1);
    assert_eq!(out.len(), 1);
    let ack = out[0].0;
    assert_eq!((ack.flags, ack.seq, ack.ack), (ACK, syn.seq.wrapping_add(1), PEER_ISN.wrapping_add(1)));
    assert_eq!(st.connected(s, now + 1), Poll::Ready(Ok(())));
    Conn { s, lport: syn.sport, seq: ack.seq, peer: ack.ack }
}

fn recv_all(st: &mut Stack, s: Socket, now: u64) -> Poll<Result<Vec<u8>, Error>> {
    let mut buf = [0u8; 70_000];
    match st.recv(s, &mut buf, now) {
        Poll::Ready(Ok(n)) => Poll::Ready(Ok(buf[..n].to_vec())),
        Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
        Poll::Pending => Poll::Pending,
    }
}

#[test]
fn tcp_handshake_data_and_close() {
    let mut st = bound();
    let c = open(&mut st, 0);
    assert_eq!(st.recv(c.s, &mut [0; 8], 2), Poll::Pending);
    assert_eq!(st.send(c.s, b"GET / HTTP/1.0\r\n\r\n", 2), Ok(18));
    let out = tcp_out(&mut st, 2);
    assert_eq!(out.len(), 1);
    assert_eq!((out[0].0.seq, out[0].0.flags), (c.seq, ACK | PSH));
    assert_eq!(out[0].1, b"GET / HTTP/1.0\r\n\r\n");
    let seq = c.seq.wrapping_add(18);
    // The peer answers in two segments (its sequence numbers wrap), then FIN.
    st.receive(&seg(c.lport, c.peer, seq, ACK, 65535, b"HTTP/1.0 200 OK\r\n"), 10);
    st.receive(&seg(c.lport, c.peer.wrapping_add(17), seq, ACK | PSH, 65535, b"hello"), 11);
    let out = tcp_out(&mut st, 11);
    assert_eq!(out.len(), 1, "one ACK covers both");
    assert_eq!(out[0].0.ack, c.peer.wrapping_add(22));
    assert_eq!(recv_all(&mut st, c.s, 12), Poll::Ready(Ok(b"HTTP/1.0 200 OK\r\nhello".to_vec())));
    st.receive(&seg(c.lport, c.peer.wrapping_add(22), seq, ACK | FIN, 65535, &[]), 13);
    let out = tcp_out(&mut st, 13);
    assert_eq!((out.len(), out[0].0.ack, out[0].0.flags), (1, c.peer.wrapping_add(23), ACK));
    assert_eq!(recv_all(&mut st, c.s, 14), Poll::Ready(Ok(vec![])), "end of stream");
    st.close(c.s, 15);
    let out = tcp_out(&mut st, 15);
    assert_eq!((out.len(), out[0].0.flags, out[0].0.seq), (1, ACK | FIN, seq));
    assert_eq!(st.send(c.s, b"x", 15), Err(Error::BadArgument), "closed sockets are gone");
    st.receive(&seg(c.lport, c.peer.wrapping_add(23), seq.wrapping_add(1), ACK, 65535, &[]), 20);
    assert!(tcp_out(&mut st, 20).is_empty());
    // TIME-WAIT is short: the slot is free a second later.
    tcp_out(&mut st, 1100);
    assert_eq!(st.connect(GW, PORT, 1100), Ok(c.s));
}

#[test]
fn tcp_close_sends_fin_after_data() {
    let mut st = bound();
    let c = open(&mut st, 0);
    assert_eq!(st.send(c.s, &[7; 3000], 2), Ok(3000));
    st.close(c.s, 2);
    let out = tcp_out(&mut st, 2);
    let sizes: Vec<_> = out.iter().map(|(h, d)| (h.flags & FIN != 0, d.len())).collect();
    assert_eq!(sizes, vec![(false, 1460), (false, 1460), (false, 80), (true, 0)]);
    assert_eq!(out[3].0.seq, c.seq.wrapping_add(3000));
    // The peer never answers: the slot goes after 10 s, with a RST.
    let mut last = Vec::new();
    for t in (100..=10_100).step_by(100) {
        last = tcp_out(&mut st, t);
        if last.iter().any(|(h, _)| h.flags & RST != 0) {
            break;
        }
    }
    assert!(last.iter().any(|(h, _)| h.flags & RST != 0));
    assert_eq!(st.connect(GW, PORT, 10_200), Ok(c.s));
}

#[test]
fn tcp_refused_by_rst() {
    let mut st = bound();
    let s = st.connect(GW, PORT, 0).unwrap();
    let syn = tcp_out(&mut st, 0)[0].0;
    st.receive(&seg(syn.sport, 0, syn.seq.wrapping_add(7), RST | ACK, 0, &[]), 5);
    assert_eq!(st.connected(s, 5), Poll::Pending, "a RST for another SYN");
    st.receive(&seg(syn.sport, 0, syn.seq.wrapping_add(1), RST | ACK, 0, &[]), 6);
    assert_eq!(st.connected(s, 6), Poll::Ready(Err(Error::Refused)));
    assert!(sent(&mut st, 5000).is_empty());
    st.close(s, 7);
    assert_eq!(st.connect(GW, PORT, 8), Ok(s));
}

#[test]
fn tcp_connect_times_out() {
    let mut st = bound();
    let s = st.connect(GW, PORT, 0).unwrap();
    let mut syns = Vec::new();
    for t in (0..=31_000).step_by(250) {
        for (h, _) in tcp_out(&mut st, t) {
            assert_eq!(h.flags, SYN);
            syns.push(t);
        }
        if t < 31_000 {
            assert_eq!(st.connected(s, t), Poll::Pending, "at {t}");
        }
    }
    assert_eq!(syns, vec![0, 1000, 3000, 7000, 15_000, 23_000]);
    assert_eq!(st.connected(s, 31_000), Poll::Ready(Err(Error::TimedOut)));
}

#[test]
fn tcp_connect_waits_for_arp() {
    let mut st = bound_no_arp();
    let s = st.connect(GW, PORT, 0).unwrap();
    let out = sent(&mut st, 0);
    assert!(matches!(out[..], [Out::Arp(_, Arp { op: 1, tpa: GW, .. })]));
    st.receive(&arp_frame(2, GW_MAC, GW, IP), 300);
    let out = tcp_out(&mut st, 300);
    assert_eq!(out[0].0.flags, SYN);
    assert_eq!(st.connected(s, 300), Poll::Pending);
}

#[test]
fn tcp_retransmits_lost_data() {
    let mut st = bound();
    let c = open(&mut st, 0);
    st.send(c.s, b"abc", 10).unwrap();
    let first = tcp_out(&mut st, 10);
    assert_eq!(first.len(), 1);
    assert!(tcp_out(&mut st, 1009).is_empty());
    let again = tcp_out(&mut st, 1010);
    assert_eq!(again, first, "the same segment after 1 s");
    assert!(tcp_out(&mut st, 3009).is_empty());
    assert_eq!(tcp_out(&mut st, 3010), first, "then after 2 s more");
    st.receive(&seg(c.lport, c.peer, c.seq.wrapping_add(3), ACK, 65535, &[]), 3100);
    assert!(tcp_out(&mut st, 20_000).is_empty());
    assert_eq!(st.connected(c.s, 20_000), Poll::Ready(Ok(())));
}

#[test]
fn tcp_gives_up_after_six_tries() {
    let mut st = bound();
    let c = open(&mut st, 0);
    st.send(c.s, b"abc", 0).unwrap();
    let mut sends = 0;
    for t in (0..40_000).step_by(500) {
        sends += tcp_out(&mut st, t).iter().filter(|(h, _)| h.flags & RST == 0).count();
    }
    assert_eq!(sends, 6);
    assert_eq!(st.send(c.s, b"x", 40_000), Err(Error::TimedOut));
    assert_eq!(st.recv(c.s, &mut [0; 4], 40_000), Poll::Ready(Err(Error::TimedOut)));
}

#[test]
fn tcp_out_of_order_is_kept_and_acked_again() {
    let mut st = bound();
    let c = open(&mut st, 0);
    st.receive(&seg(c.lport, c.peer.wrapping_add(5), c.seq, ACK, 65535, b"world"), 5);
    let out = tcp_out(&mut st, 5);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].0.ack, c.peer, "acknowledged again, unchanged");
    assert_eq!(st.recv(c.s, &mut [0; 16], 5), Poll::Pending);
    st.receive(&seg(c.lport, c.peer, c.seq, ACK, 65535, b"hello"), 6);
    assert_eq!(tcp_out(&mut st, 6)[0].0.ack, c.peer.wrapping_add(10), "the gap is filled");
    // A resend that overlaps what we have: only the new part is taken.
    st.receive(&seg(c.lport, c.peer.wrapping_add(8), c.seq, ACK, 65535, b"ld!!"), 7);
    assert_eq!(tcp_out(&mut st, 7)[0].0.ack, c.peer.wrapping_add(12));
    assert_eq!(recv_all(&mut st, c.s, 8), Poll::Ready(Ok(b"helloworld!!".to_vec())));
    // An old duplicate is acknowledged again too.
    st.receive(&seg(c.lport, c.peer, c.seq, ACK, 65535, b"hello"), 9);
    assert_eq!(tcp_out(&mut st, 9)[0].0.ack, c.peer.wrapping_add(12));
}

#[test]
fn tcp_a_lost_segment_gets_duplicate_acks_at_once() {
    let mut st = bound();
    let c = open(&mut st, 0);
    let part = |i: u32| seg(c.lport, c.peer.wrapping_add(1460 * i), c.seq, ACK, 65535, &[i as u8; 1460]);
    // The first of 41 is lost: one ACK per segment, up to what makes the
    // peer send it again.
    for i in 1..=2 {
        st.receive(&part(i), 5);
    }
    assert_eq!(tcp_out(&mut st, 5).len(), 2);
    for i in 3..=40 {
        st.receive(&part(i), 6);
    }
    let acks = tcp_out(&mut st, 6);
    assert_eq!(acks.len(), 4, "not one per segment: no flood");
    assert!(acks.iter().all(|(h, d)| h.ack == c.peer && h.window == 65535 && d.is_empty()));
    // It comes: everything after it was kept, and one ACK says so.
    st.receive(&part(0), 7);
    let acks = tcp_out(&mut st, 7);
    assert_eq!((acks.len(), acks[0].0.ack), (1, c.peer.wrapping_add(41 * 1460)));
    let Poll::Ready(Ok(got)) = recv_all(&mut st, c.s, 8) else { panic!("no data") };
    assert_eq!(got.len(), 41 * 1460);
    assert!(got.iter().enumerate().all(|(k, &b)| b as usize == k / 1460));
}

/// Segments of a stream in a random order, some twice, some overlapping,
/// some reaching past the window: every byte arrives once, in its place.
#[test]
fn tcp_any_order_gives_the_same_stream() {
    let mut rng = Rng(9);
    for _ in 0..30 {
        let mut st = bound();
        let c = open_scaled(&mut st, 0, 1);
        let total = 400_000;
        let byte = |k: usize| (k * 7 % 251) as u8;
        let (mut got, mut now) = (0, 10);
        let mut buf = vec![0u8; 50_000];
        while got < total {
            now += 1;
            // The peer sends around the first byte it has no ACK for.
            let acked = tcp_out(&mut st, now).last().map_or(got, |(h, _)| h.ack.wrapping_sub(c.peer) as usize);
            for _ in 0..20 {
                let from = (acked + rng.below(20) * 700).saturating_sub(rng.below(3) * 500).min(total - 1);
                let len = (1 + rng.below(1460)).min(total - from);
                let data: Vec<u8> = (from..from + len).map(byte).collect();
                st.receive(&seg(c.lport, c.peer.wrapping_add(from as u32), c.seq, ACK, 65535, &data), now);
            }
            if rng.below(20) == 0 {
                if let Poll::Ready(r) = st.recv(c.s, &mut buf, now) {
                    let n = r.unwrap();
                    assert!((got..got + n).all(|k| buf[k - got] == byte(k)), "from {got}");
                    got += n;
                }
            }
        }
        assert_eq!(got, total);
    }
}

/// More gaps than jinxed keeps ranges for, and a FIN past a gap.
#[test]
fn tcp_gaps_past_the_ranges_and_a_fin_are_sent_again() {
    let mut st = bound();
    let c = open(&mut st, 0);
    let one = |i: u32, flags: u8| seg(c.lport, c.peer.wrapping_add(i), c.seq, flags, 65535, &[b'a' + i as u8]);
    for i in [1, 3, 5, 7, 9] {
        st.receive(&one(i, ACK), 5);
    }
    st.receive(&one(2, ACK), 5); // joins 1 and 3
    st.receive(&one(11, ACK | FIN), 5); // its byte is kept, not its FIN
    for (i, ack) in [(0, 4), (4, 6), (6, 8), (8, 9), (9, 10), (10, 12)] {
        st.receive(&one(i, ACK), 6);
        assert_eq!(tcp_out(&mut st, 6).last().unwrap().0.ack, c.peer.wrapping_add(ack), "after {i}");
    }
    assert_eq!(recv_all(&mut st, c.s, 7), Poll::Ready(Ok(b"abcdefghijkl".to_vec())));
    assert_eq!(st.recv(c.s, &mut [0; 4], 7), Poll::Pending, "not the end yet");
    st.receive(&one(11, ACK | FIN), 8);
    assert_eq!(st.recv(c.s, &mut [0; 4], 8), Poll::Ready(Ok(0)));
}

#[test]
fn tcp_windows_are_scaled_if_both_sides_do() {
    let mut st = bound();
    let c = open_scaled(&mut st, 0, 8); // the peer's windows count for 128
    st.receive(&seg(c.lport, c.peer, c.seq, ACK, 3, &[1; 1000]), 5);
    let out = tcp_out(&mut st, 5);
    assert_eq!(out[0].0.window, ((256 * 1024 - 1000) >> 3) as u16, "all the free room, in units of 8");
    st.send(c.s, &[2; 1000], 6).unwrap();
    assert_eq!(tcp_out(&mut st, 6)[0].1.len(), 3 * 128, "no more than the peer's window");
    // Fill the ring, read half of it: the peer hears of the room at once.
    let mut seq = c.peer.wrapping_add(1000);
    for _ in 0..200 {
        st.receive(&seg(c.lport, seq, c.seq, ACK, 3, &[1; 1460]), 7);
        if let Some((h, _)) = tcp_out(&mut st, 7).last() {
            seq = h.ack;
        }
    }
    assert_eq!(seq, c.peer.wrapping_add(256 * 1024));
    let mut half = vec![0u8; 128 * 1024];
    assert_eq!(st.recv(c.s, &mut half, 8), Poll::Ready(Ok(128 * 1024)));
    assert_eq!(tcp_out(&mut st, 8)[0].0.window, (128 * 1024 >> 3) as u16);
}

#[test]
fn tcp_window_closes_when_buffer_full() {
    let mut st = bound();
    let c = open(&mut st, 0);
    let mut seq = c.peer;
    let mut last = None;
    for i in 0..181 {
        st.receive(&seg(c.lport, seq, c.seq, ACK, 65535, &[i as u8; 1460]), 10);
        for (h, _) in tcp_out(&mut st, 10) {
            last = Some(h);
        }
        seq = seq.wrapping_add(1460);
    }
    let h = last.unwrap();
    assert_eq!((h.ack, h.window), (c.peer.wrapping_add(256 * 1024), 0));
    // Nothing else breaks: data still goes out.
    st.send(c.s, b"more", 20).unwrap();
    let out = tcp_out(&mut st, 20);
    assert_eq!((out.len(), out[0].1.as_slice(), out[0].0.window), (1, &b"more"[..], 0));
    // Reading opens the window again, and the peer is told.
    let mut buf = [0u8; 4096];
    assert_eq!(st.recv(c.s, &mut buf, 30), Poll::Ready(Ok(4096)));
    let out = tcp_out(&mut st, 30);
    assert_eq!((out.len(), out[0].0.window), (1, 4096));
    assert_eq!(buf[0], 0);
    assert_eq!(buf[1460], 1);
}

#[test]
fn tcp_blind_rst_is_ignored() {
    let mut st = bound();
    let c = open(&mut st, 0);
    for off in [1u32, 100, 70_000, 0x8000_0000] {
        st.receive(&seg(c.lport, c.peer.wrapping_add(off), c.seq, RST, 0, &[]), 5);
        st.receive(&seg(c.lport, c.peer.wrapping_sub(off), c.seq, RST | ACK, 0, &[]), 5);
    }
    // Data from outside the window is ignored too (and acknowledged again).
    st.receive(&seg(c.lport, c.peer.wrapping_add(1_000_000), c.seq, ACK, 0, b"junk"), 5);
    tcp_out(&mut st, 5);
    assert_eq!(st.connected(c.s, 6), Poll::Ready(Ok(())));
    assert_eq!(st.send(c.s, b"still here", 6), Ok(10));
    assert_eq!(tcp_out(&mut st, 6)[0].1, b"still here");
    assert_eq!(st.recv(c.s, &mut [0; 4], 6), Poll::Pending);
    st.receive(&seg(c.lport, c.peer, c.seq, RST, 0, &[]), 7);
    assert_eq!(st.recv(c.s, &mut [0; 4], 8), Poll::Ready(Err(Error::Closed)));
}

#[test]
fn tcp_abort_sends_rst_and_frees_the_slot() {
    let mut st = bound();
    let c = open(&mut st, 0);
    st.abort(c.s);
    let out = tcp_out(&mut st, 5);
    assert_eq!(out.len(), 1);
    assert_eq!((out[0].0.flags, out[0].0.seq, out[0].0.dport), (RST | ACK, c.seq, PORT));
    assert_eq!(st.recv(c.s, &mut [0; 4], 5), Poll::Ready(Err(Error::BadArgument)));
    // As many sockets as slots with buffers.
    assert!(!st.needs_buffer());
    let socks: Vec<_> = (0..4).map(|_| st.connect(GW, PORT, 10).unwrap()).collect();
    assert!(st.needs_buffer());
    assert_eq!(st.connect(GW, PORT, 10), Err(Error::Busy));
    give(&mut st, tcp::SOCKETS);
    let more: Vec<_> = (4..tcp::SOCKETS).map(|_| st.connect(GW, PORT, 10).unwrap()).collect();
    assert!(!st.needs_buffer());
    assert_eq!(st.connect(GW, PORT, 10), Err(Error::Busy));
    let socks: Vec<_> = socks.into_iter().chain(more).collect();
    let ports: std::collections::HashSet<_> = tcp_out(&mut st, 10).iter().map(|(h, _)| h.sport).collect();
    assert_eq!(ports.len(), tcp::SOCKETS, "each its own port");
    st.abort(socks[2]);
    assert_eq!(st.connect(GW, PORT, 11), Ok(socks[2]));
}

// Hostile frames

/// Recomputes the IP header checksum of a frame.
fn fix_ip(f: &mut [u8]) {
    let hl = (f[14] & 15) as usize * 4;
    f[24..26].fill(0);
    let ck = wire::fold(wire::sum(0, &f[14..14 + hl.min(f.len() - 14)]));
    f[24..26].copy_from_slice(&ck.to_be_bytes());
}

/// Recomputes the TCP checksum of a frame with a 20-byte IP header.
fn fix_tcp(f: &mut [u8]) {
    let total = u16::from_be_bytes([f[16], f[17]]) as usize;
    let end = (14 + total).min(f.len());
    f[50..52].fill(0);
    let src: Ip = f[26..30].try_into().unwrap();
    let dst: Ip = f[30..34].try_into().unwrap();
    let ck = wire::fold(wire::sum(wire::pseudo(src.into(), dst.into(), wire::TCP, end - 34), &f[34..end]));
    f[50..52].copy_from_slice(&ck.to_be_bytes());
}

#[test]
fn short_and_lying_frames_are_dropped() {
    let mut st = bound();
    let c = open(&mut st, 0);
    let (slot, _, port, q) = ask(&mut st, "lies.example", 0);
    let good = [
        echo(8, 1, 1, IP, b"ping"),
        seg(c.lport, c.peer, c.seq, ACK | PSH, 65535, b"data"),
        udp_frame(DNS_MAC, DNS, 53, IP, port, &reply(&q, 0, 1, &record(&[0xc0, 12], 1, &[1, 2, 3, 4]))),
    ];
    let mut bad = Vec::new();
    for f in &good {
        for n in 0..f.len() {
            bad.push(f[..n].to_vec());
        }
        let mut longer = f.clone();
        longer[17] += 1; // IP total length one more than the frame
        fix_ip(&mut longer);
        bad.push(longer);
        let mut ck = f.clone();
        ck[24] ^= 1; // bad IP header checksum
        bad.push(ck);
        let mut ihl = f.clone();
        ihl[14] = 0x44; // header length 16
        fix_ip(&mut ihl);
        bad.push(ihl);
        let mut frag = f.clone();
        frag[20] = 0x20; // more fragments
        fix_ip(&mut frag);
        bad.push(frag);
        let mut last_frag = f.clone();
        last_frag[21] = 0x10; // an offset
        fix_ip(&mut last_frag);
        bad.push(last_frag);
        let mut l4 = f.clone();
        let n = l4.len();
        l4[n - 1] ^= 0x55; // bad TCP/UDP/ICMP checksum
        bad.push(l4);
    }
    // A TCP data offset beyond the segment, with a good checksum.
    for off in [0u8, 1, 4, 7, 15] {
        let mut f = good[1].clone();
        f[46] = off << 4;
        fix_tcp(&mut f);
        bad.push(f);
    }
    // A UDP length beyond the datagram.
    let mut f = good[2].clone();
    f[38..40].copy_from_slice(&2000u16.to_be_bytes());
    bad.push(f);
    // A UDP length below the header's.
    let mut f = good[2].clone();
    f[38..40].copy_from_slice(&4u16.to_be_bytes());
    f[40..42].fill(0);
    bad.push(f);
    for f in &bad {
        st.receive(f, 10);
        assert!(drain(&mut st, 10).is_empty(), "answered {f:?}");
    }
    assert_eq!(st.recv(c.s, &mut [0; 8], 10), Poll::Pending);
    assert_eq!(st.lookup_poll(slot, 10), Poll::Pending);
    // The good frames still work after all that.
    for f in &good {
        st.receive(f, 20);
    }
    assert_eq!(st.recv(c.s, &mut [0; 8], 20), Poll::Ready(Ok(4)));
    assert_eq!(st.lookup_poll(slot, 20), Poll::Ready(Ok([1, 2, 3, 4].into())));
    assert_eq!(drain(&mut st, 20).len(), 2, "an echo reply and an ACK");
}

// Checksums

#[test]
fn ip_header_checksum_of_a_known_packet() {
    let mut h = [
        0x45, 0x00, 0x00, 0x73, 0x00, 0x00, 0x40, 0x00, 0x40, 0x11, 0xb8, 0x61, 0xc0, 0xa8, 0x00, 0x01, 0xc0, 0xa8,
        0x00, 0xc7,
    ];
    assert_eq!(wire::fold(wire::sum(0, &h)), 0);
    h[10..12].fill(0);
    assert_eq!(wire::fold(wire::sum(0, &h)), 0xb861);
    // put_ip writes the same header.
    let mut f = [0u8; FRAME];
    let r = Route { src_mac: MAC, dst_mac: GW_MAC, src: [192, 168, 0, 1].into(), dst: [192, 168, 0, 199].into() };
    wire::put_ip(&mut f, &r, wire::UDP, 0x73 - 20);
    h[10..12].copy_from_slice(&[0xb8, 0x61]);
    assert_eq!(&f[14..34], &h);
}

#[test]
fn udp_and_tcp_checksums_of_known_packets() {
    // Checksums worked out independently (Python) for these segments.
    let r = Route { src_mac: MAC, dst_mac: GW_MAC, src: [192, 168, 0, 1].into(), dst: [192, 168, 0, 199].into() };
    let mut f = [0u8; FRAME];
    f[wire::UDP_DATA..wire::UDP_DATA + 5].copy_from_slice(b"jiro!");
    wire::put_udp(&mut f, &r, 1024, 53, 5);
    assert_eq!(&f[40..42], &[0x7b, 0xad]);
    let h = TcpHead { sport: 49152, dport: 80, seq: 0x0102_0304, ack: 0, flags: SYN, window: 65535, mss: 1460, scale: 0 };
    let n = wire::put_tcp(&mut f, &r, &h, 0);
    assert_eq!(n, 58);
    assert_eq!(&f[50..52], &[0x51, 0xb7]);
    let e = wire::eth(&f[..n]).unwrap();
    let t = wire::tcp(&wire::ipv4(e.data).unwrap()).unwrap();
    assert_eq!(t.h, h);
}

// Initialisation and fuzzing

#[test]
fn init_on_zeroed_memory_and_new() {
    unsafe {
        let p = alloc_zeroed(Layout::new::<Stack>()) as *mut Stack;
        (*p).init(MAC, seed(7));
        let mut s = Box::from_raw(p);
        assert_eq!(sent(&mut s, 0).len(), 1, "a discover");
        s.init(MAC, seed(8));
        assert_eq!(sent(&mut s, 0).len(), 1, "a discover again");
    }
    let t = std::thread::Builder::new().stack_size(16 << 20).spawn(|| {
        let mut s = Stack::new(MAC, seed(1));
        sent(&mut s, 0).len()
    });
    assert_eq!(t.unwrap().join().unwrap(), 1);
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

#[test]
fn hostile_frames_never_panic() {
    let mut rng = Rng(0x1234_5678_9abc_def1);
    let mut st = bound();
    let mut c = open(&mut st, 0);
    let mut now = 10;
    let (mut slot, _, mut port, mut q) = ask(&mut st, "fuzz.example", now);
    for i in 0..6000 {
        now += rng.below(40) as u64;
        let mut f = match rng.below(7) {
            0 => {
                let mut f = vec![0u8; rng.below(1600)];
                f.iter_mut().for_each(|b| *b = rng.next() as u8);
                f
            }
            1 => arp_frame(1 + rng.below(3) as u16, HOST_MAC, [10, 0, 2, 16 + rng.below(200) as u8], IP),
            2 | 3 => {
                // A DNS reply with random bytes in it, and good checksums.
                let mut m = reply(&q, 0, 2, &record(&[0xc0, 12], 5, &[0xc0, 12]));
                m.extend(record(&[0xc0, 12], 1, &[1, 2, 3, 4]));
                for _ in 0..1 + rng.below(4) {
                    let k = 2 + rng.below(m.len() - 2);
                    m[k] = rng.next() as u8;
                }
                m.truncate(rng.below(m.len() + 1).max(2));
                udp_frame(DNS_MAC, DNS, 53, IP, port, &m)
            }
            4 | 5 => {
                // A TCP segment with random fields, and a good checksum.
                let flags = rng.next() as u8 & 0x3f;
                let near = |r: &mut Rng, x: u32| x.wrapping_add(r.below(200_000) as u32).wrapping_sub(100_000);
                let (seq, ack) = (near(&mut rng, c.peer), near(&mut rng, c.seq));
                let data = vec![rng.next() as u8; rng.below(1460)];
                let mut f = seg(c.lport, seq, ack, flags, rng.next() as u16, &data);
                if rng.below(4) == 0 {
                    f[46] = (rng.next() as u8) & 0xf0;
                    fix_tcp(&mut f);
                }
                f
            }
            _ => {
                let mut f = dhcp_msg(rng.next() as u32, 2);
                let k = rng.below(f.len());
                f[k] = rng.next() as u8;
                f
            }
        };
        if rng.below(5) == 0 && !f.is_empty() {
            let k = rng.below(f.len());
            f[k] ^= 1 << rng.below(8);
        }
        st.receive(&f, now);
        assert!(drain(&mut st, now).len() < 60, "frame {i}");
        let mut buf = [0u8; 512];
        let _ = st.recv(c.s, &mut buf, now);
        let _ = st.send(c.s, &buf[..rng.below(512)], now);
        // The ARP flood may have pushed these two out of the cache.
        st.receive(&arp_frame(2, GW_MAC, GW, IP), now);
        st.receive(&arp_frame(2, DNS_MAC, DNS, IP), now);
        if let Poll::Ready(_) = st.lookup_poll(slot, now) {
            drain(&mut st, now);
            (slot, _, port, q) = ask(&mut st, "fuzz.example", now);
        }
        if let Poll::Ready(Err(_)) = st.connected(c.s, now) {
            st.close(c.s, now);
            drain(&mut st, now);
            c = open(&mut st, now);
        }
    }
}

#[test]
fn hostile_dhcp_never_panics() {
    let mut rng = Rng(0x0dd_ba11);
    let mut st = stack();
    for i in 0..3000u64 {
        let out = sent(&mut st, i * 3000);
        let Some(o) = out.first() else { continue };
        let (_, xid, _) = dhcp_sent(o);
        let mut f = dhcp_msg(xid, [2, 5, 6][rng.below(3)]);
        for _ in 0..1 + rng.below(3) {
            let k = wire::UDP_DATA + 236 + rng.below(f.len() - wire::UDP_DATA - 236);
            f[k] = rng.next() as u8;
        }
        let cut = wire::UDP_DATA + 236 + rng.below(f.len() - wire::UDP_DATA - 236);
        let f = udp_frame(GW_MAC, GW, 67, [255; 4], 68, &f[wire::UDP_DATA..cut]);
        st.receive(&f, i * 3000 + 1);
        assert!(drain(&mut st, i * 3000 + 1).len() <= 1);
        if st.config().is_some() {
            st.init(MAC, seed(i));
        }
    }
}

// From the security review of M14.

#[test]
fn many_unknown_neighbours_do_not_make_transmit_loop() {
    // 4 pings, 4 connections and a lookup: 9 addresses to ask ARP for, one
    // more than the cache holds.
    let mut s = bound_no_arp();
    for i in 0..4 {
        s.ping([10, 0, 2, 20 + i], 100).unwrap();
        s.connect([10, 0, 2, 30 + i], PORT, 100).unwrap();
    }
    s.lookup("example.com", 100).unwrap();
    let first = drain(&mut s, 100);
    assert!(first.len() <= 9, "{} frames", first.len());
    let again = drain(&mut s, 1100);
    assert!(again.len() <= 9, "{} frames a second later", again.len());
}

#[test]
fn arp_does_not_learn_our_own_address_or_a_zero_mac() {
    let mut s = bound_no_arp();
    s.receive(&arp_frame(2, [0; 6], GW, IP), 10);
    s.ping(GW, 20).unwrap();
    let out = sent(&mut s, 20);
    assert!(matches!(out[0], Out::Arp(..)), "the zero MAC was not learnt: {out:?}");
    s.receive(&arp_frame(1, HOST_MAC, IP, GW), 30);
    assert!(sent(&mut s, 30).is_empty(), "no reply to someone claiming our address");
}

#[test]
fn abandoned_lookups_and_pings_are_freed() {
    let mut s = bound();
    for i in 0..dns::SLOTS {
        s.lookup(&format!("h{i}.example"), 0).unwrap();
    }
    while s.ping(GW, 0).is_ok() {}
    assert_eq!(s.lookup("more.example", 1000), Err(Error::Busy));
    drain(&mut s, 31_000);
    assert!(s.lookup("more.example", 31_000).is_ok(), "lookups nobody asked about for 30 s are freed");
    assert!(s.ping(GW, 31_000).is_ok(), "so are pings");
}

#[test]
fn a_tiny_peer_mss_is_raised() {
    let mut st = bound();
    let s = st.connect(GW, PORT, 0).unwrap();
    let syn = tcp_out(&mut st, 0)[0].0;
    let synack = TcpHead { sport: PORT, dport: syn.sport, seq: PEER_ISN, ack: syn.seq.wrapping_add(1), flags: SYN | ACK, window: 65535, mss: 1, scale: 0 };
    st.receive(&seg_head(&synack, &[]), 1);
    tcp_out(&mut st, 1);
    assert_eq!(st.send(s, &[7u8; 4000], 2), Ok(4000));
    let out = tcp_out(&mut st, 2);
    assert!(out.len() <= 8, "{} segments for 4000 bytes", out.len());
    assert!(out.iter().all(|(_, d)| d.len() >= 536 || d.len() == 4000 % 536));
}

#[test]
fn rogue_dhcp_values_are_not_used() {
    let mut s = stack();
    let (_, xid, _) = dhcp_sent(&sent(&mut s, 0)[0]);
    s.receive(&dhcp_msg_with(xid, 2, [255; 4], GW, DNS), 5);
    assert!(sent(&mut s, 5).iter().all(|o| dhcp_sent(o).0 == 1), "a broadcast address is not offered to us");
    s.receive(&dhcp_msg_with(xid, 2, IP, [255; 4], [127, 0, 0, 1]), 2005);
    sent(&mut s, 2005);
    s.receive(&dhcp_msg_with(xid, 5, IP, [255; 4], [127, 0, 0, 1]), 2010);
    let c = s.config().expect("bound");
    assert_eq!((c.ip, c.gateway, c.dns), (IP, [0; 4], [0; 4]));
    assert_eq!(s.lookup("example.com", 2020), Err(Error::NoNetwork));
}

#[test]
fn ports_and_ids_do_not_follow_each_other() {
    let mut s = bound();
    let mut ports = Vec::new();
    for _ in 0..4 {
        let c = s.connect(GW, PORT, 0).unwrap();
        ports.push(tcp_out(&mut s, 0)[0].0.sport);
        s.abort(c);
        drain(&mut s, 0);
    }
    assert!(ports.windows(2).any(|w| w[1] != w[0].wrapping_add(1)), "{ports:?}");
}

// Programs' TCP: what they ask about a connection, peeking, half-close.

#[test]
fn tcp_info_peek_and_shutdown() {
    let mut st = bound();
    let s = st.connect(GW, PORT, 0).unwrap();
    let i = st.info(s).unwrap();
    assert_eq!((i.state, i.unread, i.room, i.remote), (Poll::Pending, 0, 0, (GW.into(), PORT)));
    drain(&mut st, 0);
    st.abort(s);
    drain(&mut st, 0);
    let c = open(&mut st, 0);
    let i = st.info(c.s).unwrap();
    assert_eq!((i.state, i.room, i.local, i.peer_done), (Poll::Ready(Ok(())), tcp::SND_SIZE, (IP.into(), c.lport), false));
    st.receive(&seg(c.lport, c.peer, c.seq, ACK | PSH, 65535, b"abcdef"), 2);
    let mut b = [0u8; 4];
    assert_eq!(st.peek(c.s, &mut b), 4);
    assert_eq!(&b, b"abcd");
    assert_eq!(st.info(c.s).unwrap().unread, 6, "peeking takes nothing");
    assert_eq!(recv_all(&mut st, c.s, 3), Poll::Ready(Ok(b"abcdef".to_vec())));
    // Shutting the sending side: the data, then a FIN; bytes still come in.
    assert_eq!(st.send(c.s, b"bye", 4), Ok(3));
    st.shutdown(c.s);
    assert_eq!(st.send(c.s, b"more", 4), Err(Error::Closed));
    assert_eq!(st.info(c.s).unwrap().room, 0);
    let out = tcp_out(&mut st, 4);
    let flags: Vec<_> = out.iter().map(|(h, d)| (h.flags, d.len())).collect();
    assert_eq!(flags, [(ACK | PSH, 3), (ACK | FIN, 0)]);
    st.receive(&seg(c.lport, c.peer.wrapping_add(6), c.seq.wrapping_add(4), ACK | PSH, 65535, b"late"), 5);
    assert_eq!(recv_all(&mut st, c.s, 6), Poll::Ready(Ok(b"late".to_vec())));
    st.receive(&seg(c.lport, c.peer.wrapping_add(10), c.seq.wrapping_add(4), ACK | FIN, 65535, &[]), 7);
    assert!(st.info(c.s).unwrap().peer_done);
    assert_eq!(recv_all(&mut st, c.s, 8), Poll::Ready(Ok(vec![])));
}

#[test]
fn tcp_info_tells_a_reset() {
    let mut st = bound();
    let c = open(&mut st, 0);
    st.receive(&seg(c.lport, c.peer, c.seq, RST, 0, &[]), 5);
    assert_eq!(st.info(c.s).unwrap().state, Poll::Ready(Err(Error::Closed)));
}

// Programs' UDP

#[test]
fn udp_ports_send_and_receive() {
    let mut st = bound();
    assert_eq!(st.udp_send(5000, DNS, 53, b"q", 0), Err(Error::BadArgument), "a port nobody holds");
    let p = st.udp_open(0).unwrap();
    assert!(p >= 49152);
    assert_eq!(st.udp_open(p), Err(Error::Busy));
    assert_eq!(st.udp_open(68), Err(Error::Busy), "DHCP's port");
    assert_eq!(st.udp_open(5353), Ok(5353));
    st.udp_send(p, DNS, 53, b"query one", 20).unwrap();
    st.udp_send(p, GW, 7, b"echo", 20).unwrap();
    st.udp_send(p, DNS, 53, b"query two", 20).unwrap();
    let out = sent(&mut st, 20);
    let got: Vec<_> = out
        .iter()
        .map(|o| match o {
            Out::Udp { dst_mac, src, dst, sport, dport, data } => {
                assert_eq!((*src, *sport), (IP, p));
                (*dst_mac, *dst, *dport, data.clone())
            }
            o => panic!("not UDP: {o:?}"),
        })
        .collect();
    assert_eq!(
        got,
        [(DNS_MAC, DNS, 53, b"query one".to_vec()), (GW_MAC, GW, 7, b"echo".to_vec()), (DNS_MAC, DNS, 53, b"query two".to_vec())]
    );
    // Datagrams for the port are kept, in order; others are not.
    st.receive(&udp_frame(DNS_MAC, DNS, 53, IP, p, b"answer"), 30);
    st.receive(&udp_frame(GW_MAC, GW, 7, IP, p, b"echo back"), 31);
    st.receive(&udp_frame(GW_MAC, GW, 7, IP, 4444, b"nobody"), 32);
    let mut b = [0u8; 4];
    assert_eq!(st.udp_take(&mut b), Some(Received { lport: p, dst: IP.into(), src: DNS.into(), sport: 53, len: 6, asked: true }));
    assert_eq!(&b, b"answ", "cut to the buffer");
    let mut b = [0u8; 64];
    assert_eq!(st.udp_take(&mut b), Some(Received { lport: p, dst: IP.into(), src: GW.into(), sport: 7, len: 9, asked: true }));
    assert_eq!(st.udp_take(&mut b), None);
    // Closed: nothing more is kept for it, and the port is free again.
    st.receive(&udp_frame(GW_MAC, GW, 7, IP, p, b"late"), 33);
    st.udp_close(p);
    assert_eq!(st.udp_take(&mut b), None);
    assert_eq!(st.udp_open(p), Ok(p));
}

#[test]
fn udp_waits_for_arp_and_refuses_what_it_cannot_send() {
    let mut st = bound_no_arp();
    let p = st.udp_open(0).unwrap();
    assert_eq!(st.udp_send(p, HOST, 9, &[0; UDP_MAX + 1], 0), Err(Error::BadArgument));
    assert_eq!(st.udp_send(p, [127, 0, 0, 1], 9, b"x", 0), Err(Error::BadArgument));
    assert_eq!(st.udp_send(p, IP, 9, b"x", 0), Err(Error::BadArgument), "ourselves: the kernel loops it back");
    st.udp_send(p, HOST, 9, &[1; UDP_MAX], 100).unwrap();
    let out = sent(&mut st, 100);
    assert!(matches!(out[..], [Out::Arp(..)]), "{out:?}");
    st.receive(&arp_frame(2, HOST_MAC, HOST, IP), 110);
    let out = sent(&mut st, 110);
    assert!(matches!(&out[..], [Out::Udp { dport: 9, data, .. }] if data.len() == UDP_MAX), "{out:?}");
    // Nobody answers ARP: dropped after 3 s, and the queue has room again.
    for _ in 0..8 {
        st.udp_send(p, [10, 0, 2, 99], 9, b"x", 200).unwrap();
    }
    assert!(!st.udp_room());
    assert_eq!(st.udp_send(p, [10, 0, 2, 99], 9, b"x", 200), Err(Error::Busy));
    drain(&mut st, 3200);
    assert!(st.udp_room());
}

#[test]
fn the_stack_is_small_now_that_rings_are_outside() {
    assert!(std::mem::size_of::<Stack>() < 76 << 10, "{} bytes", std::mem::size_of::<Stack>());
}

#[test]
fn udp_ports_run_out_and_are_not_reused_by_tcp() {
    let mut st = bound();
    let ports: Vec<_> = (0..udp::PORTS).map(|_| st.udp_open(0).unwrap()).collect();
    assert_eq!(st.udp_open(0), Err(Error::Busy));
    let c = open(&mut st, 0);
    assert!(!ports.contains(&c.lport));
}

/// The answer of the time server at `src`:`sport` to `q`, with `time`
/// (NTP seconds) in it.
fn time_answer(src: Ip, sport: u16, port: u16, q: &[u8], first: u8, stratum: u8, time: u32) -> Vec<u8> {
    let mut m = vec![0u8; 48];
    (m[0], m[1]) = (first, stratum);
    m[24..32].copy_from_slice(&q[40..48]);
    m[40..44].copy_from_slice(&time.to_be_bytes());
    udp_frame(GW_MAC, src, sport, IP, port, &m)
}

/// What the client makes of the datagrams that came.
fn time_taken(c: &mut ntp::Client, st: &mut Stack, choice: &ntp::Choice, now: u64) -> Option<i64> {
    let mut b = [0u8; UDP_MAX];
    let r = st.udp_take(&mut b).unwrap();
    let (ours, t) = c.answer(choice, st, &r, &b[..r.len], now);
    assert!(ours);
    t
}

#[test]
fn the_time_comes_from_the_server_asked_only() {
    let choice = ntp::Choice::parse(b"clock 1\nserver 10.0.2.9 1123\n");
    let mut c = ntp::Client::new();
    let mut st = stack();
    c.step(&choice, &mut st, 0); // no address yet: nothing is asked
    let mut st = bound();
    st.set_wall(false); // its own look at what comes
    st.receive(&arp_frame(2, HOST_MAC, HOST, IP), 10);
    c.step(&choice, &mut st, 20);
    c.step(&choice, &mut st, 20);
    let out = sent(&mut st, 20);
    let [Out::Udp { dst, sport, dport, data, .. }] = &out[..] else { panic!("{out:?}") };
    assert_eq!((*dst, *dport, data.len(), data[0]), (HOST, 1123, 48, 0x23));
    assert!(data[1..40].iter().all(|&b| b == 0) && data[40..48] != [0; 8]);
    let now = 3_989_800_000; // 2026
    let mut wrong = data.clone();
    wrong[47] ^= 1;
    for bad in [
        time_answer(GW, 1123, *sport, data, 0x24, 2, now),
        time_answer(HOST, 123, *sport, data, 0x24, 2, now),
        time_answer(HOST, 1123, *sport, &wrong, 0x24, 2, now),
        time_answer(HOST, 1123, *sport, data, 0x23, 2, now),
        time_answer(HOST, 1123, *sport, data, 0xe4, 2, now),
        time_answer(HOST, 1123, *sport, data, 0x24, 0, now),
        time_answer(HOST, 1123, *sport, data, 0x24, 16, now),
        time_answer(HOST, 1123, *sport, data, 0x24, 2, 0),
        udp_frame(HOST_MAC, HOST, 1123, IP, *sport, &[0x24; 47]),
        udp_frame(HOST_MAC, HOST, 1123, IP, *sport, &[]),
    ] {
        st.receive(&bad, 30);
        assert_eq!(time_taken(&mut c, &mut st, &choice, 30), None);
    }
    st.receive(&time_answer(HOST, 1123, *sport, data, 0x24, 2, now), 40);
    assert_eq!(time_taken(&mut c, &mut st, &choice, 40), Some(1_780_811_200));
    // Its port is closed, and it asks again a day later.
    assert!(!st.udp_uses(*sport));
    c.step(&choice, &mut st, 40 + 86_399_000);
    assert!(sent(&mut st, 40).is_empty());
}

#[test]
fn the_time_is_asked_later_and_later() {
    let mut choice = ntp::Choice::parse(b"clock 1\nserver 10.0.2.9\n");
    let mut c = ntp::Client::new();
    let mut st = bound_no_arp();
    let mut asked = Vec::new();
    for s in 0..20_000u64 {
        let now = 1000 * s;
        st.receive(&arp_frame(2, HOST_MAC, HOST, IP), now);
        c.step(&choice, &mut st, now);
        for o in sent(&mut st, now) {
            if matches!(o, Out::Udp { dport: 123, .. }) {
                asked.push(s);
            }
        }
    }
    let waits: Vec<u64> = asked.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(waits[0] < 30 && waits.windows(2).all(|w| w[1] >= w[0]), "{waits:?}");
    assert!((3600..3620).contains(waits.last().unwrap()), "{waits:?}");
    assert!(st.udp_ports.iter().filter(|p| **p != 0).count() <= 1, "no port is left behind");
    choice.on = false;
    c.restart(&mut st);
    assert!(st.udp_ports.iter().all(|p| *p == 0));
    // Turned off while the name is looked up: the lookup is given back.
    for _ in 0..10 {
        c.step(&ntp::Choice::new(), &mut st, 20_000_000);
        c.restart(&mut st);
    }
    assert!(st.lookup("a.test", 20_000_000).is_ok());
    c.step(&choice, &mut st, u64::MAX);
    assert!(st.udp_ports.iter().all(|p| *p == 0), "off: nothing is asked");
}

#[test]
fn the_clock_does_not_go_far_back() {
    let now = 1_900_000_000;
    assert_eq!(ntp::shift(now, now - 5), Some(5));
    assert_eq!(ntp::shift(now, 0), Some(now), "a flat battery");
    assert_eq!(ntp::shift(now, now + 14 * 3600), Some(-14 * 3600), "a clock in local time");
    assert_eq!(ntp::shift(now, now + 86_401), None, "expired certificates would be good again");
    assert_eq!(ntp::shift(1_577_836_800, 0), None, "2020: before jinxed was made");
}

#[test]
fn clock_txt_is_read_and_written() {
    use std::string::String;
    let c = ntp::Choice::parse(b"");
    assert_eq!((c.on, c.server()), (true, "time.cloudflare.com"));
    assert_eq!(ntp::Choice::parse(b"network off\n"), c, "no first line");
    let c = ntp::Choice::parse(b"clock 1\nnetwork off\nserver ntp.example.org 1123\nmore\n");
    let mut s = String::new();
    c.write(&mut s).unwrap();
    assert_eq!(s, "clock 1\nnetwork off\nserver ntp.example.org 1123\n");
    assert_eq!(ntp::Choice::parse(s.as_bytes()), c);
    // A name too long, or cut in the middle of a character: the default.
    let long = format!("clock 1\nserver {}\n", "a".repeat(65));
    assert_eq!(ntp::Choice::parse(long.as_bytes()), ntp::Choice::new());
    assert_eq!(ntp::Choice::parse(b"clock 1\nserver \xc3\n"), ntp::Choice::new());
}

/// Another card, or none left: what was open ends, and DHCP starts again
/// with the new address.
#[test]
fn another_card() {
    let mut st = bound();
    let c = open(&mut st, 0);
    let new = [2, 0, 0, 0, 0, 1];
    st.new_card(new);
    assert_eq!(st.config(), None);
    assert_eq!(st.recv(c.s, &mut [0; 8], 0), Poll::Ready(Err(Error::Closed)));
    assert_eq!(st.send(c.s, b"x", 0), Err(Error::Closed));
    let out = drain(&mut st, 0);
    assert_eq!(out.len(), 1, "one DISCOVER, and no RST");
    assert_eq!(out[0][6..12], new);
}

/// The cable out and in again: a new DISCOVER, and what was open goes on
/// once the address is the same.
#[test]
fn the_cable_comes_back() {
    let mut st = bound();
    let c = open(&mut st, 0);
    st.new_link(0);
    assert_eq!((st.config(), st.send(c.s, b"x", 0)), (None, Ok(1)));
    let out = sent(&mut st, 0);
    assert_eq!(out.len(), 1, "nothing of the connection yet");
    let (kind, xid, _) = dhcp_sent(&out[0]);
    assert_eq!(kind, 1, "DISCOVER");
    st.receive(&dhcp_msg(xid, 2), 0);
    sent(&mut st, 0);
    st.receive(&dhcp_msg(xid, 5), 0);
    assert_eq!(st.config().map(|c| c.ip), Some(IP));
    // The router's address is asked for again: this may be another one.
    let out = sent(&mut st, 0);
    assert!(matches!(&out[..], [Out::Arp(_, a)] if a.tpa == GW), "{out:?}");
    assert_eq!(st.recv(c.s, &mut [0; 8], 0), Poll::Pending, "still open");
}

/// Or it was put in another network: what was open ends, as the other ends
/// only know the old address.
#[test]
fn the_cable_comes_back_elsewhere() {
    let mut st = bound();
    let c = open(&mut st, 0);
    st.new_link(0);
    let (_, xid, _) = dhcp_sent(&sent(&mut st, 0)[0]);
    let other = [10, 0, 2, 77];
    st.receive(&dhcp_msg_with(xid, 2, other, GW, DNS), 0);
    sent(&mut st, 0);
    assert_eq!(st.recv(c.s, &mut [0; 8], 0), Poll::Pending);
    st.receive(&dhcp_msg_with(xid, 5, other, GW, DNS), 0);
    assert_eq!(st.config().map(|c| c.ip), Some(other));
    assert_eq!(st.recv(c.s, &mut [0; 8], 0), Poll::Ready(Err(Error::Closed)));
}

#[test]
fn the_wall_hears_only_whom_we_sent_to() {
    let mut st = bound();
    let p = st.udp_open(5000).unwrap();
    let mut b = [0u8; 64];
    let mut comes = |st: &mut Stack, src: Ip, sport: u16, now: u64| {
        st.receive(&udp_frame(GW_MAC, src, sport, IP, 5000, b"hi"), now);
        let r = st.udp_take(&mut b);
        // Never a word to who is kept out.
        assert!(drain(st, now).is_empty() || r.is_some());
        r.map(|r| r.asked)
    };
    assert_eq!(comes(&mut st, GW, 7, 10), None);
    st.udp_send(p, GW, 7, b"x", 20).unwrap();
    drain(&mut st, 20);
    assert_eq!(comes(&mut st, GW, 7, 30), Some(true));
    assert_eq!((comes(&mut st, GW, 8, 30), comes(&mut st, DNS, 7, 30)), (None, None));
    assert_eq!(comes(&mut st, GW, 7, 20 + 300_000), None, "its time is over");
    st.udp_let_in(p, true);
    assert_eq!(comes(&mut st, DNS, 9, 30), Some(false));
    // The port's next holder starts closed, and nobody it knows of.
    st.udp_send(p, GW, 7, b"x", 40).unwrap();
    st.udp_close(p);
    st.udp_open(5000).unwrap();
    assert_eq!((comes(&mut st, GW, 7, 50), comes(&mut st, DNS, 9, 50)), (None, None));
    st.set_wall(false);
    assert_eq!(comes(&mut st, DNS, 9, 60), Some(false));
}

#[test]
fn a_port_that_sends_everywhere_does_not_cut_the_others_off() {
    let mut st = bound();
    let (few, many) = (st.udp_open(0).unwrap(), st.udp_open(0).unwrap());
    st.udp_send(few, GW, 7, b"x", 0).unwrap();
    for i in 0..2 * udp::TALKS as u16 {
        st.udp_send(many, GW, 1000 + i, b"x", 1).unwrap();
        drain(&mut st, 1);
    }
    let slot = |st: &Stack, p| st.udp_ports.iter().position(|&q| q == p).unwrap();
    assert!(st.talks_to(slot(&st, few), (GW.into(), 7), 2));
    assert!(st.talks_to(slot(&st, many), (GW.into(), 1000 + 2 * udp::TALKS as u16 - 1), 2));
    assert!(!st.talks_to(slot(&st, many), (GW.into(), 1000), 2), "the oldest are forgotten");
}

#[test]
fn the_wall_drops_calls_without_a_word() {
    let syn = |to: Ip, dport| {
        let mut f = vec![0u8; FRAME];
        let h = TcpHead { sport: 2000, dport, seq: 100, ack: 0, flags: SYN, window: 1000, mss: 1460, scale: 0 };
        let n = wire::put_tcp(&mut f, &Route { src_mac: GW_MAC, dst_mac: MAC, src: GW.into(), dst: to.into() }, &h, 0);
        f.truncate(n);
        f
    };
    let mut st = bound();
    let door = st.listen(Addr::ANY, false, 80).unwrap();
    // A closed port that somebody listens on, and one of nobody's.
    for port in [80, 81] {
        st.receive(&syn(IP, port), 10);
        assert!(drain(&mut st, 10).is_empty());
    }
    st.let_in(door, true);
    st.receive(&syn(IP, 81), 20);
    assert!(drain(&mut st, 20).is_empty());
    st.receive(&syn(IP, 80), 20);
    assert_eq!(tcp_out(&mut st, 20)[0].0.flags, SYN | ACK);
    st.let_in(door, false);
    // This machine reaches its own, let in or not, and hears of a port that
    // is nobody's.
    let mine = st.connect(IP, 80, 30).unwrap();
    let none = st.connect(IP, 81, 30).unwrap();
    drain(&mut st, 30);
    assert_eq!(st.connected(mine, 31), Poll::Ready(Ok(())));
    assert_eq!(st.connected(none, 31), Poll::Ready(Err(Error::Refused)));
    // The wall down: as any machine, a RST for a port that is nobody's.
    st.set_wall(false);
    st.receive(&syn(IP, 81), 40);
    assert!(tcp_out(&mut st, 40).iter().any(|(h, _)| h.dport == 2000 && h.flags & RST != 0));
}

/// What a printer answers to `_ipp._tcp.local` (as cups and avahi do, names
/// pointing back): PTR, SRV to `port`, TXT with `rp`, A.
fn printer_answer(id: u16, name: &str, port: u16, rp: &str) -> Vec<u8> {
    let mut m = id.to_be_bytes().to_vec();
    m.extend([0x84, 0, 0, 1, 0, 1, 0, 0, 0, 3]);
    m.extend(b"\x04_ipp\x04_tcp\x05local\0\0\x0c\0\x01");
    let mut rr = |name: &[u8], kind: u8, data: &[u8]| {
        m.extend(name);
        m.extend([0, kind, 0, 1, 0, 0, 0, 10]);
        m.extend((data.len() as u16).to_be_bytes());
        m.extend(data);
    };
    rr(&[0xc0, 12], 12, &[&[name.len() as u8], name.as_bytes(), &[0xc0, 12]].concat());
    // The name in the PTR's data: after the question and the record's head.
    let own = [0xc0, 12 + 17 + 4 + 12];
    rr(&own, 33, &[&[0, 0, 0, 0], &port.to_be_bytes()[..], b"\x03box\xc0\x16"].concat());
    rr(&own, 16, &[&b"\x09txtvers=1"[..], &[3 + rp.len() as u8], b"rp=", rp.as_bytes()].concat());
    rr(b"\x03box\xc0\x16", 1, &[6, 6, 6, 6]);
    m
}

#[test]
fn printers_answer_and_no_one_else_does() {
    let mut st = bound();
    let mut out = [0u8; FRAME];
    st.find_printers(1000);
    let asks = drain(&mut st, 1000).remove(0);
    let ip = wire::ipv4(wire::eth(&asks).unwrap().data).unwrap();
    let u = wire::udp(&ip).unwrap();
    assert_eq!((&asks[..6], ip.dst, u.dport), (&[1, 0, 0x5e, 0, 0, 0xfb][..], Addr::v4([224, 0, 0, 251]), 5353));
    assert_ne!(u.sport, 5353, "a question of one time");
    assert_eq!(&u.data[2..], b"\0\0\0\x01\0\0\0\0\0\0\x04_ipp\x04_tcp\x05local\0\0\x0c\0\x01");
    let (port, id) = (u.sport, wire::be16(u.data, 0).unwrap());
    let own = st.cfg.ip;
    let near = |last| Addr::v4([own[0], own[1], own[2], last]);
    let good = printer_answer(id, "Büro 2", 8631, "ipp/print");
    // From afar, from another port, with another number, and a question.
    st.mdns_in((Addr::v4([8, 8, 8, 8]), 5353), &good, 1100);
    st.mdns_in((near(77), 5354), &good, 1100);
    st.mdns_in((near(77), 5353), &printer_answer(id ^ 1, "x", 1, "x"), 1100);
    let mut asks = good.clone();
    asks[2] = 0;
    st.mdns_in((near(77), 5353), &asks, 1100);
    assert!(st.printers(1100).0.is_empty());
    st.mdns_in((near(77), 5353), &good, 1200);
    st.mdns_in((near(77), 5353), &good, 1200);
    let (found, more) = st.printers(1200);
    assert_eq!((found.len(), more), (1, true));
    // Where it came from, not the address it names.
    assert_eq!((found[0].name(), found[0].uri()), ("Büro 2", std::format!("ipp://{}.{}.{}.77:8631/ipp/print", own[0], own[1], own[2]).as_str()));
    assert!(st.mdns_uses(port));
    // Asked three times, then heard no more.
    let asked = (1001..9000).filter(|t| st.transmit(*t, &mut out).is_some_and(|n| wire::eth(&out[..n]).and_then(|e| wire::ipv4(e.data)).is_some_and(|p| p.dst == Addr::v4([224, 0, 0, 251])))).count();
    assert_eq!(asked, 2);
    assert!(!st.mdns_uses(port) && !st.printers(9000).1);
    st.mdns_in((near(78), 5353), &good, 9000);
    assert_eq!(st.printers(9000).0.len(), 1);
    st.find_printers(9000);
    for i in 0..50 {
        let m = printer_answer(st.mdns.id, "many", 1 + i, "");
        st.mdns_in((near(9), 5353), &m, 9001);
    }
    assert_eq!(st.printers(9001).0.len(), mdns::FOUND);
}

#[test]
fn broken_answers_of_printers_are_no_harm() {
    let good = printer_answer(7, "a", 631, "ipp/print");
    let mut n = 0;
    mdns::printers(&good, [1, 2, 3, 4], |p| n += (p.uri() == "ipp://1.2.3.4:631/ipp/print") as u32);
    assert_eq!(n, 1);
    // No spaces, no lines, no port 0.
    for bad in [printer_answer(7, "a", 631, "a b"), printer_answer(7, "a", 631, "x\r\nHost: y"), printer_answer(7, "a", 0, "x")] {
        mdns::printers(&bad, [1, 2, 3, 4], |p| panic!("{p:?}"));
    }
    (0..good.len()).for_each(|n| mdns::printers(&good[..n], [1, 2, 3, 4], |_| {}));
    let mut seed = 1u32;
    for _ in 0..30_000 {
        let mut m = good.clone();
        for _ in 0..3 {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let at = (seed >> 8) as usize % m.len();
            m[at] = (seed >> 24) as u8;
        }
        let mut n = 0;
        mdns::printers(&m, [1, 2, 3, 4], |p| n += crate::printers::place(p.uri()).is_some() as u32);
        assert!(n <= 4);
    }
}
