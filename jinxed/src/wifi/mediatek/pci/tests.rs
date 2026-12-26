//! The rings and the window of the registers, as the card sees them; what is
//! behind them is `mediatek::tests`' model.

use super::super::tests::{u16_at, u32_at, Model, Trick};
use super::*;
use std::boxed::Box;
use std::cell::RefCell;
use std::collections::HashMap;
use std::vec;
use std::vec::Vec;

/// `fixed_map` of mt7921/pci.c, all of it.
const FIXED: [(u32, u32, u32); 44] = [
    (0x820d0000, 0x30000, 0x10000),
    (0x820ed000, 0x24800, 0x00800),
    (0x820e4000, 0x21000, 0x00400),
    (0x820e7000, 0x21e00, 0x00200),
    (0x820eb000, 0x24200, 0x00400),
    (0x820e2000, 0x20800, 0x00400),
    (0x820e3000, 0x20c00, 0x00400),
    (0x820e5000, 0x21400, 0x00800),
    (0x00400000, 0x80000, 0x10000),
    (0x00410000, 0x90000, 0x10000),
    (0x40000000, 0x70000, 0x10000),
    (0x54000000, 0x02000, 0x01000),
    (0x55000000, 0x03000, 0x01000),
    (0x58000000, 0x06000, 0x01000),
    (0x59000000, 0x07000, 0x01000),
    (0x7c000000, 0xf0000, 0x10000),
    (0x7c020000, 0xd0000, 0x10000),
    (0x7c060000, 0xe0000, 0x10000),
    (0x80020000, 0xb0000, 0x10000),
    (0x81020000, 0xc0000, 0x10000),
    (0x820c0000, 0x08000, 0x04000),
    (0x820c8000, 0x0c000, 0x02000),
    (0x820cc000, 0x0e000, 0x01000),
    (0x820cd000, 0x0f000, 0x01000),
    (0x74030000, 0x10000, 0x10000),
    (0x820ce000, 0x21c00, 0x00200),
    (0x820cf000, 0x22000, 0x01000),
    (0x820e0000, 0x20000, 0x00400),
    (0x820e1000, 0x20400, 0x00200),
    (0x820e9000, 0x23400, 0x00200),
    (0x820ea000, 0x24000, 0x00200),
    (0x820ec000, 0x24600, 0x00200),
    (0x820f0000, 0xa0000, 0x00400),
    (0x820f1000, 0xa0600, 0x00200),
    (0x820f2000, 0xa0800, 0x00400),
    (0x820f3000, 0xa0c00, 0x00400),
    (0x820f4000, 0xa1000, 0x00400),
    (0x820f5000, 0xa1400, 0x00800),
    (0x820f7000, 0xa1e00, 0x00200),
    (0x820f9000, 0xa3400, 0x00200),
    (0x820fa000, 0xa4000, 0x00200),
    (0x820fb000, 0xa4200, 0x00400),
    (0x820fc000, 0xa4600, 0x00200),
    (0x820fd000, 0xa4800, 0x00800),
];
/// MT_HIF_REMAP_L1
const REMAP: u32 = 0xF_E24C;

pub struct Rings {
    m: &'static RefCell<Model>,
    mem: u64,
    regs: HashMap<u32, u32>,
    /// Tokens to give back, and frames that wait for the driver's memory.
    done: Vec<u16>,
}

