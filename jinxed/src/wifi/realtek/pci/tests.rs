//! The rings against a card that reads and writes them, around the model of
//! the chip in `ac`.

use super::super::ac::tests::Chip3081;
use super::super::tests::{peer, AP, MAC};
use super::super::{run, Wires, CHUNK};
use super::*;
use core::cell::RefCell;
use core::future::Future;
use core::pin::pin;
use core::task::{Context, Waker};
use std::vec;
use std::vec::Vec;

struct Pc {
    chip: Chip3081,
    /// The memory's address, whose upper half descriptors do not have.
    mem: u64,
    /// The frames sent, by ring.
    sent: [Vec<Vec<u8>>; 3],
    /// It stops to read the rings.
    stuck: bool,
    into: u16,
}

#[derive(Clone, Copy)]
struct Wire<'a>(&'a RefCell<Pc>);

fn at<const N: usize>(p: u64) -> [u8; N] {
    // SAFETY: the tests' memory, which the driver made the descriptors for.
    unsafe { core::ptr::read_unaligned(p as *const [u8; N]) }
}

impl Pc {
    fn full(&self, low: u32) -> u64 {
        let p = self.mem & !0xFFFF_FFFF | low as u64;
        let p = if p < self.mem { p + (1 << 32) } else { p };
        assert!((self.mem..self.mem + MEM).contains(&p), "outside of its memory");
        p
    }

    fn get(&self, r: usize, n: usize) -> u32 {
        self.chip.m[r..r + n].iter().rev().fold(0, |v, b| v << 8 | *b as u32)
    }

    /// What the descriptor at `d` names.
    fn fetch(&self, d: u64) -> Vec<u8> {
        let d: [u8; 16] = at(d);
        let half = |i: usize| (u16::from_le_bytes([d[i], d[i + 1]]) as usize, self.full(super::super::le32(&d, i / 4 + 1)));
        let ((head, from), (len, rest)) = (half(0), half(8));
        assert_eq!((head, rest), (48, from + 48));
        assert_eq!(u16::from_le_bytes([d[2], d[3]]) & 0x7FFF, (len as u16 + 48).div_ceil(128));
        (0..head + len).map(|i| at::<1>(from + i as u64)[0]).collect()
    }

    fn wrote(&mut self, r: usize) {
        if r == 0x383 && self.chip.m[0x383] & 0x10 != 0 {
            self.chip.m[0x383] &= !0x10;
            let b = self.fetch(self.full(self.get(0x308, 4)));
            self.chip.bulk(&b);
        }
        if r == 0x39C {
            [0x132E, 0x3B2, 0x3AA, 0x3B6].into_iter().for_each(|r| self.chip.m[r..r + 2].fill(0));
            self.into = 0;
        }
        for (i, ring) in RINGS.iter().enumerate() {
            if r != ring.index as usize || self.stuck {
                continue;
            }
            let ours = self.get(r, 2) as u16;
            let mut read = self.get(r + 2, 2) as u16;
            while read != ours {
                let b = self.fetch(self.full(self.get(ring.base as usize, 4)) + 16 * read as u64);
                if i == 0 {
                    self.chip.bulk(&b);
                }
                self.sent[i].push(b);
                read = (read + 1) % self.get(ring.len as usize, 2) as u16;
            }
            self.chip.m[r + 2..r + 4].copy_from_slice(&read.to_le_bytes());
        }
    }

    /// A frame comes in, if there is a buffer.
    fn comes(&mut self, f: &[u8]) -> bool {
        let next = (self.into + 1) % INTO;
        if next == self.get(0x3B4, 2) as u16 {
            return false;
        }
        let d: [u8; 8] = at(self.full(self.get(0x338, 4)) + 8 * self.into as u64);
        assert_eq!(d[..4], [0, 0x20, 0, 0]);
        let to = self.full(super::super::le32(&d, 1));
        let mut b = vec![];
        b.extend((f.len() as u32 | 4 << 16 | 1 << 26).to_le_bytes());
        b.extend([0; 8]);
        b.extend(4u32.to_le_bytes());
        b.extend([0; 40]);
        (b[25], b[26]) = (60, 60);
        b.extend(f);
        // SAFETY: the driver's buffer, of that size.
        unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), to as *mut u8, b.len()) };
        self.into = next;
        self.chip.m[0x3B6..0x3B8].copy_from_slice(&next.to_le_bytes());
        true
    }
}

impl Regs for Wire<'_> {
    fn r8(&self, at: u64) -> u8 {
        self.0.borrow().get(at as usize, 1) as u8
    }
    fn r16(&self, at: u64) -> u16 {
        self.0.borrow().get(at as usize, 2) as u16
    }
    fn r32(&self, at: u64) -> u32 {
        self.0.borrow().get(at as usize, 4)
    }
    fn w8(&self, at: u64, v: u8) {
        self.put(at, &[v])
    }
    fn w16(&self, at: u64, v: u16) {
        self.put(at, &v.to_le_bytes())
    }
    fn w32(&self, at: u64, v: u32) {
        self.put(at, &v.to_le_bytes())
    }
    fn delay(&self, _: u32) {}
}

