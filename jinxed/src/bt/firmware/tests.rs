//! Adapters that ask for their files as the makers' do, byte for byte, and
//! some that do not behave.

use super::*;
use std::collections::HashMap;
use std::future::Future;
use std::sync::Mutex;
use std::task::Context;

#[derive(Default)]
struct Disk {
    files: Mutex<HashMap<String, Vec<u8>>>,
    log: Mutex<Vec<String>>,
}

impl Outside for Disk {
    fn read(&self, path: &str, at: u32, into: &mut [u8]) -> Option<usize> {
        let files = self.files.lock().unwrap();
        let f = files.get(path.strip_prefix(FOLDER)?)?;
        let b = f.get(at as usize..).unwrap_or(&[]);
        let n = b.len().min(into.len());
        into[..n].copy_from_slice(&b[..n]);
        Some(n)
    }
    fn log(&self, line: Arguments) {
        self.log.lock().unwrap().push(line.to_string());
    }
}

/// An adapter: what it answers to a request over endpoint 0, and to data;
/// the events it has.
trait Adapter {
    fn control(&mut self, setup: u64, data: &[u8]) -> Option<Vec<u8>>;
    fn data(&mut self, _: &[u8]) {}
    fn events(&mut self) -> Vec<Vec<u8>>;
}

fn answer(opcode: u16, p: &[u8]) -> Vec<u8> {
    let [a, b] = opcode.to_le_bytes();
    [&[0x0E, p.len() as u8 + 3, 1, a, b], p].concat()
}

/// Runs it to the end: what came of it, and how long (ms) it took.
fn load(id: Id, files: &[(&str, Vec<u8>)], a: &mut dyn Adapter) -> (Result<(), Fault>, u64, Vec<String>) {
    let disk: &'static Disk = Box::leak(Box::default());
    disk.files.lock().unwrap().extend(files.iter().map(|(n, b)| (n.to_string(), b.clone())));
    let p = Port::new(disk);
    let mut run = std::pin::pin!(run(&p, id));
    let mut now = 0;
    loop {
        p.set_now(now / 10);
        if let Poll::Ready(r) = run.as_mut().poll(&mut Context::from_waker(std::task::Waker::noop())) {
            return (r, now / 10, disk.log.lock().unwrap().clone());
        }
        let mut b = [0; OUT];
        if let Some(setup) = p.next_control(&mut b) {
            let n = if setup & 0x80 == 0 { (setup >> 48) as usize } else { 0 };
            p.ended(a.control(setup, &b[..n]).as_deref());
        } else if let Some(n) = p.next_data(&mut b) {
            a.data(&b[..n]);
        }
        a.events().iter().for_each(|e| p.event(e));
        now += 1;
        assert!(now < 10_000_000, "it never ends");
    }
}

fn id(vendor: u16, product: u16) -> Id {
    Id { vendor, product, version: 1 }
}

/// Bytes that look like nothing.
fn noise(n: usize, seed: u32) -> Vec<u8> {
    let mut x = seed | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x >> 8) as u8
        })
        .collect()
}

fn missing(r: &Result<(), Fault>) -> &str {
    match r {
        Err(Fault::Missing(n)) => core::str::from_utf8(n).unwrap(),
        _ => panic!("a file should be missing"),
    }
}

// ---- Intel.

#[derive(Default)]
struct Intel {
    version: Vec<u8>,
    /// Secure sends: their kind and data.
    sent: Vec<(u8, Vec<u8>)>,
    commands: Vec<(u16, Vec<u8>)>,
    out: Vec<Vec<u8>>,
    /// How many bytes make it say that it has all.
    whole: usize,
    refuses: Option<usize>,
    /// What it answers if it is asked in the newer way, if another.
    newer: Option<Vec<u8>>,
}

impl Adapter for Intel {
    fn control(&mut self, setup: u64, b: &[u8]) -> Option<Vec<u8>> {
        assert_eq!(setup & 0xFFFF_FFFF_FFFF, 0x20);
        let op = le16(b, 0).unwrap();
        assert_eq!(b.len(), 3 + b[2] as usize);
        self.commands.push((op, b[3..].to_vec()));
        match op {
            0xFC05 => self.out.push(answer(op, self.newer.as_ref().filter(|_| b[3..] == [0xFF]).unwrap_or(&self.version))),
            0xFC0D => self.out.push(answer(op, &[0, 0, 0, 0, 16, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 0, 0, 0, 0, 0])),
            0xFC01 => self.out.push(vec![0xFF, 2, 2, 0]),
            _ => self.out.push(answer(op, &[0])),
        }
        Some(vec![])
    }
    fn data(&mut self, b: &[u8]) {
        assert_eq!((b[0], b[1], b[2] as usize), (0x09, 0xFC, b.len() - 3));
        self.sent.push((b[3], b[4..].to_vec()));
        let bytes: usize = self.sent.iter().filter(|s| s.0 == 1).map(|s| s.1.len()).sum();
        if bytes >= self.whole {
            // It overtakes the answer.
            self.out.push(vec![0xFF, 5, 6, 0, 9, 0xFC, 0]);
        }
        self.out.push(answer(0xFC09, &[(self.refuses == Some(self.sent.len())) as u8]));
    }
    fn events(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.out)
    }
}

