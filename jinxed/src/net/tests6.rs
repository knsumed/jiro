use super::arp::ENTRIES;
use super::wire::{self, Packet, Route, TcpHead, ACK, RST, SYN};
use super::*;
use std::alloc::{alloc_zeroed, Layout};

const MAC: Mac = [0x52, 0x54, 0, 0x12, 0x34, 0x56];
const RMAC: Mac = [0x52, 0x56, 0, 0, 0, 2];
const PEER_MAC: Mac = [0x52, 0x56, 0, 0, 0, 9];
const HOUR: u64 = 3_600_000;

fn a(s: &str) -> Addr {
    Addr::parse(s).unwrap()
}

/// The router, a machine on the link, one far away, and the name server.
fn router() -> Addr {
    a("fe80::2")
}
fn peer() -> Addr {
    a("2001:db8:1::9")
}
fn far() -> Addr {
    a("2600::1")
}
fn dns() -> Addr {
    a("2001:db8:1::53")
}

fn stack(mac: Mac, seed: u8) -> Box<Stack> {
    unsafe {
        let p = alloc_zeroed(Layout::new::<Stack>()) as *mut Stack;
        Stack::init_in_place(p, mac, [seed; 32]);
        let mut s = Box::from_raw(p);
        // These are about what the wall lets through.
        s.set_wall(false);
        for _ in 0..12 {
            let b: Box<Buffer> = vec![0u8; TCP_BUF].into_boxed_slice().try_into().unwrap();
            s.give_buffer(Box::leak(b));
        }
        s
    }
}

/// The IPv6 frames the stack sends at `now`.
fn drain(s: &mut Stack, now: u64) -> Vec<Vec<u8>> {
    let mut out = [0u8; FRAME];
    let mut v = Vec::new();
    for _ in 0..400 {
        let Some(n) = s.transmit(now, &mut out) else { return v };
        assert!((60..=FRAME).contains(&n));
        if out[12..14] == wire::ETH_IP6.to_be_bytes() {
            v.push(out[..n].to_vec());
        }
    }
    panic!("transmit never ends");
}

/// An ICMPv6 message in a frame: who to, its hops, and it.
type Icmp = (Mac, Addr, Addr, u8, Vec<u8>);

fn icmp(f: &[u8]) -> Option<Icmp> {
    let e = wire::eth(f)?;
    let p = wire::ipv6(e.data).expect("a good IPv6 header");
    if p.proto != wire::ICMP6 {
        return None;
    }
    assert_eq!(wire::icmp_sum(p.src, p.dst, p.data), 0, "a good ICMPv6 checksum");
    Some((e.dst, p.src, p.dst, p.hops, p.data.to_vec()))
}

/// The messages of `kind` the stack sends at `now`.
fn sent(s: &mut Stack, now: u64, kind: u8) -> Vec<Icmp> {
    drain(s, now).iter().filter_map(|f| icmp(f)).filter(|m| m.4[0] == kind).collect()
}

fn frame(src_mac: Mac, src: Addr, dst: Addr, hops: u8, m: &[u8]) -> Vec<u8> {
    let mut f = vec![0u8; FRAME + 40];
    f[wire::L4_AT..wire::L4_AT + m.len()].copy_from_slice(m);
    let dst_mac = if dst.multicast() { dst.group_mac() } else { MAC };
    let n = wire::put_icmp_hops(&mut f, &Route { src_mac, dst_mac, src, dst }, m.len(), hops);
    f.truncate(n);
    f
}

fn prefix(p: &str, flags: u8, valid: u32, new: u32) -> Vec<u8> {
    let mut o = vec![3, 4, 64, flags];
    o.extend(valid.to_be_bytes());
    o.extend(new.to_be_bytes());
    o.extend([0; 4]);
    o.extend(a(p).0);
    o
}

fn rdnss(ip: Addr, life: u32) -> Vec<u8> {
    let mut o = vec![25, 3, 0, 0];
    o.extend(life.to_be_bytes());
    o.extend(ip.0);
    o
}

fn advert(life: u16, options: &[Vec<u8>]) -> Vec<u8> {
    let mut m = vec![134, 0, 0, 0, 64, 0];
    m.extend(life.to_be_bytes());
    m.extend([0; 8]);
    m.extend([1, 1]);
    m.extend(RMAC);
    m.extend(options.concat());
    frame(RMAC, router(), Addr::NODES, 255, &m)
}

fn usual() -> Vec<u8> {
    advert(1800, &[prefix("2001:db8:1::", 0xc0, 7200, 3600), rdnss(dns(), 1800)])
}

fn neighbour(kind: u8, src_mac: Mac, src: Addr, dst: Addr, about: Addr, flags: u8, option: &[u8]) -> Vec<u8> {
    let mut m = vec![kind, 0, 0, 0, flags, 0, 0, 0];
    m.extend(about.0);
    m.extend(option);
    frame(src_mac, src, dst, 255, &m)
}

fn says(src_mac: Mac, who: Addr, to: Addr) -> Vec<u8> {
    let o = [&[2, 1][..], &src_mac].concat();
    neighbour(136, src_mac, who, to, who, 0x60, &o)
}

/// Our address on the router's prefix.
fn global(s: &Stack) -> Option<Addr> {
    s.addrs6().find(|a| !a.link_local())
}

/// A stack with an address, a router and a name server; what is sent until
/// `T` is thrown away.
const T: u64 = 3000;
fn up() -> Box<Stack> {
    let mut s = stack(MAC, 7);
    up_with(&mut s);
    s
}

fn up_with(s: &mut Stack) {
    for now in (0..=T).step_by(50) {
        if now == 1500 {
            s.receive(&usual(), now);
        }
        drain(s, now);
    }
    assert!(global(s).is_some());
    s.receive(&says(RMAC, router(), global(s).unwrap()), T);
    let link = s.addrs6().next().unwrap();
    s.receive(&says(RMAC, router(), link), T);
}

#[test]
fn addresses_are_read_and_written() {
    for (text, same) in [
        ("::", "::"),
        ("::1", "::1"),
        ("2001:DB8:0:0:1:0:0:1", "2001:db8::1:0:0:1"),
        ("2001:db8:0:1:1:1:1:1", "2001:db8:0:1:1:1:1:1"),
        ("1:0:0:2:0:0:0:3", "1:0:0:2::3"),
        ("fe80::", "fe80::"),
        ("0:0:1::", "0:0:1::"),
        ("1::2:3:4:5:6:7", "1:0:2:3:4:5:6:7"),
        ("64:ff9b::10.0.2.2", "64:ff9b::a00:202"),
        ("::ffff:10.0.2.2", "10.0.2.2"),
        ("127.0.0.1", "127.0.0.1"),
    ] {
        assert_eq!(a(text).to_string(), same);
        assert_eq!(a(same), a(text));
    }
    let bad = [
        "", ":", ":::", "1", "1:2", "1:2:3:4:5:6:7", "1:2:3:4:5:6:7:8:9", "1::2::3", "::12345", "::g", "1:2:3:4:5:6:7:8::", "::1:2:3:4:5:6:7:8", "10.0.2",
        "::1.2.3", "::1.2.3.4:5", "1.2.3.4::", "fe80::1%1", "[::1]", " ::1", "::+1", ":1:2:3:4:5:6:7", "1:2:3:4:5:6:7:", "1:2:3:4:5:6:7:1.2.3.4",
    ];
    for bad in bad {
        assert_eq!(Addr::parse(bad), None, "{bad:?}");
    }
    assert_eq!(Addr::parse("2001:db8::1").unwrap().solicited().to_string(), "ff02::1:ff00:1");
    assert!(a("127.9.9.9").loopback() && a("239.1.1.1").multicast() && !a("10.0.0.1").link_local() && a("febf::1").link_local());
}