impl Wire<'_> {
    fn put(&self, at: u64, b: &[u8]) {
        let mut p = self.0.borrow_mut();
        p.chip.put(at as u16, b);
        p.wrote(at as usize);
    }
}

/// Memory for a card, aligned as frames are.
fn memory() -> (Vec<u8>, u64) {
    let v = vec![0xAA; MEM as usize + 4096];
    let at = (v.as_ptr() as u64).next_multiple_of(4096);
    (v, at)
}

fn go(card: &Card<Wire>, b: &Bus, life: &mut core::pin::Pin<&mut impl Future<Output = ()>>, now: &mut u64, ms: u64) -> bool {
    for _ in 0..ms {
        *now += 1;
        b.set_now(*now);
        for _ in 0..20 {
            if life.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_ready() {
                return false;
            }
            let mut buf = [0; CHUNK];
            match b.take(&mut buf) {
                None => break,
                Some(Op::File(_, at)) => {
                    let p = card.regs.0.borrow().chip.program.clone();
                    b.done(Some(&p[(at as usize).min(p.len())..p.len().min(at as usize + CHUNK)]));
                }
                Some(Op::Wait(_)) => b.done(Some(&[])),
                Some(op) => {
                    let n = if let Op::Write(_, n) | Op::Bulk(n) = op { n } else { 0 };
                    card.serve(b, op, &buf[..n]);
                }
            }
        }
    }
    true
}

#[test]
fn a_card_starts_and_talks() {
    for (id, wiring) in [(0xC821, 0), (0xB822, 3), (0xC822, 1)] {
        let model = card(0x10EC, id).unwrap();
        let (_keep, mem) = memory();
        let pc = RefCell::new(Pc { chip: Chip3081::new(model, Wires::Pci, wiring), mem, sent: Default::default(), stuck: false, into: 0 });
        let c = Card::new(Wire(&pc), mem);
        let b = Bus::new(model, Wires::Pci);
        let mut now = 0;
        let mut life = pin!(run(&b));
        b.tune(6, Some(peer(true)));
        assert!(go(&c, &b, &mut life, &mut now, 8000), "{model:?} {:?} at {}", b.fault(), b.step());
        assert!(b.ready() && !c.bad.get() && c.has_room());
        assert_eq!(b.mac(), Some(MAC));

        // Around both rings, more than once.
        let mut f = vec![0x88, 0x41, 0, 0];
        f.extend(AP.iter().chain(&MAC).chain(&AP).chain(&[0x50, 1, 0, 0]));
        let mut out = [0; OUT_MAX];
        for i in 0..200 {
            f.push(i as u8);
            for (data, ring) in [(true, 2), (false, 1)] {
                let (pipe, n) = b.wrap(&f, data, &mut out).unwrap();
                assert_eq!(pipe + 1, ring);
                assert!(c.send(ring, &out[..n]));
                assert_eq!(pc.borrow().sent[ring].last().unwrap()[..], out[..n]);
            }
        }
        let mut n = 0;
        for round in 0..100 {
            let k = round % 63;
            (0..k).for_each(|i| assert!(pc.borrow_mut().comes(&vec![i as u8 + 1; 100 + i])));
            c.heard(|bytes| {
                b.heard(bytes, |f, dbm, _| {
                    assert_eq!((f.len(), f[0] as usize), (99 + f[0] as usize, f[0] as usize));
                    assert!(dbm > -100);
                    n += 1;
                })
            });
        }
        assert_eq!(n, (0..100).map(|r| r % 63).sum::<usize>());
        // Full: no buffer is given twice, and none is lost.
        assert_eq!((0..100).filter(|_| pc.borrow_mut().comes(&[1; 50])).count(), 63);

        // A card that reads nothing any more: the rings fill, and that is it.
        pc.borrow_mut().stuck = true;
        let sent = (0..100).filter(|_| c.send(2, &out[..200])).count();
        assert_eq!((sent, c.has_room(), c.bad.get()), (31, false, false));
        // One that says nonsense, or is gone.
        pc.borrow_mut().chip.m[0x3A8..0x3B8].fill(0xFF);
        assert!(!c.has_room() && !c.send(2, &out[..200]) && c.bad.get());
        c.bad.set(false);
        c.heard(|_| panic!("nothing came"));
        assert!(c.bad.get());
    }
}

/// Whatever is in a buffer, what is read is in it.
#[test]
fn a_length_that_lies() {
    let (_keep, mem) = memory();
    let chip = Chip3081::new(Model::R21c, Wires::Pci, 0);
    let pc = RefCell::new(Pc { chip, mem, sent: Default::default(), stuck: false, into: 0 });
    let c = Card::new(Wire(&pc), mem);
    let b = Bus::new(Model::R21c, Wires::Pci);
    c.serve(&b, Op::Rings, &[]);
    for word in [0, !0, 0x3FFF, 0x2000, 0x0F0F_3FFF] {
        let i = pc.borrow().into as u64;
        assert!(pc.borrow_mut().comes(&[1; 50]));
        c.poke(IN_AT + i * ROOM, &u32::to_le_bytes(word));
        let mut n = 0;
        c.heard(|bytes| {
            n += 1;
            assert!(bytes.len() <= ROOM as usize);
            b.heard(bytes, |_, _, _| {});
        });
        assert_eq!(n, 1);
    }
}
