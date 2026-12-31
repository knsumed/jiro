//! The chips' life against a model of their registers, and what the frames'
//! descriptors must hold. tests/usb/rtwifi.py has a whole stick.

use super::*;
use crate::wifi::frame::Rates;
use core::pin::pin;
use core::task::{Context, Waker};
use std::vec;
use std::vec::Vec;

pub const MAC: Mac = [0, 0xE0, 0x4C, 1, 2, 3];
pub const AP: Mac = [2, 0, 0, 0, 9, 1];

/// Registers that remember, with the bits that change by themselves.
struct Air {
    m: Vec<u8>,
    fuse: Vec<u8>,
    program: Vec<u8>,
    image: Vec<u8>,
    rf: [[u32; 256]; 2],
    /// It answers no more after so many requests.
    left: usize,
    asked: usize,
}

/// `m` as the factory writes it.
pub fn fuses(m: &[u8]) -> Vec<u8> {
    let mut out = vec![];
    for (block, b) in m.chunks(8).enumerate() {
        let words: Vec<usize> = (0..4).filter(|w| b[2 * w..2 * w + 2] != [0xFF, 0xFF]).collect();
        if words.is_empty() {
            continue;
        }
        let skip = words.iter().fold(15, |s, w| s & !(1 << w)) as u8;
        if block < 15 {
            out.push((block as u8) << 4 | skip);
        } else {
            out.extend([(block as u8 & 7) << 5 | 15, (block as u8 >> 3) << 4 | skip]);
        }
        words.iter().for_each(|w| out.extend(&b[2 * w..2 * w + 2]));
    }
    out.resize(1024, 0xFF);
    out
}

impl Air {
    fn new(model: Model) -> Air {
        let head: u16 = match model {
            Model::R92c => 0x88C1,
            Model::R88e => 0x88E1,
            Model::R88f => 0x88F1,
            Model::R12a => 0x9501,
            Model::R21a => 0x2101,
            _ => 0x92E1,
        };
        let mut program = vec![0; 9000];
        program.iter_mut().enumerate().for_each(|(i, b)| *b = (i * 7) as u8);
        program[..2].copy_from_slice(&head.to_le_bytes());
        let mut rom = [0xFFu8; 512];
        let at = match model {
            Model::R92c => 0x16,
            Model::R21a => 0x107,
            _ => 0xD7,
        };
        rom[at..at + 6].copy_from_slice(&MAC);
        let mut a = Air { m: vec![0; 65536], fuse: fuses(&rom), program, image: vec![0; 32768], rf: [[0; 256]; 2], left: usize::MAX, asked: 0 };
        a.m[4] = 2;
        a.m[6] = 2;
        a
    }

    fn get(&self, r: u16) -> u32 {
        le32(&self.m[r as usize..], 0)
    }

    fn put(&mut self, r: u16, b: &[u8]) {
        let at = r as usize;
        if (0x1000..0x2000).contains(&at) {
            let to = (self.m[0x82] as usize & 7) * 4096 + at - 0x1000;
            self.image[to..to + b.len()].copy_from_slice(b);
            return;
        }
        self.m[at..at + b.len()].copy_from_slice(b);
        self.m[5] &= !1;
        self.m[0x1E3] &= 0x3F;
        // Its program takes each message.
        self.m[0x1CC] = 0;
        self.m[0x226] &= !1;
        if at == 0x30 && self.m[0x33] & 0x80 == 0 {
            let i = (self.get(0x30) >> 8 & 0x3FF) as usize;
            (self.m[0x30], self.m[0x33]) = (self.fuse[i], self.m[0x33] | 0x80);
        }
        if self.image[..self.program.len() - 32] == self.program[32..] {
            self.m[0x80] |= 0x44;
        }
        for c in 0..2 {
            let v = self.get(0x840 + 4 * c as u16);
            self.rf[c][(v >> 20 & 0xFF) as usize] = v & 0xF_FFFF;
            let i = self.get(0x824 + 8 * c as u16) >> 23 & 0xFF;
            let v = self.rf[c][i as usize].to_le_bytes();
            self.m[0x8A0 + 4 * c..0x8A4 + 4 * c].copy_from_slice(&v);
            // Those of the first chips of 802.11ac are elsewhere.
            let v = self.get(0xC90 + 0x200 * c as u16);
            if v != 0 {
                self.rf[c][(v >> 20) as usize & 0xFF] = v & 0xF_FFFF;
                let v = self.rf[c][self.m[0x8B0] as usize].to_le_bytes();
                self.m[0xD08 + 0x40 * c..0xD0C + 0x40 * c].copy_from_slice(&v);
            }
        }
    }

