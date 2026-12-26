//! The display engine of Intel's integrated graphics, Broadwell to Raptor
//! Lake, as far as it does not depend on where its registers are: which
//! chips there are, and what is common to the parts below. Registers and
//! their order from Intel's Programmer's Reference Manuals and from Linux'
//! i915 (drivers/gpu/drm/i915/display), which is
//!
//! Copyright © 2006-2024 Intel Corporation
//! Copyright © 2008 Keith Packard
//!
//! Permission is hereby granted, free of charge, to any person obtaining a
//! copy of this software and associated documentation files (the "Software"),
//! to deal in the Software without restriction, including without limitation
//! the rights to use, copy, modify, merge, publish, distribute, sublicense,
//! and/or sell copies of the Software, and to permit persons to whom the
//! Software is furnished to do so, subject to the following conditions:
//!
//! The above copyright notice and this permission notice (including the next
//! paragraph) shall be included in all copies or substantial portions of the
//! Software.
//!
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
//! IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
//! FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.  IN NO EVENT SHALL
//! THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
//! LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
//! FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
//! DEALINGS IN THE SOFTWARE.

pub mod ddc;
pub mod flip;
pub mod head;
pub mod mode;
mod phy;
mod pll;
pub mod port;
pub mod pwm;
pub mod screens;
pub mod trial;
pub mod vbt;
mod wake;
#[cfg(test)]
mod tests;

use crate::device::Regs;

/// Chips whose display engines are alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Family {
    /// 5th generation Core.
    Broadwell,
    /// 6th to 10th: Skylake, Kaby, Amber, Coffee, Whiskey and Comet Lake.
    Skylake,
    /// Atoms: Apollo and Gemini Lake.
    Broxton,
    /// 10th generation, 10 nm.
    IceLake,
    /// Atoms: Elkhart and Jasper Lake.
    JasperLake,
    TigerLake,
    RocketLake,
    /// Alder and Raptor Lake for desktops.
    AlderLakeS,
    /// Those for laptops, and the N series.
    AlderLakeP,
}

const BROADWELL: [u16; 24] = [
    0x1602, 0x1606, 0x160A, 0x160B, 0x160D, 0x160E, 0x1612, 0x1616, 0x161A, 0x161B, 0x161D, 0x161E, //
    0x1622, 0x1626, 0x162A, 0x162B, 0x162D, 0x162E, 0x1632, 0x1636, 0x163A, 0x163B, 0x163D, 0x163E,
];
const SKYLAKE: [u16; 86] = [
    0x1902, 0x1906, 0x190A, 0x190B, 0x190E, 0x1912, 0x1913, 0x1915, 0x1916, 0x1917, 0x191A, 0x191B, 0x191D, 0x191E, 0x1921, 0x1923, 0x1926, 0x1927, //
    0x192A, 0x192B, 0x192D, 0x1932, 0x193A, 0x193B, 0x193D, //
    0x5902, 0x5906, 0x5908, 0x590A, 0x590B, 0x590E, 0x5912, 0x5913, 0x5915, 0x5916, 0x5917, 0x591A, 0x591B, 0x591C, 0x591D, 0x591E, 0x5921, 0x5923, //
    0x5926, 0x5927, 0x593B, 0x87C0, 0x87CA, //
    0x3E90, 0x3E91, 0x3E92, 0x3E93, 0x3E94, 0x3E96, 0x3E98, 0x3E99, 0x3E9A, 0x3E9B, 0x3E9C, 0x3EA0, 0x3EA1, 0x3EA2, 0x3EA3, 0x3EA4, 0x3EA5, 0x3EA6, //
    0x3EA7, 0x3EA8, 0x3EA9, //
    0x9B21, 0x9B41, 0x9BA2, 0x9BA4, 0x9BA5, 0x9BA8, 0x9BAA, 0x9BAC, 0x9BC2, 0x9BC4, 0x9BC5, 0x9BC6, 0x9BC8, 0x9BCA, 0x9BCC, 0x9BE6, 0x9BF6,
];
const BROXTON: [u16; 7] = [0x0A84, 0x1A84, 0x1A85, 0x5A84, 0x5A85, 0x3184, 0x3185];
const ICE_LAKE: [u16; 15] =
    [0x8A50, 0x8A51, 0x8A52, 0x8A53, 0x8A54, 0x8A56, 0x8A57, 0x8A58, 0x8A59, 0x8A5A, 0x8A5B, 0x8A5C, 0x8A5D, 0x8A70, 0x8A71];
const JASPER_LAKE: [u16; 11] = [0x4541, 0x4551, 0x4555, 0x4557, 0x4570, 0x4571, 0x4E51, 0x4E55, 0x4E57, 0x4E61, 0x4E71];
const TIGER_LAKE: [u16; 11] = [0x9A40, 0x9A49, 0x9A59, 0x9A60, 0x9A68, 0x9A70, 0x9A78, 0x9AC0, 0x9AC9, 0x9AD9, 0x9AF8];
const ROCKET_LAKE: [u16; 6] = [0x4C80, 0x4C8A, 0x4C8B, 0x4C8C, 0x4C90, 0x4C9A];
const ALDER_LAKE_S: [u16; 16] = [
    0x4680, 0x4682, 0x4688, 0x468A, 0x468B, 0x4690, 0x4692, 0x4693, 0xA780, 0xA781, 0xA782, 0xA783, 0xA788, 0xA789, 0xA78A, 0xA78B,
];
const ALDER_LAKE_P: [u16; 33] = [
    0x4626, 0x4628, 0x462A, 0x46A0, 0x46A1, 0x46A2, 0x46A3, 0x46A6, 0x46A8, 0x46AA, 0x46B0, 0x46B1, 0x46B2, 0x46B3, 0x46C0, 0x46C1, 0x46C2, 0x46C3, //
    0x46D0, 0x46D1, 0x46D2, 0x46D3, 0x46D4, //
    0xA720, 0xA721, 0xA7A0, 0xA7A1, 0xA7A8, 0xA7A9, 0xA7AA, 0xA7AB, 0xA7AC, 0xA7AD,
];