/// Signatures, and commands as in a .sfi, one that says where it starts.
fn sfi(ecdsa: bool) -> (Vec<u8>, usize) {
    let mut f = noise(644, 5);
    f[8..12].copy_from_slice(&[0, 0, 1, 0]);
    if ecdsa {
        f.extend([&[6], &noise(7, 3)[..], &[0, 0, 2, 0], &noise(308, 9)].concat());
    }
    let head = f.len();
    for (op, n) in [(0xFC01u16, 1usize), (0xFC02, 254), (0xFC02, 255), (0xFC02, 251), (0xFC0E, 9), (0xFC02, 5), (0xFC02, 253)] {
        f.extend([&op.to_le_bytes()[..], &[n as u8], &if op == 0xFC0E { vec![0x00, 0x08, 0x04, 0x00, 1, 2, 3, 4, 5] } else { noise(n, n as u32) }].concat());
    }
    let n = 4 - (f.len() - head + 3) % 4;
    f.extend([&[2, 0xFC, n as u8], &noise(n, 7)[..]].concat());
    (f, head)
}

const TLV: [u8; 34] = [0, 0x10, 4, 0, 0x04, 0x01, 0x00, 0x11, 4, 0x10, 0x04, 0x01, 0, 0x12, 4, 0, 0x37, 0x17, 0, 0x1C, 1, 1, 0x99, 0, 0x2E, 1, 0, 0x2F, 1, 1, 0x28, 2, 9, 9];

#[test]
fn intels_get_their_signed_file() {
    let old = [0, 0x37, 0x0B, 0x10, 6, 1, 2, 3, 4, 0];
    let ax = [0, 0x37, 0x14, 1, 6, 3, 2, 3, 4, 0];
    for (version, name, ecdsa) in [(&old[..], "ibt-11-16", false), (&ax, "ibt-20-1-3", false), (&TLV, "ibt-0040-0041", true)] {
        let mut version = version.to_vec();
        if ecdsa {
            // cnvi 0x0000_0400, cnvr 0x0000_0410: "0040", "0041".
            version[3..7].copy_from_slice(&0x400u32.to_le_bytes());
            version[9..13].copy_from_slice(&0x410u32.to_le_bytes());
        }
        let (f, head) = sfi(ecdsa);
        let sfi_name = format!("{name}.sfi");
        let ddc = vec![2, 7, 8, 3, 1, 2, 3];
        let mut a = Intel { version: version.clone(), whole: f.len() - head, ..Intel::default() };
        let (r, ..) = load(id(0x8087, 0x0029), &[(&sfi_name, f.clone()), (&format!("{name}.ddc"), ddc)], &mut a);
        assert!(r.is_ok(), "{name}");
        // Every byte, in pieces of whole words, after the right signature.
        let data: Vec<u8> = a.sent.iter().filter(|s| s.0 == 1).flat_map(|s| s.1.clone()).collect();
        assert_eq!(data, f[head..]);
        assert!(a.sent.iter().all(|s| s.1.len() % 4 == 0 && s.1.len() <= 252));
        let part = |kind| a.sent.iter().filter(|s| s.0 == kind).flat_map(|s| s.1.clone()).collect::<Vec<_>>();
        if ecdsa {
            assert_eq!((part(0), part(3), part(2)), (f[644..772].to_vec(), f[772..868].to_vec(), f[868..964].to_vec()));
        } else {
            assert_eq!((part(0), part(3), part(2)), (f[..128].to_vec(), f[128..384].to_vec(), f[388..644].to_vec()));
        }
        let c: Vec<_> = a.commands.iter().filter(|c| matches!(c.0, 0xFC01 | 0xFC8B)).cloned().collect();
        assert_eq!(c, [(0xFC01, vec![0, 0, 0, 1, 0, 8, 4, 0]), (0xFC8B, vec![2, 7, 8]), (0xFC8B, vec![3, 1, 2, 3])]);
        // The file is not there; the adapter does not take it.
        let mut a = Intel { version: version.clone(), ..Intel::default() };
        let (r, ..) = load(id(0x8087, 0x0029), &[], &mut a);
        assert_eq!(missing(&r), sfi_name);
        let mut a = Intel { version, refuses: Some(7), whole: usize::MAX, ..Intel::default() };
        let (r, ..) = load(id(0x8087, 0x0029), &[(&sfi_name, f.clone())], &mut a);
        assert!(matches!(r, Err(Fault::Refused)) && a.sent.len() == 7);
        // Cut anywhere, it is damaged, or never whole.
        for n in [1, 400, 700, head + 2, f.len() - 1] {
            let mut a = Intel { version: a.version.clone(), whole: usize::MAX, ..Intel::default() };
            assert!(load(id(0x8087, 0x0029), &[(&sfi_name, f[..n].to_vec())], &mut a).0.is_err());
        }
    }
    // It runs already.
    let mut a = Intel { version: vec![0, 0x37, 0x0C, 0x10, 0x23, 1, 2, 3, 4, 0], ..Intel::default() };
    assert!(load(id(0x8087, 0x0A2B), &[], &mut a).0.is_ok() && a.sent.is_empty());
}

