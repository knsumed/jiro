//! A model of the RTL8125 and its kin, and of the RTL8168H and RTL8139C+,
//! strict about what a driver may do: the driver's own code runs on it.

use std::boxed::Box;
use std::cell::RefCell;
use std::collections::HashMap;
use std::vec;
use std::vec::Vec;

use super::super::realtek::Chip;
use super::*;

struct Model {
    chip: Chip,
    r: Vec<u8>,
    ocp: HashMap<u16, u16>,
    phy: HashMap<u16, u16>,
    /// What MAC_OCP and PHY_OCP read.
    ocp_out: u32,
    phy_out: u32,
    /// Reads until the reset is over; it never is of a dead one.
    resetting: u32,
    dead: bool,
    resets: u32,
    master: bool,
    tx: usize,
    rx: usize,
    sent: Vec<Vec<u8>>,
    links: u32,
}

#[derive(Clone, Copy)]
struct Card(&'static RefCell<Model>);

const MAC: [u8; 6] = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];

fn card(chip: Chip, version: u32) -> Card {
    let mut r = vec![0u8; 0x5000];
    r[..6].copy_from_slice(&MAC);
    // As a firmware that started from the network left it: running, its
    // interrupts on, its queues spread, its link asleep when idle.
    r[COMMAND as usize] = RX_TX_ON;
    r[TX_CONFIG as usize..][..4].copy_from_slice(&(version << 20).to_le_bytes());
    r[FAST_MASK as usize] = 0x3F;
    r[CONFIG2 as usize] = 1 << 7;
    r[SLEEPS as usize] = 1 << 3;
    r[KINDS as usize] = 0b11;
    r[SPREAD as usize] = 1;
    r[QUEUES as usize] = 0b1_1100;
    let ocp = HashMap::from([(0xEB58, 1), (0xE040, 0x1003), (0xE8DE, 1 << 14)]);
    // The PHY off, with Wake-on-LAN's speeds.
    let phy = HashMap::from([(0xA400, 1 << 12 | 1 << 11), (0xA408, 0x0061), (0xA5D0, 6)]);
    let m = Model { chip, r, ocp, phy, ocp_out: 0, phy_out: 0, resetting: 0, dead: false, resets: 0, master: false, tx: 0, rx: 0, sent: vec![], links: 0 };
    Card(Box::leak(Box::new(RefCell::new(m))))
}

impl Model {
    fn u32(&self, at: u64) -> u32 {
        u32::from_le_bytes(self.r[at as usize..][..4].try_into().unwrap())
    }
    fn ring(&self, at: u64) -> u64 {
        self.u32(at) as u64 | (self.u32(at + 4) as u64) << 32
    }
    fn fast(&self) -> bool {
        self.chip == Chip::R8125
    }
    fn on(&self) -> bool {
        self.r[COMMAND as usize] & RX_TX_ON == RX_TX_ON
    }

    /// What the chip does of a write of `v` at `at`.
    fn wrote(&mut self, at: u64, v: u32) {
        match at {
            COMMAND if v & RESET as u32 != 0 => {
                assert!(!self.master, "reset before it reaches memory again");
                if self.fast() {
                    assert_eq!(self.u32(FAST_MASK), 0, "no interrupts");
                    assert!(self.u32(MISC) & RX_GATE != 0 && !self.on(), "stopped first");
                }
                self.resets += 1;
                (self.tx, self.rx) = (0, 0);
            }
            COMMAND if v & RX_TX_ON as u32 != 0 && v & STOP as u32 == 0 => {
                assert!(self.master && self.resets == 1);
                assert_eq!((self.ring(TX_RING) % 256, self.ring(RX_RING) % 256), (0, 0));
                if self.fast() {
                    self.fast_is_set_up();
                }
            }
            0x52..=0x56 => assert_eq!(self.r[LOCK as usize], UNLOCK, "the config is locked"),
            MAC_OCP => {
                let r = (v >> 16 << 1) as u16;
                if v >> 31 != 0 {
                    self.ocp.insert(r, v as u16);
                } else {
                    self.ocp_out = self.ocp.get(&r).copied().unwrap_or(0) as u32;
                }
            }
            PHY_OCP => self.phy_op((v >> 16 << 1) as u16, v),
            _ if (at, true) == (self.chip.poll().0, self.on()) => {
                assert_eq!(v, self.chip.poll().1 as u32);
                self.transmit();
            }
            _ => {}
        }
    }