    /// Lets `life` go on for so many ms.
    fn go(&mut self, b: &Bus, life: &mut core::pin::Pin<&mut impl Future<Output = ()>>, now: &mut u64, ms: u64) -> bool {
        for _ in 0..ms {
            *now += 1;
            b.set_now(*now);
            for _ in 0..500 {
                if life.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_ready() {
                    return false;
                }
                let mut buf = [0; CHUNK];
                let Some(op) = b.take(&mut buf) else { break };
                self.asked += 1;
                if self.asked > self.left {
                    b.done(None);
                    continue;
                }
                match op {
                    Op::Read(r, n) => b.done(Some(&self.m[r as usize..][..n as usize])),
                    Op::Write(r, n) => {
                        self.put(r, &buf[..n]);
                        b.done(Some(&[]));
                    }
                    Op::File(name, at) => {
                        assert!(name.starts_with("/arcane/system/firmware/rtl8") || name.starts_with("/arcane/system/firmware/rtw88"));
                        let rest = &self.program[(at as usize).min(self.program.len())..];
                        b.done(Some(&rest[..rest.len().min(CHUNK)]));
                    }
                    Op::Bulk(_) | Op::Wait(_) | Op::Rings => b.done(Some(&[])),
                }
            }
        }
        true
    }
}

const ALL: [Model; 6] = [Model::R92c, Model::R88e, Model::R88f, Model::R92e, Model::R12a, Model::R21a];

pub fn peer(ht: bool) -> Peer {
    let mut rates = Rates { len: 12, r: RATES };
    rates.r[0] |= 0x80;
    Peer { bssid: AP, aid: 1, rates, ht, wide: 20, short_slot: true, short_preamble: true, interval: 100 }
}

#[test]
fn each_starts_and_joins() {
    for model in ALL {
        let b = Bus::new(model, Wires::Usb { outs: 2, mps: 512 });
        let mut air = Air::new(model);
        let mut now = 0;
        let mut life = pin!(run(&b));
        assert!(air.go(&b, &mut life, &mut now, 3000), "{model:?} {:?} at {}", b.fault(), b.step());
        assert_eq!(b.mac(), Some(MAC), "{model:?} at {}", b.step());
        assert_eq!(air.image[..8968], air.program[32..], "{model:?}");
        assert!(!b.has_room());
        b.tune(11, None);
        assert!(air.go(&b, &mut life, &mut now, 50) && b.ready());
        assert_eq!(air.rf[0][0x18] & 0xFF, 11, "{model:?}");
        b.tune(6, Some(peer(true)));
        assert!(air.go(&b, &mut life, &mut now, 200) && b.ready());
        assert_eq!(air.m[0x618..0x61E], AP);
        assert_eq!(air.rf[0][0x18] & 0xFF, 6, "{model:?}");
        if model.is_first() {
            // The switch between the bands, the rates for its program, and
            // about the power that the factory measured: here nothing.
            assert_eq!((air.get(0x8AC) & 0x0030_03C3, air.get(0x454) & 0x80), (0x0030_0200, 0));
            assert_eq!(air.get(0x1D0 + 4 * 2), 0x4003_0040, "{model:?}");
            assert!(air.m[0xC20..0xC34].iter().all(|p| (20..=63).contains(p)), "{:?}", &air.m[0xC20..0xC34]);
        }
        // It looks after itself, for a minute.
        assert!(air.go(&b, &mut life, &mut now, 60_000));

        // Data goes to the last pipe, its descriptor adds up.
        let mut f = vec![0x88, 0x41, 0, 0];
        f.extend(AP.iter().chain(&MAC).chain(&AP).chain(&[0x50, 1, 0, 0]));
        f.extend([7; 100]);
        let mut out = [0; OUT_MAX];
        let (pipe, n) = b.wrap(&f, true, &mut out).unwrap();
        let head = if matches!(model, Model::R92c | Model::R88e) { 32 } else { 40 };
        assert_eq!((pipe, n), (1, head + f.len()));
        assert_eq!(out[head..n], f);
        assert_eq!(out[..32].chunks(2).fold(0, |s, p| s ^ u16::from_le_bytes([p[0], p[1]])), 0);
        assert_eq!(b.wrap(&f, false, &mut out).unwrap().0, 0);
        assert!(b.wrap(&[0; 23], true, &mut out).is_none());
        assert!(b.wrap(&[0; OUT_MAX - 20], true, &mut out).is_none());
    }
}

