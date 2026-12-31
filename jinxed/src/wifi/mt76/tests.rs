//! `run` against models of both sticks: registers that keep what is written,
//! the few that answer something else, a processor that has to get its
//! program first, and the air behind it.

use super::super::frame::tests::{RSN_WPA2, RSN_WPA3};
use super::super::frame::{self, Head, Rates};
use super::super::station::tests::{Via, World, AP, OWN, TEXT};
use super::super::station::Radio;
use super::*;
use core::pin::Pin;
use core::task::{Context, Waker};
use std::boxed::Box;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::vec;
use std::vec::Vec;

type Shared = &'static RefCell<Stick>;
const MAC: Mac = [0, 0x0C, 0x43, 1, 2, 3];
const BOTH: [Model; 2] = [Model::Mt7601, Model::Mt7612];

struct Stick {
    model: Model,
    /// Registers, and with `CFG` those of the adapter.
    regs: HashMap<u32, u32>,
    rom: [u8; 512],
    rf: HashMap<(u8, u8), u8>,
    bbp: HashMap<u8, u8>,
    files: BTreeMap<&'static str, Vec<u8>>,
    /// What its processor's memory holds, and whether it runs.
    ram: HashMap<u32, u8>,
    first: Vec<u8>,
    patched: usize,
    runs: bool,
    starts: usize,
    commands: Vec<(u8, Vec<u8>)>,
    answers: VecDeque<Vec<u8>>,
    channel: u8,
    seen: HashSet<u8>,
    /// Frames for the driver, and those that went out, with their speed.
    came: Vec<(Vec<u8>, u8)>,
    air: Vec<Vec<u8>>,
    rates: Vec<u16>,
    /// It answers no more after so many requests.
    left: usize,
    asked: usize,
    /// All it says is this.
    stuck: Option<u8>,
}

fn stick(model: Model) -> Shared {
    let mut rom = [0xFF; 512];
    rom[4..10].copy_from_slice(&MAC);
    let mut files = BTreeMap::new();
    let bytes = |n: usize| (0..n).map(|i| (i * 7 + i / 256) as u8).collect::<Vec<u8>>();
    match model {
        Model::Mt7601 => {
            rom[0x1B * 2] = 0;
            rom[0x1D * 2] = 0x20;
            rom[0x22 * 2] = 0x0A;
            rom[0x23 * 2] = 2;
            rom[0x29 * 2..0x29 * 2 + 14].copy_from_slice(&[0x14; 14]);
            rom[0x6F * 2..0x6F * 2 + 20].copy_from_slice(&[0x0A; 20]);
            let len = 5000u32;
            files.insert("/arcane/system/firmware/mt7601u.bin.z", [&len.to_le_bytes()[..], &[0; 28], &bytes(5000)].concat());
        }
        Model::Mt7612 => {
            rom[..2].copy_from_slice(&[0x12, 0x76]);
            // Amplifiers inside, both bands; it compares its power.
            rom[0x34..0x38].copy_from_slice(&[0x22, 0x03, 0, 0x20]);
            for at in (0x56..0x62).step_by(6) {
                rom[at..at + 6].copy_from_slice(&[0x70, 0x20, 0x26, 0xC1, 0x82, 0]);
            }
            for at in (0x62..0x80).step_by(5).chain((0x80..0x9E).step_by(5)) {
                rom[at..at + 5].copy_from_slice(&[0x71, 0x21, 0x24, 0xC2, 0x81]);
            }
            rom[0xA0..0xC0].copy_from_slice(&[0xC4; 32]);
            rom[0xF6..0x100].fill(0);
            rom[0x44..0x4E].copy_from_slice(&[0x8A, 0x8C, 0xC2, 0x83, 0, 0, 0xC1, 0x81, 0, 0]);
            files.insert("/arcane/system/firmware/mt7662_rom_patch.bin.z", bytes(30 + 5002));
            files.insert("/arcane/system/firmware/mt7662.bin.z", [&6000u32.to_le_bytes()[..], &2100u32.to_le_bytes(), &[0; 24], &bytes(8100)].concat());
        }
    }
    Box::leak(Box::new(RefCell::new(Stick {
        model,
        regs: HashMap::new(),
        rom,
        rf: HashMap::new(),
        bbp: HashMap::new(),
        files,
        ram: HashMap::new(),
        first: vec![],
        patched: 0,
        runs: false,
        starts: 0,
        commands: vec![],
        answers: VecDeque::new(),
        channel: 0,
        seen: HashSet::new(),
        came: vec![],
        air: vec![],
        rates: vec![],
        left: usize::MAX,
        asked: 0,
        stuck: None,
    })))
}

