//! `run` against a model of a card: registers that keep what is written, the
//! few that answer something else, and its half of the rings.

use super::super::super::frame::tests::{RSN_WPA2, RSN_WPA3};
use super::super::super::station::tests::{Via, World, AP, OWN, TEXT};
use super::super::super::station::{Block, Radio, State};
use super::super::ar9002::Kind;
use super::super::eeprom::{Eeprom, Layout, BOTH, SMALL, TWO};
use super::super::tables9003::EEPROMS;
use super::*;
use std::boxed::Box;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Waker};
use std::vec;
use std::vec::Vec;

/// What a card does wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trick {
    None,
    /// It is not there any more: all ones.
    Gone,
    /// It never wakes up.
    Sleeps,
    /// Its calibration never ends.
    Noisy,
    /// It takes frames, and never says that they went.
    Stuck,
    /// What it says is anything.
    Garbage,
    /// It forgets to say that a frame came, sometimes.
    Forgets,
    /// Each frame comes in two descriptors, and the second has it all.
    Splits,
    /// Only the first of the two is there yet.
    Half,
}

pub struct Model {
    regs: Vec<u32>,
    rom: Vec<u16>,
    /// What is burnt into the chip.
    burnt: Vec<u32>,
    number: u32,
    mem: u64,
    pub trick: Trick,
    seed: u32,
    /// Resets, and what came out: the frames, and the first rate of each.
    pub resets: usize,
    pub sent: Vec<Vec<u8>>,
    pub rates: Vec<u8>,
    /// The descriptor it sends next, or had last.
    out: Option<u32>,
    last: Option<u32>,
    /// The same for frames in.
    into: Option<u32>,
    end: Option<u32>,
    into_on: bool,
    came: usize,
    /// From the AR9300 on: the buffers for frames in, urgent ones first, and
    /// how many it told of.
    fifo: [VecDeque<u32>; 2],
    told: u32,
}

