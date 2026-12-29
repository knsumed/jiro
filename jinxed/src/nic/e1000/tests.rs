//! A model of Intel's cards, the I225 and I226 above all, strict about what
//! a driver may do: the driver's own code runs on it.

use std::boxed::Box;
use std::cell::RefCell;
use std::collections::HashMap;
use std::vec;
use std::vec::Vec;

use super::pch::*;
use super::*;

struct Model {
    family: Family,
    r: HashMap<u64, u32>,
    phy: HashMap<u32, u16>,
    /// The PHY's register 7.32, and what was asked of 13 and 14 last.
    offers: u16,
    reads: u32,
    resets: u32,
    links: u32,
    /// The firmware never gives the PHY up; the reset never ends.
    greedy: bool,
    stuck: bool,
    head_tx: u32,
    head_rx: u32,
    sent: Vec<Vec<u8>>,
    /// A card in a chipset: microseconds until it may be read after a reset,
    /// its PHY's registers by page and number, the ME (that it has the PHY,
    /// that it runs), whether the PHY sleeps, and the speed it found.
    quiet: u32,
    pages: HashMap<(u16, u32), u16>,
    me_has: bool,
    me: bool,
    asleep: bool,
    speed: u32,
}

#[derive(Clone, Copy)]
struct Card(&'static RefCell<Model>);

const MAC: [u8; 6] = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];

fn card(family: Family) -> Card {
    // As a firmware that started from the network left it.
    let r = HashMap::from([(CTRL, CTRL_FORCED), (STATUS, STATUS_BUSY), (RCTL, RCTL_ON), (PHPM, LINK_OFF)]);
    let phy = HashMap::from([(0, BMCR_AUTONEG | BMCR_OFF)]);
    let m = Model { family, r, phy, offers: 0, reads: 0, resets: 0, links: 0, greedy: false, stuck: false, head_tx: 0, head_rx: 0, sent: vec![], quiet: 0, pages: HashMap::new(), me_has: false, me: true, asleep: true, speed: 0b10 << 6 | 1 };
    Card(Box::leak(Box::new(RefCell::new(m))))
}

impl Model {
    fn get(&self, at: u64) -> u32 {
        self.r.get(&at).copied().unwrap_or(0)
    }
    fn igc(&self) -> bool {
        self.family == Family::Igc
    }
    fn ring(&self, q: u64) -> u64 {
        self.get(q + BAL) as u64 | (self.get(q + BAH) as u64) << 32
    }
    fn on(&self, q: u64) -> bool {
        !self.family.advanced() || self.get(q + DCTL) & DCTL_ENABLE != 0
    }

    fn reset(&mut self) {
        if self.igc() || self.family.pch() {
            assert_eq!(self.get(RCTL), 0, "nothing is received");
            assert_eq!(self.get(TCTL) & 1 << 1, 0, "nor sent");
            assert!(self.get(CTRL) & CTRL_QUIET != 0);
        }
        let (kept, ours) = (self.get(FEXTNVM11), self.get(EXTCNF) & OURS != 0);
        self.r.clear();
        if self.family.pch() {
            assert!(ours || self.me_has, "the PHY is held through the reset");
            assert!(kept & 1 << 13 != 0 || self.family == Family::Pch);
            self.quiet = 20_000;
        }
        let [a, b, c, d, e, f] = MAC;
        self.r.insert(RAL, u32::from_le_bytes([a, b, c, d]));
        self.r.insert(RAH, u32::from_le_bytes([e, f, 0, 0]) | 1 << 31);
        self.r.insert(STATUS, 0);
        self.r.insert(PHPM, LINK_OFF);
        (self.resets, self.reads) = (self.resets + 1, 0);
        (self.head_rx, self.head_tx) = (0, 0);
    }

    fn mdic(&mut self, v: u32) {
        let (reg, phy) = (v >> 16 & 0x1F, v >> 21 & 0x1F);
        if self.family.pch() {
            return self.pch_mdic(v, phy, reg);
        }
        assert_eq!(phy, if self.igc() { 0 } else { 1 });
        if self.igc() {
            assert!(self.get(SW_FW_SYNC) & 0b10 != 0, "the PHY is not ours");
        }
        // 14 is what 13 says: the number of a register of 7, or what it holds.
        let behind = reg == 14 && self.phy.get(&13) == Some(&0x4007);
        if reg == 14 && self.phy.get(&13) == Some(&7) {
            assert_eq!(v as u16, 0x20);
        }
        let out = if v & 1 << 27 != 0 {
            if behind { self.offers } else { self.phy.get(&reg).copied().unwrap_or(0) }
        } else {
            if behind {
                self.offers = v as u16;
            } else {
                self.phy.insert(reg, v as u16 & if reg == 0 { !BMCR_RESTART } else { !0 });
            }
            self.links += (reg == 0 && v as u16 & BMCR_RESTART != 0) as u32;
            v as u16
        };
        self.r.insert(MDIC, 1 << 28 | v & 0x03FF_0000 | out as u32);
    }