impl Stick {
    fn reg(&self, r: u32) -> u32 {
        self.regs.get(&r).copied().unwrap_or(0)
    }

    /// Whether the pipes are on, in the place where the chip has that.
    fn pipes(&self) -> bool {
        self.reg(if self.model == Model::Mt7601 { 0x238 } else { CFG | 0x9018 }) >> 22 & 3 == 3
    }

    /// Only the registers that a chip has among the adapter's are asked for
    /// there, and among its own only two of the same numbers.
    fn known(&self, r: u32) {
        let its: &[u32] = match self.model {
            Model::Mt7601 => &[0x230, 0x234],
            Model::Mt7612 => &[0x14, 0x1C, 0x64, 0x80, 0x114, 0x118, 0x130, 0x148, 0x14C, 0x230, 0x234, 0x1204, 0x9018],
        };
        let known = match r & (CFG | ROM) {
            0 => r & 3 == 0 && r < 0x1_0000 && (!its.contains(&r) || matches!(r, 0x80 | 0x1204)) && !(self.model == Model::Mt7612 && r == 0x238),
            CFG => its.contains(&(r & !CFG)),
            _ => self.model == Model::Mt7612,
        };
        assert!(known, "{:?} {r:x}", self.model);
    }

    fn holds(&self, at: u32, b: &[u8]) -> bool {
        b.iter().enumerate().all(|(i, b)| self.ram.get(&(at + i as u32)) == Some(b))
    }

    /// Whether the program is all there, where it has to be.
    fn complete(&self) -> bool {
        match self.model {
            Model::Mt7601 => {
                let f = &self.files["/arcane/system/firmware/mt7601u.bin.z"];
                self.first == f[32..96] && self.holds(64, &f[96..])
            }
            Model::Mt7612 => {
                let f = &self.files["/arcane/system/firmware/mt7662.bin.z"];
                self.holds(0x8_0000, &f[32..6032]) && self.holds(0x11_0800, &f[6032..]) && self.patched >= 2
            }
        }
    }

    fn read(&mut self, r: u32) -> u32 {
        self.known(r);
        if r & ROM != 0 {
            return le32(&self.rom[(r & 0x1FF) as usize..], 0);
        }
        match (self.model, r) {
            (Model::Mt7601, 0) => 0x7601_0001,
            (Model::Mt7612, 0) => 0x7612_0044,
            (Model::Mt7601, 0x1000) if self.runs => 0x7601_0500,
            (Model::Mt7612, 0x1000) => 0x7662_0044,
            (Model::Mt7601, r) if r == CFG | WINDOW => if self.runs { 1 } else { self.reg(r) },
            (Model::Mt7612, r) if r == CFG | 0x148 && self.reg(r) & 1 != 0 => self.reg(r) | 0x1000_3000,
            (Model::Mt7612, 0x708) => (self.patched >= 2) as u32,
            (Model::Mt7612, 0x730) => self.reg(r) | self.runs as u32,
            // They forget as they are read.
            (_, 0x170C..=0x1717) => self.regs.remove(&r).unwrap_or(0),
            _ => self.reg(r),
        }
    }

    fn write(&mut self, r: u32, mut v: u32) {
        self.known(r);
        if self.model == Model::Mt7601 {
            match r {
                0x24 if v & 1 << 30 != 0 => {
                    let at = (v >> 16 & 0x3FF) as usize;
                    assert_eq!(at % 16, 0);
                    let b: Vec<u8> = (0..16).map(|i| self.rom.get(at + i).copied().unwrap_or(0xFF)).collect();
                    (0..4).for_each(|i| {
                        self.regs.insert(0x28 + 4 * i, le32(&b, i as usize));
                    });
                    v = v & !(1 << 30) | if b.iter().all(|b| *b == 0xFF) { 0x3F } else { 0 };
                }
                RADIO if v >> 31 != 0 => {
                    let at = ((v >> 14 & 15) as u8, (v >> 8 & 0x3F) as u8);
                    if v & 1 << 30 != 0 {
                        self.rf.insert(at, v as u8);
                        if at == (0, 20) {
                            let now = [17, 18, 19, 20].map(|r| self.rf.get(&(0, r)).copied().unwrap_or(0));
                            self.channel = tables::CHAN01.iter().position(|c| *c == now).map_or(0, |i| i as u8 + 1);
                            self.seen.insert(self.channel);
                        }
                    } else {
                        v = v & !0xFF | self.rf.get(&at).copied().unwrap_or(0) as u32;
                    }
                    v &= !(1 << 31);
                }
                0x101C if v & 1 << 17 != 0 => {
                    let at = (v >> 8) as u8;
                    if v & 1 << 16 == 0 {
                        self.bbp.insert(at, if at == 47 { v as u8 & !0x10 } else { v as u8 });
                    } else {
                        let b = match at {
                            0 => 0x55,
                            159 if self.bbp.get(&158) == Some(&0x8C) => 0x0C,
                            _ => self.bbp.get(&at).copied().unwrap_or(0),
                        };
                        v = v & !0xFF | b as u32;
                    }
                    v &= !(1 << 17);
                }
                _ => {}
            }
        } else if r == 0x7BC {
            v = 1;
        }
        self.regs.insert(r, v);
    }

