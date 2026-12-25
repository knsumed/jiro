//! Synopsys DesignWare I2C controllers, as Intel (LPSS, since Haswell) and
//! AMD have them in their chipsets: the registers, and transfers a step at a
//! time, so that the timer can do one while the rest goes on.
//!
//! What the registers are, the clocks and the PCI ids are from FreeBSD's
//! driver ig4 (sys/dev/ichiic; Copyright (c) 2014 The DragonFly Project, by
//! Matthew Dillon and Michael Gmelin, BSD licence). The code is not.

/// The registers used.
const CON: u32 = 0x00;
const TAR: u32 = 0x04;
const DATA: u32 = 0x10;
/// Clock counts, high then low: for 100 kHz, and 8 on for 400.
const COUNTS: u32 = 0x14;
const INTR_MASK: u32 = 0x30;
const RAW_INTR: u32 = 0x34;
const RX_THRESHOLD: u32 = 0x38;
const TX_THRESHOLD: u32 = 0x3C;
const CLEAR_INTR: u32 = 0x40;
const CLEAR_ABORT: u32 = 0x54;
const ENABLE: u32 = 0x6C;
const STATUS: u32 = 0x70;
const TX_LEVEL: u32 = 0x74;
const RX_LEVEL: u32 = 0x78;
const HOLD: u32 = 0x7C;
const ABORT_SOURCE: u32 = 0x80;
const ENABLED: u32 = 0x9C;
const PARAMETERS: u32 = 0xF4;
const TYPE: u32 = 0xFC;
/// Intel's own, around the core: from Skylake on, and before.
const RESETS: u32 = 0x204;
const IDLE: u32 = 0x24C;
const OLD_CLOCK: u32 = 0x800;
const OLD_RESETS: u32 = 0x804;
const OLD_GENERAL: u32 = 0x808;

/// What `mmio` has to reach.
pub const LEN: u64 = 0x1000;

const DESIGNWARE: u32 = 0x4457_0140;
/// In `CON`: master, no slave, starts again without a stop.
const MASTER: u32 = 0x61;
const FAST: u32 = 4;
const STANDARD: u32 = 2;
/// With a byte in `DATA`.
const READ: u32 = 0x100;
const STOP: u32 = 0x200;
const RESTART: u32 = 0x400;
/// In `RAW_INTR`: what was asked for failed.
const ABORTED: u32 = 0x40;
/// In `STATUS`: nothing left to send; busy as a master.
const TX_EMPTY: u32 = 4;
const BUSY: u32 = 0x20;

/// The controller's registers, and time.
pub trait Regs {
    fn get(&mut self, at: u32) -> u32;
    fn set(&mut self, at: u32, v: u32);
    fn wait(&mut self, us: u32);
}

/// Which chipset a controller is of: its clock, and what is around it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    /// Haswell's and Broadwell's.
    Lynx,
    /// Bay Trail and Cherry Trail.
    Atom,
    /// Skylake and Kaby Lake.
    Sunrise,
    /// Apollo Lake and Gemini Lake.
    Apollo,
    /// Cannon Lake to Comet Lake, and any that came later than this list:
    /// it has the fastest clock, so what has a slower one is slower.
    Cannon,
    /// Ice Lake to Panther Lake.
    Tiger,
    Amd133,
    Amd150,
}

use Family::*;

/// The PCI devices, from one id to another, all of vendor 0x8086.
const IDS: [(u16, u16, Family); 41] = [
    (0x0F41, 0x0F47, Atom),
    (0x22C1, 0x22C7, Atom),
    (0x9C61, 0x9C62, Lynx),
    (0x9D60, 0x9D65, Sunrise),
    (0xA160, 0xA161, Sunrise),
    (0x5AAC, 0x5ABA, Apollo),
    (0x31AC, 0x31BA, Apollo),
    (0x9DC5, 0x9DC6, Cannon),
    (0x9DE8, 0x9DEB, Cannon),
    (0xA368, 0xA36B, Cannon),
    (0x02E8, 0x02EB, Cannon),
    (0x02C5, 0x02C6, Cannon),
    (0x06E8, 0x06EB, Cannon),
    (0xA3E0, 0xA3E3, Cannon),
    (0x34E8, 0x34EB, Tiger),
    (0x34C5, 0x34C6, Tiger),
    (0x43D8, 0x43D8, Tiger),
    (0x43E8, 0x43EB, Tiger),
    (0x43AD, 0x43AE, Tiger),
    (0xA0C5, 0xA0C6, Tiger),
    (0xA0D8, 0xA0D9, Tiger),
    (0xA0E8, 0xA0EB, Tiger),
    (0x4DE8, 0x4DEB, Tiger),
    (0x4DC5, 0x4DC6, Tiger),
    (0x51E8, 0x51EB, Tiger),
    (0x51C5, 0x51C6, Tiger),
    (0x51D8, 0x51D9, Tiger),
    (0x7ACC, 0x7ACF, Tiger),
    (0x7AFC, 0x7AFD, Tiger),
    (0x54E8, 0x54EB, Tiger),
    (0x54C5, 0x54C6, Tiger),
    (0x7A4C, 0x7A4F, Tiger),
    (0x7A7C, 0x7A7D, Tiger),
    (0x7E78, 0x7E7B, Tiger),
    (0x7E50, 0x7E51, Tiger),
    (0x7778, 0x777B, Tiger),
    (0x7750, 0x7751, Tiger),
    (0xA878, 0xA87B, Tiger),
    (0xA850, 0xA851, Tiger),
    (0xE478, 0xE47B, Tiger),
    (0xE450, 0xE451, Tiger),
];