    fn pch_mdic(&mut self, v: u32, phy: u32, reg: u32) {
        assert!(self.get(EXTCNF) & OURS != 0, "the PHY is not ours");
        let page = self.pages.get(&(0, 31)).copied().unwrap_or(0) >> 5;
        let at = match reg {
            31 => (assert_eq!(phy, 1), (0, 31)).1,
            // The first 16 are the same on every page.
            0..16 => (0, reg),
            _ => (page, reg),
        };
        assert_eq!(phy, if at.0 >= 768 || reg == 31 { 1 } else { 2 });
        if v & 1 << 26 != 0 {
            self.pages.insert(at, v as u16);
        }
        let out = self.pages.get(&at).copied().unwrap_or(0);
        self.r.insert(MDIC, 1 << 28 | v & 0x03FF_0000 | out as u32);
    }

    fn transmit(&mut self, tail: u32) {
        let q = self.family.queues().1;
        assert!(self.on(q) && self.get(TCTL) & 1 << 1 != 0 || tail == 0);
        let n = self.get(q + LEN) / 16;
        assert!(tail < n || tail == 0);
        while self.head_tx != tail {
            let p = self.ring(q) + 16 * self.head_tx as u64;
            // SAFETY: the driver's ring, in memory of the test.
            let (addr, w, hi) = unsafe { ((p as *const u64).read(), ((p + 8) as *const u32).read(), ((p + 12) as *const u32).read()) };
            let len = (w & 0xFFFF) as usize;
            assert_eq!(w >> 24 & 0b1011, 0b1011, "whole, with a CRC, told of when done");
            if self.family.advanced() {
                assert_eq!((w >> 20 & 0xF, w >> 29 & 1, hi as usize >> 14), (3, 1, len));
            } else {
                assert_eq!((w >> 29 & 1, hi), (0, 0), "of the old kind");
            }
            // SAFETY: as above.
            self.sent.push(unsafe { core::slice::from_raw_parts(addr as *const u8, len) }.to_vec());
            if self.family.advanced() {
                // What is written back goes over the address.
                unsafe { (p as *mut u64).write(0xDEAD) };
            }
            unsafe { ((p + 12) as *mut u32).write(hi | 1) };
            self.head_tx = (self.head_tx + 1) % n;
        }
    }
}

impl Card {
    /// A frame comes; whether there was room. `errors` go in its descriptor.
    fn comes(&self, frame: &[u8], errors: u8) -> bool {
        let mut m = self.0.borrow_mut();
        let q = m.family.queues().0;
        let want = 1 << 1 | 1 << 4 | 1 << 15 | 1 << 26;
        if !m.on(q) || m.get(RCTL) & want != want || m.head_rx == m.get(q + TAIL) {
            return false;
        }
        let (n, i) = (m.get(q + LEN) / 16, m.head_rx);
        let p = m.ring(q) + 16 * i as u64;
        // SAFETY: the driver's ring, in memory of the test.
        unsafe {
            let addr = (p as *const u64).read();
            core::ptr::copy_nonoverlapping(frame.as_ptr(), addr as *mut u8, frame.len());
            let (len, done) = (frame.len() as u64, 0b11);
            if m.family.advanced() {
                assert_eq!(((p + 8) as *const u64).read(), 0, "no buffer for a header, and not done");
                (p as *mut u64).write(0xDEAD);
                ((p + 8) as *mut u64).write(len << 32 | (errors as u64) << 24 | done);
            } else {
                ((p + 8) as *mut u64).write((errors as u64) << 40 | done << 32 | 0xBEEF << 16 | len);
            }
        }
        m.head_rx = (i + 1) % n;
        true
    }
}

