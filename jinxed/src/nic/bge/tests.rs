//! A model of the BCM57xx, strict about what a driver may do: the driver's
//! own code runs on it.

use std::boxed::Box;
use std::cell::RefCell;
use std::vec;
use std::vec::Vec;

use super::*;

struct State {
    chip: Chip,
    r: Vec<u8>,
    config: [u32; 64],
    memory: Vec<u32>,
    ape: Vec<u32>,
    phy: [u16; 32],
    /// What the PHY says in register 25 once it has negotiated; 0: no cable.
    cable: u16,
    port: u8,
    /// Its firmware answers; it stops when told to; it is there at all.
    firmware: bool,
    stuck: bool,
    gone: bool,
    /// The other processor holds this lock.
    taken: Option<u64>,
    held: Vec<u64>,
    resets: u32,
    rx: usize,
    came: usize,
    tx: usize,
    sent: Vec<Vec<u8>>,
    /// How long it still cannot be spoken to after a reset, and how long the
    /// driver waited, in microseconds.
    away: u32,
    waited: u32,
    /// Its PHY never answers.
    mute: bool,
}

#[derive(Clone, Copy)]
struct Card(&'static RefCell<State>);
#[derive(Clone, Copy)]
struct Ape(&'static RefCell<State>);
/// The driver has one kind of registers: these are both.
#[derive(Clone, Copy)]
enum Both {
    Card(Card),
    Ape(Ape),
}

const MAC_IS: [u8; 6] = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
const GIGABIT: u16 = 0x0700;
const EXPRESS: u8 = 0xAC;

/// Card, chip number, port.
const CARDS: [(u16, u32, u8); 19] = [
    (0x165D, 0x3000, 0),
    (0x169C, 0x3003, 0),
    (0x170D, 0x3003, 0),
    (0x1677, 0x4000, 0),
    (0x1659, 0x4101, 0),
    (0x1600, 0x6002, 0),
    (0x1673, 0xA002, 0),
    (0x1693, 0xB002, 0),
    (0x1713, 0xC002, 0),
    (0x1698, 0x0578_4100, 0),
    (0x1681, 0x0576_1100, 0),
    (0x1692, 0x5778_0001, 0),
    (0x1655, 0x0571_7000, 1),
    (0x1657, 0x0571_9001, 3),
    (0x165F, 0x0572_0000, 1),
    (0x16B4, 0x5778_5100, 0),
    (0x1686, 0x5776_6001, 0),
    (0x1687, 0x0576_2100, 0),
    (0x1665, 0x0571_7200, 0),
];

fn card((device, id, port): (u16, u32, u8)) -> Card {
    let mut config = [0; 64];
    config[1] = 0b110 | 1 << 4;
    config[3] = 0x10;
    config[(EXPRESS as usize + 4) / 4] = 1;
    if id < 0x1_0000 {
        config[CONTROL as usize / 4] = id << 16;
    } else {
        config[CONTROL as usize / 4] = 0xF000 << 16;
        let at = if IDS_LATE.contains(&device) { 0xF4 } else if IDS_57765.contains(&device) { 0xFC } else { 0xBC };
        config[at / 4] = id;
    }
    let c = Card(Box::leak(Box::new(RefCell::new(State {
        chip: Chip { asic: B5705, id, device },
        r: vec![0; 0x1_0000],
        config,
        memory: vec![0; 0x5000],
        ape: vec![0; 0x9000 / 4],
        phy: [0; 32],
        cable: GIGABIT,
        port,
        firmware: true,
        stuck: false,
        gone: false,
        taken: None,
        held: vec![],
        resets: 0,
        rx: 0,
        came: 0,
        tx: 0,
        sent: vec![],
        away: 0,
        waited: 0,
        mute: false,
    }))));
    let chip = chip(device, &c).unwrap();
    let mut m = c.0.borrow_mut();
    m.chip = chip;
    if chip.slow() {
        // The 5906 says it its own way.
        m.cable = if chip.asic == B5906 { 0x0009 } else { 0x0500 };
    }
    m.ape[APE_THERE as usize / 4] = 0x4150_4521;
    m.ape[APE_READY as usize / 4] = 1 << 8;
    // As a firmware that started from the network left it: running.
    for part in [RX_MODE, READER, WRITER, TELL, POOL] {
        m.put(part, ON);
    }
    if device == 0x169C {
        m.put(MISC, 0x1_0000);
    }
    drop(m);
    c
}

impl State {
    fn get(&self, at: u64) -> u32 {
        u32::from_le_bytes(self.r[at as usize..][..4].try_into().unwrap())
    }

    fn put(&mut self, at: u64, v: u32) {
        self.r[at as usize..][..4].copy_from_slice(&v.to_le_bytes());
    }

    fn passes(&mut self, us: u32) {
        self.away = self.away.saturating_sub(us);
    }

    fn master(&self) -> bool {
        self.config[1] & 0b100 != 0
    }

    fn reset(&mut self, v: u32) {
        assert_eq!(self.config[CONTROL as usize / 4] & 0xFF, CONTROL_ALWAYS | CONTROL_STATE);
        assert_eq!(v & 1 << 26 == 0, self.chip.saves(), "the PHY's power");
        if self.ape_runs() {
            assert!(self.held.contains(&LOCK_RESET));
        }
        if self.master() {
            for part in [RX_MODE, READER, WRITER, TELL, RX_BUFS_IN, SEND_PICK] {
                assert!(self.stuck || self.get(part) & ON == 0, "stopped before a reset");
            }
        }
        self.resets += 1;
        self.away = if self.chip.asic == B5705 { 0 } else if self.chip.id == 0x4000 { 600_000 } else { 100_000 };
        (self.rx, self.came, self.tx) = (0, 0, 0);
        self.r.fill(0);
        if self.stuck {
            return;
        }
        self.config[1] = 0;
        self.config[3] = 0;
        if self.firmware {
            if self.chip.asic == B5906 {
                return self.put(CPU_5906, 1 << 26);
            }
            assert_eq!(self.memory[MEM_BOOT as usize / 4], MAGIC);
            self.memory[MEM_BOOT as usize / 4] = !MAGIC;
            self.memory[MEM_ADDRESS as usize / 4] = 0x484B_0211;
            self.memory[MEM_ADDRESS as usize / 4 + 1] = 0x2233_4455;
        }
    }

    fn wrote(&mut self, at: u64, v: u32) {
        assert!(self.config[1] & 0b10 != 0, "its registers are off");
        assert!(self.config[CONTROL as usize / 4] & CONTROL_ALWAYS == CONTROL_ALWAYS);
        if self.stuck && v & ON != 0 {
            self.put(at, v & !ON);
        }
        let moved = if self.chip.asic == B5906 { MBX_5906 } else { 0 };
        assert!(moved == 0 || !(0x200..0x400).contains(&at), "the 5906's mailboxes are elsewhere");
        match at {
            MISC if v & 1 != 0 => {
                assert!(self.chip.asic >= B5750 && self.chip.asic != B5906);
                self.reset(v);
            }
            FLASH_LOCK if v & 1 << 1 != 0 => self.put(at, 1 << 9),
            FLASH_LOCK => self.put(at, 0),
            FLASH => {
                assert!(self.get(FLASH_LOCK) != 0 && self.get(FLASH_OPEN) & 1 != 0);
                let word = [0x0000_0211, 0x2233_4455][(self.get(FLASH_AT) as usize - 0x10) / 4];
                self.put(FLASH_DATA, word);
            }
            MDIO => self.mdio(v),
            READER | WRITER if v & ON != 0 => assert!(self.master() && self.resets > 0, "memory only once it is reset"),
            RX_MODE if v & ON != 0 => {
                assert_eq!(self.get(RX_RING + 8) >> 16, 512);
                let n = if self.chip.new() { 1024 } else { 512 };
                assert_eq!(self.window(MEM_CAME)[2], n << 16);
                assert_eq!(self.window(MEM_TX)[2], 512 << 16);
                if self.chip.new() {
                    assert_eq!(self.window(MEM_TX + 16)[2], 2, "no other ring is on");
                }
                for part in [RX_DATA, RX_DATA_DONE, RX_BUFS_IN, RX_BUFS_DONE, LISTS, TELL, READER, WRITER, SEND_PICK, SEND_DATA, TX_MODE] {
                    assert!(self.get(part) & ON != 0, "{part:#x} is off");
                }
            }
            _ if at == MBX_TX + moved => self.transmit(),
            _ => {}
        }
    }

    fn mdio(&mut self, v: u32) {
        assert_eq!(self.get(MDIO_MODE) & MDIO_LOOKS, 0);
        if self.mute {
            return;
        }
        if self.ape_runs() {
            assert!(self.held.contains(&LOCK_PHY[self.port as usize]), "the PHY is shared");
        }
        let there = if self.chip.ports() { self.port as u32 + 1 } else { 1 };
        assert_eq!(v >> 21 & 31, there);
        let reg = (v >> 16 & 31) as usize;
        if v & 1 << 26 != 0 {
            assert!(self.chip.asic != B5906 || !matches!(reg, 9 | 0x18));
            self.phy[reg] = v as u16;
            self.phy[0] &= !(1 << 15 | 1 << 9);
        }
        let out = match reg {
            1 if self.cable != 0 && self.phy[0] == 1 << 12 => 0x796D,
            1 => 0x7949,
            0x19 => self.cable,
            _ => self.phy[reg],
        };
        self.put(MDIO, v & !0xFFFF & !MDIO_BUSY | out as u32);
    }

    fn ape_runs(&self) -> bool {
        self.chip.shared() && self.ape[APE_READY as usize / 4] != 0
    }

    fn window(&self, at: u32) -> [u32; 4] {
        [0, 4, 8, 12].map(|k| self.get(WINDOW + at as u64 + k))
    }

    /// How far it is, told in the driver's memory.
    fn tell(&self) {
        let at = ((self.get(TELL_AT) as u64) << 32 | self.get(TELL_AT + 4) as u64) + 16;
        // SAFETY: the driver's page, in memory of the test.
        unsafe { (at as *mut u32).write((self.tx as u32) << 16 | self.came as u32) };
    }

    fn mailbox(&self, at: u64) -> usize {
        self.get(at + if self.chip.asic == B5906 { MBX_5906 } else { 0 }) as usize
    }

    fn transmit(&mut self) {
        while self.get(TX_MODE) & ON != 0 && self.tx != self.mailbox(MBX_TX) {
            let [high, low, ..] = self.window(MEM_TX);
            let p = ((high as u64) << 32 | low as u64) + 16 * self.tx as u64;
            // SAFETY: the driver's ring and buffers, in memory of the test.
            let [high, low, len, tag] = unsafe { (p as *const [u32; 4]).read() };
            assert_eq!((len & 0xFFFF, tag), (1 << 2, 0));
            let at = (high as u64) << 32 | low as u64;
            self.sent.push(unsafe { core::slice::from_raw_parts(at as *const u8, (len >> 16) as usize) }.to_vec());
            self.tx = (self.tx + 1) % 512;
            self.tell();
        }
    }

    /// What came last: its words.
    fn last(&self) -> *mut [u32; 8] {
        let n = if self.chip.new() { 1024 } else { 512 };
        let [high, low, ..] = self.window(MEM_CAME);
        (((high as u64) << 32 | low as u64) + 32 * ((self.came + n - 1) % n) as u64) as *mut _
    }
}

impl Config for Card {
    fn get(&self, at: u8) -> u32 {
        let m = self.0.borrow();
        match at {
            _ if m.gone => !0,
            MEM => m.memory[m.config[MEM_AT as usize / 4] as usize / 4],
            _ => m.config[at as usize / 4],
        }
    }

    fn set(&self, at: u8, v: u32) {
        let mut m = self.0.borrow_mut();
        match at {
            CONTROL => m.config[CONTROL as usize / 4] = m.config[CONTROL as usize / 4] & !0xFFFF | v & 0xFFFF,
            MEM => {
                let to = m.config[MEM_AT as usize / 4];
                assert!(m.chip.asic != B5906 || to < 0x300);
                m.memory[to as usize / 4] = v;
            }
            REG => {
                assert_eq!(m.config[REG_AT as usize / 4], MISC as u32);
                assert!(matches!(m.chip.asic, B5705 | B5906));
                m.reset(v);
            }
            _ => m.config[at as usize / 4] = v,
        }
    }
}

impl Card {
    fn comes(&self, frame: &[u8]) -> bool {
        let mut m = self.0.borrow_mut();
        if m.get(RX_MODE) & ON == 0 || m.rx == m.mailbox(MBX_RX) {
            return false;
        }
        let ring = (m.get(RX_RING) as u64) << 32 | m.get(RX_RING + 4) as u64;
        // SAFETY: the driver's rings and buffers, in memory of the test.
        unsafe {
            let mut bd = ((ring + 32 * m.rx as u64) as *const [u32; 8]).read();
            assert_eq!((bd[2] & 0xFFFF, bd[3]), (BUF as u32, 4));
            core::ptr::copy_nonoverlapping(frame.as_ptr(), ((bd[0] as u64) << 32 | bd[1] as u64) as *mut u8, frame.len());
            bd[2] = bd[2] & 0xFFFF_0000 | (frame.len() + 4) as u32;
            m.rx = (m.rx + 1) % 512;
            m.came = (m.came + 1) % if m.chip.new() { 1024 } else { 512 };
            m.last().write(bd);
        }
        m.tell();
        true
    }
}

impl Regs for Both {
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
        match self {
            Both::Ape(Ape(m)) => m.borrow().ape[at as usize / 4],
            Both::Card(Card(m)) if m.borrow().gone => !0,
            Both::Card(Card(m)) => {
                assert_eq!(m.borrow().away, 0, "it is still in its reset");
                assert!(m.borrow().config[1] & 0b10 != 0, "its registers are off");
                m.borrow().get(at)
            }
        }
    }
    fn w32(&self, at: u64, v: u32) {
        assert_eq!(at % 4, 0);
        match self {
            Both::Card(Card(m)) => {
                let mut m = m.borrow_mut();
                if !m.gone {
                    assert_eq!(m.away, 0, "it is still in its reset");
                    m.put(at, v);
                    m.wrote(at, v);
                }
            }
            Both::Ape(Ape(m)) => {
                let mut m = m.borrow_mut();
                m.ape[at as usize / 4] = v;
                let (ask, given) = if m.chip.asic == B5761 { (0x2C, 0x4C) } else { (0x8400, 0x8420) };
                if (ask..ask + 32).contains(&at) {
                    let lock = (at - ask) / 4;
                    assert!(!m.held.contains(&lock), "asked for twice");
                    if m.taken != Some(lock) {
                        m.held.push(lock);
                        m.ape[(given + 4 * lock) as usize / 4] = v;
                    }
                } else if (given..given + 32).contains(&at) {
                    let lock = (at - given) / 4;
                    m.held.retain(|&l| l != lock);
                    m.ape[at as usize / 4] = 0;
                } else if at == APE_EVENT {
                    assert_eq!(v, 1);
                    m.ape[APE_EVENTS as usize / 4] &= !(1 << 31);
                }
            }
        }
    }
    fn delay(&self, us: u32) {
        let (Both::Card(Card(m)) | Both::Ape(Ape(m))) = self;
        m.borrow_mut().passes(us);
        m.borrow_mut().waited += us;
    }

    /// (Its waits are long: a few looks are as good here.)
    fn until(&self, us: u32, mut done: impl FnMut() -> bool) -> bool {
        (0..us.min(50)).any(|_| done()) || {
            self.delay(us);
            false
        }
    }
}

/// The timer looks at the link, half a second later: it never waits long.
fn look(d: &mut Driver, c: Card) -> bool {
    c.0.borrow_mut().passes(500_000);
    c.0.borrow_mut().waited = 0;
    let up = d.link();
    assert!(c.0.borrow().waited < 30_000, "{} us", c.0.borrow().waited);
    up
}

/// Zeroed frames of the test, at the start of a page.
fn frames(pages: u64) -> Option<u64> {
    let v = Box::leak(vec![0u8; (pages as usize + 1) * 4096].into_boxed_slice());
    Some((v.as_ptr() as u64).next_multiple_of(4096))
}

type Driver = Bge<Both, Card>;

fn try_start(c: Card) -> Option<Driver> {
    try_again(c, [0; 6])
}

/// After a sleep, with the address it had.
fn try_again(c: Card, last: [u8; 6]) -> Option<Driver> {
    let (chip, port) = (c.0.borrow().chip, c.0.borrow().port);
    c.0.borrow_mut().config[1] &= !0b100;
    let express = if chip.asic == B5705 { 0 } else { EXPRESS };
    let ape = chip.shared().then_some(Both::Ape(Ape(c.0)));
    Bge::start(chip, Both::Card(c), ape, c, port, express, last, frames, || {
        assert!(c.0.borrow().resets > 0, "it still knows the firmware's rings");
        c.0.borrow_mut().config[1] |= 0b100;
    })
}

fn start(which: (u16, u32, u8)) -> (Driver, Card) {
    let c = card(which);
    let mut d = try_start(c).unwrap_or_else(|| panic!("{which:x?}"));
    assert!(d.link(), "{which:x?}");
    (d, c)
}

#[test]
fn frames_both_ways_and_round_the_rings() {
    for which in CARDS {
        let (mut d, c) = start(which);
        assert_eq!(d.mac(), MAC_IS);
        for n in 0..1200usize {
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
    for which in CARDS {
        let (_, c) = start(which);
        let m = c.0.borrow();
        assert_eq!(m.phy[4], 0x1E1);
        assert_eq!(m.phy[9], if m.chip.slow() { 0 } else { 0x300 }, "gigabit is offered by those that have it");
        assert_eq!(m.get(MAC) & (PORT | HALF), if m.chip.slow() { PORT_SLOW } else { PORT_GIGABIT });
        assert_eq!(m.config[1] & 0xFFFF, 0b110, "no write and invalidate");
        assert_eq!(m.config[3], 0x10, "given back after a reset");
        assert_eq!(m.mailbox(MBX_QUIET), 1);
        assert_eq!(m.held, [], "no lock is kept");
        assert_eq!(m.ape[APE_US as usize / 4 + 7], m.chip.shared() as u32, "the other processor knows");
        assert_eq!(m.get(MAC) & MAC_SHARED != 0, m.chip.shared());
        assert_eq!(m.get(MODE) & 0xFF & !0xC0, MODE_ALWAYS);
        assert!(m.memory[0x300 / 4..0xB50 / 4].iter().all(|&v| v == 0) || m.chip.asic == B5906);
        if m.chip.asic != B5705 {
            let most = if matches!(m.chip.asic, B5719 | B5720) { 4 } else { 5 };
            assert_eq!(m.config[(EXPRESS as usize + 8) / 4] >> 12 & 7, most);
        }
    }
}

#[test]
fn a_burst_fills_the_ring() {
    for which in [CARDS[4], CARDS[13]] {
        let (mut d, c) = start(which);
        for _ in 0..10 {
            assert_eq!((0..1000).take_while(|i| c.comes(&[*i as u8; 100])).count(), RX_BUFS - 1);
            let mut got = 0;
            d.receive(|f| {
                assert_eq!(f, [got as u8; 100]);
                got += 1;
            });
            assert_eq!(got, RX_BUFS - 1);
        }
    }
}

#[test]
fn bad_frames_are_dropped() {
    let (mut d, c) = start(CARDS[4]);
    // Too long for a buffer, too short, broken.
    for (len, flags) in [(0xFFFF, 4), (1537, 4), (17, 4), (0, 4), (104, 4 | 1 << 10)] {
        assert!(c.comes(&[1; 100]));
        // SAFETY: the driver's ring, in memory of the test.
        unsafe {
            let last = &mut *c.0.borrow().last();
            last[2] = last[2] & 0xFFFF_0000 | len;
            last[3] = flags;
        }
    }
    assert!(c.comes(&[2; 100]));
    let mut got = vec![];
    d.receive(|f| got.push(f.to_vec()));
    assert_eq!(got, [[2; 100]]);
}

#[test]
fn a_card_that_lost_its_way_starts_again() {
    for which in [CARDS[3], CARDS[7], CARDS[14]] {
        for wrong in 0..4 {
            let (mut d, c) = start(which);
            assert!(c.comes(&[1; 100]));
            // SAFETY: the driver's rings, in memory of the test.
            unsafe {
                let last = &mut *c.0.borrow().last();
                match wrong {
                    // A buffer there is not, twice; the ring that is off.
                    0 => last[2] = 0xFFFF_0000 | 104,
                    1 => last[2] = (RX_BUFS as u32) << 16 | 104,
                    2 => last[3] = 1 << 5 | 4,
                    // It is past the end of the ring.
                    _ => c.0.borrow_mut().came = 1024,
                }
            }
            c.0.borrow().tell();
            d.receive(|_| panic!("not a frame"));
            assert!(!d.has_room() && !d.send(&[0; 60]));
            assert!(!look(&mut d, c) && !d.has_room(), "in its reset");
            while c.0.borrow().away > 500_000 || d.lost {
                assert!(!look(&mut d, c));
            }
            assert!(look(&mut d, c), "it looks for the link again");
            assert!(c.comes(&[3; 100]));
            let mut n = 0;
            d.receive(|_| n += 1);
            assert_eq!(n, 1);
        }
    }
}

#[test]
fn a_full_ring_to_send_waits_for_the_card() {
    for which in [CARDS[8], CARDS[15]] {
        let (mut d, c) = start(which);
        let on = c.0.borrow().get(TX_MODE);
        c.0.borrow_mut().put(TX_MODE, 0);
        assert_eq!((0..1000).take_while(|_| d.send(&[1; 60])).count(), TX_BUFS);
        assert!(!d.has_room());
        c.0.borrow_mut().put(TX_MODE, on);
        c.0.borrow_mut().transmit();
        assert_eq!(c.0.borrow().sent.len(), TX_BUFS);
        assert!(d.send(&[1; 60]) && !d.send(&[]) && !d.send(&[0; 1519]));
        // It says it is somewhere it cannot be.
        c.0.borrow_mut().tx = 512;
        c.0.borrow().tell();
        assert!(!d.has_room() && !d.send(&[1; 60]));
        c.0.borrow_mut().tx = TX_BUFS;
        c.0.borrow().tell();
        // And if it never goes on, it is started again.
        c.0.borrow_mut().put(TX_MODE, 0);
        let resets = c.0.borrow().resets;
        for _ in 0..12 {
            look(&mut d, c);
        }
        assert_eq!(c.0.borrow().resets, resets + 1);
        assert!(look(&mut d, c) && d.send(&[1; 60]));
    }
}

#[test]
fn the_link_comes_and_goes() {
    let c = card(CARDS[7]);
    c.0.borrow_mut().cable = 0;
    let mut d = try_start(c).unwrap();
    assert!(!d.link());
    for (cable, mac) in [(0x700, PORT_GIGABIT), (0x600, PORT_GIGABIT | HALF), (0x500, PORT_SLOW), (0x300, PORT_SLOW | HALF), (0x200, PORT_SLOW)] {
        c.0.borrow_mut().cable = cable;
        assert!(d.link() && c.comes(&[1; 60]) && d.send(&[1; 60]));
        assert_eq!(c.0.borrow().get(MAC) & (PORT | HALF), mac);
        d.receive(|_| {});
        c.0.borrow_mut().cable = 0;
        assert!(!d.link());
    }
}

#[test]
fn a_5719_is_held_back_until_it_has_sent() {
    let c = card(CARDS[13]);
    let mut d = try_start(c).unwrap();
    // As it wakes up after another reset, with a long frame in.
    d.held = true;
    d.set(READER_BURST, 0, d.hold());
    assert!(d.link());
    for _ in 0..5 {
        assert!(c.0.borrow().get(READER_BURST) & 1 << 25 != 0);
        assert!(d.link() && d.send(&[1; 60]));
    }
    assert!(d.link() && c.0.borrow().get(READER_BURST) & 1 << 25 == 0);
}

#[test]
fn the_second_processor() {
    // It does not run: it is left alone.
    let c = card(CARDS[14]);
    c.0.borrow_mut().ape[APE_READY as usize / 4] = 0;
    let mut d = try_start(c).unwrap();
    assert!(d.link() && c.0.borrow().ape[APE_US as usize / 4] == 0);
    assert_eq!(c.0.borrow().get(MAC) & MAC_SHARED, 0);
    // It keeps the PHY to itself for a while, and nothing waits for it.
    let (mut d, c) = start(CARDS[14]);
    c.0.borrow_mut().taken = Some(LOCK_PHY[1]);
    assert!(look(&mut d, c) && c.comes(&[1; 60]) && d.send(&[1; 60]));
    c.0.borrow_mut().taken = None;
    assert!((0..20).all(|_| look(&mut d, c)));
    // But not for good: then there is no link here, and it is left alone.
    c.0.borrow_mut().taken = Some(LOCK_PHY[1]);
    let resets = c.0.borrow().resets;
    let up: Vec<_> = (0..30).map(|_| look(&mut d, c)).collect();
    assert_eq!(up.iter().position(|up| !up), Some(3));
    assert!(!up[3..].contains(&true) && c.0.borrow().resets == resets + 3);
    c.0.borrow_mut().waited = 0;
    assert!(!look(&mut d, c) && c.0.borrow().waited == 0, "nothing more is asked");
    let c = card(CARDS[14]);
    c.0.borrow_mut().taken = Some(LOCK_PHY[1]);
    assert!(try_start(c).is_none());
    // Its memory: it is just not told.
    let c = card(CARDS[10]);
    c.0.borrow_mut().taken = Some(LOCK_MEMORY);
    assert!(try_start(c).unwrap().link());
}

#[test]
fn where_the_address_is() {
    // No firmware answered, which some boards have not: the one in its
    // registers before the reset.
    let c = card(CARDS[4]);
    c.0.borrow_mut().firmware = false;
    c.0.borrow_mut().put(ADDRESS, 0x0211);
    c.0.borrow_mut().put(ADDRESS + 4, 0x2233_4455);
    let mut d = try_start(c).unwrap();
    assert_eq!(d.mac(), MAC_IS);
    assert!(c.0.borrow().waited < 1_500_000, "it is waited for once");
    // Nor is it waited for when the card is started again.
    d.lost = true;
    assert_eq!([0; 5].map(|_| look(&mut d, c)), [false, false, false, false, true]);
    let c = card(CARDS[4]);
    c.0.borrow_mut().firmware = false;
    assert!(try_start(c).is_none(), "none at all");
    assert_eq!(try_again(c, MAC_IS).unwrap().mac(), MAC_IS, "after a sleep");
    assert_eq!((c.0.borrow().get(ADDRESS), c.0.borrow().get(ADDRESS + 4)), (0x0211, 0x2233_4455));
}

#[test]
fn cards_that_are_gone_or_unknown_are_refused() {
    for which in [CARDS[0], CARDS[4], CARDS[8], CARDS[13]] {
        let c = card(which);
        c.0.borrow_mut().stuck = true;
        assert!(try_start(c).is_none(), "it never comes back from its reset");
        let c = card(which);
        c.0.borrow_mut().gone = true;
        assert!(try_start(c).is_none(), "nothing answers");
        let c = card(which);
        let (chip, ape) = (c.0.borrow().chip, Both::Ape(Ape(c.0)));
        assert!(Bge::start(chip, Both::Card(c), chip.shared().then_some(ape), c, 0, 0, MAC_IS, |_| None, || ()).is_none(), "no memory");
        // Or it is gone later.
        let (mut d, c) = start(which);
        c.0.borrow_mut().gone = true;
        for _ in 0..100 {
            d.receive(|_| panic!("not a frame"));
            d.send(&[1; 60]);
            assert!(!look(&mut d, c));
        }
    }
    // One that does not start again is not tried for ever.
    let (mut d, c) = start(CARDS[4]);
    c.0.borrow_mut().stuck = true;
    d.lost = true;
    let resets = c.0.borrow().resets;
    for _ in 0..100 {
        assert!(!look(&mut d, c));
    }
    assert_eq!(c.0.borrow().resets, resets + 3);
    // Nor one whose PHY is mute, which is not waited for each time.
    let (mut d, c) = start(CARDS[4]);
    c.0.borrow_mut().mute = true;
    let resets = c.0.borrow().resets;
    assert_eq!((0..100).filter(|_| look(&mut d, c)).count(), 3);
    assert_eq!(c.0.borrow().resets, resets + 3);
    // Nor is one that starts well each time, and goes wrong again.
    let (mut d, c) = start(CARDS[4]);
    let resets = c.0.borrow().resets;
    for _ in 0..100 {
        if look(&mut d, c) {
            c.0.borrow_mut().came = 1024;
            c.0.borrow().tell();
            d.receive(|_| panic!("not a frame"));
        }
    }
    assert_eq!(c.0.borrow().resets, resets + 3);
    // A fibre: by its pins, or by what its board says.
    let c = card(CARDS[13]);
    c.0.borrow_mut().put(FIBRE, 1 << 8);
    assert!(try_start(c).is_none());
    let c = card(CARDS[6]);
    c.0.borrow_mut().memory[MEM_BOARD as usize / 4] = MAGIC;
    c.0.borrow_mut().memory[MEM_BOARD as usize / 4 + 1] = 0x20;
    assert!(try_start(c).is_none());
    // Chips left out, known cards or not.
    let c = card(CARDS[0]);
    for id in [0x1645, 0x1648, 0x1699, 0x4401, 0x163A] {
        assert_eq!(chip(id, &c), None);
    }
    for id in [0x7100, 0x0105, 0x1002, 0x2100, 0x9003, 0x8003, 0xF000] {
        c.0.borrow_mut().config[CONTROL as usize / 4] = id << 16;
        assert_eq!(chip(0x1677, &c), None, "{id:#x}");
    }
}
