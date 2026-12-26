//! The clocks of the ports: how a PLL is told a frequency, and switched on.

use super::{rmw, wait, Family};
use crate::device::Regs;

/// What a PLL is set to: on a Skylake its bits of the shared register, then
/// its two own; from Ice Lake on only two.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Set {
    pub shared: u32,
    pub own: [u32; 2],
}

const CTRL1: u64 = 0x6_C058;
const STATUS: u64 = 0x6_C060;
const ENABLE: u32 = 1 << 31;
const LOCKED: u32 = 1 << 30;
const POWER: u32 = 1 << 27;
const POWERED: u32 = 1 << 26;

impl Family {
    /// The PLLs an output can be given here, from the first on.
    pub fn plls(self) -> core::ops::Range<u8> {
        // A Skylake's first is also the display engine's own clock.
        if self.is_skylake() {
            1..4
        } else {
            0..2
        }
    }

    fn own(self, pll: u8) -> [u64; 2] {
        let pll = pll as u64;
        match self {
            Family::Skylake => [0x6_C040 + 8 * (pll - 1), 0x6_C044 + 8 * (pll - 1)],
            Family::IceLake | Family::JasperLake => [0x16_4000 + 0x80 * pll, 0x16_4004 + 0x80 * pll],
            _ => [0x16_4284 + 8 * pll, 0x16_4288 + 8 * pll],
        }
    }

    fn enable(self, pll: u8) -> u64 {
        match (self, pll) {
            (Family::Skylake, 2) => 0x4_6040,
            (Family::Skylake, 3) => 0x4_6060,
            _ => 0x4_6010 + 4 * pll as u64,
        }
    }

    pub fn is_skylake(self) -> bool {
        self == Family::Skylake
    }
}

pub fn read<R: Regs>(r: R, family: Family, pll: u8) -> Set {
    let own = if family.is_skylake() && pll == 0 { [0; 2] } else { family.own(pll).map(|at| r.r32(at)) };
    let shared = if family.is_skylake() { r.r32(CTRL1) >> (6 * pll) & 0x3F } else { 0 };
    Set { shared, own }
}

pub fn is_on<R: Regs>(r: R, family: Family, pll: u8) -> bool {
    r.r32(family.enable(pll)) & ENABLE != 0
}

/// Switches it on, if it does not run for another port already. False if it
/// does not hold the frequency.
pub fn on<R: Regs>(r: R, family: Family, pll: u8, set: &Set) -> bool {
    let enable = family.enable(pll);
    if is_on(r, family, pll) && !(family.is_skylake() && pll == 0) {
        return read(r, family, pll) == *set;
    }
    if family.is_skylake() {
        // The first one runs since the display engine does.
        if pll == 0 {
            return is_on(r, family, 0);
        }
        rmw(r, CTRL1, 0x3F << (6 * pll), set.shared << (6 * pll));
        family.own(pll).into_iter().zip(set.own).for_each(|(at, v)| r.w32(at, v));
        rmw(r, enable, 0, ENABLE);
        let bit = 1 << (8 * pll as u32);
        return wait(r, 5000, STATUS, bit, bit);
    }
    rmw(r, enable, 0, POWER);
    if !wait(r, 1000, enable, POWERED, POWERED) {
        return false;
    }
    family.own(pll).into_iter().zip(set.own).for_each(|(at, v)| r.w32(at, v));
    r.r32(family.own(pll)[1]);
    rmw(r, enable, 0, ENABLE);
    wait(r, 1000, enable, LOCKED, LOCKED)
}

pub fn off<R: Regs>(r: R, family: Family, pll: u8) {
    if family.is_skylake() && pll == 0 {
        return;
    }
    let enable = family.enable(pll);
    rmw(r, enable, ENABLE, 0);
    if !family.is_skylake() {
        wait(r, 1000, enable, LOCKED, 0);
        rmw(r, enable, POWER, 0);
        wait(r, 1000, enable, POWERED, 0);
    }
}

/// The dividers of the fast clock for `p` in all: each 2, 3, 5 or 7, up to
/// 255, and up to 3 or 5.
fn split(p: u64, even: &[(u64, u64)]) -> (u64, u64, u64) {
    let (first, last) = even.iter().copied().find(|(a, b)| p.is_multiple_of(a * b)).unwrap_or((1, 1));
    (first, p / first / last, last)
}

/// For DisplayPort at `rate` (kHz of a lane's symbols: 162000...).
pub fn dp(family: Family, reference: u32, half: bool, rate: u32) -> Option<Set> {
    if family.is_skylake() {
        let code = match rate {
            540_000 => 0,
            270_000 => 1,
            162_000 => 2,
            324_000 => 3,
            216_000 => 4,
            432_000 => 5,
            _ => return None,
        };
        return Some(Set { shared: code << 1 | 1, own: [0; 2] });
    }
    // The oscillator at 8.1 GHz, or 8.64.
    let fast = if matches!(rate, 216_000 | 432_000) { 8_640_000 } else { 8_100_000 };
    let (p, q, k) = match rate {
        810_000 => (2, 1, 1),
        540_000 => (3, 1, 1),
        270_000 => (3, 1, 2),
        162_000 => (5, 1, 2),
        324_000 => (5, 1, 1),
        216_000 => (2, 2, 2),
        432_000 => (2, 1, 2),
        _ => return None,
    };
    combo(family, reference, half, fast, p, q, k)
}