impl Regs for Card {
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
        let mut m = self.0.borrow_mut();
        m.reads += 1;
        assert_eq!(m.quiet, 0, "read so soon after its reset, the card hangs the PC");
        if m.family.pch() {
            match at {
                FWSM => return MAY_RESET | (m.me as u32) << 15 | ((m.asleep && m.me) as u32) << 10,
                STATUS => {
                    let up = !m.asleep && m.resets > 0;
                    return m.get(STATUS) | INIT_DONE | if up { STATUS_LINK | m.speed } else { 0 };
                }
                _ => {}
            }
        }
        match at {
            // The reset takes a while, and then the EEPROM is read.
            CTRL if m.resets > 0 && (m.reads < 5 || m.stuck) => m.get(CTRL) | if m.igc() { CTRL_DEV_RST } else { CTRL_RST },
            EECD if m.reads < 10 => 0,
            EECD => EECD_READ,
            STATUS => m.get(STATUS) | ((m.links > 0) as u32) << 1,
            _ => m.get(at),
        }
    }
    fn w32(&self, at: u64, v: u32) {
        let mut m = self.0.borrow_mut();
        let (rq, tq) = m.family.queues();
        match at {
            H2ME if m.family.pch() => m.asleep &= v & (SLEEP | ENFORCE) != ENFORCE,
            STATUS if m.family.pch() => return,
            EXTCNF if m.me_has => return,
            CTRL if v & 1 << 16 != 0 && !m.me => m.asleep = false,
            CTRL if v & (CTRL_RST | CTRL_DEV_RST) != 0 => {
                assert_eq!(v & CTRL_PHY_RST != 0, m.family.pch());
                assert_eq!(v & CTRL_DEV_RST != 0, m.igc());
                return m.reset();
            }
            CTRL if v & CTRL_QUIET != 0 => _ = m.r.insert(STATUS, 0),
            MDIC => return m.mdic(v),
            SWSM if m.igc() => assert_eq!(v & 1, 0),
            SW_FW_SYNC => assert!(m.get(SWSM) & 0b10 != 0 || v & 0b10 == 0, "held to be written"),
            _ if at == tq + TAIL => m.transmit(v),
            _ if at == rq + TAIL => assert!(m.on(rq), "a tail moved on a queue that is off is lost"),
            _ => {}
        }
        m.r.insert(at, v);
        if at == SW_FW_SYNC && m.greedy {
            m.r.insert(at, v | 1 << 17);
        }
    }
    fn delay(&self, us: u32) {
        let mut m = self.0.borrow_mut();
        m.quiet = m.quiet.saturating_sub(us);
    }
}

fn frames(pages: u64) -> Option<u64> {
    let v = Box::leak(vec![0u8; (pages as usize + 1) * 4096].into_boxed_slice());
    Some((v.as_ptr() as u64).next_multiple_of(4096))
}

const ALL: [Family; 7] = [Family::E1000, Family::E1000e, Family::Pch, Family::PchSpt, Family::PchNew, Family::Igb, Family::Igc];

#[test]
fn frames_both_ways_and_round_the_rings() {
    for family in ALL {
        let c = card(family);
        let mut d = E1000::start(family, c, frames).unwrap();
        assert_eq!((d.mac(), d.name()), (MAC, family.name()));
        for n in 0..600usize {
            let frame: Vec<u8> = (0..60 + n * 2 % 1455).map(|i| (i + n) as u8).collect();
            assert!(d.send(&frame), "{family:?}");
            assert_eq!(c.0.borrow_mut().sent.pop().unwrap(), frame);
            assert!(c.comes(&frame, 0));
            let mut got = vec![];
            d.receive(|f| got.push(f.to_vec()));
            assert_eq!(got, [frame]);
        }
    }
}

#[test]
fn an_i226_offers_2_5_gigabit_and_keeps_a_link_that_does() {
    let c = card(Family::Igc);
    let d = E1000::start(Family::Igc, c, frames).unwrap();
    assert!(d.link());
    let m = c.0.borrow();
    assert_eq!((m.offers, m.phy[&0], m.links), (1 << 7, BMCR_AUTONEG, 1));
    assert_eq!((m.get(PHPM) & LINK_OFF, m.get(CTRL_EXT) & DRIVEN), (0, DRIVEN));
    assert_eq!(m.get(CTRL) & (CTRL_SLU | CTRL_FORCED | CTRL_QUIET), CTRL_SLU);
    assert_eq!((m.get(SWSM), m.get(SW_FW_SYNC)), (0, 0), "given back");
    let up = card(Family::Igc);
    up.0.borrow_mut().offers = m.offers;
    up.0.borrow_mut().phy = m.phy.clone();
    E1000::start(Family::Igc, up, frames).unwrap();
    assert_eq!(up.0.borrow().links, 0);
}

