use core::cell::RefCell;
use std::vec;
use std::vec::Vec;

use super::*;

/// The registers of both BARs (the codec's in the first 256 bytes), and what
/// was written to the codec.
struct Model {
    regs: [u8; 512],
    codec: Vec<(u64, u16)>,
    ready: bool,
    taken: bool,
    /// Always as if a buffer was never done being reset.
    stuck: bool,
    /// A ring was reset while it went, or a codec was asked something without
    /// being taken first.
    rude: bool,
}

#[derive(Clone, Copy)]
struct Wires<'a>(&'a RefCell<Model>, u64);

impl Wires<'_> {
    fn get<const N: usize>(&self, at: u64) -> [u8; N] {
        let m = self.0.borrow();
        core::array::from_fn(|i| m.regs[(self.1 + at) as usize + i])
    }

    fn put(&self, at: u64, b: &[u8]) {
        let at = (self.1 + at) as usize;
        self.0.borrow_mut().regs[at..at + b.len()].copy_from_slice(b);
    }
}

impl Regs for Wires<'_> {
    fn r8(&self, at: u64) -> u8 {
        if self.1 != 0 && at == CODEC_BUSY {
            self.0.borrow_mut().taken = true;
        }
        self.get::<1>(at)[0]
    }

    fn w8(&self, at: u64, v: u8) {
        if matches!(at, 0x0B | 0x1B) && v & CONTROL_RESET != 0 {
            // One that goes ends only when it is told to, and says so.
            let halted = self.r16(at - 0x0B + STATUS) & STATUS_HALTED != 0 || self.r16(at - 0x0B + SIS_STATUS) & STATUS_HALTED != 0;
            self.0.borrow_mut().rude |= !halted || self.r8(at) & CONTROL_RUN != 0;
        }
        let done = matches!(at, 0x0B | 0x1B) && v & CONTROL_RESET != 0 && !self.0.borrow().stuck;
        self.put(at, &[if done { 0 } else { v }]);
    }

    fn r16(&self, at: u64) -> u16 {
        if self.1 == 0 {
            let mut m = self.0.borrow_mut();
            m.rude |= !core::mem::take(&mut m.taken);
        }
        u16::from_le_bytes(self.get(at))
    }

    fn w16(&self, at: u64, v: u16) {
        if self.1 == 0 {
            let mut m = self.0.borrow_mut();
            m.taken = false;
            m.codec.push((at, v));
        }
        self.put(at, &v.to_le_bytes());
    }

    fn r32(&self, at: u64) -> u32 {
        if at == GLOBAL_STATUS {
            return (self.0.borrow().ready as u32) << 8;
        }
        u32::from_le_bytes(self.get(at))
    }

    fn w32(&self, at: u64, v: u32) {
        self.put(at, &v.to_le_bytes());
    }

    fn delay(&self, _: u32) {}
}

fn model() -> RefCell<Model> {
    let mut regs = [0; 512];
    // Its rings stand, its codec is awake, an ALC650.
    for ring in [PI, PO] {
        regs[256 + ring as usize + STATUS as usize] = STATUS_HALTED as u8;
        regs[256 + ring as usize + SIS_STATUS as usize] = STATUS_HALTED as u8;
    }
    regs[POWER as usize] = 0xF;
    regs[VENDOR as usize..][..4].copy_from_slice(&[0x4C, 0x41, 0x20, 0x47]);
    RefCell::new(Model { regs, codec: vec![], ready: true, taken: false, stuck: false, rude: false })
}

/// Memory below 4 GiB is not to be had in a test: what the card is told is
/// the lower half of the address.
fn memory() -> u64 {
    vec![0u64; BYTES as usize / 8].leak().as_ptr() as u64
}

fn start(m: &RefCell<Model>, kind: Kind) -> Option<Ac97<Wires<'_>>> {
    unsafe { Ac97::new(Wires(m, 0), Wires(m, 256), kind, memory(), memory()) }
}

#[test]
fn which_kind() {
    assert_eq!(Kind::of((0x8086, 0x2415)), Some(Kind::Ports));
    assert_eq!(Kind::of((0x8086, 0x266E)), Some(Kind::Memory));
    assert_eq!(Kind::of((0x1039, 0x7012)), Some(Kind::Sis));
    assert_eq!(Kind::of((0x10DE, 0x0059)), Some(Kind::Ports));
    assert_eq!(Kind::of((0x1022, 0x746D)), Some(Kind::Ports));
    assert_eq!(Kind::of((0x8086, 0x7195)), None);
    assert_eq!(Kind::of((0x1022, 0x2415)), None);
}

