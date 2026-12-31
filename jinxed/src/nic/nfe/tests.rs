//! A model of an nForce's network port, of each kind of ring, strict about
//! what a driver may do: the driver's own code runs on it.

use std::boxed::Box;
use std::cell::RefCell;
use std::vec;
use std::vec::Vec;

use super::*;

struct State {
    chip: Chip,
    r: Vec<u32>,
    /// Its PHY's registers and place.
    phy: [u16; 32],
    at: u32,
    /// What the other end offers (5 and 10); None: no cable.
    cable: Option<(u16, u16)>,
    mute: bool,
    /// Off the bus: all its bits are ones.
    gone: bool,
    master: bool,
    /// It takes no more frames to send.
    stuck: bool,
    resets: u32,
    /// Where the card is in each ring.
    rx: usize,
    tx: usize,
    sent: Vec<Vec<u8>>,
    waited: u32,
}

#[derive(Clone, Copy)]
struct Card(&'static RefCell<State>);

const MAC_IS: [u8; 6] = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
const IDS: [(u16, u8); 8] = [(0x0066, 0xA1), (0x00DF, 0xA2), (0x0057, 0xA3), (0x0269, 0xA3), (0x0269, 0xA1), (0x0373, 0xA3), (0x03EF, 0xA2), (0x0AB0, 0xB1)];

fn card((id, rev): (u16, u8)) -> Card {
    let chip = chip(id, rev).unwrap();
    let mut r = vec![0; 0x400];
    // As a firmware that started from the network left it.
    let (low, high) = if chip.backwards() { (0x2233_4455, 0x0211) } else { (0x3322_1102, 0x5544) };
    for (at, v) in [(ADDRESS, low), (ADDRESS + 4, high), (TX_CONTROL, ON), (RX_CONTROL, ON), (INT_MASK, !0), (POWER_2, 0xF11), (PHY_SIDE, 1 << 28 | 1 << 8)] {
        r[at as usize / 4] = v;
    }
    let mut phy = [0; 32];
    phy[15] = if chip.ring() == Ring::V1 { 0 } else { 0x3000 };
    Card(Box::leak(Box::new(RefCell::new(State {
        chip,
        r,
        phy,
        at: 9,
        cable: Some((0xCDE1, 0x3800)),
        mute: false,
        gone: false,
        master: false,
        stuck: false,
        resets: 0,
        rx: 0,
        tx: 0,
        sent: vec![],
        waited: 0,
    }))))
}

impl State {
    fn get(&self, at: u64) -> u32 {
        self.r[at as usize / 4]
    }

    fn put(&mut self, at: u64, v: u32) {
        self.r[at as usize / 4] = v;
    }

    fn desc(&self, ring: u64, high: u64, i: usize) -> *mut u32 {
        let size = if self.chip.ring() == Ring::V3 { 16 } else { 8 };
        (((self.get(high) as u64) << 32 | self.get(ring) as u64) + (size * i) as u64) as *mut u32
    }

    /// The buffer and the last word of a descriptor.
    ///
    /// # Safety
    /// `d` is the driver's.
    unsafe fn read(&self, d: *mut u32) -> (u64, *mut u32) {
        match self.chip.ring() {
            Ring::V3 => {
                assert_eq!(*d.add(2), 0);
                ((*d as u64) << 32 | *d.add(1) as u64, d.add(3))
            }
            // (The test's memory is above 4 GiB: `frames` keeps the rest.)
            _ => (self.get(RX_RING_HIGH) as u64 * (1 << 32) | *d as u64, d.add(1)),
        }
    }

    fn wrote(&mut self, at: u64, v: u32) {
        match at {
            CONTROL if v & RESET != 0 => {
                assert_eq!((self.get(TX_CONTROL), self.get(RX_CONTROL)), (0, 0), "stopped before a reset");
                self.resets += 1;
                (self.rx, self.tx) = (0, 0);
            }
            CONTROL => {
                let kind = [0, 0x2100, 0x2200][self.chip.ring() as usize];
                assert!(v & 0xFF00 == kind || v & (KICK | GO) == 0);
                if v & KICK != 0 {
                    self.transmit();
                }
            }
            RX_CONTROL | TX_CONTROL if v & ON != 0 => {
                assert!(self.master && self.resets > 0);
                assert_eq!(self.get(RING_SIZES), 255 << 16 | 255);
                assert_eq!(self.get(POWER) & (1 << 15 | 1 << 8), 1 << 15 | 1 << 8);
                assert_eq!((self.get(INT_MASK), self.get(WAKE)), (0, 0));
                assert_eq!(self.get(STATUS), self.at << 24 | 0x14_0000);
                assert_eq!((self.get(ADDRESS), self.get(ADDRESS + 4)), (0x3322_1102, 0x5544), "in order");
                if self.chip.sleeper() {
                    let late = matches!(self.chip.device, 0x0269) && self.chip.rev == 0xA3;
                    assert_eq!((self.get(POWER_2), self.get(MAC_RESET)), (late as u32, 0));
                }
            }
            PHY_CONTROL if v == PHY_BUSY => {}
            PHY_CONTROL if self.mute => self.put(PHY_CONTROL, v | PHY_BUSY),
            PHY_CONTROL => self.mdio(v),
            _ => {}
        }
    }

    fn mdio(&mut self, v: u32) {
        if v >> 5 & 31 != self.at {
            return self.put(PHY_STATUS, PHY_ERROR);
        }
        self.put(PHY_STATUS, 0);
        let reg = (v & 31) as usize;
        if v & PHY_WRITE != 0 {
            self.phy[reg] = self.get(PHY_DATA) as u16;
            return;
        }
        let asked = self.phy[0] & 1 << 12 != 0;
        let gigabit = (self.phy[15] != 0) as u16;
        let out = match reg {
            1 => 0x7849 | gigabit << 8 | if self.cable.is_some() && asked { 0x24 } else { 0 },
            5 => self.cable.unwrap_or_default().0,
            10 => self.cable.unwrap_or_default().1,
            _ => self.phy[reg],
        };
        self.put(PHY_DATA, out as u32);
    }

    fn transmit(&mut self) {
        while self.get(TX_CONTROL) & ON != 0 && !self.stuck {
            // SAFETY: the driver's ring and buffers, in memory of the test.
            unsafe {
                let (at, last) = self.read(self.desc(TX_RING, TX_RING_HIGH, self.tx));
                let v = *last;
                if v & OWNED == 0 {
                    break;
                }
                assert_eq!(v & 0x7FFF_0000, if self.chip.ring() == Ring::V1 { 1 << 16 } else { 1 << 29 });
                self.sent.push(core::slice::from_raw_parts(at as *const u8, (v & 0xFFFF) as usize + 1).to_vec());
                *last = v & !OWNED;
            }
            self.tx = (self.tx + 1) % N;
        }
    }
}

impl Card {
    /// A frame comes, with these flags and so many bytes, it says.
    fn comes_as(&self, frame: &[u8], what: u32) -> bool {
        let mut m = self.0.borrow_mut();
        if m.get(RX_CONTROL) & ON == 0 {
            return false;
        }
        // SAFETY: the driver's ring and buffers, in memory of the test.
        unsafe {
            let (at, last) = m.read(m.desc(RX_RING, RX_RING_HIGH, m.rx));
            if *last & OWNED == 0 {
                return false;
            }
            assert_eq!(*last, OWNED | BUF as u32);
            core::ptr::copy_nonoverlapping(frame.as_ptr(), at as *mut u8, frame.len());
            *last = what;
        }
        m.rx = (m.rx + 1) % N;
        true
    }

    fn valid(&self) -> u32 {
        if self.0.borrow().chip.ring() == Ring::V1 { 1 << 16 } else { 1 << 29 }
    }

    fn comes(&self, frame: &[u8]) -> bool {
        self.comes_as(frame, self.valid() | frame.len() as u32)
    }
}

impl Regs for Card {
    fn r8(&self, _: u64) -> u8 {
        unreachable!()
    }
    fn w8(&self, _: u64, _: u8) {
        unreachable!()
    }
    fn r16(&self, _: u64) -> u16 {
        unreachable!()
    }
    fn w16(&self, _: u64, _: u16) {
        unreachable!()
    }
    fn r32(&self, at: u64) -> u32 {
        assert_eq!(at % 4, 0);
        let m = self.0.borrow();
        if m.gone { !0 } else { m.get(at) }
    }
    fn w32(&self, at: u64, v: u32) {
        assert_eq!(at % 4, 0);
        let mut m = self.0.borrow_mut();
        m.put(at, v);
        m.wrote(at, v);
    }
    fn delay(&self, us: u32) {
        self.0.borrow_mut().waited += us;
    }
}

/// Zeroed frames of the test, at the start of a page: all in the same 4 GiB,
/// for rings that only have half of an address.
fn frames(pages: u64) -> Option<u64> {
    use std::sync::atomic::AtomicUsize;
    use std::sync::OnceLock;
    static ALL: OnceLock<usize> = OnceLock::new();
    static USED: AtomicUsize = AtomicUsize::new(0);
    const LEN: usize = 32 << 20;
    // Twice as much: one half or the other crosses no 4 GiB.
    let all = *ALL.get_or_init(|| {
        let at = (vec![0u8; 2 * LEN + 4096].leak().as_ptr() as usize).next_multiple_of(4096);
        if at >> 32 == (at + LEN - 1) >> 32 { at } else { at + LEN }
    });
    let at = USED.fetch_add(pages as usize * 4096, Ordering::Relaxed);
    assert!(at + pages as usize * 4096 <= LEN);
    Some((all + at) as u64)
}

fn try_again(c: Card, last: [u8; 6]) -> Option<Nfe<Card>> {
    let chip = c.0.borrow().chip;
    Nfe::start(chip, c, last, frames, || {
        assert!(c.0.borrow().resets > 0, "it still knows the firmware's rings");
        c.0.borrow_mut().master = true;
    })
}

fn try_start(c: Card) -> Option<Nfe<Card>> {
    try_again(c, [0; 6])
}

fn start(which: (u16, u8)) -> (Nfe<Card>, Card) {
    let c = card(which);
    let mut d = try_start(c).unwrap();
    assert!(d.link());
    (d, c)
}

#[test]
fn frames_both_ways_and_round_the_rings() {
    for which in IDS {
        let (mut d, c) = start(which);
        assert_eq!(d.mac(), MAC_IS);
        for n in 0..600usize {
            let frame: Vec<u8> = (0..60 + n * 2 % 1455).map(|i| (i + n) as u8).collect();
            assert!(d.send(&frame), "{which:x?}");
            assert_eq!(c.0.borrow_mut().sent.pop().unwrap(), frame);
            assert!(c.comes(&frame));
            let mut got = vec![];
            d.receive(|f| got.push(f.to_vec()));
            assert_eq!(got, [frame]);
        }
    }
}

#[test]
fn a_burst_fills_the_ring() {
    for which in [IDS[0], IDS[1], IDS[7]] {
        let (mut d, c) = start(which);
        for _ in 0..3 {
            assert_eq!((0..1000).take_while(|i| c.comes(&[*i as u8; 100])).count(), N);
            let mut got = 0;
            d.receive(|f| {
                assert_eq!(f, [got as u8; 100]);
                got += 1;
            });
            assert_eq!(got, N);
        }
    }
}

#[test]
fn bad_frames_are_dropped() {
    for which in [IDS[0], IDS[1], IDS[7]] {
        let (mut d, c) = start(which);
        let ok = c.valid();
        // Not one, a bad one, too long, too short, and nothing to fix.
        for what in [100, ok | RX_BAD | 100, ok | 0x3FFF, ok | 1519, ok | 13, ok, ok | 0x6304 << 16] {
            assert!(c.comes_as(&[1; 100], what));
        }
        // An error that is none, but for a byte.
        assert!(c.comes_as(&[2; 101], ok | 0x6304 << 16 | 101));
        assert!(c.comes(&[3; 100]));
        let mut got = vec![];
        d.receive(|f| got.push(f.to_vec()));
        assert_eq!(got, [[2; 100], [3; 100]]);
    }
}

#[test]
fn a_full_ring_to_send_waits_for_the_card() {
    for which in [IDS[0], IDS[7]] {
        let (mut d, c) = start(which);
        c.0.borrow_mut().stuck = true;
        assert_eq!((0..1000).take_while(|_| d.send(&[1; 60])).count(), TX_BUFS);
        assert!(!d.has_room());
        c.0.borrow_mut().stuck = false;
        // It is told again, if it did not see them.
        assert!(d.link());
        assert_eq!(c.0.borrow().sent.len(), TX_BUFS);
        assert!(d.send(&[1; 60]) && !d.send(&[]) && !d.send(&[0; BUF + 1]));
        // If it never goes on, it is started again, but not for ever.
        c.0.borrow_mut().stuck = true;
        let resets = c.0.borrow().resets;
        for _ in 0..200 {
            c.0.borrow_mut().waited = 0;
            d.link();
            d.send(&[1; 60]);
            assert!(c.0.borrow().waited < 30_000);
        }
        let more = if c.0.borrow().chip.sleeper() { 6 } else { 3 };
        assert_eq!(c.0.borrow().resets, resets + more);
        assert!(!d.has_room() && !d.link());
    }
}

#[test]
fn the_link_comes_and_goes() {
    let c = card(IDS[7]);
    c.0.borrow_mut().cable = None;
    let mut d = try_start(c).unwrap();
    assert!(!d.link() && !c.comes(&[1; 60]));
    for (cable, side, misc, speed, setup) in [
        ((0xCDE1, 0x3800), 2, 0, 0x1_0032, 0x14_050F),
        ((0x4181, 0), 1, 0, 0x1_0064, 0x16_070F),
        ((0x4081, 0), 1 << 8 | 1, 2, 0x1_0064, 0x16_070F),
        ((0x4061, 0), 0, 0, 0x1_03E8, 0x16_070F),
        ((0x0021, 0), 1 << 8, 2, 0x1_03E8, 0x16_070F),
    ] {
        c.0.borrow_mut().cable = Some(cable);
        assert!(d.link() && c.comes(&[1; 60]) && d.send(&[1; 60]));
        let m = c.0.borrow();
        assert_eq!(m.get(PHY_SIDE), 1 << 28 | side);
        assert_eq!((m.get(MISC), m.get(LINK_SPEED), m.get(SETUP_1)), (0x3B_0F3C | misc, speed, setup));
    }
    c.0.borrow_mut().cable = None;
    assert!(!d.link() && !d.link() && !c.comes(&[1; 60]));
    // What was to be sent goes out once it is back.
    c.0.borrow_mut().sent.clear();
    assert!(d.send(&[7; 60]) && c.0.borrow().sent.is_empty());
    c.0.borrow_mut().cable = Some((0xCDE1, 0));
    assert!(d.link());
    d.link();
    assert_eq!(c.0.borrow().sent, [[7; 60]]);
}

#[test]
fn the_address_outlives_a_sleep() {
    for which in [IDS[0], IDS[7]] {
        // The registers have it in order now: read as the firmware leaves
        // it, it would be another one.
        let (_, c) = start(which);
        assert_eq!(try_again(c, MAC_IS).unwrap().mac(), MAC_IS);
        c.0.borrow_mut().put(ADDRESS, 0);
        c.0.borrow_mut().put(ADDRESS + 4, 0);
        assert!(try_start(c).is_none());
    }
}

#[test]
fn cards_that_are_gone_or_mute() {
    let c = card(IDS[2]);
    c.0.borrow_mut().gone = true;
    assert!(try_start(c).is_none());
    let c = card(IDS[2]);
    c.0.borrow_mut().mute = true;
    assert!(try_start(c).is_none() && c.0.borrow().waited < 300_000);
    let c = card(IDS[2]);
    c.0.borrow_mut().at = 32;
    assert!(try_start(c).is_none(), "no PHY");
    // Later.
    for gone in [true, false] {
        let (mut d, c) = start(IDS[2]);
        let resets = c.0.borrow().resets;
        c.0.borrow_mut().gone = gone;
        c.0.borrow_mut().mute = !gone;
        for _ in 0..30 {
            c.0.borrow_mut().waited = 0;
            assert!(!d.link() && !d.has_room() && !d.send(&[1; 60]));
            d.receive(|_| panic!("nothing came"));
            assert!(c.0.borrow().waited < 30_000);
        }
        assert_eq!(c.0.borrow().resets, resets + if gone { 0 } else { 3 });
    }
    assert!(chip(0x01C2, 0).is_none() && chip(0x0AB4, 0).is_none());
}