#[test]
fn who_hears_what() {
    let (v4, v6) = (a("10.0.2.15"), a("2001:db8::1"));
    assert!(hears(Addr::ANY, false, v4) && hears(Addr::ANY, false, v6));
    assert!(!hears(Addr::ANY, true, v4) && hears(Addr::ANY, true, v6));
    assert!(hears(Addr::ANY4, false, v4) && !hears(Addr::ANY4, false, v6));
    assert!(hears(v6, false, v6) && !hears(v6, false, Addr::LOCAL));
    assert!(clash((Addr::ANY, false), (Addr::ANY4, false)) && !clash((Addr::ANY, true), (Addr::ANY4, false)));
    assert!(clash((Addr::ANY, false), (v4, false)) && clash((v6, false), (Addr::ANY, true)) && clash((v6, false), (v6, true)));
    assert!(!clash((v4, false), (v6, false)) && !clash((Addr::ANY4, false), (v6, false)) && clash((Addr::ANY4, false), (Addr::ANY4, false)));
}

#[test]
fn checksums_of_known_packets() {
    // Worked out independently (Python).
    let r = Route { src_mac: MAC, dst_mac: RMAC, src: a("2001:db8::1"), dst: a("2001:db8:0:1::c7") };
    let mut f = [0u8; FRAME];
    f[wire::UDP_DATA..wire::UDP_DATA + 7].copy_from_slice(b"arcane!");
    let n = wire::put_udp(&mut f, &r, 1024, 53, 7);
    assert_eq!((n, &f[60..62]), (69, &[75, 39][..]));
    let p = wire::ipv6(wire::eth(&f[..n]).unwrap().data).unwrap();
    let u = wire::udp(&p).unwrap();
    assert_eq!((p.src, p.dst, u.sport, u.dport, u.data), (r.src, r.dst, 1024, 53, &b"arcane!"[..]));
    f[60..62].fill(0);
    assert!(wire::udp(&wire::ipv6(&f[14..n]).unwrap()).is_none(), "IPv6 has no UDP without a checksum");
    f[wire::L4_AT..wire::L4_AT + 13].copy_from_slice(b"\x80\0\0\0\0\x07\0\x09hello");
    let n = wire::put_icmp(&mut f, &r, 13);
    assert_eq!((n, &f[56..58]), (67, &[0xdf, 0x9a][..]));
}

/// An IPv6 packet of `next` with `data`.
fn packet(next: u8, data: &[u8]) -> Vec<u8> {
    let mut p = vec![0x60, 0, 0, 0, (data.len() >> 8) as u8, data.len() as u8, next, 64];
    p.extend(peer().0);
    p.extend(far().0);
    p.extend(data);
    p
}

#[test]
fn extension_headers_are_skipped_or_stop_the_packet() {
    let read = |next: u8, data: &[u8]| wire::ipv6(&packet(next, data)).map(|p: Packet| (p.proto, p.plain, p.data.to_vec()));
    let udp = [1u8, 2, 3];
    let with = |heads: &[&[u8]]| [heads.concat(), udp.to_vec()].concat();
    assert_eq!(read(17, &udp), Some((17, true, udp.to_vec())));
    // For each hop (PadN), for the destination (Pad1, and one unknown that
    // may be skipped), a route that is over, a fragment that is whole.
    let hop = [60, 0, 1, 4, 0, 0, 0, 0];
    let dest = [43, 1, 0, 0x1e, 1, 9, 1, 2, 0, 0, 0, 0, 0, 0, 0, 0];
    let route = [44, 0, 0, 0, 0, 0, 0, 0];
    let whole = [17, 0, 0, 0, 1, 2, 3, 4];
    assert_eq!(read(0, &with(&[&hop, &dest, &route, &whole])), Some((17, false, udp.to_vec())));
    let last = |i: usize, v: u8, what: &str| {
        let mut heads = [hop.to_vec(), dest.to_vec(), route.to_vec(), whole.to_vec()].concat();
        heads[i] = v;
        assert_eq!(read(0, &with(&[&heads])), None, "{what}");
    };
    last(2, 0xc2, "an option that must be known");
    last(3, 5, "an option past its header");
    last(1, 9, "a header past the packet");
    last(8, 0, "a header for each hop that is not the first");
    last(27, 1, "a route with one more stop");
    last(35, 1, "more fragments");
    last(34, 1, "a fragment from the middle");
    last(32, 59, "nothing after it");
    last(32, 51, "a header jinxed does not know");
    // More of them than anyone sends, and none that ends.
    let many = [60, 0, 1, 4, 0, 0, 0, 0].repeat(180);
    assert_eq!(read(60, &many), None);
    assert_eq!(read(60, &[]), None);
    // A length past the end, another version, IPv4's addresses in it.
    let mut p = packet(17, &udp);
    assert!(wire::ipv6(&p[..p.len() - 1]).is_none() && wire::ipv6(&[]).is_none());
    p[0] = 0x40;
    assert!(wire::ipv6(&p).is_none());
    let mut p = packet(17, &udp);
    p[8..24].copy_from_slice(&a("127.0.0.1").0);
    assert!(wire::ipv6(&p).is_none());
}

#[test]
fn an_address_comes_from_the_router() {
    let mut s = stack(MAC, 7);
    let mut seen = Vec::new();
    for now in (0..=T).step_by(50) {
        if now == 1500 {
            assert!(!s.online6(now) && s.starting6());
            s.receive(&usual(), now);
        }
        for m in drain(&mut s, now).iter().filter_map(|f| icmp(f)) {
            seen.push((now, m));
        }
    }
    let own: Vec<_> = s.addrs6().collect();
    assert_eq!(own.len(), 2);
    assert!(own[0].link_local() && own[1].within(a("2001:db8:1::"), 64));
    // Nothing of the card's address in either.
    assert!(own.iter().all(|a| a.0[11..13] != [0xff, 0xfe] && a.0[13..] != MAC[3..]), "{own:?}");
    assert_ne!(own[0].0[8..], own[1].0[8..]);
    // Each was asked for before, from no address, in its group.
    for ip in &own {
        let ask = seen.iter().find(|(_, m)| m.4[0] == 135 && m.4[8..24] == ip.0).expect("asked for");
        let (t, (mac, src, dst, hops, _)) = ask;
        assert_eq!((*mac, *src, *dst, *hops), (ip.solicited().group_mac(), Addr::ANY, ip.solicited(), 255));
        let report = seen.iter().find(|(_, m)| m.4[0] == 143 && m.4.windows(16).any(|w| w == ip.solicited().0)).expect("a report");
        assert!(report.0 <= *t && report.1 .3 == 1 && report.1 .2 == a("ff02::16"));
    }
    // Routers were asked, until one said something.
    let asked: Vec<_> = seen.iter().filter(|(_, m)| m.4[0] == 133).collect();
    assert!(asked.len() == 1 && asked[0].1 .2 == a("ff02::2"), "{asked:?}");
    assert!(sent(&mut s, 20_000, 133).is_empty());
    assert!(s.online6(T) && !s.starting6());
    assert_eq!((s.router6(T), s.servers6(T).collect::<Vec<_>>()), (Some(router()), vec![dns()]));
    assert_eq!(s.from(far(), T), Some(own[1]));
    assert_eq!(s.from(router(), T), Some(own[0]));
    assert_eq!(s.from(own[1], T), Some(own[1]));
    assert!(s.first6(far(), T) && !s.first6(a("fec0::2"), T) && !s.first6(a("fd00::2"), T));
    // The router goes: no way out, and it is asked for again.
    s.receive(&advert(0, &[]), T);
    assert_eq!((s.router6(T), s.from(far(), T)), (None, None));
    assert!(s.from(peer(), T).is_some(), "the link is still there");
    // Another network: nothing is left.
    s.new_card(MAC);
    assert_eq!((s.addrs6().count(), s.servers6(T).count()), (0, 0));
}