/// How long the clock is high and low, in ticks of the controller's own,
/// and how long the data stays after it falls (None: as it is).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timing {
    pub high: u16,
    pub low: u16,
    pub hold: Option<u16>,
}

impl Family {
    /// What the PCI function `vendor`, `device` is, if the machine says it is
    /// an I2C controller.
    pub fn of(vendor: u16, device: u16) -> Option<Family> {
        let known = IDS.iter().find(|i| (i.0..=i.1).contains(&device)).map_or(Cannon, |i| i.2);
        (vendor == 0x8086).then_some(known)
    }

    /// Its own registers are where Skylake has them.
    fn new_space(self) -> bool {
        matches!(self, Sunrise | Apollo | Cannon | Tiger)
    }

    /// Clock counts from its clock (MHz), for a machine that does not say:
    /// the least times of the I2C specification, and those a signal takes
    /// to fall on it, in ns.
    fn timing(self, fast: bool) -> Timing {
        let (mhz, data_falls, clock_falls, hold) = match self {
            Lynx => (100, 300, 300, 90),
            Atom => (133, 280, 240, 60),
            Sunrise => (120, 300, 300, 230),
            Apollo => (133, 171, 290, 313),
            Cannon => (216, 300, 300, 230),
            Tiger => (133, 171, 208, 42),
            Amd133 => (133, 280, 240, 60),
            Amd150 => (150, 280, 240, 60),
        };
        let (high, low) = if fast { (600, 1300) } else { (4000, 4700) };
        let ticks = |ns: u32| (mhz * ns + 500) / 1000;
        Timing { high: (ticks(high + data_falls) - 3) as u16, low: (ticks(low + clock_falls) - 1) as u16, hold: Some(ticks(hold) as u16) }
    }
}

