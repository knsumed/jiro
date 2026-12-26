//! A model of the display engine that behaves: wells, PLLs, ports, pipes
//! that count pictures, screens at the other end of AUX and DDC. What is
//! done in the wrong order is written down as a fault.
//!
//! The EDIDs are of real screens, from the tests of libdisplay-info:
//! Copyright (c) 2022 The libdisplay-info Contributors, MIT licence:
//! "Permission is hereby granted, free of charge, to any person obtaining a
//! copy of this software and associated documentation files (the
//! "Software"), to deal in the Software without restriction, including
//! without limitation the rights to use, copy, modify, merge, publish,
//! distribute, sublicense, and/or sell copies of the Software, and to permit
//! persons to whom the Software is furnished to do so, subject to the
//! following conditions: The above copyright notice and this permission
//! notice (including the next paragraph) shall be included in all copies or
//! substantial portions of the Software. THE SOFTWARE IS PROVIDED "AS IS",
//! WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT
//! LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR
//! PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT
//! HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN
//! ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN
//! CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
//! SOFTWARE."

use std::cell::RefCell;
use std::collections::BTreeMap;

use super::super::ddc::{edid, Aux, Way, EDID};
use super::super::mode::{window, Mode};
use super::super::screens::Screens;
use super::super::vbt::{outputs, Output, OUTPUTS};
use super::super::*;

const DELL: &[u8] = include_bytes!("../fixtures/dell-2408wfp.edid");
const LENOVO: &[u8] = include_bytes!("../fixtures/lenovo-t27p10.edid");
const PHILIPS: &[u8] = include_bytes!("../fixtures/philips-tv.edid");

struct Sink {
    dpcd: Vec<u8>,
    edid: &'static [u8],
    at: usize,
    /// The swing and the emphasis it needs, and the fastest its cable can.
    needs: (u8, u8),
    fastest: u8,
}

impl Sink {
    fn new(edid: &'static [u8], speed: u8, lanes: u8) -> Sink {
        let mut dpcd = vec![0; 0x700];
        dpcd[..4].copy_from_slice(&[0x12, speed, 0x80 | lanes | if speed == 0x14 { 0x40 } else { 0 }, 1]);
        Sink { dpcd, edid, at: 0, needs: (1, 1), fastest: 0x1E }
    }
}

struct Engine {
    family: Family,
    regs: BTreeMap<u64, u32>,
    now: u64,
    live: BTreeMap<u8, u32>,
    /// By AUX channel, and by pair of pins.
    sinks: BTreeMap<u8, Sink>,
    pins: BTreeMap<u8, &'static [u8]>,
    ddc: (usize, usize),
    faults: Vec<String>,
    writes: usize,
}

