//! From a port to a screen: which wells, clocks and PHY feed it, a panel's
//! power, and how both ends of a DisplayPort link learn to hear each other.

use super::ddc::Aux;
use super::{phy, rmw, wait, Chip, Family, SOUTH_CLOCKS};
use crate::device::Regs;

pub const BUF: u64 = 0x6_4000;
const BUF_ON: u32 = 1 << 31;
const BUF_IDLE: u32 = 1 << 7;
const REVERSED: u32 = 1 << 16;
/// What the maker wired: four lanes on port A, the lanes' order.
pub const WIRED: u32 = REVERSED | 1 << 4;

const PANEL_STATUS: u64 = 0xC_7200;
pub const PANEL: u64 = 0xC_7204;
const PANEL_ON: u32 = 1 << 0 | 1 << 1;
const PANEL_LIGHT: u32 = 1 << 2;
/// On or off, on its way, and how far.
const PANEL_STATE: u32 = 1 << 31 | 3 << 28 | 0xF;
const PANEL_IS_ON: u32 = 1 << 31 | 8;

/// What goes over the link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    /// Also DVI, which is what arcane sends: no sound.
    Hdmi,
    Dp(Dp),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Dp {
    pub aux: u8,
    pub lanes: u8,
    /// How the screen is told the speed: 0x100 of its registers, or 0 there
    /// and a row of its own table in 0x115.
    pub speed: [u8; 2],
    /// Longer marks around the pictures.
    pub enhanced: bool,
    /// The levels of each lane, as the screen was told them.
    pub levels: [u8; 4],
    /// More current for a Skylake's output, if the maker says so.
    pub boost: u8,
}

/// The registers of the signals' strength, as they were.
pub type Signals = [u32; 20];

impl Family {
    /// The combo PHY of a port; none: Type-C, or a Skylake, which has no
    /// such registers.
    pub fn phy(self, port: u8) -> Option<u8> {
        Some(match (self, port) {
            (Family::Skylake | Family::Broadwell | Family::Broxton, _) => return None,
            (_, 0) => 0,
            (Family::AlderLakeS, 3..=6) => port - 2,
            (Family::AlderLakeS, _) => return None,
            (_, 1) => 1,
            (Family::JasperLake, 2) => 2,
            (Family::RocketLake, 3 | 4) => port - 1,
            _ => return None,
        })
    }

    /// Whether arcane can switch the port on.
    pub fn drives(self, port: u8) -> bool {
        match self {
            Family::Skylake => port < 4,
            _ => self.phy(port).is_some(),
        }
    }
}

impl<R: Regs> Chip<R> {
    pub fn buf(&self, port: u8) -> u64 {
        BUF + 0x100 * port as u64
    }

    /// Where the training of the link is told what to send.
    fn pattern(&self, port: u8, trans: u8) -> u64 {
        if self.family >= Family::TigerLake {
            0x6_0540 + 0x1000 * trans as u64
        } else {
            0x6_4040 + 0x100 * port as u64
        }
    }

    /// Asks for power well `n` of those at `at`: whether it is on.
    pub fn well(&self, at: u64, n: u8) -> bool {
        rmw(self.r, at, 0, 2 << (2 * n));
        wait(self.r, 1000, at, 1 << (2 * n), 1 << (2 * n))
    }

    /// The power of the port's pins and of its AUX channel; `panel`: a
    /// laptop's is behind it.
    pub fn port_power(&self, port: u8, aux: Option<u8>, panel: bool) -> bool {
        if self.family.is_skylake() {
            return self.well(0x4_5404, 1 + port);
        }
        let aux = aux.is_none_or(|ch| {
            rmw(self.r, 0x4_5444, 0, 2 << (2 * ch));
            let phy = self.family.phy(ch).filter(|_| self.family == Family::IceLake);
            if let Some(phy) = phy {
                rmw(self.r, phy::combo(phy) + 4 * 12, 0, 1);
            }
            let ok = wait(self.r, 1000, 0x4_5444, 1 << (2 * ch), 1 << (2 * ch));
            if let Some(phy) = phy.filter(|_| !panel) {
                // Display WA #1178.
                rmw(self.r, phy::combo(phy) + 0x380 + 4 * 6, 0, 1 << 7 | 1);
            }
            ok
        });
        aux && self.well(0x4_5454, port)
    }

    /// The register that gives PHY `phy` its clock: where, the shift of the
    /// PLL's number, the bit that stops it.
    fn gate(&self, phy: u8) -> (u64, u32, u32) {
        let p = phy as u32;
        match self.family {
            Family::AlderLakeS => (if phy < 3 { 0x16_4280 } else { 0x16_42BC }, p % 3 * 2, [10, 11, 24, 4, 5][phy as usize % 5]),
            Family::RocketLake => (0x16_4280, [0, 2, 4, 27][phy as usize % 4], p + 10),
            _ => (0x16_4280, p * 2, [10, 11, 24, 4, 5][phy as usize % 5]),
        }
    }