    /// A request on endpoint 0.
    fn ask(&mut self, (way, request, value, index): (u8, u8, u16, u16), b: &[u8], n: usize) -> Option<Vec<u8>> {
        self.asked += 1;
        if self.asked > self.left {
            return None;
        }
        if let (Some(v), 0x80..) = (self.stuck, way) {
            return Some(vec![v; n]);
        }
        let old = self.model == Model::Mt7601;
        let long = (value as u32) << 16 | index as u32;
        let half = |s: &mut Stick, r: u32| {
            assert_eq!(n, 0);
            let (at, up) = (r & !2, r & 2 != 0);
            let v = s.reg(at);
            // The first half is kept, the second writes both.
            if up { s.write(at, v & 0xFFFF | (value as u32) << 16) } else { s.regs.insert(at, value as u32).map_or((), drop) }
        };
        match (way, request) {
            (0xC0, 7) => return Some(self.read(long).to_le_bytes().to_vec()),
            (0xC0, 0x47) => return Some(self.read(CFG | long).to_le_bytes().to_vec()),
            (0xC0, 9) if !old => return Some(self.read(ROM | long).to_le_bytes().to_vec()),
            (0x40, 2) if old => half(self, index as u32),
            (0x40, 0x42) if !old => half(self, CFG | index as u32),
            (0x40, 6) if !old => b.chunks(4).enumerate().for_each(|(i, b)| self.write(long + 4 * i as u32, le32(b, 0))),
            (0x40, 0x46) => self.write(CFG | long, le32(b, 0)),
            (0x40, 1) => match (value, n) {
                (0x12, 64) if old => {
                    self.first = b.to_vec();
                    self.run();
                }
                (0x12, 0) if !old => self.run(),
                (1, 0) if !old => (self.runs, self.answers) = (false, VecDeque::new()),
                _ => panic!("{value} {n}"),
            },
            (0x20, 1) if !old => {
                assert_eq!((value, b[0]), (0x12, 0x6F));
                let f = &self.files["/arcane/system/firmware/mt7662_rom_patch.bin.z"];
                assert!(self.holds(0x9_0000, &f[30..]));
                self.patched += 1;
            }
            _ => panic!("{way:x} {request} {value:x} {index:x}"),
        }
        Some(vec![])
    }

    fn run(&mut self) {
        self.runs = self.complete();
        self.starts += 1;
    }

    /// The pipe of the commands.
    fn bulk(&mut self, b: &[u8]) -> bool {
        self.asked += 1;
        if self.asked > self.left {
            return false;
        }
        if !self.pipes() {
            return false;
        }
        let v = le32(b, 0);
        let (len, port) = ((v & 0xFFFF) as usize, v >> 27 & 7);
        assert_eq!((port, b[b.len() - 4..].iter().any(|b| *b != 0)), (2, false));
        assert_eq!(4 + len.next_multiple_of(4) + 4, b.len());
        if !self.runs {
            let (at, size) = (self.reg(CFG | WINDOW), self.reg(CFG | LENGTH) >> 16);
            assert_eq!(size as usize, len.next_multiple_of(4));
            for (i, v) in b[4..4 + len].iter().enumerate() {
                self.ram.insert(at + i as u32, *v);
            }
            return true;
        }
        let (which, seq) = ((v >> 20) as u8 & 0x7F, v >> 16 & 15);
        let body = b[4..4 + len].to_vec();
        if (self.model, which) == (Model::Mt7612, 30) {
            assert_eq!(body[4..6], [2, 2]);
            self.channel = body[0];
            self.seen.insert(body[0]);
        }
        self.commands.push((which, body));
        if seq != 0 {
            // One of another kind comes between.
            self.answers.push_back(vec![0, 0, 0x30, 0, 0, 0, 0, 0]);
            self.answers.push_back(((seq) << 16).to_le_bytes().to_vec());
        }
        true
    }

