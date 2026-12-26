//! The chips' life against a model of their registers, on USB and on PCI
//! Express: the power, the program's way through the frames' memory, the
//! radio's registers, the messages.

use super::super::tests::{fuses, peer, AP, MAC as OWN};
use super::super::{run, Op, CHUNK, OUT_MAX, RATES};
use super::*;
use core::future::Future;
use core::pin::{pin, Pin};
use core::task::{Context, Waker};
use std::vec;
use std::vec::Vec;

const ALL: [Model; 3] = [Model::R21c, Model::R22b, Model::R22c];
const WIRES: [Wires; 3] = [Wires::Usb { outs: 2, mps: 512 }, Wires::Usb { outs: 3, mps: 1024 }, Wires::Pci];

/// Registers that remember, with what the chip does by itself.
pub struct Chip3081 {
    model: Model,
    pub m: Vec<u8>,
    fuse: Vec<u8>,
    pub program: Vec<u8>,
    /// What was sent for its memory, and what was moved from there, by place.
    page: Vec<u8>,
    memory: Vec<(u32, Vec<u8>)>,
    shared: Vec<u32>,
    pub rf: [[u32; 256]; 2],
    /// Which radio's registers were written, in order; what; and the pause
    /// that the last one needs, on PCI Express.
    pub wrote: Vec<(usize, u32, u32)>,
    pause: Option<u32>,
    /// Long messages and short ones.
    pub told: Vec<[u32; 3]>,
    pub short: Vec<u32>,
    pub rings: usize,
    pub left: usize,
    pub asked: usize,
}

/// A program of three parts, and where they go.
fn program() -> Vec<u8> {
    let mut p = vec![0; 64];
    let mut word = |i: usize, v: u32| p[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes());
    for (i, v) in [(6, 0x10), (8, 0x8020_0000), (9, 5000), (12, 1976), (13, 300), (14, 0x8A00_0000), (15, 0x0010_0000)] {
        word(i, v);
    }
    p.extend((0..5000 + 1976 + 300 + 24).map(|i: u32| (i * 7 + (i >> 8)) as u8));
    p
}

impl Chip3081 {
    pub fn new(model: Model, wires: Wires, wiring: u8) -> Chip3081 {
        let at = match (wires, model) {
            (Wires::Pci, Model::R22c) => 0x120,
            (Wires::Pci, _) => 0xD0,
            (_, Model::R22c) => 0x157,
            _ => 0x107,
        };
        let mut rom = [0xFF; 768];
        rom[0x10..0x1E].copy_from_slice(&[40, 41, 42, 43, 44, 45, 38, 38, 39, 39, 40, 0x02, 0, 0]);
        rom[0x3A..0x48].copy_from_slice(&[41, 41, 42, 43, 44, 45, 38, 38, 39, 39, 40, 0x02, 0, 0]);
        (rom[0xB9], rom[0xC1], rom[0xCA]) = (0x25, 0, wiring);
        rom[at..at + 6].copy_from_slice(&OWN);
        let mut c = Chip3081 {
            model,
            m: vec![0; 65536],
            fuse: fuses(&rom),
            program: program(),
            page: vec![],
            memory: vec![],
            shared: vec![0; 256],
            rf: [[0; 256]; 2],
            wrote: vec![],
            pause: None,
            told: vec![],
            short: vec![],
            rings: 0,
            left: usize::MAX,
            asked: 0,
        };
        c.m[0xF0..0xF4].copy_from_slice(&(3u32 << 12 | if model == Model::R21c { 0 } else { 1 << 27 }).to_le_bytes());
        (c.m[6], c.m[0x100], c.m[0x1703]) = (2, 0xEA, 0x20);
        c
    }

    fn get(&self, r: usize) -> u32 {
        le32(&self.m[r..], 0)
    }

