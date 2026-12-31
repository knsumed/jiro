//! A model of an AR8131, 8151, 8152, 8161 and their kin, strict about what a
//! driver may do: the driver's own code runs on it.

use std::boxed::Box;
use std::cell::RefCell;
use std::collections::HashMap;
use std::vec;
use std::vec::Vec;

use super::*;

struct State {
    chip: Chip,
    r: Vec<u8>,
    /// The PHY's registers, those behind 29 and 30, and behind MDIO_EXT.
    phy: [u16; 32],
    tuned: HashMap<u16, u16>,
    ext: HashMap<u32, u16>,
    /// The PHY's register 17, once it has negotiated; 0: no cable.
    cable: u16,
    /// Reads until a reset is over; it never is of a dead one.
    resetting: u32,
    dead: bool,
    /// Off the bus: all its bits are ones.
    gone: bool,
    mute: bool,
    resets: u32,
    master: bool,
    /// Where the card is in each ring.
    tx: usize,
    rx: usize,
    came: usize,
    sent: Vec<Vec<u8>>,
}

#[derive(Clone, Copy)]
struct Card(&'static RefCell<State>);

const MAC_IS: [u8; 6] = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
const GIGABIT: u16 = 0xA800;
const EXPRESS: u8 = 0x58;

fn card(chip: Chip) -> Card {
    let mut r = vec![0u8; 0x2000];
    let mut put = |at: u64, v: u32| r[at as usize..][..4].copy_from_slice(&v.to_le_bytes());
    // As a firmware that started from the network left it: running, its
    // line allowed to sleep, wake up on LAN set.
    put(RX_QUEUE, RX_QUEUE_ON);
    put(TX_QUEUE, TX_QUEUE_ON);
    put(MAC, MAC_ON);
    put(SLEEP, SLEEPS);
    put(WAKE, 0xFF);
    put(INT_MASK, !0);
    put(EXPRESS as u64 + 8, 0x5000 | 2 << 5);
    put(EXPRESS as u64 + 0xC, 0xC00);
    put(EXPRESS as u64 + 0x10, 1 << 3);
    put(EEPROM_THERE, 1 << 29);
    put(MASTER, 1 << 31);
    let m = State {
        chip,
        r,
        phy: [0; 32],
        tuned: HashMap::new(),
        ext: HashMap::new(),
        cable: GIGABIT,
        resetting: 0,
        dead: false,
        gone: false,
        mute: false,
        resets: 0,
        master: false,
        tx: 0,
        rx: 0,
        came: 0,
        sent: vec![],
    };
    Card(Box::leak(Box::new(RefCell::new(m))))
}

impl State {
    fn get(&self, at: u64) -> u32 {
        u32::from_le_bytes(self.r[at as usize..][..4].try_into().unwrap())
    }

    fn put(&mut self, at: u64, v: u32) {
        self.r[at as usize..][..4].copy_from_slice(&v.to_le_bytes());
    }

    fn idle(&self) -> bool {
        self.get(MAC) & MAC_ON == 0 && (self.get(RX_QUEUE) | self.get(TX_QUEUE) & TX_QUEUE_ON) & (1 << 31 | 1 << 5) == 0
    }

    fn wrote(&mut self, at: u64, v: u32) {
        match at {
            MASTER if v & MASTER_RESET != 0 => {
                assert!(self.idle(), "stopped before a reset");
                self.resets += 1;
                self.resetting = 3;
                (self.tx, self.rx, self.came) = (0, 0, 0);
                // It forgets nearly all of it, its address too.
                for r in [RX_QUEUE, TX_QUEUE, MAC, TX_FILLED, TX_SENT, ADDRESS, ADDRESS + 4, RX_RING, TX_RING, LOAD] {
                    self.put(r, 0);
                }
            }
            RELOAD if v & RELOAD_GO != 0 => {
                let [a, b, c, d, e, f] = MAC_IS;
                self.put(ADDRESS, u32::from_be_bytes([c, d, e, f]));
                self.put(ADDRESS + 4, u32::from_be_bytes([0, 0, a, b]));
                self.put(RELOAD, v & !RELOAD_GO);
            }
            LOAD => {
                assert!(self.master && self.resets > 0, "rings only once it is reset");
                for (r, n) in [(TX_COUNT, 256), (RX_COUNT, 256), (CAME_COUNT, 256), (RX_SIZE, 1536), (RX_HIGH, self.get(TX_HIGH))] {
                    assert_eq!(self.get(r), n);
                }
                assert_eq!(self.get(WAKE), 0);
            }
            MAC if v & MAC_ON != 0 => {
                assert!(self.get(LOAD) == 1 && v & MAC_ALWAYS == MAC_ALWAYS);
                let speed = self.get(MAC) & SPEED;
                assert_eq!(speed, if self.cable >> 14 == 2 { SPEED_GIGABIT } else { SPEED_SLOW });
                assert_eq!(v & FULL != 0, self.cable & 1 << 13 != 0);
                assert_eq!(self.get(SLEEP) & SLEEPS, 0);
            }
            MDIO => self.mdio(v),
            INT_STATUS => {
                let status = self.get(INT_STATUS);
                self.put(INT_STATUS, status);
            }
            TX_FILLED if self.master => self.transmit(),
            _ => {}
        }
    }

    fn mdio(&mut self, v: u32) {
        assert_eq!(v & (1 << 23 | 1 << 22), 1 << 23 | 1 << 22);
        assert!(self.get(PHY_POWER) & 1 != 0, "the PHY is still in its reset");
        if self.mute {
            return;
        }
        let (reg, read, data) = ((v >> 16 & 31) as usize, v & 1 << 21 != 0, v as u16);
        let slot = if v & 1 << 30 != 0 {
            self.ext.entry(self.get(MDIO_EXT)).or_default()
        } else if reg == 30 {
            self.tuned.entry(self.phy[29]).or_default()
        } else {
            &mut self.phy[reg]
        };
        if !read {
            *slot = data;
        }
        let mut out = *slot;
        if v & 1 << 30 == 0 {
            match reg {
                // The reset is over at once, and it looks for a link.
                0 => self.phy[0] &= !(1 << 15 | 1 << 9),
                1 => out = 0x7949 | ((self.cable != 0 && self.phy[0] == 1 << 12) as u16) << 2,
                17 => out = self.cable,
                _ => {}
            }
            if reg == 0 && read {
                out = self.phy[0];
            }
        }
        self.put(MDIO, v & !0xFFFF & !(1 << 23) | out as u32);
    }

    fn ring(&self, high: u64, low: u64) -> u64 {
        (self.get(high) as u64) << 32 | self.get(low) as u64
    }

    fn transmit(&mut self) {
        if self.get(MAC) & 1 == 0 || self.get(TX_QUEUE) & TX_QUEUE_ON == 0 {
            return;
        }
        while self.tx != (self.get(TX_FILLED) >> 16) as usize {
            let p = (self.ring(TX_HIGH, TX_RING) + 16 * self.tx as u64) as *const [u32; 4];
            // SAFETY: the driver's ring and buffers, in memory of the test.
            let [len, flags, low, high] = unsafe { p.read() };
            assert_eq!((flags, len >> 14), (1 << 31, 0));
            let at = (high as u64) << 32 | low as u64;
            self.sent.push(unsafe { core::slice::from_raw_parts(at as *const u8, len as usize) }.to_vec());
            self.tx = (self.tx + 1) % 256;
            self.put(TX_SENT, (self.tx as u32) << 16);
        }
    }

    /// What came last: its words.
    fn last(&self) -> *mut [u32; 4] {
        (self.ring(RX_HIGH, CAME_RING) + 16 * ((self.came + 255) % 256) as u64) as *mut _
    }
}

impl Card {
    /// A frame comes; whether there was room for it.
    fn comes(&self, frame: &[u8]) -> bool {
        let mut m = self.0.borrow_mut();
        let on = m.get(MAC) & 0b10 != 0 && m.get(RX_QUEUE) & RX_QUEUES == RX_QUEUE_ON;
        if !on || m.rx == m.get(RX_FILLED) as usize {
            return false;
        }
        let i = m.rx as u32;
        m.rx = (m.rx + 1) % 256;
        m.came = (m.came + 1) % 256;
        // SAFETY: the driver's rings and buffers, in memory of the test.
        unsafe {
            let at = ((m.ring(RX_HIGH, RX_RING) + 8 * i as u64) as *const u64).read();
            core::ptr::copy_nonoverlapping(frame.as_ptr(), at as *mut u8, frame.len());
            assert_eq!((*m.last())[3], 0, "it was handed back");
            m.last().write([i << 20 | 1 << 16, 0, 0, 1 << 31 | (frame.len() + 4) as u32]);
        }
        true
    }
}

impl Regs for Card {
    fn r8(&self, _: u64) -> u8 {
        unreachable!()
    }
    fn w8(&self, _: u64, _: u8) {
        unreachable!()
    }
    fn r16(&self, at: u64) -> u16 {
        let m = self.0.borrow();
        if m.gone {
            return !0;
        }
        assert!(at < 0x100 || at == PHY_POWER || m.chip.new() && at == TX_SENT + 2);
        u16::from_le_bytes(m.r[at as usize..][..2].try_into().unwrap())
    }
    fn w16(&self, at: u64, v: u16) {
        let mut m = self.0.borrow_mut();
        assert!(at < 0x100 || !m.chip.new() && at == PHY_POWER || m.chip.new() && matches!(at, RX_FILLED | 0x15F2));
        m.r[at as usize..][..2].copy_from_slice(&v.to_le_bytes());
        let whole = m.get(at & !3);
        m.wrote(at & !3, whole);
    }
    fn r32(&self, at: u64) -> u32 {
        assert_eq!(at % 4, 0);
        let mut m = self.0.borrow_mut();
        if m.gone {
            return !0;
        }
        if m.resetting > 0 && matches!(at, MASTER | RX_FILLED) {
            m.resetting -= !m.dead as u32;
            return m.get(at) | 1;
        }
        match at {
            MASTER => m.get(at) & !MASTER_RESET,
            RX_FILLED if m.resets > 0 && m.get(LOAD) == 0 => 0,
            BUSY => 0,
            _ => m.get(at),
        }
    }
    fn w32(&self, at: u64, v: u32) {
        assert_eq!(at % 4, 0);
        let mut m = self.0.borrow_mut();
        if at == INT_STATUS {
            // A one clears.
            let left = m.get(at) & !v;
            m.put(at, left);
            return;
        }
        m.put(at, v);
        m.wrote(at, v);
    }
    fn delay(&self, _: u32) {}
}

/// Zeroed frames of the test, at the start of a page.
fn frames(pages: u64) -> Option<u64> {
    let v = Box::leak(vec![0u8; (pages as usize + 1) * 4096].into_boxed_slice());
    Some((v.as_ptr() as u64).next_multiple_of(4096))
}

fn try_start(c: Card) -> Option<Alc<Card>> {
    try_again(c, [0; 6])
}

/// After a sleep, with the address it had.
fn try_again(c: Card, last: [u8; 6]) -> Option<Alc<Card>> {
    let chip = c.0.borrow().chip;
    Alc::start(chip, c, EXPRESS, last, frames, || {
        assert!(c.0.borrow().resets > 0, "it still knows the firmware's rings");
        c.0.borrow_mut().master = true;
    })
}

fn start(chip: Chip) -> (Alc<Card>, Card) {
    let c = card(chip);
    if chip.slow() {
        c.0.borrow_mut().cable = 0x6800;
    }
    let mut d = try_start(c).unwrap();
    assert!(d.link());
    (d, c)
}

const IDS: [(u16, u8); 14] = [
    (0x1063, 0xC0), (0x1062, 0xC0), (0x1073, 0xC0), (0x1083, 0xC0), (0x2060, 0xC0), (0x2060, 0xC1), (0x2062, 0xC1), (0x1091, 0), (0x1091, 0x0B),
    (0x1090, 0x10), (0x10A1, 0x10), (0x10A0, 0x10), (0xE091, 0x10), (0xE0B1, 0x18),
];

fn all() -> impl Iterator<Item = Chip> {
    IDS.into_iter().map(|(id, rev)| chip(id, rev).unwrap())
}

#[test]
fn frames_both_ways_and_round_the_rings() {
    for chip in all() {
        let (mut d, c) = start(chip);
        assert_eq!(d.mac(), MAC_IS);
        for n in 0..600usize {
            let frame: Vec<u8> = (0..60 + n * 2 % 1455).map(|i| (i + n) as u8).collect();
            assert!(d.send(&frame), "{chip:?}");
            assert_eq!(c.0.borrow_mut().sent.pop().unwrap(), frame);
            assert!(c.comes(&frame));
            let mut got = vec![];
            d.receive(|f| got.push(f.to_vec()));
            assert_eq!(got, [frame]);
        }
    }
}

#[test]
fn each_chip_is_set_up_as_it_needs() {
    for chip in all() {
        let (_, c) = start(chip);
        let m = c.0.borrow();
        assert_eq!(m.phy[4], 0x1E1);
        assert_eq!(m.phy[9], if chip.slow() { 0 } else { 0x300 }, "gigabit is offered by those that have it");
        assert_eq!(m.get(INT_MASK), 0);
        // Reads of 1 KiB, writes of 512 bytes, or 128 on the later ones.
        assert_eq!(m.get(DMA) >> 4 & 0x3F, if chip.new() { 3 } else { 3 | 2 << 3 });
        assert_eq!(m.get(SLEEP) & SLEEPS, 0);
        let burst = if matches!(chip.0, Model::L2cB | Model::L2cB2) { 512 } else { 1024 };
        assert_eq!(m.get(TX_QUEUE) >> 16, burst);
        if chip.new() {
            assert_eq!(m.get(PHY_POWER) & 0x4C81, 1, "the PHY awake");
            assert_eq!(m.ext[&(7 << 16 | 0x3C)], 0, "no sleep between frames");
        }
    }
}

#[test]
fn a_burst_fills_the_ring() {
    for id in [0x1083, 0x1091] {
        let (mut d, c) = start(chip(id, 0x10).unwrap());
        for _ in 0..3 {
            assert_eq!((0..1000).take_while(|i| c.comes(&[*i as u8; 100])).count(), 255);
            let mut got = 0;
            d.receive(|f| {
                assert_eq!(f, [got as u8; 100]);
                got += 1;
            });
            assert_eq!(got, 255);
        }
    }
}

#[test]
fn bad_frames_are_dropped() {
    let (mut d, c) = start(chip(0x1091, 0x10).unwrap());
    // Too long for a buffer, too short, a bad CRC.
    for status in [0x3FFF, 1537, 17, 0, 1 << 21 | 100] {
        assert!(c.comes(&[1; 100]));
        // SAFETY: the driver's ring, in memory of the test.
        unsafe { (*c.0.borrow().last())[3] = 1 << 31 | status };
    }
    assert!(c.comes(&[2; 100]));
    let mut got = vec![];
    d.receive(|f| got.push(f.to_vec()));
    assert_eq!(got, [[2; 100]]);
}

#[test]
fn a_card_that_lost_its_way_starts_again() {
    // A buffer there is not, no buffer, or more than one.
    for info in [4095 << 20 | 1 << 16, 256 << 20 | 1 << 16, 0, 2 << 16] {
        let (mut d, c) = start(chip(0x1063, 0xC0).unwrap());
        assert!(c.comes(&[1; 100]));
        // SAFETY: the driver's ring, in memory of the test.
        unsafe { (*c.0.borrow().last())[0] = info };
        d.receive(|_| panic!("not a frame"));
        assert!(!d.has_room() && !d.send(&[0; 60]));
        assert!(!d.link() && d.link(), "it looks for the link again");
        assert!(c.comes(&[3; 100]));
        let mut n = 0;
        d.receive(|_| n += 1);
        assert_eq!(n, 1);
    }
    // It could not write to memory: now and then it is started again, but
    // not for ever if that does not help.
    let (mut d, c) = start(chip(0x1063, 0xC0).unwrap());
    for (looks, helps) in [(130, true), (130, true), (130, true), (130, true), (1, true), (1, true), (1, false)] {
        for _ in 0..looks {
            assert!(d.link());
        }
        let resets = c.0.borrow().resets;
        c.0.borrow_mut().put(INT_STATUS, 1 << 10);
        d.receive(|_| {});
        assert!(!d.link());
        assert_eq!(d.link(), helps);
        assert_eq!(c.0.borrow().resets, resets + helps as u32);
    }
    assert!(!d.has_room() && !d.link());
    // Its PHY is mute from now on.
    let (mut d, c) = start(chip(0x1063, 0xC0).unwrap());
    c.0.borrow_mut().mute = true;
    let resets = c.0.borrow().resets;
    for _ in 0..30 {
        assert!(!d.link());
    }
    assert_eq!(c.0.borrow().resets, resets + 3);
}

#[test]
fn a_full_ring_to_send_waits_for_the_card() {
    for id in [0x2062, 0xE0A1] {
        let (mut d, c) = start(chip(id, 0x10).unwrap());
        let on = c.0.borrow().get(MAC);
        c.0.borrow_mut().put(MAC, on & !1);
        assert_eq!((0..1000).take_while(|_| d.send(&[1; 60])).count(), TX_BUFS);
        assert!(!d.has_room());
        c.0.borrow_mut().put(MAC, on);
        c.0.borrow_mut().transmit();
        assert_eq!(c.0.borrow().sent.len(), TX_BUFS);
        assert!(d.send(&[1; 60]) && !d.send(&[]) && !d.send(&[0; BUF + 1]));
        // It says it is somewhere it cannot be.
        c.0.borrow_mut().put(TX_SENT, !0);
        d.has_room();
        // And if it never goes on, it is started again.
        c.0.borrow_mut().put(MAC, on & !1);
        c.0.borrow_mut().put(TX_SENT, 0);
        let resets = c.0.borrow().resets;
        for _ in 0..12 {
            d.link();
        }
        assert_eq!(c.0.borrow().resets, resets + 1);
        assert!(d.link() && d.send(&[1; 60]));
    }
}

#[test]
fn the_link_comes_and_goes() {
    let c = card(chip(0x1091, 0x10).unwrap());
    c.0.borrow_mut().cable = 0;
    let mut d = try_start(c).unwrap();
    assert!(!d.link() && !c.comes(&[1; 60]));
    for cable in [GIGABIT, 0x6800, 0x4800, 0x0800, 0x2800] {
        c.0.borrow_mut().cable = cable;
        assert!(d.link() && c.comes(&[1; 60]));
        assert!(d.send(&[1; 60]));
        assert_eq!(c.0.borrow_mut().sent.len(), 1);
        c.0.borrow_mut().sent.clear();
        d.receive(|_| {});
        c.0.borrow_mut().cable = 0;
        assert!(!d.link() && !c.comes(&[1; 60]));
    }
}

#[test]
fn an_address_from_the_firmware_alone_outlives_a_sleep() {
    for id in [0x1063, 0x2060, 0x1083] {
        let c = card(chip(id, 0xC0).unwrap());
        let empty = |from_firmware: bool| {
            let mut m = c.0.borrow_mut();
            m.put(MASTER, 0);
            m.put(EEPROM_THERE, 0);
            m.put(ADDRESS, if from_firmware { 0x2233_4455 } else { 0 });
            m.put(ADDRESS + 4, if from_firmware { 0x0211 } else { 0 });
            m.master = false;
        };
        empty(true);
        let mac = try_start(c).unwrap().mac();
        assert_eq!(mac, MAC_IS);
        empty(false);
        assert!(try_start(c).is_none(), "it has none left");
        assert_eq!(try_again(c, mac).unwrap().mac(), MAC_IS);
        let m = c.0.borrow();
        assert_eq!((m.get(ADDRESS), m.get(ADDRESS + 4)), (0x2233_4455, 0x0211), "it takes frames for it");
    }
}

#[test]
fn cards_that_are_gone_or_unknown_are_refused() {
    for id in [0x1063, 0x1091] {
        let c = card(chip(id, 0x10).unwrap());
        c.0.borrow_mut().dead = true;
        assert!(try_start(c).is_none(), "it never comes back from its reset");
        assert!(!c.0.borrow().master);
        let c = card(chip(id, 0x10).unwrap());
        c.0.borrow_mut().gone = true;
        assert!(try_start(c).is_none(), "nothing answers");
        let c = card(chip(id, 0x10).unwrap());
        assert!(Alc::start(c.0.borrow().chip, c, 0, MAC_IS, |_| None, || ()).is_none(), "no memory");
        // Or it is gone later.
        let (mut d, c) = start(chip(id, 0x10).unwrap());
        c.0.borrow_mut().gone = true;
        for _ in 0..100 {
            d.receive(|_| panic!("not a frame"));
            d.send(&[1; 60]);
            assert!(!d.link());
        }
    }
    assert_eq!([0x1026, 0x1048, 0x2048, 0].map(|id| chip(id, 0)), [None; 4], "L1E, L1 and L2");
}
