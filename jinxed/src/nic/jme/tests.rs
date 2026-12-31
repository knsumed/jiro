//! A model of a JMicron network port, strict about what a driver may do: the
//! driver's own code runs on it.

use std::boxed::Box;
use std::cell::RefCell;
use std::vec;
use std::vec::Vec;

use super::*;

struct State {
    device: u16,
    mask: u8,
    r: Vec<u32>,
    pci: [u32; 64],
    /// What its EEPROM has, if any.
    eeprom: Vec<u8>,
    /// Its PHY's registers and place.
    phy: [u16; 32],
    at: u32,
    /// The link its PHY finds, as its register 17 tells; None: no cable.
    cable: Option<u16>,
    mute: bool,
    /// Off the bus: all its bits are ones.
    gone: bool,
    master: bool,
    /// It takes no more frames to send.
    stuck: bool,
    /// It never stops, nor tells that a command is done.
    endless: bool,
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
const FAST: u16 = 0xAC00;
const IDS: [(u16, u8); 5] = [(0x0250, 0x11), (0x0250, 0x23), (0x0250, 0x15), (0x0260, 0x00), (0x0260, 0x12)];

fn card((device, rev): (u16, u8)) -> Card {
    let mut r = vec![0; 0x400];
    // As a firmware that started from the network left it.
    for (at, v) in [(TX_CONTROL, ON), (RX_CONTROL, ON), (ADDRESS, 0x3322_1102), (ADDRESS + 4, 0x5544), (CHIP, (rev as u32) << 8), (GENERAL_0, 1), (PHY_POWER, 0xF), (WAKE, 1)] {
        r[at as usize / 4] = v;
    }
    let mut pci = [0; 64];
    pci[PCI_POWER as usize / 4] = 0xC000;
    pci[0x48 / 4] = 2 << 12;
    let mut phy = [0; 32];
    (phy[0], phy[26]) = (1 << 11, 1 << 12);
    Card(Box::leak(Box::new(RefCell::new(State {
        device,
        mask: rev & 0xF,
        r,
        pci,
        eeprom: vec![],
        phy,
        at: 1,
        cable: Some(if device == SLOW { 0x6C00 } else { FAST }),
        mute: false,
        gone: false,
        master: false,
        stuck: false,
        endless: false,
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

    fn desc(&self, ring: u64, i: usize) -> *mut u32 {
        (((self.get(ring + 4) as u64) << 32 | self.get(ring) as u64) + 16 * i as u64) as *mut u32
    }

    fn wrote(&mut self, at: u64, was: u32, v: u32) {
        match at {
            RX_CONTROL | TX_CONTROL if v & ON == 0 => {
                if self.endless {
                    self.put(at, v | was & ON);
                } else if at == RX_CONTROL {
                    self.rx = 0;
                } else {
                    self.tx = 0;
                }
            }
            RX_CONTROL | TX_CONTROL => {
                assert!(self.master && self.resets > 0 && self.get(HOST) & HOST_RESET == 0);
                let cable = self.cable.unwrap();
                let speed = [1, 2, 3][(cable >> 14) as usize];
                let full = (cable >> 13 & 1) as u32;
                assert_eq!(self.get(HOST) & 0x70, full << 6 | speed << 4);
                assert_eq!(self.get(HOST) >> 20 & 0xF, if self.mask < 2 { 0 } else { [0b1010, 0b1010, 0b0101][speed as usize - 1] });
                assert_eq!((self.get(RX_COUNT), self.get(TX_COUNT), self.get(WAKE) & 0xFFFF), (256, 256, 0));
                assert_eq!(self.get(RX_MAC), 0x582 | (1 - full) << 5);
                assert_eq!(self.get(TX_MAC), 0x6000_0323 | (1 - full) * 0x1C);
                assert_eq!((self.get(ADDRESS), self.get(ADDRESS + 4)), (0x3322_1102, 0x5544));
                if at == RX_CONTROL {
                    assert_eq!(v & !(RX_GO | ON), 0x3300_0800 | if self.mask < 2 { 0x0C00_0000 } else { 0 });
                } else {
                    assert_eq!(v & !(TX_GO | ON), 0xF4);
                    self.put(at, v & !TX_GO);
                    if v & TX_GO != 0 {
                        self.transmit();
                    }
                }
            }
            HOST if v & HOST_RESET != 0 => {
                assert!(self.endless || (self.get(TX_CONTROL) | self.get(RX_CONTROL)) & ON == 0, "stopped before a reset");
                self.resets += 1;
                (self.rx, self.tx) = (0, 0);
                for r in [RX_RING, RX_RING + 4, TX_RING, TX_RING + 4] {
                    self.put(r, 0);
                }
            }
            ADDRESS | 0x3C => assert!(self.mask < 5, "it is for good"),
            INT_STATUS => self.put(at, was & !v),
            EEPROM if v & EEPROM_GO != 0 && !self.endless => {
                let byte = self.eeprom.get((v >> 8 & 0xFF) as usize).copied().unwrap_or(0xFF);
                self.put(at, (byte as u32) << 24);
            }
            MDIO if !self.mute => self.mdio(v),
            _ => {}
        }
    }

    fn mdio(&mut self, v: u32) {
        assert_eq!(v & 0xF, 0);
        let reg = (v >> 11 & 31) as usize;
        let here = v >> 6 & 31 == self.at;
        if v & MDIO_WRITE != 0 {
            if here {
                self.phy[reg] = (v >> 16) as u16 & if reg == 0 { !(1 << 15 | 1 << 9) } else { !0 };
            }
            return self.put(MDIO, v & !MDIO_GO);
        }
        let awake = self.phy[0] & 1 << 11 == 0 && self.phy[26] & 1 << 12 == 0 && (self.mask < 5 || self.get(PHY_POWER) & 0xF == 0 && self.pci[0xE4 / 4] == 0);
        let out = match reg {
            _ if !here => 0xFFFF,
            1 => 0x7949,
            17 => self.cable.filter(|_| awake && self.phy[0] & 1 << 12 != 0).unwrap_or_default(),
            _ => self.phy[reg],
        };
        self.put(MDIO, (out as u32) << 16 | v & 0xFFFF & !MDIO_GO);
    }

    fn transmit(&mut self) {
        while !self.stuck {
            let (first, second) = (self.desc(TX_RING, self.tx), self.desc(TX_RING, self.tx + 1));
            // SAFETY: the driver's ring and buffers, in memory of the test.
            unsafe {
                if *first & OWNED == 0 {
                    break;
                }
                assert_eq!((*first, *first.add(1), *second), (OWNED | TELL, 0, OWNED | WIDE));
                let len = *second.add(1);
                assert_eq!(*first.add(2), len);
                let at = (*second.add(2) as u64) << 32 | *second.add(3) as u64;
                self.sent.push(core::slice::from_raw_parts(at as *const u8, len as usize).to_vec());
                *first = 0;
            }
            self.tx = (self.tx + 2) % N;
        }
    }
}

impl Card {
    /// A frame comes, and this is what the card says about it, and in how
    /// many buffers.
    fn comes_as(&self, frame: &[u8], what: u32, n: usize) -> bool {
        let mut m = self.0.borrow_mut();
        if m.get(RX_CONTROL) & ON == 0 || m.mask >= 2 && m.get(GENERAL_1) & RX_CLOCK_OFF != 0 {
            return false;
        }
        for i in 0..n {
            let d = m.desc(RX_RING, (m.rx + i) % N);
            // SAFETY: the driver's ring and buffers, in memory of the test.
            unsafe {
                if *d & OWNED == 0 {
                    let v = m.get(INT_STATUS) | RX_EMPTY;
                    m.put(INT_STATUS, v);
                    return false;
                }
                assert_eq!((*d, *d.add(1)), (OWNED | TELL | WIDE, 2048));
                if i == 0 {
                    let at = (*d.add(2) as u64) << 32 | *d.add(3) as u64;
                    core::ptr::copy_nonoverlapping(frame.as_ptr(), (at as *mut u8).add(PAD), frame.len());
                    *d.add(1) = what;
                    *d = 1 << 16;
                }
            }
        }
        m.rx = (m.rx + n) % N;
        true
    }

    fn comes(&self, frame: &[u8]) -> bool {
        self.comes_as(frame, CAME | 1 << 24 | (frame.len() + PAD) as u32, 1)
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
        let was = m.get(at);
        m.put(at, v);
        m.wrote(at, was, v);
    }
    fn delay(&self, us: u32) {
        self.0.borrow_mut().waited += us;
    }
}

impl Config for Card {
    fn get(&self, at: u8) -> u32 {
        self.0.borrow().pci[at as usize / 4]
    }
    fn set(&self, at: u8, v: u32) {
        let mut m = self.0.borrow_mut();
        m.pci[at as usize / 4] = v;
        if at == FUSES && v & LOAD_GO != 0 {
            assert_eq!(v & 0b11 << 25, 1 << 25, "anything else could be for good");
            m.put(ADDRESS, 0x3322_1102);
            m.put(ADDRESS + 4, 0x5544);
            m.pci[at as usize / 4] = v & !LOAD_GO;
        }
    }
}

fn frames(pages: u64) -> Option<u64> {
    let at = vec![0u8; (pages as usize + 1) * 4096].leak().as_ptr() as u64;
    Some(at.next_multiple_of(4096))
}

fn try_again(c: Card, last: [u8; 6]) -> Option<Jme<Card, Card>> {
    let device = c.0.borrow().device;
    Jme::start(device, c, c, 0x40, last, frames, || {
        assert!(c.0.borrow().resets > 0, "it still knows the firmware's rings");
        c.0.borrow_mut().master = true;
    })
}

fn try_start(c: Card) -> Option<Jme<Card, Card>> {
    try_again(c, [0; 6])
}

fn start(which: (u16, u8)) -> (Jme<Card, Card>, Card) {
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
    let (mut d, c) = start(IDS[1]);
    for _ in 0..3 {
        assert_eq!((0..1000).take_while(|i| c.comes(&[*i as u8; 100])).count(), N);
        c.0.borrow_mut().r[RX_CONTROL as usize / 4] &= !RX_GO;
        let mut got = 0;
        d.receive(|f| {
            assert_eq!(f, [got as u8; 100]);
            got += 1;
        });
        assert_eq!(got, N);
        assert!(c.0.borrow().get(RX_CONTROL) & RX_GO != 0, "told to go on");
    }
}

#[test]
fn bad_frames_are_dropped() {
    let (mut d, c) = start(IDS[0]);
    // Errors, too long, and shorter than a frame or than what is before it.
    for (what, n) in [(1 << 16 | 110, 1), (1 << 23 | 110, 1), (1529, 1), (2048, 1), (9000, 5), (23, 1), (3, 1)] {
        assert!(c.comes_as(&[1; 100], CAME | (n as u32) << 24 | what, n));
    }
    assert!(c.comes(&[3; 100]));
    let mut got = vec![];
    d.receive(|f| got.push(f.to_vec()));
    assert_eq!(got, [[3; 100]]);
    // What makes no sense is not read: it may not all be written yet.
    for what in [0, CAME, CAME | 110, CAME | 127 << 24 | 110, CAME | 1 << 24 | 0xFFFF, !0] {
        let (mut d, c) = start(IDS[0]);
        assert!(c.comes_as(&[1; 100], what, 1));
        d.receive(|_| panic!("{what:x}"));
        assert!(d.link());
    }
}

#[test]
fn a_full_ring_to_send_waits_for_the_card() {
    let (mut d, c) = start(IDS[1]);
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
    // (Each with one more once there is a link.)
    assert_eq!(c.0.borrow().resets, resets + 6);
    assert!(!d.has_room() && !d.link());
}

#[test]
fn the_link_comes_and_goes() {
    for which in IDS {
        let c = card(which);
        c.0.borrow_mut().cable = None;
        let mut d = try_start(c).unwrap();
        assert!(!d.link() && !c.comes(&[1; 60]) && !d.send(&[1; 60]));
        // 100 and 10, both ways at a time and one: the model checks.
        for cable in [0x6C00, 0x4C00, 0x2C00, 0x0C00, FAST] {
            c.0.borrow_mut().cable = Some(cable);
            let can = which.0 != SLOW || cable != FAST;
            assert_eq!(d.link(), can);
            assert!(c.comes(&[1; 60]) == can && d.send(&[1; 60]) == can);
            if which == IDS[0] {
                assert_eq!(c.0.borrow().phy[27], if cable >> 14 == 1 { 0 } else { 4 });
            }
        }
        c.0.borrow_mut().cable = None;
        assert!(!d.link() && !d.link() && !c.comes(&[1; 60]) && !d.has_room());
        d.receive(|_| panic!("nothing came"));
    }
}

#[test]
fn the_address_is_the_eeproms_or_the_last_one() {
    let nothing = |c: Card| {
        c.0.borrow_mut().put(ADDRESS, 0);
        c.0.borrow_mut().put(ADDRESS + 4, 0);
    };
    for which in [IDS[0], IDS[3]] {
        let c = card(which);
        nothing(c);
        assert!(try_start(c).is_none());
        assert_eq!(try_again(c, MAC_IS).unwrap().mac(), MAC_IS);
        // For another register, another function, then all six.
        let c = card(which);
        nothing(c);
        let mut e = vec![0x55, 0xAA, 1, 0x20, 9, 0x11, 0x38, 9];
        for (i, b) in MAC_IS.into_iter().enumerate() {
            e.extend([if i == 5 { 0x81 } else { 1 }, 0x38 + i as u8, b]);
        }
        c.0.borrow_mut().put(EEPROM_STATUS, 1 << 5);
        c.0.borrow_mut().eeprom = e.clone();
        assert_eq!(try_start(c).unwrap().mac(), MAC_IS);
        // Not all of it, or no end.
        for e in [&e[..20], &[0x55, 0xAA, 0x80], &[]] {
            c.0.borrow_mut().eeprom = e.to_vec();
            nothing(c);
            assert!(try_start(c).is_none());
        }
    }
    let c = card(IDS[2]);
    nothing(c);
    assert!(try_again(c, MAC_IS).is_none(), "it cannot be told another");
    c.0.borrow_mut().pci[FUSES as usize / 4] = LOADED;
    assert_eq!(try_start(c).unwrap().mac(), MAC_IS);
}

#[test]
fn cards_that_are_gone_or_mute() {
    let c = card(IDS[2]);
    c.0.borrow_mut().gone = true;
    assert!(try_start(c).is_none());
    let c = card(IDS[2]);
    c.0.borrow_mut().at = 2;
    assert!(try_start(c).is_none(), "no PHY");
    let c = card(IDS[0]);
    c.0.borrow_mut().put(CHIP, 1 << 16);
    assert!(try_start(c).is_none(), "a prototype");
    let c = card(IDS[0]);
    c.0.borrow_mut().mute = true;
    c.0.borrow_mut().endless = true;
    c.0.borrow_mut().put(EEPROM_STATUS, 1 << 5);
    assert!(try_start(c).is_none() && c.0.borrow().waited < 100_000);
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
    assert!(is_jmc(0x197B, 0x0250) && !is_jmc(0x197B, 0x2363));
}