/// rtw88xxa_read_usb_type: how many radios an RTL8812AU has is in bytes 1019
/// and 1018 of its memory, bits 5 to 7 and 1 to 3, the first that is not 0.
#[test]
fn radios_of_an_rtl8812au() {
    for (bytes, paths) in [([0xFF, 0xFF], 0x33), ([0x20, 0x40], 0x11), ([0x02, 0], 0x11), ([0x42, 0], 0x33), ([0x11, 0x20], 0x11), ([0, 0], 0x33)] {
        let b = Bus::new(Model::R12a, Wires::Usb { outs: 3, mps: 512 });
        let mut air = Air::new(Model::R12a);
        (air.fuse[1019], air.fuse[1018]) = (bytes[0], bytes[1]);
        let (mut life, mut now) = (pin!(run(&b)), 0);
        assert!(air.go(&b, &mut life, &mut now, 3000));
        b.tune(6, None);
        assert!(air.go(&b, &mut life, &mut now, 50) && b.ready());
        assert_eq!(air.m[0x808], paths, "{bytes:?}");
        assert_eq!(air.rf[1][0x18] & 0xFF, if paths == 0x33 { 6 } else { 0 });
        // rtw88xxa_tx_power_training: from the power of the fastest rate of
        // 802.11n down by 10, by 8 more and by 6 more, not below 2.
        for i in 0..if paths == 0x33 { 2 } else { 1 } {
            let last = air.m[0xC33 + 0x200 * i] as i32;
            assert!(last > 20);
            assert_eq!(air.m[0xC54 + 0x200 * i..][..3], [10, 18, 24].map(|l| (last - l).max(2) as u8), "{last}");
        }
    }
}

/// Wherever it stops to answer, there is one fault and no more questions.
#[test]
fn one_that_falls_silent() {
    for model in ALL {
        for left in (0..6000).step_by(97) {
            let b = Bus::new(model, Wires::Usb { outs: 3, mps: 512 });
            let mut air = Air { left, ..Air::new(model) };
            let mut life = pin!(run(&b));
            b.tune(1, Some(peer(false)));
            let on = air.go(&b, &mut life, &mut 0, 3000);
            assert_eq!(on, air.asked <= left, "{model:?} {left}");
            assert_eq!(b.fault().is_some(), !on);
            assert!(air.asked <= left + 1);
        }
        // All registers read as ones, or as zeros.
        for v in [0, 0xFF] {
            let b = Bus::new(model, Wires::Usb { outs: 1, mps: 64 });
            let mut life = pin!(run(&b));
            for now in 0..60_000 {
                b.set_now(now);
                if life.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_ready() {
                    break;
                }
                if b.take(&mut [0; CHUNK]).is_some() {
                    b.done(Some(&[v; 64]));
                }
            }
            assert!(b.fault().is_some(), "{model:?} {v}: at {}", b.step());
        }
    }
}

#[test]
fn a_missing_file_is_named() {
    let b = Bus::new(Model::R88e, Wires::Usb { outs: 2, mps: 512 });
    let mut air = Air { program: vec![], ..Air::new(Model::R88e) };
    air.program = vec![];
    air.image = vec![1; 32768];
    let mut life = pin!(run(&b));
    let mut asked = 0;
    while life.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending() {
        match b.take(&mut [0; CHUNK]) {
            Some(Op::File(..)) => b.done(Some(&[])),
            Some(Op::Write(..)) => panic!("not turned on for nothing"),
            Some(_) => b.done(Some(&[0; 4])),
            None => {}
        }
        asked += 1;
        assert!(asked < 100);
    }
    assert_eq!(b.lacks(), Some("/arcane/system/firmware/rtl8188eufw.bin"));
}