#[derive(Clone, Copy)]
pub struct Wire(&'static RefCell<Rings>);

pub struct Pc {
    pub card: Card<Wire>,
    wire: Wire,
}

impl Pc {
    pub fn new(m: &'static RefCell<Model>) -> Pc {
        let v = Box::leak(vec![0u64; (MEM as usize + 4096) / 8].into_boxed_slice());
        let mem = (v.as_ptr() as u64).next_multiple_of(4096);
        let wire = Wire(Box::leak(Box::new(RefCell::new(Rings { m, mem, regs: HashMap::new(), done: vec![] }))));
        Pc { card: Card::new(wire, mem), wire }
    }

    pub fn deliver(&mut self) {
        self.wire.0.borrow_mut().deliver();
    }
}

impl Rings {
    fn bytes(&self, at: u32, len: usize) -> &'static mut [u8] {
        // The high half is not the card's to know.
        let mut full = self.mem & !0xFFFF_FFFF | at as u64;
        if full < self.mem {
            full += 1 << 32;
        }
        assert!(full >= self.mem && full + len as u64 <= self.mem + MEM, "{at:x}");
        unsafe { core::slice::from_raw_parts_mut(full as *mut u8, len) }
    }

    fn reg(&self, at: u32) -> u32 {
        *self.regs.get(&at).unwrap_or(&0)
    }

    /// Where in the chip is what is at `at` of the window.
    fn behind(&self, at: u32) -> u32 {
        if (0x4_0000..0x5_0000).contains(&at) {
            let to = self.reg(REMAP) << 16 | at & 0xFFFF;
            assert!((0x1800_0000..0x18C0_0000).contains(&to) || (0x7000_0000..0x7800_0000).contains(&to) || (0x7C00_0000..0x7C40_0000).contains(&to) || to >> 16 == 0x41, "{to:x}");
            return to;
        }
        FIXED.iter().find(|(_, map, size)| (*map..map + size).contains(&at)).map_or(at, |(phys, map, _)| at - map + phys)
    }

    fn read(&mut self, at: u32) -> u32 {
        match at {
            REMAP | 0xD_4300..0xD_4600 => {
                let trick = self.m.borrow().trick;
                match trick {
                    Trick::Gone => !0,
                    Trick::Noise if self.m.borrow_mut().random() % 50 == 0 => self.m.borrow_mut().random() as u32 % 200,
                    _ => self.reg(at),
                }
            }
            _ => self.m.borrow_mut().read(self.behind(at)),
        }
    }

    fn write(&mut self, at: u32, v: u32) {
        match at {
            0xD_4300..0xD_4600 => {
                self.regs.insert(at, v);
                if at & 15 == 8 {
                    self.kick(at & !15);
                }
            }
            REMAP => drop(self.regs.insert(at, v)),
            _ => {
                let to = self.behind(at);
                self.m.borrow_mut().write(to, v)
            }
        }
    }

    fn runs(&self, bit: u32) -> bool {
        *self.m.borrow().regs.get(&0xD_4208).unwrap_or(&0) & bit != 0
    }

    /// The driver has put something into this ring.
    fn kick(&mut self, ring: u32) {
        let (base, n, to) = (self.reg(ring), self.reg(ring + 4), self.reg(ring + 8));
        let strict = self.m.borrow().strict();
        if ring >= 0xD_4500 || !self.runs(1) {
            return;
        }
        assert!(to < n);
        while self.reg(ring + 12) != to {
            let i = self.reg(ring + 12);
            if i >= n {
                return;
            }
            self.regs.insert(ring + 12, (i + 1) % n);
            let d = self.bytes(base + 16 * i, 16);
            let (buf, ctrl) = (u32_at(d, 0), u32_at(d, 4));
            let len = (ctrl >> 16 & 0x3FFF) as usize;
            assert!(ctrl >> 30 == 1, "the last of it is the first");
            d[7] |= 0x80;
            let b = self.bytes(buf, len);
            match ring {
                0xD_4300 => {
                    assert_eq!(len, 64);
                    // struct mt76_connac_hw_txp: MSDU_ID_VALID, its address
                    // and length with TXD_LEN_LAST.
                    let id = u16_at(b, 32);
                    assert!(id & 0x8000 != 0 && b[34..40].iter().all(|v| *v == 0));
                    let (at, len) = (u32_at(b, 40), u16_at(b, 44));
                    assert!(len & 0x8000 != 0);
                    if self.m.borrow().trick == Trick::Stuck {
                        continue;
                    }
                    let d: Vec<u32> = b[..32].chunks(4).map(|v| u32_at(v, 0)).collect();
                    self.m.borrow_mut().frame(&d, self.bytes(at, len as usize & 0x7FFF));
                    if strict || self.m.borrow_mut().random() % 4 != 0 {
                        self.done.push(id & 0x7FFF);
                    }
                }
                0xD_4400 => self.m.borrow_mut().piece(b),
                0xD_4410 => self.m.borrow_mut().command(b),
                _ => panic!("{ring:x}"),
            }
        }
    }

    /// Into ring `ring`: false if it is full.
    fn put(&mut self, ring: u32, b: &[u8]) -> bool {
        let (base, n, theirs, i) = (self.reg(ring), self.reg(ring + 4), self.reg(ring + 8), self.reg(ring + 12));
        if n == 0 || i == theirs || !self.runs(4) || i >= n {
            return false;
        }
        let d = self.bytes(base + 16 * i, 16);
        if u32_at(d, 4) >> 31 != 0 {
            return false;
        }
        assert_eq!(u32_at(d, 4) >> 16, 4096);
        self.bytes(u32_at(d, 0), b.len()).copy_from_slice(b);
        let mut ctrl = (b.len() as u32) << 16 | 1 << 30 | 1 << 31;
        let mut m = self.m.borrow_mut();
        if !m.strict() && m.random() % 10 == 0 {
            ctrl = m.random() as u32 | 1 << 31;
        }
        d[4..8].copy_from_slice(&ctrl.to_le_bytes());
        drop(m);
        self.regs.insert(ring + 12, (i + 1) % n);
        true
    }

    fn deliver(&mut self) {
        if !self.done.is_empty() {
            // PKT_TYPE_TXRX_NOTIFY: how many, a pair, then two in one word
            // each.
            let done = core::mem::take(&mut self.done);
            let mut b = vec![0; 8];
            b.extend((1u32 << 31 | 1).to_le_bytes());
            done.iter().for_each(|t| b.extend(((*t as u32) << 16).to_le_bytes()));
            let head = b.len() as u32 | (done.len() as u32) << 16 | 6 << 27;
            b[..4].copy_from_slice(&head.to_le_bytes());
            if !self.put(0xD_4520, &b) {
                self.done = done;
            }
        }
        loop {
            let Some(b) = self.m.borrow_mut().says.pop_front() else { return };
            let ring = match (u32_at(&b, 0) >> 27, self.m.borrow().runs) {
                (7, false) => 0xD_4500,
                (7, true) => 0xD_4540,
                _ => 0xD_4520,
            };
            // What starts the program is answered by the loader.
            let ring = if self.reg(ring + 4) == 0 { 0xD_4500 } else { ring };
            if !self.put(ring, &b) {
                self.m.borrow_mut().says.push_front(b);
                return;
            }
        }
    }
}