/// 9260 to AX201 that know both ways to answer (iwmbtfw's `iwmbt_identify`:
/// all below variant 0x17 are asked again): the older one names the file.
#[test]
fn intels_between_are_asked_again() {
    for variant in [0x11, 0x12, 0x13, 0x14] {
        let mut newer = TLV.to_vec();
        newer[17] = variant;
        let (f, head) = sfi(false);
        let name = format!("ibt-{variant}-1-3.sfi");
        let mut a = Intel { version: vec![0, 0x37, variant, 1, 6, 3, 2, 3, 4, 0], newer: Some(newer.clone()), whole: f.len() - head, ..Intel::default() };
        assert!(load(id(0x8087, 0x0029), &[(&name, f)], &mut a).0.is_ok(), "{name}");
        // It runs already.
        let mut a = Intel { version: vec![0, 0x37, variant, 1, 0x23, 3, 2, 3, 4, 0], newer: Some(newer), ..Intel::default() };
        assert!(load(id(0x8087, 0x0029), &[], &mut a).0.is_ok() && a.sent.is_empty());
    }
}

#[test]
fn intels_first_ones_get_commands() {
    struct Old(Intel, bool);
    impl Adapter for Old {
        fn control(&mut self, setup: u64, b: &[u8]) -> Option<Vec<u8>> {
            self.0.control(setup, b);
            if self.0.commands.last().unwrap().0 == 0xFC8E {
                self.0.out = vec![vec![0xFF, 1, 5], answer(0xFC8E, &[0, 1 + self.1 as u8])];
            }
            Some(vec![])
        }
        fn events(&mut self) -> Vec<Vec<u8>> {
            self.0.events()
        }
    }
    let version = vec![0, 0x37, 8, 0x10, 0x22, 0x50, 0x19, 0x14, 0xF, 0];
    let file = [&[1, 0x2F, 0xFC, 2, 7, 7, 2, 0x0E, 4, 1, 0x2F, 0xFC, 0][..], &[1, 0x8E, 0xFC, 3, 1, 2, 3, 2, 0xFF, 1, 5, 2, 0x0E, 5, 1, 0x8E, 0xFC, 0, 1]].concat();
    for (name, bad, how) in [("ibt-hw-37.8.10-fw-22.50.19.14.f.bseq", false, 2), ("ibt-hw-37.8.bseq", false, 2), ("ibt-hw-37.8.bseq", true, 1)] {
        let mut a = Old(Intel { version: version.clone(), ..Intel::default() }, bad);
        let (r, ..) = load(id(0x8087, 0x0A2A), &[(name, file.clone())], &mut a);
        assert_eq!(r.is_ok(), !bad);
        let c: Vec<_> = a.0.commands.iter().skip(2).cloned().collect();
        assert_eq!(c, [(0xFC11, vec![1, 0]), (0xFC2F, vec![7, 7]), (0xFC8E, vec![1, 2, 3]), (0xFC11, vec![0, how])]);
    }
}

// ---- Realtek.

struct Realtek {
    chip: (u16, u16, u8),
    rom: u8,
    key: u8,
    sent: Vec<u8>,
    numbers: Vec<u8>,
    out: Vec<Vec<u8>>,
}

impl Adapter for Realtek {
    fn control(&mut self, _: u64, b: &[u8]) -> Option<Vec<u8>> {
        let op = le16(b, 0).unwrap();
        let ([l, m], [r, s], v) = (self.chip.0.to_le_bytes(), self.chip.1.to_le_bytes(), self.chip.2);
        self.out.push(match op {
            0x1001 => answer(op, &[0, v, r, s, v, 0x5D, 0, l, m]),
            0xFC6D => answer(op, &[0, self.rom]),
            0xFC61 => {
                assert_eq!(b[3..], [0x10, 0xA4, 0x0D, 0, 0xB0]);
                answer(op, &[0, self.key, 0])
            }
            0xFC20 => {
                self.numbers.push(b[3]);
                self.sent.extend(&b[4..]);
                if b[3] & 0x80 != 0 {
                    self.chip.1 = 0x9999;
                }
                answer(op, &[0, b[3]])
            }
            _ => answer(op, &[0]),
        });
        Some(vec![])
    }
    fn events(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.out)
    }
}

const NOTES: [u8; 10] = [0, 0, 0, 7, 2, 5, 0x51, 0x04, 0xFD, 0x77];

fn realtek_1(project: u8, rom: u8, patch: &[u8]) -> Vec<u8> {
    let mut f = [b"Realtech", &[1, 2, 3, 4][..], &2u16.to_le_bytes()].concat();
    f.extend([&(rom as u16 + 5).to_le_bytes()[..], &(rom as u16 + 1).to_le_bytes(), &[8, 0], &(patch.len() as u16).to_le_bytes(), &[30, 0, 0, 0, 38, 0, 0, 0]].concat());
    f.resize(38, 0xEE);
    f.extend(patch);
    f.extend([&[project, 1, 0], &NOTES[4..5], &NOTES[..1]].concat().iter().take(3));
    f.extend([7, 7, 2, 5, 0x51, 0x04, 0xFD, 0x77]);
    f
}