fn listening(model: Model) -> Bus {
    let b = Bus::new(model, Wires::Usb { outs: 2, mps: 512 });
    let goal = Goal { channel: 6, peer: Some(peer(true)) };
    b.want.set(Some(goal));
    b.have.set(Some(goal));
    b.on.set(6);
    b.pace.borrow_mut().start(rate_bits(&peer(true)));
    b
}

#[test]
fn frames_in_one_transfer() {
    for model in ALL {
        let b = listening(model);
        let apart = if matches!(model, Model::R92c | Model::R88e) { 128 } else { 8 };
        let mut t = vec![];
        for (i, len) in [40usize, 200, 24].into_iter().enumerate() {
            t.extend((len as u32 | 4 << 16 | 1 << 26).to_le_bytes());
            t.extend([0; 8]);
            t.extend(4u32.to_le_bytes());
            t.extend([0; 8]);
            let mut status = [0; 32];
            status[4] = (110 - 60) << 1;
            (status[0], status[1]) = (110 - 60, 40);
            t.extend(status);
            t.extend(vec![i as u8; len]);
            t.resize(t.len().next_multiple_of(apart), 0);
        }
        let mut got = vec![];
        b.heard(&mut t.clone(), |f, dbm, ch| got.push((f[0], f.len(), dbm, ch)));
        assert_eq!(got, [(0, 40, -60, 6), (1, 200, -60, 6), (2, 24, -60, 6)], "{model:?}");
        // Cut anywhere, changed anywhere: nothing comes out that was not in.
        let mut seed = 1u32;
        for cut in 0..t.len() {
            let mut one = t[..cut].to_vec();
            b.heard(&mut one, |f, _, _| assert!(f.len() <= cut));
            let mut one = t.clone();
            for _ in 0..4 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let at = (seed >> 8) as usize % one.len();
                one[at] = (seed >> 24) as u8;
            }
            b.heard(&mut one, |f, _, _| assert!(f.len() <= FRAME_MAX));
        }
    }
}

#[test]
fn the_rate_follows_the_air() {
    let b = listening(Model::R88f);
    let start = b.pace.borrow().rate();
    let report = |again: u8| {
        let mut t = vec![8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, again, 0, 0, 0];
        b.heard(&mut t, |_, _, _| panic!("a report is no frame"));
    };
    (0..2000).for_each(|_| report(0));
    let best = b.pace.borrow().rate();
    assert!(best == MCS0 + 7 && best != start);
    (0..2000).for_each(|_| report(3));
    assert_eq!(b.pace.borrow().rate(), 0);
}

#[test]
fn numbers_of_the_sticks() {
    assert_eq!(usb(0x0BDA, 0x8179), Some(Model::R88e));
    assert_eq!(usb(0x0BDA, 0x8176), Some(Model::R92c));
    assert_eq!(usb(0x2357, 0x0108), Some(Model::R92e));
    assert_eq!(usb(0x0BDA, 0xF179), Some(Model::R88f));
    assert_eq!(usb(0x0BDA, 0xC811), Some(Model::R21c));
    assert_eq!(usb(0x0BDA, 0xB812), Some(Model::R22b));
    let mut all: Vec<_> = IDS.iter().flat_map(|i| i.1).collect();
    assert!(all.iter().all(|i| crate::wifi::unknown::usb(i.0, i.1).is_none()));
    let n = all.len();
    all.sort();
    all.dedup();
    assert_eq!(all.len(), n);
}

/// A TP-Link stick with an RTL8188EUS, as lsusb shows it.
#[test]
fn pipes_of_a_stick() {
    let d = [
        9, 2, 39, 0, 1, 1, 0, 0x80, 250, 9, 4, 0, 0, 3, 0xFF, 0xFF, 0xFF, 2, 7, 5, 0x81, 2, 0, 2, 0, 7, 5, 2, 2, 0, 2, 0, 7, 5, 3, 2, 0, 2, 0,
    ];
    let (into, out) = ends(&d).unwrap();
    assert_eq!((into.dci, into.mps), (3, 512));
    assert_eq!(out.map(|e| e.map(|e| e.dci)), [Some(4), Some(6), None]);
    assert!(ends(&d[..25]).is_none());
}
