//! The driver against a model of the chip: its registers, its loader and its
//! program's commands, each looked at closely, on both kinds of wires; then
//! the station's own tests of joining, through both. And a chip that does
//! what it must not. Names and numbers are those of Linux' mt76.

use super::super::frame::tests::{RSN_WPA2, RSN_WPA3};
use super::super::frame::Head;
use super::super::known;
use super::super::station::tests::{net, Via, World, AP, OWN as MAC, TEXT};
use super::super::station::Radio;
use super::pci::tests as pcie;
use super::*;
use std::boxed::Box;
use std::cell::RefCell as Shared;
use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::string::String;
use std::task::{Context, Waker};
use std::vec::Vec;
use std::{format, vec};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Trick {
    None,
    /// Registers, lengths and answers are nonsense.
    Noise,
    /// Its program breaks down at the n-th command.
    Dies(usize),
    /// It never answers it.
    Silent(usize),
    /// It says no to it.
    Refuses(usize),
    /// Registers are all ones.
    Gone,
    /// Frames do not go out.
    Stuck,
}

/// What `Model` was told of the access point.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub mac: [u8; 6],
    pub state: u8,
    pub aid: u16,
    pub legacy: u16,
    pub ht: bool,
}

pub struct Model {
    pub usb: bool,
    pub model: super::Model,
    /// By the chip's own addresses.
    pub regs: HashMap<u32, u32>,
    pub trick: Trick,
    pub seed: u64,
    pub now: u64,
    pub files: HashMap<&'static str, Vec<u8>>,
    /// Being loaded: where, how much is missing.
    target: Option<(u32, usize)>,
    loaded: Vec<(u32, Vec<u8>)>,
    locked: bool,
    patched: bool,
    pub runs: bool,
    pub power: bool,
    pub starts: usize,
    pub commands: Vec<(Cmd, Vec<u8>)>,
    seq: u8,
    /// What the chip says next: events, frames.
    pub says: VecDeque<Vec<u8>>,
    /// What went out into the air, each with its descriptor.
    pub air: Vec<(Vec<u32>, Vec<u8>)>,
    channel: u8,
    pub scan: Option<(u8, u8, u64)>,
    pub scans: Vec<(u8, bool, Vec<Vec<u8>>, Vec<u8>)>,
    pub device: bool,
    /// Bound to an access point, and that is to be reached.
    pub network: Option<[u8; 6]>,
    pub entry: Option<Entry>,
    pub own: Option<[u8; 6]>,
}

pub fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(b[at..at + 2].try_into().unwrap())
}

pub fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

/// The parts of a command: kind, and all of each.
fn tlvs(mut b: &[u8]) -> Vec<(u16, Vec<u8>)> {
    let mut list = vec![];
    while !b.is_empty() {
        let n = u16_at(b, 2) as usize;
        assert!(n >= 4 && n % 4 == 0);
        list.push((u16_at(b, 0), b[..n].to_vec()));
        b = &b[n..];
    }
    list
}

/// Two pieces of a patch, as `mt76_connac2_patch_hdr` and `_sec` have them.
fn patch() -> Vec<u8> {
    let mut b = vec![0; 96 + 2 * 64];
    b[44..48].copy_from_slice(&2u32.to_be_bytes());
    for (i, (to, len, lock)) in [(0x90_0000u32, 5000u32, 0u32), (0x20_0000, 100, 0x0100_0003)].into_iter().enumerate() {
        let from = b.len() as u32;
        for (j, v) in [0x4_0002, from, len, to, len, lock].into_iter().enumerate() {
            b[96 + 64 * i + 4 * j..][..4].copy_from_slice(&v.to_be_bytes());
        }
        b.extend((0..len).map(|x| (x * 7 + to) as u8));
    }
    b
}

/// A program: `mt76_connac2_fw_region`s, then the trailer.
fn program() -> Vec<u8> {
    let list = [(0x91_5000u32, 9000u32, 0x20u8), (0x201_5C00, 2032, 0x15), (0, 333, 0x40), (0x40_4400, 1, 0)];
    let mut b: Vec<u8> = list.iter().flat_map(|(to, len, _)| (0..*len).map(move |x| (x * 13 + to) as u8)).collect();
    for (to, len, what) in list {
        let mut r = [0; 40];
        r[16..20].copy_from_slice(&to.to_le_bytes());
        r[20..24].copy_from_slice(&len.to_le_bytes());
        r[24] = what;
        b.extend(r);
    }
    let mut t = [0; 36];
    t[2] = list.len() as u8;
    t[17..31].copy_from_slice(b"20241106151045");
    b.extend(t);
    b
}

/// An event: `mt76_connac2_mcu_rxd` before its text.
pub fn event(eid: u8, ext: u8, seq: u8, option: u8, text: &[u8]) -> Vec<u8> {
    let mut b = vec![0; 36];
    b.extend(text);
    let len = b.len() as u32;
    b[..4].copy_from_slice(&(len | 7 << 27).to_le_bytes());
    b[24..26].copy_from_slice(&(len as u16 - 24).to_le_bytes());
    (b[28], b[29], b[30], b[32]) = (eid, seq, option, ext);
    b
}

/// A frame as it comes: descriptor, the groups 1 to 5 of `groups`, two bytes
/// if `odd`, and the frame.
pub fn rx(f: &[u8], channel: u8, groups: u32, odd: bool, rcpi: [u8; 2]) -> Vec<u8> {
    let mut b = vec![0; 24];
    let has = |n: u32| groups & 1 << (n - 1) != 0;
    b.extend(vec![0xEE; 16 * has(4) as usize + 16 * has(1) as usize + 8 * has(2) as usize]);
    if has(3) {
        let says = [rcpi[0], rcpi[1], 0xFF, 0xFF];
        b.extend([0xEE; 4]);
        b.extend(if has(5) { [0xEE; 4] } else { says });
        if has(5) {
            // Six words, then those with MT_PRXV_RCPI0 and its like: twelve.
            b.extend([0xEE; 24]);
            b.extend(says);
            b.extend([0xEE; 44]);
        }
    } else if has(5) {
        b.extend([0xEE; 72]);
    }
    b.extend(vec![0; 2 * odd as usize]);
    b.extend(f);
    let head = [b.len() as u32 | 2 << 27, groups << 11, (odd as u32) << 14, (channel as u32) << 8, 0, 0];
    head.iter().enumerate().for_each(|(i, v)| b[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes()));
    b
}

const MCU_FW_READY: u32 = 0x7C06_00F0;