#[derive(Clone, Copy)]
pub struct Wire(&'static RefCell<Model>);

impl Model {
    fn random(&mut self) -> u32 {
        self.seed = self.seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        self.seed.rotate_left(13)
    }

    /// Whether it is from the AR9300 on.
    fn new(&self) -> bool {
        self.number >> 16 >= 0x1C
    }

    /// Whether it may write to the PC's memory.
    fn uses(&self) -> bool {
        self.into_on && (!self.new() || self.fifo.iter().any(|q| !q.is_empty()))
    }

    /// Registers that those have only.
    fn read_new(&mut self, r: u32) -> Option<u32> {
        if !self.new() {
            return None;
        }
        let chain = (r >> 12).wrapping_sub(9);
        let garbage = self.trick == Trick::Garbage;
        Some(match r {
            0x2000..0x4000 => {
                self.regs[0x4084 / 4] = self.rom[(r as usize - 0x2000) / 4] as u32;
                0
            }
            0x1_4000..0x1_5000 => {
                self.regs[0x1_5F1C / 4] = self.burnt[(r as usize - 0x1_4000) / 4];
                0
            }
            0x1_5F18 => 4,
            // What the transmitter's halves gave, for 6 of its gains.
            0xA5F0 | 0xA68C | 0xB68C | 0xC68C | 0x9B00..0x9C00 | 0xAB00..0xAC00 | 0xBB00..0xBC00 if garbage => self.random(),
            0xA5F0 | 0xA68C | 0xB68C | 0xC68C => 6 << 1,
            0x9B00..0x9B60 | 0xAB00..0xAB60 | 0xBB00..0xBB60 => {
                let (gain, part) = ((r & 0xFF) / 12, (r & 0xFF) % 12 / 4);
                let v = |i: u32| {
                    let k = 4 * part + i;
                    let v = if k % 3 == 1 { 1100 + (chain * 131 + gain * 57 + k * 97) % 700 } else { ((chain * 71 + gain * 113 + k * 211) % 120).wrapping_sub(60) };
                    v & 0xFFF
                };
                if self.regs[0xA370 / 4] & 8 != 0 { v(2) >> 8 | v(3) << 4 } else { v(0) | v(1) << 12 | v(2) << 24 }
            }
            0x98C0 | 0xA8C0 | 0xB8C0 => 25000 - 3000 * chain,
            0x98C4 | 0xA8C4 | 0xB8C4 => 24000 + 500 * chain,
            0x98C8 | 0xA8C8 | 0xB8C8 => if chain == 1 { -700i32 as u32 } else { 900 + chain },
            // Those that the others measure with.
            0x9C10..0x9C24 | 0xAC10..0xAC24 => self.regs[r as usize / 4],
            // Whether a signal is strong for the detector.
            0x1_600C | 0x1_640C | 0x1_680C => {
                let v = self.regs[r as usize / 4] & !4;
                v | ((v >> 19 & 63) + (v >> 9 & 63) > 37) as u32 * 4
            }
            _ => return None,
        })
    }

    fn read(&mut self, r: u32) -> u32 {
        if self.trick == Trick::Gone {
            return !0;
        }
        if let Some(v) = self.read_new(r) {
            return v;
        }
        match r {
            0x4020 => self.number,
            0x7044 => 2 - (self.trick == Trick::Sleeps) as u32,
            0x9C20 => 1,
            // What the receiver measures of its halves, for both antennas.
            0x9C10 => 25000,
            0x9C14 => 24000,
            0x9C18 => 900,
            0xAC10 => 21000,
            0xAC14 => 26000,
            0xAC18 => -700i32 as u32,
            0x2000..0x4000 => {
                self.regs[0x407C / 4] = self.rom.get((r as usize - 0x2000) / 4).copied().unwrap_or(0xFFFF) as u32;
                0
            }
            0x9860 | 0x9864 | 0xA300..0xA400 if self.trick == Trick::Garbage => self.random() & !3,
            0x840 | 0xA00 => self.out.is_some_and(|_| self.trick == Trick::Stuck) as u32,
            _ => self.regs[r as usize / 4],
        }
    }

    fn write(&mut self, r: u32, v: u32) {
        let v = match r {
            0x9860 | 0xA2C4 if self.trick != Trick::Noisy => v & !3,
            0xA640 | 0xA5C4 if self.new() => v & !1,
            0x14 if self.new() => v & !0x1000 | (v & 0x800) << 1,
            0x74 | 0x78 => {
                let q = (r == 0x78) as usize;
                assert!(self.new() && self.into_on && !self.fifo[q].contains(&v));
                self.fifo[q].push_back(v);
                assert!(self.fifo[q].len() <= [16, 128][q]);
                v
            }
            0x800 if self.new() => {
                self.send_new(v);
                v
            }
            8 if self.new() => {
                self.into_on = v & 0x20 == 0;
                0
            }
            0x4020 | 0x7044 | 0x9C20 => return,
            0x7000 if v & 1 != 0 => {
                // All it knew is gone, so all has to be told again.
                self.resets += 1;
                self.fifo = Default::default();
                self.told = 0;
                (self.out, self.last, self.into, self.end, self.into_on) = (None, None, None, None, false);
                self.regs[..0x4000 / 4].fill(0);
                self.regs[0x8000 / 4..0x1_4000 / 4].fill(0);
                self.regs[0x1_6000 / 4..].fill(0);
                v
            }
            0x800 => {
                self.out = Some(v);
                v
            }
            0x840 => {
                assert_eq!(v, 1);
                self.send();
                0
            }
            0xC => {
                (self.into, self.end) = (Some(v), None);
                v
            }
            8 => {
                self.into_on = v & 0x20 == 0 && (self.into_on || v & 4 != 0);
                if v & 0x20 != 0 { 0 } else { self.into_on as u32 * 4 }
            }
            _ => v,
        };
        self.regs[r as usize / 4] = v;
    }

    fn word(&self, at: u32) -> *mut u32 {
        // The high half is not the card's to know.
        let mut full = self.mem & !0xFFFF_FFFF | at as u64;
        if full < self.mem {
            full += 1 << 32;
        }
        assert!(full >= self.mem && full + 4 <= self.mem + MEM && at % 4 == 0, "{at:x}");
        full as *mut u32
    }

    fn get(&self, at: u32, i: u32) -> u32 {
        unsafe { self.word(at + 4 * i).read_volatile() }
    }

    fn put(&self, at: u32, i: u32, v: u32) {
        unsafe { self.word(at + 4 * i).write_volatile(v) }
    }

    fn bytes(&self, at: u32, len: usize) -> &'static mut [u8] {
        self.word(at + len as u32 / 4 * 4 - 4);
        unsafe { core::slice::from_raw_parts_mut(self.word(at) as *mut u8, len) }
    }

    /// The channel its synthesizer is on.
    pub fn channel(&self) -> u8 {
        let v = self.regs[0x9874 / 4] & 0x3FFF_FFFF;
        (1..=165).find(|&c| {
            let f = mhz(c);
            if self.new() {
                let one = matches!(self.number >> 16, 0x24 | 0x2C);
                let n = if one { (f / 30) << 17 | f % 30 * 0x2_0000 / 30 } else if c < 14 { f * 0x1_0000 / 15 } else { f * 0x4000 / 15 };
                return matches!(c, 1..=13 | 36..) && self.regs[0x1_6098 / 4] == 3 << 30 | n << 2 && (self.regs[0xA340 / 4] != 0) == (c < 14);
            }
            v == match c {
                1..=13 => 3 << 28 | f * 0x10000 / 15,
                36.. if f % 20 == 0 => 3 << 26 | (f * 3 / 60) << 17,
                36.. => 1 << 28 | f * 0x8000 / 15,
                _ => return false,
            }
        })
        .unwrap_or(0)
    }

    /// Whether the radio itself is on (AR_PHY_ACTIVE).
    fn active(&self) -> bool {
        self.regs[if self.new() { 0xA20C } else { 0x981C } / 4] & 1 != 0
    }

    /// A descriptor of the newer kind.
    fn send_new(&mut self, at: u32) {
        if self.trick == Trick::Stuck {
            self.out = Some(at);
            return;
        }
        let d: [u32; 24] = core::array::from_fn(|i| self.get(at, i as u32));
        let words = if self.number >> 16 == 0x24 || self.number >> 16 == 0x1C { 0x17 } else { 0x18 };
        assert_eq!(d[0], 0x168C_C000 | words);
        let sum = d[..10].iter().map(|&v| v as u64).sum::<u64>() as u32;
        assert_eq!(d[10], (sum & 0xFFFF) + (sum >> 16) & 0xFFFF);
        let again = [0, d[2], d[11], d[3] >> 16 | d[12], d[13], d[14], 0, 0, 0, 0, 0, 0];
        assert!(d[13] >> 15 & 1 == 1 && d[18] >> 2 & 7 != 0 && d[19] == 1 << 29);
        self.goes(again);
        let garbage = self.trick == Trick::Garbage;
        let (start, end) = (self.regs[0x830 / 4], self.regs[0x834 / 4]);
        let told = start + self.told;
        self.told = (self.told + 36) % (end - start);
        assert_eq!(self.get(told, 8), 0, "told too often");
        let info = if garbage && self.random() % 2 == 0 { self.random() } else { 0x168C_8000 };
        let (one, two) = if garbage { (self.random(), self.random()) } else { (1, 0) };
        [(0, info), (3, one), (8, two | 1)].into_iter().for_each(|(i, v)| self.put(told, i, v));
    }

    /// The same frame, from what both kinds say of it.
    fn goes(&mut self, d: [u32; 12]) {
        let (len, whole) = ((d[2] & 0xFFF) as usize - 4, (d[3] & 0xFFF) as usize);
        let mut f = self.bytes(d[1], whole.next_multiple_of(4))[..whole].to_vec();
        if f[0] & 0x8C == 0x88 {
            assert_eq!(f.drain(26..28).collect::<Vec<u8>>(), [0, 0]);
        }
        assert_eq!(f.len(), len);
        assert_eq!(d[3] >> 24 & 1, (f[4] & 1) as u32, "who answers");
        assert!(d[4] >> 16 & 0xF != 0);
        let rate = d[5] as u8;
        assert!(rate & 0x80 != 0 || CODES.iter().any(|c| c.1 == rate || c.1 | 4 == rate));
        self.rates.push(rate);
        // The duration is the chip's; the station knows nothing of it.
        f[2..4].fill(0);
        self.sent.push(f);
    }

    fn send(&mut self) {
        // From where it was told, or on from the last one.
        let mut next = self.out.take().or_else(|| self.last.map(|l| self.get(l, 0)).filter(|&l| l != 0));
        while let Some(at) = next {
            if self.trick == Trick::Stuck {
                self.out = Some(at);
                return;
            }
            let d: [u32; 12] = core::array::from_fn(|i| self.get(at, i as u32));
            assert_eq!(self.get(at, 23) & 1, 0, "sent twice");
            self.goes(d);
            let garbage = self.trick == Trick::Garbage;
            let (one, two) = if garbage { (self.random(), self.random()) } else { (1, 0) };
            self.put(at, 15, one);
            self.put(at, 23, two | 1);
            self.last = Some(at);
            next = Some(self.get(at, 0)).filter(|&l| l != 0);
        }
    }

    fn hear_new(&mut self, f: &[u8]) {
        self.came += 1;
        let q = (self.came % 16 != 0) as usize;
        let garbage = self.trick == Trick::Garbage && self.random() % 2 == 0;
        let half = self.trick == Trick::Half;
        let split = self.trick == Trick::Splits;
        // The rest goes to the same queue.
        self.came -= half as usize;
        for i in 0..1 + split as usize {
            let Some(at) = self.fifo[q].pop_front() else { return };
            assert!((0..12).all(|i| self.get(at, i) == 0));
            let mut b = f.to_vec();
            if b[0] & 0x8C == 0x88 {
                b.splice(26..26, [0, 0]);
            }
            b.extend([1, 2, 3, 4]);
            assert!(b.len() <= self.regs[0x60 / 4] as usize && self.regs[0x60 / 4] == 4096 - 48);
            self.bytes(at + 48, b.len().next_multiple_of(4))[..b.len()].copy_from_slice(&b);
            let part = if half || split && i == 0 { 0x1000 } else { 0 };
            for (i, v) in [(0, 0x168C_0000), (1, 0x0B << 24), (2, b.len() as u32 | part), (5, 45 << 24), (11, 3)] {
                let v = if garbage { self.random() | (i == 11) as u32 } else { v };
                self.put(at, i, v);
            }
        }
    }

    pub fn hear(&mut self, f: &[u8], channel: u8) {
        let filter = self.regs[0x803C / 4];
        if self.channel() != channel || !self.into_on || self.regs[0x8048 / 4] & mac::DEAF != 0 || filter & 7 != 7 {
            return;
        }
        // Beacons of others only while it looks for some.
        let own = self.regs[0x8008 / 4].to_le_bytes() == f[16..20];
        if f[0] == 0x80 && filter & 0x10 == 0 && !(filter & 0x200 != 0 && own) {
            return;
        }
        if self.new() {
            return self.hear_new(f);
        }
        let Some(at) = self.into.or_else(|| self.end.map(|e| self.get(e, 0)).filter(|&l| l != 0)) else { return };
        let mut b = f.to_vec();
        if b[0] & 0x8C == 0x88 {
            b.splice(26..26, [0, 0]);
        }
        b.extend([1, 2, 3, 4]);
        assert!(b.len() <= (self.get(at, 3) & 0xFFF) as usize);
        self.bytes(self.get(at, 1), b.len().next_multiple_of(4))[..b.len()].copy_from_slice(&b);
        self.came += 1;
        if matches!(self.trick, Trick::Splits | Trick::Half) {
            for (i, v) in [(4, 0x0B << 24), (5, 0x1000 | 64), (12, 3)] {
                self.put(at, i, v);
            }
            self.end = Some(at);
            self.into = Some(self.get(at, 0)).filter(|&l| l != 0);
            if self.trick == Trick::Splits {
                self.trick = Trick::None;
                self.hear(f, channel);
                self.trick = Trick::Splits;
            }
            return;
        }
        let garbage = self.trick == Trick::Garbage && self.random() % 2 == 0;
        for (i, v) in [(4, 0x0B << 24), (5, b.len() as u32), (8, 45 << 24), (12, 3)] {
            // But that it came: a ring that stands still ends with the next
            // channel.
            let v = if garbage { self.random() | (i == 12) as u32 } else { v };
            self.put(at, i, if self.trick == Trick::Forgets && i == 12 && self.came % 40 == 0 { 0 } else { v });
        }
        self.end = Some(at);
        self.into = Some(self.get(at, 0)).filter(|&l| l != 0);
    }
}