#[test]
fn routers_are_asked_for_later_and_later() {
    let mut s = stack(MAC, 7);
    let mut at = Vec::new();
    for now in (0..HOUR).step_by(500) {
        at.extend(sent(&mut s, now, 133).iter().map(|_| now / 1000));
    }
    let waits: Vec<_> = at.windows(2).map(|w| w[1] - w[0]).collect();
    assert_eq!(waits[..5], [4, 8, 16, 32, 60]);
    assert!(waits[4..].iter().all(|&w| w == 60), "{waits:?}");
    assert_eq!(s.addrs6().count(), 1, "the link's own address needs no router");
}

#[test]
fn an_address_somebody_has_is_not_taken() {
    // The answer is an advertisement, or the same question from another.
    for how in 0..2 {
        let mut s = stack(MAC, 7);
        let mut asked = Vec::new();
        for now in (0..20_000).step_by(100) {
            for m in sent(&mut s, now, 135) {
                let ip = Addr(m.4[8..24].try_into().unwrap());
                asked.push(ip);
                // Our own question comes back: that says nothing.
                let own = neighbour(135, MAC, Addr::ANY, ip.solicited(), ip, 0, &m.4[24..32]);
                s.receive(&own, now);
                assert!(s.six.listens(ip.solicited()));
                let f = match how {
                    0 => neighbour(136, PEER_MAC, ip, Addr::NODES, ip, 0x20, &[]),
                    _ => neighbour(135, PEER_MAC, Addr::ANY, ip.solicited(), ip, 0, &[14, 1, 9, 9, 9, 9, 9, 9]),
                };
                s.receive(&f, now + 1);
            }
        }
        assert_eq!(asked.len(), 3, "three tries");
        assert!(asked[0] != asked[1] && asked[1] != asked[2]);
        assert_eq!(s.addrs6().count(), 0);
    }
}

#[test]
fn neighbours_ask_and_are_asked() {
    let mut s = up();
    let me = global(&s).unwrap();
    // Asked who has ours: told, at the address the question came from.
    let o = [&[1, 1][..], &PEER_MAC].concat();
    s.receive(&neighbour(135, PEER_MAC, peer(), me.solicited(), me, 0, &o), T);
    let out = sent(&mut s, T, 136);
    let (mac, src, dst, hops, m) = &out[0];
    assert_eq!((out.len(), *mac, *src, *dst, *hops, m[4]), (1, PEER_MAC, me, peer(), 255, 0x60));
    assert_eq!((&m[8..24], &m[24..]), (&me.0[..], &[&[2, 1][..], &MAC].concat()[..]));
    // Somebody wants it: told to all that it is taken; and it stays ours
    // whatever is said of it.
    s.receive(&neighbour(135, PEER_MAC, Addr::ANY, me.solicited(), me, 0, &[]), T);
    let out = sent(&mut s, T, 136);
    assert_eq!((out[0].2, out[0].4[4]), (Addr::NODES, 0x20));
    s.receive(&neighbour(136, PEER_MAC, me, Addr::NODES, me, 0x20, &[]), T);
    assert_eq!(global(&s), Some(me));
    // Not from the link itself, or with an option of no length: nothing.
    let mut m = vec![135, 0, 0, 0, 0, 0, 0, 0];
    m.extend(me.0);
    s.receive(&frame(PEER_MAC, peer(), me, 254, &m), T);
    s.receive(&neighbour(135, PEER_MAC, peer(), me, me, 0, &[1, 0, 0, 0, 0, 0, 0, 0]), T);
    s.receive(&neighbour(135, PEER_MAC, a("2600::9"), me, me, 0, &o), T);
    assert!(sent(&mut s, T, 136).is_empty());
    // The neighbour's own address is known from its question; it is asked
    // again once in use, and forgotten when it stays silent.
    let slot = s.ping(peer(), T).unwrap();
    let ask = sent(&mut s, T, 128);
    assert_eq!((ask[0].0, ask[0].1, ask[0].2), (PEER_MAC, me, peer()));
    let mut answer = ask[0].4.clone();
    answer[0] = 129;
    s.receive(&frame(PEER_MAC, peer(), me, 64, &answer), T + 7);
    assert_eq!(s.ping_poll(slot, T + 7), Poll::Ready(Ok(7)));
    let doubts: Vec<_> = (T..T + 5000).step_by(100).flat_map(|t| sent(&mut s, t, 135)).filter(|m| m.4[8..24] == peer().0).collect();
    assert!(doubts.len() <= 3 && doubts.iter().all(|m| m.0 == PEER_MAC && m.2 == peer()), "{doubts:?}");
    let now = T + 5000;
    s.ping(peer(), now).unwrap();
    let ask = sent(&mut s, now, 135);
    assert_eq!(ask[0].2, peer().solicited(), "asked for anew, to all");
    // An answer nobody asked for teaches nothing.
    s.receive(&says(PEER_MAC, a("2001:db8:1::77"), me), now);
    s.ping(a("2001:db8:1::77"), now).unwrap();
    assert_eq!(sent(&mut s, now, 135).len(), 1);
}

#[test]
fn a_neighbour_that_answers_is_left_alone() {
    let mut s = up();
    let me = global(&s).unwrap();
    s.ping(peer(), T).unwrap();
    assert_eq!(sent(&mut s, T, 135).len(), 1);
    s.receive(&says(PEER_MAC, peer(), me), T + 1);
    assert_eq!(sent(&mut s, T + 1, 128).len(), 1);
    assert!((T + 2..T + 30_000).step_by(500).all(|t| sent(&mut s, t, 135).is_empty()));
    // Half a minute later it is asked again, only if it is used.
    assert!(sent(&mut s, T + 31_000, 135).is_empty());
    s.ping(peer(), T + 31_000).unwrap();
    let out = drain(&mut s, T + 31_000);
    let kinds: Vec<_> = out.iter().filter_map(|f| icmp(f)).map(|m| m.4[0]).collect();
    assert_eq!(kinds, [128, 135], "the old address is used meanwhile");
}

#[test]
fn two_routers() {
    let mut s = up();
    let (second, mac) = (a("fe80::3"), [2, 0, 0, 0, 0, 3]);
    let mut m = vec![134, 0, 0, 0, 64, 1 << 3, 7, 8, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1];
    m.extend(mac);
    s.receive(&frame(mac, second, Addr::NODES, 255, &m), T);
    assert_eq!(s.router6(T), Some(second), "it says it is better");
    // It does not answer: the other one is used.
    for t in (T..T + 6000).step_by(100) {
        let _ = s.ping(far(), t);
        for (_, _, dst, _, m) in sent(&mut s, t, 135) {
            if m[8..24] == router().0 {
                s.receive(&says(RMAC, router(), dst), t);
            }
        }
    }
    assert_eq!(s.router6(T + 6000), Some(router()));
}

