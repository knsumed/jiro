use std::collections::VecDeque;

use super::*;

/// A device for the model: what it has in its registers and what it does
/// with what it is told.
pub struct Slave {
    pub address: u8,
    /// (register, what is read there), and the reports to come.
    pub registers: Vec<(u16, Vec<u8>)>,
    pub reports: VecDeque<Vec<u8>>,
    /// Everything it was told that is no register to read.
    pub told: Vec<Vec<u8>>,
    /// Times it does not answer to its address, and the byte of a write it
    /// does not take.
    pub deaf: u32,
    pub refuses: Option<usize>,
    out: VecDeque<u8>,
}

/// A controller, as the registers of ig4_reg.h say it is, and strict: what a
/// driver may not do is a panic.
pub struct Chip {
    pub family: Family,
    pub slave: Slave,
    pub us: u32,
    space: [u32; 0x400],
    on: bool,
    tx: VecDeque<u32>,
    rx: VecDeque<u8>,
    depth: usize,
    /// What the bus is in the middle of, if anything: a read or a write.
    now: Option<bool>,
    written: Vec<u8>,
    aborted: u32,
    /// How often a value was put in or read from a register.
    pub touched: u32,
    /// It never turns on; it takes no byte any more.
    pub stuck: bool,
    pub frozen: bool,
}

/// A byte at 400 kHz, and one at 100.
const BYTE: [u32; 2] = [90, 23];

impl Chip {
    pub fn new(family: Family, address: u8) -> Chip {
        let slave = Slave { address, registers: vec![], reports: VecDeque::new(), told: vec![], deaf: 0, refuses: None, out: VecDeque::new() };
        Chip {
            family,
            slave,
            us: 0,
            space: [0; 0x400],
            on: false,
            tx: VecDeque::new(),
            rx: VecDeque::new(),
            depth: 64,
            now: None,
            written: vec![],
            aborted: 0,
            touched: 0,
            stuck: false,
            frozen: false,
        }
    }

    fn in_reset(&self) -> bool {
        match self.family {
            Lynx => self.space[OLD_RESETS as usize / 4] != 0 || self.space[OLD_CLOCK as usize / 4] & 1 == 0,
            Atom => self.space[OLD_RESETS as usize / 4] != 3,
            Amd133 | Amd150 => false,
            _ => self.space[RESETS as usize / 4] != 3 || self.space[IDLE as usize / 4] & 4 != 0,
        }
    }

    fn abort(&mut self, why: u32) {
        self.aborted = why;
        self.tx.clear();
        self.now = None;
        self.written.clear();
    }

    /// The write that ended told it something, or chose what to read.
    fn end_of_write(&mut self, reads: bool) {
        let w = core::mem::take(&mut self.written);
        if w.is_empty() {
            return;
        }
        let found = self.slave.registers.iter().find(|r| reads && w == r.0.to_le_bytes()).map(|r| r.1.clone());
        match found {
            Some(b) => self.slave.out = b.into(),
            None => self.slave.told.push(w),
        }
    }

    fn one(&mut self) {
        if self.frozen {
            return;
        }
        let Some(c) = self.tx.pop_front() else { return };
        let read = c & READ != 0;
        if self.now != Some(read) {
            assert!(self.now.is_none() || c & RESTART != 0, "it turns round without a new start");
            let to = self.space[TAR as usize / 4];
            if to != self.slave.address as u32 || self.slave.deaf > 0 {
                self.slave.deaf = self.slave.deaf.saturating_sub(1);
                return self.abort(1);
            }
            let chosen = !self.written.is_empty();
            self.end_of_write(read);
            if read && !chosen {
                let r = self.slave.reports.pop_front().unwrap_or_default();
                self.slave.out = [&(if r.is_empty() { 0 } else { r.len() as u16 + 2 }).to_le_bytes()[..], &r].concat().into();
            }
            self.now = Some(read);
        }
        if read {
            assert!(self.rx.len() < self.depth, "a byte is lost");
            self.rx.push_back(self.slave.out.pop_front().unwrap_or(0));
        } else {
            if self.slave.refuses == Some(self.written.len()) {
                return self.abort(8);
            }
            self.written.push(c as u8);
        }
        if c & STOP != 0 {
            self.end_of_write(false);
            self.now = None;
        }
    }
}

impl Regs for Chip {
    fn get(&mut self, at: u32) -> u32 {
        self.touched += 1;
        if self.in_reset() && at < 0x200 {
            return 0;
        }
        match at {
            TYPE => DESIGNWARE,
            PARAMETERS => (self.depth as u32 - 1) << 16 | (self.depth as u32 - 1) << 8 | 0xEE,
            ENABLED => (self.on && !self.stuck) as u32,
            RAW_INTR => if self.aborted != 0 { ABORTED } else { 0 },
            ABORT_SOURCE => self.aborted,
            CLEAR_ABORT => core::mem::take(&mut self.aborted) & 0,
            TX_LEVEL => self.tx.len() as u32,
            RX_LEVEL => self.rx.len() as u32,
            STATUS => self.tx.is_empty() as u32 * TX_EMPTY | (self.now.is_some() || !self.tx.is_empty()) as u32 * BUSY,
            DATA => self.rx.pop_front().expect("nothing came") as u32,
            _ => self.space[at as usize / 4],
        }
    }