    /// The PLL that drives a port; None if it is not known.
    pub fn pll_of(&self, port: u8) -> Option<u8> {
        if self.family.is_skylake() {
            // Without the first bit, the chip chooses by itself.
            let v = self.r.r32(0x6_C05C) >> (3 * port);
            return (v & 1 != 0).then_some((v >> 1 & 3) as u8);
        }
        let (at, shift, _) = self.gate(self.family.phy(port)?);
        Some((self.r.r32(at) >> shift & 3) as u8)
    }

    /// Another port than `port` sends with the clock of `pll`: the firmware
    /// gives two screens of the same kind only one.
    pub fn shares(&self, port: u8, pll: u8) -> bool {
        (0..5).any(|p| p != port && self.r.r32(self.buf(p)) & BUF_ON != 0 && self.pll_of(p) == Some(pll))
    }

    /// Gives a port the clock of a PLL, or none.
    pub fn clock(&self, port: u8, pll: Option<u8>) {
        if self.family.is_skylake() {
            let (off, sel, own) = (1 << (port + 15), 3 << (3 * port + 1), 1 << (3 * port));
            match pll {
                Some(p) => rmw(self.r, 0x6_C05C, off | sel, (p as u32) << (3 * port + 1) | own),
                None => rmw(self.r, 0x6_C05C, 0, off),
            }
            return;
        }
        let Some(phy) = self.family.phy(port) else { return };
        let (at, shift, off) = self.gate(phy);
        if let Some(p) = pll {
            // Two writes: not while it changes.
            rmw(self.r, at, 3 << shift, (p as u32) << shift);
            rmw(self.r, at, 1 << off, 0);
        } else {
            rmw(self.r, at, 0, 1 << off);
        }
    }

    pub fn signals(&self, port: u8) -> Signals {
        let mut s = [0; 20];
        if let Some(p) = self.family.phy(port) {
            for l in 0..4u8 {
                for (i, word) in [2, 4, 7].into_iter().enumerate() {
                    s[3 * l as usize + i] = self.r.r32(phy::lane(p, l, word));
                }
            }
            s[12] = self.r.r32(phy::lane(p, 0, 5));
            s[13] = self.r.r32(phy::common(p, false));
            s[14] = self.r.r32(phy::combo(p) + 4 * 10);
        } else {
            for (i, v) in s[..19].iter_mut().enumerate() {
                *v = self.r.r32(0x6_4E00 + 0x60 * port as u64 + 4 * i as u64);
            }
            s[19] = self.r.r32(phy::BOOST);
        }
        s
    }

    /// As they were.
    pub fn set_signals(&self, port: u8, s: &Signals) {
        let r = self.r;
        let Some(p) = self.family.phy(port) else {
            for (i, v) in s[..19].iter().enumerate() {
                r.w32(0x6_4E00 + 0x60 * port as u64 + 4 * i as u64, *v);
            }
            // The other ports' are there too.
            let mine = phy::boosts(port, r.r32(BUF) & 1 << 4 != 0);
            rmw(r, phy::BOOST, mine, s[19] & mine);
            return;
        };
        r.w32(phy::common(p, true), s[13]);
        rmw(r, phy::combo(p) + 4 * 5, 0, 3);
        r.w32(phy::lanes(p, 5), s[12] & !(1 << 31));
        for l in 0..4u8 {
            for (i, word) in [2, 4, 7].into_iter().enumerate() {
                r.w32(phy::lane(p, l, word), s[3 * l as usize + i]);
            }
        }
        r.w32(phy::lanes(p, 5), s[12] | 1 << 31);
        r.w32(phy::combo(p) + 4 * 10, s[14]);
    }

    /// Only the lanes that are used have power.
    pub fn power_lanes(&self, port: u8, lanes: u8) {
        let Some(p) = self.family.phy(port) else { return };
        let reversed = self.r.r32(self.buf(port)) & REVERSED != 0;
        let off = match (lanes, reversed) {
            (1, false) => 0xE,
            (1, true) => 7,
            (2, false) => 0xC,
            (2, true) => 3,
            _ => 0,
        };
        rmw(self.r, phy::combo(p) + 4 * 10, 0xF0, off << 4);
    }

