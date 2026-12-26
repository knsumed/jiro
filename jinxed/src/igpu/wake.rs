//! The display engine after a sleep: its wells of power, its clock, its PHYs
//! and what the firmware had set of them, as kept before.

use super::{phy, rmw, wait, Chip, Family};
use crate::device::Regs;

/// Registers that are only put back, from which family on, and whether they
/// need the pipe of that number: how the engine shares the memory, what
/// Intel says to switch off, the times of the panel's power, hotplug.
const PLAIN: [(Family, u64, u8); 38] = {
    use Family::*;
    [
        (Skylake, 0x4_2080, 0),
        (Skylake, 0x4_2084, 0),
        (Skylake, 0x4_208C, 0),
        (Skylake, 0x4_20C0, 0),
        (Skylake, 0x4_20C4, 0),
        (Skylake, 0x4_20C8, 0),
        (Skylake, 0x4_20CC, 0),
        (TigerLake, 0x4_20D8, 0),
        (Skylake, 0x4_5000, 0),
        (Skylake, 0x4_5004, 0),
        (Skylake, 0x4_6430, 0),
        (IceLake, 0x4_6434, 0),
        (Skylake, 0x4_6520, 0),
        (Skylake, 0x4_6524, 1),
        (Skylake, 0x4_6528, 2),
        (IceLake, 0x4_5038, 0),
        (IceLake, 0x4_5048, 0),
        (IceLake, 0x4_504C, 0),
        (TigerLake, 0x4_5130, 0),
        (TigerLake, 0x4_5134, 0),
        (TigerLake, 0x4_5140, 0),
        (TigerLake, 0x4_5144, 0),
        (AlderLakeP, 0x4_438C, 0),
        (IceLake, 0x7_003C, 0),
        (IceLake, 0x7_103C, 1),
        (IceLake, 0x7_203C, 2),
        (IceLake, 0x7_0038, 0),
        (IceLake, 0x7_1038, 1),
        (IceLake, 0x7_2038, 2),
        (Skylake, 0xC_2000, 0),
        (Skylake, 0xC_2004, 0),
        (Skylake, 0xC_2020, 0),
        (Skylake, 0xC_7208, 0),
        (Skylake, 0xC_720C, 0),
        // Only before Cannon Lake's south bridge; not there, it reads as 0.
        (Skylake, 0xC_7210, 0),
        (Skylake, 0xC_4030, 0),
        (IceLake, 0xC_4034, 0),
        // No VGA over the pictures.
        (Skylake, 0x4_1000, 0),
    ]
};

const CDCLK: u64 = 0x4_6000;
const CDCLK_PLL: u64 = 0x4_6070;
const DPLL_CTRL1: u64 = 0x6_C058;
const DBUF: [u64; 4] = [0x4_5008, 0x4_4FE8, 0x4_4300, 0x4_4304];
const WELLS: u64 = 0x4_5404;
const PCODE: u64 = 0x13_8124;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kept {
    plain: [u32; PLAIN.len()],
    cdclk: u32,
    cdclk_pll: u32,
    dbuf: [u32; 4],
    phy: [u32; 5],
    /// How long the panel must stay without power.
    panel: u32,
    pipes: u8,
}

impl<R: Regs> Chip<R> {
    fn dbufs(&self) -> usize {
        match self.family {
            Family::Skylake => 1,
            Family::AlderLakeP => 4,
            _ => 2,
        }
    }

    /// One part of the display buffer gets power.
    pub fn dbuf_on(&self, i: usize) -> bool {
        rmw(self.r, DBUF[i], 0, 1 << 31);
        wait(self.r, 1000, DBUF[i], 1 << 30, 1 << 30)
    }

    /// The combo PHYs this chip has.
    fn phys(&self) -> u8 {
        match self.family {
            Family::Skylake | Family::Broadwell | Family::Broxton => 0,
            Family::JasperLake => 3,
            Family::RocketLake => 4,
            Family::AlderLakeS => 5,
            _ => 2,
        }
    }

    fn has_misc(&self, phy: u8) -> bool {
        match self.family {
            Family::AlderLakeS => phy == 0,
            _ => phy < 2,
        }
    }

    fn plain(&self, i: usize, pipes: u8) -> Option<u64> {
        let (from, at, pipe) = PLAIN[i];
        let on = |p: u8| pipes & 1 << p != 0;
        let fits = self.family >= from && (from != Family::AlderLakeP || self.family == from);
        // Pipe registers without power answer nothing.
        (fits && (at >> 12 & 0xF0 != 0x70 || on(pipe)) && (pipe == 0 || on(pipe))).then_some(at)
    }