impl Model {
    pub fn new(model: super::Model, usb: bool) -> &'static Shared<Model> {
        let (a, z) = load::files(model);
        let regs = [
            (0x7001_0200, if model == super::Model::Mt7922 { 0x7922 } else { 0x7961 }),
            (0x7001_0204, 0x8A10),
            (0x7001_0020, 0),
            // Left by who had it before: asleep, and the rings going.
            (0x7C06_0010, 4),
            (0x1806_0010, 1),
            (0x1800_0140, 0x11),
            (0xD_4208, 0x1010_B855),
        ];
        let m = Model {
            usb,
            model,
            regs: regs.into(),
            trick: Trick::None,
            seed: 1,
            now: 0,
            files: [(a, patch()), (z, program())].into(),
            target: None,
            loaded: vec![],
            locked: false,
            patched: false,
            runs: false,
            power: false,
            starts: 0,
            commands: vec![],
            seq: 0,
            says: VecDeque::new(),
            air: vec![],
            channel: 0,
            scan: None,
            scans: vec![],
            device: false,
            network: None,
            entry: None,
            own: None,
        };
        Box::leak(Box::new(Shared::new(m)))
    }

    pub fn random(&mut self) -> u64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        self.seed
    }

    pub fn strict(&self) -> bool {
        self.trick != Trick::Noise
    }

    /// One name for what has two.
    fn plain(at: u32) -> u32 {
        if (0x7C02_0000..0x7C03_0000).contains(&at) { at - 0x7C02_0000 + 0xD_0000 } else { at }
    }

    fn awake(&self) -> bool {
        self.usb || self.regs[&0x7C06_0010] & 4 == 0
    }

    pub fn read(&mut self, at: u32) -> u32 {
        let noise = self.random();
        match self.trick {
            Trick::Gone => return !0,
            Trick::Noise if noise % 40 == 0 => return (noise >> 32) as u32,
            _ => {}
        }
        let at = Self::plain(at);
        assert!(at == 0x7C06_0010 || self.awake(), "{at:x} is read while it sleeps");
        match at {
            // MT_TOP_MISC2_FW_PWR_ON: on PCI Express a reset leaves it.
            MCU_FW_READY => (!self.usb || self.power || self.runs) as u32 | (self.runs as u32) << 1,
            _ => *self.regs.get(&at).unwrap_or(&0),
        }
    }

    pub fn write(&mut self, at: u32, v: u32) {
        let at = Self::plain(at);
        let mut v = v;
        match at {
            // SET_OWN, CLR_OWN: OWN_SYNC follows.
            0x7C06_0010 => v = if v & 1 != 0 { 4 } else { 0 },
            _ => assert!(self.awake(), "{at:x} is written while it sleeps"),
        }
        match at {
            0x1800_0140 if v & 1 == 0 => {
                self.reset();
                v = 0;
            }
            0x1800_0140 => v |= 0x10,
            // The driver has it.
            0x1806_0010 => v = if v & 2 != 0 { 0 } else { 1 },
            // MT_WTBL_UPDATE: one of 20.
            0x820D_4230 => {
                assert!(v & 0x3FF < 20 && v & 1 << 12 != 0);
                v &= !(1 << 31);
            }
            0x7000_2600 if v & 1 != 0 => self.reset(),
            0x7400_0A24 => drop(self.regs.insert(0x7400_0A20, 1 << 22)),
            _ => {}
        }
        self.regs.insert(at, v);
    }

    fn reset(&mut self) {
        (self.runs, self.power, self.patched, self.locked, self.device) = (false, false, false, false, false);
        (self.target, self.network, self.entry, self.own, self.scan) = (None, None, None, None, None);
        self.loaded.clear();
        self.says.clear();
        self.seq = 0;
    }

    /// A piece of the program: FW_SCATTER.
    pub fn piece(&mut self, b: &[u8]) {
        if !self.strict() {
            return;
        }
        let (_, left) = self.target.as_mut().expect("nobody waits for it");
        *left = left.checked_sub(b.len()).expect("more than was said");
        self.loaded.last_mut().unwrap().1.extend(b);
        if *left == 0 {
            self.target = None;
        }
    }

    /// Whether all of it is where it belongs.
    fn whole(&self) -> bool {
        let (f, z) = (&self.files[load::files(self.model).0], &self.files[load::files(self.model).1]);
        let list: [(u32, &[u8]); 5] = [
            (0x90_0000, &f[224..5224]),
            (0x20_0000, &f[5224..5324]),
            (0x91_5000, &z[..9000]),
            (0x201_5C00, &z[9000..11032]),
            (0x40_4400, &z[11365..11366]),
        ];
        self.loaded.len() == 5 && self.loaded.iter().zip(list).all(|(a, b)| a.0 == b.0 && a.1 == b.1)
    }

    /// A command: `mt76_connac2_mcu_txd` or its shorter kind, and its text.
    pub fn command(&mut self, b: &[u8]) {
        let n = self.commands.len();
        if self.trick == Trick::Noise {
            return self.nonsense();
        }
        // The queue of the MCU, which it is told as a command.
        assert_eq!(u32_at(b, 0), b.len() as u32 | 2 << 23 | 0x20 << 25);
        assert_eq!(u32_at(b, 4), 1 << 31 | 1 << 16);
        assert!(b[8..32].iter().all(|v| *v == 0));
        assert_eq!((u16_at(b, 32) as usize, b[37]), (b.len() - 32, 0xA0));
        let seq = b[39];
        assert_eq!(seq, self.seq % 15 + 1);
        self.seq = seq;
        // Only UNI has its own kind of head: which has 0 where the other has
        // the port, 0x8000.
        let (cmd, text) = if u16_at(b, 34) == 0x8000 {
            let cmd = match (b[36], b[38], b[41], b[43]) {
                (0xED, 1, ext, 1) => Cmd::Ext(ext),
                (c, 3, 0, 0) => Cmd::Plain(c),
                (c, 1, 0, 0) => Cmd::Set(c),
                other => panic!("{other:?}"),
            };
            (cmd, &b[64..])
        } else {
            assert_eq!((b[38], b[43]), (0, 7));
            (Cmd::Uni(b[34]), &b[48..])
        };
        self.commands.push((cmd, text.to_vec()));
        match self.trick {
            Trick::Dies(k) if k == n => return self.says.push_back(event(0xF0, 0, 0, 0, &[0; 40])),
            Trick::Silent(k) if k == n => return,
            Trick::Refuses(k) if k <= n && matches!(cmd, Cmd::Uni(_)) => {
                let Cmd::Uni(c) = cmd else { unreachable!() };
                return self.says.push_back(event(0, 0, seq, 0, &[c, 0, 0, 0, 1, 0, 0, 0]));
            }
            _ => {}
        }
        // Of itself, in between: not an answer.
        self.says.push_back(event(0x07, 0, 0, 4, &[0; 20]));
        assert_eq!(self.runs, !matches!(cmd, Cmd::Plain(_)), "{cmd:?}");
        match cmd {
            Cmd::Plain(c) => self.loader(c, seq, text),
            // MCU_CE_CMD(GET_NIC_CAPAB): no MCU_CE_QUERY.
            Cmd::Set(0x8A) => {
                let tlv = |kind: u32, b: &[u8]| [&kind.to_le_bytes()[..], &(b.len() as u32).to_le_bytes(), b].concat();
                // ht, vht, 5 GHz, width, nss, ..., both bands.
                let phy = tlv(8, &[1, 1, 1, 2, 2, 0, 1, 1, 1, 1, 3, 1, 0, 0]);
                self.says.push_back(event(0x8A, 0, seq, 0, &[&[3, 0, 0, 0][..], &tlv(2, &[9; 12]), &tlv(7, &MAC), &phy].concat()));
            }
            Cmd::Ext(c) => {
                self.ext(c, text);
                self.says.push_back(event(0xED, c, seq, 0, &[0; 8]));
            }
            Cmd::Set(c) => self.set(c, text),
            Cmd::Uni(c) => {
                self.uni(c, text);
                // An older one's, late; then this one's.
                self.says.push_back(event(0, 0, seq, 0, &[c + 1, 0, 0, 0, 0, 0, 0, 0]));
                self.says.push_back(event(0, 0, seq, 0, &[c, 0, 0, 0, 0, 0, 0, 0]));
            }
        }
    }

    fn loader(&mut self, c: u8, seq: u8, b: &[u8]) {
        assert!(self.target.is_none(), "all of a piece first");
        // The result is where another event has its second kind.
        let mut result = 0;
        match c {
            // PATCH_SEM_CONTROL: get, release.
            0x10 => {
                let get = u32_at(b, 0) == 1;
                assert_eq!(self.locked, !get);
                self.locked = get;
                result = if !get { 3 } else if self.patched { 1 } else { 2 };
            }
            // PATCH_START_REQ is for these two, TARGET_ADDRESS_LEN_REQ for
            // the others.
            0x05 | 0x01 => {
                let (to, len, mode) = (u32_at(b, 0), u32_at(b, 4), u32_at(b, 8));
                assert_eq!((c == 5, b.len()), (to == 0x90_0000 || to == 0x20_0000, 12));
                // NEED_RSP; ENCRYPT and RESET_SEC_IV, KEY_IDX, ENCRY_MODE_SEL.
                let how = match to {
                    0x20_0000 => 1 << 31 | 1 << 3 | 3 << 1 | 1,
                    0x201_5C00 => 1 << 31 | 1 << 6 | 1 << 3 | 2 << 1 | 1,
                    _ => 1 << 31,
                };
                assert_eq!(mode, how, "{to:x}");
                self.target = Some((to, len as usize));
                self.loaded.push((to, vec![]));
            }
            // PATCH_FINISH_REQ
            0x07 => self.patched = true,
            // FW_START_REQ: from there on.
            0x02 => {
                assert_eq!((u32_at(b, 0), u32_at(b, 4)), (1, 0x91_5000));
                assert!(self.patched && !self.locked && self.whole());
                assert!(!self.usb || self.regs[&0x7400_0008] & 8 != 0);
                self.runs = true;
                self.starts += 1;
            }
            _ => panic!("{c:x}"),
        }
        self.says.push_back(event(c, result, seq, 0, &[0; 4]));
    }

    fn ext(&mut self, c: u8, b: &[u8]) {
        match c {
            0x21 => assert_eq!(b, [0, 1, 0, 0]),
            0x3E => assert_eq!((b[0], b[1], u32_at(b, 4), u32_at(b, 8)), (1, 0, 0x92B, 2)),
            0x46 => assert_eq!(b, [1, 0, 0, 0]),
            0x05 => assert!(!self.usb && matches!(b, [1 | 2, 0, 0, 0])),
            // CHANNEL_SWITCH and SET_RX_PATH: control, center, 20 MHz,
            // streams, and the receivers as a number or a mask.
            0x08 | 0x4E => {
                assert_eq!((b.len(), b[0], b[2], b[3], b[4]), (76, b[1], 0, 2, if c == 8 { 2 } else { 3 }));
                assert_eq!(b[5], if (52..=144).contains(&b[0]) { 5 } else { 0 });
                assert_eq!(b[10], (b[0] > 14) as u8);
                self.channel = b[0];
            }
            _ => panic!("{c:x}"),
        }
    }

    fn set(&mut self, c: u8, b: &[u8]) {
        match c {
            0x1D => assert_eq!((b.len(), &b[..10]), (44, &[15, 0, 0xFF, 3, 0, 0, 3, 0, 0, 0][..])),
            // mt7921_mcu_set_rxfilter: MT7921_FILTER_ENABLE
            0x0A => assert_eq!((b.len(), b[4], u32_at(b, 8), u32_at(b, 12)), (68, 1, 1 << 31, 0)),
            0xCA => assert!(b.len() == 328 && b[8..].starts_with(b"KeepFullPwr 1\0")),
            0x0F => {
                assert_eq!((b[4], b[5], b[6], b[8], b[9], b[10]), (0, 3, 3, 13, 25, 0));
                assert_eq!(b.len(), 12 + 8 * 38);
                let of = |n: u16| b[12..].chunks(8).find(|c| u16_at(c, 0) == n).map(|c| u32_at(c, 4)).unwrap();
                // NO_IR, RADAR
                assert_eq!((of(1), of(12), of(36), of(100), of(149)), (0, 2, 2, 10, 2));
            }
            // SET_RATE_TX_POWER: a head, then 162 bytes for each channel.
            0x5D => assert_eq!(b.len(), 44 + b[4] as usize * 162),
            0xC5 => assert_eq!(b, [1, 0, 0, 0]),
            // CANCEL_HW_SCAN
            0x1B => assert!(b.len() == 4 && self.scan.take().is_some_and(|s| s.0 == b[0])),
            0x03 => {
                assert!(self.scan.is_none(), "one at a time");
                // struct mt76_connac_hw_scan_req, by its offsets.
                assert_eq!(b.len(), 1186);
                assert_eq!((b[1], b[6], b[7], b[158], b[159]), (0, 0x20, 1, 4, 1));
                let (band, channel, active) = (b[160], b[161], b[2] == 1);
                assert_eq!(band, 1 + (channel > 14) as u8);
                assert_eq!(b[5], if active { 2 } else { 0 });
                let names: Vec<_> = b[8..152].chunks(36).take(b[4] as usize).map(|s| s[4..4 + u32_at(s, 0) as usize].to_vec()).collect();
                assert_eq!(b[3], if names.is_empty() { 1 } else { 4 });
                let dwell = u16_at(b, 154);
                assert_eq!((u16_at(b, 156), u16_at(b, 828)), (dwell, dwell));
                assert_eq!((b[826], b[827], &b[1110..1116]), (0, 0, &[0xFF; 6][..]));
                let more = b[226..][..u16_at(b, 224) as usize].to_vec();
                self.scans.push((channel, active, names, more));
                self.scan = Some((b[0], channel, self.now + dwell as u64 + 20));
            }
            _ => panic!("{c:x}"),
        }
    }

    fn uni(&mut self, c: u8, b: &[u8]) {
        match c {
            // DEV_INFO_ACTIVE
            1 => {
                assert_eq!((&b[..4], u32_at(b, 4), &b[8..10], &b[10..]), (&[0; 4][..], 12 << 16, &[1, 0][..], &MAC[..]));
                self.device = true;
            }
            2 => {
                assert!(self.device);
                for (tag, t) in tlvs(&b[4..]) {
                    match (tag, t.len()) {
                        // struct mt76_connac_bss_basic_tlv: STATION_INFRA.
                        (0, 32) => {
                            assert_eq!((t[4], u32_at(&t, 8), u16_at(&t, 20), u16_at(&t, 26)), (1, 0x1_0001, 19, 19));
                            if self.channel != 0 && t[12] == 0 {
                                assert_eq!((u16_at(&t, 22), t[24]), (100, 1));
                                assert_eq!((t[25], u16_at(&t, 28)), if self.channel > 14 { (0x11, 0x18) } else { (0x0E, 0x13) });
                            }
                            self.network = (t[12] == 0).then(|| t[14..20].try_into().unwrap());
                        }
                        (15, 8) => {}
                        // struct rlm_tlv: rx_streams is a mask, band an nl80211_band.
                        (2, 16) => assert_eq!(t[4..14], [self.channel, self.channel, 0, 0, 2, 3, 1, 0, 0, (self.channel > 14) as u8]),
                        other => panic!("{other:?}"),
                    }
                }
            }
            3 => {
                let (n, id) = (u16_at(b, 2) as usize, b[1]);
                assert_eq!((b[0], b[4]), (0, 1));
                let list = tlvs(&b[8..]);
                assert_eq!(list.len(), n);
                let wtbl = &list.last().unwrap().1;
                // WTBL_RESET_AND_SET of the same.
                assert_eq!((list.last().unwrap().0, wtbl[4], wtbl[5]), (13, id, 1));
                let inner = tlvs(&wtbl[12..]);
                assert_eq!(inner.len(), u16_at(wtbl, 6) as usize);
                let get = |k: u16| list.iter().find(|t| t.0 == k).map(|t| &t.1[..]);
                let of = |k: u16| inner.iter().find(|t| t.0 == k).map(|t| &t.1[..]);
                if id == 19 {
                    assert_eq!((n, b[5]), (1, 0xE));
                    self.own = Some(of(0).unwrap()[4..10].try_into().unwrap());
                } else {
                    let basic = get(0).unwrap();
                    // CONNECTION_INFRA_AP
                    assert_eq!((id, b[5], u32_at(basic, 4)), (1, 0, 0x1_0002));
                    if basic[8] == 0 {
                        assert!(inner.is_empty() && self.entry.take().is_some());
                        return;
                    }
                    let state = get(7).unwrap()[8];
                    // EXTRA_INFO_NEW until it took us.
                    assert_eq!((basic[8], u16_at(basic, 18)), (2, if state == 0 { 3 } else { 1 }));
                    let ht = get(9).is_some();
                    let kind = if self.channel > 14 { 8 } else { 3 };
                    assert_eq!(get(0x15).unwrap()[6], kind | (ht as u8) << 4);
                    // bss_conf.basic_rates: 1 to 11 Mbit/s as its beacon says; at 5 GHz it marks none.
                    assert_eq!(u16_at(get(0x15).unwrap(), 4), if self.channel > 14 { 1 } else { 0xF });
                    assert_eq!((of(0).unwrap()[10], of(13).is_some(), of(2).is_some()), (0, true, ht));
                    self.entry = Some(Entry { mac: basic[12..18].try_into().unwrap(), state, aid: u16_at(basic, 10), legacy: u16_at(get(1).unwrap(), 4), ht });
                }
                assert_eq!(of(1).unwrap()[4..8], [0, 1, 1, 1]);
                // Heads stay as they are: RX not changed.
                assert_eq!(of(6).unwrap()[4..7], [1, 0, 1]);
            }
            _ => panic!("{c:x}"),
        }
    }

    /// A frame with what stands before it.
    pub fn frame(&mut self, d: &[u32], f: &[u8]) {
        if !self.strict() {
            return;
        }
        assert!(self.runs && self.scan.is_none(), "it listens elsewhere");
        let head = if f[0] & 0x8C == 0x88 { 26 } else { 24 };
        let (kind, sub) = (f[0] as u32 >> 2 & 3, f[0] as u32 >> 4);
        let before = if self.usb { 64 } else { 32 };
        assert_eq!(d[0] & 0xFFFF, f.len() as u32 + before);
        assert_eq!((d[0] >> 23 & 3, d[0] >> 25), (self.usb as u32, if kind == 2 { 1 } else { 0x10 }));
        // LONG_FORMAT, 802.11, how long its head is.
        assert_eq!((d[1] >> 31, d[1] >> 16 & 3, d[1] >> 11 & 31, d[1] >> 24 & 63), (1, 2, head / 2, 0));
        assert_eq!(d[1] & 0x3FF, if f[4..10] == AP { 1 } else { 19 });
        assert_eq!(d[2] & 0x3F, kind << 4 | sub);
        assert_eq!(d[2] >> 10 & 1, (f[4] & 1) as u32);
        // The chip is not to encrypt: that was done.
        assert_eq!(d[3] & 2, 0);
        if d[2] >> 31 != 0 {
            // MT_TX_RATE: 1 Mbit/s, or 6 as OFDM has it (0xB).
            assert_eq!(d[6] >> 16 & 0x3FFF, if self.channel > 14 { 0x4B } else { 0 });
        } else {
            assert_eq!(kind, 2);
        }
        let told = if self.usb { d[8] & 0x3F } else { d[7] >> 20 << 4 | d[7] >> 16 & 15 };
        assert_eq!(told, kind << 4 | sub);
        assert!(self.entry.is_some());
        self.air.push((d.to_vec(), f.to_vec()));
    }

    fn nonsense(&mut self) {
        let seq = self.random();
        let mut b: Vec<u8> = (0..self.random() % 300).map(|_| self.random() as u8).collect();
        b.resize(b.len().max(44), 0);
        let len = if self.random() % 4 == 0 { self.random() as u32 & 0xFFFF } else { b.len() as u32 };
        b[..4].copy_from_slice(&(len | 7 << 27 | (seq as u32 & 1) << 16).to_le_bytes());
        // Often one that is waited for.
        b[29] = (seq >> 8) as u8 % 16;
        b[30] &= 1;
        if self.random() % 2 == 0 {
            b[32] = (self.random() % 4) as u8;
            b[36..44].copy_from_slice(&[(self.random() % 4) as u8, 0, 0, 0, 0, 0, 0, 0]);
        }
        if self.random() % 8 == 0 {
            self.runs = true;
        }
        self.says.push_back(b);
    }

    pub fn hear(&mut self, f: &[u8], channel: u8) {
        if self.trick == Trick::Noise && self.random() % 3 == 0 {
            let mut b: Vec<u8> = (0..self.random() % 200).map(|_| self.random() as u8).collect();
            b.resize(b.len().max(4), 0);
            let len = b.len() as u32;
            b[..4].copy_from_slice(&(len | (self.random() as u32 % 9) << 27).to_le_bytes());
            self.says.push_back(b);
        }
        let on = self.scan.map_or(self.channel, |s| s.1);
        if self.runs && on == channel && self.device {
            let groups = [0, 0b100, 0b111, 0b11111][self.random() as usize % 4];
            let odd = self.random() % 2 == 0;
            self.says.push_back(rx(f, channel, groups, odd, [120, 90]));
        }
    }

    pub fn tick(&mut self, now: u64) {
        self.now = now;
        if let Some((seq, _, _)) = self.scan.filter(|s| s.2 <= now) {
            self.scan = None;
            self.says.push_back(event(0x0D, 0, 0, 0, &[seq, 0, 0, 0]));
        }
    }
}

