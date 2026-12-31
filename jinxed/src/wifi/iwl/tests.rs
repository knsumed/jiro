//! The driver against a model of the card: registers, the loader, the rings
//! and the program's messages, each looked at closely; then the station's own
//! tests of joining, through both. And a card that does what it must not.

use super::super::frame::tests::{RSN_WPA2, RSN_WPA3};
use super::super::station::tests::{net, Via, World, AP, OWN, TEXT};
use super::super::station::blocks::tests::{asks, bar, numbered, numbers};
use super::*;
use std::collections::{HashMap, VecDeque};

const RX_N: usize = RX;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Trick {
    None,
    /// The numbers of the ring, lengths and answers are nonsense.
    Noise(u64),
    /// Its program stops at the n-th command.
    Dies(usize),
    /// It never answers it.
    Silent(usize),
    /// No answer from the start on.
    Dead,
    /// It is not there any more.
    Gone,
}

struct Model {
    id: u16,
    third: bool,
    old: u8,
    /// Of the old ones: what came into the card, its first run or second, the
    /// scheduler's memory and place there, what it learnt, the asking
    /// station, the stay on a channel, the lists of speeds and the tries a
    /// frame takes.
    loads: Vec<(u32, Vec<u8>)>,
    run: usize,
    inside: HashMap<u32, u32>,
    learnt: Vec<Vec<u8>>,
    asker: bool,
    /// The blocks of frames by their priorities: first number and size.
    /// Whether it has no place for them, or stops when asked for them.
    blocks: HashMap<u8, (u16, u16)>,
    full: bool,
    falls: bool,
    event: Option<u64>,
    lists: Vec<Vec<u32>>,
    tries: u8,
    regs: HashMap<u64, u32>,
    far: HashMap<u32, u32>,
    master: bool,
    switch: bool,
    pages: Vec<(u64, u64)>,
    files: HashMap<&'static str, Vec<u8>>,
    lines: Vec<String>,
    now: u64,
    trick: Trick,
    seed: u64,
    /// The program runs.
    alive: bool,
    starts: usize,
    commands: Vec<(u16, Vec<u8>)>,
    count: u16,
    free: u64,
    status: u64,
    ring: u64,
    closed: usize,
    credit: Option<usize>,
    waiting: VecDeque<Vec<u8>>,
    phy: Option<u8>,
    /// How wide, and where in it the channel is.
    width: (u8, u8),
    /// What it says of the speed of what it hears.
    speed: u32,
    mac: Option<bool>,
    bound: bool,
    station: bool,
    draining: bool,
    queue: Option<(u64, u64, u16)>,
    /// Frames go out, but the card does not say so.
    stuck: bool,
    /// A copied part is told in the common register alone.
    quiet: bool,
    /// It does not mark what it says of its own accord (0x80), as OpenBSD saw.
    bare: bool,
    /// It refuses to read a part of its memory that is not there.
    refuses: bool,
    /// How long it takes to wake, and how long it was given (us).
    sleepy: u32,
    given: u32,
    scan: Option<(u8, u64)>,
    scans: Vec<(u8, bool, Vec<Vec<u8>>)>,
    out: Vec<Vec<u8>>,
    /// The speed and flags of each.
    speeds: Vec<(u32, u32)>,
}

