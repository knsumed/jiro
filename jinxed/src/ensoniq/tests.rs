use core::cell::RefCell;
use std::vec;
use std::vec::Vec;

use super::*;

/// A model of the card: its registers, and what the codec was told.
struct Model {
    regs: [u32; 16],
    paged: [[u32; 4]; 16],
    codec: Vec<(u32, u32)>,
    converter: [u32; 128],
    /// Its codec never gets ready.
    stuck: bool,
}

#[derive(Clone, Copy)]
struct Wires<'a>(&'a RefCell<Model>, Chip);

impl Regs for Wires<'_> {
    fn r8(&self, _: u64) -> u8 {
        panic!()
    }
    fn w8(&self, _: u64, _: u8) {
        panic!()
    }
    fn r16(&self, _: u64) -> u16 {
        panic!()
    }
    fn w16(&self, _: u64, _: u16) {
        panic!()
    }

    fn r32(&self, at: u64) -> u32 {
        let m = self.0.borrow();
        match at {
            STATUS if m.stuck => u32::MAX,
            CODEC => if m.stuck { u32::MAX } else { 0 },
            0x30.. => m.paged[m.regs[3] as usize & 15][(at as usize - 0x30) / 4],
            _ => m.regs[at as usize / 4],
        }
    }

    fn w32(&self, at: u64, v: u32) {
        let m = &mut *self.0.borrow_mut();
        let old = self.1 == Chip::Es1370;
        match at {
            OLD_CODEC if old => m.codec.push((v >> 8, v & 0xFF)),
            SRC if v & SRC_WRITE != 0 => m.converter[(v >> 25) as usize] = v & 0xFFFF,
            CODEC => m.codec.push((v >> 16, v & 0xFFFF)),
            0x30.. => m.paged[m.regs[3] as usize & 15][(at as usize - 0x30) / 4] = v,
            _ => m.regs[at as usize / 4] = v,
        }
    }

    fn delay(&self, _: u32) {}
}

fn model() -> RefCell<Model> {
    RefCell::new(Model { regs: [0; 16], paged: [[0; 4]; 16], codec: vec![], converter: [9; 128], stuck: false })
}

fn ring(v: &mut Vec<[i16; 2]>, at: u32) -> Ring {
    assert_eq!(v.len(), LEN);
    Ring { at, frames: v.as_mut_ptr() }
}

#[test]
fn which_chip() {
    assert_eq!(Chip::of((0x1274, 0x5000), 1), Some(Chip::Es1370));
    assert_eq!(Chip::of((0x1274, 0x1371), 2), Some(Chip::Es1371));
    assert_eq!(Chip::of((0x1274, 0x1371), 8), Some(Chip::Ct5880));
    assert_eq!(Chip::of((0x1274, 0x5880), 2), Some(Chip::Ct5880));
    assert_eq!(Chip::of((0x8086, 0x1371), 2), None);
}

#[test]
fn it_starts() {
    for chip in [Chip::Es1370, Chip::Es1371, Chip::Ct5880] {
        let m = model();
        let (mut a, mut b) = (vec![[0; 2]; LEN], vec![[0; 2]; LEN]);
        let c = unsafe { Card::new(Wires(&m, chip), chip, ring(&mut a, 0x10000), ring(&mut b, 0x20000)) };
        assert!(c.is_some());
        let m = m.borrow();
        assert_eq!(m.paged[0xC][2..], [0x10000, LEN as u32 - 1]);
        assert_eq!(m.regs[8], 0x0010_003C);
        if chip == Chip::Es1370 {
            assert_eq!(m.regs[0], 30 << 16 | CODEC_ON | DAC2_ON);
            assert_eq!(m.codec, AK4531);
        } else {
            assert_eq!(m.regs[0], DAC2_ON);
            assert_eq!(m.codec, AC97);
            assert_eq!((m.converter[0x70], m.converter[0x71], m.converter[0x7E], m.converter[0]), (0x100, 0x4000, 0x1000, 0));
            assert_eq!(m.regs[4], 0, "the converter runs");
        }
    }
}