/// Whether the core answers, given 1 ms to come out of its reset.
fn answers(r: &mut impl Regs) -> bool {
    (0..100).any(|_| {
        r.get(TYPE) == DESIGNWARE || {
            r.wait(10);
            false
        }
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// No DesignWare controller answers there.
    Absent,
    /// It does not do what it is told.
    Stuck,
    /// No device answered at that address.
    Nobody,
    /// The device stopped in the middle, or another master came in between.
    Broken,
    /// It took longer than it can.
    Late,
}

impl Fault {
    pub fn text(self) -> &'static str {
        match self {
            Fault::Absent => "no controller answers",
            Fault::Stuck => "the controller is stuck",
            Fault::Nobody => "the device does not answer",
            Fault::Broken => "the transfer broke off",
            Fault::Late => "the transfer took too long",
        }
    }
}

/// A device on the bus: its address, and whether it can be fast.
pub type Target = (u8, bool);

/// One transfer: bytes to send, then some to read, in pieces with a stop
/// after each.
#[derive(Clone, Copy, Debug, Default)]
struct Job {
    sent: usize,
    asked: usize,
    got: usize,
}

pub struct Bus {
    family: Family,
    timing: [Timing; 2],
    /// How many bytes it holds to send, and that came.
    room: (usize, usize),
    /// Who it is set to talk to; none: it has to be set up.
    target: Option<Target>,
    job: Job,
}

impl Bus {
    /// A controller, with the clock counts its machine gives for 100 and
    /// 400 kHz. To be started before anything else.
    pub fn new(family: Family, timing: [Option<Timing>; 2]) -> Bus {
        let timing = [0, 1].map(|i| timing[i].unwrap_or(family.timing(i == 1)));
        Bus { family, timing, room: (0, 0), target: None, job: Job::default() }
    }

    /// The most one `step` can ask for at once.
    pub fn room(&self) -> usize {
        self.room.0.min(self.room.1)
    }

    /// Starts the controller from whatever it was doing.
    pub fn start(&mut self, r: &mut impl Regs) -> Result<(), Fault> {
        self.target = None;
        if self.family.new_space() {
            // Powered down, it needs to be told that it lost what it knew.
            for (at, v) in [(IDLE, 0xC), (IDLE, 0), (RESETS, 0), (RESETS, 3)] {
                r.set(at, v);
            }
        }
        if self.family == Lynx {
            let clock = r.get(OLD_CLOCK);
            r.set(OLD_CLOCK, clock | 1);
        }
        let mut there = answers(r);
        if matches!(self.family, Lynx | Atom) {
            // Descriptions differ in which value takes it out of its reset:
            // the one with which the core answers.
            for v in [0, 3] {
                if !there {
                    r.set(OLD_RESETS, v);
                    there = answers(r);
                }
            }
        }
        if self.family == Lynx {
            let general = r.get(OLD_GENERAL);
            r.set(OLD_GENERAL, general | 4);
        }
        if !there {
            return Err(Fault::Absent);
        }
        // It is asked, and says nothing by itself.
        r.set(INTR_MASK, 0);
        let p = r.get(PARAMETERS);
        // Those that do not say have 16 at least.
        let depth = |v: u32| if p == 0 { 16 } else { (v & 0xFF) as usize + 1 };
        self.room = (depth(p >> 16), depth(p >> 8));
        self.enable(r, false)
    }

    fn enable(&mut self, r: &mut impl Regs, on: bool) -> Result<(), Fault> {
        r.set(ENABLE, on as u32);
        for _ in 0..100 {
            if r.get(ENABLED) & 1 == on as u32 {
                return Ok(());
            }
            r.wait(10);
        }
        self.target = None;
        Err(Fault::Stuck)
    }

    /// Before the first step of a transfer with `to`.
    pub fn begin(&mut self, r: &mut impl Regs, to: Target) -> Result<(), Fault> {
        self.job = Job::default();
        if self.target == Some(to) {
            return Ok(());
        }
        // Turned off it forgets all it had to send and what came.
        self.enable(r, false)?;
        let t = self.timing[to.1 as usize];
        let counts = COUNTS + 8 * to.1 as u32;
        for (at, v) in [
            (counts, t.high as u32),
            (counts + 4, t.low as u32),
            (RX_THRESHOLD, 0),
            (TX_THRESHOLD, 0),
            (CON, MASTER | if to.1 { FAST } else { STANDARD }),
            (TAR, to.0 as u32),
        ] {
            r.set(at, v);
        }
        if let Some(hold) = t.hold {
            r.set(HOLD, hold as u32);
        }
        self.enable(r, true)?;
        r.get(CLEAR_INTR);
        self.target = Some(to);
        Ok(())
    }

    /// Goes on with a transfer: `out` is sent, then `into` read, with a stop
    /// after every `piece` bytes of it. True once it is done. Waits for
    /// nothing; what is asked for at most is what the controller holds.
    pub fn step(&mut self, r: &mut impl Regs, out: &[u8], into: &mut [u8], piece: usize) -> Result<bool, Fault> {
        if r.get(RAW_INTR) & ABORTED != 0 {
            let why = r.get(ABORT_SOURCE);
            r.get(CLEAR_ABORT);
            self.target = None;
            // The low bits: nobody took the address.
            return Err(if why & 7 != 0 { Fault::Nobody } else { Fault::Broken });
        }
        let j = &mut self.job;
        let came = r.get(RX_LEVEL) as usize;
        for _ in 0..came.min(j.asked - j.got) {
            let b = r.get(DATA) as u8;
            if let Some(to) = into.get_mut(j.got) {
                (*to, j.got) = (b, j.got + 1);
            }
        }
        let mut room = self.room.0.saturating_sub(r.get(TX_LEVEL) as usize);
        while room > 0 && j.sent < out.len() {
            let last = j.sent + 1 == out.len() && into.is_empty();
            r.set(DATA, out[j.sent] as u32 | if last { STOP } else { 0 });
            (j.sent, room) = (j.sent + 1, room - 1);
        }
        while room > 0 && j.sent == out.len() && j.asked < into.len() && j.asked - j.got < self.room.1 {
            let again = j.asked == 0 && !out.is_empty();
            j.asked += 1;
            let last = j.asked == into.len() || j.asked.is_multiple_of(piece);
            r.set(DATA, READ | if again { RESTART } else { 0 } | if last { STOP } else { 0 });
            room -= 1;
        }
        if j.sent < out.len() || j.got < into.len() {
            return Ok(false);
        }
        // What was only sent is over when the bus is quiet; it may yet have
        // failed.
        let quiet = !into.is_empty() || r.get(STATUS) & (TX_EMPTY | BUSY) == TX_EMPTY;
        Ok(quiet && r.get(RAW_INTR) & ABORTED == 0)
    }

    /// A whole transfer with `to`, waited for.
    pub fn transfer(&mut self, r: &mut impl Regs, to: Target, out: &[u8], into: &mut [u8]) -> Result<(), Fault> {
        const EACH: u32 = 50;
        self.begin(r, to)?;
        // A byte takes 100 us at 100 kHz, and the device may hold the clock.
        let limit = (out.len() + into.len()) as u32 * 200 + 50_000;
        let piece = into.len().max(1);
        for _ in 0..limit / EACH {
            if self.step(r, out, into, piece)? {
                return Ok(());
            }
            r.wait(EACH);
        }
        self.target = None;
        Err(Fault::Late)
    }

    /// Forgets the transfer under way, and turns the controller off.
    pub fn stop(&mut self, r: &mut impl Regs) {
        let _ = self.enable(r, false);
        self.target = None;
    }
}

#[cfg(test)]
pub mod tests;