    pub fn buf_on(&self, port: u8, how: u32) {
        let at = self.buf(port);
        let wired = self.r.r32(at) & WIRED;
        self.r.w32(at, wired | how | BUF_ON);
        if self.family.is_skylake() {
            self.r.delay(600);
        } else {
            wait(self.r, 1000, at, BUF_IDLE, 0);
        }
    }

    pub fn buf_off(&self, port: u8) {
        let at = self.buf(port);
        if self.r.r32(at) & BUF_ON != 0 {
            rmw(self.r, at, BUF_ON, 0);
            wait(self.r, 2000, at, BUF_IDLE, BUF_IDLE);
        }
    }

    pub fn link_off(&self, port: u8, trans: u8) {
        let at = self.buf(port);
        let was_on = self.r.r32(at) & BUF_ON != 0;
        rmw(self.r, at, BUF_ON, 0);
        rmw(self.r, self.pattern(port, trans), 1 << 31, 0);
        if was_on {
            wait(self.r, 2000, at, BUF_IDLE, BUF_IDLE);
        }
    }

    /// Whether a panel's power is where arcane looks for it, with the times
    /// that protect it: a panel is not switched off without them.
    pub fn knows_panel(&self) -> bool {
        let (last, cycle) = (self.r.r32(0xC_720C) >> 16 & 0x1FFF, self.r.r32(0xC_7210));
        // Before Cannon Lake's south bridge it has a register of its own.
        let old = if self.family.is_skylake() && cycle != !0 { cycle & 0x1F } else { 0 };
        let cycle = (self.r.r32(PANEL) >> 4 & 0x1F).max(old);
        self.r.r32(PANEL_STATUS) & PANEL_STATE == PANEL_IS_ON && last != 0 && cycle > 1
    }

    /// The power of a laptop's panel. It takes as long as the panel's maker
    /// says, some tenths of a second.
    pub fn panel_on(&self) -> bool {
        let is = |mask: u32, v: u32| wait(self.r, 5_000_000, PANEL_STATUS, mask, v);
        if self.r.r32(PANEL_STATUS) & PANEL_STATE == PANEL_IS_ON {
            return true;
        }
        // The time it must have been off.
        if !is(PANEL_STATE | 1 << 27, 0) {
            return false;
        }
        // Intel's workaround 22019252566.
        let gate = if self.family == Family::AlderLakeP { 1 << 29 } else { 0 };
        rmw(self.r, SOUTH_CLOCKS, 0, gate);
        rmw(self.r, PANEL, 0, PANEL_ON);
        let on = is(PANEL_STATE, PANEL_IS_ON);
        rmw(self.r, SOUTH_CLOCKS, gate, 0);
        on
    }

    pub fn panel_off(&self) {
        rmw(self.r, PANEL, PANEL_ON | PANEL_LIGHT | 1 << 3, 0);
        wait(self.r, 5_000_000, PANEL_STATUS, 1 << 31 | 3 << 28, 0);
    }

    /// Lets the panel's light shine, once there is a picture.
    pub fn panel_light(&self) {
        let tenths = self.r.r32(0xC_7208) & 0x1FFF;
        self.r.delay((tenths * 100).max(50_000));
        rmw(self.r, PANEL, 0, PANEL_LIGHT);
    }

    /// The light goes off, some time before the picture may.
    pub fn panel_dark(&self) {
        if self.r.r32(PANEL) & PANEL_LIGHT == 0 {
            return;
        }
        rmw(self.r, PANEL, PANEL_LIGHT, 0);
        let tenths = self.r.r32(0xC_720C) & 0x1FFF;
        self.r.delay((tenths * 100).max(50_000));
    }

    fn levels(&self, port: u8, dp: &Dp, rate: u32, asked: &[u8; 4], fresh: bool, how: &mut u32) {
        if !fresh {
            return;
        }
        let rows = asked.map(|a| phy::row(a & 3, a >> 3 & 3));
        match self.family.phy(port) {
            Some(p) => phy::set(self.r, (self.family, self.id), p, false, rate, dp.lanes, rows),
            None => {
                phy::boost(self.r, self.id, port, false, rows[0], dp.boost);
                *how = *how & !(0xF << 24) | (rows[0] as u32) << 24;
                if self.r.r32(self.buf(port)) & BUF_ON != 0 {
                    rmw(self.r, self.buf(port), 0xF << 24, (rows[0] as u32) << 24);
                }
            }
        }
    }