#[test]
fn a_phy_the_firmware_keeps_is_left_to_it() {
    let c = card(Family::Igc);
    // (The model's reset forgets registers: held from the first write on.)
    c.0.borrow_mut().greedy = true;
    let d = Card(c.0);
    E1000::start(Family::Igc, d, frames).unwrap();
    let e = E1000 { family: Family::Igc, regs: d, rq: 0, tq: 0, rx: 0, rx_bufs: 0, rx_next: 0, tx: 0, tx_bufs: 0, tx_next: 0, mac: MAC, up: false };
    assert!(c.0.borrow().get(SW_FW_SYNC) & 1 << 17 != 0);
    e.with_phy(|_| panic!("the PHY is the firmware's"));
}

#[test]
fn a_burst_fills_the_ring_and_bad_frames_are_dropped() {
    for family in ALL {
        let c = card(family);
        let mut d = E1000::start(family, c, frames).unwrap();
        let n = (0..1000).take_while(|i| c.comes(&[*i as u8; 100], 0)).count();
        assert_eq!(n, RX_N - 1);
        let mut got = 0;
        d.receive(|f| {
            assert_eq!(f, [got as u8; 100]);
            got += 1;
        });
        assert_eq!(got, RX_N - 1);
        assert!(c.comes(&[1; 100], 1) && c.comes(&[2; 100], 0));
        let mut lens = vec![];
        d.receive(|f| lens.push(f[0]));
        assert_eq!(lens, [2]);
        assert!(!d.send(&[]) && !d.send(&[0; BUF + 1]));
    }
}

#[test]
fn a_card_that_is_gone_does_not_hang_jinxed() {
    // All ones, as a card pulled out or dead reads.
    #[derive(Clone, Copy)]
    struct Gone;
    impl Regs for Gone {
        fn r8(&self, _: u64) -> u8 {
            !0
        }
        fn w8(&self, _: u64, _: u8) {}
        fn r16(&self, _: u64) -> u16 {
            !0
        }
        fn w16(&self, _: u64, _: u16) {}
        fn r32(&self, _: u64) -> u32 {
            !0
        }
        fn w32(&self, _: u64, _: u32) {}
        fn delay(&self, _: u32) {}
    }
    for family in ALL {
        assert!(E1000::start(family, Gone, frames).is_none(), "{family:?}");
    }
    let c = card(Family::Igc);
    c.0.borrow_mut().stuck = true;
    assert!(E1000::start(Family::Igc, c, frames).is_none(), "its reset never ends");
}

#[test]
fn the_port_of_a_thinkpad_wakes_and_suits_its_speed() {
    let family = super::super::intel_family(0x15D8).unwrap();
    for me in [true, false] {
        let c = card(family);
        {
            let mut m = c.0.borrow_mut();
            m.me = me;
            // Deep asleep, turned off, as Windows leaves it.
            m.pages.extend([((779, 16), 0x1D74), ((769, 23), 1), ((0, 0), BMCR_OFF)]);
        }
        let mut d = E1000::start(family, c, frames).unwrap();
        assert!(d.link(), "ME {me}");
        d.receive(|_| {});
        let m = c.0.borrow();
        assert_eq!((m.resets, m.get(EXTCNF) & OURS), (1, 0));
        assert_eq!(m.pages[&(0, 0)], BMCR_AUTONEG | BMCR_RESTART);
        assert_eq!((m.pages[&(0, 16)], m.pages[&(0, 17)], m.pages[&(772, 28)]), (0xB20C, 1, 0xFA));
        assert_eq!((m.pages[&(776, 20)], m.pages[&(770, 17)] & 1 << 9, m.get(TIPG) & 0x3FF), (0x60, 1 << 9, 8));
        assert_eq!(m.get(TARC) >> 28, 0b10);
        if !me {
            assert_eq!((m.pages[&(779, 16)], m.pages[&(769, 23)]), (1, 0));
        }
        drop(m);
        // Another cable: 100 megabit.
        c.0.borrow_mut().asleep = true;
        d.receive(|_| {});
        (c.0.borrow_mut().asleep, c.0.borrow_mut().speed) = (false, 0b01 << 6 | 1);
        d.receive(|_| {});
        let m = c.0.borrow();
        assert_eq!((m.pages[&(776, 20)], m.pages[&(772, 28)], m.get(TIPG) & 0x3FF), (0xC023, 0x3E8, 0xC));
    }
    // An ME that keeps the PHY: the card works, its PHY is left alone.
    let c = card(family);
    c.0.borrow_mut().me_has = true;
    c.0.borrow_mut().r.insert(EXTCNF, 0);
    let mut d = E1000::start(family, c, frames).unwrap();
    d.receive(|_| {});
    assert!(!d.up && c.0.borrow().pages.is_empty());
}
