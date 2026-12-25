use std::cell::RefCell;
use std::collections::HashMap;
use std::vec;
use std::vec::Vec;

use super::*;

#[test]
fn caps_from_qemus_cap() {
    // QEMU: MQES 2047, CQR, TO 15, DSTRD 0, CSS NVM, MPSMIN 0.
    let c = caps(0x0020_0000_0F01_07FF | 1 << 37);
    assert_eq!(c, Caps { max_entries: 2048, stride: 0, timeout: 15, nvm: true, page: 4096 });
    assert_eq!(caps(1 << 48).page, 8192);
}

#[test]
fn doorbells() {
    assert_eq!(doorbell(0, 0, false), 0x1000);
    assert_eq!(doorbell(0, 0, true), 0x1004);
    assert_eq!(doorbell(0, 1, false), 0x1008);
    assert_eq!(doorbell(2, 1, true), 0x1000 + 3 * 16);
    assert_eq!(regs_len(0), 0x1010);
}

#[test]
fn commands() {
    let i = identify(1, 0, 0x5000);
    assert_eq!((i[0], i[10]), (0x06, 1));
    let cq = create_cq(1, 16, 0x6000);
    assert_eq!((cq[0], cq[10], cq[11]), (0x05, 15 << 16 | 1, 1));
    let sq = create_sq(1, 16, 0x7000, 1);
    assert_eq!((sq[0], sq[10], sq[11]), (0x01, 15 << 16 | 1, 1 << 16 | 1));
    assert_eq!(flush(1)[..2], [0, 1]);
    let l = log(2, 0x5000);
    assert_eq!((l[0], l[1], l[10]), (0x02, u32::MAX, 127 << 16 | 2));
    assert_eq!((deallocate(1, 0x5000)[0], deallocate(1, 0x5000)[11]), (9, 4));
    assert_eq!(range(2, 3), [0, 0, 0, 0, 3, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn completions_by_phase() {
    assert_eq!(cqe_done(9 | 1 << 16, true), Some((9, 0)));
    assert_eq!(cqe_done(9, true), None, "last round's entry");
    assert_eq!(cqe_done(9, false), Some((9, 0)));
    // Status: SCT 0, SC 0x80 (LBA out of range).
    assert_eq!(cqe_done(2 | 1 << 16 | 0x80 << 17, true), Some((2, 0x80)));
}

fn ns(nsze: u64, flbas: u8, formats: &[(usize, u8)]) -> [u8; 4096] {
    let mut p = [0u8; 4096];
    p[0..8].copy_from_slice(&nsze.to_le_bytes());
    p[26] = flbas;
    for &(i, lbads) in formats {
        p[128 + 4 * i + 2] = lbads;
    }
    // NLBAF: the last format there is.
    p[25] = formats.iter().map(|f| f.0 as u8).max().unwrap_or(0);
    p
}

#[test]
fn namespaces_and_their_blocks() {
    let blocks = |p: &[u8; 4096]| namespace(1, p, false).map(|n| (n.sectors, n.shift));
    assert_eq!(blocks(&ns(131072, 0, &[(0, 9)])), Some((131072, 0)));
    assert_eq!(blocks(&ns(16384, 1, &[(0, 9), (1, 12)])), Some((131072, 3)), "4 KiB blocks");
    assert_eq!(blocks(&ns(131072, 1, &[(0, 12), (1, 9)])), Some((131072, 0)));
    for lbads in [0, 8, 13, 32, 255] {
        assert_eq!(blocks(&ns(131072, 0, &[(0, lbads)])), None);
    }
    assert_eq!(blocks(&ns(0, 0, &[(0, 9)])), None, "no blocks");
    assert_eq!(blocks(&ns(u64::MAX, 0, &[(0, 12)])), Some((u64::MAX / 4096 * 8, 3)));
    // Format 17: the high bits of FLBAS (bits 5-6).
    let mut p = ns(8, 1 | 1 << 5, &[(17, 9)]);
    p[25] = 17; // NLBAF: formats 0 to 17
    assert_eq!(blocks(&p), Some((8, 0)));
    p[25] = 16;
    assert_eq!(blocks(&p), None, "a format past NLBAF");
}

#[test]
fn metadata_jinxed_takes() {
    let with = |ms: u16, flbas: u8, dps: u8, wide_guard| {
        let mut p = ns(64, flbas, &[(0, 9)]);
        p[128..130].copy_from_slice(&ms.to_le_bytes());
        p[29] = dps;
        namespace(1, &p, wide_guard).map(|n| (n.meta, n.inline, n.protected))
    };
    assert_eq!(with(8, 0, 0, false), Some((8, false, 0)));
    assert_eq!(with(64, 16, 0, true), Some((64, true, 0)));
    assert_eq!(with(8, 16, 1, true), Some((0, true, 1)), "the controller keeps it to itself");
    assert_eq!(with(64, 16, 9, false), Some((64, true, 1)));
    assert_eq!(with(16, 0, 1, true), None, "how much of it is protection is not known");
    assert_eq!(with(4, 0, 1, false), None);
    assert_eq!(with(129, 0, 0, false), None);
}

#[test]
fn the_controllers_model() {
    let mut p = [b' '; 4096];
    p[24..38].copy_from_slice(b"QEMU NVMe Ctrl");
    assert_eq!(model_str(&ctrl_model(&p)), "QEMU NVMe Ctrl");
}

// ----- a controller ----------------------------------------------------------

/// A namespace of the model: its number, IDENTIFY page, and blocks written
/// (with their metadata).
struct Space {
    id: u32,
    page: [u8; 4096],
    blocks: HashMap<u64, (Vec<u8>, Vec<u8>)>,
}

impl Space {
    fn new(id: u32, blocks: u64, lbads: u8, ms: u16, inline: bool, dps: u8) -> Space {
        let mut page = ns(blocks, (inline as u8) << 4, &[(0, lbads)]);
        page[128..130].copy_from_slice(&ms.to_le_bytes());
        page[29] = dps;
        Space { id, page, blocks: HashMap::new() }
    }
}

/// An NVMe controller, as the specification has it, and as strict as it
/// allows one to be.
struct Model {
    cap: u64,
    regs: HashMap<u64, u32>,
    spaces: Vec<Space>,
    mdts: u8,
    /// It has no list of its namespaces (NVMe 1.0).
    old: bool,
    /// Queues: (submission, completion, entries, head, tail, phase).
    queues: HashMap<u16, (u64, u64, u32, u32, u32, bool)>,
    cqs: HashMap<u16, (u64, u32)>,
    /// Commands from the `n`th on are not answered, until a reset; and it
    /// never gets ready again.
    deaf_at: Option<usize>,
    dead: bool,
    /// The next command's answer says so.
    status: u16,
    ran: Vec<Sqe>,
    freed: Vec<(u32, u64, u32)>,
    resets: usize,
}

#[derive(Clone, Copy)]
struct Fake(&'static RefCell<Model>);

impl Model {
    fn page(&self) -> u64 {
        4096 << (self.cap >> 48 & 0xF)
    }

    fn r64(&self, at: u64) -> u64 {
        self.regs[&at] as u64 | (self.regs[&(at + 4)] as u64) << 32
    }

    /// The pieces in memory of `len` bytes the entry points at.
    fn prps(&self, e: &Sqe, len: usize) -> Vec<(u64, usize)> {
        let (p, page) = (|i: usize| e[i] as u64 | (e[i + 1] as u64) << 32, self.page());
        assert_eq!(p(6) % 4, 0);
        let first = ((page - p(6) % page) as usize).min(len);
        let mut v = vec![(p(6), first)];
        let rest = len - first;
        let pages = (rest as u64).div_ceil(page);
        for i in 0..pages {
            let at = if pages == 1 { p(8) } else { unsafe { *((p(8) + 8 * i) as *const u64) } };
            assert!(at % page == 0 && at != 0, "a page of the list");
            v.push((at, (rest - (i * page) as usize).min(page as usize)));
        }
        if pages == 0 {
            assert_eq!(p(8), 0);
        }
        v
    }

    fn give(&self, e: &Sqe, data: &[u8]) {
        let mut at = 0;
        for (p, n) in self.prps(e, data.len()) {
            unsafe { core::ptr::copy_nonoverlapping(data[at..].as_ptr(), p as *mut u8, n) };
            at += n;
        }
    }

    fn take(&self, e: &Sqe, len: usize) -> Vec<u8> {
        self.prps(e, len).into_iter().flat_map(|(p, n)| unsafe { core::slice::from_raw_parts(p as *const u8, n) }.to_vec()).collect()
    }

    fn admin(&mut self, e: &Sqe) -> u16 {
        match e[0] as u8 {
            ADMIN_IDENTIFY => {
                let mut page = [0; 4096];
                match e[10] {
                    0 => match self.spaces.iter().find(|s| s.id == e[1]) {
                        Some(s) => page = s.page,
                        None => return 0x0B,
                    },
                    1 => {
                        page[24..64].copy_from_slice(b"MODEL OF AN SSD                         ");
                        page[77] = self.mdts;
                        page[516..520].copy_from_slice(&self.spaces.iter().map(|s| s.id).max().unwrap_or(0).to_le_bytes());
                        page[520] = 1 << 2;
                    }
                    2 if !self.old => {
                        let ids = self.spaces.iter().map(|s| s.id).filter(|&i| i > e[1]);
                        ids.enumerate().for_each(|(i, n)| page[4 * i..][..4].copy_from_slice(&n.to_le_bytes()));
                    }
                    _ => return 0x02,
                }
                self.give(e, &page);
            }
            ADMIN_CREATE_CQ | ADMIN_CREATE_SQ => {
                let (id, n, at) = (e[10] as u16, (e[10] >> 16) + 1, e[6] as u64 | (e[7] as u64) << 32);
                assert!(at % self.page() == 0 && e[11] & 1 == 1);
                if n < 2 || n > (self.cap as u32 & 0xFFFF) + 1 {
                    return 0x102;
                }
                if e[0] as u8 == ADMIN_CREATE_CQ {
                    self.cqs.insert(id, (at, n));
                } else {
                    let cq = self.cqs[&((e[11] >> 16) as u16)];
                    assert_eq!(cq.1, n, "one size, for this model");
                    self.queues.insert(id, (at, cq.0, n, 0, 0, true));
                }
            }
            ADMIN_LOG => {
                let mut log = [0; 512];
                (log[0], log[1], log[2], log[3]) = (4, 45, 1, 100);
                self.give(e, &log);
            }
            _ => return 0x01,
        }
        0
    }

    fn io(&mut self, e: &Sqe) -> u16 {
        let k = self.spaces.iter().position(|s| s.id == e[1]).expect("a namespace");
        let s = &self.spaces[k];
        let (bs, ms) = (1usize << s.page[130], s.page[128] as usize | (s.page[129] as usize) << 8);
        let (inline, pi) = (s.page[26] & 16 != 0, s.page[29] & 7 != 0);
        let size = u64::from_le_bytes(s.page[..8].try_into().unwrap());
        let (lba, n) = (e[10] as u64 | (e[11] as u64) << 32, (e[12] & 0xFFFF) as usize + 1);
        let act = e[12] >> 29 & 1 == 1;
        // What moves of the metadata: none when the controller makes it all.
        let moved = if pi && ms == 8 { 0 } else { ms };
        let unit = bs + if inline { moved } else { 0 };
        let at = e[4] as u64 | (e[5] as u64) << 32;
        match e[0] as u8 {
            IO_FLUSH => return 0,
            IO_DATASET => {
                assert_eq!((e[10], e[11]), (0, 4));
                let r = self.take(e, 16);
                self.freed.push((e[1], u64::from_le_bytes(r[8..].try_into().unwrap()), u32::from_le_bytes(r[4..8].try_into().unwrap())));
                return 0;
            }
            IO_READ | IO_WRITE => {}
            _ => return 0x01,
        }
        if lba + n as u64 > size {
            return 0x80;
        }
        assert!(self.mdts == 0 || (n * unit) as u64 <= self.page() << self.mdts, "past MDTS");
        assert!(at % 4 == 0 && (at != 0) == (!inline && moved > 0));
        assert_eq!(act, pi, "PRACT is asked where there is protection");
        assert!(!pi || e[14] == lba as u32, "the tag");
        if e[0] as u8 == IO_WRITE {
            let d = self.take(e, n * unit);
            for i in 0..n {
                let b = &d[i * unit..][..unit];
                let m = match inline {
                    true => b[bs..].to_vec(),
                    false if moved > 0 => unsafe { core::slice::from_raw_parts((at as usize + i * ms) as *const u8, ms) }.to_vec(),
                    false => vec![],
                };
                assert!(m.iter().all(|&x| x == 0), "nothing of anyone's in the metadata");
                self.spaces[k].blocks.insert(lba + i as u64, (b[..bs].to_vec(), m));
            }
        } else {
            let mut d = Vec::new();
            for i in 0..n {
                let (b, _) = self.spaces[k].blocks.get(&(lba + i as u64)).cloned().unwrap_or((vec![0; bs], vec![]));
                d.extend(b);
                match inline {
                    true => d.extend(vec![0xEE; moved]),
                    false => unsafe { core::ptr::write_bytes((at as usize + i * moved) as *mut u8, 0xEE, moved) },
                }
            }
            self.give(e, &d);
        }
        0
    }

    fn ring(&mut self, q: u16, tail: u32) {
        let mut s = self.queues[&q];
        assert!(tail < s.2);
        s.4 = tail;
        while s.3 != s.4 {
            let e = unsafe { read_volatile((s.0 + s.3 as u64 * 64) as *const Sqe) };
            s.3 = (s.3 + 1) % s.2;
            self.ran.push(e);
            if self.deaf_at.is_some_and(|n| self.ran.len() > n) {
                continue;
            }
            let status = if self.status != 0 { std::mem::take(&mut self.status) } else if q == 0 { self.admin(&e) } else { self.io(&e) };
            let slot = self.regs.entry(0x9000 + q as u64).or_insert(0);
            let at = s.1 + *slot as u64 * 16;
            *slot = (*slot + 1) % s.2;
            let wrapped = *slot == 0;
            unsafe { write_volatile((at + 12) as *mut u32, e[0] >> 16 | (s.5 as u32) << 16 | (status as u32) << 17) };
            s.5 ^= wrapped;
        }
        self.queues.insert(q, s);
    }
}

impl Regs for Fake {
    fn r8(&self, _: u64) -> u8 {
        panic!("registers are of 32 bits")
    }
    fn w8(&self, _: u64, _: u8) {
        panic!("registers are of 32 bits")
    }
    fn r16(&self, _: u64) -> u16 {
        panic!("registers are of 32 bits")
    }
    fn w16(&self, _: u64, _: u16) {
        panic!("registers are of 32 bits")
    }
    fn r32(&self, at: u64) -> u32 {
        let m = self.0.borrow();
        match at {
            CAP => m.cap as u32,
            4 => (m.cap >> 32) as u32,
            _ => m.regs.get(&at).copied().unwrap_or(0),
        }
    }
    fn w32(&self, at: u64, v: u32) {
        let mut m = self.0.borrow_mut();
        m.regs.insert(at, v);
        if at == CC {
            m.queues.clear();
            m.cqs.clear();
            m.regs.insert(0x9000, 0);
            m.regs.insert(0x9001, 0);
            let on = v & 1 == 1 && !m.dead;
            m.regs.insert(CSTS, on as u32);
            if v & 1 == 1 {
                assert_eq!(v, 1 | (m.cap >> 48 & 0xF) as u32 * 128 | 6 << 16 | 4 << 20);
                let n = m.regs[&AQA];
                assert_eq!(n >> 16, n & 0xFFFF);
                let q = (m.r64(ASQ), m.r64(ACQ), (n & 0xFFFF) + 1, 0, 0, true);
                assert!(q.0 % m.page() == 0 && q.1 % m.page() == 0);
                m.queues.insert(0, q);
                m.resets += 1;
                m.deaf_at = m.deaf_at.filter(|_| m.resets == 1);
            }
        } else if at >= 0x1000 {
            let step = 4 << (m.cap >> 32 & 0xF);
            assert_eq!((at - 0x1000) % step, 0);
            let k = (at - 0x1000) / step;
            if k % 2 == 0 {
                m.ring((k / 2) as u16, v);
            }
        }
    }
    fn delay(&self, _: u32) {}
}

/// A controller with `spaces`; its CAP has these MQES, DSTRD and MPSMIN.
fn model(spaces: Vec<Space>, (mqes, dstrd, mpsmin): (u64, u64, u64), mdts: u8) -> Fake {
    let cap = mqes | 4 << 24 | dstrd << 32 | 1 << 37 | mpsmin << 48;
    Fake(std::boxed::Box::leak(std::boxed::Box::new(RefCell::new(Model {
        cap,
        regs: HashMap::new(),
        spaces,
        mdts,
        old: false,
        queues: HashMap::new(),
        cqs: HashMap::new(),
        deaf_at: None,
        dead: false,
        status: 0,
        ran: vec![],
        freed: vec![],
        resets: 0,
    }))))
}

/// `n` frames in a row that are not aligned to more than a page.
fn memory(n: u64) -> Option<u64> {
    let v = std::boxed::Box::leak(vec![0xA5u8; (n as usize + 32) * 4096].into_boxed_slice());
    Some((v.as_ptr() as u64).next_multiple_of(65536) + 4096)
}

fn start(f: Fake) -> Ctrl<Fake> {
    Ctrl::detect(|_| Some(f), memory).expect("it starts")
}

fn bytes(n: usize, seed: usize) -> Vec<u8> {
    (0..n).map(|i| (i * 7 + i / 512 + seed) as u8).collect()
}

/// Every form of block, on controllers of every kind: what is written is
/// read back, in runs of every length.
#[test]
fn blocks_of_every_form() {
    for kind in [(2047, 0, 0), (1, 0, 0), (15, 2, 0), (63, 5, 1), (4, 1, 4)] {
        for mdts in [0, 1, 5] {
            for (lbads, ms, inline, dps) in
                [(9, 0, false, 0), (12, 0, false, 0), (12, 8, false, 0), (9, 8, true, 0), (12, 64, true, 0), (9, 8, true, 1), (12, 8, false, 2), (12, 64, false, 1), (9, 16, true, 3)]
            {
                let f = model(vec![Space::new(1, 1 << 30, lbads, ms, inline, dps)], kind, mdts);
                let mut c = start(f);
                assert_eq!(c.model(), "MODEL OF AN SSD");
                let mut out = [None; 2];
                assert_eq!(c.namespaces(&mut out), (1, 0));
                let ns = out[0].unwrap();
                let per = 1 << (lbads - 9);
                assert_eq!((ns.sectors, 1 << ns.shift), ((1 << 30) * per, per));
                let far = ns.sectors - 1024;
                for (seed, sectors) in [8, 16, 24, 128, 136, 400].into_iter().enumerate() {
                    let d = bytes(sectors * SECTOR, seed);
                    c.write(&ns, far + 8, &d).unwrap();
                    let mut b = vec![0; d.len()];
                    c.read(&ns, far + 8, &mut b).unwrap();
                    assert!(b == d, "{kind:?} {lbads} {ms} {inline} {dps} {sectors}");
                }
                assert!(c.write(&ns, ns.sectors - 8, &bytes(16 * SECTOR, 1)).is_err(), "past its end");
                c.discard(&ns, far, 64).unwrap();
                assert_eq!(f.0.borrow().freed, [(1, far / per, 64 / per as u32)]);
                let h = c.health().unwrap();
                assert_eq!((h.good, h.celsius, h.left), (false, Some(28), Some(100)));
                c.flush(&ns).unwrap();
            }
        }
    }
}

#[test]
fn several_namespaces() {
    for old in [false, true] {
        let spaces = [(1, 9, 0), (2, 13, 0), (3, 12, 0), (5, 12, 8), (9, 9, 0)].map(|(id, l, m)| Space::new(id, 1 << 20, l, m, false, 0));
        let f = model(spaces.into(), (127, 0, 0), 0);
        f.0.borrow_mut().old = old;
        let mut c = start(f);
        let mut out = [None; 4];
        assert_eq!(c.namespaces(&mut out), (4, 1));
        assert_eq!(out.map(|n| n.unwrap().id), [1, 3, 5, 9]);
        for (i, n) in out.iter().flatten().enumerate() {
            c.write(n, 0, &bytes(4096, i)).unwrap();
        }
        for (i, n) in out.iter().flatten().enumerate() {
            let mut b = [0; 4096];
            c.read(n, 0, &mut b).unwrap();
            assert!(b[..] == bytes(4096, i));
        }
        let mut two = [None; 2];
        assert_eq!(c.namespaces(&mut two).0, 2);
    }
    // One with none.
    assert_eq!(start(model(vec![], (127, 0, 0), 0)).namespaces(&mut [None; 4]), (0, 0));
}

#[test]
fn a_controller_that_stops_answering_is_started_again() {
    let f = model(vec![Space::new(1, 4096, 9, 0, false, 0)], (127, 0, 0), 0);
    let mut c = start(f);
    let mut out = [None; 1];
    c.namespaces(&mut out);
    let ns = out[0].unwrap();
    c.write(&ns, 5, &[7; 512]).unwrap();
    f.0.borrow_mut().status = 0x281;
    assert!(c.read(&ns, 5, &mut [0; 512]).is_err(), "a block it cannot read");
    let ran = f.0.borrow().ran.len();
    f.0.borrow_mut().deaf_at = Some(ran);
    assert!(c.read(&ns, 5, &mut [0; 512]).is_err());
    let mut b = [0; 512];
    c.read(&ns, 5, &mut b).unwrap();
    assert_eq!((b, f.0.borrow().resets), ([7; 512], 2));
    // It does not start again: it is not asked again.
    let ran = f.0.borrow().ran.len();
    (f.0.borrow_mut().deaf_at, f.0.borrow_mut().resets, f.0.borrow_mut().dead) = (Some(ran), 0, true);
    assert!(c.read(&ns, 5, &mut b).is_err());
    let ran = f.0.borrow().ran.len();
    assert!(c.write(&ns, 5, &b).is_err());
    assert_eq!(f.0.borrow().ran.len(), ran);
}

#[test]
fn controllers_jinxed_cannot_drive() {
    for (kind, nvm) in [((0, 0, 0), true), ((127, 0, 5), true), ((127, 0, 0), false)] {
        let f = model(vec![], kind, 0);
        if !nvm {
            f.0.borrow_mut().cap &= !(1 << 37);
        }
        assert!(Ctrl::detect(|_| Some(f), memory).is_none());
    }
    let f = model(vec![], (127, 0, 0), 0);
    f.0.borrow_mut().dead = true;
    assert!(Ctrl::detect(|_| Some(f), memory).is_none(), "never ready");
    f.0.borrow_mut().dead = false;
    assert!(Ctrl::detect(|_| Some(f), |_| None).is_none(), "no memory");
    assert!(Ctrl::detect(|n| (n <= 4096).then_some(f), memory).is_none(), "its doorbells are not there");
}