#[test]
fn a_dead_codec_is_no_card() {
    for chip in [Chip::Es1370, Chip::Es1371] {
        let m = model();
        m.borrow_mut().stuck = true;
        let (mut a, mut b) = (vec![[0; 2]; LEN], vec![[0; 2]; LEN]);
        assert!(unsafe { Card::new(Wires(&m, chip), chip, ring(&mut a, 0), ring(&mut b, 0)) }.is_none());
    }
}

/// Plays a second of numbers, in uneven steps: the card hears them in order,
/// whatever the rate, and nothing twice.
#[test]
fn it_plays_in_order() {
    for chip in [Chip::Es1370, Chip::Es1371] {
        let m = model();
        let (mut a, mut b) = (vec![[0; 2]; LEN], vec![[0; 2]; LEN]);
        let out = ring(&mut a, 0);
        let mut c = unsafe { Card::new(Wires(&m, chip), chip, out, ring(&mut b, 0)) }.unwrap();
        let (mut n, mut at, mut last, mut got) = (0i32, 0usize, 0i16, 0);
        for step in [400, 500, 441, 1000, 0, 7, 480, 480].iter().cycle().take(400) {
            c.tick(|b| {
                for x in b.chunks_exact_mut(2) {
                    n += 1;
                    x.fill(10_000 - (n % 18_000 - 9_000).abs() as i16);
                }
            });
            for _ in 0..*step {
                let x = out.get(at)[0];
                if x != 0 {
                    assert!(got == 0 || (x - last).abs() <= 2, "{chip:?}: {x} after {last}");
                    last = x;
                    got += 1;
                }
                at = (at + 1) % LEN;
            }
            m.borrow_mut().paged[0xC][3] = (at as u32) << 16 | (LEN as u32 - 1);
        }
        let all = 50 * (400 + 500 + 441 + 1000 + 7 + 960);
        // The first line goes from nothing to the first frame.
        assert_eq!(got, all - GUARD as i32 - 1, "no hole");
    }
}

#[test]
fn a_late_tick_is_silence_and_a_wild_place_does_no_harm() {
    let m = model();
    let (mut a, mut b) = (vec![[0; 2]; LEN], vec![[0; 2]; LEN]);
    let out = ring(&mut a, 0);
    let mut c = unsafe { Card::new(Wires(&m, Chip::Es1371), Chip::Es1371, out, ring(&mut b, 0)) }.unwrap();
    let mut mixes = 0;
    c.tick(|b| b.fill(5));
    // It went on far past what was ready.
    m.borrow_mut().paged[0xC][3] = 9000 << 16;
    c.tick(|b| b.fill(6));
    assert!((0..9000 + GUARD).all(|i| out.get(i) == [0; 2]));
    assert_eq!(out.get(9000 + GUARD + 1), [6; 2]);
    m.borrow_mut().paged[0xC][3] = u32::MAX;
    c.tick(|_| mixes += 1);
    c.tick(|_| mixes += 1);
    assert_eq!(mixes, AHEAD.div_ceil(BLOCK), "a card that stands still is not fed on");
}

#[test]
fn it_hears() {
    for chip in [Chip::Es1370, Chip::Es1371] {
        let m = model();
        let (mut a, mut b) = (vec![[0; 2]; LEN], vec![[7i16, -7]; LEN]);
        let mut c = unsafe { Card::new(Wires(&m, chip), chip, ring(&mut a, 0), ring(&mut b, 0x20000)) }.unwrap();
        let mut n = 0;
        c.record(false, |_| panic!());
        c.record(true, |_| panic!());
        assert_eq!(m.borrow().paged[0xD][..2], [0x20000, LEN as u32 - 1]);
        assert_ne!(m.borrow().regs[0] & ADC_ON, 0);
        m.borrow_mut().paged[0xD][1] = 4410 << 16;
        c.record(true, |x| {
            assert!(x.len() % 2 == 0);
            n += x.len() / 2;
        });
        assert_eq!(n, if chip == Chip::Es1370 { 4800 } else { 4410 });
        c.record(false, |_| panic!());
        assert_eq!(m.borrow().regs[0] & ADC_ON, 0);
    }
}