    /// The pipe of the frames.
    fn frame(&mut self, b: &[u8]) {
        let v = le32(b, 0);
        let n = (v & 0xFFFF) as usize;
        assert_eq!(v >> 16, 1 << 3 | 1 << 8 | 2 << 9);
        assert_eq!((b.len(), n % 4), (4 + n + 4, 0));
        assert!(self.pipes() && self.reg(MAC_CONTROL) & SENDS != 0);
        let w = &b[4..HEAD];
        let len = u16::from_le_bytes([w[6], w[7]]) as usize;
        let f = &b[HEAD..4 + n];
        let head = head_len(f).unwrap();
        let mut f = [&f[..head], &f[head + head % 4..]].concat();
        assert!(f.len() >= len && f.len() < len + 4);
        f.truncate(len);
        // To the access point as a station, else as nobody's.
        assert_eq!(w[4], (f[4] & 1 == 0) as u8);
        self.rates.push(u16::from_le_bytes([w[2], w[3]]));
        let sent = self.reg(SENT + 4);
        self.regs.insert(SENT + 4, sent + 1);
        self.air.push(f);
    }

    /// What the chip puts around a frame.
    fn pack(&self, f: &[u8]) -> Vec<u8> {
        let head = head_len(f).unwrap_or(f.len()).min(f.len());
        let pad = head % 4;
        let what = if pad != 0 { 1u32 << 14 } else { 0 };
        let mut w = vec![0; if self.model == Model::Mt7601 { 28 } else { 32 }];
        w[..4].copy_from_slice(&what.to_le_bytes());
        w[6..8].copy_from_slice(&(f.len() as u16).to_le_bytes());
        w[12] = if self.model == Model::Mt7601 { 40 } else { -60i8 as u8 };
        w[13] = -70i8 as u8;
        w.extend(&f[..head]);
        w.extend(vec![0; pad]);
        w.extend(&f[head..]);
        w.resize(w.len().next_multiple_of(4), 0);
        [&(w.len() as u32).to_le_bytes()[..], &w, &[0; 4]].concat()
    }

    fn hear(&mut self, f: &[u8], channel: u8) {
        if channel == self.channel && self.reg(MAC_CONTROL) & HEARS != 0 && self.pipes() {
            let b = self.pack(f);
            self.came.push((b, channel));
        }
    }

    /// The loudest it may send, in half dBm: what it is set to and by how much
    /// the loudest speed is above.
    fn loudest(&self) -> i32 {
        let signed = |v: u8| ((v << 2) as i8 >> 2) as i32;
        // Without the places of speeds that there are not, which hold 0.
        let none = |r: u32, i: usize| r == 0x1324 && i > 1 || matches!(r, 0x13D8 | 0x13DC) && i == 1;
        let most = |regs: &[u32]| regs.iter().flat_map(|r| self.reg(*r).to_le_bytes().into_iter().enumerate().filter(|b| self.model == Model::Mt7601 || !none(*r, b.0))).map(|b| signed(b.1)).max().unwrap();
        let set = self.reg(0x13B0);
        if self.model == Model::Mt7601 {
            return (set & 0x3F) as i32 + most(&[0x1314, 0x1318, 0x131C, 0x1320, 0x1324]);
        }
        let high = self.channel > 14;
        let group = [48, 64, 114, 144, 255].iter().position(|c| self.channel <= *c).unwrap() + 1;
        let most = most(&[0x1314, 0x1318, 0x131C, 0x1320, 0x1324, 0x13D4, 0x13D8, 0x13DC]);
        (0..2)
            .map(|i| {
                let at = if high { [0x62, 0x80][i] + 5 * group } else { [0x56, 0x5C][i] };
                let c = self.channel;
                let more = if high { if matches!(c, 36 | 40 | 52 | 56 | 100 | 104 | 116 | 120 | 124 | 128 | 149 | 153) { 3 } else { 4 } } else { [3, 4, 5][(c > 5) as usize + (c > 10) as usize] };
                let more = self.rom[at + more];
                let more = if more & 0x80 == 0 { 0 } else if more & 0x40 != 0 { (more & 0x3F) as i32 } else { -((more & 0x3F) as i32) };
                // How far it is from where the factory measured its target.
                let compares = self.rom[0x37] & 0x20 != 0 && !(self.rom[0x55] & 0x80 != 0 && self.rom[0x36] & 2 != 0);
                let common = self.rom[if high { 0xF8 } else { 0xF7 }];
                let first = self.rom[if high { 0x62 + 5 * group } else { 0x56 } + 2];
                let target = if compares || common == 0 || common == 0xFF { first } else { common } as i32;
                (set >> (8 * i) & 0x3F) as i32 - self.rom[at + 2] as i32 - more + target + most
            })
            .max()
            .unwrap()
    }
}

const RADIO: u32 = 0x500;

struct Pc {
    m: Shared,
    bus: &'static Bus,
    life: Pin<Box<dyn Future<Output = ()>>>,
    over: bool,
    now: u64,
}

