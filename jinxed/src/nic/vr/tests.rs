//! A model of VIA's Rhine, strict about what a driver may do: the driver's
//! own code runs on it.

use std::boxed::Box;
use std::cell::RefCell;
use std::vec;
use std::vec::Vec;

use super::*;
use crate::nic::tests::frames;

struct State {
    rev: u8,
    r: [u8; 256],
    modes: u32,
    /// Its PHY's registers, and what the other end offers; None: no cable.
    phy: [u16; 32],
    cable: Option<u16>,
    mute: bool,
    /// Off the bus: all its bits are ones.
    gone: bool,
    master: bool,
    /// It takes no more frames to send; it never stops, nor ends a reset.
    stuck: bool,
    endless: bool,
    /// What it says of the next frames it cannot send.
    fails: Vec<u32>,
    resets: u32,
    /// Where the card is in each ring (the lower half of the address).
    rx: u32,
    tx: u32,
    sent: Vec<Vec<u8>>,
    waited: u32,
}

#[derive(Clone, Copy)]
struct Card(&'static RefCell<State>);

const MAC_IS: [u8; 6] = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
/// The VT3043, VT86C100A, VT6102, VT6105, one of its later ones, VT6105M.
const REVS: [u8; 6] = [0x04, 0x20, 0x42, 0x80, 0x8D, 0x94];

fn card(rev: u8) -> Card {
    let mut r = [0; 256];
    // As a firmware that started from the network left it.
    r[COMMAND as usize] = START | RX_ON | TX_ON;
    r[POWER as usize] = 0b11;
    r[PHY_COMMAND as usize] = 1 << 7;
    r[INT_MASK as usize] = 0xFF;
    r[PAUSES as usize] = 0b110;
    r[MISC_0 as usize] = 1 << 3;
    Card(Box::leak(Box::new(RefCell::new(State {
        rev,
        r,
        modes: 1,
        phy: [0; 32],
        cable: Some(0x41E1),
        mute: false,
        gone: false,
        master: false,
        stuck: false,
        endless: false,
        fails: vec![],
        resets: 0,
        rx: 0,
        tx: 0,
        sent: vec![],
        waited: 0,
    }))))
}

/// All of the test's memory is in the same 4 GiB: `frames` keeps to that.
fn at(low: u32) -> *mut u32 {
    let high = frames(0).unwrap() >> 32;
    (high << 32 | low as u64) as *mut u32
}

impl State {
    fn get32(&self, at: u64) -> u32 {
        u32::from_le_bytes(self.r[at as usize..at as usize + 4].try_into().unwrap())
    }

    fn wrote(&mut self, at: u64, was: u8, v: u8) {
        let i = at as usize;
        match at {
            COMMAND => {
                let mut now = v & !(RX_GO | TX_GO);
                if v & STOP != 0 {
                    now &= !(RX_ON | TX_ON | START);
                }
                if self.endless {
                    now |= was & (RX_ON | TX_ON);
                }
                self.r[i] = now;
                for (on, ring) in [(RX_ON, RX_RING), (TX_ON, TX_RING)] {
                    if now & !was & on != 0 {
                        assert!(self.master && self.resets > 0 && now & START != 0);
                        self.set_up();
                        if on == RX_ON { self.rx = self.get32(ring) } else { self.tx = self.get32(ring) }
                    }
                }
                if v & now & TX_ON != 0 && v & TX_GO != 0 {
                    self.transmit();
                }
            }
            COMMAND_1 if v & RESET != 0 && !self.endless => {
                assert_eq!(self.r[COMMAND as usize] & (RX_ON | TX_ON), 0, "stopped before a reset");
                assert!(self.rev < VT6102 || self.r[POWER as usize] & 0b11 == 0, "asleep");
                self.resets += 1;
                self.r[i] = 0;
            }
            EEPROM if v & 1 << 5 != 0 => {
                self.r[..6].copy_from_slice(&MAC_IS);
                self.r[i] = v & !(1 << 5);
            }
            0xC..=0xD => self.r[i] = was & !v,
            0x18..=0x1F if !self.endless => assert_eq!(self.r[COMMAND as usize] & if at < TX_RING { RX_ON } else { TX_ON }, 0, "in use"),
            PHY_COMMAND if v & (PHY_READ | PHY_WRITE) != 0 && !self.mute => {
                let reg = self.r[PHY_REG as usize] as usize;
                if v & PHY_WRITE != 0 {
                    self.phy[reg] = u16::from_le_bytes([self.r[PHY_DATA as usize], self.r[PHY_DATA as usize + 1]]);
                } else {
                    let asked = self.phy[0] & 1 << 12 != 0;
                    let out = match reg {
                        1 => 0x7849 | if self.cable.is_some() && asked { 0x24 } else { 0 },
                        5 => self.cable.unwrap_or_default(),
                        _ => self.phy[reg],
                    };
                    self.r[PHY_DATA as usize..][..2].copy_from_slice(&out.to_le_bytes());
                }
                self.r[i] = v & !(PHY_READ | PHY_WRITE);
            }
            _ => {}
        }
    }

    /// Everything a driver has to set before the card is on.
    fn set_up(&self) {
        let r = |at: u64| self.r[at as usize];
        assert_eq!((&self.r[..6], self.get32(GROUPS), self.get32(GROUPS + 4)), (&MAC_IS[..], !0, !0));
        assert_eq!((r(INT_MASK), r(INT_MASK + 1), r(PHY_COMMAND) & 1 << 7), (0, 0, 0));
        assert_eq!((r(BUS_0) & 0x3F, r(BUS_1) & 0x38, r(RX_CONFIG), r(TX_CONFIG)), (0x17, 0x38, 0x4C, 0xE0));
        let full = 0x1E1 & self.cable.unwrap() & (1 << 8 | 1 << 6) != 0 && self.cable.unwrap() & (1 << 7 | 1 << 8) != 1 << 7;
        assert_eq!(r(COMMAND_1), NO_LOOKING | if full { FULL } else { 0 });
        match self.rev {
            0..0x40 => {}
            0x40..0x80 => assert_eq!(r(MISC_0) & 1 << 3, 0),
            _ => assert_eq!(r(PAUSES) & 0b110, 0),
        }
        let modes = [(0x04, 0x02_0001), (0x20, 0x02_0001), (0x42, 0x480_0001), (0x80, 0x480_0001), (0x8D, 0x48A_0001), (0x94, 0x480_0001)];
        assert!(modes.contains(&(self.rev, self.modes)), "{:x}", self.modes);
    }

    fn transmit(&mut self) {
        while !self.stuck {
            // SAFETY: the driver's ring and buffers, in memory of the test.
            unsafe {
                let d = at(self.tx);
                if *d & OWNED == 0 {
                    break;
                }
                let what = *d.add(1);
                assert_eq!(what & !0x7FF, TX_KIND);
                let len = what as usize & 0x7FF;
                assert!(len >= 60);
                self.tx = *d.add(3);
                if let Some(why) = self.fails.pop() {
                    *d = why;
                    self.r[COMMAND as usize] &= !TX_ON;
                    break;
                }
                *d = 0;
                self.sent.push(core::slice::from_raw_parts(at(*d.add(2)) as *const u8, len).to_vec());
            }
        }
    }
}

impl Card {
    /// A frame comes, and its CRC, and this is what the card says of them.
    fn comes_as(&self, frame: &[u8], what: u32) -> bool {
        let mut m = self.0.borrow_mut();
        if m.r[COMMAND as usize] & RX_ON == 0 {
            return false;
        }
        // SAFETY: the driver's ring and buffers, in memory of the test.
        unsafe {
            let d = at(m.rx);
            if *d & OWNED == 0 {
                m.r[INT_STATUS as usize] |= 1 << 5;
                m.r[COMMAND as usize] &= !RX_ON;
                return false;
            }
            assert_eq!(*d.add(1), RX_KIND | BUF as u32);
            core::ptr::copy_nonoverlapping(frame.as_ptr(), at(*d.add(2)) as *mut u8, frame.len());
            *d = what;
            m.rx = *d.add(3);
        }
        m.r[INT_STATUS as usize] |= 1;
        true
    }

    fn comes(&self, frame: &[u8]) -> bool {
        self.comes_as(frame, RX_WHOLE | (frame.len() as u32 + 4) << 16)
    }

    fn read<const LEN: usize>(&self, at: u64) -> [u8; LEN] {
        assert_eq!(at % LEN as u64, 0);
        let m = self.0.borrow();
        if m.gone { [0xFF; LEN] } else { m.r[at as usize..][..LEN].try_into().unwrap() }
    }

    fn write<const LEN: usize>(&self, at: u64, v: [u8; LEN]) {
        assert_eq!(at % LEN as u64, 0);
        let mut m = self.0.borrow_mut();
        for (i, b) in v.into_iter().enumerate() {
            let was = core::mem::replace(&mut m.r[at as usize + i], b);
            m.wrote(at + i as u64, was, b);
        }
    }
}

impl Regs for Card {
    fn r8(&self, at: u64) -> u8 {
        u8::from_le_bytes(self.read(at))
    }
    fn w8(&self, at: u64, v: u8) {
        self.write(at, v.to_le_bytes())
    }
    fn r16(&self, at: u64) -> u16 {
        u16::from_le_bytes(self.read(at))
    }
    fn w16(&self, at: u64, v: u16) {
        self.write(at, v.to_le_bytes())
    }
    fn r32(&self, at: u64) -> u32 {
        u32::from_le_bytes(self.read(at))
    }
    fn w32(&self, at: u64, v: u32) {
        self.write(at, v.to_le_bytes())
    }
    fn delay(&self, us: u32) {
        self.0.borrow_mut().waited += us;
    }
}

impl Config for Card {
    fn get(&self, at: u8) -> u32 {
        assert_eq!(at, MODES);
        self.0.borrow().modes
    }
    fn set(&self, at: u8, v: u32) {
        assert_eq!(at, MODES);
        self.0.borrow_mut().modes = v;
    }
}

fn try_start(c: Card) -> Option<Vr<Card>> {
    let rev = c.0.borrow().rev;
    Vr::start(c, c, rev, [0; 6], frames, || {
        assert!(c.0.borrow().resets > 0, "it still knows the firmware's rings");
        c.0.borrow_mut().master = true;
    })
}

fn start(rev: u8) -> (Vr<Card>, Card) {
    let c = card(rev);
    let mut d = try_start(c).unwrap();
    assert!(d.link());
    (d, c)
}

#[test]
fn frames_both_ways_and_round_the_rings() {
    for rev in REVS {
        let (mut d, c) = start(rev);
        assert_eq!(d.mac(), MAC_IS);
        for n in 0..600usize {
            let frame: Vec<u8> = (0..60 + n * 2 % 1455).map(|i| (i + n) as u8).collect();
            assert!(d.send(&frame), "{rev:x}");
            assert_eq!(c.0.borrow_mut().sent.pop().unwrap(), frame);
            assert!(c.comes(&frame));
            let mut got = vec![];
            d.receive(|f| got.push(f.to_vec()));
            assert_eq!(got, [frame]);
        }
        // A short one after a long one tells nothing of it.
        for _ in 0..TX_N {
            assert!(d.send(&[7; 20]));
        }
        let mut short = [0; 60];
        short[..20].fill(7);
        assert_eq!(c.0.borrow_mut().sent.pop().unwrap(), short);
    }
}

#[test]
fn a_burst_fills_the_ring() {
    let (mut d, c) = start(REVS[2]);
    for _ in 0..3 {
        assert_eq!((0..1000).take_while(|i| c.comes(&[*i as u8; 100])).count(), RX_N);
        let mut got = 0;
        d.receive(|f| {
            assert_eq!(f, [got as u8; 100]);
            got += 1;
        });
        assert_eq!(got, RX_N);
    }
    // Its own queue ran over, with nothing in the ring.
    c.0.borrow_mut().r[COMMAND as usize] &= !RX_ON;
    c.0.borrow_mut().r[INT_STATUS as usize + 1] = 1 << 2;
    d.receive(|_| panic!("nothing came"));
    assert!(c.comes(&[1; 100]));
}

#[test]
fn bad_frames_are_dropped() {
    let (mut d, c) = start(REVS[2]);
    // Not right, a part of one, too long, too short.
    for what in [104 << 16 | 0x302, 104 << 16 | 0x8100, 104 << 16 | 0x8200, RX_WHOLE | 1523 << 16, !OWNED, RX_WHOLE | 17 << 16, RX_WHOLE, 0] {
        assert!(c.comes_as(&[1; 100], what));
    }
    assert!(c.comes(&[3; 100]));
    let mut got = vec![];
    d.receive(|f| got.push(f.to_vec()));
    assert_eq!(got, [[3; 100]]);
    // The bus failed: it is started again.
    c.0.borrow_mut().r[INT_STATUS as usize] = BUS_BAD as u8;
    d.receive(|_| panic!("nothing came"));
    assert!(!d.link() && d.link());
    assert_eq!(c.0.borrow().resets, 2);
}

#[test]
fn a_full_ring_to_send_waits_for_the_card() {
    let (mut d, c) = start(REVS[2]);
    c.0.borrow_mut().stuck = true;
    assert_eq!((0..1000).take_while(|_| d.send(&[1; 60])).count(), TX_N - 1);
    assert!(!d.has_room());
    c.0.borrow_mut().stuck = false;
    // It is told again, if it did not see them.
    assert!(d.link());
    assert_eq!(c.0.borrow().sent.len(), TX_N - 1);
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
    assert_eq!(c.0.borrow().resets, resets + 3);
    assert!(!d.has_room() && !d.link());
}

#[test]
fn it_goes_on_after_a_frame_that_did_not_go_out() {
    for (rev, why) in [(0x42, TX_BAD | 1 << 8), (0x80, TX_BAD | 1 << 11), (0x04, TX_BAD | 1 << 1)] {
        let (mut d, c) = start(rev);
        c.0.borrow_mut().fails = vec![why];
        assert!(d.send(&[1; 60]) && d.send(&[2; 60]) && d.send(&[3; 60]));
        assert_eq!(c.0.borrow().sent, [[2; 60], [3; 60]]);
        assert!(d.link());
        // Not a halt for this one: only how often both talked at once.
        if rev != 0x04 {
            c.0.borrow_mut().fails = vec![TX_BAD | 1 << 1];
            assert!(d.send(&[4; 60]) && d.has_room());
            assert_eq!(c.0.borrow().r[COMMAND as usize] & TX_ON, 0);
        }
    }
}

#[test]
fn the_link_comes_and_goes() {
    let c = card(REVS[3]);
    c.0.borrow_mut().cable = None;
    let mut d = try_start(c).unwrap();
    assert!(!d.link() && !c.comes(&[1; 60]) && !d.send(&[1; 60]));
    // The model checks that the card follows it.
    for cable in [0x41E1, 0x4081, 0x4061, 0x4021] {
        for (cable, up) in [(Some(cable), true), (None, false)] {
            c.0.borrow_mut().cable = cable;
            assert!(d.link() == up && c.comes(&[1; 60]) == up && d.send(&[1; 60]) == up);
            let mut got = 0;
            d.receive(|_| got += 1);
            assert_eq!(got, up as u32);
        }
    }
    // It does not stop.
    c.0.borrow_mut().cable = Some(0x41E1);
    assert!(d.link());
    c.0.borrow_mut().cable = None;
    c.0.borrow_mut().endless = true;
    for _ in 0..30 {
        c.0.borrow_mut().waited = 0;
        assert!(!d.link() && !d.has_room());
        assert!(c.0.borrow().waited < 30_000);
    }
}

#[test]
fn cards_that_are_gone_or_mute() {
    let c = card(REVS[2]);
    c.0.borrow_mut().gone = true;
    assert!(try_start(c).is_none());
    for rev in REVS {
        let c = card(rev);
        c.0.borrow_mut().mute = true;
        assert!(try_start(c).is_none() && c.0.borrow().waited < 100_000);
    }
    // Later.
    for gone in [true, false] {
        let (mut d, c) = start(REVS[2]);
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
    assert!(is_rhine(0x1106, 0x3065) && is_rhine(0x4033, 0x1320) && !is_rhine(0x1106, 0x3119));
}
