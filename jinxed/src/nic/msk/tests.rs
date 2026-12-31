//! A model of the Yukon 2, strict about what a driver may do: the driver's
//! own code runs on it.

use std::boxed::Box;
use std::cell::RefCell;
use std::vec;
use std::vec::Vec;

use super::*;

struct State {
    chip: Chip,
    r: Vec<u8>,
    phy: [u16; 32],
    model: u16,
    /// What the PHY says in register 17 once it has negotiated; 0: no cable.
    cable: u16,
    /// Its address is in an EPROM, not from the firmware alone.
    eprom: bool,
    /// Its PHY does not answer; it is there at all.
    mute: bool,
    gone: bool,
    in_reset: bool,
    /// It reports what it does.
    tells: bool,
    resets: u32,
    master: bool,
    rx: usize,
    tx: usize,
    report: usize,
    /// It takes frames to send, but sends none.
    held: bool,
    sent: Vec<Vec<u8>>,
}

#[derive(Clone, Copy)]
struct Card(&'static RefCell<State>);

const MY_MAC: [u8; 6] = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
const GIGABIT: u16 = 0xAC00;
const FAST: u16 = 0x6C00;

/// Chip, revision, its memory in 4 KiB, its PHY.
const CARDS: [(u8, u8, u8, u16); 14] = [
    (XL, 0, 12, E1111),
    (XL, 3, 12, E1112),
    (EC_U, 1, 0, E1116),
    (EC_U, 2, 0, E1149),
    (EX, 1, 0, E1149),
    (EX, 2, 0, E1149R),
    (EC, 0, 12, E1111),
    (EC, 2, 12, 0x02),
    (FE, 1, 1, E3082),
    (FE_P, 0, 0, E3016),
    (SUPREME, 3, 0, PHYG65G),
    (ULTRA2, 0, 0, PHYG65G),
    (OPTIMA, 0, 0, E1116R),
    (OPTIMA2, 0, 0, E1118),
];

fn card((id, rev, room, model): (u8, u8, u8, u16)) -> Card {
    let mut r = vec![0u8; 0x4000];
    r[CHIP as usize] = id;
    r[REVISION as usize] = rev << 4;
    r[MEMORY as usize] = room;
    r[ADDRESS as usize..][..6].copy_from_slice(&MY_MAC);
    // Its PHYs off, and in their coma.
    r[PCI as usize + 0x43] = 0b1111 << 2;
    let chip = Chip { id, rev };
    let cable = if matches!(id, FE | FE_P) { FAST } else { GIGABIT };
    let m = State {
        chip,
        r,
        phy: [0; 32],
        model,
        cable,
        eprom: true,
        mute: false,
        gone: false,
        in_reset: true,
        tells: false,
        resets: 0,
        master: false,
        rx: 0,
        tx: 0,
        report: 0,
        held: false,
        sent: vec![],
    };
    Card(Box::leak(Box::new(RefCell::new(m))))
}

impl State {
    fn get(&self, at: u64) -> u32 {
        u32::from_le_bytes(self.r[at as usize..][..4].try_into().unwrap())
    }

    fn get16(&self, at: u64) -> u16 {
        self.get(at) as u16
    }

    fn put(&mut self, at: u64, v: &[u8]) {
        self.r[at as usize..][..v.len()].copy_from_slice(v);
    }

    fn fast_only(&self) -> bool {
        matches!(self.chip.id, FE | FE_P)
    }

    fn wrote(&mut self, at: u64, v: u32) {
        match at {
            CONTROL => {
                if v & RESET_ON as u32 != 0 {
                    assert!(self.get(RING_CONTROL + RX) & ON == 0 && self.get(RING_CONTROL + TX) & ON == 0, "stopped first");
                    self.in_reset = true;
                    self.resets += 1;
                    let keep = [CHIP, REVISION, MEMORY].map(|r| (r, self.r[r as usize]));
                    self.r[4..0x1C00].fill(0);
                    self.r[0x2800..].fill(0);
                    for (r, v) in keep {
                        self.r[r as usize] = v;
                    }
                    if self.eprom {
                        self.put(ADDRESS, &MY_MAC);
                    }
                    self.phy = [0; 32];
                }
                if v & RESET_OFF as u32 != 0 {
                    self.in_reset = false;
                }
            }
            _ if at >= PCI && at < PCI + 0x200 && at != PCI + 0x80 => {
                assert!(self.get(CONFIG_WRITE) & 0xFF == 2, "{at:x}: its PCI registers are locked");
            }
            MDIO => self.mdio(v as u16),
            STATUS if v & IN != 0 => (self.report, self.tells) = (0, false),
            STATUS if v & ON != 0 => {
                assert!(self.master, "rings only once it may reach memory");
                assert_eq!(self.get(STATUS_LAST) as usize, REPORTS - 1);
                assert_eq!(self.get(STATUS_LOW) % ALIGN as u32, 0);
                self.tells = true;
            }
            _ if at == RING_CONTROL + RX || at == RING_CONTROL + TX => {
                let q = at - RING_CONTROL;
                if v & IN != 0 {
                    if q == RX { self.rx = 0 } else { self.tx = 0 }
                }
                if v & ON != 0 {
                    assert_eq!(self.get(Q_CONTROL + q), 0x80, "its DMA is ready");
                    assert_eq!(self.get(RING_LAST + q) as usize, N - 1);
                }
            }
            _ if at == RING_FILLED + TX => self.transmit(),
            MODE if v & MODE_ON as u32 != 0 => {
                let speed = [0, 1 << 3, 1 << 3 | 1 << 7][(self.cable >> 14) as usize];
                assert_eq!(v & (1 << 3 | 1 << 7), speed);
                assert_eq!(v & 1 << 5 != 0, self.cable & 1 << 13 != 0);
            }
            _ => {}
        }
    }

    fn mdio(&mut self, v: u16) {
        assert_eq!(v >> 11, 0, "its PHY is the first");
        assert!(self.get(MAC) & IN == 0 && self.r[PHY as usize] as u32 & IN == 0, "still in their reset");
        if self.mute {
            // Busy for good.
            return self.put(MDIO, &(1u16 << 3).to_le_bytes());
        }
        let reg = (v >> 6 & 31) as usize;
        if v & 1 << 5 != 0 {
            let up = self.cable != 0 && self.phy[0] == 1 << 12;
            let out = match reg {
                1 => 0x7949 | (up as u16) << 2,
                2 => 0x0141,
                3 => 0x0C00 | self.model << 4,
                15 if !self.fast_only() => 0x3000,
                17 => self.cable,
                _ => self.phy[reg],
            };
            self.put(MDIO_DATA, &out.to_le_bytes());
            self.put(MDIO, &(1u16 << 4).to_le_bytes());
        } else {
            self.phy[reg] = self.get16(MDIO_DATA);
            // Its reset is over at once, and it looks for a link.
            self.phy[0] &= !(1 << 15 | 1 << 9);
            self.put(MDIO, &0u16.to_le_bytes());
        }
    }

    fn at(&self, low: u64, i: usize) -> u64 {
        (self.get(low + 4) as u64) << 32 | self.get(low) as u64 + 8 * i as u64
    }

    /// The two descriptors from place `i` of queue `q` on: address, length.
    fn described(&self, q: u64, i: usize) -> (u64, u32) {
        // SAFETY: the driver's ring, in memory of the test.
        let [high, one, low, two] = unsafe { (self.at(RING_LOW + q, i) as *const [u32; 4]).read() };
        assert_eq!((one, two >> 24), (0xA100_0000, 0xC1));
        ((high as u64) << 32 | low as u64, two & 0xFF_FFFF)
    }

    fn tells(&mut self, v: u32, what: u32) {
        assert!(self.tells);
        let at = self.at(STATUS_LOW, self.report) as *mut [u32; 2];
        // SAFETY: the driver's ring, in memory of the test.
        unsafe {
            assert_eq!((*at)[1], 0, "it was handed back");
            at.write([v, 1 << 31 | what]);
        }
        self.report = (self.report + 1) % REPORTS;
    }

    fn transmit(&mut self) {
        if self.held || self.get(MODE) & 1 << 12 == 0 {
            return;
        }
        while self.tx != self.get16(RING_FILLED + TX) as usize {
            let (at, what) = self.described(TX, self.tx);
            assert_eq!(what >> 16, 0x80);
            // SAFETY: the driver's buffer, in memory of the test.
            self.sent.push(unsafe { core::slice::from_raw_parts(at as *const u8, what as usize & 0xFFFF) }.to_vec());
            self.tx = (self.tx + 2) % N;
            self.tells(self.tx as u32, SENT << 24);
        }
    }
}

impl Card {
    /// A frame comes, with this said of it; whether there was room for it.
    fn comes_as(&self, frame: &[u8], status: u32, len: usize) -> bool {
        let mut m = self.0.borrow_mut();
        if m.get(MODE) & 1 << 11 == 0 || m.rx == m.get16(RING_FILLED + RX) as usize {
            return false;
        }
        let (at, room) = m.described(RX, m.rx);
        assert_eq!(room as usize, BUF);
        // SAFETY: the driver's buffer, in memory of the test.
        unsafe { core::ptr::copy_nonoverlapping(frame.as_ptr(), at as *mut u8, frame.len()) };
        m.rx = (m.rx + 2) % N;
        m.tells(status, CAME << 24 | len as u32);
        true
    }

    fn comes(&self, frame: &[u8]) -> bool {
        self.comes_as(frame, (frame.len() as u32) << 16 | 1 << 8, frame.len())
    }
}

macro_rules! access {
    ($($r:ident $w:ident $t:ty),*) => {$(
        fn $r(&self, at: u64) -> $t {
            let m = self.0.borrow();
            if m.gone {
                return !0;
            }
            assert!(!m.in_reset || at < 8 || at >= PCI && at < PCI + 0x200, "{at:x}: in its reset");
            <$t>::from_le_bytes(m.r[at as usize..][..size_of::<$t>()].try_into().unwrap())
        }

        fn $w(&self, at: u64, v: $t) {
            let mut m = self.0.borrow_mut();
            assert_eq!(at as usize % size_of::<$t>(), 0);
            m.put(at, &v.to_le_bytes());
            m.wrote(at, v as u32);
        }
    )*};
}

impl Regs for Card {
    access!(r8 w8 u8, r16 w16 u16, r32 w32 u32);
    fn delay(&self, _: u32) {}
}

/// Zeroed frames of the test, at the start of a page.
fn frames(pages: u64) -> Option<u64> {
    let v = Box::leak(vec![0u8; (pages as usize + 1) * 4096].into_boxed_slice());
    Some((v.as_ptr() as u64).next_multiple_of(4096))
}

fn try_again(c: Card, last: [u8; 6]) -> Option<Msk<Card>> {
    c.0.borrow_mut().master = false;
    let pcix = (c.0.borrow().chip.id == XL).then_some(0x50);
    Msk::start(c, pcix.is_none(), pcix, last, frames, || {
        assert!(c.0.borrow().resets > 0, "it still knows the firmware's rings");
        c.0.borrow_mut().master = true;
    })
}

fn try_start(c: Card) -> Option<Msk<Card>> {
    try_again(c, [0; 6])
}

fn start(which: (u8, u8, u8, u16)) -> (Msk<Card>, Card) {
    let c = card(which);
    let mut d = try_start(c).unwrap_or_else(|| panic!("{which:x?}"));
    assert!(d.link(), "{which:x?}");
    (d, c)
}

#[test]
fn frames_both_ways_and_round_the_rings() {
    for which in CARDS {
        let (mut d, c) = start(which);
        assert_eq!(d.mac(), MY_MAC);
        // Past the end of all three rings.
        for n in 0..2500usize {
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
fn each_chip_is_set_up_as_it_needs() {
    for which @ (id, rev, room, model) in CARDS {
        let (_, c) = start(which);
        let m = c.0.borrow();
        assert_eq!((m.phy[4], m.phy[9]), (0x1E1, if m.fast_only() { 0 } else { 0x300 }), "{which:x?}");
        assert_eq!((m.get(INT_MASK), m.get(ERROR_MASK), m.get(CONFIG_WRITE) & 0xFF), (0, 0, 1));
        assert_eq!(m.get(PCI + 0x40) & 0b11 << 26, 0, "the PHYs have power");
        assert_eq!(m.get(PCI + 0x40) >> 28 & 1 != 0, id == XL && rev > 1);
        assert_eq!(m.get(RX_FIFO_DROP), if id == XL { 0 } else { BAD });
        // Its memory is split with no gap, two thirds to receive.
        if room != 0 {
            let [a, b, c, d] = [ROOM_START + RX, ROOM_END + RX, ROOM_START + TX, ROOM_END + TX].map(|r| m.get(r));
            assert_eq!((a, b + 1, d + 1), (0, c, room as u32 * 512));
            assert!(b + 1 >= d + 1 - c && (b + 1) % 128 == 0);
        } else {
            assert_eq!(m.get16(RX_FIFO_GO_ON), 0x60);
        }
        assert_eq!(m.phy[16] & (1 << 11) != 0, model != E3016);
        // The filter has its address twice.
        for i in 0..6 {
            assert_eq!(m.r[(MAC_IS + i / 2 * 4 + i % 2) as usize], MY_MAC[i as usize]);
            assert_eq!(m.r[(MAC_IS + 12 + i / 2 * 4 + i % 2) as usize], MY_MAC[i as usize]);
        }
    }
}

#[test]
fn it_is_left_alone_while_another_card_is_used() {
    let (mut d, c) = start(CARDS[1]);
    let resets = c.0.borrow().resets;
    // Sent and reported, but nobody receives from it any more.
    assert!(d.send(&[1; 60]) && c.0.borrow().sent.len() == 1);
    for _ in 0..30 {
        assert!(d.link());
    }
    assert_eq!(c.0.borrow().resets, resets);
    d.receive(|_| panic!("nothing came"));
    assert!(d.send(&[2; 60]) && d.link());
}

#[test]
fn a_burst_fills_the_ring() {
    let (mut d, c) = start(CARDS[3]);
    for _ in 0..12 {
        assert_eq!((0..1000).take_while(|i| c.comes(&[*i as u8; 100])).count(), RX_BUFS);
        let mut got = 0;
        d.receive(|f| {
            assert_eq!(f, [got as u8; 100]);
            got += 1;
        });
        assert_eq!(got, RX_BUFS);
    }
}

#[test]
fn bad_frames_are_dropped() {
    let (mut d, c) = start(CARDS[3]);
    let good = 1 << 8;
    // A bad CRC, not good, two lengths, too long, far too long, too short.
    for (status, len) in
        [(100 << 16 | good | 2, 100), (100 << 16, 100), (99 << 16 | good, 100), (1519 << 16 | good, 1519), (!0, 0xFFFF), (13 << 16 | good, 13), (good, 0)]
    {
        assert!(c.comes_as(&[1; 100], status, len));
    }
    // What nobody asked for.
    c.0.borrow_mut().tells(0, 0x65 << 24);
    assert!(c.comes(&[2; 100]));
    let mut got = vec![];
    d.receive(|f| got.push(f.to_vec()));
    assert_eq!(got, [[2; 100]]);
    // The first FE+ says nothing right of a frame but its length.
    let (mut d, c) = start(CARDS[9]);
    assert!(c.comes_as(&[3; 100], 0, 100) && c.comes_as(&[3; 100], 0, 1519));
    let mut got = vec![];
    d.receive(|f| got.push(f.to_vec()));
    assert_eq!(got, [[3; 100]]);
}

#[test]
fn a_card_that_lost_its_way_starts_again() {
    // It says it sent more than it was given, or is outside of the ring.
    for at in [4, 600, 0xFFF] {
        let (mut d, c) = start(CARDS[7]);
        assert!(d.send(&[1; 60]));
        c.0.borrow_mut().tells(at, SENT << 24);
        let resets = c.0.borrow().resets;
        d.receive(|_| panic!("not a frame"));
        assert!(!d.has_room() && !d.send(&[0; 60]));
        assert!(!d.link() && d.link(), "it looks for the link again");
        assert_eq!(c.0.borrow().resets, resets + 1);
        assert!(c.comes(&[3; 100]) && d.send(&[1; 60]));
        let mut n = 0;
        d.receive(|_| n += 1);
        assert_eq!(n, 1);
    }
    // A descriptor it does not know, time and again: it is given up.
    let (mut d, c) = start(CARDS[7]);
    let resets = c.0.borrow().resets;
    for _ in 0..100 {
        if d.link() {
            c.0.borrow_mut().put(INT_SOURCE, &1u32.to_le_bytes());
            d.receive(|_| {});
            assert!(!d.has_room());
        }
    }
    assert_eq!(c.0.borrow().resets, resets + 3);
    // So is one whose PHY is mute.
    let (mut d, c) = start(CARDS[7]);
    c.0.borrow_mut().mute = true;
    assert!((0..100).all(|_| !d.link()) && c.0.borrow().resets == resets + 3);
    // And its queues that ran over are opened again.
    let (mut d, c) = start(CARDS[7]);
    c.0.borrow_mut().put(MAC_SOURCE, &[0b1010]);
    d.receive(|_| {});
    assert_eq!((c.0.borrow().get(RX_FIFO), c.0.borrow().get(TX_FIFO)), (1 << 5, 1 << 6));
}

#[test]
fn a_full_ring_to_send_waits_for_the_card() {
    let (mut d, c) = start(CARDS[7]);
    for _ in 0..3 {
        c.0.borrow_mut().held = true;
        assert_eq!((0..1000).take_while(|_| d.send(&[1; 60])).count(), TX_BUFS);
        assert!(!d.has_room());
        // Half of a frame's descriptors is not the frame.
        let at = (d.tx_sent + 1) % N;
        c.0.borrow_mut().tells(at as u32, SENT << 24);
        d.receive(|_| {});
        assert!(!d.has_room());
        c.0.borrow_mut().held = false;
        c.0.borrow_mut().transmit();
        d.receive(|_| {});
        assert_eq!(c.0.borrow().sent.len(), TX_BUFS);
        c.0.borrow_mut().sent.clear();
        assert!(d.send(&[1; 60]) && !d.send(&[]) && !d.send(&[0; BUF + 1]));
        d.receive(|_| {});
        c.0.borrow_mut().sent.clear();
    }
    // If it never goes on, it is started again.
    c.0.borrow_mut().held = true;
    assert!(d.send(&[1; 60]));
    let resets = c.0.borrow().resets;
    for _ in 0..11 {
        // Frames that come in meanwhile are no sign that it sends.
        c.comes(&[3; 100]);
        d.link();
        d.receive(|_| {});
    }
    assert_eq!(c.0.borrow().resets, resets + 1);
    assert!(d.link() && d.send(&[1; 60]));
}

#[test]
fn the_link_comes_and_goes() {
    let c = card(CARDS[2]);
    c.0.borrow_mut().cable = 0;
    let mut d = try_start(c).unwrap();
    assert!(!d.link() && !c.comes(&[1; 60]));
    for cable in [GIGABIT, FAST, 0x4C00, 0x0C00, 0x2C00] {
        c.0.borrow_mut().cable = cable;
        assert!(d.link() && c.comes(&[1; 60]));
        assert!(d.send(&[1; 60]));
        assert_eq!(c.0.borrow_mut().sent.pop().unwrap(), [1; 60]);
        d.receive(|_| {});
        c.0.borrow_mut().cable = 0;
        assert!(!d.link() && !c.comes(&[1; 60]));
    }
}

#[test]
fn an_address_from_the_firmware_alone_outlives_a_sleep() {
    let c = card(CARDS[3]);
    c.0.borrow_mut().eprom = false;
    let mac = try_start(c).unwrap().mac();
    assert_eq!(mac, MY_MAC);
    // A sleep takes all of it.
    let sleep = || c.0.borrow_mut().put(RING_CONTROL + RX, &[0]);
    sleep();
    c.0.borrow_mut().put(RING_CONTROL + TX, &[0]);
    assert!(try_start(c).is_none(), "it has none left");
    assert_eq!(try_again(c, mac).unwrap().mac(), MY_MAC);
}

#[test]
fn cards_that_are_gone_or_unknown_are_refused() {
    for which in CARDS {
        let c = card(which);
        c.0.borrow_mut().mute = true;
        assert!(try_start(c).is_none(), "its PHY never answers");
        let c = card(which);
        c.0.borrow_mut().gone = true;
        assert!(try_start(c).is_none(), "nothing answers");
        assert!(Msk::start(card(which), true, None, MY_MAC, |_| None, || ()).is_none(), "no memory");
        let c = card(which);
        c.0.borrow_mut().put(SOCKET, b"S");
        assert!(try_start(c).is_none(), "a fibre");
        // Or it is gone later, lost or not.
        for lost in [false, true] {
            let (mut d, c) = start(which);
            c.0.borrow_mut().gone = true;
            d.lost = lost;
            for _ in 0..100 {
                d.receive(|_| panic!("not a frame"));
                d.send(&[1; 60]);
                assert!(!d.link());
            }
        }
    }
    // The first Yukon, and one that is not there.
    for id in [0xB0, 0xBB, 0xBF] {
        assert!(try_start(card((id, 0, 0, E1111))).is_none());
    }
    assert!(is_yukon(0x11AB, 0x4362) && is_yukon(0x1148, 0x9E00) && is_yukon(0x1186, 0x4B00));
    assert!(!is_yukon(0x11AB, 0x4320) && !is_yukon(0x11AB, 0x4344) && !is_yukon(0x1186, 0x4362));
}