impl Regs for Wire {
    fn r8(&self, _: u64) -> u8 {
        panic!("the card takes words only")
    }
    fn w8(&self, _: u64, _: u8) {
        panic!("the card takes words only")
    }
    fn r16(&self, _: u64) -> u16 {
        panic!("the card takes words only")
    }
    fn w16(&self, _: u64, _: u16) {
        panic!("the card takes words only")
    }
    fn r32(&self, at: u64) -> u32 {
        self.0.borrow_mut().read(at as u32)
    }
    fn w32(&self, at: u64, v: u32) {
        self.0.borrow_mut().write(at as u32, v)
    }
    fn delay(&self, _: u32) {}
}

fn wire(rom: Vec<u16>, number: u32) -> Wire {
    let v = Box::leak(vec![0u64; (MEM as usize + 4096) / 8].into_boxed_slice());
    let mem = (v.as_ptr() as u64).next_multiple_of(4096);
    Wire(Box::leak(Box::new(RefCell::new(Model {
        regs: vec![0; 0x2_1000 / 4],
        rom,
        burnt: vec![0; 1024],
        number,
        mem,
        trick: Trick::None,
        seed: 1,
        resets: 0,
        sent: vec![],
        rates: vec![],
        out: None,
        last: None,
        into: None,
        end: None,
        into_on: false,
        came: 0,
        fifo: Default::default(),
        told: 0,
    }))))
}