#[test]
fn addresses_grow_old() {
    let mut s = up();
    let first = global(&s).unwrap();
    let mut current = vec![first];
    let mut most = 0;
    for now in (T..60 * HOUR).step_by(5000) {
        if now % 600_000 < 5000 {
            s.receive(&usual(), now);
        }
        drain(&mut s, now);
        let from = s.from(far(), now).unwrap();
        if *current.last().unwrap() != from {
            current.push(from);
        }
        assert!(now > 38 * HOUR || s.ours(first), "a connection may still have it");
        most = most.max(s.addrs6().count());
    }
    // One a day, a little before.
    assert!((3..=5).contains(&current.len()), "{current:?}");
    assert!(!s.ours(first) && most <= 4);
    // Told that the prefix ends now: two hours are left of it, and no new
    // connection comes from it.
    let now = 60 * HOUR;
    s.receive(&advert(1800, &[prefix("2001:db8:1::", 0xc0, 0, 0)]), now);
    drain(&mut s, now);
    assert!(global(&s).is_some());
    s.receive(&advert(1800, &[prefix("2001:db8:2::", 0xc0, 7200, 3600)]), now);
    (now..now + 3000).step_by(100).for_each(|t| _ = drain(&mut s, t));
    assert!(s.from(far(), now + 3000).unwrap().within(a("2001:db8:2::"), 64));
    drain(&mut s, now + 2 * HOUR + 1);
    assert!(s.addrs6().all(|ip| !ip.within(a("2001:db8:1::"), 64)));
}

#[test]
fn lying_routers_are_not_believed() {
    let good = usual();
    let mut s = stack(MAC, 7);
    (0..1500).step_by(50).for_each(|t| _ = drain(&mut s, t));
    let body = &good[54..];
    let mut far_away = body.to_vec();
    far_away[2..4].fill(0);
    s.receive(&frame(RMAC, router(), Addr::NODES, 254, &far_away), 1500); // through a router
    s.receive(&frame(RMAC, peer(), Addr::NODES, 255, &far_away), 1500); // not from the link
    let mut hole = far_away.clone();
    hole[25] = 0; // an option of no length
    s.receive(&frame(RMAC, router(), Addr::NODES, 255, &hole), 1500);
    s.receive(&frame(RMAC, router(), Addr::NODES, 255, &far_away[..30]), 1500);
    let odd = [
        prefix("fe80::", 0xc0, 7200, 3600),
        prefix("ff02::", 0xc0, 7200, 3600),
        prefix("::", 0xc0, 7200, 3600),
        prefix("2001:db8:5::", 0xc0, 3600, 7200), // new for longer than valid
        rdnss(a("::1"), 100),
        rdnss(a("ff02::1"), 100),
    ];
    assert_eq!((s.router6(1500), s.six.prefixes_used()), (None, 0));
    s.receive(&advert(1800, &odd), 1500);
    (1500..4000).step_by(50).for_each(|t| _ = drain(&mut s, t));
    assert_eq!((s.addrs6().count(), s.servers6(4000).count(), s.six.prefixes_used()), (1, 0, 0));
    // More prefixes than there is room for: some addresses, no more.
    for i in 0..200 {
        s.receive(&advert(1800, &[prefix(&format!("2001:db8:{i:x}::"), 0xc0, 7200, 3600), rdnss(a(&format!("2001:db8::{i:x}")), 60)]), 4000);
    }
    (4000..9000).step_by(50).for_each(|t| _ = drain(&mut s, t));
    assert_eq!((s.addrs6().count(), s.servers6(9000).count()), (5, 3));
}

#[test]
fn pings_to_us_are_answered() {
    let mut s = up();
    let me = global(&s).unwrap();
    let m = b"\x80\0\0\0\0\x07\0\x09hello there";
    s.receive(&frame(RMAC, far(), me, 60, m), T);
    let out = sent(&mut s, T, 129);
    assert_eq!((out[0].0, out[0].1, out[0].2, &out[0].4[4..]), (RMAC, me, far(), &m[4..]));
    s.receive(&frame(RMAC, far(), Addr::NODES, 60, m), T);
    assert!(sent(&mut s, T, 129).is_empty(), "not to a group");
    s.receive(&frame(RMAC, me, me, 60, m), T);
    assert!(sent(&mut s, T, 129).is_empty(), "not from ourselves, outside");
}

#[test]
fn names_have_both_kinds_of_addresses() {
    let mut s = up();
    s.receive(&says(PEER_MAC, dns(), global(&s).unwrap()), T);
    let slot = s.lookup6("six.test", T).unwrap();
    // The name server is asked for first.
    assert_eq!(sent(&mut s, T, 135).len(), 1);
    s.receive(&says(PEER_MAC, dns(), global(&s).unwrap()), T);
    let f = drain(&mut s, T).pop().unwrap();
    let p = wire::ipv6(&f[14..]).unwrap();
    let q = wire::udp(&p).unwrap();
    assert_eq!((p.src, p.dst, q.dport, &q.data[q.data.len() - 4..]), (global(&s).unwrap(), dns(), 53, &[0, 28, 0, 1][..]));
    let reply = |kind: u8, data: &[u8]| {
        let mut m = q.data.to_vec();
        (m[2], m[3], m[7]) = (0x81, 0x80, 1);
        m.extend([0xc0, 12, 0, kind, 0, 1, 0, 0, 0, 60, 0, data.len() as u8]);
        m.extend(data);
        let mut f = vec![0u8; FRAME];
        f[wire::UDP_DATA..wire::UDP_DATA + m.len()].copy_from_slice(&m);
        let n = wire::put_udp(&mut f, &Route { src_mac: PEER_MAC, dst_mac: MAC, src: dns(), dst: p.src }, 53, q.sport, m.len());
        f.truncate(n);
        f
    };
    s.receive(&reply(28, &far().0), T + 1);
    assert_eq!(s.lookup_poll(slot, T + 1), Poll::Ready(Ok(far())));
    let slot = s.lookup("2600::1", T).unwrap();
    assert_eq!(s.lookup_poll(slot, T), Poll::Ready(Ok(far())));
    // With no IPv4, a plain lookup asks for this kind too.
    s.lookup("six.test", T + 2).unwrap();
    let f = drain(&mut s, T + 2).pop().unwrap();
    assert_eq!(f[f.len() - 4..], [0, 28, 0, 1]);
}

#[test]
fn a_name_server_that_cannot_be_reached_is_passed_over() {
    let v4 = |last: u8| [10, 0, 2, last];
    let with4 = |s: &mut Stack| {
        s.bound = true;
        s.cfg = Config { ip: v4(15), mask: [255, 255, 255, 0], gateway: v4(2), dns: v4(3) };
        s.arp.learn(v4(3).into(), PEER_MAC, 0, true);
    };
    // When each question goes, and to whom.
    let asked = |s: &mut Stack| {
        let slot = s.lookup("a.test", T).unwrap();
        let (mut v, mut out) = (Vec::new(), [0u8; FRAME]);
        for now in (T..T + 3000).step_by(10) {
            while let Some(n) = s.transmit(now, &mut out) {
                let e = wire::eth(&out[..n]).unwrap();
                let Some(p) = wire::ipv4(e.data).or_else(|| wire::ipv6(e.data)) else { continue };
                if wire::udp(&p).is_some_and(|u| u.dport == 53) {
                    v.push((now - T, p.dst));
                }
            }
        }
        assert_eq!(s.lookup_poll(slot, T + 3000), Poll::Ready(Err(Error::TimedOut)));
        v
    };
    // Its next hop says nothing: IPv4's gets its turns.
    let mut s = up();
    with4(&mut s);
    assert_eq!(asked(&mut s), [(0, v4(3).into()), (1300, v4(3).into()), (2300, v4(3).into())]);
    // No way there at all.
    let mut s = stack(MAC, 7);
    with4(&mut s);
    s.six.cable_in(0);
    s.receive(&advert(0, &[rdnss(far(), 1800)]), 0);
    assert_eq!(asked(&mut s), [(0, v4(3).into()), (1000, v4(3).into()), (2000, v4(3).into())]);
    // Three that can be reached: each is asked.
    let mut s = up();
    with4(&mut s);
    s.receive(&advert(1800, &[rdnss(far(), 1800)]), T);
    s.receive(&says(PEER_MAC, dns(), global(&s).unwrap()), T);
    s.arp.learn(dns(), PEER_MAC, T, true);
    assert_eq!(asked(&mut s), [(0, v4(3).into()), (1000, dns()), (2000, far())]);
}

