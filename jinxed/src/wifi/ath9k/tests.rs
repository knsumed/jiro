//! `run` against a small stand-in for the adapter: registers that keep what
//! is written, and the few that answer something else.

use super::super::frame::Rates;
use super::*;
use std::collections::HashMap;
use std::pin::Pin;
use std::task::{Context, Waker};

struct Fake {
    regs: HashMap<u32, u32>,
    commands: Vec<u16>,
    nodes: Vec<Vec<u8>>,
    /// The calibration never ends.
    noisy: bool,
    seq: u8,
}

impl Fake {
    fn new() -> Fake {
        Fake { regs: HashMap::new(), commands: vec![], nodes: vec![], noisy: false, seq: 0 }
    }

    fn read(&self, r: u32) -> u32 {
        let v = self.regs.get(&r).copied().unwrap_or(0);
        match r {
            0x4020 => 0x0014_01FF,
            0x7044 => 2,
            0x9C20 => 1,
            0x2000 => 0xA55A,
            0x2100..0x2400 => eeprom::tests::words().get((r as usize - 0x2100) / 4).copied().unwrap_or(0) as u32,
            0x9860 if !self.noisy => v & !3,
            0x9920 => v & !(1 << 16),
            _ => v,
        }
    }

    /// The answer to a message, if it has one.
    fn hear(&mut self, m: &[u8]) -> Option<Vec<u8>> {
        assert_eq!(be16(m, 2).unwrap() as usize, m.len() - 8);
        let body = &m[8..];
        let id = be16(body, 0).unwrap();
        if m[0] == 0 {
            let r = match id {
                2 => {
                    self.seq += 1;
                    vec![0, 3, body[2], body[3], 0, self.seq, 6, 0, 0, 0]
                }
                5 => vec![0, 6, 1, 0],
                4 => return None,
                _ => panic!("message {id}"),
            };
            return Some([&[0, 0, 0, r.len() as u8, 0, 0, 0, 0][..], &r].concat());
        }
        assert_eq!(m[0], 1);
        self.commands.push(id);
        let words: Vec<u32> = body[4..].chunks_exact(4).map(|c| be32(c, 0).unwrap()).collect();
        let mut r = body[..4].to_vec();
        match id {
            cmd::VERSION => r.extend([0, 1, 0, 4]),
            cmd::READ => words.iter().for_each(|&w| r.extend(self.read(w).to_be_bytes())),
            cmd::WRITE => words.chunks_exact(2).for_each(|w| {
                self.regs.insert(w[0], w[1]);
            }),
            cmd::MODIFY => {
                for w in words.chunks_exact(3) {
                    let v = self.read(w[0]) & !w[2] | w[1];
                    self.regs.insert(w[0], v);
                }
            }
            cmd::NODE => self.nodes.push(body[4..].to_vec()),
            _ => {}
        }
        Some([&[1, 0, 0, r.len() as u8, 0, 0, 0, 0][..], &r].concat())
    }
}

const PEER: Peer = Peer {
    bssid: [2, 0, 0, 0, 0, 9],
    aid: 5,
    rates: Rates { len: 4, r: [0x96, 11, 4, 0x82, 0, 0, 0, 0, 0, 0, 0, 0] },
    ht: true,
    wide: 20,
    short_slot: true,
    short_preamble: true,
    interval: 100,
};

/// Lets both work until nothing moves for `ms`.
fn go(b: &Bus, f: &mut Pin<Box<dyn Future<Output = ()> + '_>>, fake: &mut Fake, now: &mut u64, ms: u64) {
    let mut buf = [0; 512];
    for _ in 0..ms {
        *now += 1;
        b.set_now(*now);
        loop {
            if f.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_ready() {
                return;
            }
            let Some(n) = b.take(&mut buf) else { break };
            if let Some(a) = fake.hear(&buf[..n]) {
                b.told(&a);
            }
        }
    }
}

const READY: [u8; 16] = [0, 0, 0, 8, 0, 0, 0, 0, 0, 1, 0, 33, 6, 0, 9, 0];