/// An EEPROM as a maker could write it, for each of the three.
fn rom(at: &Layout) -> Vec<u16> {
    let mut b = vec![0u8; at.len];
    let put = |b: &mut [u8], at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
    put(&mut b, 0, &(at.len as u16).to_le_bytes());
    put(&mut b, 4, &[22, 0xE0, if at.len == BOTH.len { 3 } else { 2 }]);
    put(&mut b, 12, &OWN);
    put(&mut b, 18, &[3, 3]);
    let (modals, piers): (&[usize], &[(usize, usize, u8)]) = match at.len {
        376 => (&[52], &[(120, 3, 0)]),
        3256 => {
            put(&mut b, 31, &[1, 0, 0, 1, 1, 0, 1, 0, 3, 5, 251, 0]);
            (&[128, 232], &[(336, 8, 1), (344, 4, 0)])
        }
        _ => {
            put(&mut b, 31, &[1, 251, 20]);
            (&[96], &[(195, 3, 0)])
        }
    };
    for (m, &at_m) in modals.iter().enumerate() {
        for i in 0..at.spurs {
            b[at_m + i] = (i * 73 + 29 + m) as u8;
        }
        put(&mut b, at_m + at.antenna, &[2]);
        if at.len != 376 {
            put(&mut b, at_m + at.antenna, &[2, 1]);
        }
        if at.len == BOTH.len {
            put(&mut b, at_m + at.antenna + 2, &[0]);
        }
        b[at_m + at.detector] = 5;
        b[at_m + at.overlap] = 6;
        for i in 0..5 {
            put(&mut b, at_m + at.spurs + 4 * i, &[0, 0x80]);
        }
    }
    for &(p, n, high) in piers {
        let list: &[u8] = if high == 1 { &[76, 100, 120, 145, 180, 205] } else { &[112, 172] };
        b[p..p + n].fill(0xFF);
        put(&mut b, p, list);
    }
    // What was measured: more power reads higher, more with each channel.
    let cals: &[(usize, usize)] = match at.len {
        376 => &[(123, 3)],
        3256 => &[(348, 24), (1308, 12)],
        _ => &[(198, 6)],
    };
    for &(from, n) in cals {
        for (p, one) in b[from..from + 10 * at.gains * n].chunks_mut(10 * at.gains).enumerate() {
            let half = 5 * at.gains;
            for i in 0..half {
                one[i] = (12 + 16 * (i / 5) + 5 * (i % 5) + p % 3) as u8;
                one[half + i] = (20 + 9 * (i % 5) * (i % 5) + p) as u8;
            }
        }
    }
    let targets: &[(usize, usize, usize, u8)] = match at.len {
        376 => &[(183, 3, 4, 0), (198, 3, 4, 0), (213, 3, 8, 0)],
        3256 => &[(1788, 8, 4, 1), (1828, 8, 8, 1), (1972, 3, 4, 0), (1987, 4, 4, 0), (2007, 4, 8, 0)],
        _ => &[(438, 3, 4, 0), (453, 3, 4, 0), (468, 3, 8, 0)],
    };
    for &(from, rows, rates, high) in targets {
        for r in 0..rows {
            let row = &mut b[from + r * (rates + 1)..][..rates + 1];
            row[0] = if r > 1 { 0xFF } else { [[112, 172], [76, 205]][high as usize][r] };
            row[1..].iter_mut().enumerate().for_each(|(i, v)| *v = (36 - 2 * i + r) as u8);
        }
    }
    let limits = [0x11, 0x12, 0x15, 0x10, 0x16, 0x42];
    let (at_l, each) = if at.len == BOTH.len { (2079, 48) } else if at.len == 376 { (267, 8) } else { (522, 16) };
    let kinds = if at.len == BOTH.len { 24 } else { 12 };
    put(&mut b, at_l, &limits);
    let edges = if at.len == BOTH.len { 16 } else { 8 };
    for i in 0..limits.len() {
        for one in b[at_l + kinds + each * i..][..each].chunks_mut(edges) {
            one.fill(0xFF);
            let (low, high) = if i == 3 || i == 4 { (76, 180) } else { (112, 172) };
            put(one, 0, &[low, 30 + i as u8 | 0x40, high, 26]);
        }
    }
    let mut w: Vec<u16> = b.chunks(2).map(|c| u16::from_le_bytes([c[0], *c.get(1).unwrap_or(&0)])).collect();
    w[1] = w.iter().fold(0xFFFF, |s, v| s ^ v);
    let mut all = vec![0xFFFF; 8192];
    all[0] = 0xA55A;
    all[at.start as usize..][..w.len()].copy_from_slice(&w);
    all
}

/// The same, with this byte in it.
fn with(mut rom: Vec<u16>, start: u32, at: usize, v: u8) -> Vec<u16> {
    let start = start as usize;
    let old = rom[start + at / 2];
    let mut b = old.to_le_bytes();
    b[at % 2] = v;
    rom[start + at / 2] = u16::from_le_bytes(b);
    rom[start + 1] ^= old ^ u16::from_le_bytes(b);
    rom
}

/// Polls to the end what only waits for the model.
fn whole<T>(f: impl Future<Output = T>) -> T {
    let mut f = Box::pin(f);
    loop {
        if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            return v;
        }
    }
}

/// A piece as a maker's program writes it, and its bytes in the EEPROM or
/// in the chip: backwards from `at`.
fn piece(code: u8, template: u8, data: &[u8]) -> Vec<u8> {
    let (n, sum) = (data.len(), data.iter().fold(0u16, |s, &v| s.wrapping_add(v as u16)));
    [&[code << 5 | template, (n >> 4) as u8, (n << 4) as u8 | 1, 1], data, &sum.to_le_bytes()].concat()
}

/// The EEPROM of a newer card: one of the makers' examples, changed so.
fn rom_new(kind: usize, change: &[(usize, u8)]) -> Vec<u8> {
    let (template, mut b) = EEPROMS[kind];
    let old = b;
    b[2..8].copy_from_slice(&OWN);
    change.iter().for_each(|&(i, v)| b[i] = v);
    let (mut data, mut at) = (vec![], 0);
    for i in 0..b.len() {
        if b[i] != old[i] || i - at == 255 {
            data.extend([(i - at) as u8, 1, b[i]]);
            at = i + 1;
        }
    }
    piece(3, template, &data)
}

fn wire_new(number: u32, pieces: &[u8], chip: bool) -> Wire {
    let w = wire(vec![0xFFFF; 8192], number);
    for (i, &v) in pieces.iter().enumerate() {
        let mut m = w.0.borrow_mut();
        let at = if chip { 0x3FF } else { 0xFFF } - i;
        if chip {
            m.burnt[at / 4] |= (v as u32) << (8 * (at % 4));
        } else {
            let bits = 8 * (at % 2);
            m.rom[at / 2] = m.rom[at / 2] & !(0xFF << bits) | (v as u16) << bits;
        }
    }
    w
}