#[test]
fn it_starts_and_plays() {
    for (kind, len, status) in [(Kind::Ports, 960, 0x16), (Kind::Memory, 960, 0x16), (Kind::Sis, 1920, 0x18)] {
        let m = model();
        let mut c = start(&m, kind).unwrap();
        let bm = Wires(&m, 256);
        assert_eq!(bm.r32(0x10), c.base as u32);
        assert_eq!(unsafe { *(c.base as *const [u32; 4]) }, [c.base as u32 + 4096, len, c.base as u32 + 4096 + 1920, len]);
        assert_eq!(m.borrow().codec[..2], [(0, 0), (2, 0)]);
        assert_eq!(bm.r32(0x4C) & 1, (kind == Kind::Sis) as u32);
        // It stands: it starts after the buffer it is at, with four more.
        bm.w16(status, STATUS_HALTED);
        let mut mixed = 0;
        c.tick(|_| mixed += 1);
        assert_eq!((mixed, bm.r8(0x15), bm.r8(0x1B)), (4, 4, CONTROL_RUN));
        assert_eq!(bm.r16(status), STATUS_CLEAR);
        // It is at the third.
        bm.w16(status, 0);
        bm.w8(0x14, 2);
        c.tick(|_| mixed += 1);
        assert_eq!((mixed, bm.r8(0x15)), (6, 6));
    }
}

#[test]
fn it_hears() {
    let m = model();
    let mut c = start(&m, Kind::Ports).unwrap();
    let bm = Wires(&m, 256);
    let mut n = 0;
    // Its ring is reset first, over two ticks.
    (0..3).for_each(|_| c.record(true, |_| panic!()));
    assert_eq!((bm.r32(0), bm.r8(0x0B), bm.r8(5)), (c.heard as u32, CONTROL_RUN, 31));
    // One that says it is where no buffer is.
    bm.w8(4, 0xFF);
    c.record(true, |b| n += b.len());
    assert_eq!(n, 31 * 960);
    assert_eq!(bm.r8(5), 30);
    // It stops, then it is reset, then it may start again.
    bm.w16(STATUS, 0);
    c.record(false, |_| panic!());
    assert_eq!((c.mic, bm.r8(0x0B)), (Mic::Stops(0), 0));
    c.record(true, |_| panic!());
    assert_eq!((c.mic, bm.r8(0x0B)), (Mic::Stops(1), 0));
    bm.w16(STATUS, STATUS_HALTED);
    (0..2).for_each(|_| c.record(true, |_| panic!()));
    assert_eq!(c.mic, Mic::Off);
    c.record(true, |_| panic!());
    assert_eq!((c.mic, bm.r8(0x0B)), (Mic::On(0), CONTROL_RUN));
    assert!(!m.borrow().rude);
    // One that never says that it stopped is not waited for for ever, and
    // one that is never done being reset does not start.
    m.borrow_mut().stuck = true;
    bm.w16(STATUS, 0);
    (0..200).for_each(|i| c.record(i > 0, |_| panic!()));
    assert_eq!(c.mic, Mic::Resets);
}

#[test]
fn it_is_polite() {
    for (kind, status) in [(Kind::Ports, STATUS), (Kind::Sis, SIS_STATUS)] {
        let m = model();
        // It played on.
        Wires(&m, 256).w8(PO + CONTROL, CONTROL_RUN);
        assert!(start(&m, kind).is_some());
        assert!(!m.borrow().rude);
        assert_eq!(Wires(&m, 256).r16(PO + status), STATUS_HALTED);
    }
}

/// Analog Devices': both jacks get the front pair.
#[test]
fn the_right_jack() {
    let m = model();
    assert!(start(&m, Kind::Ports).is_some());
    assert!(m.borrow().codec.iter().all(|w| w.0 != AD_MISC && w.0 != SURROUND_VOLUME));
    let m = model();
    m.borrow_mut().regs[VENDOR as usize..][..4].copy_from_slice(&[0x44, 0x41, 0x70, 0x53]);
    m.borrow_mut().regs[AD_MISC as usize] = 0x21;
    assert!(start(&m, Kind::Ports).is_some());
    let m = m.borrow();
    assert!(m.codec.contains(&(AD_MISC, 0x0401)) && m.codec.contains(&(SURROUND_VOLUME, 0)));
}

#[test]
fn one_that_does_not_answer() {
    for (kind, works) in [(Kind::Ports, false), (Kind::Memory, true), (Kind::Sis, false)] {
        let m = model();
        m.borrow_mut().ready = false;
        assert_eq!(start(&m, kind).is_some(), works, "{kind:?}");
        // Nor is there a codec.
        for none in [0, 0xFF] {
            let m = model();
            m.borrow_mut().ready = false;
            m.borrow_mut().regs[VENDOR as usize..][..4].fill(none);
            assert!(start(&m, kind).is_none());
        }
        let m = model();
        m.borrow_mut().stuck = true;
        assert!(start(&m, kind).is_none());
    }
}