// TCP and UDP between two stacks on one link.

struct Link {
    a: Box<Stack>,
    b: Box<Stack>,
    now: u64,
    /// The largest frame from `a`.
    largest: usize,
}

impl Link {
    fn new() -> Link {
        let mut l = Link { a: stack(MAC, 7), b: stack(PEER_MAC, 8), now: 0, largest: 0 };
        up_with(&mut l.a);
        up_with(&mut l.b);
        (l.now, l.largest) = (T, 0);
        l
    }

    /// Runs until both are silent.
    fn run(&mut self) {
        let mut out = [0u8; FRAME];
        for _ in 0..100_000 {
            let mut quiet = true;
            while let Some(n) = self.a.transmit(self.now, &mut out) {
                self.largest = self.largest.max(n);
                self.b.receive(&out[..n], self.now);
                quiet = false;
            }
            while let Some(n) = self.b.transmit(self.now, &mut out) {
                self.a.receive(&out[..n], self.now);
                quiet = false;
            }
            if quiet {
                return;
            }
        }
        panic!("they never stop");
    }
}

fn all(s: &mut Stack, k: Socket, now: u64) -> Vec<u8> {
    let (mut v, mut b) = (Vec::new(), [0u8; 4096]);
    while let Poll::Ready(Ok(n @ 1..)) = s.recv(k, &mut b, now) {
        v.extend(&b[..n]);
    }
    v
}