impl Pc {
    fn new(m: Shared) -> Pc {
        let bus: &'static Bus = Box::leak(Box::new(Bus::new(m.borrow().model)));
        Pc { m, bus, life: Box::pin(run(bus)), over: false, now: 0 }
    }

    fn ready(m: Shared) -> Pc {
        let mut pc = Pc::new(m);
        pc.step(3000);
        assert_eq!(pc.bus.mac(), Some(MAC), "{}", pc.report());
        pc
    }

    fn report(&self) -> std::string::String {
        let mut s = std::format!("{:?} {:?}: ", self.bus.model, self.bus.fault());
        self.bus.report(&mut s);
        s
    }

    fn serve(&mut self) {
        let mut b = [0; CHUNK];
        for _ in 0..200 {
            if self.over {
                return;
            }
            self.over = self.life.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_ready();
            let mut m = self.m.borrow_mut();
            if let Some(a) = m.answers.pop_front() {
                self.bus.told(&a);
            }
            let Some(op) = self.bus.take(&mut b) else { continue };
            match op {
                Op::Ask(what, n) => self.bus.done(m.ask(what, &b[..n], n).as_deref()),
                Op::Bulk(n) => self.bus.done(m.bulk(&b[..n]).then_some(&[])),
                Op::Length(name) => {
                    let len = m.files.get(name).map(|f| (f.len() as u32).to_le_bytes());
                    self.bus.done(Some(len.as_ref().map_or(&[], |l| &l[..])));
                }
                Op::File(name, at) => {
                    let f = m.files[name].get(at as usize..).unwrap_or(&[]);
                    self.bus.done(Some(&f[..f.len().min(CHUNK)]));
                }
                Op::Wait(us) => {
                    assert!(us <= 1000);
                    self.bus.done(Some(&[]));
                }
            }
        }
    }

    fn step(&mut self, ms: u64) -> Vec<(Vec<u8>, i8, u8)> {
        let mut out = vec![];
        for _ in 0..ms {
            self.now += 1;
            self.bus.set_now(self.now);
            self.serve();
            let came = core::mem::take(&mut self.m.borrow_mut().came);
            for (mut b, _) in came {
                self.bus.heard(&mut b, |f, dbm, on| out.push((f.to_vec(), dbm, on)));
            }
        }
        out
    }
}

impl Radio for Pc {
    fn tune(&mut self, channel: u8, peer: Option<Peer>) {
        self.bus.tune(channel, peer);
    }
    fn ready(&self) -> bool {
        self.bus.ready()
    }
    fn send(&mut self, f: &[u8], data: bool) -> bool {
        let mut to = [0; OUT_MAX];
        let Some(n) = self.bus.wrap(f, data, &mut to) else { return false };
        self.m.borrow_mut().frame(&to[..n]);
        true
    }
    fn has_room(&self) -> bool {
        self.bus.has_room()
    }
    fn strong(&self) -> bool {
        true
    }
    fn random(&mut self, out: &mut [u8]) {
        out.fill(7);
    }
    fn after(&self, channel: u8) -> Option<u8> {
        self.bus.after(channel)
    }
    fn asks(&self, channel: u8) -> bool {
        self.bus.asks(channel)
    }
    fn leave(&mut self) {
        self.bus.leave();
    }
    fn n(&self, _: u8) -> bool {
        self.bus.n()
    }
    fn streams(&self) -> usize {
        self.bus.streams()
    }
}

impl Via for Pc {
    fn hear(&mut self, f: &[u8], channel: u8) {
        self.m.borrow_mut().hear(f, channel)
    }
    fn tick(&mut self, _: u64) -> Vec<(Vec<u8>, i8, u8)> {
        self.step(10)
    }
    fn sent(&mut self) -> Vec<Vec<u8>> {
        core::mem::take(&mut self.m.borrow_mut().air)
    }
}

fn peer(ht: bool) -> Peer {
    let r = [0x82, 0x84, 0x8B, 0x96, 12, 18, 24, 36, 48, 72, 96, 108];
    Peer { bssid: AP, aid: 1, rates: Rates { len: 12, r }, ht, wide: 20, short_slot: true, short_preamble: true, interval: 100 }
}

