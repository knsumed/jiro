//! A model of VIA's Velocity, strict about what a driver may do: the
//! driver's own code runs on it.

use std::boxed::Box;
use std::cell::RefCell;
use std::vec;
use std::vec::Vec;

use super::*;
use crate::nic::tests::frames;

struct State {
    r: [u8; 256],
    /// Its PHY's registers, and its maker and model.
    phy: [u16; 32],
    /// The link its PHY finds, as in PHY_STATUS; None: no cable.
    cable: Option<u8>,
    /// The commands and queues that are on.
    on: [u8; 4],
    rx_on: bool,
    tx_on: bool,
    mute: bool,
    /// Off the bus: all its bits are ones.
    gone: bool,
    master: bool,
    /// It takes no more frames to send; it never ends a reset.
    stuck: bool,
    endless: bool,
    resets: u32,
    /// Where the card is in each ring, and how many buffers it was given.
    rx: usize,
    tx: usize,
    given: usize,
    sent: Vec<Vec<u8>>,
    waited: u32,
}

#[derive(Clone, Copy)]
struct Card(&'static RefCell<State>);

const MAC_IS: [u8; 6] = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
const GIGABIT: u8 = 0x58;
/// Cicada's CS8201 and CS8201A, and one of VIA's own.
const PHYS: [(u16, u16); 3] = [(0x000F, 0xC410), (0x000F, 0xC600), (0x0101, 0x8F20)];

fn card(phy: (u16, u16)) -> Card {
    let mut r = [0; 256];
    // As a firmware that started from the network left it, asleep.
    r[POWER as usize] = 0b11;
    r[CONTROL as usize] = 1 << 7 | 1 << 6 | 1 << 4;
    r[RX_CONFIG as usize] = 0b11 << 4 | 0b10 << 1;
    r[INT_MASK as usize] = 0xFF;
    let mut regs = [0; 32];
    (regs[2], regs[3]) = phy;
    Card(Box::leak(Box::new(RefCell::new(State {
        r,
        phy: regs,
        cable: Some(GIGABIT),
        on: [START | BOTH_ON, 0, 0, INTERRUPTS],
        rx_on: true,
        tx_on: true,
        mute: false,
        gone: false,
        master: false,
        stuck: false,
        endless: false,
        resets: 0,
        rx: 0,
        tx: 0,
        given: 0,
        sent: vec![],
        waited: 0,
    }))))
}

impl State {
    fn get(&self, at: u64) -> u32 {
        u32::from_le_bytes(self.r[at as usize..at as usize + 4].try_into().unwrap())
    }

    fn desc(&self, ring: u64, o: usize) -> *mut u32 {
        ((self.get(RINGS_HIGH) as u64) << 32 | (self.get(ring) as u64 + o as u64)) as *mut u32
    }

    fn wrote(&mut self, at: u64, was: u8, v: u8) {
        let i = at as usize;
        match at {
            COMMAND_1 if v & RESET != 0 => {
                assert_eq!((self.on[0] & START, self.rx_on, self.tx_on), (0, false, false), "stopped before a reset");
                self.resets += 1;
                (self.rx, self.tx, self.given) = (0, 0, 0);
                self.on = [0; 4];
                self.r[i] = if self.endless { RESET } else { 0 };
            }
            0x08..=0x0B => {
                if at == COMMAND && v & STOP != 0 {
                    self.on[0] = 0;
                }
                self.on[i - 8] |= v;
                if at == COMMAND && v & START != 0 {
                    self.set_up();
                }
            }
            0x0C..=0x0F => self.on[i - 0xC] &= !v,
            INT_STATUS..INT_MASK => self.r[i] = was & !v,
            RX_QUEUE => self.rx_on |= v & RUN != 0,
            RX_QUEUE_UNDO if v & RUN != 0 => self.rx_on = false,
            TX_QUEUE => {
                self.tx_on |= v & RUN != 0;
                if v & GO != 0 {
                    self.transmit();
                }
            }
            TX_QUEUE_UNDO if v & RUN != 0 => self.tx_on = false,
            EEPROM if v & 1 << 5 != 0 => {
                self.r[..6].copy_from_slice(&MAC_IS);
                self.r[CHIP_0 as usize] |= 1;
                self.r[i] = v & !(1 << 5);
            }
            0x5F => {
                let more = u16::from_le_bytes([self.r[i - 1], v]) as usize;
                self.given += more;
                assert!(more % 4 == 0 && self.given <= RX_N);
            }
            // (The registers are only shown by the table's choice.)
            0x10..=0x17 if self.r[TABLE as usize] >> 6 != 0 => assert_eq!((v, self.r[TABLE_AT as usize] >> 7), (0, 1)),
            PHY_COMMAND if self.mute => {}
            PHY_COMMAND if v & (PHY_READ | PHY_WRITE) != 0 => {
                assert!(v & PHY_LOOK == 0 && self.r[PHY_LOOKS as usize] & IDLE != 0, "while the card looks");
                self.mdio(v);
            }
            PHY_COMMAND => {
                self.r[PHY_LOOKS as usize] = if v & PHY_LOOK != 0 { 0 } else { IDLE };
                self.see();
            }
            _ => {}
        }
    }

    /// The card looks at its PHY, and stops when it sees a change.
    fn see(&mut self) {
        if self.r[PHY_LOOKS as usize] & IDLE != 0 {
            return;
        }
        let v = self.cable.filter(|_| self.phy[0] & 1 << 12 != 0).unwrap_or(0);
        if v != self.r[PHY_STATUS as usize] {
            self.r[PHY_STATUS as usize] = v;
            self.r[INT_STATUS as usize + 1] |= (LINK_CHANGED >> 8) as u8;
            self.r[PHY_LOOKS as usize] = IDLE;
        }
    }

    fn mdio(&mut self, v: u8) {
        let reg = self.r[PHY_REG as usize] as usize;
        let data = PHY_DATA as usize;
        if v & PHY_WRITE != 0 {
            let v = u16::from_le_bytes([self.r[data], self.r[data + 1]]);
            self.phy[reg] = if reg == 0 { v & !(1 << 15) } else { v };
        } else {
            let out = if reg == 1 { 0x7949 } else { self.phy[reg] };
            self.r[data..][..2].copy_from_slice(&out.to_le_bytes());
        }
        self.r[PHY_COMMAND as usize] = v & !(PHY_READ | PHY_WRITE);
    }

    /// Everything a driver has to set before the card is on.
    fn set_up(&self) {
        let r = |at: u64| self.r[at as usize];
        assert!(self.master && self.resets > 0 && self.rx_on && self.tx_on);
        assert_eq!((self.on[0], self.on[1], self.on[2], self.on[3] & INTERRUPTS), (START | BOTH_ON, NO_LOOKING, 0, 0));
        assert_eq!((&self.r[..6], r(RX_FILTER)), (&MAC_IS[..], 0x6C));
        assert_eq!((self.get(GROUPS), self.get(GROUPS + 4)), (!0, !0));
        assert_eq!((self.get(RX_LAST), self.given), (63 << 16 | 255, RX_N));
        assert_eq!((r(CHIP_0) & 1, r(CHIP_1) & 0x1F, r(DMA) & 7, r(RX_CONFIG) & 0x36, r(TX_CONFIG) & 0x82), (0, 0x10, 4, 0, 0x82));
        assert_eq!((r(POWER) & 0b1_0011, r(CONTROL) & 0x98), (0, 0x08));
    }

    fn transmit(&mut self) {
        while self.tx_on && !self.stuck && self.r[PHY_STATUS as usize] & 1 << 6 != 0 {
            // SAFETY: the driver's ring and buffers, in memory of the test.
            unsafe {
                let d = self.desc(TX_RING, 64 * self.tx);
                let v = *d;
                if v & OWNED == 0 {
                    break;
                }
                let high = *d.add(3);
                assert_eq!((*d.add(1), v & 0xFFFF, high >> 16 & 0x7FFF), (TX_KIND, 0, v >> 16 & 0x3FFF));
                let at = (high as u64 & 0xFFFF) << 32 | *d.add(2) as u64;
                let len = (high >> 16 & 0x7FFF) as usize;
                assert!(len >= 60);
                self.sent.push(core::slice::from_raw_parts(at as *const u8, len).to_vec());
                *d = v & !OWNED;
                self.tx = (self.tx + 1) % TX_N;
                let after = *self.desc(TX_RING, 64 * self.tx) & OWNED != 0;
                assert_eq!(high & MORE != 0, after, "whether there is another");
            }
        }
    }
}

impl Card {
    fn plug(&self, cable: Option<u8>) {
        let mut m = self.0.borrow_mut();
        m.cable = cable;
        m.see();
    }

    /// A frame comes, and its CRC, and this is what the card says of them.
    fn comes_as(&self, frame: &[u8], what: u32) -> bool {
        let mut m = self.0.borrow_mut();
        if m.on[0] & START == 0 || !m.rx_on || m.given == 0 || m.r[PHY_STATUS as usize] & 1 << 6 == 0 {
            return false;
        }
        // SAFETY: the driver's ring and buffers, in memory of the test.
        unsafe {
            let d = m.desc(RX_RING, 16 * m.rx);
            assert_eq!((*d, *d.add(3) >> 16), (OWNED, (MORE >> 16) | BUF as u32));
            let at = (*d.add(3) as u64 & 0xFFFF) << 32 | *d.add(2) as u64;
            core::ptr::copy_nonoverlapping(frame.as_ptr(), at as *mut u8, frame.len());
            *d = what;
        }
        m.rx = (m.rx + 1) % RX_N;
        m.given -= 1;
        true
    }

    fn comes(&self, frame: &[u8]) -> bool {
        self.comes_as(frame, RX_OK | (frame.len() as u32 + 4) << 16)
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

fn try_start(c: Card) -> Option<Vge<Card>> {
    Vge::start(c, [0; 6], frames, || {
        assert!(c.0.borrow().resets > 0, "it still knows the firmware's rings");
        c.0.borrow_mut().master = true;
    })
}

fn start(phy: (u16, u16)) -> (Vge<Card>, Card) {
    let c = card(phy);
    let mut d = try_start(c).unwrap();
    assert!(d.link());
    (d, c)
}

#[test]
fn frames_both_ways_and_round_the_rings() {
    for phy in PHYS {
        let (mut d, c) = start(phy);
        assert_eq!(d.mac(), MAC_IS);
        for n in 0..600usize {
            let frame: Vec<u8> = (0..60 + n * 2 % 1455).map(|i| (i + n) as u8).collect();
            assert!(d.send(&frame));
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
    let (mut d, c) = start(PHYS[0]);
    // From the middle of a group of buffers, too.
    for n in [RX_N, 5, RX_N - 1, RX_N - 4] {
        assert_eq!((0..n).take_while(|i| c.comes(&[*i as u8; 100])).count(), n);
        let mut got = 0;
        d.receive(|f| {
            assert_eq!(f, [got as u8; 100]);
            got += 1;
        });
        assert_eq!(got, n);
    }
}

#[test]
fn bad_frames_are_dropped() {
    let (mut d, c) = start(PHYS[0]);
    // Not right, its CRC wrong, a part of one, too long, too short.
    for what in [104 << 16, RX_OK | RX_BAD | 104 << 16, RX_OK | 1 << 8 | 104 << 16, RX_OK | 1 << 9 | 104 << 16, RX_OK | 1523 << 16, !OWNED, RX_OK | 17 << 16, RX_OK] {
        assert!(c.comes_as(&[1; 100], what));
    }
    // Its TCP sum is for jinxed to look at.
    assert!(c.comes_as(&[2; 100], 1 << 3 | 104 << 16));
    assert!(c.comes(&[3; 100]));
    let mut got = vec![];
    d.receive(|f| got.push(f.to_vec()));
    assert_eq!(got, [[2; 100], [3; 100]]);
    // Its way to the memory is stuck: it is started again.
    c.0.borrow_mut().r[INT_STATUS as usize + 3] = 1;
    d.receive(|_| panic!("nothing came"));
    assert!(!d.link() && d.link());
    assert_eq!(c.0.borrow().resets, 2);
}

#[test]
fn a_full_ring_to_send_waits_for_the_card() {
    let (mut d, c) = start(PHYS[0]);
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
fn the_link_comes_and_goes() {
    for phy in PHYS {
        let c = card(phy);
        c.0.borrow_mut().cable = None;
        let mut d = try_start(c).unwrap();
        assert!(!d.link() && !c.comes(&[1; 60]) && !d.send(&[1; 60]));
        // At 100 and 10, both ways at a time and one.
        for cable in [0x50, 0x40, 0x54, 0x44, GIGABIT] {
            for (cable, up) in [(Some(cable), true), (None, false)] {
                c.plug(cable);
                assert!(d.link() == up && c.comes(&[1; 60]) == up && d.send(&[1; 60]) == up);
                let mut got = 0;
                d.receive(|_| got += 1);
                assert_eq!(got, up as u32);
                assert_eq!(c.0.borrow().r[PHY_LOOKS as usize], 0, "it looks for the next change");
            }
            let echo = c.0.borrow().phy[22] >> 13 & 1 != 0;
            assert_eq!(echo, phy.0 == 0x000F && matches!(cable, 0x50 | 0x54));
        }
    }
}

#[test]
fn cards_that_are_gone_or_mute() {
    let c = card(PHYS[0]);
    c.0.borrow_mut().gone = true;
    assert!(try_start(c).is_none());
    let c = card(PHYS[0]);
    c.0.borrow_mut().mute = true;
    assert!(try_start(c).is_none() && c.0.borrow().waited < 100_000);
    // Later.
    for gone in [true, false] {
        let (mut d, c) = start(PHYS[0]);
        let resets = c.0.borrow().resets;
        c.plug(None);
        c.0.borrow_mut().gone = gone;
        c.0.borrow_mut().mute = !gone;
        c.0.borrow_mut().endless = !gone;
        for _ in 0..30 {
            c.0.borrow_mut().waited = 0;
            assert!(!d.link() && !d.has_room() && !d.send(&[1; 60]));
            d.receive(|_| panic!("nothing came"));
            assert!(c.0.borrow().waited < 30_000);
        }
        assert_eq!(c.0.borrow().resets, resets + if gone { 0 } else { 3 });
    }
    assert!(is_velocity(0x1106, 0x3119) && !is_velocity(0x1106, 0x3065));
}