/// The family of Intel's PCI device `id`.
pub fn family(id: u16) -> Option<Family> {
    use Family::*;
    let all: [(&[u16], Family); 9] = [
        (&BROADWELL, Broadwell),
        (&SKYLAKE, Skylake),
        (&BROXTON, Broxton),
        (&ICE_LAKE, IceLake),
        (&JASPER_LAKE, JasperLake),
        (&TIGER_LAKE, TigerLake),
        (&ROCKET_LAKE, RocketLake),
        (&ALDER_LAKE_S, AlderLakeS),
        (&ALDER_LAKE_P, AlderLakeP),
    ];
    all.iter().find(|(ids, _)| ids.contains(&id)).map(|a| a.1)
}

/// The display engine of one chip.
#[derive(Clone, Copy)]
pub struct Chip<R> {
    pub r: R,
    pub family: Family,
    /// PCI's.
    pub id: u16,
    /// The crystal, in kHz.
    reference: u32,
    /// The PLLs want half of a fraction (Intel's workaround 22010492432).
    half: bool,
}

impl<R: Regs> Chip<R> {
    /// None if arcane leaves this one's pipes to the firmware.
    pub fn new(r: R, id: u16) -> Option<Chip<R>> {
        let family = family(id).filter(|f| !matches!(f, Family::Broadwell | Family::Broxton))?;
        let reference = match r.r32(0x5_1004) >> 29 {
            _ if family.is_skylake() => 24_000,
            0 => 24_000,
            1 => 19_200,
            2 => 38_400,
            _ => return None,
        };
        let half = match family {
            Family::JasperLake => id >> 8 == 0x45,
            Family::TigerLake | Family::AlderLakeS | Family::AlderLakeP => true,
            _ => false,
        };
        Some(Chip { r, family, id, reference, half })
    }

    /// It has another south bridge than Jasper Lake.
    fn is_elkhart(&self) -> bool {
        self.id >> 8 == 0x45
    }

    /// The EDID behind a pair of pins or an AUX channel.
    pub fn edid(&self, way: ddc::Way, into: &mut [u8; ddc::EDID]) -> Option<usize> {
        // Display WA #0868: else a Skylake's unit loses its clock meanwhile.
        const AWAKE: u32 = 1 << 31;
        let sky = self.family.is_skylake();
        if sky {
            rmw(self.r, SOUTH_CLOCKS, 0, AWAKE);
        }
        let n = ddc::edid(self.r, way, into);
        if sky {
            rmw(self.r, SOUTH_CLOCKS, AWAKE, 0);
        }
        n
    }

    /// The outputs whose sockets have a screen in them, a bit for each port.
    pub fn plugged(&self) -> u16 {
        let s = self.r.r32(0xC_4000);
        let bit = |port: u32| match self.family {
            Family::Skylake => 1 << [24, 21, 22, 23][port as usize & 3],
            // Those that the south bridge counts as Type-C.
            Family::AlderLakeS | Family::RocketLake if port >= 3 => 1 << (21 + port),
            Family::JasperLake if port == 2 && self.is_elkhart() => 1 << 24,
            _ => 1 << (16 + port),
        };
        (0..8).filter(|p| self.family.drives(*p) && s & bit(*p as u32) != 0).fold(0, |all, p| all | 1 << p)
    }

    /// The south bridge looks whether there is one.
    pub fn watch_plugs(&self) {
        const SOCKETS: u64 = 0xC_4030;
        let on = if self.family.is_skylake() { 1 << 28 | 1 << 20 | 1 << 12 | 1 << 4 } else { 0x8888 };
        // The other bits are cleared by writing them.
        let keep = if self.family.is_skylake() { !0x0303_0303 } else { !0x3333 };
        self.r.w32(SOCKETS, self.r.r32(SOCKETS) & keep | on);
        if matches!(self.family, Family::AlderLakeS | Family::RocketLake) || self.is_elkhart() {
            self.r.w32(SOCKETS + 4, self.r.r32(SOCKETS + 4) & !0x3333 | 0x8888);
        }
    }
}

/// Which units of the south bridge may stop their clocks.
const SOUTH_CLOCKS: u64 = 0xC_2020;

fn rmw<R: Regs>(r: R, at: u64, clear: u32, set: u32) {
    r.w32(at, r.r32(at) & !clear | set);
}

/// Waits until the bits of `mask` are `want`, `us` microseconds at most.
fn wait<R: Regs>(r: R, us: u32, at: u64, mask: u32, want: u32) -> bool {
    r.until(us, || r.r32(at) & mask == want)
}