#[test]
fn each_starts_and_tunes() {
    for model in BOTH {
        let m = stick(model);
        // Keys and stations of who had it before.
        for r in [0x8000, 0x8020, 0xAC00, 0xB000, 0xA804, 0x1808] {
            m.borrow_mut().regs.insert(r, 0x1234_5678);
        }
        let mut pc = Pc::ready(m);
        assert!(!pc.bus.has_room() && !pc.bus.ready());
        {
            let m = m.borrow();
            assert_eq!([m.reg(0xAC00), m.reg(0xB000), m.reg(0xA804) & !1], [0; 3], "{model:?}");
            assert_eq!(m.reg(0x1808), if model == Model::Mt7601 { !0 } else { 0 });
            assert_eq!((m.reg(0x1008), m.reg(0x100C)), (0x0143_0C00, 0xFF_0302));
        }
        let mut all = vec![];
        while let Some(c) = pc.bus.after(all.last().copied().unwrap_or(0)) {
            all.push(c);
        }
        let high: &[u8] = if model == Model::Mt7612 { &HIGH } else { &[] };
        assert_eq!(all, (1..14).chain(high.iter().copied()).collect::<Vec<_>>());
        assert!(pc.bus.asks(11) && !pc.bus.asks(12) && !pc.bus.asks(36));
        for c in all {
            for who in [None, Some(peer(pc.bus.n()))] {
                pc.bus.tune(c, who);
                pc.step(400);
                assert!(pc.bus.ready(), "{c} {}", pc.report());
                let m = m.borrow();
                assert_eq!((m.channel, m.reg(MAC_CONTROL)), (c, 12));
                let most = match (model, c) {
                    (Model::Mt7601, _) => 40,
                    (_, 149..) => 22,
                    _ => 34,
                };
                // The model's factory asks for more than is allowed.
                let is = m.loudest();
                assert!(is <= most && is >= most - 12, "{model:?} {c}: {is}");
            }
        }
        // For a minute it looks after itself.
        pc.step(60_000);
        assert!(pc.bus.ready() && pc.bus.fault().is_none(), "{}", pc.report());
        if model == Model::Mt7612 {
            let m = m.borrow();
            let which: Vec<u8> = m.commands.iter().filter(|c| c.0 == 31).map(|c| c.1[0]).collect();
            // It compares its power every other second, and measures the
            // amplifier once for the channel it stays on.
            assert!(which.iter().filter(|w| **w == 10).count() > 50);
            assert_eq!(which.iter().rev().take(60).filter(|w| **w == 11).count(), 1);
            let seen: Vec<u8> = which.iter().copied().take(3).collect();
            assert_eq!(seen, [3, 4, 3], "the first channel is only listened to");
        }
        assert_eq!(m.borrow().starts, 1);
        // The driver starts again, the stick goes on: its program is there.
        let mut pc = Pc::ready(m);
        pc.bus.tune(6, Some(peer(false)));
        pc.step(400);
        assert!(pc.bus.ready());
        assert_eq!(m.borrow().starts, if model == Model::Mt7601 { 1 } else { 2 });
    }
}

fn goes_through(mut w: World, m: Shared, n: bool) {
    assert!(w.st.online());
    w.run(500);
    let model = m.borrow().model;
    {
        let m = m.borrow();
        let bssid = if model == Model::Mt7601 { 0x1010 } else { 0x1090 };
        let mac = (0x0000_0002, 0x0100);
        assert_eq!((m.reg(bssid), m.reg(bssid + 4) & 0xFFFF), mac);
        assert_eq!((m.reg(0x1808), m.reg(0x180C)), mac);
        assert_eq!(m.reg(BEACONS) & 0xFFFF, 1600);
    }
    m.borrow_mut().rates.clear();
    for i in 0..400u16 {
        let f = w.sealed(0, 100 + i, 0, 0, &OWN, &[TEXT, &i.to_le_bytes()].concat());
        w.got.clear();
        w.hear(&f);
        assert_eq!(w.got.len(), 1, "frame {i}");
        w.air.sent.clear();
        let out = [&AP[..], &OWN, &[8, 0], b"out", &i.to_le_bytes()].concat();
        assert!(w.st.send(&out, w.now, &mut w.air), "frame {i} out");
        let mut f = w.air.sent.pop().unwrap();
        let h = Head::parse(&f).unwrap();
        assert!(w.keys.open(&mut f, &h).is_some());
        w.run(20);
    }
    // It found out that faster goes well too.
    let last = *m.borrow().rates.last().unwrap();
    let best = if model == Model::Mt7601 { 1 << 14 | 3 } else if n { 2 << 13 | 7 } else { 1 << 13 | 3 };
    assert_eq!(last, best, "{model:?} {last:x}");
    // Looking around meanwhile, and back.
    m.borrow_mut().seen.clear();
    w.st.watch(w.now);
    w.run(20_000);
    let seen = m.borrow().seen.len();
    assert!(w.st.online() && seen >= if model == Model::Mt7601 { 13 } else { 38 }, "{seen}");
    let f = w.sealed(0, 900, 0, 0, &OWN, TEXT);
    w.got.clear();
    w.hear(&f);
    assert_eq!(w.got.len(), 1);
    // The user leaves: the goodbye goes out, and the chip forgets it all.
    w.air.sent.clear();
    w.st.disconnect(&mut w.air);
    w.run(500);
    assert!(w.air.sent.iter().any(|f| f[0] == frame::DEAUTH));
    if model == Model::Mt7612 {
        assert_eq!((m.borrow().reg(0x1090), m.borrow().reg(0x1808)), (0, 0));
    }
    assert_eq!(m.borrow().starts, 1);
}