    fn fast_is_set_up(&self) {
        let ocp = |r| self.ocp.get(&r).copied().unwrap_or(0);
        assert_eq!(ocp(0xEB58) & 1, 0, "descriptors to send of the old kind");
        assert_eq!(self.r[KINDS as usize] & 0b11, 0, "and to receive, with the CRC");
        assert_eq!((self.u32(SPREAD), self.r[QUEUES as usize] & 0b1_1100), (0, 0), "one queue");
        assert_eq!((ocp(0xE040) & 0x1003, ocp(0xE8DE) >> 14 & 1, ocp(0xEB54)), (0, 0, 0));
        let (asleep, v) = (self.r[SLEEPS as usize] & 1 << 3, realtek::version(self.u32(TX_CONFIG)));
        assert_eq!(if realtek::newest(v) { asleep } else { self.r[CONFIG2 as usize] & 1 << 7 }, 0, "awake");
        assert_eq!(self.phy[&0xA400] & (1 << 11 | 1 << 12), 1 << 12);
        assert_eq!(self.phy[&0xA408], 0x0DE1);
        assert_eq!(self.phy[&0xA412], 0x0200);
        assert_eq!(self.phy[&0xA5D4], if realtek::newest(v) { 0x0180 } else { 0x0080 }, "2.5 and 5 gigabit");
        assert_eq!(self.phy[&0xA5D0], 0);
    }

    fn phy_op(&mut self, r: u16, v: u32) {
        assert!(self.chip == Chip::R8125 || self.chip == Chip::R8168);
        if v >> 31 == 0 {
            let on = self.phy[&0xA400] & 1 << 11 == 0;
            let v = if r == 0xA420 { if on { 3 } else { 1 } } else { self.phy.get(&r).copied().unwrap_or(0) };
            self.phy_out = 1 << 31 | v as u32;
            return;
        }
        self.phy_out = 0;
        // Negotiation starts by itself, and the bit goes.
        self.links += (r == 0xA400 && v & 1 << 9 != 0) as u32;
        self.phy.insert(r, if r == 0xA400 { v as u16 & !(1 << 9) } else { v as u16 });
    }

    fn desc(ring: u64, i: usize) -> *mut Desc {
        (ring + 16 * i as u64) as *mut Desc
    }

    fn transmit(&mut self) {
        loop {
            let p = Self::desc(self.ring(TX_RING), self.tx);
            // SAFETY: the driver's ring, in memory of the test.
            let d = unsafe { p.read() };
            if d.bits & OWN == 0 {
                return;
            }
            assert_eq!(d.bits & WHOLE, WHOLE);
            assert_eq!(d.vlan, 0);
            let len = (d.bits & 0x3FFF) as usize;
            assert!(len >= 60, "the chip does not make a short frame longer");
            // SAFETY: as above.
            self.sent.push(unsafe { core::slice::from_raw_parts(d.addr as *const u8, len) }.to_vec());
            unsafe { (*p).bits = d.bits & EOR };
            self.tx = if d.bits & EOR != 0 { 0 } else { self.tx + 1 };
        }
    }
}