#[test]
fn realteks_first_form() {
    let patch = noise(252 * 131 - 40, 77);
    let config = noise(33, 4);
    let mut a = Realtek { chip: (0x8822, 0xC, 10), rom: 3, key: 0, sent: vec![], numbers: vec![], out: vec![] };
    let files = [("rtl8822cu_fw.bin", realtek_1(13, 3, &patch)), ("rtl8822cu_config.bin", config.clone())];
    let (r, _, log) = load(id(0x0BDA, 0xC123), &files, &mut a);
    assert!(r.is_ok(), "{log:?}");
    let want = [&patch[..patch.len() - 4], &[1, 2, 3, 4], &config].concat();
    assert!(a.sent == want);
    let n = want.len() / 252;
    assert_eq!((a.numbers.len(), a.numbers[0], a.numbers[127], a.numbers[128], a.numbers[n]), (n + 1, 0, 127, 1, 0x80 | ((n - 1) % 127 + 1) as u8));
    // For another chip; no patch for this ROM; no file; it runs already.
    let again = |chip, rom, project| {
        let mut a = Realtek { chip, rom, key: 0, sent: vec![], numbers: vec![], out: vec![] };
        (load(id(0x13D3, 0x3548), &[("rtl8822cu_fw.bin", realtek_1(project, 3, &patch))], &mut a).0, a.sent.len())
    };
    assert!(matches!(again((0x8822, 0xC, 10), 3, 14), (Err(Fault::Damaged(_)), 0)));
    assert!(matches!(again((0x8822, 0xC, 10), 4, 13), (Err(Fault::Unknown), 0)));
    assert_eq!(missing(&again((0x8821, 0xC, 8), 3, 13).0), "rtl8821c_fw.bin");
    assert!(matches!(again((0x8822, 0x1234, 10), 3, 13), (Ok(()), 0)));
}

#[test]
fn realteks_second_form() {
    let part = |eco: u8, prio: u8, key: u8, b: &[u8]| [&[eco, prio, key, 0][..], &(b.len() as u32).to_le_bytes(), b].concat();
    let section = |kind: u32, parts: &[Vec<u8>]| {
        let b = [&(parts.len() as u16).to_le_bytes()[..], &[0, 0], &parts.concat()].concat();
        [&kind.to_le_bytes()[..], &(b.len() as u32).to_le_bytes(), &b].concat()
    };
    let (one, two, three, four) = (noise(700, 1), noise(100, 2), noise(41, 3), noise(16, 4));
    let mut f = [&b"RTBTCore"[..], &[9; 8], &4u32.to_le_bytes()].concat();
    f.extend(section(1, &[part(2, 5, 0, &one), part(3, 0, 0, b"another ROM"), part(2, 1, 0, &two)]));
    f.extend(section(2, &[part(2, 0, 0, &three)]));
    f.extend(section(3, &[part(2, 0, 7, b"another key"), part(2, 0, 6, &four)]));
    f.extend(section(9, &[part(2, 0, 0, b"what is it")]));
    f.extend([25, 1, 0, 0x51, 0x04, 0xFD, 0x77]);
    for (key, want) in [(0, [&three[..], &two, &one].concat()), (6, [&four[..], &three, &two, &one].concat())] {
        let mut a = Realtek { chip: (0x8852, 0xC, 12), rom: 1, key, sent: vec![], numbers: vec![], out: vec![] };
        let (r, _, log) = load(id(0x0489, 0xE122), &[("rtl8852cu_fw_v2.bin", f.clone())], &mut a);
        assert!(r.is_ok() && a.sent == want, "{log:?}");
    }
    // Any byte changed: never a panic, never more than the file has.
    for i in 0..f.len() {
        for v in [0, 1, 0x7F, 0xFF] {
            let mut bad = f.clone();
            bad[i] = v;
            let mut a = Realtek { chip: (0x8852, 0xC, 12), rom: 1, key: 6, sent: vec![], numbers: vec![], out: vec![] };
            let _ = load(id(0x0BDA, 1), &[("rtl8852cu_fw_v2.bin", bad)], &mut a);
            assert!(a.sent.len() <= f.len());
        }
    }
}

// ---- MediaTek.

struct MediaTek {
    id: u32,
    /// It says nothing to these before its patch.
    patched: bool,
    sent: Vec<u8>,
    asked: Vec<Vec<u8>>,
    reply: Vec<u8>,
    late: u8,
    /// Moments since it was last asked with nothing to say.
    alone: u64,
    registers: HashMap<u32, u32>,
}