#[test]
fn a_connection_between_two_machines() {
    let mut l = Link::new();
    let to = global(&l.b).unwrap();
    let door = l.b.listen(Addr::ANY, true, 80).unwrap();
    let c = l.a.connect(to, 80, l.now).unwrap();
    assert!(!l.b.can_accept(door));
    l.run();
    assert_eq!(l.a.connected(c, l.now), Poll::Ready(Ok(())));
    let s = l.b.accept(door).unwrap();
    assert_eq!(l.b.accept(door), None);
    let (i, j) = (l.a.info(c).unwrap(), l.b.info(s).unwrap());
    assert_eq!((i.local, i.remote), (j.remote, j.local));
    assert_eq!((i.remote, i.local.0), ((to, 80), global(&l.a).unwrap()));
    // 200 KB, more than a window with no scale.
    let data: Vec<u8> = (0..200_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let (mut at, mut got) = (0, Vec::new());
    while got.len() < data.len() {
        at += l.a.send(c, &data[at..], l.now).unwrap();
        l.run();
        got.extend(all(&mut l.b, s, l.now));
        l.now += 10;
    }
    assert!(got == data);
    assert_eq!(l.largest, FRAME, "whole frames");
    l.b.send(s, b"thanks", l.now).unwrap();
    l.b.close(s, l.now);
    l.run();
    assert_eq!(all(&mut l.a, c, l.now), b"thanks");
    assert!(l.a.info(c).unwrap().peer_done);
    l.a.close(c, l.now);
    l.run();
    l.now += 2000;
    l.run();
    assert!(!l.b.port_used(i.local.1) && !l.a.port_used(i.local.1), "both are free again");
    // Nobody listens any more: refused at once.
    l.b.unlisten(door);
    let c = l.a.connect(to, 80, l.now).unwrap();
    l.run();
    assert_eq!(l.a.connected(c, l.now), Poll::Ready(Err(Error::Refused)));
}

#[test]
fn a_smaller_link_on_the_way() {
    let mut l = Link::new();
    let to = global(&l.b).unwrap();
    let door = l.b.listen(to, false, 80).unwrap();
    let c = l.a.connect(to, 80, l.now).unwrap();
    l.run();
    let s = l.b.accept(door).unwrap();
    l.a.send(c, &[7; 5000], l.now).unwrap();
    // The first frame does not get through.
    let mut lost = [0u8; FRAME];
    let n = l.a.transmit(l.now, &mut lost).unwrap();
    let big = |mtu: u32, inner: &[u8]| {
        let mut m = vec![2, 0, 0, 0];
        m.extend(mtu.to_be_bytes());
        m.extend(inner);
        frame(RMAC, router(), global_of(&lost), 64, &m)
    };
    // Not ours, or of nothing on its way: not believed.
    let mut other = lost[14..n].to_vec();
    other[44..48].copy_from_slice(&[9; 4]);
    l.a.receive(&big(1300, &other[..400]), l.now);
    assert_eq!(l.a.mtu_to(to, l.now), 1500);
    l.a.receive(&big(1300, &lost[14..400]), l.now);
    assert_eq!(l.a.mtu_to(to, l.now), 1300);
    l.largest = 0;
    l.run();
    assert_eq!((l.largest, all(&mut l.b, s, l.now)), (1314, vec![7; 5000]));
    // Never less than every link carries, and never more than before.
    l.a.send(c, &[8; 5000], l.now).unwrap();
    let n = l.a.transmit(l.now, &mut lost).unwrap();
    for mtu in [1400, 0] {
        let mut m = vec![2, 0, 0, 0, 0, 0];
        m.extend((mtu as u16).to_be_bytes());
        m.extend(&lost[14..n.min(400)]);
        l.a.receive(&frame(RMAC, router(), global_of(&lost), 64, &m), l.now);
    }
    assert_eq!(l.a.mtu_to(to, l.now), 1280);
    l.run();
    assert_eq!(all(&mut l.b, s, l.now), [8; 5000]);
    assert_eq!(l.a.mtu_to(to, l.now + 600_000), 1500, "it is tried again after ten minutes");
}

/// The address a frame of ours comes from.
fn global_of(f: &[u8]) -> Addr {
    Addr(f[22..38].try_into().unwrap())
}

#[test]
fn no_way_there_is_told_at_once() {
    let mut s = up();
    let c = s.connect(far(), 80, T).unwrap();
    let syn = drain(&mut s, T).pop().unwrap();
    let mut m = vec![1, 0, 0, 0, 0, 0, 0, 0];
    m.extend(&syn[14..74]);
    s.receive(&frame(RMAC, router(), global_of(&syn), 64, &m), T);
    assert_eq!(s.connected(c, T), Poll::Ready(Err(Error::NoNetwork)));
    let c = s.connect(far(), 80, T).unwrap();
    let syn = drain(&mut s, T).pop().unwrap();
    // Port unreachable; cut short, or not of our SYN, it says nothing.
    m[1] = 4;
    s.receive(&frame(RMAC, router(), global_of(&syn), 64, &m), T);
    m.truncate(8);
    m.extend(&syn[14..74]);
    s.receive(&frame(RMAC, router(), global_of(&syn), 64, &m[..50]), T);
    assert_eq!(s.connected(c, T), Poll::Pending);
    s.receive(&frame(RMAC, router(), global_of(&syn), 64, &m), T);
    assert_eq!(s.connected(c, T), Poll::Ready(Err(Error::Refused)));
    let mut s = stack(MAC, 7);
    assert_eq!(s.connect(far(), 80, 0), Err(Error::NoNetwork));
}

#[test]
fn this_machine_talks_to_itself() {
    // With no card and no address too.
    let mut s = stack([0; 6], 7);
    let door = s.listen(Addr::ANY, false, 8080).unwrap();
    assert_eq!(s.listen(Addr::ANY4, false, 8080), Err(Error::BadArgument));
    for to in [Addr::LOCAL, Addr::LOCAL4] {
        let c = s.connect(to, 8080, 10).unwrap();
        drain(&mut s, 10);
        assert_eq!(s.connected(c, 10), Poll::Ready(Ok(())));
        let k = s.accept(door).unwrap();
        assert_eq!(s.info(k).unwrap().local, (to, 8080));
        assert_eq!(s.info(k).unwrap().remote.0, to);
        s.send(c, &[5; 9000], 10).unwrap();
        for _ in 0..10 {
            drain(&mut s, 10);
        }
        assert_eq!(all(&mut s, k, 10), [5; 9000]);
        s.abort(c);
        drain(&mut s, 10);
        assert_eq!(s.connected(k, 10), Poll::Ready(Err(Error::Closed)));
        s.close(k, 10);
    }
    let c = s.connect(Addr::LOCAL, 1, 20).unwrap();
    drain(&mut s, 20);
    assert_eq!(s.connected(c, 20), Poll::Ready(Err(Error::Refused)));
    // From outside, these addresses are not ours.
    let mut s = up();
    let door = s.listen(Addr::ANY, false, 8080).unwrap();
    for (src, dst) in [(peer(), Addr::LOCAL), (Addr::LOCAL, global(&s).unwrap()), (global(&s).unwrap(), global(&s).unwrap())] {
        s.receive(&syn(src, dst, 5000, 8080), T);
        assert!(drain(&mut s, T).is_empty());
    }
    assert!(!s.can_accept(door));
}

fn syn(src: Addr, dst: Addr, sport: u16, dport: u16) -> Vec<u8> {
    segment(src, dst, &TcpHead { sport, dport, seq: 100, ack: 0, flags: SYN, window: 1000, mss: 1440, scale: 0 }, &[])
}

fn segment(src: Addr, dst: Addr, h: &TcpHead, data: &[u8]) -> Vec<u8> {
    let mut f = vec![0u8; FRAME];
    let at = wire::tcp_data_at(h);
    f[at..at + data.len()].copy_from_slice(data);
    let n = wire::put_tcp(&mut f, &Route { src_mac: PEER_MAC, dst_mac: MAC, src, dst }, h, data.len());
    f.truncate(n);
    f
}

#[test]
fn a_flood_of_syns_leaves_room() {
    let mut s = up();
    let me = global(&s).unwrap();
    s.receive(&says(PEER_MAC, peer(), me), T);
    let door = s.listen(Addr::ANY, false, 80).unwrap();
    for i in 0..200 {
        s.receive(&syn(peer(), me, 1000 + i, 80), T);
    }
    let held = |s: &Stack| s.socks.iter().filter(|t| t.uses(80)).count();
    assert_eq!(held(&s), 8);
    assert!(s.connect(far(), 80, T).is_ok(), "other connections still begin");
    // Nobody answers the SYN-ACKs: gone in 15 s, with no RST.
    for t in (T..T + 16_000).step_by(100) {
        drain(&mut s, t);
    }
    assert_eq!(held(&s), 0);
    // One that does answer: with data in the same segment.
    let now = T + 16_000;
    s.receive(&syn(peer(), me, 2000, 80), now);
    let ask = drain(&mut s, now);
    if let Some(m) = ask.iter().find_map(|f| icmp(f).filter(|m| m.4[0] == 135)) {
        assert_eq!(m.4[8..24], peer().0);
        s.receive(&says(PEER_MAC, peer(), me), now);
    }
    let mut out = ask;
    out.extend(drain(&mut s, now));
    let h = out.iter().filter_map(|f| wire::tcp(&wire::ipv6(&f[14..])?)).map(|t| t.h).next_back().unwrap();
    assert_eq!((h.flags, h.ack, h.mss, h.scale, h.sport), (SYN | ACK, 101, 1440, 0, 80));
    let mut reply = TcpHead { sport: 2000, dport: 80, seq: 101, ack: h.seq, flags: ACK, window: 1000, mss: 0, scale: 0 };
    s.receive(&segment(peer(), me, &reply, b"early"), now);
    assert!(!s.can_accept(door), "it does not know our number");
    reply.ack = h.seq.wrapping_add(1);
    s.receive(&segment(peer(), me, &reply, b"hello"), now);
    let k = s.accept(door).unwrap();
    assert_eq!(all(&mut s, k, now), b"hello");
    // One that is there but not accepted ends with its listener.
    s.receive(&syn(peer(), me, 2001, 80), now);
    s.unlisten(door);
    assert_eq!(s.info(k).unwrap().state, Poll::Ready(Ok(())), "the accepted one goes on");
    s.receive(&segment(peer(), me, &TcpHead { flags: RST, ..reply }, &[]), now);
}

#[test]
fn datagrams() {
    let mut l = Link::new();
    let (me, to) = (global(&l.a).unwrap(), global(&l.b).unwrap());
    let p = l.a.udp_open(0).unwrap();
    l.b.udp_open(7).unwrap();
    assert_eq!(l.a.udp_max(to, T), 1452);
    assert_eq!(l.a.udp_send(p, to, 7, &[1; 1453], T), Err(Error::BadArgument));
    assert_eq!(l.a.udp_send_from((peer(), p), (to, 7), b"x", T), Err(Error::BadArgument), "not our address");
    l.a.udp_send(p, to, 7, &[1; 1452], T).unwrap();
    l.run();
    let mut b = [0; 1500];
    assert_eq!(l.b.udp_take(&mut b), Some(Received { lport: 7, dst: to, src: me, sport: p, len: 1452, asked: false }));
    // From the link's own address, to the other's.
    let ll = l.b.addrs6().next().unwrap();
    l.a.udp_send(p, ll, 7, b"near", T).unwrap();
    l.run();
    assert_eq!(l.b.udp_take(&mut b).unwrap().src, l.a.addrs6().next().unwrap());
}

#[test]
fn connections_that_began_before_a_smaller_link_was_found() {
    // The way from a to b takes 1300 bytes; b calls a too, so that a has
    // one that begins on each side.
    let mut l = Link::new();
    let (me, to) = (global(&l.a).unwrap(), global(&l.b).unwrap());
    let (door, back) = (l.b.listen(to, false, 80).unwrap(), l.a.listen(me, false, 81).unwrap());
    let one = l.a.connect(to, 80, l.now).unwrap();
    l.run();
    // These two stay half open: what a sends is held back.
    let two = l.a.connect(to, 80, l.now).unwrap();
    let mut held = drain(&mut l.a, l.now);
    let three = l.b.connect(me, 81, l.now).unwrap();
    for f in drain(&mut l.b, l.now) {
        l.a.receive(&f, l.now);
    }
    held.extend(drain(&mut l.a, l.now));
    l.a.send(one, &[1; 5000], l.now).unwrap();
    let too_big = |l: &mut Link, f: &[u8]| {
        let mut m = vec![2, 0, 0, 0, 0, 0, 5, 20];
        m.extend(&f[14..400]);
        l.a.receive(&frame(RMAC, router(), me, 64, &m), l.now);
    };
    let first = drain(&mut l.a, l.now).into_iter().find(|f| f.len() == FRAME).unwrap();
    too_big(&mut l, &first);
    assert_eq!(l.a.mtu_to(to, l.now), 1300);
    held.iter().for_each(|f| l.b.receive(f, l.now));
    l.largest = 0;
    l.run();
    let (four, five, six) = (l.b.accept(door).unwrap(), l.b.accept(door).unwrap(), l.a.accept(back).unwrap());
    l.a.send(two, &[2; 5000], l.now).unwrap();
    l.a.send(six, &[3; 5000], l.now).unwrap();
    l.run();
    assert_eq!((all(&mut l.b, four, l.now), all(&mut l.b, five, l.now)), (vec![1; 5000], vec![2; 5000]));
    assert_eq!((all(&mut l.b, three, l.now), l.largest), (vec![3; 5000], 1314));
    // One whose size was not lowered (the way was forgotten, then found by
    // another) is told as well, though the size is known.
    l.now += 600_000;
    let late = l.a.connect(to, 80, l.now).unwrap();
    l.run();
    let other = l.b.accept(door).unwrap();
    l.a.path_is(to, 1300, l.now);
    l.a.send(late, &[4; 5000], l.now).unwrap();
    let f = drain(&mut l.a, l.now).into_iter().find(|f| f.len() == FRAME).unwrap();
    too_big(&mut l, &f);
    l.largest = 0;
    l.run();
    assert_eq!((all(&mut l.b, other, l.now), l.largest), (vec![4; 5000], 1314));
}

#[test]
fn what_is_said_of_datagrams_must_be_true() {
    let mut l = Link::new();
    let (me, to) = (global(&l.a).unwrap(), global(&l.b).unwrap());
    l.b.udp_open(7).unwrap();
    let door = l.b.listen(to, false, 80).unwrap();
    let c = l.a.connect(to, 80, l.now).unwrap();
    let p = l.a.udp_open(0).unwrap();
    l.run();
    l.b.accept(door).unwrap();
    l.a.udp_send(p, to, 7, &[1; 1400], l.now).unwrap();
    let f = drain(&mut l.a, l.now).pop().unwrap();
    let big = |l: &mut Link, at: usize, v: u8| {
        let mut m = vec![2, 0, 0, 0, 0, 0, 5, 20];
        m.extend(&f[14..200]);
        m[at] ^= v;
        l.a.receive(&frame(RMAC, router(), me, 64, &m), l.now);
        l.a.mtu_to(to, l.now)
    };
    // To another address, another port, from another port of ours.
    for at in [8 + 39, 8 + 43, 8 + 41] {
        assert_eq!(big(&mut l, at, 1), 1500);
    }
    assert_eq!(l.a.mtu_to(Addr([&to.0[..15], &[to.0[15] ^ 1]].concat().try_into().unwrap()), l.now), 1500);
    assert_eq!(big(&mut l, 1, 0), 1300);
    // The connection there goes on as it was.
    l.a.send(c, &[1; 3000], l.now).unwrap();
    l.largest = 0;
    l.run();
    assert_eq!(l.largest, FRAME);
}

#[test]
fn a_card_that_takes_nothing_does_not_stop_this_machine() {
    let mut s = up();
    let me = global(&s).unwrap();
    let door = s.listen(Addr::ANY, false, 8080).unwrap();
    let (c, d) = (s.connect(me, 8080, T).unwrap(), s.connect(peer(), 80, T).unwrap());
    s.udp_open(5000).unwrap();
    let mut out = [0u8; FRAME];
    s.deliver_own(T, &mut out);
    assert_eq!((s.connected(c, T), s.connected(d, T)), (Poll::Ready(Ok(())), Poll::Pending));
    let k = s.accept(door).unwrap();
    s.send(c, &[5; 9000], T).unwrap();
    s.deliver_own(T, &mut out);
    assert_eq!(all(&mut s, k, T), [5; 9000]);
    // What is for the wire waits for the card.
    assert!(!sent(&mut s, T, 135).is_empty());
}

#[test]
fn one_machine_cannot_take_every_connection() {
    let mut s = up();
    for _ in 12..64 {
        let b: Box<Buffer> = vec![0u8; TCP_BUF].into_boxed_slice().try_into().unwrap();
        s.give_buffer(Box::leak(b));
    }
    let me = global(&s).unwrap();
    s.arp.learn(peer(), PEER_MAC, T, true);
    let door = s.listen(Addr::ANY, false, 80).unwrap();
    let mut held = Vec::new();
    let mut last = None;
    for i in 0..100 {
        s.receive(&syn(peer(), me, 1000 + i, 80), T);
        let Some(h) = drain(&mut s, T).iter().filter_map(|f| wire::tcp(&wire::ipv6(&f[14..])?)).map(|t| t.h).next_back() else { break };
        let reply = TcpHead { sport: 1000 + i, dport: 80, seq: 101, ack: h.seq.wrapping_add(1), flags: ACK, window: 1000, mss: 0, scale: 0 };
        s.receive(&segment(peer(), me, &reply, &[]), T);
        held.push(s.accept(door).unwrap());
        last = Some(reply);
    }
    assert_eq!(held.len(), 48);
    let ours: Vec<_> = (0..16).map(|_| s.connect(far(), 80, T).unwrap()).collect();
    ours.iter().for_each(|&c| s.abort(c));
    // Those that are asked and say nothing are given up; one that answers
    // is not, nor one nobody asks.
    let (asked, quiet) = (*held.last().unwrap(), held[0]);
    held[1..].iter().for_each(|&k| s.keep_alive(k, 10_000, 1000, 3));
    let reply = last.unwrap();
    let mut questions = Vec::new();
    for now in (T..T + 60_000).step_by(100) {
        for f in drain(&mut s, now) {
            let Some(p) = wire::ipv6(&f[14..]) else { continue };
            if p.proto == wire::ICMP6 && p.data[0] == 135 && p.data[8..24] == peer().0 {
                s.receive(&says(PEER_MAC, peer(), me), now);
            }
            let Some(t) = wire::tcp(&p).filter(|t| t.h.dport == reply.sport && p.proto == wire::TCP) else { continue };
            questions.push((now, t.h.flags, t.h.seq, t.h.ack, t.data.len()));
            s.receive(&segment(peer(), me, &reply, &[]), now);
        }
    }
    assert_eq!(questions.len(), 5, "{questions:?}");
    assert!(questions.iter().all(|q| q.1 == ACK && q.2 == reply.ack.wrapping_sub(1) && q.3 == 101 && q.4 == 0));
    assert_eq!((s.info(asked).unwrap().state, s.info(quiet).unwrap().state), (Poll::Ready(Ok(())), Poll::Ready(Ok(()))));
    assert_eq!(s.info(held[1]).unwrap().state, Poll::Ready(Err(Error::TimedOut)));
}

#[test]
fn two_stacks_say_they_are_still_there() {
    let mut l = Link::new();
    let to = global(&l.b).unwrap();
    let door = l.b.listen(to, false, 80).unwrap();
    let c = l.a.connect(to, 80, l.now).unwrap();
    l.run();
    let k = l.b.accept(door).unwrap();
    l.a.keep_alive(c, 5000, 1000, 2);
    for _ in 0..600 {
        l.now += 100;
        l.run();
    }
    assert_eq!(l.a.connected(c, l.now), Poll::Ready(Ok(())));
    l.a.send(c, b"still", l.now).unwrap();
    l.run();
    assert_eq!(all(&mut l.b, k, l.now), b"still");
}

#[test]
fn ipv6_alone_is_believed_when_dhcp_had_its_time() {
    let mut s = up();
    assert!(s.online(T) && !s.ready(T) && s.ready(T + 2100));
    // The clock does not ask yet for a name that may be on IPv4 only.
    let mut c = ntp::Client::new();
    c.step(&ntp::Choice::new(), &mut s, T);
    assert!(drain(&mut s, T).is_empty());
    c.step(&ntp::Choice::new(), &mut s, T + 2100);
    assert!(!drain(&mut s, T + 2100).is_empty());
    s.new_link(T + 9000);
    drain(&mut s, T + 9000);
    assert!(!s.ready(T + 9001));
}

#[test]
fn the_cable_was_put_in() {
    let mut s = up();
    let own: Vec<_> = s.addrs6().collect();
    // Long after boot, with a router all the time and then none.
    let now = T + 60_000;
    s.receive(&advert(0, &[]), now);
    drain(&mut s, now);
    s.new_link(now + 100);
    let out: Vec<_> = drain(&mut s, now + 100).iter().filter_map(|f| icmp(f)).collect();
    let kinds: Vec<_> = out.iter().map(|m| m.4[0]).collect();
    assert_eq!(kinds, [143, 135, 135, 133], "groups, whether our addresses are free, routers");
    assert!(own.iter().all(|a| out.iter().any(|m| m.4[0] == 135 && m.4[8..24] == a.0)));
    assert!(s.addrs6().next().is_none() && s.starting6());
    // The same network: the same addresses, once nobody else had them.
    s.receive(&usual(), now + 200);
    drain(&mut s, now + 2000);
    assert_eq!(s.addrs6().collect::<Vec<_>>(), own);
    assert_eq!(s.from(far(), now + 2000), Some(own[1]));
    // Another one: its address is used, not the old one.
    s.new_link(now + 3000);
    drain(&mut s, now + 3000);
    s.receive(&advert(1800, &[prefix("2600:77::", 0xc0, 7200, 3600)]), now + 3100);
    for t in (3100..6000).step_by(100) {
        drain(&mut s, now + t);
    }
    assert!(s.from(far(), now + 6000).unwrap().within(a("2600:77::"), 64));
}

/// `n` random numbers from a simple generator.
struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n.max(1) as u64) as usize
    }
}