/// The newer ones: what they are, the example their EEPROM is like, what is
/// not as there (antennas, bands, tables), and whether it is in the chip.
type New = (u16, u32, usize, &'static [(usize, u8)], bool);
const NEWS: [New; 7] = [
    (0x0030, 0x001C_03FF, 0, &[(32, 0x77), (33, 3), (43, 0)], false),
    (0x0033, 0x001C_04FF, 1, &[(32, 0x33), (33, 3)], true),
    (0x0032, 0x0024_01FF, 0, &[(32, 0x11), (33, 2), (48, 0)], false),
    (0x0037, 0x0024_01FF, 0, &[(32, 0x11), (33, 2), (48, 0x11)], true),
    (0x0034, 0x0028_02FF, 0, &[(32, 0x33), (33, 3), (48, 0)], true),
    (0x0034, 0x0028_03FF, 0, &[(32, 0x33), (33, 3), (48, 0)], false),
    (0x0036, 0x002C_01FF, 0, &[(32, 0x11), (33, 2), (48, 0)], true),
];

fn new((_, number, kind, change, chip): New) -> Wire {
    wire_new(number, &rom_new(kind, change), chip)
}

/// The driver and the model of its card, as the kernel has them.
pub struct Pc {
    card: &'static Card<Wire>,
    pub m: &'static RefCell<Model>,
    life: Pin<Box<dyn Future<Output = ()>>>,
    over: bool,
}

const CARDS: [(u16, u32, &Layout); 5] =
    [(0x002A, 0x0008_01FF, &BOTH), (0x0029, 0x0008_01FF, &BOTH), (0x002B, 0x000C_02FF, &SMALL), (0x002E, 0x0018_03FF, &TWO), (0x002D, 0x0018_01FF, &TWO)];

impl Pc {
    fn new((id, number, at): (u16, u32, &Layout)) -> Pc {
        Pc::with(wire(rom(at), number), id)
    }

    fn with(w: Wire, id: u16) -> Pc {
        let card: &'static Card<Wire> = Box::leak(Box::new(Card::new(w, w.0.borrow().mem, id)));
        Pc { card, m: w.0, life: Box::pin(run(card)), over: false }
    }

    fn pass(&mut self, now: u64) {
        self.card.set_now(now);
        for _ in 0..100_000 {
            if self.over {
                return;
            }
            self.over = self.life.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_ready();
            assert!(self.card.master.get() || !self.m.borrow().uses(), "memory before a reset");
            if !self.card.busy.get() {
                return;
            }
        }
        panic!("it never rests");
    }
}

impl Radio for Pc {
    fn tune(&mut self, channel: u8, peer: Option<Peer>) {
        self.card.tune(channel, peer)
    }
    fn ready(&self) -> bool {
        self.card.ready()
    }
    fn send(&mut self, frame: &[u8], data: bool) -> bool {
        self.card.send(frame, data)
    }
    fn has_room(&self) -> bool {
        self.card.has_room()
    }
    fn strong(&self) -> bool {
        true
    }
    fn random(&mut self, _: &mut [u8]) {}
    fn after(&self, channel: u8) -> Option<u8> {
        self.card.after(channel)
    }
    fn asks(&self, channel: u8) -> bool {
        self.card.asks(channel)
    }
    fn leave(&mut self) {
        self.card.leave()
    }
    fn n(&self, channel: u8) -> bool {
        self.card.n(channel)
    }
    fn streams(&self) -> usize {
        self.card.streams()
    }
    fn block(&mut self, _: usize, _: Option<Block>) -> bool {
        true
    }
    fn blocks(&self, _: usize) -> Option<bool> {
        Some(true)
    }
}

impl Via for Pc {
    fn hear(&mut self, f: &[u8], channel: u8) {
        self.m.borrow_mut().hear(f, channel);
    }
    fn tick(&mut self, now: u64) -> Vec<(Vec<u8>, i8, u8)> {
        self.pass(now);
        let mut got = vec![];
        self.card.heard(|f, signal, channel| got.push((f.to_vec(), signal, channel)));
        got
    }
    fn sent(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.m.borrow_mut().sent)
    }
}

/// All of `CARDS` and `NEWS`.
const ALL: usize = CARDS.len() + NEWS.len();

fn pc(i: usize) -> Pc {
    match i.checked_sub(CARDS.len()) {
        None => Pc::new(CARDS[i]),
        Some(i) => Pc::with(new(NEWS[i]), NEWS[i].0),
    }
}

/// One with this in its EEPROM.
fn pc_new(i: usize, change: &[(usize, u8)]) -> Pc {
    let (id, number, kind, old, chip) = NEWS[i];
    Pc::with(wire_new(number, &rom_new(kind, &[old, change].concat()), chip), id)
}

type Shared = (&'static Card<Wire>, &'static RefCell<Model>);

fn world(rsn: &[u8], channel: u8, card: (u16, u32, &Layout)) -> (World, Shared) {
    world_of(rsn, channel, Pc::new(card))
}

fn world_of(rsn: &[u8], channel: u8, mut pc: Pc) -> (World, Shared) {
    pc.pass(0);
    assert_eq!(pc.card.fault(), None);
    assert_eq!(pc.card.mac(), Some(OWN));
    let shared = (pc.card, pc.m);
    (World::with(rsn, channel, Some(Box::new(pc))), shared)
}

/// Frames both ways, more than the rings have.
fn traffic(w: &mut World, n: u16) {
    for i in 0..n {
        let f = w.sealed(0, 100 + i, 0, 0, &OWN, &[TEXT, &i.to_le_bytes()].concat());
        w.got.clear();
        w.hear(&f);
        assert_eq!(w.got.len(), 1, "frame {i}");
        assert_eq!(w.got[0][14..], [&b"hello"[..], &i.to_le_bytes()].concat());
        w.air.sent.clear();
        let out = [&AP[..], &OWN, &[8, 0], b"out", &i.to_le_bytes()].concat();
        assert!(w.st.send(&out, w.now, &mut w.air), "frame {i} out");
        let mut f = w.air.sent.pop().unwrap();
        let h = super::super::super::frame::Head::parse(&f).unwrap();
        assert!(w.keys.open(&mut f, &h).is_some());
        w.run(10);
    }
}

#[test]
fn networks_with_each_card() {
    for (i, card) in CARDS.into_iter().enumerate() {
        for channel in [6, 36, 149] {
            if channel > 14 && card.2.len != BOTH.len {
                continue;
            }
            let (w, (c, m)) = world(RSN_WPA2, channel, card);
            let mut w = if i % 2 == 0 { w.n() } else { w }.joined(RSN_WPA2);
            assert_eq!(w.air.streams(), if card.2.len == SMALL.len { 1 } else { 2 });
            m.borrow_mut().rates.clear();
            traffic(&mut w, 300);
            // It found out that faster goes well too.
            let best = if i % 2 == 0 { 0x87 } else { 0x0E };
            assert_eq!(m.borrow().rates.last(), Some(&best), "{card:x?}", card = card.0);
            assert_eq!((c.falls.get(), c.fault()), (0, None));
        }
    }
    let (w, _) = world(RSN_WPA3, 11, CARDS[2]);
    traffic(&mut w.joined3(), 5);
    let (w, _) = world(RSN_WPA3, 100, CARDS[0]);
    traffic(&mut w.joined3(), 5);
}

#[test]
fn networks_with_each_newer_card() {
    for (i, card) in NEWS.into_iter().enumerate() {
        for channel in [6, 36, 149] {
            if channel > 14 && card.3[1].1 == 2 {
                continue;
            }
            let (w, (c, m)) = world_of(RSN_WPA2, channel, pc(CARDS.len() + i));
            let mut w = if i % 2 == 0 { w.n() } else { w }.joined(RSN_WPA2);
            assert_eq!(w.air.streams(), (card.3[0].1 & 7).count_ones() as usize);
            m.borrow_mut().rates.clear();
            traffic(&mut w, 300);
            let best = if i % 2 == 0 { 0x87 } else { 0x0E };
            assert_eq!(m.borrow().rates.last(), Some(&best), "{:x?}", card.0);
            assert_eq!((c.falls.get(), c.fault()), (0, None));
        }
        let (w, _) = world_of(RSN_WPA3, 11, pc(CARDS.len() + i));
        traffic(&mut w.joined3(), 5);
    }
}