/// How the bytes go between driver and model.
enum Way {
    Pci(pcie::Pc),
    Usb,
}

pub struct Pc {
    pub m: &'static Shared<Model>,
    pub bus: &'static Bus,
    way: Way,
    life: Pin<Box<dyn Future<Output = ()>>>,
    over: bool,
    op: Option<(Op, Vec<u8>, u64)>,
    now: u64,
    b: Vec<u8>,
}

impl Pc {
    pub fn new(m: &'static Shared<Model>) -> Pc {
        let (model, usb) = (m.borrow().model, m.borrow().usb);
        let bus: &'static Bus = Box::leak(Box::new(Bus::new(model, if usb { Wires::Usb } else { Wires::Pci })));
        let way = if usb { Way::Usb } else { Way::Pci(pcie::Pc::new(m)) };
        Pc { m, bus, way, life: Box::pin(run(bus)), over: false, op: None, now: 0, b: vec![0; 4096] }
    }

    /// As the driver does it, once it runs again.
    fn again(&mut self) {
        let now = self.now;
        let (m, card) = (self.m, core::mem::replace(&mut self.way, Way::Usb));
        *self = Pc { way: card, now, ..Pc::new(m) };
    }

    fn serve(&mut self) {
        for _ in 0..200 {
            if !self.over {
                self.over = self.life.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_ready();
            }
            if self.op.is_none() {
                self.b.resize(CHUNK, 0);
                let Some(op) = self.bus.take(&mut self.b) else { continue };
                self.op = Some((op, self.b[..if let Op::Send(_, n) = op { n } else { 0 }].to_vec(), self.now));
            }
            let Some((op, b, _)) = self.op.take() else { continue };
            match op {
                Op::Length(name) => {
                    let len = self.m.borrow().files.get(name).map(|f| (f.len() as u32).to_le_bytes());
                    self.bus.done(Some(len.as_ref().map_or(&[], |l| &l[..])));
                }
                Op::File(name, at) => {
                    let m = self.m.borrow();
                    let f = m.files[name].get(at as usize..).unwrap_or(&[]);
                    self.bus.done(Some(&f[..f.len().min(CHUNK)]));
                }
                Op::Wait(us) => {
                    assert!(us <= 1000);
                    self.bus.done(Some(&[]));
                }
                _ => match &self.way {
                    Way::Pci(pc) => pc.card.serve(self.bus, op, &b),
                    Way::Usb => self.usb(op, &b),
                },
            }
        }
    }