impl Adapter for MediaTek {
    fn control(&mut self, s: u64, b: &[u8]) -> Option<Vec<u8>> {
        let (kind, request, register) = (s as u8, (s >> 8) as u8, (s >> 16) as u16 as u32 * 65536 + (s >> 32) as u16 as u32);
        match (kind, request) {
            (0xC0, 0x63) => Some(match register {
                0x7001_0200 => self.id,
                0x8002_1004 => 1,
                _ => 0,
            }.to_le_bytes().to_vec()),
            (0xDE, 1) => Some(if register == 0x7000_2510 { 0x100 } else { *self.registers.get(&register).unwrap_or(&0) }.to_le_bytes().to_vec()),
            (0x5E, 2) => {
                self.registers.insert(register, u32::from_le_bytes(b.try_into().unwrap()));
                Some(vec![])
            }
            (0xC0, 1) => {
                // Asked again within 500 us, its answer is lost (btmtk.c,
                // btmtk_usb_wmt_recv).
                if self.late > 0 && self.alone * REST_US < 500 {
                    self.reply.clear();
                }
                (self.late, self.alone) = ((self.late + 1) % 3, 0);
                Some(if self.late > 0 || self.reply.is_empty() { vec![0; 64] } else { std::mem::take(&mut self.reply) })
            }
            (0x20, 0) if le16(b, 0) == Some(0xFC6F) => {
                let w = &b[3..];
                assert_eq!((w[0], le16(w, 2).unwrap() as usize), (1, w.len() - 4));
                let flag = match (w[1], w[4]) {
                    // It has the first section.
                    (1, 0) => {
                        self.asked.push(w[5..].to_vec());
                        if self.asked.len() == 1 { 2 } else if self.asked.len() == 2 { 1 } else { 0 }
                    }
                    (1, _) => {
                        self.sent.extend(&w[5..]);
                        w[4]
                    }
                    (6, 0) => {
                        self.patched = w[5] == 1;
                        0
                    }
                    _ => panic!("{w:?}"),
                };
                self.reply = [&[0xE4, 5, 2, w[1], 1, 0, flag][..], &[0; 57]].concat();
                Some(vec![])
            }
            (0x20, 0) => Some(vec![]),
            _ => None,
        }
    }
    fn events(&mut self) -> Vec<Vec<u8>> {
        self.alone += 1;
        vec![]
    }
}

#[test]
fn mediateks_sections() {
    let (one, two) = (noise(600, 1), noise(1001, 2));
    let mut f = vec![0; 32 + 64];
    f[44] = 3;
    let start = 32 + 64 * 4;
    for (i, (at, len)) in [(start, 600), (start + 600, 1001), (0, 0)].into_iter().enumerate() {
        let words = [2u32, at as u32, len as u32, 0x9000 + i as u32, len as u32, 5, 6, 7, 8, 9, 0, 0, 0, 0, 0, 0];
        f.extend(words.iter().flat_map(|w| w.to_le_bytes()));
    }
    f.extend([one, two.clone()].concat());
    for (vendor, id_, name) in [(0x0E8D, 0x7922, "BT_RAM_CODE_MT7922_1_2_hdr.bin"), (0x0489, 0x7961, "BT_RAM_CODE_MT7961_1_2_hdr.bin")] {
        let new = || MediaTek { id: id_, patched: false, sent: vec![], asked: vec![], reply: vec![], late: 0, alone: 0, registers: HashMap::new() };
        let mut a = new();
        let (r, _, log) = load(id(vendor, 0xE0D8), &[(name, f.clone())], &mut a);
        assert!(r.is_ok() && a.patched, "{log:?}");
        assert!(a.sent == two);
        assert_eq!((a.asked.len(), a.asked[0].len(), &a.asked[0][..5]), (3, 53, &[0, 0, 0x90, 0, 0][..]));
        assert_eq!(a.registers[&0x7401_1890], 0x1_0001);
        assert_eq!(missing(&load(id(vendor, 0xE0D8), &[], &mut new()).0), name);
        for i in 32..start {
            for v in [0, 1, 0x7F, 0xFF] {
                let mut bad = f.clone();
                bad[i] = v;
                let _ = load(id(vendor, 0xE0D8), &[(name, bad)], &mut new());
            }
        }
    }
    /// Sold by another maker, and answers plain commands: MediaTek is 70
    /// (Assigned Numbers, 7).
    struct Answers(MediaTek, Atheros);
    impl Adapter for Answers {
        fn control(&mut self, s: u64, b: &[u8]) -> Option<Vec<u8>> {
            if s as u16 == 0x20 && le16(b, 0) != Some(0xFC6F) { self.1.control(s, b) } else { self.0.control(s, b) }
        }
        fn events(&mut self) -> Vec<Vec<u8>> {
            self.0.events();
            self.1.events()
        }
    }
    for (chip, loaded) in [(0x7961, true), (0x7663, false)] {
        let a = MediaTek { id: chip, patched: false, sent: vec![], asked: vec![], reply: vec![], late: 0, alone: 0, registers: HashMap::new() };
        let mut a = Answers(a, atheros(70, 0xFF, 0));
        let (r, _, log) = load(id(0x13D3, 0x3563), &[("BT_RAM_CODE_MT7961_1_2_hdr.bin", f.clone())], &mut a);
        assert!(r.is_ok() && a.0.patched == loaded, "{log:?}");
    }
    // Not theirs, and says nothing.
    let mut a = MediaTek { id: 0, patched: false, sent: vec![], asked: vec![], reply: vec![], late: 0, alone: 0, registers: HashMap::new() };
    let (r, ms, _) = load(id(0x0489, 1), &[], &mut a);
    assert!(matches!(r, Err(Fault::Silent)) && ms < 3_000);
}

