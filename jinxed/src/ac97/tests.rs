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
    /// Always as if a buffer was never done being reset.
    stuck: bool,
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
        self.get::<1>(at)[0]
    }

    fn w8(&self, at: u64, v: u8) {
        let done = matches!(at, 0x0B | 0x1B) && v & CONTROL_RESET != 0 && !self.0.borrow().stuck;
        self.put(at, &[if done { 0 } else { v }]);
    }

    fn r16(&self, at: u64) -> u16 {
        u16::from_le_bytes(self.get(at))
    }

    fn w16(&self, at: u64, v: u16) {
        if self.1 == 0 {
            self.0.borrow_mut().codec.push((at, v));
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
    RefCell::new(Model { regs: [0; 512], codec: vec![], ready: true, stuck: false })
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
    c.record(true, |_| panic!());
    assert_eq!((bm.r32(0), bm.r8(0x0B), bm.r8(5)), (c.heard as u32, CONTROL_RUN, 31));
    // One that says it is where no buffer is.
    bm.w8(4, 0xFF);
    c.record(true, |b| n += b.len());
    assert_eq!(n, 31 * 960);
    assert_eq!(bm.r8(5), 30);
    c.record(false, |_| panic!());
    assert!(c.read.is_none());
}

#[test]
fn one_that_does_not_answer() {
    for (kind, works) in [(Kind::Ports, false), (Kind::Memory, true), (Kind::Sis, false)] {
        let m = model();
        m.borrow_mut().ready = false;
        assert_eq!(start(&m, kind).is_some(), works, "{kind:?}");
        let m = model();
        m.borrow_mut().stuck = true;
        assert!(start(&m, kind).is_none());
    }
}