#[test]
fn networks_with_wpa2_and_wpa3() {
    for (model, on, n) in [(Model::Mt7601, 6, false), (Model::Mt7612, 1, true), (Model::Mt7612, 36, false), (Model::Mt7612, 149, true)] {
        let world = |rsn: &[u8]| {
            let m = stick(model);
            let w = World::with(rsn, on, Some(Box::new(Pc::ready(m))));
            (if n { w.n() } else { w }, m)
        };
        let (w, m) = world(RSN_WPA2);
        goes_through(w.joined(RSN_WPA2), m, n);
        let (w, m) = world(RSN_WPA3);
        goes_through(w.joined3(), m, n);
    }
}

/// Wherever it stops to answer, there is one fault and no more questions.
#[test]
fn one_that_falls_silent() {
    for model in BOTH {
        let mut all = 0;
        for left in (0..).step_by(97) {
            let m = stick(model);
            m.borrow_mut().left = left;
            let mut pc = Pc::new(m);
            pc.bus.tune(1, Some(peer(false)));
            pc.step(2500);
            assert!(m.borrow().asked <= left + 1);
            assert_eq!(pc.over, pc.bus.fault().is_some());
            if !pc.over {
                break;
            }
            all += 1;
        }
        assert!(all > 5, "{all}");
        for v in [0, 0xFF] {
            let m = stick(model);
            m.borrow_mut().stuck = Some(v);
            let mut pc = Pc::new(m);
            pc.step(60_000);
            assert!(pc.over && pc.bus.fault().is_some(), "{model:?} {v}");
        }
    }
}

#[test]
fn files_that_are_missing_or_damaged() {
    for model in BOTH {
        let names: Vec<_> = stick(model).borrow().files.keys().copied().collect();
        for name in names {
            let m = stick(model);
            m.borrow_mut().files.remove(name);
            let mut pc = Pc::new(m);
            pc.step(3000);
            assert_eq!((pc.bus.lacks(), pc.over), (Some(name), true));
            for f in [vec![], vec![0; 20], vec![0xFF; 4000], vec![0; 4000], m.borrow().files.values().next().map_or(vec![1; 200_000], |f| f[..f.len() / 2].to_vec())] {
                if name.contains("patch") && (31..0x1_0000).contains(&f.len()) {
                    // Nothing in it says that it is whole.
                    continue;
                }
                let m = stick(model);
                m.borrow_mut().files.insert(name, f);
                let mut pc = Pc::new(m);
                pc.step(3000);
                assert_eq!((pc.bus.fault(), pc.bus.lacks()), (Some("its program's file is damaged"), None), "{name}");
                assert!(!m.borrow().runs);
            }
        }
    }
}

struct Dice(u32);

impl Dice {
    fn roll(&mut self) -> u8 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as u8
    }
}

/// Whatever the factory's memory holds, it is not louder than allowed.
#[test]
fn any_memory() {
    let mut dice = Dice(1);
    let mut worked = 0;
    for model in BOTH {
        for round in 0..60 {
            let m = stick(model);
            for i in 10..512 {
                if dice.roll() % 8 < 1 + round % 8 {
                    m.borrow_mut().rom[i] = dice.roll();
                }
            }
            if model == Model::Mt7612 && round % 2 == 0 {
                m.borrow_mut().rom[0x34..0x38].copy_from_slice(&[0, dice.roll() & 0xCF, 0, dice.roll()]);
                for at in [0x58, 0x5E, 0x69, 0x87, 0x7D, 0x9B] {
                    m.borrow_mut().rom[at] = dice.roll() & 0x3F | 1;
                }
            }
            let mut pc = Pc::new(m);
            pc.step(3000);
            for c in [1, 7, 13, 36, 149] {
                if c > 14 && !pc.bus.high.get() {
                    continue;
                }
                pc.bus.tune(c, Some(peer(false)));
                pc.step(3000);
                if pc.bus.ready() {
                    worked += 1;
                    let is = m.borrow().loudest();
                    assert!(is <= [40, 34, 22][if model == Model::Mt7601 { 0 } else { 1 + (c == 149) as usize }], "{model:?} {c} {is}");
                } else {
                    assert!(pc.over && pc.bus.fault().is_some(), "{}", pc.report());
                }
            }
        }
    }
    assert!(worked > 100, "{worked}");
}