/// The station looks at other channels now and then, and comes back.
#[test]
fn a_scan_while_joined() {
    for i in [0, 5, 9] {
        let (w, (_, m)) = world_of(RSN_WPA2, 36, pc(i));
        let mut w = w.joined(RSN_WPA2);
        let before = m.borrow().resets;
        w.st.watch(w.now);
        w.run(60_000);
        assert_eq!(w.st.state(&w.known), State::Online);
        assert!(m.borrow().resets > before + 20, "it looked around");
        traffic(&mut w, 10);
    }
}

#[test]
fn cards_that_do_not_work() {
    let after = |trick: Trick, card: usize| {
        let mut pc = pc(card);
        pc.m.borrow_mut().trick = trick;
        for t in 0..2000 {
            // It goes on where nothing is heard, with the radio off.
            assert!(!pc.card.ready() || !pc.m.borrow().active());
            if t == 0 || pc.card.ready() {
                pc.card.tune(t as u8 % 13 + 1, None);
            }
            pc.pass(4 * t);
            assert!(!pc.card.has_room());
        }
        pc.card.fault()
    };
    for card in 0..ALL {
        assert_eq!(after(Trick::Gone, card), Some("it does not wake up"));
        assert_eq!(after(Trick::Sleeps, card), Some("it does not wake up"));
        assert_eq!(after(Trick::Noisy, card), Some("it does not start"));
    }
    // One that is not known, and EEPROMs that say nothing.
    let life = |number: u32, rom: Vec<u16>, id: u16| {
        let mut pc = Pc::with(wire(rom, number), id);
        pc.pass(0);
        pc.card.fault()
    };
    assert_eq!(life(0x0008_00FF, rom(&BOTH), 0x2A), Some("its chip is not known"));
    assert_eq!(life(0x001C_03FF, rom(&BOTH), 0x2A), Some("its chip is not known"));
    assert_eq!(life(CARDS[0].1, vec![0xFFFF; 8192], 0x2A), Some("its EEPROM is not readable"));
    // No sensor.
    let bad = with(rom(&TWO), TWO.start, 31, 0);
    assert_eq!(life(CARDS[3].1, bad, 0x2E), Some("its EEPROM is of a kind that is not known"));
}

#[test]
fn newer_eeproms_that_say_nothing() {
    let life = |w: Wire, id: u16| {
        let mut pc = Pc::with(w, id);
        pc.pass(0);
        assert_eq!(pc.card.mac(), None);
        pc.card.fault()
    };
    let of = |pieces: &[u8]| life(wire_new(NEWS[0].1, pieces, false), 0x30);
    let unreadable = Some("its EEPROM is not readable");
    assert_eq!(of(&[]), unreadable);
    assert_eq!(life(wire_new(NEWS[0].1, &[], true), 0x30), unreadable);
    let good = rom_new(0, NEWS[0].3);
    // A sum that is wrong; kinds of pieces and examples that are not known;
    // one that goes on behind the end, and one that is cut.
    let mut bad = good.clone();
    bad[5] ^= 1;
    assert_eq!(of(&bad), unreadable);
    for one in [piece(1, 0, &[1, 2]), piece(3, 9, &[2, 1, 5]), piece(3, 2, &[255, 200].repeat(120)), piece(3, 2, &[2, 9, 5]), piece(0, 0, &[7; 100])] {
        assert_eq!(of(&one), unreadable);
    }
    // One after a good one that is not known, too; a damaged one is left out.
    assert_eq!(of(&[&good[..], &piece(1, 0, &[1, 2])].concat()), unreadable);
    let mut pc = Pc::with(wire_new(NEWS[0].1, &[&good[..], &bad].concat(), false), 0x30);
    pc.pass(0);
    assert_eq!((pc.card.mac(), pc.card.fault()), (Some(OWN), None));
    // Amplifiers for which there is no table.
    assert_eq!(life(wire_new(NEWS[0].1, &rom_new(0, &[(48, 0x95)]), false), 0x30), Some("its EEPROM is of a kind that is not known"));
    // The number on the bus and the chip's own do not fit.
    for (number, id) in [(0x001C_03FF, 0x34), (0x0028_02FF, 0x30), (0x0008_01FF, 0x30), (0x0280_02FF, 0x2A)] {
        assert_eq!(life(wire_new(number, &good, false), id), Some("its chip is not known"));
    }
}

/// It goes while it works, or stops sending: it starts again, or ends.
#[test]
fn a_card_that_breaks() {
    for i in [2, 5, 7, 11] {
        let (w, (c, m)) = world_of(RSN_WPA2, 6, pc(i));
        let mut w = w.joined(RSN_WPA2);
        m.borrow_mut().trick = Trick::Stuck;
        let out = [&AP[..], &OWN, &[8, 0], b"out"].concat();
        w.st.send(&out, w.now, &mut w.air);
        w.run(4000);
        assert!(c.falls.get() > 0 && c.fault().is_none(), "{:?}", c.fault());
        m.borrow_mut().trick = Trick::None;
        w.run(3000);
        traffic(&mut w, 40);
        m.borrow_mut().trick = Trick::Gone;
        w.run(2000);
        assert_eq!(c.fault(), Some("it does not start"));
    }
}

/// Whatever it says, nothing outside its buffers is touched, and frames that
/// are whole still arrive.
#[test]
fn garbage_and_a_lost_word() {
    for card in [0, 2, 3, 5, 7, 11] {
        let (w, (c, m)) = world_of(RSN_WPA2, 6, pc(card));
        let mut w = w.joined(RSN_WPA2);
        m.borrow_mut().trick = Trick::Garbage;
        for i in 0..2000 {
            let f = w.frame(0, i, 0, 0, &OWN, &[7; 900]);
            w.hear(&f);
        }
        assert_eq!(c.fault(), None);
        // The newer ones have no such trick, but may have to be reset.
        m.borrow_mut().trick = Trick::Forgets;
        w.run(5000);
        let mut got = 0;
        for i in 0..500 {
            let f = w.sealed(0, 3000 + i, 0, 0, &OWN, TEXT);
            w.got.clear();
            w.hear(&f);
            w.run(10);
            got += w.got.len();
        }
        assert!(got > 450, "{got}");
    }
}