    fn set(&mut self, r: usize, v: u32) {
        self.m[r..r + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// What its thermometer says.
    fn warm(&mut self, v: u32) {
        self.rf[0][0x42] = v;
        self.set(if self.model == Model::R22c { 0x3C00 } else { 0x2800 } + 4 * 0x42, v);
    }

    fn sipi(&self) -> [usize; 2] {
        if self.model == Model::R22c { [0x1808, 0x4108] } else { [0xC90, 0xE90] }
    }

    pub fn put(&mut self, r: u16, b: &[u8]) {
        let at = r as usize;
        let on = |c: &Chip3081| c.m[0x1D] & 1 != 0 && c.m[3] & 4 != 0;
        let ran = on(self);
        self.m[at..at + b.len()].copy_from_slice(b);
        let touches = |reg: usize| (at..at + b.len()).contains(&reg);
        self.m[5] &= !3;
        self.m[0x208] &= !1;
        if at == 0x30 && self.m[0x33] & 0x80 == 0 {
            let i = (self.get(0x30) >> 8 & 0x3FF) as usize;
            (self.m[0x30], self.m[0x33]) = (self.fuse[i], self.m[0x33] | 0x80);
        }
        // The page's flag is cleared by writing it.
        if touches(0x205) {
            self.m[0x205] &= 0x7F;
        }
        if touches(0x120B) && self.m[0x120B] & 0x80 != 0 {
            let v = self.get(0x1208);
            let n = v as usize & 0x3_FFFF;
            assert_eq!(self.get(0x1200), 0x1878_0000 + HEAD as u32);
            assert!(n <= self.page.len());
            assert!(!ran, "its processor ran");
            let to = self.get(0x1204);
            if v & 1 << 24 == 0 {
                self.memory.push((to, vec![]));
            }
            let part = self.memory.last_mut().unwrap();
            assert_eq!(part.0 + part.1.len() as u32, to);
            part.1.extend(&self.page[..n]);
            self.set(0x1208, v & 0x03FF_FFFF);
        }
        if on(self) && !ran && self.m[0x81] & 0x40 != 0 {
            let p = &self.program;
            let whole = [(0x20_0000, 64..5072), (0x10_0000, 5072..7056), (0x0A00_0000, 7056..7364)];
            assert_eq!(self.memory.len(), 3);
            for (part, (to, from)) in self.memory.iter().zip(whole) {
                assert_eq!(part.0, to);
                assert!(part.1 == p[from]);
            }
            assert_eq!(self.m[0x80], 0x78);
            self.m[0x81] |= 0xC0;
            // What the chip can.
            self.m[0x1A0] = 0x19;
        }
        if at == 0x1700 {
            let v = self.get(0x1700);
            let reg = v as usize & 0xFFF;
            match v >> 16 {
                0x800F => self.set(0x1708, self.shared[reg]),
                0xC00F => self.shared[reg] = self.get(0x1704),
                _ => panic!("{v:x}"),
            }
            self.m[0x1703] |= 0x20;
        }
        for i in 0..2 {
            if at == self.sipi()[i] {
                let v = self.get(at);
                self.rf[i][(v >> 20 & 0xFF) as usize] = v & 0xF_FFFF;
                self.wrote.push((i, v >> 20 & 0xFF, v & 0xF_FFFF));
                self.pause = Some(13);
            }
            let window = if self.model == Model::R22c { [0x3C00, 0x4C00] } else { [0x2800, 0x2C00] }[i];
            if self.model == Model::R22c && (window..window + 0x400).contains(&at) {
                self.rf[i][(at - window) / 4] = self.get(at) & 0xF_FFFF;
                self.wrote.push((i, (at - window) as u32 / 4, self.get(at) & 0xF_FFFF));
                self.pause = Some(1);
            }
            for k in 0..256 {
                self.set(window + 4 * k, self.rf[i][k]);
            }
        }
        if (0x1D0..0x1E0).contains(&at) {
            self.short.push(self.get(at));
        }
    }

    pub fn bulk(&mut self, b: &[u8]) {
        assert!(b.len() % 512 != 0);
        let whole = if self.model == Model::R22c { 48 } else { 32 };
        assert_eq!(b[..whole].chunks(2).fold(0, |s, p| s ^ u16::from_le_bytes([p[0], p[1]])), 0);
        assert_eq!(le32(b, 0) & 0xFFFF, b.len() as u32 - 48);
        match le32(b, 1) >> 8 & 31 {
            BEACON => {
                self.page = b[HEAD..].to_vec();
                self.m[0x205] |= 0x80;
            }
            COMMAND => {
                assert_eq!(b.len(), 80);
                self.told.push([le32(b, 12), le32(b, 13), le32(b, 14)]);
                if b[50] == 0x0E {
                    self.m[0x2D9C] = 0xAA;
                    if self.model != Model::R22c {
                        self.rf[0][8] = 0xABCDE;
                        self.set(0x2820, 0xABCDE);
                    }
                }
            }
            q => panic!("queue {q}"),
        }
    }

    /// Lets `life` go on for so many ms.
    pub fn go(&mut self, b: &Bus, life: &mut Pin<&mut impl Future<Output = ()>>, now: &mut u64, ms: u64) -> bool {
        for _ in 0..ms {
            *now += 1;
            b.set_now(*now);
            // A request takes a while.
            for _ in 0..20 {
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
                // rtw_phy_write_rf_reg_sipi and rtw_phy_write_rf_reg wait so long.
                if let Some(us) = self.pause.take().filter(|_| b.wires == Wires::Pci) {
                    assert_eq!(op, Op::Wait(us));
                }
                match op {
                    Op::Read(r, n) => {
                        assert_eq!(r % n as u16, 0, "a read of {n} at {r:x}");
                        b.done(Some(&self.m[r as usize..][..n as usize]));
                    }
                    Op::File(name, at) => {
                        assert!(name.starts_with("/arcane/system/firmware/rtw882"));
                        let rest = &self.program[(at as usize).min(self.program.len())..];
                        b.done(Some(&rest[..rest.len().min(CHUNK)]));
                    }
                    Op::Write(r, n) => {
                        self.put(r, &buf[..n]);
                        b.done(Some(&[]));
                    }
                    Op::Bulk(n) => {
                        self.bulk(&buf[..n]);
                        b.done(Some(&[]));
                    }
                    Op::Rings => {
                        self.rings += 1;
                        b.done(Some(&[]));
                    }
                    Op::Wait(_) => b.done(Some(&[])),
                }
            }
        }
        true
    }
}

fn wiring(model: Model) -> &'static [u8] {
    match model {
        Model::R21c => &[0, 2, 4, 6, 0x22],
        Model::R22b => &[2, 3, 5],
        _ => &[0, 1, 2, 3, 4, 5, 6],
    }
}

#[test]
fn each_starts_and_joins() {
    for model in ALL {
        for (i, wires) in WIRES.into_iter().enumerate() {
            let wiring = wiring(model);
            let b = Bus::new(model, wires);
            let mut air = Chip3081::new(model, wires, wiring[i % wiring.len()]);
            let mut now = 0;
            let mut life = pin!(run(&b));
            assert!(air.go(&b, &mut life, &mut now, 6000), "{model:?} {:?} at {}", b.fault(), b.step());
            assert_eq!(b.mac(), Some(OWN), "{model:?} at {}", b.step());
            assert_eq!(air.rings, if wires == Wires::Pci { 2 } else { 0 });
            assert_eq!(air.told.iter().map(|t| t[0] >> 16).collect::<Vec<_>>(), [0x0D, 0x11]);
            assert_eq!(air.told.iter().map(|t| t[1]).collect::<Vec<_>>(), [12, 16 | 1 << 16]);
            assert_eq!(air.shared[0x38], 0x7700, "without Bluetooth the antenna is its own");
            if model == Model::R22c {
                // rtw8822c_hw_spec: .rf_tbl = {rf_b, rf_a}.
                let first = air.wrote.iter().position(|w| w.0 == 0).unwrap();
                assert!(first > 500 && air.wrote[..first].iter().all(|w| w.0 == 1), "{first}");
            }
            b.tune(11, None);
            assert!(air.go(&b, &mut life, &mut now, 900) && b.ready(), "{model:?} at {}", b.step());
            assert_eq!(air.rf[0][0x18] & 0xFF, 11, "{model:?}");
            if model != Model::R22c {
                // About what the factory measured, for each rate.
                assert!(air.m[0x1D00..0x1D14].iter().all(|p| (20..=63).contains(p)), "{:?}", &air.m[0x1D00..0x1D14]);
            }
            b.tune(6, Some(peer(true)));
            assert!(air.go(&b, &mut life, &mut now, 1500) && b.ready());
            assert_eq!((&air.m[0x610..0x616], &air.m[0x618..0x61E]), (&OWN[..], &AP[..]));
            assert_eq!(air.told.last().unwrap()[0] >> 16, 0x0E, "calibrated for the channel");
            assert_eq!(air.short[air.short.len() - 2..], [0x101, 0x4003_0040]);
            air.wrote.clear();
            // Warmer or not: rtw8822c_pwr_track reads 0x7E and starts with bit
            // 19, the others 0xFC00 with bits 16 and 17.
            let (at, start) = if model == Model::R22c { (1, vec![1 << 19, 0, 1 << 19]) } else { (10, vec![3 << 16]) };
            air.warm(30 << at);
            let told = air.told.len();
            assert!(air.go(&b, &mut life, &mut now, 30_000));
            assert_eq!(air.told.len(), told, "as warm as before");
            let mut warm = air.wrote.iter().filter(|w| w.1 == 0x42).map(|w| w.2 & if at == 1 { 1 << 19 } else { 3 << 16 });
            assert!(start.iter().all(|s| warm.next() == Some(*s)));
            air.warm(39 << at);
            assert!(air.go(&b, &mut life, &mut now, 30_000));
            assert_eq!(air.told[told..].iter().map(|t| t[0] >> 16).collect::<Vec<_>>(), [0x0E], "calibrated once more");

            let mut f = vec![0x88, 0x41, 0, 0];
            f.extend(AP.iter().chain(&OWN).chain(&AP).chain(&[0x50, 1, 0, 0]));
            f.extend([7; 100]);
            let mut out = [0; OUT_MAX];
            let (pipe, n) = b.wrap(&f, true, &mut out).unwrap();
            assert_eq!((pipe, n), (if let Wires::Usb { outs, .. } = wires { outs as usize - 1 } else { 1 }, HEAD + f.len()));
            assert_eq!(out[HEAD..n], f);
            assert_eq!((le32(&out, 1) >> 8 & 31, le32(&out, 9) >> 12), (0, 0x15));
            assert_eq!(b.wrap(&f, false, &mut out).unwrap().0, 0);
            assert_eq!(le32(&out, 1) >> 8 & 31, MANAGEMENT);
        }
    }
}

/// GET_EFUSE_HW_CAP_ANT_NUM: bits 21 to 23 of the second word of what the
/// program tells, which begins at 0x1A2.
#[test]
fn a_board_with_one_antenna() {
    for (says, antennas) in [(1u8, 0x11), (2, 0x33), (0, 0x33), (7, 0x33)] {
        let b = Bus::new(Model::R22b, WIRES[0]);
        let mut air = Chip3081::new(Model::R22b, WIRES[0], 3);
        air.m[0x1A8] = says << 5;
        let mut life = pin!(run(&b));
        assert!(air.go(&b, &mut life, &mut 0, 6000));
        assert_eq!(air.told[1][2] >> 24, antennas, "{says}");
    }
}

/// Wherever it stops to answer, there is one fault and no more questions.
#[test]
fn one_that_falls_silent() {
    for model in ALL {
        for left in (0..9000).step_by(397) {
            let b = Bus::new(model, WIRES[1]);
            let mut air = Chip3081 { left, ..Chip3081::new(model, WIRES[1], 2) };
            let mut life = pin!(run(&b));
            b.tune(1, Some(peer(false)));
            let on = air.go(&b, &mut life, &mut 0, 6000);
            assert_eq!(on, air.asked <= left, "{model:?} {left}");
            assert_eq!(b.fault().is_some(), !on);
            assert!(air.asked <= left + 1);
        }
        for v in [0, 0xFF] {
            let b = Bus::new(model, WIRES[2]);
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

/// The tables can be walked whole, for every version and wiring there is.
#[test]
fn a_board_nobody_knows_is_refused() {
    let b = Bus::new(Model::R22b, WIRES[0]);
    let mut air = Chip3081::new(Model::R22b, WIRES[0], 9);
    let mut life = pin!(run(&b));
    assert!(!air.go(&b, &mut life, &mut 0, 3000));
    assert_eq!(b.fault(), Some("a wiring of its board that is not known"));
    assert_eq!(b.last.get(), (0xCA, 9));
}

#[test]
fn a_file_that_lies() {
    for (at, v) in [(0x24, 0xFFFF_FFFFu32), (0x30, 0x3_FFFF), (0x34, 0x3_FFFF)] {
        let b = Bus::new(Model::R21c, WIRES[0]);
        let mut air = Chip3081::new(Model::R21c, WIRES[0], 0);
        air.program[at..at + 4].copy_from_slice(&v.to_le_bytes());
        let mut life = pin!(run(&b));
        assert!(!air.go(&b, &mut life, &mut 0, 3000));
        assert_eq!(b.fault(), Some("its program"));
    }
}

#[test]
fn frames_with_how_loud_they_were() {
    for (model, cck, ofdm) in [(Model::R21c, -48, -60), (Model::R22b, -60, -55), (Model::R22c, -57, -55)] {
        let b = Bus::new(model, WIRES[0]);
        b.on.set(6);
        let mut t = vec![];
        // One of 802.11b, one of g, and something of the program's between.
        for (i, rate) in [0u32, 0x7F, 4].into_iter().enumerate() {
            t.extend((100u32 | 4 << 16 | 2 << 24 | 1 << 26).to_le_bytes());
            t.extend([0; 4]);
            t.extend((if i == 1 { 1u32 << 28 } else { 0 }).to_le_bytes());
            t.extend(rate.to_le_bytes());
            t.extend([0; 8]);
            let mut s = [0; 34];
            (s[1], s[2], s[13], s[14], s[16]) = (50, 55, 0xC4, 0x80, 53);
            t.extend(s);
            t.extend([i as u8; 100]);
            t.resize(t.len().next_multiple_of(8), 0);
        }
        let mut got = vec![];
        b.heard(&mut t, |f, dbm, _| got.push((f[0], f.len(), dbm)));
        assert_eq!(got, [(0, 100, cck), (2, 100, ofdm)], "{model:?}");
    }
    assert_eq!(RATES[4], 12);
}