// ---- Atheros, Qualcomm, Broadcom, and all others.

struct Atheros {
    company: u8,
    version: [u8; 20],
    state: u8,
    sent: Vec<u8>,
    left: Option<u8>,
    commands: Vec<(u16, Vec<u8>)>,
    out: Vec<Vec<u8>>,
}

impl Adapter for Atheros {
    fn control(&mut self, s: u64, b: &[u8]) -> Option<Vec<u8>> {
        match (s as u8, (s >> 8) as u8) {
            (0x20, 0) => {
                let op = le16(b, 0).unwrap();
                self.commands.push((op, b[3..].to_vec()));
                self.out.push(if op == 0x1001 { answer(op, &[0, 7, 0, 0, 7, self.company, 0, 0, 0]) } else { answer(op, &[0]) });
                Some(vec![])
            }
            (0xC0, 9) if self.version[0] != 0xFF => Some(self.version.to_vec()),
            (0xC0, 5) => Some(vec![self.state]),
            (0x40, 1) => {
                self.sent.extend(b);
                Some(vec![])
            }
            (0x40, r @ (7 | 10)) => {
                self.left = Some(r);
                Some(vec![])
            }
            _ => None,
        }
    }
    fn data(&mut self, b: &[u8]) {
        self.sent.extend(b);
    }
    fn events(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.out)
    }
}

fn atheros(company: u8, rom: u32, state: u8) -> Atheros {
    let mut version = [0; 20];
    version[..4].copy_from_slice(&rom.to_le_bytes());
    version[4] = 2;
    version[12] = 1;
    Atheros { company, version, state, sent: vec![], left: None, commands: vec![], out: vec![] }
}

#[test]
fn atheros_and_qualcomms_patch_and_settings() {
    let patch = [&noise(5000, 1)[..], &[0, 1, 1, 0x31, 3, 0, 0, 0]].concat();
    let ramps = noise(1922, 2);
    let mut a = atheros(69, 0x3101_0100, 0);
    let files = [("AthrBT_0x31010100.dfu", patch.clone()), ("ramps_0x31010100_40.dfu", ramps.clone())];
    let _ = load(id(0x0CF3, 0x3004), &files, &mut a);
    assert!(a.sent == [patch, ramps].concat() && a.left == Some(10));
    // With its patch it is an adapter as any other.
    let mut a = atheros(69, 0x3101_0100, 0xC0);
    assert!(load(Id { version: 2, ..id(0x0CF3, 0x3004) }, &[], &mut a).0.is_ok() && a.sent.is_empty());

    let mut patch = noise(9000, 1);
    patch[16..22].copy_from_slice(&[0, 0, 2, 3, 0xE8, 3]);
    let files = [("rampatch_usb_00000302.bin", patch.clone()), ("nvm_usb_00000302.bin", vec![5; 1998])];
    let mut a = atheros(29, 0x302, 0);
    assert!(load(id(0x0CF3, 0xE300), &files, &mut a).0.is_ok());
    assert!(a.sent == [&patch[..], &[5; 1998]].concat());
    let r = load(id(0x0489, 0xE0A2), &[], &mut atheros(29, 0x302, 0)).0;
    assert_eq!(missing(&r), "rampatch_usb_00000302.bin");
    assert!(load(id(0x0489, 0xE0A2), &[], &mut atheros(29, 0x302, 0xC0)).0.is_ok());
}

#[test]
fn others_are_left_as_they_are() {
    // CSR; Broadcom, with a file and without.
    let mut a = atheros(10, 0xFF, 0);
    assert!(load(id(0x0A12, 1), &[], &mut a).0.is_ok() && a.commands.len() == 2);
    let mut a = atheros(15, 0xFF, 0);
    assert!(load(id(0x0A5C, 0x21E8), &[], &mut a).0.is_ok() && a.commands.len() == 2);
    let file = vec![0x4C, 0xFC, 3, 1, 2, 3, 0x4E, 0xFC, 4, 0xFF, 0xFF, 0xFF, 0xFF];
    assert!(load(id(0x0A5C, 0x21E8), &[("BCM-0a5c-21e8.hcd", file)], &mut a).0.is_ok());
    assert_eq!(a.commands[4..], [(0xFC2E, vec![]), (0xFC4C, vec![1, 2, 3]), (0xFC4E, vec![0xFF; 4])]);
}