    /// The requests of USB, as the chip takes them.
    fn usb(&self, op: Op, b: &[u8]) {
        let mut m = self.m.borrow_mut();
        let at = |(way, request, value, index): (u8, u8, u16, u16), write: bool| {
            let reg = (value as u32) << 16 | index as u32;
            // MT_USB_TYPE_UHW_VENDOR for four of them.
            let own = matches!(reg, 0x7000_2600 | 0x7400_0A20 | 0x7400_0A24 | 0x7401_1890);
            let is = if own { (0x5E, 1 + write as u8) } else { (0x5F, if write { 0x66 } else { 0x63 }) };
            assert_eq!((way, request), (is.0 | if write { 0 } else { 0x80 }, is.1), "{reg:x}");
            reg
        };
        match op {
            Op::Read(reg) => {
                let v = m.read(at(usb::request(reg, false), false));
                self.bus.done(Some(&v.to_le_bytes()));
            }
            Op::Write(reg, v) => {
                m.write(at(usb::request(reg, true), true), v);
                self.bus.done(Some(&[]));
            }
            Op::Power => {
                assert_eq!(usb::POWER, (0x5F, 4, 0, 1));
                m.power = true;
                self.bus.done(Some(&[]));
            }
            Op::Send(pipe, _) => {
                let mut to = [0; CHUNK + usb::AROUND];
                let n = usb::pack(None, b, &mut to).unwrap();
                let b = unpack(&to[..n]);
                if pipe == Pipe::Program { m.piece(b) } else { m.command(b) }
                self.bus.done(Some(&[1]));
            }
            other => panic!("{other:?}"),
        }
    }