impl Card {
    /// A frame comes; whether there was room for it. `bits` are added to its
    /// descriptor's.
    fn comes(&self, frame: &[u8], bits: u32) -> bool {
        let mut m = self.0.borrow_mut();
        let p = Model::desc(m.ring(RX_RING), m.rx);
        // SAFETY: the driver's ring, in memory of the test.
        let d = unsafe { p.read() };
        let gate = matches!(m.chip, Chip::R8125 | Chip::R8168) && m.u32(MISC) & RX_GATE != 0;
        // For this card, for all, and for groups.
        if !m.on() || gate || m.u32(RX_CONFIG) & 0b1110 != 0b1110 || d.bits & OWN == 0 {
            return false;
        }
        let len = frame.len() + 4;
        assert!(len <= (d.bits & 0x3FFF) as usize);
        unsafe {
            core::ptr::copy_nonoverlapping(frame.as_ptr(), d.addr as *mut u8, frame.len());
            ((d.addr + frame.len() as u64) as *mut [u8; 4]).write([0xEE; 4]);
            p.write(Desc { bits: d.bits & EOR | WHOLE | bits | len as u32, vlan: 0xABCD, addr: d.addr });
        }
        m.rx = if d.bits & EOR != 0 { 0 } else { m.rx + 1 };
        true
    }
}

impl Regs for Card {
    fn r8(&self, at: u64) -> u8 {
        let mut m = self.0.borrow_mut();
        match at {
            COMMAND if m.resetting > 0 => {
                m.resetting -= !m.dead as u32;
                m.r[at as usize] | RESET
            }
            // Its buffers are empty and its lists ready.
            MCU => m.r[at as usize] & 1 << 7 | 0x32,
            LINK => ((m.links > 0) as u8) << 1,
            _ => m.r[at as usize],
        }
    }
    fn w8(&self, at: u64, v: u8) {
        let mut m = self.0.borrow_mut();
        m.wrote(at, v as u32);
        let reset = at == COMMAND && v & RESET != 0;
        if reset {
            m.resetting = 3;
        }
        m.r[at as usize] = if reset { 0 } else { v };
    }
    fn r16(&self, at: u64) -> u16 {
        u16::from_le_bytes([self.0.borrow().r[at as usize], self.0.borrow().r[at as usize + 1]])
    }
    fn w16(&self, at: u64, v: u16) {
        assert_eq!(at % 2, 0);
        let mut m = self.0.borrow_mut();
        m.r[at as usize..][..2].copy_from_slice(&v.to_le_bytes());
        m.wrote(at, v as u32);
    }
    fn r32(&self, at: u64) -> u32 {
        let m = self.0.borrow();
        match at {
            MAC_OCP => m.ocp_out,
            PHY_OCP => m.phy_out,
            _ => m.u32(at),
        }
    }
    fn w32(&self, at: u64, v: u32) {
        assert_eq!(at % 4, 0);
        let mut m = self.0.borrow_mut();
        m.r[at as usize..][..4].copy_from_slice(&v.to_le_bytes());
        m.wrote(at, v);
    }
    fn delay(&self, _: u32) {}
}

/// Zeroed frames of the test, at the start of a page.
fn frames(pages: u64) -> Option<u64> {
    let v = Box::leak(vec![0u8; (pages as usize + 1) * 4096].into_boxed_slice());
    Some((v.as_ptr() as u64).next_multiple_of(4096))
}

fn start(chip: Chip, version: u32) -> (R8169<Card>, Card) {
    let c = card(chip, version);
    let d = R8169::start(chip, c, frames, || c.0.borrow_mut().master = true);
    (d.unwrap(), c)
}

/// An 8125, 8125B, 8125BP, 8125D and 8126, an 8168H and QEMU's.
const ALL: [(Chip, u32); 7] =
    [(Chip::R8125, 0x609), (Chip::R8125, 0x641), (Chip::R8125, 0x681), (Chip::R8125, 0x688), (Chip::R8125, 0x649), (Chip::R8168, 0x541), (Chip::R8139, 0)];

#[test]
fn frames_both_ways_and_round_the_rings() {
    for (chip, version) in ALL {
        let (mut d, c) = start(chip, version);
        assert_eq!(d.mac(), MAC);
        for n in 0..600usize {
            let frame: Vec<u8> = (0..60 + n * 2 % 1455).map(|i| (i + n) as u8).collect();
            assert!(d.send(&frame), "{chip:?} {version:x}");
            assert_eq!(c.0.borrow_mut().sent.pop().unwrap(), frame);
            assert!(c.comes(&frame, 0));
            let mut got = vec![];
            d.receive(|f| got.push(f.to_vec()));
            assert_eq!(got, [frame]);
        }
    }
}