impl Regs for Wire {
    fn r8(&self, _: u64) -> u8 {
        unreachable!()
    }
    fn w8(&self, _: u64, _: u8) {
        unreachable!()
    }
    fn r16(&self, _: u64) -> u16 {
        unreachable!()
    }
    fn w16(&self, _: u64, _: u16) {
        unreachable!()
    }
    fn r32(&self, at: u64) -> u32 {
        self.0.borrow_mut().read(at as u32)
    }
    fn w32(&self, at: u64, v: u32) {
        self.0.borrow_mut().write(at as u32, v)
    }
    fn delay(&self, _: u32) {}
}

#[test]
fn who_has_one() {
    for (v, d, m) in [(0x14C3, 0x7961, Model7921), (0x14C3, 0x0608, Model7921), (0x14C3, 0x7922, Model7922), (0x14C3, 0x0616, Model7922), (0x0B48, 0x7922, Model7922), (0x14C3, 0x7920, Model7920)] {
        assert_eq!(card(v, d), Some(m));
    }
    assert_eq!((card(0x14C3, 0x7925), card(0x10EC, 0x7961)), (None, None));
}
use super::super::Model::{Mt7920 as Model7920, Mt7921 as Model7921, Mt7922 as Model7922};

/// Every place is where the source has it, or is asked for by the window.
#[test]
fn the_places_of_the_registers() {
    let m = Model::new(Model7921, false);
    let pc = Pc::new(m);
    for (from, to, len) in PLACES {
        let real = FIXED.iter().find(|f| f.0 == from).unwrap();
        assert_eq!((to, len), (real.1, real.2));
    }
    for at in [0x7001_0200u32, 0x7001_0204, 0x1806_0010, 0x1800_0140, 0x7002_6004, 0x820F_4090, 0x0041_F23C] {
        let place = pc.card.place(at) as u32;
        assert_eq!(pc.wire.0.borrow().behind(place), at);
    }
}

#[test]
fn a_ring_that_lies() {
    let m = Model::new(Model7921, false);
    let pc = Pc::new(m);
    let chip = Bus::new(Model7921, super::super::Wires::Pci);
    pc.card.serve(&chip, Op::Rings, &[]);
    assert!(pc.card.has_room());
    // A place that is not one.
    pc.wire.0.borrow_mut().regs.insert(0xD_430C, 64);
    assert!(!pc.card.has_room() && pc.card.bad.get() && !pc.card.send(&[0; 9], &[0; 40], 0));
    pc.card.bad.set(false);
    pc.wire.0.borrow_mut().regs.insert(0xD_430C, 0);
    // The chip's program does not run: only the rings are looked at.
    m.borrow_mut().trick = Trick::Noise;
    m.borrow_mut().regs.insert(0xD_4208, 0);
    // Frames given back that are none, or many times, or more than there are.
    for (words, count) in [(&[0x7FFF_0000u32, 0x0040_0000][..], 2u32), (&[0, 0, 0][..], 1023), (&[][..], 5)] {
        pc.card.serve(&chip, Op::Rings, &[]);
        assert!(pc.card.send(&[0; 9], &[0; 40], 0));
        let mut b = vec![0; 8];
        words.iter().for_each(|w| b.extend(w.to_le_bytes()));
        let head = b.len() as u32 | count << 16 | 6 << 27;
        b[..4].copy_from_slice(&head.to_le_bytes());
        pc.card.returned(&b, 0);
        assert_eq!(pc.card.lent.get(), if words.len() == 3 { 0 } else { 1 });
    }
    // One in many buffers: none of it counts.
    pc.card.serve(&chip, Op::Rings, &[]);
    let at = INTO[2].at;
    for (i, last) in [false, false, true, true].into_iter().enumerate() {
        pc.card.poke(at + 16 * i as u64 + 4, &(100u32 << 16 | (last as u32) << 30 | 1 << 31).to_le_bytes());
    }
    let mut n = 0;
    assert!(pc.card.heard(0, |b| {
        assert_eq!(b.len(), 100);
        n += 1;
    }));
    assert_eq!((n, pc.wire.0.borrow().reg(0xD_4528)), (1, 3));
    // Lent for ever.
    assert!(pc.card.send(&[0; 9], &[0; 40], 5));
    assert!(pc.card.heard(5 + STUCK - 1, |_| {}) && !pc.card.heard(5 + STUCK, |_| {}));
}