    pub fn step(&mut self, ms: u64) -> Vec<(Vec<u8>, i8, u8)> {
        let mut heard = vec![];
        for _ in 0..ms / 10 {
            self.now += 10;
            self.bus.set_now(self.now);
            self.m.borrow_mut().tick(self.now);
            let mut f = |b: &mut [u8], s, c| heard.push((b.to_vec(), s, c));
            for _ in 0..2 {
                match &mut self.way {
                    Way::Pci(pc) => {
                        pc.deliver();
                        if self.bus.good() {
                            if !pc.card.heard(self.now, |b| self.bus.heard(b, &mut f)) {
                                self.bus.fail("frames do not go out any more");
                            }
                            if pc.card.bad.get() {
                                self.bus.fail("its rings are out of order");
                            }
                        }
                    }
                    Way::Usb => {
                        let says = core::mem::take(&mut self.m.borrow_mut().says);
                        says.into_iter().for_each(|mut b| self.bus.heard(&mut b, &mut f));
                    }
                }
                self.serve();
            }
        }
        heard
    }

    pub fn ready(m: &'static Shared<Model>) -> Pc {
        let mut pc = Pc::new(m);
        pc.step(3000);
        assert_eq!(pc.bus.mac(), Some(MAC), "{}", pc.report());
        pc
    }

    fn report(&self) -> String {
        let mut s = format!("{:?}: ", self.bus.fault());
        self.bus.report(&mut s);
        s
    }
}

/// What is in a transfer: its length, then it, whole words, and one more.
fn unpack(b: &[u8]) -> &[u8] {
    let len = u16_at(b, 0) as usize;
    assert_eq!(u16_at(b, 2), 0);
    assert_eq!(b.len(), (4 + len).next_multiple_of(4) + 4);
    assert!(b[4 + len..].iter().all(|v| *v == 0));
    &b[4..4 + len]
}