#[test]
fn from_its_start_to_a_network() {
    let b = Bus::new();
    let mut f: Pin<Box<dyn Future<Output = ()>>> = Box::pin(run(&b));
    let (mut fake, mut now) = (Fake::new(), 0);
    b.told(&READY);
    go(&b, &mut f, &mut fake, &mut now, 200);
    assert_eq!((b.fault(), b.mac(), b.version.get()), (None, Some([2, 0x15, 0x6D, 1, 2, 3]), (1, 4)));
    // The address, the tables and the power are in the registers.
    assert_eq!((fake.regs[&0x8000], fake.regs[&0x8004] & 0xFFFF), (0x016D_1502, 0x0302));
    assert!(tables::COMMON.iter().all(|(r, _)| fake.regs.contains_key(&(*r as u32))));
    assert_eq!(fake.regs[&0x9934], 0x2828_2828, "15 dBm, and 5 more as the chip counts");

    b.tune(6, None);
    assert!(!b.ready());
    go(&b, &mut f, &mut fake, &mut now, 50);
    assert!(b.ready());
    assert_eq!(fake.regs[&0x9874], 3 << 28 | 2437 * 0x1_0000 / 15);
    // To stay with an access point: a reset, its number, a node of its own.
    fake.commands.clear();
    b.tune(6, Some(PEER));
    go(&b, &mut f, &mut fake, &mut now, 100);
    assert!(b.ready() && fake.commands.contains(&cmd::RATES));
    assert_eq!((fake.regs[&0x8008], fake.regs[&0x800C]), (2, 0x0005_0900));
    assert_eq!((fake.nodes.len(), fake.nodes[1][12], fake.nodes[1][14]), (2, 1, 0));
    // The chip breaks down, and comes back.
    b.told(&[1, 0, 0, 4, 0, 0, 0, 0, 0x10, 3, 0, 0]);
    go(&b, &mut f, &mut fake, &mut now, 100);
    assert!(b.ready());
    // Its calibrations go on, without end or fault.
    go(&b, &mut f, &mut fake, &mut now, 70_000);
    assert!(b.ready());
    // Quiet for good: a command is not answered.
    b.tune(1, None);
    for _ in 0..3000 {
        now += 1;
        b.set_now(now);
        if f.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_ready() {
            break;
        }
    }
    assert_eq!(b.fault(), Some("it does not answer"));
}

#[test]
fn a_chip_that_does_not_work() {
    let b = Bus::new();
    let mut f: Pin<Box<dyn Future<Output = ()>>> = Box::pin(run(&b));
    let (mut fake, mut now) = (Fake::new(), 0);
    fake.noisy = true;
    b.told(&READY);
    go(&b, &mut f, &mut fake, &mut now, 5000);
    assert!(b.fault().unwrap().starts_with("the calibration"));
}

/// One that is on channel 6 with `PEER`.
fn tuned() -> Bus {
    let b = Bus::new();
    b.set_now(1);
    b.ends.set([1, 2, 3, 4, 5, 6, 7, 8, 9]);
    b.tune(6, Some(PEER));
    b.have.set(b.want.get());
    b.on.set(6);
    b
}

fn packed(frame: &[u8]) -> Vec<u8> {
    let mut m = vec![5, 0, 0, 0, 0, 0, 0, 0];
    m.extend([0; 40]);
    (m[16], m[17]) = ((frame.len() >> 8) as u8, frame.len() as u8);
    m[20] = 50;
    m.extend(frame);
    let len = m.len() - 8;
    (m[2], m[3]) = ((len >> 8) as u8, len as u8);
    let mut out = (m.len() as u16).to_le_bytes().to_vec();
    out.extend(TAG_IN.to_le_bytes());
    out.extend(&m);
    out.resize(out.len().next_multiple_of(4), 0);
    out
}