#[derive(Clone, Copy)]
struct Fake(&'static RefCell<Model>);

/// What a program has: 3 parts below, 2 above, and 1 to fetch.
fn program(third: bool, versions: u8) -> Vec<u8> {
    let mut f = vec![0; 88];
    f[4..8].copy_from_slice(&[0x49, 0x57, 0x4C, 0x0A]);
    let mut part = |kind: u32, b: &[u8]| {
        f.extend(kind.to_le_bytes());
        f.extend((b.len() as u32).to_le_bytes());
        f.extend(b);
        f.resize(f.len().next_multiple_of(4), 0);
    };
    part(23, &0x0033_0018u32.to_le_bytes());
    part(22, &[0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]);
    part(30, &[1, 0, 0, 0, 0, 0, 0, 0]);
    let list = [
        [0x0D, 1, 15, 0], [0x0C, 1, 5, 0], [8, 1, 4, 0], [0x18, 1, 12, 2], [0x19, 1, 2, 0], [0x28, 1, 5, 0], [0x2B, 1, 2, 1], [0x6A, 1, 3, 0], [0x77, 1, 6, 0], [0x98, 1, 1, 0], [0x9B, 1, 6, 0],
        [0xA9, 1, 1, 0], [0xC8, 1, 1, 5], [0xD1, 1, 3, 0], [0xD2, 1, 4, 0], [0xEE, 1, 3, 0], [0x1C, 1, 9, 7], [2, 0xC, 1, 4], [1, 2, 2, 0], [5, 3, 1, 0], [0xFB, 3, 99, 2], [8, 5, 2, 0], [0xF, 5, 4, 0], [0x17, 5, versions, 2], [1, 0, 99, 6],
    ];
    part(48, list.as_flattened());
    if third {
        part(52, &[0x5A; 700]);
    }
    for s in sections().iter().enumerate().flat_map(|(i, s)| {
        let before = match i {
            3 => Some(0xFFFF_CCCCu32.to_le_bytes().to_vec()),
            5 => Some(0xAAAA_BBBBu32.to_le_bytes().to_vec()),
            _ => None,
        };
        before.map(|b| [&b[..], &[0; 4]].concat()).into_iter().chain([[&(0x40_0000u32 + i as u32).to_le_bytes()[..], s].concat()])
    }) {
        part(19, &s);
    }
    f
}

fn sections() -> [Vec<u8>; 6] {
    [1660, 32768, 5000, 4096, 9000, 20_000].map(|n: usize| (0..n).map(|i| (i * n / 7 + i) as u8).collect())
}

fn radio_data() -> Vec<u8> {
    let mut f = vec![];
    let mut part = |kind: u32, b: &[u8]| {
        f.extend(kind.to_le_bytes());
        f.extend((b.len() as u32).to_le_bytes());
        f.extend(b);
        f.resize(f.len().next_multiple_of(4), 0);
    };
    for sku in [1u8, 7, 9] {
        part(64, &[sku, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        part(58, &[0x37, 0, 0x0D, 1, 0, 0, 0, 0, 0, 0, 0, 0]);
        part(58, &[0x42, 0, 0x0D, 1, 0, 0, 0, 0, 0, 0, 0, 0]);
        part(62, &[1, 2, 3, 4]);
        for n in [30usize, 50] {
            part(19, &[&[0; 4][..], &vec![sku; n]].concat());
        }
    }
    f
}

/// The parts of the old ones' program, by its run.
fn old_sections(old: u8, run: usize) -> Vec<(u32, Vec<u8>)> {
    let list: &[(u32, usize)] = if old == 7 {
        &[(0x80_0000, 5000), (0, 0x2_1000), (0x4_0000, 3000), (0xFFFF_CCCC, 32)]
    } else {
        &[(0x40_4000, 696), (0, 0x2_1000), (0xFFFF_CCCC, 32), (0x40_5000, 696), (0x8045_8000, 9000), (0xAAAA_BBBB, 4), (0x44_0000, 664), (0x100_0000, 45056)]
    };
    list.iter().map(|&(at, n)| (at, (0..n).map(|i| (i * n / 7 + i + run) as u8).collect())).collect()
}

fn old_program(old: u8) -> Vec<u8> {
    let mut f = vec![0; 88];
    f[4..8].copy_from_slice(&[0x49, 0x57, 0x4C, 0x0A]);
    let mut part = |kind: u32, b: &[u8]| {
        f.extend(kind.to_le_bytes());
        f.extend((b.len() as u32).to_le_bytes());
        f.extend(b);
        f.resize(f.len().next_multiple_of(4), 0);
    };
    let words = |w: [u32; 2]| w.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<_>>();
    part(23, &0x0033_0018u32.to_le_bytes());
    part(22, &[0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]);
    part(22, &[1, 0, 0, 0, 7, 0, 0, 0, 9, 0, 0, 0]);
    // As in Intel's files, but for what the driver does not ask.
    let (can, knows) = match old {
        9 => ([1 << 1 | 1 << 2 | 1 << 12, 1 << 5 | 1 << 12 | 1 << 16], [1 << 30, 1 << 0 | 1 << 6 | 1 << 10]),
        8 => ([1 << 1 | 1 << 2 | 1 << 12, 0], [1 << 30, 1 << 0 | 1 << 6]),
        _ => ([1 << 1 | 1 << 12, 0], [1 << 9, 0]),
    };
    for (i, v) in [(0, can[0]), (1, can[1]), (2, 1 << 9 | 1 << 10)] {
        part(30, &words([i, v]));
    }
    for i in 0..2 {
        part(29, &words([i, knows[i as usize]]));
    }
    if old != 7 {
        part(32, &45056u32.to_le_bytes());
    }
    for (kind, run) in [(20, 0), (19, 1)] {
        for (at, b) in old_sections(old, run) {
            part(kind, &[&at.to_le_bytes()[..], &b].concat());
        }
    }
    f
}

/// The flags of a channel: 1 to 13 and 36 to 64; asking up to 11 and 48.
fn allowed(i: usize) -> u8 {
    (i < 13 || (14..22).contains(&i)) as u8 | if i < 11 || (14..18).contains(&i) { 8 } else { 0 }
}

/// They have 40 and 80 MHz.
const WIDE: u8 = 6;

/// The card's stay on a channel begins (1) or ends (2).
fn stay(what: u32) -> Vec<u8> {
    [0u32, 0, 77, 0, what, 1].iter().flat_map(|w| w.to_le_bytes()).collect()
}

const MEMORY: u16 = 0x88;

impl Model {
    fn new(id: u16, rev: u32, rf: u32) -> Fake {
        let c = chip(id, rev & 0xFFF0 | (rev << 2 & 0xC), rf).unwrap();
        let mut files = HashMap::from([(c.program, if c.old != 0 { old_program(c.old) } else { program(c.third, 3) })]);
        if !c.pnvm.is_empty() {
            files.insert(c.pnvm, radio_data());
        }
        let regs = HashMap::from([(HW_REV, rev), (RF_ID, rf), (0x380, 0x0200_0000), (0x384, 2), (0x388, 0), (0x38C, 0)]);
        Fake(Box::leak(Box::new(RefCell::new(Model {
            id,
            third: c.third,
            old: c.old,
            loads: vec![],
            run: 1,
            inside: HashMap::new(),
            learnt: vec![],
            asker: false,
            blocks: HashMap::new(),
            full: false,
            falls: false,
            event: None,
            lists: vec![],
            tries: 0,
            regs,
            far: HashMap::from([(0x2C00, 0x80_0000), (0x3080, 0x0200_0000), (0x3084, 2)]),
            master: false,
            switch: true,
            pages: vec![],
            files,
            lines: vec![],
            now: 0,
            trick: Trick::None,
            seed: 1,
            alive: false,
            starts: 0,
            commands: vec![],
            count: 0,
            free: 0,
            status: 0,
            ring: 0,
            closed: 0,
            credit: None,
            waiting: VecDeque::new(),
            phy: None,
            width: (0, 0),
            speed: 0,
            mac: None,
            bound: false,
            station: false,
            draining: false,
            queue: None,
            stuck: false,
            quiet: false,
            bare: false,
            refuses: false,
            sleepy: 0,
            given: 0,
            scan: None,
            scans: vec![],
            out: vec![],
            speeds: vec![],
        }))))
    }

    /// Memory the card reaches: only what it was given, and may reach.
    fn mem(&self, at: u64, len: usize) -> &'static mut [u8] {
        assert!(self.master, "the card may not reach the memory");
        // The old ones know the lower half of an address, which is all there
        // is of it on a PC.
        let half = if self.old != 0 { u32::MAX as u64 } else { u64::MAX };
        let place = self.pages.iter().find(|p| at & half >= p.0 & half && (at & half) + len as u64 <= (p.0 & half) + p.1 * PAGE);
        let at = place.unwrap_or_else(|| panic!("{at:x} is not the card's")).0 + (at & half) - (place.unwrap().0 & half);
        // SAFETY: leaked pages of this test.
        unsafe { std::slice::from_raw_parts_mut(at as *mut u8, len) }
    }

    fn long(&self, at: u64) -> u64 {
        u64::from_le_bytes(self.mem(at, 8).try_into().unwrap())
    }

    fn random(&mut self) -> u64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        self.seed
    }

    fn reg(&self, at: u64) -> u32 {
        self.regs.get(&at).copied().unwrap_or(0)
    }

    fn awake(&self) -> bool {
        self.reg(GP) & 4 != 0
    }

    fn read(&mut self, at: u64) -> u32 {
        let v = self.reg(at);
        match at {
            _ if self.trick == Trick::Gone => !0,
            GP => v & !(1 << 27 | 1) | (self.awake() && (v & GP_ACCESS == 0 || self.given >= self.sleepy)) as u32 | (self.switch as u32) << 27,
            0x1C44 | 0x1EB0 => !0,
            0x450 => {
                let at = self.reg(0x448);
                // These before the clock runs, as OpenBSD does.
                assert!(matches!(at & 0xFF_FFFF, 0x0_3440 | 0x0_4CE0 | 0x0_4D00) || self.awake() && self.reg(GP) & GP_ACCESS != 0, "not kept awake");
                assert_eq!(at >> 24, 3);
                match at & 0xFF_FFFF {
                    0xA0_9808 | 0xD0_7824 | 0x0_9808 => 1 << 31,
                    a => self.far.get(&a).copied().unwrap_or(0),
                }
            }
            _ => v,
        }
    }

    fn write(&mut self, at: u64, v: u32) {
        match at {
            INT | FH_INT => {
                let v = self.reg(at) & !v;
                self.regs.insert(at, v);
            }
            INT_MASK => assert!(v == 0 || v == 0xAA00_008B),
            RESET => {
                if v & 1 << 7 != 0 {
                    let keep = [HW_REV, RF_ID, 0x380, 0x384, 0x388, 0x38C];
                    self.regs.retain(|k, _| keep.contains(k));
                    (self.alive, self.credit, self.scan, self.queue) = (false, None, None, None);
                    self.waiting.clear();
                    self.blocks.clear();
                    (self.loads, self.event) = (vec![], None);
                    self.far.remove(&0x300C);
                    return;
                }
                if v == 0 && self.old == 7 {
                    self.boot_old();
                }
                self.regs.insert(at, v | if v & 1 << 9 != 0 { 1 << 8 } else { 0 });
            }
            0x44C => {
                let to = self.reg(0x444);
                assert!(to & 0xFF_FFFF == 0x0_3440 || self.awake() && self.reg(GP) & GP_ACCESS != 0, "not kept awake");
                assert_eq!(to >> 24, 3);
                self.far.insert(to & 0xFF_FFFF, v);
                match to & 0xFF_FFFF {
                    0x0_5C44 if !self.third => self.boot(),
                    0xD0_5C44 if self.third => self.boot(),
                    0xD0_5C04 if self.third => {
                        assert_eq!(v, 1 << 20);
                        self.radio_data();
                        self.tell(PNVM_DONE, &[0; 4]);
                    }
                    _ => {}
                }
            }
            0x410 => _ = self.regs.insert(at, v),
            0x418 => {
                let to = self.reg(0x410);
                self.inside.insert(to, v);
                self.regs.insert(0x410, to + 4);
            }
            GP => {
                if v & GP_ACCESS == 0 {
                    self.given = 0;
                }
                self.regs.insert(at, v);
            }
            0x1E20 if v != 0 => self.copy(v),
            0x1AF0 if v == !0 => self.boot_old(),
            0x1BC8 if self.old == 7 || self.old == 8 => {
                assert_eq!(v % 8, 0);
                self.credit = Some(v as usize);
                self.flush();
            }
            WRITE_AT if self.old != 0 => match (v >> 8, v as u8) {
                (0, to) => {
                    assert!(self.alive);
                    while self.count != to as u16 {
                        let i = self.count;
                        self.count = i + 1 & 0xFF;
                        self.command(i);
                    }
                }
                (5, to) if self.queue.is_some() => self.frames(5, to as u16),
                (q, to) => assert!((q == 1 || q == 5) && to == 0),
            },
            WRITE_AT if v >> 16 == 0 => {
                assert!(self.alive);
                while self.count != v as u16 {
                    let i = self.count;
                    self.count = i.wrapping_add(1) & if self.third { 0xFFFF } else { 0xFF };
                    self.command(i);
                }
            }
            WRITE_AT => self.frames((v >> 16) as u8, v as u16),
            RX_WRITE_AT => {
                assert_eq!(v % 8, 0);
                self.credit = Some(v as usize);
                self.flush();
            }
            _ => {
                self.regs.insert(at, v);
            }
        }
    }

    /// The loader: the program must be in the lists, whole.
    fn boot(&mut self) {
        assert!(self.master && self.awake());
        self.starts += 1;
        self.count = 0;
        (self.phy, self.mac, self.bound, self.station) = (None, None, false, false);
        let two = |m: &Model, lo: u64| m.reg(lo) as u64 | (m.reg(lo + 4) as u64) << 32;
        let dram = if self.third {
            assert_eq!(self.reg(IF_CONFIG) & 2, 2);
            let c = two(self, 0x118);
            let scratch = self.long(c + 88);
            assert_eq!(self.mem(two(self, 0x120), 700), [0x5A; 700]);
            assert_eq!(self.reg(0x128), 700);
            assert_eq!(self.mem(c + 68, 4), [5, 0, 9, 0]);
            assert_eq!(self.mem(c + 96, 4), 1660u32.to_le_bytes());
            assert_eq!(self.mem(scratch + 4, 4), 415u32.to_le_bytes());
            assert!(self.long(c + 8) != 0 && self.long(c + 24) > self.long(c + 8));
            (self.free, self.status, self.ring) = (self.long(scratch + 48), self.long(c + 16), self.long(c + 52));
            scratch + 124
        } else {
            let c = two(self, 0x40);
            assert_eq!(self.mem(c, 2), (self.reg(HW_REV) as u16).to_le_bytes());
            assert_eq!(self.mem(c + 4, 2), 448u16.to_le_bytes());
            assert_eq!(self.mem(c + 8, 4), 0x990u32.to_le_bytes());
            assert_eq!(self.mem(c + 56, 1), [5]);
            (self.free, self.status, self.ring) = (self.long(c + 24), self.long(c + 40), self.long(c + 48));
            c + 192
        };
        let mut all = sections().into_iter();
        for (list, n) in [(1, 3), (0, 2), (2, 1)] {
            for i in 0..64 {
                let at = self.long(dram + (list * 64 + i) * 8);
                match all.as_slice().first().filter(|_| i < n) {
                    Some(s) => assert!(at % PAGE == 0 && self.mem(at, s.len()) == &s[..]),
                    None => assert_eq!(at, 0),
                }
                if i < n {
                    all.next();
                }
            }
        }
        (self.closed, self.credit) = (0, None);
        self.mem(self.status, 2).fill(0);
        if self.trick == Trick::Dead {
            return;
        }
        self.alive = true;
        *self.regs.entry(INT).or_default() |= INT_ALIVE;
        let mut a = [0; 144];
        a[..2].copy_from_slice(&[0xFE, 0xCA]);
        a[4] = 77;
        a[20..24].copy_from_slice(&0x40_1000u32.to_le_bytes());
        a[116] = if self.third { 7 } else { 0 };
        self.tell(ALIVE, &a);
    }

    /// A piece of the program, on the service channel.
    fn copy(&mut self, v: u32) {
        assert_eq!(v, 1 << 31 | 1 << 20);
        assert_eq!(self.reg(0x1E28), 1 << 20 | 1 << 12 | 3);
        let (to, from, n) = (self.reg(0x19C8), self.reg(0x1948), self.reg(0x194C));
        assert!(n >> 28 == 0 && n <= 0x2_0000);
        assert_eq!(self.far.get(&0x1FF8).is_some_and(|v| v & 1 != 0), (0x4_0000..0x5_8000).contains(&to));
        let b = self.mem(from as u64, n as usize).to_vec();
        match self.loads.last_mut() {
            Some((at, all)) if *at + all.len() as u32 == to => all.extend(b),
            _ => self.loads.push((to, b)),
        }
        if self.trick != Trick::Dead {
            *self.regs.entry(FH_INT).or_default() |= !self.quiet as u32;
            *self.regs.entry(INT).or_default() |= 1 << 27;
        }
    }

    /// The old ones' program is in the card: one of its runs, whole, and the
    /// rings are where the registers say.
    fn boot_old(&mut self) {
        assert!(self.master && self.awake() && self.old != 0);
        let list = |run| {
            let all = old_sections(self.old, run).into_iter().filter(|s| s.0 != 0xFFFF_CCCC).take_while(|s| s.0 != 0xAAAA_BBBB);
            all.collect::<Vec<_>>()
        };
        // The first run comes first, always.
        self.run = (self.loads == list(1)) as usize;
        // Another file than Intel's does not run.
        if self.trick != Trick::None && self.loads != list(self.run) {
            return;
        }
        assert!(self.loads == list(self.run), "{:x?}", self.loads.iter().map(|l| (l.0, l.1.len())).collect::<Vec<_>>());
        if self.run == 0 {
            self.starts += 1;
            self.learnt.clear();
        } else {
            assert!(!self.learnt.is_empty());
        }
        if self.old != 7 {
            assert_eq!(self.far[&0x300C], 1 << 24);
        }
        let far = |at| self.far[&at] as u64 | (self.far[&(at + 4)] as u64) << 32;
        (self.free, self.status) = if self.old == 9 { (far(0x8000), far(0x8200)) } else { ((self.reg(0x1BC4) as u64) << 8, (self.reg(0x1BC0) as u64) << 4) };
        if self.old == 9 {
            assert_eq!((self.far[&0x9820], self.far[&0x980C]), (0x8794_0000, 0x1_0001));
        } else {
            assert_eq!(self.reg(0x1C00), 0x8080_1114);
        }
        self.ring = (self.reg(0x19D0) as u64) << 8;
        self.count = 0;
        (self.phy, self.mac, self.bound, self.station, self.asker, self.queue) = (None, None, false, false, false, None);
        self.closed = 0;
        self.mem(self.status, 2).fill(0);
        self.alive = true;
        *self.regs.entry(INT).or_default() |= INT_ALIVE;
        let mut a = [0; 68];
        a[..2].copy_from_slice(&[0xFE, 0xCA]);
        self.tell(ALIVE, &a);
    }

    /// What the old card's own memory has in this part.
    fn own(&self, part: u16) -> Option<Vec<u8>> {
        let flags: Vec<u8> = (0..51).flat_map(|i| [allowed(i) as u8, WIDE]).collect();
        let mut b = vec![0; 200];
        match (self.old, part) {
            (7, 0) => b[42..48].copy_from_slice(&[OWN[1], OWN[0], OWN[3], OWN[2], OWN[5], OWN[4]]),
            (7, 1) => {
                b[4] = 15;
                if self.id != 0x24FB {
                    b[64..166].copy_from_slice(&flags);
                }
            }
            (7, 8) if self.id == 0x24FB => return Some(flags),
            (8 | 9, 1) => b[..2].copy_from_slice(&0xE40u16.to_le_bytes()),
            (8 | 9, 3) => {
                b.resize(3000, 0);
                b[..102].copy_from_slice(&flags);
                b[2 * 0x507] = 7;
            }
            (8 | 9, 12) => b[3..5].copy_from_slice(&[0x33, 15]),
            _ => return None,
        }
        Some(b)
    }

    fn radio_data(&mut self) {
        let c = self.reg(0x118) as u64 | (self.reg(0x11C) as u64) << 32;
        let scratch = self.long(c + 88);
        assert_eq!(self.mem(scratch + 24, 4), 80u32.to_le_bytes());
        assert_eq!(self.mem(self.long(scratch + 16), 80), [7; 80]);
    }

    fn deliver(&mut self, code: u16, i: u8, queue: u8, b: &[u8]) {
        let mut p = ((b.len() as u32 + 4) | 0x1_0000).to_le_bytes().to_vec();
        p.extend([code as u8, (code >> 8) as u8, i, queue]);
        p.extend(b);
        self.waiting.push_back(p);
        self.flush();
    }

    /// Something of its own accord.
    fn tell(&mut self, code: u16, b: &[u8]) {
        self.deliver(code, 0, if self.bare { 0 } else { 0x80 }, b);
    }

    fn flush(&mut self) {
        while let Some(credit) = self.credit {
            // It never takes the last ones it was given.
            let all = if self.old == 7 || self.old == 8 { 256 } else { RX_N };
            if self.waiting.is_empty() || (credit + all - self.closed) % all == 0 {
                return;
            }
            let at = self.free + self.closed as u64 * if self.third { 16 } else { 8 };
            let to = if all == 256 {
                let at = self.free + self.closed as u64 * 4;
                (u32::from_le_bytes(self.mem(at, 4).try_into().unwrap()) as u64) << 8
            } else if self.third {
                assert_eq!(self.long(at), self.closed as u64);
                self.long(at + 8)
            } else {
                assert_eq!(self.long(at) % PAGE, self.closed as u64);
                self.long(at) & !(PAGE - 1)
            };
            let b = self.mem(to, RX_SIZE);
            let mut n = 0;
            // The older ones put several in a buffer.
            while let Some(p) = self.waiting.pop_front_if(|p| n == 0 || !self.third && n + p.len() < RX_SIZE) {
                b[n..n + p.len()].copy_from_slice(&p);
                n = (n + p.len()).next_multiple_of(64);
            }
            if n + 8 <= RX_SIZE {
                b[n..n + 8].copy_from_slice(&[0, 0, 0x55, 0x55, 0, 0, 0, 0]);
            }
            self.closed = (self.closed + 1) % all;
            let mut now = self.closed as u16;
            if matches!(self.trick, Trick::Noise(_)) && self.starts == 1 && self.random() % 50 == 0 {
                now = self.random() as u16;
            }
            self.mem(self.status, 2).copy_from_slice(&now.to_le_bytes());
        }
    }

    /// The parts of a descriptor, one after the other.
    fn gather(&self, ring: u64, i: u16) -> (Vec<u8>, usize) {
        if self.old != 0 {
            let d = self.mem(ring + (i % 256) as u64 * 128, 128);
            let mut all = vec![];
            for k in 0..d[3] as usize {
                let t = &d[4 + 6 * k..];
                let n = u16::from_le_bytes([t[4], t[5]]);
                assert!(n & 0xF == 0 && n != 0);
                all.extend_from_slice(self.mem(le32(t, 0).unwrap() as u64, (n >> 4) as usize));
            }
            return (all, d[3] as usize);
        }
        let d = self.mem(ring + (i % 256) as u64 * 256, 256);
        let n = u16::from_le_bytes([d[0], d[1]]) as usize;
        assert!((1..=25).contains(&n));
        let mut all = vec![];
        for k in 0..n {
            let len = u16::from_le_bytes([d[2 + 10 * k], d[3 + 10 * k]]) as usize;
            let at = u64::from_le_bytes(d[4 + 10 * k..12 + 10 * k].try_into().unwrap());
            assert!(len != 0 && (k != 0 || n == 1 || len == 20));
            all.extend_from_slice(self.mem(at, len));
        }
        (all, n)
    }

    fn command(&mut self, i: u16) {
        let (all, _) = self.gather(self.ring, i);
        let short = self.old != 0 && all[1] == 0;
        let full = id(all[1] as u16, all[0] as u16);
        assert_eq!(all[2..4], [i as u8, 0]);
        let len = if short { all.len() - 4 } else { u16::from_le_bytes([all[4], all[5]]) as usize };
        let b = &all[if short { 4 } else { 8 }..];
        assert_eq!(b.len(), len);
        let code = if full >> 8 == 1 { full & 0xFF } else { full };
        if self.old != 0 {
            assert_eq!(full >> 8 == 1, matches!(code, SCAN | SCAN_CONFIG | 0x4F), "{full:x}");
            assert_eq!(self.told_length(0, i), 2);
        }
        self.commands.push((code, b.to_vec()));
        let n = self.commands.len();
        match self.trick {
            Trick::Dies(k) if k == n => {
                *self.regs.entry(INT).or_default() |= 1 << 25;
                self.alive = false;
                return;
            }
            Trick::Silent(k) if k == n => return,
            _ => {}
        }
        let word = |at| le32(b, at).unwrap();
        let size = if self.old != 0 { self.old_size(code, b) } else { match code {
            INIT | NVM_DONE | NVM | ANTENNAS | POWER | NO_STATION => 4,
            BLUETOOTH | SOC | FLUSH => 8,
            HEAT => 20,
            LTR | PHY | CHAINS => 32,
            COUNTRY | PHY_CONFIG | BINDING | RATES => 28,
            SCAN_CONFIG | GROUPS => 12,
            BEACONS => 60,
            BUFFERS => 92,
            MAC => 148,
            STATION => 48,
            QUEUES => 36,
            GUARD => 24,
            MAC_POWER => 40,
            SCAN => 1940,
            _ => panic!("command {code:x}"),
        } };
        assert_eq!(len, size, "command {code:x}");
        let mut answer = vec![0; 4];
        let mut then: Option<(u16, Vec<u8>)> = None;
        match code {
            MEMORY => {
                let half = |at| le16(b, at).unwrap();
                assert_eq!((half(0), half(6), self.run), (0, 2048, 0));
                let own = self.own(half(2)).unwrap_or_default();
                let piece = own.iter().skip(half(4) as usize).take(2048).copied().collect::<Vec<_>>();
                answer = [half(4), piece.len() as u16, half(2), own.is_empty() as u16].iter().flat_map(|h| h.to_le_bytes()).collect();
                answer.extend(piece);
            }
            PHY_CONFIG if self.old != 0 && self.run == 0 => {
                assert!(self.trick != Trick::None || (word(4), word(8)) == (7, 9));
                for (kind, group) in [(1u16, 0u16), (2, 0), (4, 0), (4, 3), (5, 0), (5, 8), (4, 9), (77, 0)] {
                    let mut t = [kind.to_le_bytes(), 300u16.to_le_bytes(), group.to_le_bytes()].concat();
                    t.resize(304, kind as u8);
                    if group < 9 && kind < 9 {
                        self.learnt.push(t.clone());
                    }
                    self.tell(0x6B, &t);
                }
                then = Some((INIT_DONE, vec![]));
            }
            PHY_CONFIG if self.old != 0 => {
                assert!(self.learnt.is_empty() || self.trick != Trick::None, "the second run knows all of the first");
                assert!(self.trick != Trick::None || (word(4), word(8)) == (0x0403_0201, 0x0807_0605));
                self.learnt.push(vec![]);
            }
            0x6C => {
                let at = self.learnt.iter().position(|l| l == b).expect("not what it learnt");
                self.learnt.remove(at);
            }
            0x4F => {
                assert_eq!((word(0), word(4), word(8), word(20)), (0x303, 15, 2, word(16) + 8));
                let want = old_sections(self.old, 1);
                assert!(self.mem((word(12) as u64) << 12, 664) == want[6].1);
                assert!(self.mem((word(16) as u64) << 12, 45056) == want[7].1);
            }
            0x1D if b[3] == 1 => assert_eq!(b, [0, 1, 8, 1, 1, 0, 5, 64, 0, 0, 0, 0]),
            0x1D => {
                assert_eq!(b, [0, 0, 0, 5, 1, 0, 1, 64, 0, 0, 0, 0]);
                self.queue = Some(((self.reg(0x19D0 + 20) as u64) << 8, 0, 0));
            }
            STATION if self.old != 0 && b[16] == 1 => {
                assert_eq!((word(4), word(40), b[35]), (4, 2, if self.old == 7 { 0 } else { 4 }));
                self.asker = true;
                answer[0] = 1;
            }
            // `iwm_sta_rx_agg`: this and nothing else is asked for.
            STATION if self.old != 0 && b[17] & 0x18 != 0 => {
                assert!(self.old != 9 && self.station && self.mac == Some(true) && b[0] == 1);
                let half = |at| le16(b, at).unwrap();
                let mut rest = b.to_vec();
                (rest[0], rest[17], rest[28], rest[29]) = (0, 0, 0, 0);
                rest[30..32].fill(0);
                if b[17] == 1 << 3 {
                    if self.falls {
                        *self.regs.entry(INT).or_default() |= 1 << 25;
                        self.alive = false;
                        return;
                    }
                    let size = if self.old == 7 { 64 } else { half(44) };
                    assert!(b[28] < 8 && b[29] == 0 && half(30) < 4096 && (1..=64).contains(&size));
                    rest.truncate(44);
                    if self.full {
                        answer[0] = 4;
                    } else {
                        assert!(self.blocks.insert(b[28], (half(30), size)).is_none(), "twice");
                        answer[0] = 1;
                    }
                } else {
                    assert_eq!((b[17], b[28], half(30)), (1 << 4, 0, 0));
                    assert!(self.blocks.remove(&b[29]).is_some(), "none to end");
                    answer[0] = 1;
                }
                assert!(rest.iter().all(|b| *b == 0));
            }
            PHY if self.old != 0 => {
                assert_eq!(self.phy.is_none(), word(4) == 1);
                assert!(!self.bound || self.phy == Some(b[17]), "it only gets wider while it is in use");
                let (channel, low) = if self.old == 9 { (b[16], b[20]) } else { (b[17], b[16]) };
                assert_eq!(low, (channel <= 14) as u8);
                self.phy = Some(channel);
                self.width = if self.old == 9 { (0, 0) } else { (b[18], b[19]) };
            }
            0x29 => {
                assert!(self.station);
                if word(4) == 1 {
                    assert_eq!((b[32], b[33], b[34], b[35]), (1, 0, 3, 8));
                    if self.event.is_some() {
                        answer = vec![1, 0, 0, 0];
                    } else {
                        self.event = Some(self.now + word(28) as u64);
                        answer = [0u32, 0, 77, 0].iter().flat_map(|w| w.to_le_bytes()).collect();
                        then = Some((0x2A, stay(1)));
                    }
                } else {
                    assert_eq!(word(8), 77);
                    self.event = None;
                }
            }
            0x2C => assert_eq!((word(0), word(b.len() / 4)), (0, !0)),
            0x4E => {
                assert!(self.station);
                self.lists.push((0..16).map(|i| word(20 + 4 * i)).collect());
            }
            0x51 | SCAN if self.old != 0 => {
                assert!(self.scan.is_none() && self.asker);
                let (at, names, silent) = match self.old {
                    7 => (764, 56, b[12] & 2 != 0),
                    8 => (48, 48 + 416 + 540, b[12] & 8 != 0),
                    _ => (52, 52 + 416 + 540, b[12] & 8 != 0),
                };
                let (channel, asks) = (b[at + 4], if self.old == 7 { word(at) >> 1 & 0xF_FFFF } else { word(at) });
                assert!(silent || channel <= 11 || (36..=48).contains(&channel), "asked on {channel}");
                assert_eq!(silent, asks == 0);
                let names = (0..asks.count_ones() as usize).map(|i| {
                    let e = &b[names + 34 * i..][..34];
                    e[2..2 + e[1] as usize].to_vec()
                });
                self.scans.push((channel, silent, names.filter(|n| !n.is_empty()).collect()));
                self.scan = Some((channel, self.now + 120));
            }
            NVM_DONE => then = Some((INIT_DONE, vec![0; 4])),
            NVM => {
                answer = vec![0; 468];
                answer[8] = 7;
                answer[12] = 3;
                answer[16] = 3;
                answer[20] = 1;
                answer[24] = 51;
            }
            COUNTRY => {
                assert_eq!(&b[..3], b"ZZ\x10");
                let (head, n) = if self.old == 0 { (20, 51) } else { (16, if self.old == 7 { 39 } else { 51 }) };
                answer = vec![0; head + n * 4];
                answer[head - 4] = n as u8;
                for i in 0..n {
                    answer[head + 4 * i] = allowed(i);
                    answer[head + 4 * i + 1] = WIDE;
                }
            }
            PHY => match word(4) {
                1 => {
                    assert!(self.phy.is_none());
                    assert_eq!(b[12], (b[8] <= 14) as u8);
                    self.phy = Some(b[8]);
                }
                _ => {
                    assert!(self.phy.is_some() && !self.bound && self.mac.is_none());
                    self.phy = None;
                }
            },
            MAC => {
                assert!(word(4) == 3 || b[16..22] == OWN && b[24..30] == AP && word(8) == 5);
                match word(4) {
                    1 => assert!(self.mac.replace(false).is_none() && word(100) == 0),
                    2 => {
                        assert!(self.mac.is_some() && self.station);
                        self.mac = Some(word(100) != 0);
                        if word(100) != 0 {
                            assert_eq!((word(116), word(124), word(136)), (100, 100, 1));
                            assert_eq!(word(120), if self.old == 0 { 0 } else { !0 / 100 });
                        }
                    }
                    _ => assert!(self.mac.take().is_some() && !self.bound && !self.station),
                }
            }
            BINDING => {
                assert_ne!(self.bound, word(4) == 1);
                assert!(self.phy.is_some() && self.mac.is_some());
                self.bound = word(4) == 1;
            }
            STATION => {
                assert!(b[8..14] == AP && self.bound && self.station == (b[0] == 1));
                assert!(self.old == 0 || word(40) == 1 << 5);
                self.station = true;
                self.draining = word(20) & 1 << 12 != 0;
                answer[0] = 1;
            }
            NO_STATION => {
                assert!(self.station && self.blocks.is_empty() && (self.queue.is_none() || self.old != 0));
                self.station = false;
            }
            QUEUES if word(0) == 0 => {
                assert!(self.station && self.queue.is_none());
                assert_eq!((word(4), word(8), word(16)), (1, 15, 5));
                let long = |at| le32(b, at).unwrap() as u64 | (le32(b, at + 4).unwrap() as u64) << 32;
                self.queue = Some((long(28), long(20), 0));
                answer = vec![1, 0, 0, 0, 0, 0, 0, 0];
            }
            QUEUES => assert!(!self.draining && self.queue.take().is_some()),
            FLUSH => assert!(self.draining && (self.old == 0 || (word(0), word(4)) == (1 << 5, 2))),
            GUARD if word(4) == 1 => {
                assert!(self.station && word(12) >= 900);
                then = Some((GUARDED, [0u32, 1, 1, 0].iter().flat_map(|w| w.to_le_bytes()).collect()));
            }
            SCAN => {
                assert!(self.scan.is_none());
                let (channel, silent) = (b[52], b[9] & 8 != 0);
                assert_eq!((b[44], b[45], b[53], b[54]), (32, 1, (channel <= 14) as u8, 1));
                assert!(silent || channel <= 11 || (36..=48).contains(&channel), "asked on {channel}");
                let names = (0..word(48).count_ones() as usize).map(|i| {
                    let e = &b[1132 + 34 * i..][..34];
                    e[2..2 + e[1] as usize].to_vec()
                });
                self.scans.push((channel, silent, names.collect()));
                self.scan = Some((channel, self.now + 120));
            }
            _ => {}
        }
        let mut bad = if code == MEMORY && self.refuses && answer.len() == 8 { 0x40 } else { 0 };
        if matches!(self.trick, Trick::Noise(_)) && self.starts == 1 {
            if self.random() % 20 == 0 {
                bad = 0x40;
            }
            if self.random() % 20 == 0 {
                answer.truncate(2);
            }
        }
        self.deliver(if self.old != 0 { full } else { code } | bad << 8, i as u8, 0, &answer);
        if let Some((code, b)) = then {
            self.tell(code, &b);
        }
    }

    /// The length the scheduler was told of.
    fn told_length(&self, queue: u64, i: u16) -> u16 {
        let at = ((self.far[&0x2C08] as u64) << 10) + 640 * queue;
        let one = |i: u64| u16::from_le_bytes(self.mem(at + 2 * i, 2).try_into().unwrap());
        assert!(i >= 64 || one(i as u64) == one(i as u64 + 256));
        one(i as u64)
    }

    fn old_size(&self, code: u16, b: &[u8]) -> usize {
        match code {
            ANTENNAS | POWER | NO_STATION | 0x500 | 0x7E => 4,
            BLUETOOTH | MEMORY | FLUSH => 8,
            SOC if self.old == 9 => 8,
            PHY_CONFIG | GROUPS | 0x1D => 12,
            HEAT => 20,
            BINDING => 24,
            COUNTRY => 28,
            LTR => 32,
            PHY | 0x29 => if code == PHY && self.old == 9 { 40 } else { 36 },
            MAC_POWER => 40,
            STATION if self.old == 7 => 44,
            BEACONS => 44,
            STATION => 48,
            0x2C => if self.old == 7 { 48 } else { 64 },
            SCAN_CONFIG | 0x4E => 88,
            BUFFERS => 92,
            0x4F if self.old != 7 => 144,
            MAC => 148,
            0x6C => 304,
            0x51 if self.old == 7 => 1772,
            SCAN if self.old == 8 => 1684,
            SCAN if self.old == 9 => 1688,
            _ => panic!("command {code:x} of {}", b.len()),
        }
    }

    fn frames_old(&mut self, to: u16) {
        let (ring, _, mut i) = self.queue.unwrap();
        assert!(self.mac.is_some() && !self.draining && self.station);
        while i != to {
            let (all, n) = self.gather(ring, i);
            assert_eq!(all[..4], [0x1C, 0, i as u8, 5]);
            let word = |at: usize| le32(&all, 4 + at).unwrap();
            let (len, laid, flags, rate) = (word(0) as usize & 0xFFFF, word(0) >> 16, word(4), word(12));
            let at = self.mem(ring + i as u64 * 128, 128);
            assert_eq!((word(40), word(44)), (!0, le32(at, 4).unwrap() + 12));
            let f = &all[60..];
            let h = Head::parse(f).unwrap();
            let pad = h.len.next_multiple_of(4) - h.len;
            assert_eq!((laid, flags >> 20 & 1), (((pad != 0) as u32) << 13, (pad != 0) as u32));
            assert_eq!((flags >> 3 & 1 != 0, flags >> 13 & 1 != 0), (!is_group(&h.to), h.qos.is_none()));
            let f = [&f[..h.len], &f[h.len + pad..]].concat();
            assert!(f.len() == len && n == if len > h.len { 3 } else { 2 });
            assert_eq!(self.told_length(5, i) as usize, (len + 8).div_ceil(4));
            let slow = flags & 1 << 4 == 0;
            // As the later ones have it.
            let ant = if self.old == 9 { 2 << 14 } else { 1 << 14 };
            let rate = match rate {
                0 => 0,
                r if r == ant | 0x20A => 1 << 14,
                r if r == ant | 13 => 1 << 14 | 1 << 8,
                r => panic!("speed {r:x}"),
            };
            self.speeds.push((2 | slow as u32, rate));
            self.out.push(f);
            let mut r = [0; 44];
            (r[0], r[3], r[36]) = (1, self.tries, 1);
            i = i + 1 & 0xFF;
            r[40] = i as u8;
            if !self.stuck {
                self.deliver(SEND, i as u8, 5, &r);
            }
        }
        self.queue = Some((ring, 0, i));
    }

    fn frames(&mut self, queue: u8, to: u16) {
        if self.old != 0 {
            return self.frames_old(to);
        }
        assert_eq!(queue, 1);
        let (ring, lengths, mut i) = self.queue.expect("no queue");
        assert!(self.mac.is_some() && !self.draining);
        while i != to {
            let (all, n) = self.gather(ring, i);
            assert_eq!(all[..4], [0x1C, 0, i as u8, 1]);
            let (cmd, len) = (if self.third { 28 } else { 20 }, u16::from_le_bytes([all[4], all[5]]) as usize);
            let (flags, laid, rate) = if self.third {
                (u16::from_le_bytes([all[6], all[7]]) as u32, le32(&all, 8).unwrap(), le32(&all, 20).unwrap())
            } else {
                (le32(&all, 8).unwrap(), u16::from_le_bytes([all[6], all[7]]) as u32, le32(&all, 20).unwrap())
            };
            let f = &all[4 + cmd..];
            let head = Head::parse(f).unwrap().len;
            let pad = head.next_multiple_of(4) - head;
            assert_eq!(laid, (head as u32 / 2) << 8 | ((pad != 0) as u32) << 13);
            assert_eq!(flags & 2, 2, "there is no key");
            let f = [&f[..head], &f[head + pad..]].concat();
            assert!(f.len() == len && n == if len > head { 3 } else { 2 });
            let told = self.mem(lengths + (i % 256) as u64 * 2, 2);
            assert_eq!(u16::from_le_bytes([told[0], told[1]]) as usize, if self.third { len } else { len.div_ceil(4) });
            self.speeds.push((flags, rate));
            self.out.push(f);
            i = i.wrapping_add(1) & if self.third { 0xFFFF } else { 0xFF };
            let mut r = [0; 48];
            r[40] = 1;
            r[44..].copy_from_slice(&(i as u32).to_le_bytes());
            if !self.stuck {
                self.deliver(SEND, 0, 1, &r);
            }
        }
        self.queue = Some((ring, lengths, i));
    }

    /// A frame on the air: heard where the card is now.
    fn hear(&mut self, f: &[u8], channel: u8) {
        let on = self.scan.map(|s| s.0).or(self.phy.filter(|_| self.bound));
        if !self.alive || on != Some(channel) {
            return;
        }
        if self.old == 7 || self.old == 8 {
            let mut p = [0; 68];
            (p[22], p[28], p[29]) = (channel, 60, 50);
            p[56..60].copy_from_slice(&self.speed.to_le_bytes());
            self.tell(0xC0, &p);
            let mut b = [&(f.len() as u16).to_le_bytes()[..], &[0; 2], f, &[3, 0, 0, 0]].concat();
            if matches!(self.trick, Trick::Noise(_)) && self.starts == 1 && self.random() % 4 == 0 {
                let k = self.random() as usize % b.len();
                b[k % 4] = self.random() as u8;
                b.truncate(k + 1);
            }
            return self.tell(HEARD, &b);
        }
        let size = if self.third { 64 } else { 48 };
        let mut b = vec![0; size];
        b[..2].copy_from_slice(&(f.len() as u16).to_le_bytes());
        b[12] = 3;
        let at = if self.third { 40 } else { 32 };
        b[at..at + 3].copy_from_slice(&[60, 50, channel]);
        let head = Head::parse(f).map_or(24, |h| h.len);
        b.extend(&f[..head]);
        if head % 4 != 0 {
            b[3] |= 0x20;
            b.extend([0xEE; 2]);
        }
        b.extend(&f[head..]);
        // The length is without what lies between.
        if head % 4 != 0 {
            let n = f.len() as u16 + 2;
            b[..2].copy_from_slice(&n.to_le_bytes());
        }
        if matches!(self.trick, Trick::Noise(_)) && self.starts == 1 && self.random() % 4 == 0 {
            for _ in 0..4 {
                let k = self.random() as usize % size;
                b[k] = self.random() as u8;
            }
        }
        self.tell(HEARD, &b);
    }

    fn tick(&mut self, now: u64) {
        self.now = now;
        if self.scan.is_some_and(|s| now >= s.1) {
            self.scan = None;
            self.tell(if self.old == 7 { 0x6D } else { SCAN_DONE }, &[0; 16]);
        }
        if self.event.is_some_and(|t| now >= t) {
            self.event = None;
            self.tell(0x2A, &stay(2));
        }
        if matches!(self.trick, Trick::Noise(_)) && self.alive && self.starts == 1 {
            // Messages nobody asked for, of any kind and length.
            let codes = [HEARD, SEND, ALIVE, GUARDED, SCAN_DONE, TOO_HOT + 1, NVM, 0x6B, 0xC0, 0x2A, 0x6D];
            let code = codes[self.random() as usize % codes.len()];
            let b: Vec<u8> = (0..self.random() % 200).map(|_| self.random() as u8).collect();
            let (i, q) = (self.random() as u8, self.random() as u8 & 0x81);
            self.deliver(code, i, q, &b);
        }
    }
}

impl Regs for Fake {
    fn r8(&self, at: u64) -> u8 {
        (self.r32(at & !3) >> (8 * (at & 3))) as u8
    }
    fn w8(&self, at: u64, v: u8) {
        let s = 8 * (at & 3);
        self.w32(at & !3, self.r32(at & !3) & !(0xFF << s) | (v as u32) << s);
    }
    fn r16(&self, _: u64) -> u16 {
        unreachable!()
    }
    fn w16(&self, _: u64, _: u16) {
        unreachable!()
    }
    fn r32(&self, at: u64) -> u32 {
        self.0.borrow_mut().read(at)
    }
    fn w32(&self, at: u64, v: u32) {
        self.0.borrow_mut().write(at, v)
    }
    fn delay(&self, us: u32) {
        self.0.borrow_mut().given += us;
    }
}

#[repr(align(4096))]
#[derive(Clone)]
struct Page(#[allow(dead_code)] [u8; 4096]);

impl Host for Fake {
    fn pages(&self, n: u64) -> Option<u64> {
        let at = Box::leak(vec![Page([0; 4096]); n as usize].into_boxed_slice()).as_ptr() as u64;
        self.0.borrow_mut().pages.push((at, n));
        Some(at)
    }
    fn master(&self, on: bool) {
        self.0.borrow_mut().master = on;
    }
    fn ltr(&self) -> bool {
        true
    }
    fn file(&self, name: &str, at: u32, to: &mut [u8]) -> Option<usize> {
        let m = self.0.borrow();
        let f = m.files.get(name)?;
        let from = f.get(at as usize..).unwrap_or(&[]);
        let n = from.len().min(to.len());
        to[..n].copy_from_slice(&from[..n]);
        Some(n)
    }
    fn say(&self, line: Arguments) {
        self.0.borrow_mut().lines.push(line.to_string());
    }
    fn strong(&self) -> bool {
        true
    }
    fn random(&self, to: &mut [u8]) {
        to.iter_mut().enumerate().for_each(|(i, b)| *b = (7 * i + 3) as u8);
    }
}

/// The driver on the model.
struct Pc {
    m: Fake,
    card: &'static Card<Fake>,
    life: Pin<Box<dyn Future<Output = ()>>>,
    now: u64,
}

impl Pc {
    fn new(m: Fake) -> Pc {
        let id = m.0.borrow().id;
        let card: &'static Card<Fake> = Box::leak(Box::new(Card::new(m, id)));
        card.want(true);
        Pc { m, card, life: Box::pin(run(card)), now: 0 }
    }

    fn step(&mut self, ms: u64) -> Vec<(Vec<u8>, i8, u8)> {
        let mut heard = vec![];
        for _ in 0..ms / 10 {
            self.now += 10;
            self.m.0.borrow_mut().tick(self.now);
            self.card.tick(self.now, self.life.as_mut(), &mut |f, s, c| heard.push((f.to_vec(), s, c)));
        }
        heard
    }

    fn ready(m: Fake) -> Pc {
        let mut pc = Pc::new(m);
        pc.step(2000);
        assert_eq!(pc.card.state(), State::Works, "{:?}", m.0.borrow().lines);
        pc
    }
}

impl Radio for Pc {
    fn tune(&mut self, channel: u8, peer: Option<Peer>) {
        (&*self.card).tune(channel, peer)
    }
    fn ready(&self) -> bool {
        self.card.ready()
    }
    fn send(&mut self, f: &[u8], data: bool) -> bool {
        (&*self.card).send(f, data)
    }
    fn has_room(&self) -> bool {
        self.card.has_room()
    }
    fn strong(&self) -> bool {
        true
    }
    fn random(&mut self, out: &mut [u8]) {
        self.m.random(out)
    }
    fn after(&self, channel: u8) -> Option<u8> {
        self.card.after(channel)
    }
    fn asks(&self, channel: u8) -> bool {
        self.card.asks(channel)
    }
    fn leave(&mut self) {
        (&*self.card).leave()
    }
    fn widest(&self, channel: u8, bssid: &Mac) -> u8 {
        self.card.widest(channel, bssid)
    }
    fn streams(&self) -> usize {
        self.card.streams()
    }
    fn block(&mut self, lane: usize, what: Option<Block>) -> bool {
        (&*self.card).block(lane, what)
    }
    fn blocks(&self, lane: usize) -> Option<bool> {
        self.card.blocks(lane)
    }
}

impl Via for Pc {
    fn hear(&mut self, f: &[u8], channel: u8) {
        self.m.0.borrow_mut().hear(f, channel);
    }
    fn tick(&mut self, _: u64) -> Vec<(Vec<u8>, i8, u8)> {
        self.step(10)
    }
    fn sent(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.m.0.borrow_mut().out)
    }
}

const AC7260: (u16, u32, u32) = (0x08B1, 0x144, 0);
const AC3168: (u16, u32, u32) = (0x24FB, 0x220, 0);
const AC8265: (u16, u32, u32) = (0x24FD, 0x230, 0);
const AC9260: (u16, u32, u32) = (0x2526, 0x321, 0x10_5000);
const AC9560: (u16, u32, u32) = (0x9DF0, 0x312, 0x10_5000);
const AX200: (u16, u32, u32) = (0x2723, 0x340, 0x10_A000);
const AX201: (u16, u32, u32) = (0xA0F0, 0x351, 0x10_C000);
const AX210: (u16, u32, u32) = (0x2725, 0x420, 0x10_D000);
const AX211: (u16, u32, u32) = (0x51F0, 0x370, 0x10_D000);

fn model((id, rev, rf): (u16, u32, u32)) -> Fake {
    Model::new(id, rev, rf)
}

#[test]
fn starts_and_knows_its_channels() {
    for which in [AX200, AX201, AX210, AX211, AC7260, AC3168, AC8265, AC9260, AC9560] {
        let m = model(which);
        let pc = Pc::ready(m);
        assert_eq!(pc.card.who(), Some((OWN, 1)));
        let mut all = vec![];
        while let Some(c) = pc.card.after(all.last().copied().unwrap_or(0)) {
            all.push(c);
        }
        assert_eq!(all, (1..14).chain((36..=64).step_by(4)).collect::<Vec<_>>());
        assert!(pc.card.asks(11) && !pc.card.asks(12) && pc.card.asks(48) && !pc.card.asks(52));
        let m = m.0.borrow();
        // One line for each step.
        assert_eq!(m.lines.len(), if m.third || m.old != 0 { 5 } else { 4 }, "{:?}", m.lines);
        // Nothing a maker's list would find: an address.
        assert!(!m.lines.iter().any(|l| l.contains("2:0:0")));
    }
}

#[test]
fn the_right_file_for_each_chip() {
    let file = |id, rev, rf| chip(id, rev, rf).map(|c| c.program);
    assert_eq!(file(0x2723, 0x340, 0x10_A000), Some("iwlwifi-cc-a0-77.ucode"));
    assert_eq!(file(0x34F0, 0x338, 0x10_A000), Some("iwlwifi-Qu-c0-hr-b0-77.ucode"));
    assert_eq!(file(0x34F0, 0x334, 0x10_5000), Some("iwlwifi-Qu-b0-jf-b0-77.ucode"));
    assert_eq!(file(0x02F0, 0x354, 0x10_A000), Some("iwlwifi-QuZ-a0-hr-b0-77.ucode"));
    assert_eq!(file(0x2725, 0x420, 0x10_D000), Some("iwlwifi-ty-a0-gf-a0-77.ucode"));
    assert_eq!(file(0x51F0, 0x370, 0x1010_D000), Some("iwlwifi-so-a0-gf4-a0-77.ucode"));
    assert_eq!(file(0x51F0, 0x370, 0x10_5000), Some("iwlwifi-so-a0-jf-b0-77.ucode"));
    assert_eq!(file(0x095A, 0x211, 0), Some("iwlwifi-7265D-29.ucode"));
    assert_eq!(file(0x095A, 0x184, 0), Some("iwlwifi-7265-17.ucode"));
    assert_eq!(file(0x24F3, 0x208, 0), Some("iwlwifi-8000C-36.ucode"));
    assert_eq!(file(0xA370, 0x310, 0), Some("iwlwifi-9000-pu-b0-jf-b0-46.ucode"));
    assert_eq!(file(0x7E40, 0x440, 0x10_D000), None);
}

/// The access point marks its basic rates (0x80), which the cards are not told.
#[test]
fn marked_rates_are_the_same_rates() {
    let peer = |r: &[u8]| {
        let mut rates = frame::Rates { len: r.len() as u8, ..frame::Rates::default() };
        rates.r[..r.len()].copy_from_slice(r);
        Peer { bssid: AP, aid: 1, rates, ht: false, wide: 20, short_slot: true, short_preamble: true, interval: 100 }
    };
    let (marked, plain) = (peer(&[0x82, 0x84, 0x8B, 0x96, 12, 0x98, 24, 108]), peer(&[2, 4, 11, 22, 12, 24, 24, 108]));
    assert_eq!((air::rates(&marked, true), air::rates(&marked, false)), (air::rates(&plain, true), air::rates(&plain, false)));
    assert_eq!((air::rates(&marked, true), air::rates(&marked, false)), (0b1000_0101_1111, 0b1000_0101_0000));
}

fn goes_through(mut w: World, m: Fake) {
    assert!(w.st.online());
    // The card knows, and chooses the speed of what follows.
    w.run(500);
    let secret = w.sealed(0, 5, 0, 0, &OWN, TEXT);
    w.hear(&secret);
    assert_eq!(w.got.pop(), Some([&OWN[..], &[9; 6], &[8, 0], b"hello"].concat()));
    w.air.sent.clear();
    let out = [&[8; 6][..], &OWN, &[8, 0], b"to the network"].concat();
    assert!(w.st.send(&out, w.now, &mut w.air));
    let mut f = w.air.sent.pop().unwrap();
    let h = Head::parse(&f).unwrap();
    assert!(w.keys.open(&mut f, &h).is_some());
    assert_eq!(m.0.borrow().mac, Some(true));
    assert_eq!(m.0.borrow().speeds.last(), Some(&(2, 0)));
    // More than a ring of them.
    for _ in 0..700 {
        assert!(w.st.send(&out, w.now, &mut w.air));
        w.run(10);
    }
    assert!(w.st.online());
    // Looking around meanwhile, and back.
    w.st.watch(w.now);
    m.0.borrow_mut().scans.clear();
    w.run(9000);
    assert!(w.st.online() && m.0.borrow().scans.len() > 12);
    // The user leaves: the goodbye goes out, and the card forgets it all.
    w.air.sent.clear();
    w.st.disconnect(&mut w.air);
    w.run(500);
    assert!(w.air.sent.iter().any(|f| f[0] == frame::DEAUTH));
    let m = m.0.borrow();
    assert!(m.mac.is_none() && !m.station && !m.bound);
    assert!(m.old != 0 && m.phy == Some(1) || m.phy.is_none() && m.queue.is_none());
    assert_eq!(m.starts, 1, "{:?}", m.lines);
}

#[test]
fn wpa2_through_the_card() {
    for (which, on) in [(AX200, 6), (AX201, 36), (AX210, 40), (AX211, 11), (AC7260, 6), (AC3168, 36), (AC8265, 11), (AC9260, 40), (AC9560, 1)] {
        let m = model(which);
        let w = World::with(RSN_WPA2, on, Some(Box::new(Pc::ready(m)))).joined(RSN_WPA2);
        let slow = if on < 14 { (3, 1 << 14) } else { (3, 1 << 14 | 1 << 8) };
        assert!(m.0.borrow().speeds.iter().take(2).all(|s| *s == slow));
        goes_through(w, m);
    }
}

#[test]
fn wpa3_through_the_card() {
    for (which, on) in [(AX201, 11), (AX210, 36), (AC7260, 40), (AC8265, 36), (AC9260, 6)] {
        let m = model(which);
        goes_through(World::with(RSN_WPA3, on, Some(Box::new(Pc::ready(m)))).joined3(), m);
    }
}

#[test]
fn asks_only_where_it_may() {
    [AX200, AC7260, AC8265, AC9260].into_iter().for_each(asks_where_it_may);
}

fn asks_where_it_may(which: (u16, u32, u32)) {
    let m = model(which);
    let mut w = World::with(RSN_WPA2, 52, Some(Box::new(Pc::ready(m))));
    w.known.put(super::super::known::Network { hidden: true, ..net("password") });
    w.run(6000);
    let m = m.0.borrow();
    let of = |c: u8| m.scans.iter().find(|s| s.0 == c).unwrap();
    assert_eq!((of(1).1, &of(1).2[..]), (false, &[b"home".to_vec()][..]));
    assert_eq!((of(13).1, of(13).2.len()), (true, 0));
    assert_eq!((of(52).1, of(52).2.len()), (true, 0));
    // The question is one: a head, no name, and the speeds.
    let (_, b) = m.commands.iter().find(|c| c.0 == SCAN || c.0 == 0x51).unwrap();
    let q = &b[match m.old {
        0 => 616,
        7 => 764 + 480 + 16,
        8 => 48 + 416 + 28,
        _ => 52 + 416 + 28,
    }..];
    assert_eq!((q[0], &q[4..10], &q[10..16], &q[24..28]), (frame::PROBE_REQUEST, &[0xFF; 6][..], &OWN[..], &[0, 0, 1, 8][..]));
}

#[test]
fn off_and_on_again() {
    let m = model(AX210);
    let mut pc = Pc::ready(m);
    pc.card.want(false);
    pc.step(50);
    assert_eq!(pc.card.state(), State::Off);
    assert!(!m.0.borrow().master && !m.0.borrow().awake());
    let pages = m.0.borrow().pages.len();
    pc.card.want(true);
    pc.step(2000);
    assert_eq!((pc.card.state(), pc.card.who()), (State::Works, Some((OWN, 2))));
    // The same memory.
    assert_eq!(m.0.borrow().pages.len(), pages);
    m.0.borrow_mut().switch = false;
    pc.step(50);
    assert_eq!(pc.card.state(), State::Switch);
    m.0.borrow_mut().switch = true;
    pc.step(2000);
    assert_eq!(pc.card.state(), State::Works);
    // A sleep takes its power: it starts from nothing.
    pc.card.stop();
    assert!(!m.0.borrow().master);
    // Off from the start, its address is known all the same.
    let m = model(AX200);
    let mut pc = Pc::new(m);
    pc.card.want(false);
    pc.step(100);
    assert_eq!(pc.card.state(), State::Off);
    assert_eq!((pc.card.who(), m.0.borrow().starts), (Some((OWN, 0)), 0));
}

#[test]
fn files_that_are_not_there_or_not_good() {
    let after = |f: Option<Vec<u8>>| {
        let m = model(AX200);
        let name = "iwlwifi-cc-a0-77.ucode";
        match f {
            Some(f) => m.0.borrow_mut().files.insert(name, f),
            None => m.0.borrow_mut().files.remove(name),
        };
        let mut pc = Pc::new(m);
        pc.step(1500);
        (pc, m)
    };
    let (mut pc, m) = after(None);
    assert_eq!(pc.card.state(), State::NoFile("iwlwifi-cc-a0-77.ucode"));
    let lines = m.0.borrow().lines.len();
    pc.step(30_000);
    assert_eq!(m.0.borrow().lines.len(), lines, "told once");
    m.0.borrow_mut().files.insert("iwlwifi-cc-a0-77.ucode", program(false, 3));
    pc.step(12_000);
    assert_eq!(pc.card.state(), State::Works);
    assert_eq!(after(Some(program(false, 4))).0.card.state(), State::Broken("its file is of another version"));
    // Cut anywhere, or with a length that lies.
    let good = program(false, 3);
    for n in [0, 50, 88, 90, 300, 5000, good.len() - 9000] {
        assert!(matches!(after(Some(good[..n].to_vec())).0.card.state(), State::Broken(_)), "{n}");
    }
    for at in 88..244 {
        let mut f = good.clone();
        f[at] ^= 0xFF;
        let (pc, _) = after(Some(f));
        assert!(!matches!(pc.card.state(), State::NoFile(_)));
    }
}

#[test]
fn a_card_that_fails_is_started_again_but_not_for_ever() {
    for (i, trick) in [Trick::Dies(3), Trick::Silent(6), Trick::Dies(12), Trick::Dies(3), Trick::Silent(20), Trick::Dies(30)].into_iter().enumerate() {
        let m = model(if i < 3 { AX201 } else { AC8265 });
        m.0.borrow_mut().trick = trick;
        let mut pc = Pc::new(m);
        pc.step(12_000);
        assert_eq!((pc.card.state(), m.0.borrow().starts), (State::Works, 2), "{trick:?}");
    }
    let m = model(AX201);
    m.0.borrow_mut().trick = Trick::Dead;
    let mut pc = Pc::new(m);
    pc.step(200_000);
    assert_eq!((pc.card.state(), m.0.borrow().starts), (State::Broken("its program does not start"), 5));
    assert!(!m.0.borrow().master);
    // Off and on in the settings: once more.
    m.0.borrow_mut().trick = Trick::None;
    pc.card.want(false);
    pc.step(20);
    pc.card.want(true);
    pc.step(5000);
    assert_eq!(pc.card.state(), State::Works);
    // Pulled out while it works.
    let m = model(AX210);
    let mut pc = Pc::ready(m);
    m.0.borrow_mut().trick = Trick::Gone;
    pc.step(200_000);
    assert!(matches!(pc.card.state(), State::Broken(_)));
    pc.card.stop();
}

#[test]
fn frames_that_do_not_go_out() {
    let m = model(AX200);
    let mut w = World::with(RSN_WPA2, 6, Some(Box::new(Pc::ready(m)))).joined(RSN_WPA2);
    m.0.borrow_mut().stuck = true;
    let out = [&[8; 6][..], &OWN, &[8, 0], &[0; 1400][..]].concat();
    let sent = (0..100).filter(|_| w.st.send(&out, w.now, &mut w.air)).count();
    assert!(sent <= FLYING as usize, "none is written over one on its way");
    w.run(14_000);
    m.0.borrow_mut().stuck = false;
    w.run(4000);
    assert_eq!(m.0.borrow().starts, 2);
}

#[test]
fn noise_does_no_harm() {
    for seed in 1..60 {
        let m = model([AX200, AX211, AC7260, AC8265, AC9560][seed as usize % 5]);
        m.0.borrow_mut().trick = Trick::Noise(seed);
        m.0.borrow_mut().seed = seed * 0x9E37_79B9;
        let mut w = World::with(RSN_WPA2, 6, Some(Box::new(Pc::new(m))));
        w.known.put(net("password"));
        for _ in 0..40 {
            w.run(500);
            w.manage(frame::AUTH, &OWN, &[0, 0, 2, 0, 0, 0]);
        }
    }
}

#[test]
fn an_old_card_goes_down_and_up_the_speeds() {
    let m = model(AC8265);
    let mut w = World::with(RSN_WPA2, 6, Some(Box::new(Pc::ready(m)))).joined(RSN_WPA2);
    let out = [&[8; 6][..], &OWN, &[8, 0], &[0; 60][..]].concat();
    let send = |w: &mut World, n| {
        for _ in 0..n {
            assert!(w.st.send(&out, w.now, &mut w.air));
            w.run(20);
        }
        m.0.borrow().lists.last().unwrap().clone()
    };
    let best = send(&mut w, 1);
    m.0.borrow_mut().tries = 4;
    let worse = send(&mut w, 3);
    assert_eq!(worse[0], best[3]);
    assert_eq!(send(&mut w, 40)[0], *best.last().unwrap(), "down to the last one");
    m.0.borrow_mut().tries = 0;
    assert_eq!(send(&mut w, 700)[0], best[0]);
    assert_eq!(m.0.borrow().starts, 1);
}

#[test]
fn an_old_program_of_another_kind_or_cut() {
    let after = |f: Vec<u8>| {
        let m = model(AC9260);
        m.0.borrow_mut().trick = if f == old_program(9) { Trick::None } else { Trick::Dies(9999) };
        m.0.borrow_mut().files.insert("iwlwifi-9260-th-b0-jf-b0-46.ucode", f);
        let mut pc = Pc::new(m);
        pc.step(1500);
        pc.card.state()
    };
    assert_eq!(after(old_program(9)), State::Works);
    assert_eq!(after(old_program(8)), State::Broken("its file is of another version"));
    let good = old_program(9);
    for n in [88, 90, 200, 5000, good.len() - 50_000, good.len() - 100] {
        assert!(matches!(after(good[..n].to_vec()), State::Broken(_)), "{n}");
    }
    for at in 88..260 {
        let mut f = good.clone();
        f[at] ^= 0xFF;
        after(f);
    }
}

/// `IWM_HPM_DEBUG` with `IWM_PERSISTENCE_BIT`, and what protects it:
/// `IWM_PREG_WFPM_ACCESS` in `IWM_PREG_PRPH_WPROT_9000` or `_22000`, all by
/// their numbers in if_iwmreg.h.
#[test]
fn state_kept_through_resets() {
    for (which, here, not_here) in [(AC9260, 0x4CE0, 0x4D00), (AX200, 0x4D00, 0x4CE0)] {
        let after = |at, v| {
            let m = model(which);
            m.0.borrow_mut().far.extend([(0x3440, 0x1000), (at, v)]);
            let mut pc = Pc::new(m);
            pc.step(1000);
            let kept = m.0.borrow().far[&0x3440];
            (pc.card.state(), kept)
        };
        assert_eq!(after(here, 0x1000), (State::Broken("it keeps its state through resets"), 0x1000));
        assert_eq!(after(here, 1), (State::Works, 0));
        assert_eq!(after(not_here, 0x1000), (State::Works, 0));
    }
}

/// OpenBSD waits for `IWM_CSR_INT_BIT_FH_TX` (1 << 27) for each part, and
/// 150 ms for the card to wake.
#[test]
fn a_card_that_takes_its_time() {
    for which in [AC7260, AC8265, AC9260] {
        let m = model(which);
        m.0.borrow_mut().quiet = true;
        m.0.borrow_mut().sleepy = 140_000;
        Pc::ready(m);
    }
}

/// `iwm_rx_pkt` goes by the message's number, not by the mark: "a few don't
/// get set".
#[test]
fn messages_without_their_mark() {
    for which in [AC7260, AC8265, AC9260, AX200] {
        let m = model(which);
        m.0.borrow_mut().bare = true;
        goes_through(World::with(RSN_WPA2, 6, Some(Box::new(Pc::ready(m)))).joined(RSN_WPA2), m);
    }
}

/// `iwm_nvm_init` goes on without a part that is not there.
#[test]
fn a_part_of_its_memory_that_is_not_there() {
    let m = model(AC8265);
    m.0.borrow_mut().refuses = true;
    let pc = Pc::ready(m);
    assert_eq!((pc.card.who(), m.0.borrow().starts), (Some((OWN, 1)), 1));
}

/// The stay on the channel begins with the answer, both in one buffer: no
/// time is lost.
#[test]
fn it_says_at_once_that_it_stays() {
    let mut pc = Pc::ready(model(AC8265));
    let rates = frame::Rates { len: 1, ..frame::Rates::default() };
    pc.tune(6, Some(Peer { bssid: AP, aid: 0, rates, ht: false, wide: 20, short_slot: true, short_preamble: true, interval: 100 }));
    pc.step(200);
    assert!(pc.card.ready());
}

/// What a report needs when no network is found or joined: counts, and no
/// name or address.
#[test]
fn it_says_what_it_heard_and_sent() {
    for which in [AC8265, AX200] {
        let m = model(which);
        let mut w = World::with(RSN_WPA2, 6, Some(Box::new(Pc::ready(m)))).joined(RSN_WPA2);
        w.st.disconnect(&mut w.air);
        w.st.watch(w.now);
        w.run(12_000);
        let m = m.0.borrow();
        let line = |s: &str| m.lines.iter().find(|l| l.starts_with(s)).unwrap_or_else(|| panic!("{:?}", m.lines));
        assert!(line("left channel 6, it was let in: ").contains("true, sent ") && line("left").contains(", 0 not taken (status 0), heard "));
        assert!(line("listened on 21 channels: ").contains(" frames, the best at -50 dBm, 0 damaged"), "{:?}", m.lines);
    }
}

/// `iwm_flip_address`: the 9000 leaves the third address of a frame it took
/// apart (`IWM_RX_MPDU_MFLG2_AMSDU`, 0x40) back to front; the later ones do
/// not.
#[test]
fn a_frame_taken_apart() {
    let third = [1, 2, 3, 4, 5, 6];
    for (which, want) in [(AC9260, [6, 5, 4, 3, 2, 1]), (AX200, third)] {
        let pc = Pc::ready(model(which));
        let f = [&[0x88, 2, 0, 0][..], &OWN, &AP, &third, &[0x10, 0, 0x80, 0], &[7; 20]].concat();
        let mut b = vec![0; 48];
        (b[0], b[3], b[12]) = (f.len() as u8, 0x40, 3);
        b.extend(f);
        let mut got = vec![];
        pc.card.frame(&mut b, &mut |f, _, _| got.push(f.to_vec()));
        assert_eq!((&got[0][16..22], got[0][24]), (&want[..], 0));
    }
}

/// `iwx_cfg_so_a0_gf4_a0`: its clock takes 12 ms.
#[test]
fn the_clock_of_the_ax411() {
    let m = model((0x51F0, 0x370, 0x1010_D000));
    let _pc = Pc::ready(m);
    let m = m.0.borrow();
    let (_, b) = m.commands.iter().find(|c| c.0 == SOC).unwrap();
    assert_eq!(b[4..], 12_000u32.to_le_bytes());
}

/// As tools/make-wifi-intel.sh packs them, in stored blocks (RFC 1950 and
/// 1951): the length, the head of the stream, the blocks.
fn pack(f: &[u8]) -> Vec<u8> {
    let mut z = [&(f.len() as u32).to_le_bytes()[..], &[0x78, 0x01]].concat();
    let n = f.len().div_ceil(0xFFFF);
    for (i, b) in f.chunks(0xFFFF).enumerate() {
        z.push((i + 1 == n) as u8);
        z.extend((b.len() as u16).to_le_bytes());
        z.extend((!(b.len() as u16)).to_le_bytes());
        z.extend(b);
    }
    z.extend([0; 4]);
    z
}

#[test]
fn a_packed_file() {
    let after = |which, name: &'static str, packed: &'static str, change: &dyn Fn(&mut Vec<u8>)| {
        let m = model(which);
        let f = m.0.borrow_mut().files.remove(name).unwrap();
        let mut z = pack(&f);
        change(&mut z);
        m.0.borrow_mut().files.insert(packed, z);
        let mut pc = Pc::new(m);
        pc.step(1500);
        pc.card.state()
    };
    for (which, name, packed) in [
        (AX200, "iwlwifi-cc-a0-77.ucode", "iwlwifi-cc-a0-77.ucode.z"),
        (AX210, "iwlwifi-ty-a0-gf-a0-77.ucode", "iwlwifi-ty-a0-gf-a0-77.ucode.z"),
        (AC8265, "iwlwifi-8265-36.ucode", "iwlwifi-8265-36.ucode.z"),
    ] {
        assert_eq!(after(which, name, packed, &|_| ()), State::Works);
        // Cut, or a length that is not the stream's.
        for n in [0, 3, 4, 6, 500, 1028, 70_000] {
            assert_eq!(after(which, name, packed, &|z| z.truncate(n)), State::Broken("its file is damaged"), "{n}");
        }
        for len in [0, 1, 100_000, 1 << 23, u32::MAX] {
            assert_eq!(after(which, name, packed, &|z| z[..4].copy_from_slice(&len.to_le_bytes())), State::Broken("its file is damaged"), "{len}");
        }
    }
}

/// Frames in blocks through the old cards, in the order they were sent in
/// whatever order they came; the card forgets them when it leaves, and the
/// station when the access point ends them.
#[test]
fn blocks_of_frames_through_the_card() {
    for (which, on, first) in [(AC8265, 36, 4090), (AC7260, 6, 100), (AC3168, 11, 0)] {
        let m = model(which);
        let mut w = World::with(RSN_WPA2, on, Some(Box::new(Pc::ready(m)))).n().joined(RSN_WPA2);
        w.run(500);
        // 7 of its chains to hear with: two streams only with two antennas.
        let two = m.0.borrow().commands.iter().rev().find(|c| c.0 == PHY).map(|c| le32(&c.1, 24).unwrap() >> 10).unwrap();
        assert_eq!(two, if which == AC3168 && w.air.streams() == 1 { 0b101 } else { 0b1010 }, "{which:x?}");
        assert_eq!(asks(&mut w, 0, first, 64), Some((0, 64)));
        assert_eq!(asks(&mut w, 6, 7, 16), Some((0, 16)));
        assert_eq!(m.0.borrow().blocks, HashMap::from([(0, (first, 64)), (6, (7, if m.0.borrow().old == 7 { 64 } else { 16 }))]));
        let all: Vec<_> = (0..200).map(|i| numbered(&mut w, 0, first + i, i)).collect();
        for part in all.chunks(8) {
            // The first of each comes again later than the others.
            part[1..].iter().chain(&part[..1]).for_each(|f| w.hear(f));
        }
        assert_eq!(numbers(&mut w), (0..200).collect::<Vec<_>>());
        // One is given up: the message about it comes, or not.
        let last = [0, 1, 2, 3, 4].map(|i| numbered(&mut w, 0, first + 200 + i, 200 + i));
        w.hear(&last[1]);
        assert_eq!(numbers(&mut w), []);
        w.hear(&bar(0, first + 201));
        assert_eq!(numbers(&mut w), [201]);
        w.hear(&last[3]);
        w.hear(&last[4]);
        w.run(100);
        assert_eq!(numbers(&mut w), [203, 204]);
        // Asked for again, and ended by the access point.
        assert_eq!(asks(&mut w, 0, 5, 0), Some((0, 64)));
        assert_eq!(m.0.borrow().blocks[&0].0, 5);
        w.manage(frame::ACTION, &OWN, &[3, 2, 0, 0x68, 1, 0]);
        w.run(50);
        assert_eq!(m.0.borrow().blocks.keys().collect::<Vec<_>>(), [&0]);
        goes_through(w, m);
    }
}

/// The request to be let in, and how wide the card's channel is then.
fn let_in(w: &mut World) -> Vec<u8> {
    w.known.put(net("password"));
    w.until(frame::AUTH);
    w.manage(frame::AUTH, &OWN, &[0, 0, 2, 0, 0, 0]);
    w.until(frame::ASSOC_REQUEST)
}

/// 80 MHz of 802.11ac where both sides have them, asked for and set; and
/// 20 MHz again if nothing comes there, or if the card stops.
#[test]
fn wide_channels() {
    let ac = |f: &[u8]| frame::element(&f[28..], frame::E_VHT).map(|v| v.to_vec());
    for which in [AC8265, AC7260, AC3168] {
        let m = model(which);
        let mut w = World::with(RSN_WPA2, 36, Some(Box::new(Pc::ready(m)))).ac();
        let ask = let_in(&mut w);
        assert_eq!(ac(&ask).unwrap()[4], if w.air.streams() == 2 { 0xFA } else { 0xFE }, "{which:x?}");
        assert_eq!(m.0.borrow().width, (0, 0), "not before it is let in");
        let mut w = World::with(RSN_WPA2, 36, Some(Box::new(Pc::ready(model(which))))).ac().joined(RSN_WPA2);
        w.run(500);
        assert!(w.st.online());
    }
    let m = model(AC8265);
    let mut w = World::with(RSN_WPA2, 36, Some(Box::new(Pc::ready(m)))).ac().joined(RSN_WPA2);
    m.0.borrow_mut().speed = 1 << 26 | 2 << 11 | 1 << 4 | 9;
    w.run(500);
    assert_eq!(m.0.borrow().width, (2, 1));
    let told = m.0.borrow().commands.iter().rev().find(|c| c.0 == STATION).map(|c| le32(&c.1, 20).unwrap() >> 26 & 3);
    assert_eq!(told, Some(3));
    goes_through(w, m);
    assert!(m.0.borrow().lines.iter().any(|l| l.contains("80 MHz, 2 streams, speed 9")), "{:?}", m.0.borrow().lines);
    assert_eq!(m.0.borrow().starts, 1);
    // An access point that is not heard any more once it is wide.
    let m = model(AC8265);
    let mut w = World::with(RSN_WPA2, 36, Some(Box::new(Pc::ready(m)))).ac();
    let_in(&mut w);
    w.manage(frame::ASSOC_ANSWER, &OWN, &[0x11, 0, 0, 0, 1, 0xC0]);
    w.run(200);
    assert_eq!(m.0.borrow().width, (2, 1));
    w.air.sent.clear();
    let f = let_in(&mut w);
    assert_eq!((ac(&f), m.0.borrow().starts), (None, 1), "{:?}", m.0.borrow().lines);
    let ht = frame::element(&f[28..], frame::E_HT).unwrap();
    assert_eq!(ht[0], 0x2C);
    // Sent away at once: that says nothing of the channel.
    let m = model(AC8265);
    let mut w = World::with(RSN_WPA2, 36, Some(Box::new(Pc::ready(m)))).ac();
    let_in(&mut w);
    w.manage(frame::ASSOC_ANSWER, &OWN, &[0x11, 0, 0, 0, 1, 0xC0]);
    w.run(500);
    w.manage(frame::DEAUTH, &OWN, &[1, 0]);
    w.air.sent.clear();
    assert!(ac(&let_in(&mut w)).is_some());
    // The handshake came with 20 MHz, then nothing for twenty minutes but
    // what the station says to be there and to look around.
    let m = model(AC8265);
    let mut w = World::with(RSN_WPA2, 36, Some(Box::new(Pc::ready(m)))).ac().joined(RSN_WPA2);
    for _ in 0..20 {
        w.st.watch(w.now);
        w.run(60_000);
    }
    assert!(w.st.online());
    assert_eq!((m.0.borrow().starts, m.0.borrow().width), (1, (2, 1)));
}

/// A card that has no place for blocks, one that stops when it is asked for
/// them, and one there is no more asked of: the link goes on as without.
#[test]
fn blocks_that_the_card_refuses() {
    for (which, full, falls) in [(AC8265, true, false), (AC8265, false, true), (AC9260, false, false), (AX200, false, false)] {
        let m = model(which);
        let mut w = World::with(RSN_WPA2, 6, Some(Box::new(Pc::ready(m)))).n().joined(RSN_WPA2);
        w.run(500);
        (m.0.borrow_mut().full, m.0.borrow_mut().falls) = (full, falls);
        if falls {
            assert_eq!(w.air.streams(), 2);
            asks(&mut w, 0, 5, 64);
            w.run(5000);
            assert_eq!((m.0.borrow().starts, w.air.streams()), (2, 1));
            assert!(m.0.borrow().lines.iter().any(|l| l.contains("without blocks")));
            continue;
        }
        assert_eq!(asks(&mut w, 0, 5, 64).unwrap().0, 37);
        for i in 0..50 {
            let f = numbered(&mut w, 0, 5 + i, i);
            w.hear(&f);
        }
        assert_eq!(numbers(&mut w), (0..50).collect::<Vec<_>>());
        goes_through(w, m);
    }
}

/// Intel's own files, when tools/make-wifi-intel.sh got them: each is what
/// it was once unpacked.
#[test]
fn intels_files_unpack() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../build/wifi-intel");
    let Ok(all) = std::fs::read_dir(folder) else { return };
    for f in all.map(|f| f.unwrap().path()).filter(|f| f.extension().is_some_and(|e| e == "ucode")) {
        let name = f.file_name().unwrap().to_str().unwrap();
        let (f, z) = (std::fs::read(&f).unwrap(), std::fs::read(format!("{folder}-packed/{name}.z")).unwrap());
        let mut out = vec![0; f.len()];
        assert_eq!(z[..4], (f.len() as u32).to_le_bytes());
        assert_eq!(crate::image::inflate::zlib(z[4..].iter().copied(), &mut out), Ok(f.len()));
        assert!(out == f, "{name}");
    }
}