#[test]
fn sticks_that_are_refused() {
    for (model, at, v, why) in [
        (Model::Mt7601, 0x36, 1, "it has a switch for its radio that jinxed cannot read"),
        (Model::Mt7612, 0x36, 1, "it has a switch for its radio that jinxed cannot read"),
        (Model::Mt7612, 0x35, 0x23, "it is for 5 GHz only"),
        (Model::Mt7601, 4, 1, "its address is not one"),
        (Model::Mt7612, 4, 1, "its address is not one"),
    ] {
        let m = stick(model);
        m.borrow_mut().rom[at] = v;
        let mut pc = Pc::new(m);
        pc.step(3000);
        assert_eq!((pc.bus.fault(), pc.bus.mac(), m.borrow().reg(MAC_CONTROL)), (Some(why), None, 0));
    }
}

#[test]
fn garbage_from_the_air() {
    let mut dice = Dice(7);
    for model in BOTH {
        let m = stick(model);
        let mut pc = Pc::ready(m);
        pc.bus.tune(6, Some(peer(false)));
        pc.step(400);
        let f = [&[0x88, 2, 0, 0][..], &OWN, &AP, &AP, &[0; 4], &[9; 101]].concat();
        let two = [m.borrow().pack(&f), m.borrow().pack(&f[..60])].concat();
        let mut got = vec![];
        pc.bus.heard(&mut two.clone(), |f, dbm, on| got.push((f.to_vec(), dbm, on)));
        // -12 - (2 - 10) - 40, and -60 + 2 - 10, as the factory has it.
        let dbm = if model == Model::Mt7601 { -44 } else { -68 };
        assert_eq!(got, [(f.clone(), dbm, 6), (f[..60].to_vec(), dbm, 6)]);
        for bit in [8, 9, 10, 16] {
            let mut b = m.borrow().pack(&f);
            b[4 + bit / 8] |= 1 << (bit % 8);
            pc.bus.heard(&mut b, |_, _, _| panic!("a broken one"));
        }
        for i in 0..20_000 {
            let mut b = two.clone();
            for _ in 0..1 + i % 9 {
                let at = (dice.roll() as usize | (dice.roll() as usize) << 8) % if i % 2 == 0 { 40 } else { b.len() };
                b[at] = dice.roll();
            }
            b.truncate(b.len() - dice.roll() as usize % 60 * (i % 3));
            pc.bus.heard(&mut b, |f, dbm, _| assert!((10..=FRAME_MAX).contains(&f.len()) && dbm < 0));
            pc.bus.told(&b[..dice.roll() as usize % 12]);
        }
        let mut to = [0; OUT_MAX];
        assert!(pc.bus.wrap(&f[..23], true, &mut to).is_none());
        assert!(pc.bus.wrap(&[8; 2030], true, &mut to).is_none());
        assert!(pc.bus.wrap(&f, true, &mut to[..100]).is_none());
        // Nothing goes out while it moves.
        pc.bus.tune(7, None);
        assert!(pc.bus.wrap(&f, true, &mut to).is_none());
    }
}

#[test]
fn pipes_of_a_stick() {
    let face = |class: [u8; 3], ends: &[u8]| {
        let mut b = vec![9, 4, 0, 0, ends.len() as u8, class[0], class[1], class[2], 0];
        ends.iter().for_each(|a| b.extend([7, 5, *a, 2, 0, 2, 0]));
        b
    };
    let config = |all: &[Vec<u8>]| [&[9, 2, 0, 0, 1, 1, 0, 0x80, 50][..], &all.concat()].concat();
    let wifi = face([0xFF; 3], &[0x84, 0x85, 8, 4, 5, 6, 7, 9]);
    let has = |d: &[u8]| ends(d).map(|e| e.map(|e| e.dci));
    assert_eq!(has(&config(&[wifi.clone()])), Some([11, 16, 9, 8]));
    // With Bluetooth in front, as that finds itself, or behind.
    for class in [[0xE0, 1, 1], [0xFF, 1, 1]] {
        let bt = face(class, &[0x82, 2]);
        assert_eq!(has(&config(&[bt.clone(), wifi.clone(), bt.clone()])), Some([11, 16, 9, 8]));
        // Without its Wi-Fi, or with a part of it, it is left to Bluetooth.
        assert_eq!(has(&config(&[bt.clone()])), None);
        for n in 0..8 {
            let d = config(&[bt.clone(), wifi[..9 + 7 * n].to_vec(), bt.clone()]);
            assert_eq!(has(&d), None);
        }
    }
    assert_eq!((usb(0x148F, 0x7601), usb(0x0E8D, 0x7612), usb(0x148F, 0x5370)), (Some(Model::Mt7601), Some(Model::Mt7612), None));
}