/// For HDMI at a pixel clock of `clock` kHz.
pub fn hdmi(family: Family, reference: u32, half: bool, clock: u32) -> Option<Set> {
    if !(25_000..=600_000).contains(&clock) {
        return None;
    }
    let afe = clock as u64 * 5;
    if family.is_skylake() {
        return skylake(reference, afe);
    }
    // The divider that keeps the oscillator nearest the middle of its range.
    const RANGE: core::ops::RangeInclusive<u64> = 7_998_000..=10_000_000;
    let p = EVEN_ICE.iter().chain(&[3, 5, 7, 9, 15, 21]).map(|p| *p as u64);
    let p = p.filter(|p| RANGE.contains(&(afe * p))).min_by_key(|p| (afe * p).abs_diff(8_999_000))?;
    let (first, middle, last) = match p {
        2 | 3 | 5 | 7 => (p, 1, 1),
        9 | 15 | 21 => (p / 3, 1, 3),
        _ => split(p, &[(2, 2), (3, 2), (5, 2), (7, 2)]),
    };
    combo(family, reference, half, afe * p, first, middle, last)
}

const EVEN_ICE: [u8; 40] = [
    2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 24, 28, 30, 32, 36, 40, 42, 44, 48, 50, 52, 54, 56, 60, 64, 66, 68, 70, 72, 76, 78, 80, 84, 88, 90, 92, //
    96, 98, 100, 102,
];

/// The pixel clock, in kHz, of an HDMI screen on a PLL set to `s`.
pub fn hdmi_clock(family: Family, reference: u32, half: bool, s: &Set) -> u32 {
    let [one, two] = s.own;
    let (whole, part, base, first, middle, last);
    if family.is_skylake() {
        (whole, part, base) = (one & 0x1FF, one >> 9 & 0x7FFF, reference);
        first = [1, 2, 3, 0, 7, 0, 0, 0][(two >> 2 & 7) as usize];
        middle = if two >> 7 & 1 != 0 { two >> 8 & 0xFF } else { 1 };
        last = [5, 2, 3, 1][(two >> 5 & 3) as usize];
    } else {
        let halved = reference == 38_400;
        part = (one >> 10 & 0x7FFF) << (half && halved) as u32;
        (whole, base) = (one & 0x3FF, if halved { 19_200 } else { reference });
        first = [0, 2, 3, 0, 5, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 0][(two >> 2 & 0xF) as usize];
        middle = if two >> 9 & 1 != 0 { two >> 10 & 0xFF } else { 1 };
        last = [0, 1, 2, 0, 3, 0, 0, 0][(two >> 6 & 7) as usize];
    }
    let fast = base as u64 * ((whole as u64) << 15 | part as u64) >> 15;
    fast.checked_div(5 * first as u64 * middle as u64 * last as u64).unwrap_or(0) as u32
}

/// The registers of Ice Lake and later for an oscillator at `fast` kHz.
fn combo(family: Family, reference: u32, half: bool, fast: u64, p: u64, q: u64, k: u64) -> Option<Set> {
    // 38.4 MHz are halved before.
    let base = if reference == 38_400 { 19_200 } else { reference } as u64;
    let dco = ((fast << 15) / base) as u32;
    let mut part = dco & 0x7FFF;
    if half && reference == 38_400 {
        part = part.div_ceil(2);
    }
    let p = match p {
        2 => 1,
        3 => 2,
        5 => 4,
        7 => 8,
        _ => return None,
    };
    let k = [0, 1, 2, 4][k as usize & 3];
    let last = if matches!(family, Family::IceLake | Family::JasperLake) { 3 } else { 0 };
    let q = if q > 1 { (q as u32) << 10 | 1 << 9 } else { 0 };
    Some(Set { shared: 0, own: [part << 10 | dco >> 15, q | k << 6 | p << 2 | last] })
}

fn skylake(reference: u32, afe: u64) -> Option<Set> {
    const EVEN: [u8; 36] = [
        4, 6, 8, 10, 12, 14, 16, 18, 20, 24, 28, 30, 32, 36, 40, 42, 44, 48, 52, 54, 56, 60, 64, 66, 68, 70, 72, 76, 78, 80, 84, 88, 90, 92, 96, 98,
    ];
    const ODD: [u8; 7] = [3, 5, 7, 9, 15, 21, 35];
    let best = |list: &[u8]| {
        let mut best: Option<(u64, u32, u64)> = None;
        for (code, middle) in [(3, 8_400_000u64), (1, 9_000_000), (0, 9_600_000)] {
            for p in list.iter().map(|p| *p as u64) {
                // At most 1 % above, 6 % below.
                let off = 10_000 * (afe * p).abs_diff(middle) / middle;
                let most = if afe * p >= middle { 100 } else { 600 };
                if off < most && best.is_none_or(|b| off < b.0) {
                    best = Some((off, code, p));
                }
            }
        }
        best
    };
    let (_, middle, p) = best(&EVEN).or_else(|| best(&ODD))?;
    let (first, q, last) = match p {
        4 | 6 | 10 => (2, 1, p / 2),
        3 | 9 => (3, 1, p / 3),
        5 => return None,
        7 => (7, 1, 1),
        15 => (3, 1, 5),
        21 | 35 => (7, 1, p / 7),
        _ => split(p, &[(2, 2), (3, 2), (7, 2)]),
    };
    let first = match first {
        2 => 1,
        3 => 2,
        _ => 4,
    };
    let last = match last {
        5 => 0,
        2 => 1,
        3 => 2,
        _ => 3,
    };
    let dco = afe * p;
    let whole = dco / reference as u64;
    let part = (dco * 1_000_000 / reference as u64 - whole * 1_000_000) * 0x8000 / 1_000_000;
    let q = (q as u32) << 8 | ((q > 1) as u32) << 7;
    Some(Set { shared: 1 << 5 | 1, own: [1 << 31 | (part as u32) << 9 | whole as u32, q | last << 5 | first << 2 | middle] })
}
