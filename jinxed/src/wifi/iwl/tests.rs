//! The driver against a model of the card: registers, the loader, the rings
//! and the program's messages, each looked at closely; then the station's own
//! tests of joining, through both. And a card that does what it must not.

use super::super::frame::tests::{RSN_WPA2, RSN_WPA3};
use super::super::station::tests::{net, Via, World, AP, OWN, TEXT};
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
    mac: Option<bool>,
    bound: bool,
    station: bool,
    draining: bool,
    queue: Option<(u64, u64, u16)>,
    /// Frames go out, but the card does not say so.
    stuck: bool,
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

impl Model {
    fn new(id: u16, rev: u32, rf: u32) -> Fake {
        let c = chip(id, rev & 0xFFF0 | (rev << 2 & 0xC), rf).unwrap();
        let mut files = HashMap::from([(c.program, program(c.third, 3))]);
        if !c.pnvm.is_empty() {
            files.insert(c.pnvm, radio_data());
        }
        let regs = HashMap::from([(HW_REV, rev), (RF_ID, rf), (0x380, 0x0200_0000), (0x384, 2), (0x388, 0), (0x38C, 0)]);
        Fake(Box::leak(Box::new(RefCell::new(Model {
            id,
            third: c.third,
            regs,
            far: HashMap::new(),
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
            mac: None,
            bound: false,
            station: false,
            draining: false,
            queue: None,
            stuck: false,
            scan: None,
            scans: vec![],
            out: vec![],
            speeds: vec![],
        }))))
    }