impl Radio for Pc {
    fn tune(&mut self, channel: u8, peer: Option<Peer>) {
        self.bus.tune(channel, peer)
    }
    fn ready(&self) -> bool {
        self.bus.ready()
    }
    fn send(&mut self, f: &[u8], data: bool) -> bool {
        let Some(d) = self.bus.describe(f, data) else { return false };
        match &self.way {
            Way::Pci(pc) => pc.card.send(&d, f, self.now),
            Way::Usb => {
                let mut to = [0; 2048];
                let n = usb::pack(Some(&d), f, &mut to).unwrap();
                let b = unpack(&to[..n]);
                let d: Vec<u32> = b[..64].chunks(4).map(|v| u32_at(v, 0)).collect();
                self.m.borrow_mut().frame(&d, &b[64..]);
                true
            }
        }
    }
    fn has_room(&self) -> bool {
        self.bus.has_room() && if let Way::Pci(pc) = &self.way { pc.card.has_room() } else { true }
    }
    fn strong(&self) -> bool {
        true
    }
    fn random(&mut self, out: &mut [u8]) {
        out.iter_mut().for_each(|b| *b = self.m.borrow_mut().random() as u8);
    }
    fn after(&self, channel: u8) -> Option<u8> {
        self.bus.after(channel)
    }
    fn asks(&self, channel: u8) -> bool {
        self.bus.asks(channel)
    }
    fn leave(&mut self) {
        self.bus.leave()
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
        // The descriptors stay for the test.
        let mut m = self.m.borrow_mut();
        let new: Vec<_> = m.air.iter().filter(|a| a.0.len() != 1).map(|a| a.1.clone()).collect();
        let slow = m.air.iter().filter(|a| a.0.len() != 1).last().map(|a| a.0[2] >> 31);
        m.air.clear();
        if let Some(slow) = slow {
            m.regs.insert(0xFFFF_FFFF, slow);
        }
        new
    }
}

const ALL: [(super::Model, bool); 4] = [(super::Model::Mt7921, false), (super::Model::Mt7922, false), (super::Model::Mt7920, false), (super::Model::Mt7921, true)];

#[test]
fn starts_and_knows_its_channels() {
    for (model, usb) in ALL {
        let m = Model::new(model, usb);
        if model == super::Model::Mt7920 {
            // One that says 7961, and that it is the smaller.
            m.borrow_mut().model = super::Model::Mt7921;
            m.borrow_mut().regs.insert(0x7001_0020, 0x80);
        }
        let mut pc = Pc::new(m);
        m.borrow_mut().model = model;
        pc.step(3000);
        assert_eq!(pc.bus.mac(), Some(MAC), "{}", pc.report());
        assert_eq!(pc.bus.model(), model);
        let mut all = vec![];
        while let Some(c) = pc.bus.after(all.last().copied().unwrap_or(0)) {
            all.push(c);
        }
        assert_eq!(all, (1..14).chain((36..=64).step_by(4)).chain((100..=144).step_by(4)).chain((149..=165).step_by(4)).collect::<Vec<_>>());
        assert!(pc.bus.asks(11) && !pc.bus.asks(12) && !pc.bus.asks(36));
        assert!(pc.report().contains("program 20241106151045, "), "{}", pc.report());
        let m = m.borrow();
        // MT_DMA_DCR0: 1536 bytes, no fifth group; MT_WF_RMAC_MIB_AIRTIME0.
        for half in [0, 0x1_0000] {
            assert_eq!(m.regs[&(0x820E_7000 + half)] & (0xFFF8 | 1 << 23), 1536 << 3);
            assert_eq!(m.regs[&(0x820E_5380 + half)], 1 << 30);
        }
        // Nothing is taken apart that the chip cannot read.
        assert_eq!((m.regs[&0x820C_D000], m.regs[&0x820C_D004]), (0, 1536 << 3));
        // Power for every channel, the last list marked.
        let lists: Vec<_> = m.commands.iter().filter(|c| c.0 == POWER).map(|c| &c.1).collect();
        assert_eq!((lists.iter().map(|l| l[4] as usize).sum::<usize>(), lists.iter().filter(|l| l[6] == 1).count(), lists.last().unwrap()[6]), (14 + 45, 1, 1));
    }
}

fn goes_through(mut w: World, m: &'static Shared<Model>) {
    assert!(w.st.online());
    w.run(500);
    {
        let m = m.borrow();
        let (e, high) = (m.entry.clone().unwrap(), m.channel > 14);
        // RA_LEGACY_OFDM and _CCK: 6 to 18 Mbit/s, and 802.11b's four.
        let legacy = 0b1111 << 6 | if high { 0 } else { 0b1111 };
        assert_eq!((e.mac, e.state, m.own, m.network), (AP, 2, Some(AP), Some(AP)));
        assert_eq!((e.aid != 0, e.legacy), (true, legacy));
    }
    let secret = w.sealed(0, 5, 0, 0, &MAC, TEXT);
    w.hear(&secret);
    assert_eq!(w.got.pop(), Some([&MAC[..], &[9; 6], &[8, 0], b"hello"].concat()));
    w.air.sent.clear();
    let out = [&[8; 6][..], &MAC, &[8, 0], b"to the network"].concat();
    assert!(w.st.send(&out, w.now, &mut w.air));
    w.run(10);
    let mut f = w.air.sent.pop().unwrap();
    let h = Head::parse(&f).unwrap();
    assert!(w.keys.open(&mut f, &h).is_some());
    // The chip chooses the speed.
    assert_eq!(m.borrow().regs[&0xFFFF_FFFF], 0);
    // More than its rings hold.
    for _ in 0..300 {
        assert!(w.st.send(&out, w.now, &mut w.air));
        w.run(10);
    }
    assert!(w.st.online());
    // Looking around meanwhile, and back.
    w.st.watch(w.now);
    m.borrow_mut().scans.clear();
    w.run(15_000);
    let seen: HashSet<u8> = m.borrow().scans.iter().map(|s| s.0).collect();
    assert!(w.st.online() && seen.len() > 30, "{seen:?}");
    // The user leaves: the goodbye goes out, and the chip forgets it all.
    w.air.sent.clear();
    w.st.disconnect(&mut w.air);
    w.run(500);
    assert!(w.air.sent.iter().any(|f| f[0] == frame::DEAUTH));
    let m = m.borrow();
    assert!(m.entry.is_none() && m.network.is_none());
    assert_eq!(m.starts, 1);
}

#[test]
fn wpa2_through_the_chip() {
    for ((model, usb), on) in ALL.into_iter().zip([6, 36, 1, 11]).chain([((super::Model::Mt7921, false), 100), ((super::Model::Mt7921, true), 149)]) {
        let m = Model::new(model, usb);
        goes_through(World::with(RSN_WPA2, on, Some(Box::new(Pc::ready(m)))).joined(RSN_WPA2), m);
    }
}

#[test]
fn wpa3_through_the_chip() {
    for ((model, usb), on) in ALL.into_iter().zip([36, 6, 11, 44]) {
        let m = Model::new(model, usb);
        goes_through(World::with(RSN_WPA3, on, Some(Box::new(Pc::ready(m)))).joined3(), m);
    }
}