    /// Trains the link of `port` at `rate`. `fresh`: the strength is what
    /// the screen asks for, else what is set. `how`: the other bits of the
    /// port's register.
    pub fn train(&self, port: u8, trans: u8, dp: &Dp, rate: u32, fresh: bool, mut how: u32) -> Option<[u8; 4]> {
        let (r, aux, tp) = (self.r, Aux::new(self.r, dp.aux), self.pattern(port, trans));
        let mut can = [0; 15];
        // A panel that just got power needs a moment.
        if !(0..30).any(|_| {
            aux.read(0, &mut can) || {
                r.delay(10_000);
                false
            }
        }) {
            return None;
        }
        aux.write(0x600, &[1]);
        r.delay(1000);
        let third = can[2] & 1 << 6 != 0;
        // How long it takes to hear the clock; newer ones are quick.
        let wait_first = match can[14] & 0x7F {
            n if can[0] < 0x14 && n != 0 => 4000 * n.min(4) as u32,
            _ => 200,
        };
        let wait_between = match can[14] & 0x7F {
            0 => 400,
            n => 4000 * n.min(4) as u32,
        };
        aux.write(0x100, &[dp.speed[0]]);
        if dp.speed[0] == 0 {
            aux.write(0x115, &[dp.speed[1]]);
        }
        aux.write(0x101, &[dp.lanes | (dp.enhanced as u8) << 7]);
        // No spread of its own; the usual coding.
        aux.write(0x107, &[0, 1]);

        let mut asked = if fresh { [0; 4] } else { dp.levels };
        self.levels(port, dp, rate, &asked, fresh, &mut how);
        self.power_lanes(port, dp.lanes);
        self.link_off(port, trans);
        let send = |pattern: u32| r.w32(tp, 1 << 31 | (dp.enhanced as u32) << 18 | pattern << 8);
        send(0);
        self.buf_on(port, how | (dp.lanes as u32 - 1) << 1);
        let lanes = dp.lanes as usize;
        // Tells the screen the pattern and the levels.
        let say = |pattern: u8, asked: &[u8; 4]| {
            let mut m = [0; 5];
            m[0] = pattern;
            m[1..].copy_from_slice(asked);
            aux.write(0x102, &m[..1 + lanes])
        };
        let most = phy::most_swing(self.family);
        // The levels the screen wants next, as the port has them.
        let wants = |s: &[u8; 6]| -> [u8; 4] {
            let of = |l: usize| s[4 + l / 2] >> (4 * (l % 2));
            // A Skylake has one level for all its lanes.
            let (mut v, mut e) = (0, 0);
            for l in 0..lanes {
                v = v.max(of(l) & 3);
                e = e.max(of(l) >> 2 & 3);
            }
            core::array::from_fn(|l| {
                let (v, e) = if self.family.phy(port).is_none() { (v, e) } else { (of(l) & 3, of(l) >> 2 & 3) };
                let v = v.min(most);
                let e = e.min(3 - v);
                // With "no more than this" where it ends.
                v | ((v == most) as u8) << 2 | e << 3 | ((e == 3 - v) as u8) << 5
            })
        };
        let lane = |s: &[u8; 6], l: usize| s[l / 2] >> (4 * (l % 2)) & 0xF;
        // First that it hears the clock.
        if !say(0x21, &asked) {
            return None;
        }
        let (mut heard, mut same) = (false, 0);
        for _ in 0..20 {
            r.delay(wait_first);
            let mut s = [0; 6];
            if !aux.read(0x202, &mut s) {
                return None;
            }
            heard = (0..lanes).all(|l| lane(&s, l) & 1 != 0);
            if heard {
                break;
            }
            // Kept levels stay, but it may need more than one look.
            let next = if fresh { wants(&s) } else { asked };
            same = if next == asked { same + 1 } else { 0 };
            if same == 5 {
                break;
            }
            asked = next;
            self.levels(port, dp, rate, &asked, fresh, &mut how);
            if !aux.write(0x103, &asked[..lanes]) {
                return None;
            }
        }
        if !heard {
            return None;
        }
        // Then that it tells the bits apart, and the lanes.
        send(if third { 4 } else { 1 });
        if !say(if third { 0x23 } else { 0x22 }, &asked) {
            return None;
        }
        let mut good = false;
        for _ in 0..6 {
            r.delay(wait_between);
            let mut s = [0; 6];
            if !aux.read(0x202, &mut s) || (0..lanes).any(|l| lane(&s, l) & 1 == 0) {
                return None;
            }
            good = s[2] & 1 != 0 && (0..lanes).all(|l| lane(&s, l) & 7 == 7);
            if good {
                break;
            }
            if !fresh {
                continue;
            }
            asked = wants(&s);
            self.levels(port, dp, rate, &asked, fresh, &mut how);
            if !aux.write(0x103, &asked[..lanes]) {
                return None;
            }
        }
        if !good {
            return None;
        }
        // The idle pattern, five times at least; then pictures.
        send(2);
        aux.write(0x102, &[0]);
        r.delay(600);
        send(3);
        Some(asked)
    }
}