    /// Memory the card reaches: only what it was given, and may reach.
    fn mem(&self, at: u64, len: usize) -> &'static mut [u8] {
        assert!(self.master, "the card may not reach the memory");
        assert!(self.pages.iter().any(|p| at >= p.0 && at + len as u64 <= p.0 + p.1 * PAGE), "{at:x} is not the card's");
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
            GP => v & !(1 << 27 | 1) | self.awake() as u32 | (self.switch as u32) << 27,
            0x450 => {
                let at = self.reg(0x448);
                // One is read before the clock runs, as OpenBSD does.
                assert!(at & 0xFF_FFFF == 0x0_3440 || self.awake() && self.reg(GP) & GP_ACCESS != 0, "not kept awake");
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
            INT_MASK => assert_eq!(v, 0),
            RESET => {
                if v & 1 << 7 != 0 {
                    let keep = [HW_REV, RF_ID, 0x380, 0x384, 0x388, 0x38C];
                    self.regs.retain(|k, _| keep.contains(k));
                    (self.alive, self.credit, self.scan, self.queue) = (false, None, None, None);
                    self.waiting.clear();
                    return;
                }
                self.regs.insert(at, v | if v & 1 << 9 != 0 { 1 << 8 } else { 0 });
            }
            0x44C => {
                assert!(self.awake() && self.reg(GP) & GP_ACCESS != 0, "not kept awake");
                let to = self.reg(0x444);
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
        self.deliver(code, 0, 0x80, b);
    }

    fn flush(&mut self) {
        while let Some(credit) = self.credit {
            // It never takes the last ones it was given.
            if self.waiting.is_empty() || (credit + RX_N - self.closed) % RX_N == 0 {
                return;
            }
            let at = self.free + self.closed as u64 * if self.third { 16 } else { 8 };
            let to = if self.third {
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
            self.closed = (self.closed + 1) % RX_N;
            let mut now = self.closed as u16;
            if matches!(self.trick, Trick::Noise(_)) && self.starts == 1 && self.random() % 50 == 0 {
                now = self.random() as u16;
            }
            self.mem(self.status, 2).copy_from_slice(&now.to_le_bytes());
        }
    }

    /// The parts of a descriptor, one after the other.
    fn gather(&self, ring: u64, i: u16) -> (Vec<u8>, usize) {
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
        let (code, len) = (id(all[1] as u16, all[0] as u16), u16::from_le_bytes([all[4], all[5]]) as usize);
        assert_eq!((all[2], all[3], len), (i as u8, 0, all.len() - 8));
        let code = if code >> 8 == 1 { code & 0xFF } else { code };
        let b = &all[8..];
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
        let size = match code {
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
        };
        assert_eq!(len, size, "command {code:x}");
        let mut answer = vec![0; 4];
        let mut then: Option<(u16, Vec<u8>)> = None;
        match code {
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
                answer = vec![0; 20 + 51 * 4];
                answer[16] = 51;
                for i in 0..51 {
                    // 1 to 13 and 36 to 64; asking up to 11 and 48.
                    let f = if i < 13 || (14..22).contains(&i) { 1 } else { 0 } | if i < 11 || (14..18).contains(&i) { 8 } else { 0 };
                    answer[20 + 4 * i] = f;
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
                self.station = true;
                self.draining = word(20) & 1 << 12 != 0;
                answer[0] = 1;
            }
            NO_STATION => {
                assert!(self.station && self.queue.is_none());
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
            FLUSH => assert!(self.draining),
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
        let mut bad = 0;
        if matches!(self.trick, Trick::Noise(_)) && self.starts == 1 {
            if self.random() % 20 == 0 {
                bad = 0x40;
            }
            if self.random() % 20 == 0 {
                answer.truncate(2);
            }
        }
        self.deliver(code | bad << 8, i as u8, 0, &answer);
        if let Some((code, b)) = then {
            self.tell(code, &b);
        }
    }

    fn frames(&mut self, queue: u8, to: u16) {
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
            self.tell(SCAN_DONE, &[0; 16]);
        }
        if matches!(self.trick, Trick::Noise(_)) && self.alive && self.starts == 1 {
            // Messages nobody asked for, of any kind and length.
            let codes = [HEARD, SEND, ALIVE, GUARDED, SCAN_DONE, TOO_HOT + 1, NVM];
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
    fn delay(&self, _: u32) {}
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

const AX200: (u16, u32, u32) = (0x2723, 0x340, 0x10_A000);
const AX201: (u16, u32, u32) = (0xA0F0, 0x351, 0x10_C000);
const AX210: (u16, u32, u32) = (0x2725, 0x420, 0x10_D000);
const AX211: (u16, u32, u32) = (0x51F0, 0x370, 0x10_D000);

fn model((id, rev, rf): (u16, u32, u32)) -> Fake {
    Model::new(id, rev, rf)
}

#[test]
fn starts_and_knows_its_channels() {
    for which in [AX200, AX201, AX210, AX211] {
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
        assert_eq!(m.lines.len(), if m.third { 5 } else { 4 }, "{:?}", m.lines);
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
    assert_eq!(file(0x7E40, 0x440, 0x10_D000), None);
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
    assert!(m.mac.is_none() && m.phy.is_none() && m.queue.is_none() && !m.station);
    assert_eq!(m.starts, 1, "{:?}", m.lines);
}

#[test]
fn wpa2_through_the_card() {
    for (which, on) in [(AX200, 6), (AX201, 36), (AX210, 40), (AX211, 11)] {
        let m = model(which);
        let w = World::with(RSN_WPA2, on, Some(Box::new(Pc::ready(m)))).joined(RSN_WPA2);
        let slow = if on < 14 { (3, 1 << 14) } else { (3, 1 << 14 | 1 << 8) };
        assert!(m.0.borrow().speeds.iter().take(2).all(|s| *s == slow));
        goes_through(w, m);
    }
}

#[test]
fn wpa3_through_the_card() {
    for (which, on) in [(AX201, 11), (AX210, 36)] {
        let m = model(which);
        goes_through(World::with(RSN_WPA3, on, Some(Box::new(Pc::ready(m)))).joined3(), m);
    }
}

#[test]
fn asks_only_where_it_may() {
    let m = model(AX200);
    let mut w = World::with(RSN_WPA2, 52, Some(Box::new(Pc::ready(m))));
    w.known.put(super::super::known::Network { hidden: true, ..net("password") });
    w.run(6000);
    let m = m.0.borrow();
    let of = |c: u8| m.scans.iter().find(|s| s.0 == c).unwrap();
    assert_eq!((of(1).1, &of(1).2[..]), (false, &[b"home".to_vec()][..]));
    assert_eq!((of(13).1, of(13).2.len()), (true, 0));
    assert_eq!((of(52).1, of(52).2.len()), (true, 0));
    // The question is one: a head, no name, and the speeds.
    let (_, b) = m.commands.iter().find(|c| c.0 == SCAN).unwrap();
    let q = &b[616..];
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
    for trick in [Trick::Dies(3), Trick::Silent(6), Trick::Dies(12)] {
        let m = model(AX201);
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
    for seed in 1..40 {
        let m = model(if seed % 2 == 0 { AX200 } else { AX211 });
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