    /// `pipes`: those in use, a bit each.
    pub fn keep(&self, pipes: u8) -> Kept {
        let misc = |p: u8| if p < self.phys() && self.has_misc(p) { self.r(0x6_4C00 + 4 * p as u64) } else { 0 };
        Kept {
            plain: core::array::from_fn(|i| self.plain(i, pipes).map_or(0, |at| self.r(at))),
            cdclk: self.r(CDCLK),
            cdclk_pll: if self.family.is_skylake() { self.r(DPLL_CTRL1) & 0x3F } else { self.r(CDCLK_PLL) },
            dbuf: core::array::from_fn(|i| if i < self.dbufs() { self.r(DBUF[i]) } else { 0 }),
            phy: core::array::from_fn(|p| misc(p as u8)),
            panel: self.r(super::port::PANEL) & 0x1F0,
            pipes,
        }
    }

    /// kHz of the engine's own clock.
    pub fn cdclk(&self) -> u32 {
        let ctl = self.r(CDCLK);
        if self.family.is_skylake() {
            // By the first PLL's speed: 8.64 GHz, or 8.1.
            let slow = matches!(self.r(DPLL_CTRL1) >> 1 & 7, 4 | 5);
            return match (ctl >> 26 & 3, slow) {
                (0, true) => 432_000,
                (0, false) => 450_000,
                (1, _) => 540_000,
                (2, true) => 308_571,
                (2, false) => 337_500,
                (_, true) => 617_143,
                (_, false) => 675_000,
            };
        }
        let pll = self.r(CDCLK_PLL);
        if pll >> 30 != 3 {
            return 0;
        }
        (pll & 0xFF) * self.reference / [2, 3, 4, 8][(ctl >> 22 & 3) as usize]
    }

    /// Asks the chip's power unit; its answer.
    fn pcode(&self, command: u32, value: u32) -> Option<u32> {
        let ready = || self.r.until(3000, || self.r(PCODE) >> 31 == 0);
        if !ready() {
            return None;
        }
        self.r.w32(PCODE + 4, value);
        self.r.w32(PCODE + 8, 0);
        self.r.w32(PCODE, 1 << 31 | command);
        (ready() && self.r(PCODE) & 0xFF == 0).then(|| self.r(PCODE + 4))
    }

    fn set_cdclk(&self, k: &Kept) -> bool {
        let r = self.r;
        let sky = self.family.is_skylake();
        let same = r.r32(CDCLK) == k.cdclk;
        if same && (if sky { r.r32(0x4_6010) >> 30 == 3 } else { r.r32(CDCLK_PLL) >> 30 == 3 && (r.r32(CDCLK_PLL) ^ k.cdclk_pll) & 0xFF == 0 }) {
            return true;
        }
        // It says when the voltage is there for any clock.
        if !(0..30).any(|_| {
            self.pcode(7, 3).is_some_and(|v| v & 1 != 0) || {
                r.delay(100);
                false
            }
        }) {
            return false;
        }
        let locked;
        if sky {
            // Display WA #1183: the divider passes through.
            const OVERRIDE: u32 = 1 << 19;
            const FREQUENCY: u32 = 3 << 26 | 0x7FF;
            let base = r.r32(CDCLK) & !(FREQUENCY | OVERRIDE);
            let want = k.cdclk & FREQUENCY;
            rmw(r, 0x4_6010, 1 << 31, 0);
            wait(r, 1000, 0x4_6010, 1 << 30, 0);
            r.w32(CDCLK, base | want);
            r.w32(CDCLK, base | want | OVERRIDE);
            rmw(r, DPLL_CTRL1, 0x3F, k.cdclk_pll);
            rmw(r, 0x4_6010, 0, 1 << 31);
            locked = wait(r, 5000, 0x4_6010, 1 << 30, 1 << 30);
            r.w32(CDCLK, base | OVERRIDE);
            r.w32(CDCLK, base | want | OVERRIDE);
            r.w32(CDCLK, base | want);
        } else {
            rmw(r, CDCLK_PLL, 1 << 31, 0);
            wait(r, 1000, CDCLK_PLL, 1 << 30, 0);
            r.w32(CDCLK_PLL, k.cdclk_pll & 0xFF);
            r.w32(CDCLK_PLL, k.cdclk_pll & 0xFF | 1 << 31);
            locked = wait(r, 1000, CDCLK_PLL, 1 << 30, 1 << 30);
            // Not at a pipe's next picture: now.
            r.w32(CDCLK, k.cdclk | 7 << 19);
        }
        // The most any of its clocks needs; it goes no higher than it must.
        let volts = if self.family == Family::IceLake { 2 } else { 3 };
        locked && self.pcode(7, volts).is_some()
    }