#[test]
fn a_short_frame_is_filled_with_zeros() {
    let (mut d, c) = start(Chip::R8125, 0x641);
    // Each buffer has held something.
    for _ in 0..TX_N {
        assert!(d.send(&[0xAA; 200]));
    }
    assert!(d.send(&[7; 42]));
    let sent = c.0.borrow_mut().sent.pop().unwrap();
    assert_eq!((sent.len(), &sent[..42], &sent[42..]), (60, &[7; 42][..], &[0; 18][..]));
    assert!(!d.send(&[]) && !d.send(&[0; BUF + 1]));
}

#[test]
fn a_burst_fills_the_ring_and_bad_frames_are_dropped() {
    let (mut d, c) = start(Chip::R8125, 0x649);
    let n = (0..1000).take_while(|i| c.comes(&[*i as u8; 100], 0)).count();
    assert_eq!(n, 256);
    let mut got = 0;
    d.receive(|f| {
        assert_eq!(f, [got as u8; 100]);
        got += 1;
    });
    assert_eq!(got, 256);
    // One with an error, then lengths past the buffer or too short, as a
    // chip gone wrong may say.
    assert!(c.comes(&[1; 100], 1 << 21));
    for len in [0x1FFF, 0, 17] {
        assert!(c.comes(&[1; 100], 0));
        let m = c.0.borrow();
        let i = (m.rx + 255) % 256;
        // SAFETY: the driver's ring, in memory of the test.
        unsafe { (*Model::desc(m.ring(RX_RING), i)).bits = WHOLE | len | end(i, 256) };
    }
    let mut lens = vec![];
    d.receive(|f| lens.push(f.len()));
    assert_eq!(lens, [BUF]);
}

#[test]
fn a_full_ring_to_send_waits_for_the_card() {
    let (mut d, c) = start(Chip::R8125, 0x609);
    // It stops taking frames, as with no cable.
    c.0.borrow_mut().r[COMMAND as usize] = 0;
    let n = (0..1000).take_while(|_| d.send(&[1; 60])).count();
    assert_eq!((n, d.has_room()), (TX_N, false));
    c.0.borrow_mut().r[COMMAND as usize] = RX_TX_ON;
    // It is told again, as it may have missed it.
    d.receive(|_| {});
    assert!(d.has_room());
    assert_eq!(c.0.borrow().sent.len(), TX_N);
}

#[test]
fn a_link_that_is_right_is_left_up() {
    let (d, c) = start(Chip::R8125, 0x641);
    assert!(d.link());
    assert_eq!(c.0.borrow().links, 1, "the PHY was off");
    let phy = c.0.borrow().phy.clone();
    let again = card(Chip::R8125, 0x641);
    again.0.borrow_mut().phy = phy;
    R8169::start(Chip::R8125, again, frames, || again.0.borrow_mut().master = true).unwrap();
    assert_eq!(again.0.borrow().links, 0);
}

#[test]
fn cards_that_are_gone_or_unknown_are_refused() {
    let refused = |chip, c: Card| R8169::start(chip, c, frames, || c.0.borrow_mut().master = true).is_none();
    let c = card(Chip::R8125, 0x641);
    c.0.borrow_mut().dead = true;
    assert!(refused(Chip::R8125, c), "it never comes back from its reset");
    assert!(refused(Chip::R8125, card(Chip::R8125, 0x6C9)), "10 gigabit");
    for mac in [0, 0xFF] {
        let c = card(Chip::R8168, 0x541);
        c.0.borrow_mut().r[..6].fill(mac);
        assert!(refused(Chip::R8168, c));
    }
    let c = card(Chip::R8125, 0x641);
    assert!(R8169::start(Chip::R8125, c, |_| None, || ()).is_none(), "no memory");
}