#[test]
fn nonsense_ends() {
    struct Mad(Vec<u8>, usize);
    impl Mad {
        fn some(&mut self) -> Vec<u8> {
            self.1 = (self.1 + 1) % (self.0.len() - 300);
            let n = self.0[self.1] as usize;
            self.0[self.1..][..n].to_vec()
        }
    }
    impl Adapter for Mad {
        fn control(&mut self, s: u64, b: &[u8]) -> Option<Vec<u8>> {
            let mut a = self.some();
            if s as u8 == 0x20 && a.len() > 6 {
                // Half of the time, what it was asked.
                a[..2].copy_from_slice(&[b[0], b[1]]);
            }
            (a.len() > 30).then_some(a)
        }
        fn events(&mut self) -> Vec<Vec<u8>> {
            let a = self.some();
            let opcodes = [0x1001, 0x0C03, 0xFC05, 0xFC0D, 0xFC09, 0xFC20, 0xFC61, 0xFC6D, 0xFC11];
            let op = opcodes[self.1 % opcodes.len()];
            vec![[&[a.first().copied().unwrap_or(0), a.len() as u8][..], &a].concat(), answer(op, &a[..a.len().min(250)])]
        }
    }
    for (vendor, product) in [(0x8087, 0x0A2A), (0x8087, 0x0032), (0x0BDA, 1), (0x0E8D, 1), (0x0CF3, 0x3004), (0x0489, 1)] {
        for seed in 0..60 {
            let _ = load(id(vendor, product), &[], &mut Mad(noise(4000, seed * 7 + 1), 0));
        }
    }
}