#[test]
fn hostile_frames_never_panic() {
    let mut r = Rng(0x1234_5678_9abc_def1);
    let mut s = up();
    let me = global(&s).unwrap();
    let door = s.listen(Addr::ANY, false, 80).unwrap();
    s.udp_open(53).unwrap();
    s.receive(&says(PEER_MAC, peer(), me), T);
    let c = s.connect(peer(), 80, T).unwrap();
    let sent = drain(&mut s, T).pop().unwrap();
    let mut now = T;
    for i in 0..30_000 {
        now += r.below(200) as u64;
        let any = [me, peer(), router(), far(), Addr::NODES, me.solicited(), Addr::ANY, Addr::LOCAL];
        let (src, dst) = (any[r.below(8)], any[r.below(8)]);
        let mut f = match r.below(6) {
            0 => {
                // ICMPv6 of any kind, with a good checksum.
                let mut m: Vec<u8> = (0..8 + r.below(200)).map(|_| r.below(256) as u8).collect();
                m[0] = [1, 2, 3, 4, 128, 129, 130, 133, 134, 135, 136, 137][r.below(12)];
                m[1] = r.below(5) as u8 / 3;
                if r.below(2) == 0 {
                    // Options of believable sizes.
                    (24..m.len()).step_by(8).for_each(|k| _ = m.get_mut(k + 1).map(|b| *b = r.below(4) as u8));
                }
                if r.below(3) == 0 && m.len() > 60 {
                    let n = m.len() - 8;
                    m[8..].copy_from_slice(&sent.iter().skip(14).cycle().take(n).copied().collect::<Vec<_>>());
                }
                frame(PEER_MAC, src, dst, [255, 1, 64][r.below(3)], &m)
            }
            1 => usual(),
            2 => segment(
                src,
                dst,
                &TcpHead { sport: 80 + r.below(3) as u16, dport: 80, seq: r.0 as u32, ack: r.0 as u32 >> 3, flags: r.below(64) as u8, window: r.0 as u16, mss: 0, scale: 0 },
                &vec![1; r.below(600)],
            ),
            3 => {
                // Any chain of extension headers.
                let next = [0, 43, 44, 60, 6, 17, 58, 59][r.below(8)];
                let data: Vec<u8> = (0..r.below(120)).map(|_| [0, 43, 44, 60, 1, 2, 58, 17][r.below(8)]).collect();
                let mut p = packet(next, &data);
                p[24..40].copy_from_slice(&me.0);
                [&MAC[..], &PEER_MAC, &[0x86, 0xdd], &p].concat()
            }
            4 => neighbour([135, 136][r.below(2)], PEER_MAC, src, dst, any[r.below(8)], r.below(256) as u8, &[1 + r.below(2) as u8, r.below(3) as u8, 2, 2, 3, 4, 5, 6]),
            _ => {
                let n = 14 + r.below(1500);
                (0..n).map(|k| if k == 12 { 0x86 } else if k == 13 { 0xdd } else { r.below(256) as u8 }).collect()
            }
        };
        if r.below(4) == 0 {
            let k = r.below(f.len());
            f[k] ^= 1 << r.below(8);
        }
        if r.below(20) == 0 {
            f.truncate(r.below(f.len()));
        }
        s.receive(&f, now);
        assert!(drain(&mut s, now).len() < 80, "frame {i}");
        if let Some(k) = s.accept(door) {
            s.abort(k);
        }
    }
    s.abort(c);
    assert!(s.addrs6().count() <= 9 && ENTRIES == 16);
    // It still works.
    s.new_card(MAC);
    for t in (0..=T).step_by(50) {
        if t == 1500 {
            s.receive(&usual(), now + t);
        }
        drain(&mut s, now + t);
    }
    assert!(s.first6(far(), now + T));
}