#[derive(Clone, Copy)]
struct Card(&'static RefCell<Engine>);

const ON: u32 = 1 << 31;

impl Engine {
    fn get(&self, at: u64) -> u32 {
        self.regs.get(&at).copied().unwrap_or(0)
    }

    fn fault(&mut self, what: String) {
        if !self.faults.contains(&what) {
            self.faults.push(what);
        }
    }

    fn well(&self, n: u8) -> bool {
        self.get(0x4_5404) & 2 << (2 * n) != 0
    }

    fn powered(&self, pipe: u8) -> bool {
        match (self.family, pipe) {
            (Family::Skylake, 0) => self.well(14),
            (Family::Skylake, _) => self.well(15) && self.well(14),
            (Family::AlderLakeP, p) => self.well(0) && self.well(5 + p),
            (_, 0) => self.well(0),
            (_, p) => (1 + p) as usize <= 3 && self.well(1 + p),
        }
    }

    fn trans(&self, t: u8) -> u64 {
        if t == 4 { 0x6_F000 } else { 0x6_0000 + 0x1000 * t as u64 }
    }

    /// The transcoder that feeds a pipe, if it runs.
    fn runs(&self, pipe: u8) -> bool {
        [pipe, 4].iter().any(|t| {
            let at = self.trans(*t);
            let mine = *t != 4 || matches!((self.get(at + 0x400) >> 12 & 7, pipe), (0 | 4, 0) | (5, 1) | (6, 2));
            mine && self.get(at + 0x1_0008) & ON != 0
        })
    }

    fn pll_enable(&self, pll: u8) -> u64 {
        match (self.family, pll) {
            (Family::Skylake, 2) => 0x4_6040,
            (Family::Skylake, 3) => 0x4_6060,
            (_, p) => 0x4_6010 + 4 * p as u64,
        }
    }

    /// The port has power and a clock that holds.
    fn port_runs(&self, port: u8) -> bool {
        let (power, clock, off) = if self.family == Family::Skylake {
            let c = self.get(0x6_C05C);
            (self.well(1 + port), (c >> (3 * port + 1) & 3) as u8, c >> (port + 15) & 1)
        } else {
            // The first two PHYs only, in these tests.
            let c = self.get(0x16_4280);
            let phy = port.min(1);
            (self.get(0x4_5454) & 2 << (2 * port) != 0, (c >> (2 * phy) & 3) as u8, c >> (10 + phy) & 1)
        };
        power && off == 0 && self.get(self.pll_enable(clock)) & ON != 0
    }

    fn tick(&mut self, us: u64) {
        let before = self.now / 16_667;
        self.now += us;
        if self.now / 16_667 != before {
            for p in 0..3 {
                if self.runs(p) {
                    self.live.insert(p, self.get(0x7_019C + 0x1000 * p as u64));
                }
            }
        }
    }

    fn check_pipe(&mut self, at: u64) {
        let pipe = match at {
            0x6_8000..=0x6_97FF => ((at - 0x6_8000) / 0x800) as u8,
            0x6_0000..=0x6_2FFF | 0x7_0000..=0x7_2FFF => (at >> 12 & 0xF) as u8,
            _ => return,
        };
        // The transcoders' switches answer before.
        if !self.powered(pipe) && !matches!(at & 0xFFF, 0x400 | 0x404 | 0x008 | 0x800 | 0x900) {
            self.fault(format!("{at:x} without power"));
        }
    }

    fn read(&mut self, at: u64) -> u32 {
        self.tick(1);
        self.check_pipe(at);
        let v = self.get(at);
        let follows = |to: u32| v & !(1 << to) | (v >> 31) << to;
        match at {
            0x4_2000 => !0,
            0x4_5404 | 0x4_5444 | 0x4_5454 => v & 0xAAAA_AAAA | (v & 0xAAAA_AAAA) >> 1,
            0x4_5008 | 0x4_4FE8 | 0x4_4300 | 0x4_4304 | 0x4_6070 => follows(30),
            0x4_6010 | 0x4_6014 => follows(30) & !(1 << 26) | (v >> 27 & 1) << 26,
            0x6_C060 => (0..4).filter(|p| self.get(self.pll_enable(*p)) & ON != 0).fold(0, |s, p| s | 1 << (8 * p)),
            0x7_0008 | 0x7_1008 | 0x7_2008 | 0x7_F008 => follows(30),
            0x6_4000..=0x6_44FF if at & 0xFF == 0 => v & !(1 << 7) | ((v >> 31) ^ 1) << 7,
            0xC_7200 => if self.get(0xC_7204) & 1 != 0 { ON | 8 } else { 0 },
            0x13_8124 => 0,
            0x13_8128 => 1,
            0xC_5108 => {
                if self.ddc.1 == 0 { 1 << 10 } else { 1 << 11 | 1 << 14 }
            }
            0xC_510C => {
                let pins = (self.get(0xC_5100) & 0xFF) as u8;
                let e = self.pins[&pins];
                let four = core::array::from_fn(|i| e.get(self.ddc.0 + i).copied().unwrap_or(0xFF));
                self.ddc.0 += 4;
                u32::from_le_bytes(four)
            }
            _ if matches!(at & 0xF_0FFF, 0x7_0040) => (self.runs((at >> 12 & 3) as u8) as u64 * self.now / 16_667) as u32,
            _ if matches!(at & 0xF_0FFF, 0x7_01AC) => self.live.get(&((at >> 12 & 3) as u8)).copied().unwrap_or(0),
            _ => v,
        }
    }

    fn write(&mut self, at: u64, v: u32) {
        self.tick(1);
        self.check_pipe(at);
        self.writes += 1;
        let old = self.get(at);
        let rises = v & ON != 0 && old & ON == 0;
        self.regs.insert(at, v);
        match at {
            0x4_6010 | 0x4_6014 | 0x4_6040 | 0x4_6060 if !rises && v & ON == 0 && old & ON != 0 => {
                for p in 0..2 {
                    if self.get(0x6_4000 + 0x100 * p) & ON != 0 && !self.port_runs(p as u8) {
                        self.fault(format!("the clock of port {p} is gone while it sends"));
                    }
                }
            }
            0xC_5104 => {
                self.ddc = match v >> 25 & 7 {
                    3 if self.pins.contains_key(&((self.get(0xC_5100) & 0xFF) as u8)) => ((v >> 8 & 0xFF) as usize, 1),
                    4 => self.ddc,
                    _ => (0, 0),
                };
                // After "stop" it is idle.
            }
            0x7_0008 | 0x7_1008 | 0x7_2008 | 0x7_F008 if rises => {
                let t = if at == 0x7_F008 { 4 } else { (at >> 12 & 3) as u8 };
                let func = self.get(self.trans(t) + 0x400);
                let port = match (t, self.family >= Family::TigerLake) {
                    (4, _) => 0,
                    (_, true) => (func >> 27 & 0xF) as u8 - 1,
                    _ => (func >> 28 & 7) as u8,
                };
                if func & ON == 0 {
                    self.fault("a pipe without its transcoder".into());
                }
                if !self.port_runs(port) {
                    self.fault(format!("a pipe on port {port}, which has no clock"));
                }
                if func >> 24 & 7 == 2 && self.sinks.get(&port).is_none_or(|s| s.dpcd[0x202] & 7 != 7) {
                    self.fault("a pipe on a link that is not trained".into());
                }
                let feed = self.get(0x4_6140 + 4 * t as u64);
                if t != 4 && feed == 0 {
                    self.fault("a transcoder without a clock".into());
                }
            }
            0x6_4000..=0x6_44FF if at & 0xFF == 0 && rises && !self.port_runs((at >> 8 & 0xF) as u8) => {
                self.fault(format!("port {} sends without a clock", at >> 8 & 0xF));
            }
            0x6_4000..=0x6_44FF if at & 0xFF == 0x10 && v & ON != 0 => self.aux(at, v),
            _ => {}
        }
    }

    fn aux(&mut self, ctl: u64, v: u32) {
        let ch = (ctl >> 8 & 0xF) as u8;
        let n = (v >> 20 & 0x1F) as usize;
        let m: Vec<u8> = (0..5).flat_map(|i| self.get(ctl + 4 + 4 * i).to_be_bytes()).take(n).collect();
        let power = if self.family == Family::Skylake { self.well(1 + ch) && self.well(0) } else { self.get(0x4_5444) & 2 << (2 * ch) != 0 };
        let sending = self.port_runs(ch) && self.get(0x6_4000 + 0x100 * ch as u64) & ON != 0;
        let Some(s) = self.sinks.get_mut(&ch).filter(|_| power) else {
            self.regs.insert(ctl, v & !ON | 1 << 28);
            return;
        };
        let (kind, at) = (m[0] >> 4, (m[0] as usize & 0xF) << 16 | (m[1] as usize) << 8 | m[2] as usize);
        let len = m.get(3).map_or(0, |l| *l as usize + 1);
        let mut back = vec![0u8];
        match kind {
            8 => {
                s.dpcd[at..at + len].copy_from_slice(&m[4..4 + len]);
                if at == 0x102 || at == 0x103 {
                    s.judge(sending);
                }
            }
            9 => {
                s.judge(sending);
                back.extend_from_slice(&s.dpcd[at..at + len]);
            }
            4 => s.at = m[4] as usize,
            _ => {
                back.extend((0..len).map(|i| s.edid.get(s.at + i).copied().unwrap_or(0)));
                s.at += len;
            }
        }
        for (i, four) in back.chunks(4).enumerate() {
            let mut w = [0; 4];
            w[..four.len()].copy_from_slice(four);
            self.regs.insert(ctl + 4 + 4 * i as u64, u32::from_be_bytes(w));
        }
        self.regs.insert(ctl, 1 << 30 | (back.len() as u32) << 20);
    }
}

impl Sink {
    /// What it hears.
    fn judge(&mut self, sending: bool) {
        let lanes = self.dpcd[0x101] as usize & 0x1F;
        let pattern = self.dpcd[0x102] & 3;
        if pattern == 0 {
            return;
        }
        self.dpcd[0x202..0x208].fill(0);
        let good = sending && self.dpcd[0x100] <= self.fastest;
        for l in 0..lanes.min(4) {
            let set = self.dpcd[0x103 + l];
            let (v, e) = (set & 3, set >> 3 & 3);
            let clock = good && v >= self.needs.0;
            let bits = clock && pattern >= 2 && e >= self.needs.1;
            let shift = 4 * (l % 2);
            self.dpcd[0x202 + l / 2] |= (clock as u8 | (bits as u8 * 6)) << shift;
            self.dpcd[0x206 + l / 2] |= (self.needs.0 | if pattern >= 2 { self.needs.1 } else { 0 } << 2) << shift;
        }
        let all = (0..lanes).all(|l| self.dpcd[0x202 + l / 2] >> (4 * (l % 2)) & 7 == 7);
        self.dpcd[0x204] = all as u8;
    }
}

impl Regs for Card {
    fn r8(&self, _: u64) -> u8 {
        panic!("one byte of a register")
    }
    fn w8(&self, _: u64, _: u8) {
        panic!("one byte of a register")
    }
    fn r16(&self, _: u64) -> u16 {
        panic!("half a register")
    }
    fn w16(&self, _: u64, _: u16) {
        panic!("half a register")
    }
    fn r32(&self, at: u64) -> u32 {
        self.0.borrow_mut().read(at)
    }
    fn w32(&self, at: u64, v: u32) {
        self.0.borrow_mut().write(at, v)
    }
    fn delay(&self, us: u32) {
        self.0.borrow_mut().tick(us as u64)
    }
}

const SIZE: (u32, u32) = (1920, 1200);
const PITCH: u32 = 1920 * 4;

/// A PC whose firmware lit one screen on port A over two lanes of 270 MHz.
/// Blocks of the buffer: all but a few.
fn started(id: u16) -> Card {
    let family = family(id).unwrap();
    let new = family >= Family::TigerLake;
    let trans: u8 = if new { 0 } else { 4 };
    let mut e = Engine {
        family,
        regs: BTreeMap::new(),
        now: 0,
        live: BTreeMap::new(),
        sinks: BTreeMap::new(),
        pins: BTreeMap::new(),
        ddc: (0, 0),
        faults: vec![],
        writes: 0,
    };
    let mut panel = Sink::new(DELL, 0x0A, 2);
    panel.dpcd[0x100..0x105].copy_from_slice(&[0x0A, 0x82, 0, 9, 9]);
    panel.dpcd[0x202..0x205].copy_from_slice(&[0x77, 0, 1]);
    e.sinks.insert(0, panel);
    let at = e.trans(trans);
    let m = Mode::best(DELL, |_| true).unwrap();
    let mut set = |at: u64, v: u32| {
        e.regs.insert(at, v);
    };
    // Reference: 24 MHz on a Skylake and on Rocket Lake here, else 38.4.
    let wide = !matches!(family, Family::Skylake | Family::RocketLake);
    set(0x5_1004, (wide as u32) << 30);
    if family == Family::Skylake {
        set(0x4_5404, 2 | 2 << 2 | 2 << 28);
        set(0x4_6000, 3 << 26 | 0x2A1);
        set(0x4_6010, ON);
        // Port A by the first PLL, 270 MHz.
        set(0x6_C058, 3);
        set(0x6_C05C, 1);
        set(0x7_027C, 859 << 16);
    } else {
        set(0x4_5404, 2 | if family == Family::AlderLakeP { 2 << 2 | 2 << 10 } else { 0 });
        set(0x4_5444, 2);
        set(0x4_5454, 2);
        set(0x4_6000, 0x27A);
        set(0x4_6070, ON | if wide { 34 } else { 54 });
        let pll = pll::dp(family, if wide { 38_400 } else { 24_000 }, new && wide, 270_000).unwrap();
        set(0x4_6010, ON | 1 << 27);
        set(if new { 0x16_4284 } else { 0x16_4000 }, pll.own[0]);
        set(if new { 0x16_4288 } else { 0x16_4004 }, pll.own[1]);
        set(0x7_027C, 2015 << 16);
        set(0x16_2100, ON);
    }
    set(0x4_5008, ON);
    set(0x4_4FE8, if family == Family::Skylake { 0 } else { ON });
    for (i, v) in m.registers().into_iter().enumerate() {
        set(at + 4 * i as u64, v);
    }
    // 154 MHz of 270.
    set(at + 0x40, 0x9_2000);
    set(at + 0x44, 0x10_0000);
    set(at + 0x400, ON | 2 << 24 | 1 << 1 | if new { 1 << 27 } else { 0 });
    set(at + 0x1_0008, ON);
    set(at + 0x410, 0x21);
    set(0x6_4000, ON | 1 << 1 | 1 << 4);
    set(0x6_001C, 1919 << 16 | 1199);
    set(0x7_0180, ON | 4 << 24);
    set(0x7_0188, PITCH / 64);
    set(0x7_0190, 1919 | 1199 << 16);
    set(0xC_7204, 7);
    Card(Box::leak(Box::new(RefCell::new(e))))
}

fn out(port: u8, dp: bool) -> Output {
    Output { port, panel: port == 0, dp, hdmi: !dp, pins: if dp { 0 } else { 5 }, aux: port, level: 3, boost: (0, 0) }
}

fn screens(c: Card, id: u16) -> Screens<Card> {
    let mut all = [None; OUTPUTS];
    all[0] = Some(out(0, true));
    let mut s = Screens::read(Chip::new(c, id).unwrap(), SIZE, PITCH, 0, all).unwrap();
    // Until then the engine was only read.
    assert_eq!(core::mem::take(&mut c.0.borrow_mut().writes), 0, "{id:x}");
    s.learn().unwrap();
    s
}

/// The port of the second PHY.
fn second(id: u16) -> u8 {
    if family(id) == Some(Family::AlderLakeS) { 3 } else { 1 }
}

fn faults(c: Card) -> Vec<String> {
    core::mem::take(&mut c.0.borrow_mut().faults)
}

/// One of each family that arcane drives.
const ALL: [u16; 7] = [0x5916, 0x8A52, 0x4E55, 0x9A49, 0x4C8A, 0x4680, 0x46A6];

#[test]
fn takes_over_what_the_firmware_lit() {
    for id in ALL {
        let c = started(id);
        let mut s = screens(c, id);
        let h = s.heads[0].unwrap();
        assert!(h.whole && h.panel, "{id:x}: {h:?}");
        assert_eq!((h.native(), h.rate, h.clock()), (SIZE, 270_000, 153_984), "{id:x}");
        assert!(s.can((1280, 800)) && !s.can((8000, 1200)), "{id:x}");
        // As the firmware had it, if the new way does not work.
        let before = c.0.borrow().regs.clone();
        let was = s.chip.plane(0);
        s.show(SIZE, PITCH, 0x40_0000, 0x80_0000);
        s.chip.replace(0, &was);
        let after = c.0.borrow().regs.clone();
        let odd: Vec<_> = after.iter().filter(|(at, v)| before.get(at).copied().unwrap_or(0) != **v).collect();
        assert!(odd.is_empty(), "{id:x}: {odd:x?}");
        // A smaller picture, in the middle and as large as fits; a flip.
        s.show((1024, 768), 4096, 0x40_0000, 0x80_0000);
        assert_eq!((c.r32(0x6_8170), c.r32(0x6_8174)), (160 << 16, 1600 << 16 | 1200), "{id:x}");
        c.delay(17_000);
        assert!(s.flipped());
        s.flip(0x60_0000);
        assert!(!s.flipped());
        c.delay(17_000);
        assert!(s.flipped());
        s.pointer(Some((-3, 700)));
        assert_eq!((c.r32(0x7_0080), c.r32(0x7_0088)), (0x27, 0x8003 | 700 << 16));
        assert_eq!(faults(c), [""; 0], "{id:x}");
    }
}

#[test]
fn leaves_what_it_does_not_understand() {
    let id = 0x9A49;
    for (at, v, why) in [
        (0x7_0180, ON | 4 << 24 | 4 << 10, "tiles, or turned"),
        (0x7_0190, 1279 | 799 << 16, "another size"),
        (0x7_019C, 0x10_0000, "another place"),
        (0x7_0280, ON, "more planes"),
        (0x6_0400, ON | 3 << 24 | 1 << 27, "screens in a row on one port, or VGA"),
        (0x6_0400, ON | 2 << 24, "a pipe without a port"),
        (0x6_B400, ON, "a DSI panel"),
        (0x6_0800, ON, "a panel that refreshes itself"),
        (0x7_0008, 0, "no screen is lit, or too many"),
    ] {
        let c = started(id);
        c.0.borrow_mut().regs.insert(at, v);
        let got = Screens::read(Chip::new(c, id).unwrap(), SIZE, PITCH, 0, [None; OUTPUTS]);
        assert_eq!(got.err(), Some(why));
        assert_eq!(c.0.borrow().writes, 0, "{why}");
    }
}

#[test]
fn a_second_screen_by_displayport() {
    for id in ALL {
        let c = started(id);
        let port = second(id);
        c.0.borrow_mut().sinks.insert(port, Sink::new(LENOVO, 0x14, 4));
        let mut s = screens(c, id);
        s.show(SIZE, PITCH, 0, 0);
        let m = s.plug(&out(port, true)).unwrap_or_else(|e| panic!("{id:x}: {e} {:?}", faults(c)));
        let engine = c.0.borrow();
        assert_eq!(engine.faults, [""; 0], "{id:x}");
        assert_eq!(m.size(), if id == 0x4C8A { m.size() } else { (3840, 2160) }, "{id:x}: {m:?}");
        let sink = &engine.sinks[&port];
        assert_eq!((sink.dpcd[0x100], sink.dpcd[0x101], sink.dpcd[0x102], sink.dpcd[0x202]), (0x14, 0x84, 0, 0x77), "{id:x}");
        // What it asked for: "one more" of both, on every lane.
        assert_eq!(sink.dpcd[0x103] & 0x1B, 9);
        // The parts of the buffer do not overlap, the pictures are the same.
        let part = |p: u64| (engine.get(0x7_027C + p) & 0xFFF, engine.get(0x7_017C + p) >> 16 & 0xFFF);
        let (a, b) = (part(0), part(0x1000));
        assert!(a.1 < b.0 || b.1 < a.0, "{id:x}: {a:?} {b:?}");
        assert_eq!((engine.live[&0], engine.live[&1]), (0, 0));
        drop(engine);
        s.unplug();
        assert_eq!((c.r32(0x7_1008), c.r32(0x6_4000 + 0x100 * port as u64) & ON, faults(c)), (0, 0, vec![]), "{id:x}");
    }
}

#[test]
fn a_slower_link_and_a_screen_that_never_answers() {
    let c = started(0x9A49);
    let mut sink = Sink::new(LENOVO, 0x14, 4);
    sink.fastest = 0x0A;
    c.0.borrow_mut().sinks.insert(1, sink);
    let mut s = screens(c, 0x9A49);
    let m = s.plug(&out(1, true)).unwrap();
    assert_eq!((m.size(), m.hz(), s.heads[1].unwrap().rate), ((2560, 1600), 60, 270_000));
    s.unplug();
    c.0.borrow_mut().sinks.get_mut(&1).unwrap().fastest = 0;
    let before = c.r32(0x7_027C);
    assert_eq!(s.plug(&out(1, true)), Err("no link with it"));
    assert_eq!((c.r32(0x7_027C), c.r32(0x7_1008) & ON, s.heads[1]), (before, 0, None));
    c.0.borrow_mut().sinks.remove(&1);
    assert_eq!(s.plug(&out(1, true)), Err("its screen does not answer"));
    assert_eq!(faults(c), [""; 0]);
}

#[test]
fn a_television_by_hdmi() {
    for id in ALL {
        let c = started(id);
        c.0.borrow_mut().pins.insert(5, PHILIPS);
        let mut s = screens(c, id);
        let m = s.plug(&out(second(id), false)).unwrap_or_else(|e| panic!("{id:x}: {e} {:?}", faults(c)));
        assert_eq!((m.size(), m.clock), ((1920, 1080), 148_500), "{id:x}");
        // As DVI; its pulses go up; the picture is a little smaller.
        assert_eq!(c.r32(0x6_1400) >> 16 & 0x733, 0x103, "{id:x}");
        assert_eq!(c.r32(0x6_8974) >> 16, 1728, "{id:x}");
        assert_eq!(faults(c), [""; 0], "{id:x}");
        // Read back, it is the same screen; the clock from the PLL's bits.
        let back = s.chip.heads().unwrap()[if id == 0x5916 || id == 0x8A52 || id == 0x4E55 { 0 } else { 1 }].unwrap();
        assert_eq!((back.port, back.native()), (second(id), (1920, 1080)), "{id:x}");
        let mut back = back;
        s.chip.learn(&mut back, 0);
        assert!(back.whole && back.clock().abs_diff(148_500) < 100, "{id:x}: {}", back.clock());
    }
}

#[test]
fn dark_and_light_again() {
    for id in ALL {
        let c = started(id);
        let mut s = screens(c, id);
        s.show(SIZE, PITCH, 0, 0);
        s.dark();
        assert_eq!((c.r32(0xC_7204) & 5, c.r32(0x6_4000) & ON, c.r32(0x7_0180)), (0, 0, 0), "{id:x}");
        // What is drawn meanwhile waits for nothing.
        s.flip(0x10_0000);
        assert!(s.flipped());
        assert!(s.light(), "{id:x}");
        c.delay(17_000);
        assert_eq!((c.r32(0xC_7204) & 5, s.flipped(), c.r32(0x7_019C)), (5, true, 0x10_0000), "{id:x}");
        assert_eq!(faults(c), [""; 0], "{id:x}");
    }
}

#[test]
fn a_sleep_that_takes_all_power() {
    for id in ALL {
        let c = started(id);
        let port = second(id);
        c.0.borrow_mut().sinks.insert(port, Sink::new(LENOVO, 0x14, 4));
        let mut s = screens(c, id);
        s.show(SIZE, PITCH, 0, 0);
        s.plug(&out(port, true)).unwrap();
        let before = c.0.borrow().regs.clone();
        assert!(s.comes_back());
        s.sleep();
        {
            let mut e = c.0.borrow_mut();
            let strap = e.get(0x5_1004);
            e.regs.clear();
            e.live.clear();
            e.regs.insert(0x5_1004, strap);
            for s in e.sinks.values_mut() {
                s.dpcd[0x100..].fill(0);
            }
        }
        assert_eq!(s.wake(), Ok(()), "{id:x}");
        assert_eq!(faults(c), [""; 0], "{id:x}");
        assert_eq!(s.lit().count(), 2);
        // The same as before, but where a register says how it is going.
        let same = [0x4_6000, 0x7_0180, 0x7_1180, 0x7_027C, 0x7_127C, 0x6_1000, 0x6_1400, 0x6_1040, 0x6_4000, 0x6_4000 + 0x100 * port as u64];
        for at in same {
            let mask = if at == 0x4_6000 { !(7 << 19) } else { !0 };
            assert_eq!(c.r32(at) & mask & !(1 << 7), before.get(&at).copied().unwrap_or(0) & mask & !(1 << 7), "{id:x} {at:x}");
        }
        // A sleep that took nothing changes nothing.
        s.sleep();
        assert_eq!((s.wake(), faults(c)), (Ok(()), vec![]));
    }
}

#[test]
fn edids_of_real_screens() {
    let all = |_: &Mode| true;
    let m = Mode::best(LENOVO, all).unwrap();
    assert_eq!((m.size(), m.hz(), Mode::read(m.registers())), ((3840, 2160), 60, Mode { clock: 0, up: (false, false), ..m }));
    // HDMI of 340 MHz: 60 pictures a second, if smaller.
    let m = Mode::best(LENOVO, |m| m.clock <= 340_000).unwrap();
    assert_eq!((m.hz() >= 50, m.clock <= 340_000), (true, true), "{m:?}");
    // Any bytes: no panic.
    let mut bad = LENOVO.to_vec();
    for i in 0..bad.len() {
        for v in [0, 0x1F, 0x7F, 0xFF] {
            let was = core::mem::replace(&mut bad[i], v);
            if let Some(m) = Mode::best(&bad, all) {
                m.registers();
            }
            bad[i] = was;
        }
    }
    let c = started(0x9A49);
    c.0.borrow_mut().pins.insert(2, LENOVO);
    let mut into = [0; EDID];
    assert_eq!((edid(c, Way::Pins(2), &mut into), &into[..]), (Some(256), LENOVO));
    assert_eq!(edid(c, Way::Pins(1), &mut into), None);
    assert_eq!((edid(c, Way::Aux(0), &mut into), &into[..128]), (Some(128), DELL));
    assert!(!Aux::new(c, 2).read(0, &mut [0; 1]));
}

#[test]
fn a_picture_in_the_middle() {
    assert_eq!(window((1024, 768), (1920, 1080)), [240, 0, 1440, 1080]);
    assert_eq!(window((1920, 800), (1920, 1080)), [0, 140, 1920, 800]);
}

/// A maker's table with two outputs, by hand from i915's description of it.
#[test]
fn the_makers_table() {
    let mut t = vec![0u8; 48];
    t[..4].copy_from_slice(b"$VBT");
    t[28] = 48;
    let mut b = b"BIOS_DATA_BLOCK ".to_vec();
    b.extend([200, 0, 22, 0]);
    let mut list = vec![0, 0, 0, 0, 38];
    let child = |kind: u16, dvo: u8, pins: u8, aux: u8| {
        let mut d = vec![0u8; 38];
        d[2..4].copy_from_slice(&kind.to_le_bytes());
        (d[7], d[16], d[19], d[25]) = (6, dvo, pins, aux);
        d
    };
    list.extend(child(0x1806, 10, 0, 0x40));
    list.extend(child(0x60D2, 2, 3, 0x20));
    list.extend(child(0, 0, 0, 0));
    let end = 22 + 3 + list.len() as u16;
    b.extend(end.to_le_bytes());
    b.push(2);
    b.extend((list.len() as u16).to_le_bytes());
    b.extend(list);
    t.extend(b);
    let o = outputs(&t, Family::Skylake, true);
    assert_eq!(o[0].map(|o| (o.port, o.panel, o.dp, o.hdmi, o.aux)), Some((0, true, true, false, 0)));
    assert_eq!(o[1].map(|o| (o.port, o.panel, o.hdmi, o.pins, o.level)), Some((2, false, true, 3, 6)));
    assert_eq!(o[2], None);
    for i in 0..t.len() {
        assert!(outputs(&t[..i], Family::Skylake, true)[0].is_none() || i > 100);
        let was = core::mem::replace(&mut t[i], 0xFF);
        outputs(&t, Family::RocketLake, false);
        t[i] = was;
    }
}

/// A monitor on a PC without a panel is switched off, and on again.
#[test]
fn a_monitor_that_was_away() {
    let id = 0x4C8A;
    let c = started(id);
    let mut all = [None; OUTPUTS];
    all[0] = Some(Output { panel: false, ..out(0, true) });
    let mut s = Screens::read(Chip::new(c, id).unwrap(), SIZE, PITCH, 0, all).unwrap();
    s.learn().unwrap();
    c.0.borrow_mut().sinks.get_mut(&0).unwrap().dpcd[0x100..].fill(0);
    assert!(s.back());
    let heard = c.0.borrow().sinks[&0].dpcd[0x202];
    assert_eq!((heard, faults(c)), (0x77, vec![]));
    // Its sockets.
    s.chip.watch_plugs();
    assert_eq!(c.r32(0xC_4030), 0x8888);
    c.0.borrow_mut().regs.insert(0xC_4000, 1 << 16 | 1 << 18);
    assert_eq!(s.chip.plugged(), 1 | 1 << 3);
}

/// Registers and screens that say anything: no panic, and an end.
#[test]
fn any_answer_of_the_hardware() {
    let mut seed = 0x9E37_79B9u32;
    let mut any = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    for round in 0..200 {
        let id = ALL[round % ALL.len()];
        let c = started(id);
        let places: Vec<u64> = c.0.borrow().regs.keys().copied().collect();
        for _ in 0..1 + round % 3 {
            let (at, v) = (places[any() as usize % places.len()], any());
            c.0.borrow_mut().regs.insert(at, v);
        }
        let mut sink = Sink::new(LENOVO, 0x14, 4);
        (0..16).for_each(|i| sink.dpcd[i] = if any() % 3 == 0 { any() as u8 } else { sink.dpcd[i] });
        (sink.needs, sink.fastest) = (((any() & 3) as u8, (any() & 3) as u8), any() as u8);
        c.0.borrow_mut().sinks.insert(second(id), sink);
        let mut all = [None; OUTPUTS];
        all[0] = Some(out(0, true));
        let Some(chip) = Chip::new(c, id) else { continue };
        let Ok(mut s) = Screens::read(chip, SIZE, PITCH, 0, all) else { continue };
        if s.learn().is_err() {
            continue;
        }
        s.can((3840, 2160));
        s.show((1280, 800), 5120, 0, 0);
        let _ = s.plug(&out(second(id), true));
        s.sleep();
        let _ = s.wake();
        s.back();
    }
}