    fn set(&mut self, at: u32, v: u32) {
        self.touched += 1;
        if self.in_reset() && at < 0x200 {
            return;
        }
        match at {
            ENABLE => {
                self.on = v & 1 != 0;
                if !self.on {
                    self.abort(0);
                    self.rx.clear();
                }
            }
            DATA => {
                assert!(self.on && self.tx.len() < self.depth, "no room");
                if self.aborted == 0 {
                    self.tx.push_back(v);
                }
            }
            CON | TAR | HOLD | 0x14..=0x20 => {
                assert!(!self.on, "{at:#x} is set while it is on");
                self.space[at as usize / 4] = v;
            }
            _ => self.space[at as usize / 4] = v,
        }
    }

    fn wait(&mut self, us: u32) {
        self.us += us;
        let byte = BYTE[(self.space[CON as usize / 4] & 6 == FAST) as usize];
        for _ in (self.us - us) / byte..self.us / byte {
            self.one();
        }
    }
}

const ALL: [Family; 8] = [Lynx, Atom, Sunrise, Apollo, Cannon, Tiger, Amd133, Amd150];

#[test]
fn every_family_starts_and_talks() {
    for family in ALL {
        let t = |fast| family.timing(fast);
        for fast in [false, true] {
            let mut c = Chip::new(family, 0x15);
            c.slave.registers.push((0x20, (0..200).collect()));
            let mut b = Bus::new(family, [None; 2]);
            assert_eq!(b.start(&mut c), Ok(()), "{family:?}");
            let mut got = [0; 200];
            assert_eq!(b.transfer(&mut c, (0x15, fast), &[0x20, 0], &mut got), Ok(()));
            assert!(got.iter().enumerate().all(|(i, b)| i == *b as usize), "more than it holds at once");
            assert_eq!(b.transfer(&mut c, (0x15, fast), &[5; 100], &mut []), Ok(()));
            assert_eq!(c.slave.told, [vec![5; 100]]);
            // The least times of the specification, in ns, and not much more.
            let mhz = [100, 133, 120, 133, 216, 133, 133, 150][ALL.iter().position(|f| *f == family).unwrap()];
            let (high, low) = ((t(fast).high as u32 + 3) * 1000 / mhz, (t(fast).low as u32 + 1) * 1000 / mhz);
            let least = if fast { (600, 1300) } else { (4000, 4700) };
            assert!((0..=310).contains(&(high as i32 - least.0)) && (0..=310).contains(&(low as i32 - least.1)), "{family:?} {high} {low}");
        }
    }
}

#[test]
fn what_goes_wrong() {
    let mut b = Bus::new(Cannon, [None; 2]);
    // Another register file altogether.
    struct Nothing(u32);
    impl Regs for Nothing {
        fn get(&mut self, _: u32) -> u32 {
            u32::MAX
        }
        fn set(&mut self, _: u32, _: u32) {}
        fn wait(&mut self, us: u32) {
            self.0 += us;
        }
    }
    let mut n = Nothing(0);
    assert_eq!((b.start(&mut n), n.0), (Err(Fault::Absent), 1000));
    let mut c = Chip::new(Cannon, 0x2C);
    b.start(&mut c).unwrap();
    let mut two = [0; 2];
    assert_eq!(b.transfer(&mut c, (0x2D, true), &[1], &mut two), Err(Fault::Nobody));
    c.slave.refuses = Some(1);
    assert_eq!(b.transfer(&mut c, (0x2C, true), &[1, 2], &mut []), Err(Fault::Broken));
    c.slave.refuses = None;
    assert_eq!(b.transfer(&mut c, (0x2C, true), &[1, 2], &mut two), Ok(()), "and it works again");
    c.frozen = true;
    let before = c.us;
    assert_eq!(b.transfer(&mut c, (0x2C, true), &[1, 2], &mut two), Err(Fault::Late));
    assert!(c.us - before < 100_000);
    c.frozen = false;
    assert_eq!(b.transfer(&mut c, (0x2C, true), &[1, 2], &mut two), Ok(()));
    c.stuck = true;
    assert_eq!(b.transfer(&mut c, (0x2D, true), &[1], &mut two), Err(Fault::Stuck));
}

/// What the timer does: reports are read without a wait, several with one
/// question.
#[test]
fn a_step_at_a_time() {
    let mut c = Chip::new(Tiger, 0x2C);
    let mut b = Bus::new(Tiger, [None, Some(Timing { high: 100, low: 200, hold: None })]);
    b.start(&mut c).unwrap();
    c.slave.reports = [vec![1; 14], vec![2; 14]].into();
    let mut got = [9; 48];
    b.begin(&mut c, (0x2C, true)).unwrap();
    assert_eq!((c.get(0x1C), c.get(0x20), c.get(TAR)), (100, 200, 0x2C), "the machine's own counts");
    c.touched = 0;
    assert_eq!(b.step(&mut c, &[], &mut got, 16), Ok(false));
    c.wait(10_000);
    assert_eq!(b.step(&mut c, &[], &mut got, 16), Ok(true));
    assert!(c.touched < 110, "{}", c.touched);
    assert_eq!((got[0], &got[2..16], got[16], &got[18..32], got[32]), (16, &[1; 14][..], 16, &[2; 14][..], 0), "the third has none");
}

#[test]
fn which_are_known() {
    assert_eq!(Family::of(0x8086, 0x9D61), Some(Sunrise));
    assert_eq!(Family::of(0x8086, 0x51E9), Some(Tiger));
    assert_eq!(Family::of(0x8086, 0xFFFF), Some(Cannon), "a later one");
    assert_eq!(Family::of(0x1022, 0x9D61), None);
}