    fn phy_on(&self, p: u8, misc: u32) {
        let (r, at) = (self.r, phy::combo(p));
        let comp = at + 0x100;
        if self.has_misc(p) {
            r.w32(0x6_4C00 + 4 * p as u64, misc & !(1 << 23));
        }
        if self.family >= Family::TigerLake {
            r.w32(phy::lanes(p, 8), r.r32(phy::lane(p, 0, 8)) & !(3 << 29) | 1 << 31 | 1 << 29);
            r.w32(phy::common(p, true), r.r32(phy::common(p, false)) & !(3 << 20));
        }
        // By the voltage it says it has, and how it was made.
        let [one, nine, ten] = match (r.r32(comp + 4 * 3) >> 24 & 3, r.r32(comp + 4 * 3) >> 26 & 7) {
            (1, 0) => [0, 0x86E1_72C7, 0x77CA_5EAB],
            (1, 1) => [0, 0x93F8_7FE1, 0x8AE8_71C5],
            (2, 0) => [0, 0x98FA_82DD, 0x89E4_6DC1],
            (2, 1) => [0x0044_0000, 0x9A00_AB25, 0x8AE3_8FF1],
            _ => [0, 0x62AB_67BB, 0x5191_4F96],
        };
        rmw(r, comp + 4, 0x00FF_00FF, one);
        r.w32(comp + 4 * 9, nine);
        r.w32(comp + 4 * 10, ten);
        let leads = match self.family {
            Family::AlderLakeS => p == 0 || p == 3,
            Family::RocketLake => p == 0 || p == 2,
            _ => p == 0,
        };
        if leads {
            rmw(r, comp + 4 * 8, 0, 1 << 24);
        }
        rmw(r, comp, 0, 1 << 31);
        rmw(r, at + 4 * 5, 0, 1 << 4);
    }

    /// The wells pipe `pipe` needs, besides the first, and those behind
    /// which all ports and AUX channels are but the panel's.
    pub fn pipe_power(&self, pipe: u8) -> bool {
        // The well, and that its fuse is there: the first's is 26.
        let on = |n: u8, fuse: u8| self.well(WELLS, n) && wait(self.r, 1000, 0x4_2000, 1 << fuse, 1 << fuse);
        match self.family {
            Family::Skylake => on(15, 25),
            // A well for each pipe, behind one for all.
            Family::AlderLakeP => on(1, 25) && on(5 + pipe, 21 - pipe),
            // It has no second.
            Family::RocketLake => (2..=pipe.max(1) + 1).all(|n| on(n, 26 - n)),
            _ => (1..=pipe.max(1) + 1).all(|n| on(n, 26 - n)),
        }
    }

    /// The engine as it was, with no head lit yet. An error names the step.
    pub fn wake(&self, k: &Kept) -> Result<(), &'static str> {
        let r = self.r;
        // No sleeping states of its own.
        r.w32(0x4_5504, 0);
        if self.family >= Family::JasperLake {
            // Intel's workaround 14011294188.
            rmw(r, 0xC_2020, 0, 1 << 15);
        }
        rmw(r, 0x4_6408, 0, 1 << 4);
        for p in 0..self.phys() {
            let off = self.has_misc(p) && r.r32(0x6_4C00 + 4 * p as u64) & 1 << 23 != 0;
            if off || r.r32(phy::combo(p) + 0x100) >> 31 == 0 {
                self.phy_on(p, k.phy[p as usize]);
            }
        }
        if self.family == Family::AlderLakeP {
            // Intel's workaround 16013190616.
            rmw(r, 0x4_6430, 0, 1 << 15);
        }
        wait(r, 1000, 0x4_2000, 1 << 27, 1 << 27);
        let first = if self.family.is_skylake() { self.well(WELLS, 14) && self.well(WELLS, 0) } else { self.well(WELLS, 0) };
        if !first || !wait(r, 1000, 0x4_2000, 1 << 26, 1 << 26) {
            return Err("its first well has no power");
        }
        if !self.set_cdclk(k) {
            return Err("its clock does not run");
        }
        for i in 0..self.dbufs() {
            if k.dbuf[i] >> 31 != 0 || i == 0 {
                // With how it shares the memory; the last bits are what is.
                rmw(r, DBUF[i], !(3 << 30), k.dbuf[i] & !(3 << 30));
                if !self.dbuf_on(i) {
                    return Err("its buffer has no power");
                }
            }
        }
        if !(0..3).filter(|p| k.pipes & 1 << p != 0).all(|p| self.pipe_power(p)) {
            return Err("a pipe has no power");
        }
        for (i, v) in k.plain.iter().enumerate() {
            if let Some(at) = self.plain(i, k.pipes) {
                r.w32(at, *v);
            }
        }
        rmw(r, super::port::PANEL, 0x1F0, k.panel);
        Ok(())
    }
}