/// The real files, if tools/make-bluetooth.sh brought them.
#[test]
fn the_real_files_are_as_they_should_be() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../build/bluetooth");
    let Ok(all) = std::fs::read_dir(folder) else { return };
    let mut seen = 0;
    for f in all.flatten() {
        let name = f.file_name().into_string().unwrap();
        let read = || std::fs::read(f.path()).unwrap();
        if let Some(n) = name.strip_prefix("ibt-").and_then(|n| n.strip_suffix(".sfi")) {
            let b = read();
            let parts: Vec<_> = n.split('-').collect();
            let new = parts[0].len() == 4;
            let version = if new {
                let half = |h: &str| u32::from_str_radix(h, 16).map(|v| (v & 0xF00) << 16 | v >> 12 | (v & 0xFF) << 4).unwrap();
                let mut t = TLV;
                t[3..7].copy_from_slice(&half(parts[0]).to_le_bytes());
                t[9..13].copy_from_slice(&half(parts[1]).to_le_bytes());
                t.to_vec()
            } else {
                let n: Vec<u8> = parts.iter().map(|p| p.parse().unwrap()).collect();
                vec![0, 0x37, n[0], n[1], 6, *n.get(2).unwrap_or(&0), 0, 0, 0, 0]
            };
            struct Named(Intel, u8);
            impl Adapter for Named {
                fn control(&mut self, s: u64, b: &[u8]) -> Option<Vec<u8>> {
                    let r = self.0.control(s, b);
                    if b[..2] == [0x0D, 0xFC] {
                        self.0.out.last_mut().unwrap()[9] = self.1;
                    }
                    r
                }
                fn data(&mut self, b: &[u8]) {
                    self.0.data(b)
                }
                fn events(&mut self) -> Vec<Vec<u8>> {
                    self.0.events()
                }
            }
            let mut a = Named(Intel { version, whole: b.len() - if new { 964 } else { 644 }, ..Intel::default() }, parts[1].parse().unwrap_or(0));
            let settings = name.replace(".sfi", ".ddc");
            let ddc = std::fs::read(format!("{folder}/{settings}")).unwrap();
            let (r, _, log) = load(id(0x8087, 0x0029), &[(&name, b), (&settings, ddc.clone())], &mut a);
            assert!(r.is_ok(), "{name}: {log:?}");
            let told: Vec<u8> = a.0.commands.iter().filter(|c| c.0 == 0xFC8B).flat_map(|c| c.1.clone()).collect();
            assert!(told == ddc, "{settings}");
            assert_ne!(a.0.commands.iter().find(|c| c.0 == 0xFC01).unwrap().1[4..], [0; 4], "{name}");
            seen += 1;
        } else if let Some(chip) = CHIPS.iter().find(|c| name.strip_prefix(c.3).is_some_and(|n| n.starts_with("_fw"))) {
            let config = std::fs::read(format!("{folder}/{}_config.bin", chip.3)).unwrap_or_default();
            let b = read();
            let mut any = 0;
            for rom in 0..8 {
                for key in [0, 1] {
                    let mut a = Realtek { chip: (chip.0, chip.1, chip.2), rom, key, sent: vec![], numbers: vec![], out: vec![] };
                    let files = [(&name[..], b.clone()), (&format!("{}_config.bin", chip.3), config.clone())];
                    any += load(id(0x0BDA, 1), &files, &mut a).0.is_ok() as u32;
                }
            }
            assert!(any > 0, "{name}");
            seen += 1;
        } else if let Some(n) = name.strip_prefix("ibt-hw-37.").and_then(|n| n.strip_suffix(".bseq")) {
            /// It has the events that the file wants, for each command.
            struct Script(Intel, Vec<(Vec<u8>, Vec<Vec<u8>>)>, usize);
            impl Adapter for Script {
                fn control(&mut self, s: u64, b: &[u8]) -> Option<Vec<u8>> {
                    if self.1.get(self.2).is_none_or(|c| c.0 != b) {
                        return self.0.control(s, b);
                    }
                    self.0.out.extend(self.1[self.2].1.clone());
                    self.2 += 1;
                    Some(vec![])
                }
                fn events(&mut self) -> Vec<Vec<u8>> {
                    self.0.events()
                }
            }
            let (b, mut all) = (read(), Vec::<(Vec<u8>, Vec<Vec<u8>>)>::new());
            let mut rest = &b[..];
            while let [kind, more @ ..] = rest {
                let n = if *kind == 1 { 3 + more[2] as usize } else { 2 + more[1] as usize };
                match kind {
                    1 => all.push((more[..n].to_vec(), vec![])),
                    2 => all.last_mut().unwrap().1.push(more[..n].to_vec()),
                    _ => panic!("{name}"),
                }
                rest = &more[n..];
            }
            let x = |s: &str| u8::from_str_radix(s, 16).unwrap();
            let v: Vec<u8> = n.replace("-fw-", ".").split('.').map(x).collect();
            let at = |i: usize| v.get(i).copied().unwrap_or(9);
            let version = vec![0, 0x37, at(0), at(1), at(2), at(3), at(4), at(5), at(6), 0];
            let mut a = Script(Intel { version, ..Intel::default() }, all, 0);
            let (r, _, log) = load(id(0x8087, 0x0A2A), &[(&name, b.clone())], &mut a);
            assert!(r.is_ok() && a.2 == a.1.len(), "{name}: {log:?}");
            seen += 1;
        } else if let Some(n) = name.strip_prefix("BT_RAM_CODE_MT").and_then(|n| n.strip_suffix("_hdr.bin")) {
            struct Flavour(MediaTek, u32, u32);
            impl Adapter for Flavour {
                fn control(&mut self, s: u64, b: &[u8]) -> Option<Vec<u8>> {
                    match s {
                        0x0004_1004_8002_63C0 => Some(self.1.to_le_bytes().to_vec()),
                        0x0004_0020_7001_63C0 => Some(self.2.to_le_bytes().to_vec()),
                        _ => self.0.control(s, b),
                    }
                }
                fn events(&mut self) -> Vec<Vec<u8>> {
                    self.0.events()
                }
            }
            let parts: Vec<_> = n.split('_').collect();
            let chip = u32::from_str_radix(parts[0], 16).unwrap();
            // It says of no section that it is there.
            let a = MediaTek { id: chip, patched: false, sent: vec![], asked: vec![vec![]; 2], reply: vec![], late: 0, alone: 0, registers: HashMap::new() };
            let mut a = Flavour(a, parts[2].parse::<u32>().unwrap() - 1, if parts[1] == "1a" { 0x80 } else { 0 });
            let b = read();
            let (r, _, log) = load(id(0x0E8D, 1), &[(&name, b.clone())], &mut a);
            assert!(r.is_ok() && a.0.patched, "{name}: {log:?}");
            // All that comes after its tables.
            let word = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as usize;
            let want: Vec<u8> = (0..word(44)).map(|i| 96 + 64 * i).flat_map(|t| b[word(t + 4)..][..word(t + 16)].to_vec()).collect();
            assert!(want.len() > 400_000 && a.0.sent == want, "{name}");
            seen += 1;
        } else if let Some(n) = name.strip_prefix("ramps_0x").and_then(|n| n.strip_suffix(".dfu")) {
            let (rom, mhz) = n.split_once('_').unwrap();
            let main = format!("AthrBT_0x{rom}.dfu");
            let (patch, ramps) = (std::fs::read(format!("{folder}/{main}")).unwrap(), read());
            let mut a = atheros(69, u32::from_str_radix(rom, 16).unwrap(), 0);
            a.version[12] = if mhz == "26" { 0 } else { 1 };
            let (.., log) = load(id(0x0CF3, 0x3004), &[(&main, patch.clone()), (&name, ramps.clone())], &mut a);
            assert!(a.sent == [patch, ramps].concat() && a.left == Some(10), "{name}: {log:?}");
            seen += 1;
        } else if let Some(n) = name.strip_prefix("rampatch_usb_").and_then(|n| n.strip_suffix(".bin")) {
            let settings = format!("nvm_usb_{n}.bin");
            let (patch, nvm) = (read(), std::fs::read(format!("{folder}/{settings}")).unwrap());
            let mut a = atheros(29, u32::from_str_radix(n, 16).unwrap(), 0);
            let r = load(id(0x0CF3, 0xE300), &[(&name, patch.clone()), (&settings, nvm.clone())], &mut a).0;
            // That of 2.1 is that of 2.0, and says so: Linux does not take
            // it either.
            if n == "00000201" {
                assert!(matches!(r, Err(Fault::Damaged(_))) && a.sent.is_empty());
            } else {
                assert!(r.is_ok() && a.sent == [patch, nvm].concat(), "{name}");
            }
            seen += 1;
        }
    }
    assert!(seen > 60, "{seen}");
}
use realtek::CHIPS;