/// Off and on again, as the kernel does it around a sleep: another `run` on
/// the same chip, which had its rings somewhere.
#[test]
fn after_a_sleep() {
    for i in [0, 5, 9] {
        let mut pc = pc(i);
        pc.card.tune(6, None);
        (0..10).for_each(|t| pc.pass(4 * t));
        assert!(pc.card.ready() && pc.m.borrow().uses());
        let (m, id) = (pc.m, pc.card.id);
        drop(pc);
        let mut pc = Pc::with(Wire(m), id);
        pc.card.tune(36, None);
        // It may not use memory until its reset.
        assert!(!pc.card.master.get());
        (0..10).for_each(|t| pc.pass(4 * t));
        assert!(pc.card.ready());
        assert_eq!(m.borrow().channel(), 36);
    }
}

/// Keys that another system left are gone, and the chip looks for none.
#[test]
fn no_keys_in_the_chip() {
    for i in 0..ALL {
        let mut pc = pc(i);
        pc.m.borrow_mut().regs[0x8800 / 4..0x9800 / 4].fill(0x5A5A_5A5A);
        pc.card.tune(6, None);
        (0..10).for_each(|t| pc.pass(4 * t));
        assert!(pc.card.ready());
        let m = pc.m.borrow();
        assert!(m.regs[0x8800 / 4..0x9800 / 4].iter().enumerate().all(|(i, &v)| v == if i % 8 == 5 { 7 } else { 0 }));
        assert_eq!(m.regs[0x8048 / 4] & 0x18, 0x18);
    }
}

/// The laptop's switch, wired either way: nothing is sent while it is off.
#[test]
fn a_switch_of_the_laptop() {
    for (card, pins) in [(0, 10), (2, 12), (3, 11)] {
        for reversed in [0, 2] {
            let (id, number, at) = CARDS[card];
            // On pin 3.
            let mut pc = Pc::with(wire(with(rom(at), at.start, 20, 1 | reversed | 3 << 2), number), id);
            let turn = |m: &RefCell<Model>, on: bool| m.borrow_mut().regs[0x4048 / 4] = ((on == (reversed == 0)) as u32) << (pins + 3);
            turn(pc.m, false);
            pc.card.tune(6, None);
            (0..100).for_each(|t| pc.pass(4 * t));
            assert!(pc.card.dark.get() && !pc.card.ready() && pc.m.borrow().resets < 2);
            turn(pc.m, true);
            (100..200).for_each(|t| pc.pass(4 * t));
            assert!(!pc.card.dark.get() && pc.card.ready() && pc.card.has_room());
            let polarity = pc.m.borrow().regs[0x4050 / 4];
            assert_eq!(polarity, if reversed == 0 { 8 } else { 0 });
            turn(pc.m, false);
            pc.pass(1000);
            assert!(pc.card.dark.get() && !pc.card.has_room() && !pc.m.borrow().uses() && !pc.m.borrow().active());
            assert_eq!((pc.card.fault(), pc.card.falls.get()), (None, 0));
        }
    }
    // The newer ones: on pin 3, or 13 for those with Bluetooth.
    for (i, pin) in [(0, 3), (1, 3), (2, 3), (4, 13), (6, 13)] {
        for reversed in [0, 2] {
            let mut pc = pc_new(i, &[(35, 1 | reversed | pin << 2)]);
            let turn = |m: &RefCell<Model>, on: bool| m.borrow_mut().regs[0x404C / 4] = ((on == (reversed == 0)) as u32) << pin;
            turn(pc.m, false);
            pc.card.tune(6, None);
            (0..100).for_each(|t| pc.pass(4 * t));
            assert!(pc.card.dark.get() && !pc.card.ready() && !pc.m.borrow().uses());
            turn(pc.m, true);
            (100..200).for_each(|t| pc.pass(4 * t));
            assert!(!pc.card.dark.get() && pc.card.ready() && pc.m.borrow().active());
            turn(pc.m, false);
            pc.pass(1000);
            assert!(pc.card.dark.get() && !pc.card.has_room() && !pc.m.borrow().active());
        }
    }
    // A pin that an AR9462 has not.
    let mut pc = pc_new(4, &[(35, 1 | 20 << 2)]);
    pc.pass(0);
    assert_eq!(pc.card.fault(), Some("its EEPROM has a switch that the chip has not"));
}

/// What the maker did not get allowed is not offered, nor used.
#[test]
fn cards_without_802_11n() {
    let flags = |id, card: usize, flags| Pc::with(wire(with(rom(CARDS[card].2), CARDS[card].2.start, 6, flags), CARDS[card].1), id);
    let has = |mut pc: Pc| {
        pc.pass(0);
        assert_eq!(pc.card.fault(), None);
        [pc.card.n(6), pc.card.n(36)]
    };
    assert_eq!(has(flags(0x2A, 0, 3)), [true, true]);
    assert_eq!(has(flags(0x2A, 0, 0x23)), [false, true]);
    assert_eq!(has(flags(0x2A, 0, 0x13)), [true, false]);
    assert_eq!(has(flags(0x2C, 2, 2)), [false, false]);
    assert_eq!(has(pc_new(0, &[(33, 3)])), [true, true]);
    assert_eq!(has(pc_new(0, &[(33, 0x23)])), [false, true]);
    assert_eq!(has(pc_new(4, &[(33, 0x13)])), [true, false]);

    let mut pc = flags(0x2B, 2, 0x22);
    pc.pass(0);
    let m = pc.m;
    let mut w = World::with(RSN_WPA2, 6, Some(Box::new(pc))).n().joined(RSN_WPA2);
    m.borrow_mut().rates.clear();
    traffic(&mut w, 100);
    assert!(m.borrow().rates.iter().all(|r| r & HT == 0));
}

/// An antenna that loses power counts as one without gain.
#[test]
fn the_gain_of_an_ar9287() {
    let limits = |gain| {
        let rom = with(with(rom(&TWO), TWO.start, 96 + TWO.antenna, gain), TWO.start, 96 + TWO.antenna + 1, gain);
        let p = Eeprom::new(&TWO, rom[0], &rom[TWO.start as usize..][..TWO.len / 2]).unwrap().power(2437, 2).unwrap();
        (p.cck, p.ofdm, p.ht)
    };
    assert_eq!(limits(0xFE), limits(0));
    // 20 dBm at most, less 3 for two antennas and 8 for the gain.
    assert!(limits(16).1.iter().all(|&p| p <= 18));
}

/// Such a card answers on 5 GHz only: the look around goes over the rest.
#[test]
fn a_card_for_5_ghz_only() {
    let (id, number, at) = CARDS[0];
    for pc in [Pc::with(wire(with(rom(at), at.start, 6, 1), number), id), pc_new(0, &[(33, 1)])] {
        let (w, (_, m)) = world_of(RSN_WPA2, 36, pc);
        let mut w = w.joined(RSN_WPA2);
        traffic(&mut w, 10);
        assert_eq!(m.borrow().channel(), 36);
    }
}