#[test]
fn frames_in_and_out() {
    let b = tuned();
    let mut got = vec![];
    // Two in a transfer; the second has the two bytes after its header.
    let mut second = vec![0x88, 2];
    second.extend([7; 24]);
    second.extend([0xEE, 0xEE]);
    second.extend([9; 10]);
    let all = [packed(&[0x80; 60]), packed(&second)].concat();
    b.heard(&all, |f, signal, channel| got.push((f.to_vec(), signal, channel)));
    assert_eq!((got.len(), got[0].0.len(), got[0].1, got[0].2), (2, 56, -45, 6));
    assert_eq!(got[1].0, [&[0x88, 2][..], &[7; 24], &[9; 6]].concat());
    // One that goes on in the next transfer.
    got.clear();
    let mut long = packed(&[0x80; 1000]).repeat(20);
    long.truncate(AIR + 300);
    b.heard(&long[..AIR], |f, _, _| got.push((f.to_vec(), 0, 0)));
    let before = got.len();
    b.heard(&long[AIR..], |f, _, _| got.push((f.to_vec(), 0, 0)));
    assert!(got.len() <= before + 1 && got.iter().all(|g| g.0 == [0x80; 996]));
    // Anything else: no panic.
    let mut x = 7u32;
    for n in 0..20_000 {
        let mut m = all.clone();
        for _ in 0..3 {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            m[(x >> 8) as usize % 160] = (x >> 20) as u8;
        }
        m.truncate(n % 200);
        b.heard(&m, |_, _, _| {});
        b.told(&m);
    }

    let b = tuned();
    let mut f = vec![0x88, 1, 0, 0];
    f.extend(PEER.bssid);
    f.extend([3; 16]);
    f.extend([1; 5]);
    f[24] = 6;
    let mut to = [0; OUT_MAX];
    let n = b.wrap(&f, true, &mut to).unwrap();
    assert_eq!(n, 4 + (8usize + 12 + 26 + 2 + 5).next_multiple_of(4));
    assert_eq!(&to[..12], &[53, 0, 0x7E, 0x69, 6, 0, 0, 45, 0, 0, 0, 0]);
    assert_eq!(&to[12..24], &[2, 1, 0, 6, 0, 0, 0, 0, 0, 0xFF, 0, 0]);
    assert_eq!(&to[50..57], &[0, 0, 1, 1, 1, 1, 1]);
    // Room for so many, until the adapter says that one is done.
    while b.has_room() {
        b.wrap(&f, true, &mut to).unwrap();
    }
    assert!(b.wrap(&f, true, &mut to).is_none());
    b.told(&[1, 0, 0, 8, 0, 0, 0, 0, 0x10, 7, 0, 0, 1, 3, 0, 1]);
    assert!(b.wrap(&f, true, &mut to).is_some() && to[22] == 3);
    b.set_now(5000);
    assert!(b.has_room());
    assert!(b.wrap(&[0x88; 3000], true, &mut to).is_none());
}

#[test]
fn its_pipes() {
    let end = |a: u8, kind: u8, size: u16| [7, 5, a, kind, size as u8, (size >> 8) as u8, 1];
    let mut d = vec![9, 2, 60, 0, 1, 1, 0, 0x80, 250, 9, 4, 0, 0, 6, 0xFF, 0, 0, 0];
    for e in [end(1, 2, 512), end(0x82, 2, 512), end(0x83, 3, 64), end(4, 3, 64)] {
        d.extend(e);
    }
    d.resize(255, 0);
    let e = ends(&d).unwrap();
    assert_eq!(e.map(|e| (e.dci, e.mps, e.every)), [(7, 64, Some(1)), (8, 64, Some(1)), (5, 512, None), (2, 512, None)]);
    d[39] = 1;
    assert_eq!(ends(&d), None, "one with a length of 1");
    assert_eq!(ends(&[]), None);
}

#[test]
fn rates_without_their_mark() {
    let r = rates(&PEER);
    assert_eq!((r[8], &r[9..14]), (4, &[2, 4, 11, 22, 0][..]));
}