#[test]
fn asks_only_where_it_may() {
    let m = Model::new(super::Model::Mt7921, false);
    let mut w = World::with(RSN_WPA2, 52, Some(Box::new(Pc::ready(m))));
    w.known.put(known::Network { hidden: true, ..net("password") });
    w.run(9000);
    let m = m.borrow();
    let of = |c: u8| m.scans.iter().find(|s| s.0 == c).unwrap();
    let (_, asks, names, more) = of(1);
    assert_eq!((*asks, &names[..]), (true, &[b"home".to_vec()][..]));
    // The rest of the question begins with the speeds.
    assert_eq!(more[..2], [frame::E_RATES, 8]);
    for c in [13, 36, 52, 165] {
        assert_eq!((of(c).1, of(c).2.len(), of(c).3.len()), (false, 0, 0));
    }
    // Nothing went out as a frame.
    assert!(!w.air.sent.iter().any(|f| f[0] == frame::PROBE_REQUEST));
}

#[test]
fn a_scan_without_an_end() {
    let m = Model::new(super::Model::Mt7922, false);
    let mut pc = Pc::ready(m);
    pc.tune(3, None);
    pc.step(50);
    assert!(Radio::ready(&pc));
    pc.step(50);
    m.borrow_mut().scan.as_mut().unwrap().2 = u64::MAX;
    pc.tune(4, None);
    pc.step(300);
    assert!(!Radio::ready(&pc));
    pc.step(300);
    assert!(Radio::ready(&pc));
    assert_eq!(m.borrow().commands.last().unwrap().0, SCAN_CANCEL);
    pc.step(50);
    assert_eq!(m.borrow().scans.last().unwrap().0, 4);
}

#[test]
fn off_and_on_again() {
    for (model, usb) in ALL {
        let m = Model::new(model, usb);
        let mut pc = Pc::ready(m);
        for n in 2..4 {
            pc.again();
            m.borrow_mut().commands.clear();
            pc.step(3000);
            assert_eq!((pc.bus.mac(), m.borrow().starts), (Some(MAC), n), "{}", pc.report());
        }
    }
}

/// Where the two files are, and what is in them.
#[test]
fn files_that_are_not_there_or_not_good() {
    let (a, z) = load::files(super::Model::Mt7921);
    let broken = |change: &dyn Fn(&mut Model)| {
        let m = Model::new(super::Model::Mt7921, false);
        change(&mut m.borrow_mut());
        let mut pc = Pc::new(m);
        pc.step(8000);
        assert_eq!(pc.bus.mac(), None);
        (pc.bus.fault().unwrap(), pc.bus.lacks())
    };
    for f in [a, z] {
        assert_eq!(broken(&|m| drop(m.files.remove(f))), ("its program is not on the disk", Some(f)));
        assert_eq!(broken(&|m| m.files.get_mut(f).unwrap().clear()), (load::DAMAGED, None));
        assert_eq!(broken(&|m| m.files.get_mut(f).unwrap().truncate(50)), (load::DAMAGED, None));
    }
    // Lengths past the end, too many parts, none.
    for (at, v) in [(47, 0), (47, 33), (47, 200), (96 + 3, 1), (96 + 4, 0xFF), (96 + 16, 0xFF), (96 + 19, 0xFF)] {
        assert_eq!(broken(&|m| m.files.get_mut(a).unwrap()[at] = v).0, load::DAMAGED, "{at}");
    }
    let end = program().len();
    for (at, v) in [(end - 34, 0), (end - 34, 33), (end - 34, 255), (end - 36 - 160 + 23, 0xFF), (end - 36 - 80 + 23, 0xFF), (end - 36 - 40 + 22, 1)] {
        assert_eq!(broken(&|m| m.files.get_mut(z).unwrap()[at] = v).0, load::DAMAGED, "{at}");
    }
}

#[test]
fn a_chip_that_fails_is_found_out() {
    for usb in [false, true] {
        let model = super::Model::Mt7921;
        // A stick gets fewer commands than a card: no light.
        let whole = Pc::ready(Model::new(model, usb)).m;
        for n in 0..whole.borrow().commands.len() {
            for trick in [Trick::Dies(n), Trick::Silent(n), Trick::Refuses(n)] {
                let m = Model::new(model, usb);
                let c = whole.borrow().commands[n].0;
                let answers = c == ABILITIES || !matches!(c, Cmd::Set(_) | LIGHT);
                m.borrow_mut().trick = trick;
                let mut pc = Pc::new(m);
                pc.step(6000);
                let refused = matches!(trick, Trick::Refuses(_));
                match trick {
                    Trick::Silent(_) if !answers => assert!(pc.bus.mac().is_some()),
                    Trick::Refuses(_) if pc.bus.fault().is_none() => assert!(m.borrow().commands[n..].iter().all(|c| !matches!(c.0, Cmd::Uni(_)))),
                    _ => assert!(pc.bus.fault().is_some(), "{trick:?}"),
                }
                assert!(!refused || pc.bus.fault().is_none_or(|f| f == "its program refused a command"));
            }
        }
    }
    // Pulled out, before and while it works.
    let m = Model::new(super::Model::Mt7921, false);
    m.borrow_mut().trick = Trick::Gone;
    let mut pc = Pc::new(m);
    pc.step(9000);
    assert!(pc.bus.fault().is_some());
    let m = Model::new(super::Model::Mt7921, false);
    let mut pc = Pc::ready(m);
    m.borrow_mut().trick = Trick::Gone;
    pc.tune(3, None);
    pc.step(100);
    pc.has_room();
    let _ = pc.send(&[0; 30], false);
    pc.step(9000);
}

#[test]
fn a_chip_that_goes_on_failing_is_left_alone() {
    let mut f = Falls::new();
    let after = |f: &mut Falls, now| f.again(now).map(|at| at - now);
    // Once an hour is no reason.
    (1..20).for_each(|h| assert_eq!(after(&mut f, h * 3_600_000), Some(3000)));
    let from = 20 * 3_600_000;
    let all: [_; 7] = core::array::from_fn(|i| after(&mut f, from + i as u64 * 65_000));
    assert_eq!(all, [Some(3000), Some(60_000), Some(60_000), Some(60_000), Some(60_000), None, None]);
    // The first one of all, soon after the start of the PC.
    assert_eq!(after(&mut Falls::new(), 100), Some(3000));
}

#[test]
fn frames_that_do_not_go_out() {
    let m = Model::new(super::Model::Mt7921, false);
    let mut w = World::with(RSN_WPA2, 6, Some(Box::new(Pc::ready(m)))).joined(RSN_WPA2);
    m.borrow_mut().trick = Trick::Stuck;
    let out = [&[8; 6][..], &MAC, &[8, 0], &[0; 1400][..]].concat();
    let sent = (0..100).filter(|_| w.st.send(&out, w.now, &mut w.air)).count();
    assert!((60..=64).contains(&sent), "none is written over one on its way: {sent}");
    w.run(14_000);
    assert!(!w.air.via.as_ref().unwrap().has_room());
}