/// Neither half of a frame that did not fit is taken for one.
#[test]
fn frames_in_two_pieces() {
    for card in [0, 5] {
        let (w, (_, m)) = world_of(RSN_WPA2, 6, pc(card));
        let mut w = w.joined(RSN_WPA2);
        for i in 0..200 {
            m.borrow_mut().trick = if i % 2 == 0 { Trick::Splits } else { Trick::None };
            let f = w.sealed(0, 100 + i, 0, 0, &OWN, TEXT);
            w.got.clear();
            w.hear(&f);
            assert_eq!(w.got.len(), i as usize % 2);
            w.run(10);
        }
        // The second half comes after the card was asked for frames, in
        // either queue of the newer ones.
        for i in 0..200 {
            let f = w.sealed(0, 400 + i, 0, 0, &OWN, TEXT);
            for (trick, n) in [(Trick::Half, 0), (Trick::None, 0), (Trick::None, 1)] {
                m.borrow_mut().trick = trick;
                w.got.clear();
                w.hear(&f);
                assert_eq!(w.got.len(), n, "{card} {i}");
            }
            w.run(10);
        }
    }
}

#[test]
fn air_times() {
    // 1500 bytes with 1 Mb/s, 54 Mb/s, and MCS 7; 14 bytes with 24 Mb/s.
    assert_eq!(airtime((0x1B, 2), 1500), 10 + 192 + 12000);
    assert_eq!(airtime((0x0C, 108), 1500), 16 + 20 + 4 * 56);
    assert_eq!(airtime((0x87, 130), 1500), 36 + 4 * 47);
    assert_eq!(airtime((0x09, 48), 14), 16 + 20 + 8);
}

/// All registers after a reset and three rounds of care are as Linux' ath9k
/// leaves them with the same card: its code ran on the same model, with the
/// EEPROMs of `rom`, and gave these sums (and with some 3500 others).
#[test]
fn registers_as_ath9k_has_them() {
    // The third has its power set by a sensor.
    let cases = [
        (0, None, 2437, 0x710059e5736c6423u64),
        (0, None, 5180, 0x2f2bb349e17fb06d),
        (0, Some((36, 1)), 2462, 0x682a4ee8570120db),
        (0, Some((36, 1)), 5785, 0x1287bff0b3993a28),
        (2, None, 2412, 0xb14048f2d24bfb3f),
        (3, None, 2472, 0x889d13b4191ba3a4),
        (4, None, 2437, 0x411f59dc872a9568),
        // This one says that its tables start at 0 dBm, which it has none of.
        (3, Some((32, 0)), 2442, 0x7b762ca8c6b41292),
    ];
    let sums = cases.map(|(card, change, freq, _)| {
        let (id, number, at) = CARDS[card];
        let rom = change.map_or(rom(at), |(i, v)| with(rom(at), at.start, i, v));
        let w = wire(rom, number);
        let c = Card::new(w, 0, id);
        let kind = [Kind::Ar9280, Kind::Ar9280, Kind::Ar9285, Kind::Ar9287, Kind::Ar9287][card];
        whole(async {
            assert!(mac::power_on(&c).await && mac::awake(&c).await);
            w.0.borrow_mut().regs.fill(0);
            let mut chip = ar9002::Chip::new(&c, kind, number >> 8 & 0xF, c.id).await.unwrap();
            assert!(chip.reset(&c, freq, &OWN, true).await == End::Works, "{:?}", c.fault());
            for i in 0..3 {
                c.set_now(100_000 * (i + 1));
                chip.care(&c, freq > 4800).await;
                w.0.borrow_mut().regs[0x9920 / 4] &= !(1 << 16);
            }
        });
        // Not those that only one of the two writes: the mask for more than
        // one address, the keys, and the noise, measured at other times; nor
        // the two where `board_small` follows OpenBSD.
        let m = w.0.borrow();
        let regs = m.regs.iter().enumerate().map(|(i, v)| (4 * i as u32, *v));
        let regs = regs.filter(|r| r.1 != 0 && !matches!(r.0, 0x407C | 0x7000..0x7100 | 0x80E0 | 0x80E4 | 0x8800..0x9800 | 0x9860) && !(card == 2 && matches!(r.0, 0x9834 | 0x9960)));
        regs.fold(0xCBF2_9CE4_8422_2325, |h, r| (h ^ (r.0 as u64) << 32 ^ r.1 as u64).wrapping_mul(0x100_0000_01B3))
    });
    assert_eq!(sums, cases.map(|c| c.3), "{sums:#x?}");
}

/// The same for the newer ones; its code ran with 1650 others. These have
/// antennas where ath9k puts what it measured in the same place as jinxed.
#[test]
fn registers_of_the_newer_as_ath9k_has_them() {
    let cases = [
        (0, 2437, 0x286c4f5c0693a267u64),
        (0, 5180, 0x4ed9f6ecec08c1df),
        (1, 2462, 0x2d73fc17f8f2c903),
        (1, 5785, 0x74752eeab5a2b473),
        (2, 2412, 0x8a60f338cd8cfb17),
        (3, 2472, 0x569c85ab61402a4f),
        (4, 2437, 0x75442f5c28b64dc4),
        (4, 5500, 0x0cbb87a54463db29),
        (5, 2442, 0x069f8cf3785f4fa0),
        (6, 2437, 0xceb5c659bd083493),
    ];
    let sums = cases.map(|(i, freq, _)| {
        let w = new(NEWS[i]);
        let c = Card::new(w, w.0.borrow().mem, NEWS[i].0);
        whole(async {
            start(&c);
            assert!(mac::power_on(&c).await && mac::awake(&c).await);
            let mut chip = Chip::new(&c, NEWS[i].1).await.unwrap().unwrap();
            assert!(chip.reset(&c, freq, &OWN, true).await == End::Works, "{:?}", c.fault());
            for i in 0..3 {
                c.set_now(100_000 * (i + 1));
                chip.care(&c, freq > 4800).await;
                w.0.borrow_mut().regs[0x980C / 4] &= !(1 << 16);
            }
        });
        // Not what is the PC's memory, either.
        let m = w.0.borrow();
        let regs = m.regs.iter().enumerate().map(|(i, v)| (4 * i as u32, *v));
        let regs = regs.filter(|r| r.1 != 0 && !matches!(r.0, 0x830 | 0x834 | 0x4084 | 0x80E0 | 0x80E4 | 0x8800..0x9800 | 0x1_5F1C));
        regs.fold(0xCBF2_9CE4_8422_2325, |h, r| (h ^ (r.0 as u64) << 32 ^ r.1 as u64).wrapping_mul(0x100_0000_01B3))
    });
    assert_eq!(sums, cases.map(|c| c.2), "{sums:#x?}");
}