#[test]
fn the_wall_is_the_same_over_ipv6() {
    let mut l = Link::new();
    l.b.set_wall(true);
    let (me, to) = (global(&l.a).unwrap(), global(&l.b).unwrap());
    let door = l.b.listen(Addr::ANY, false, 80).unwrap();
    let (p, q) = (l.a.udp_open(0).unwrap(), l.b.udp_open(7).unwrap());
    let mut b = [0; 16];
    let near = l.b.addrs6().next().unwrap();
    for near in [to, near] {
        let (s, none) = (l.a.connect(near, 80, l.now).unwrap(), l.a.connect(near, 81, l.now).unwrap());
        l.a.udp_send(p, near, 7, b"x", l.now).unwrap();
        l.run();
        // Its neighbour is found and answers pings, and says nothing else.
        assert_eq!((l.a.connected(s, l.now), l.a.connected(none, l.now)), (Poll::Pending, Poll::Pending));
        assert!(!l.b.can_accept(door) && l.b.udp_take(&mut b).is_none());
        l.a.abort(s);
        l.a.abort(none);
    }
    let ping = l.a.ping(to, l.now).unwrap();
    l.run();
    assert!(matches!(l.a.ping_poll(ping, l.now), Poll::Ready(Ok(_))));
    // An answer comes in; and what is let in.
    l.b.udp_send(q, me, p, b"hello", l.now).unwrap();
    l.run();
    l.a.udp_send(p, to, 7, b"hi", l.now).unwrap();
    l.run();
    assert!(l.b.udp_take(&mut b).unwrap().asked);
    l.b.let_in(door, true);
    let s = l.a.connect(to, 80, l.now).unwrap();
    l.run();
    assert_eq!(l.a.connected(s, l.now), Poll::Ready(Ok(())));
}