#[test]
fn noise_does_no_harm() {
    for seed in 1..60 {
        let (model, usb) = ALL[seed as usize % 4];
        let m = Model::new(model, usb);
        m.borrow_mut().trick = if seed % 3 == 0 { Trick::Noise } else { Trick::None };
        m.borrow_mut().seed = seed * 0x9E37_79B9;
        let mut pc = Pc::new(m);
        pc.step(3000);
        m.borrow_mut().trick = Trick::Noise;
        let mut w = World::with(RSN_WPA2, 6, Some(Box::new(pc)));
        w.known.put(net("password"));
        for _ in 0..40 {
            w.run(300);
            w.manage(frame::AUTH, &MAC, &[0, 0, 2, 0, 0, 0]);
        }
    }
}

/// `mt7921_mac_fill_rx`, step by step.
#[test]
fn a_frame_taken_apart() {
    let f = |n: u8| [&[0x88, 1][..], &[n; 28], b"text"].concat();
    let b = Bus::new(super::Model::Mt7921, Wires::Pci);
    let hear = |mut v: Vec<u8>| {
        let mut got = None;
        b.heard(&mut v, |f, s, c| got = Some((f.to_vec(), s, c)));
        got
    };
    for groups in 0..32 {
        // The fifth is only there with the third.
        if groups & 0b10100 == 0b10000 {
            continue;
        }
        for odd in [false, true] {
            let loud = if groups & 4 != 0 { -50 } else { -95 };
            assert_eq!(hear(rx(&f(7), 36, groups, odd, [120, 90])), Some((f(7), loud, 36)), "{groups:b}");
        }
    }
    // The loudness of an antenna that is none does not count.
    assert_eq!(hear(rx(&f(7), 1, 4, false, [255, 60])).unwrap().1, -80);
    // One of several in one: two bytes after its head.
    let mut v = rx(&[&f(7)[..26], &[0xAA, 0xAA], &f(7)[26..]].concat(), 1, 4, false, [120, 90]);
    v[16] = 1;
    assert_eq!(hear(v).unwrap().0, f(7));
    // FCS_ERR, the other band's, HDR_TRANS, AMSDU_ERR, MAX_LEN_ERROR.
    for (word, bit) in [(1, 27), (1, 28), (2, 13), (2, 23), (2, 24)] {
        let mut v = rx(&f(7), 1, 4, false, [120, 90]);
        v[4 * word + bit / 8] |= 1 << (bit % 8);
        assert_eq!(hear(v), None);
    }
    // Cut anywhere.
    for n in 0..150 {
        for groups in 0..32 {
            let mut v = rx(&f(7), 1, groups, true, [120, 90]);
            v.truncate(n);
            let len = v.len();
            if len >= 4 {
                v[..2].copy_from_slice(&(len as u16).to_le_bytes());
            }
            v.get_mut(16).into_iter().for_each(|b| *b = 1);
            hear(v);
        }
    }
    // Channels of 6 GHz are not heard, nor is none.
    assert_eq!((hear(rx(&f(7), 185, 4, false, [120, 90])), hear(rx(&f(7), 0, 4, false, [120, 90]))), (None, None));
}

#[test]
fn an_answer_that_lies() {
    let list = |b: &[u8]| {
        let mut a = Answer { seq: 1, len: 36 + b.len(), b: [0; ANSWER] };
        a.b[36..36 + b.len()].copy_from_slice(b);
        abilities(&a)
    };
    let mac = [&7u32.to_le_bytes()[..], &6u32.to_le_bytes(), &MAC].concat();
    let phy = [&8u32.to_le_bytes()[..], &12u32.to_le_bytes(), &[1, 1, 1, 2, 9, 0, 1, 1, 1, 1, 3, 1]].concat();
    let good = [&[2, 0, 0, 0][..], &mac, &phy].concat();
    assert_eq!(list(&good), Some((MAC, 2, 3)));
    (0..good.len()).for_each(|n| assert_eq!(list(&good[..n]), None, "{n}"));
    assert_eq!(list(&[&[255, 255, 0, 0][..], &good[4..]].concat()), Some((MAC, 2, 3)));
    let long = [&[2, 0, 0, 0][..], &7u32.to_le_bytes(), &[0xFF; 4], &MAC, &phy].concat();
    assert_eq!(list(&long), None);
}

#[test]
fn who_has_one_on_usb() {
    for (v, p) in [(0x0E8D, 0x7961), (0x3574, 0x6211), (0x0846, 0x9060), (0x0846, 0x9065), (0x35BC, 0x0107)] {
        assert_eq!(usb::usb(v, p), Some(super::Model::Mt7921));
    }
    assert_eq!(usb::usb(0x0E8D, 0x7612), None);
    // Its interface after Bluetooth's: INBAND_CMD, AC_BE and HCCA of six.
    let face = |class: [u8; 3], ends: &[u8]| {
        let mut b = vec![9, 4, 0, 0, ends.len() as u8, class[0], class[1], class[2], 0];
        ends.iter().for_each(|e| b.extend([7, 5, *e, if *e == 0x85 { 3 } else { 2 }, 0, 2, 0]));
        b
    };
    let bt = face([0xE0, 1, 1], &[0x81, 1]);
    let wifi = face([0xFF; 3], &[0x84, 0x85, 0x86, 4, 5, 6, 7, 8, 9]);
    let desc = [&[9, 2, 0, 0, 2, 1, 0, 0, 0][..], &bt, &wifi, &bt].concat();
    let (into, out) = usb::ends(&desc).unwrap();
    assert_eq!((into.dci, out.map(|e| e.dci)), (9, [8, 10, 18]));
    for n in 0..desc.len() - bt.len() {
        assert!(usb::ends(&desc[..n]).is_none());
    }
}

/// `mt76_connac_mcu_sta_tlv` and its WTBL, for an access point with 802.11n.
#[test]
fn an_access_point_with_802_11n() {
    let p = Peer { bssid: AP, aid: 1, rates: Rates { len: 1, r: [0x82; 12] }, ht: true, wide: 20, short_slot: true, short_preamble: true, interval: 100 };
    let mut b = [0; 256];
    let mut w = Body { b: &mut b, n: 0, full: false };
    station(&mut w, &p, 6, Bond::Taken);
    let n = w.n;
    let list = tlvs(&b[8..n]);
    assert_eq!(list.iter().map(|t| (t.0, t.1.len())).collect::<Vec<_>>(), [(0, 20), (9, 8), (0x15, 12), (1, 16), (7, 12), (13, 72)]);
    assert_eq!(u16_at(&b, 2), 6);
    // IEEE80211_HT_CAP_SM_PS disabled; not IEEE80211_HT_CAP_SGI_20, which
    // nobody asked it for.
    assert_eq!(u16_at(&list[1].1, 4), 3 << 2);
    assert_eq!(tlvs(&list[5].1[12..]).iter().map(|t| (t.0, t.1.len())).collect::<Vec<_>>(), [(0, 20), (1, 12), (6, 8), (2, 12), (13, 8)]);
}
