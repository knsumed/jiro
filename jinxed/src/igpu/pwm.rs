//! The brightness of a laptop's panel where the ACPI code does not set it:
//! the pulses that light it, whose length the graphics chip's registers
//! hold. Only pulses the firmware started are changed, never their
//! frequency.
//!
//! Intel's are those of i915's intel_backlight.c (see `super`). AMD's, of
//! Raven Ridge to Cezanne, are those of amdgpu's dce_panel_cntl.c,
//! dcn_1_0_offset.h and dcn_2_1_0_offset.h, under the same licence as
//! `super` shows:
//!
//! Copyright 2012-2019 Advanced Micro Devices, Inc.
//!
//! AMD's later chips leave the panel to a program of their firmware.

use super::Family;
use crate::acpi::devices::DARKEST;
use crate::device::Regs;

/// The registers of Intel's that are read here, from the start of BAR 0.
const CPU_CTL2: u64 = 0x4_8250;
const CPU_CTL: u64 = 0x4_8254;
const PCH_CTL1: u64 = 0xC_8250;
const PCH_CTL2: u64 = 0xC_8254;
const ENABLE: u32 = 1 << 31;
/// Broadwell: the south bridge's own length counts, not the CPU's.
const OVERRIDE: u32 = 1 << 30;
/// From Cannon Lake's south bridge on: control, period, length; and as far
/// away the second one's.
const CTL: u64 = 0xC_8250;
const PERIOD: u64 = 0xC_8254;
const LENGTH: u64 = 0xC_8258;
const SECOND: u64 = 0x100;

/// AMD's, from the start of BAR 5.
pub const AMD_AT: u64 = (0x34C0 + 0x2888) * 4;
pub const AMD_LEN: u64 = 16;
const AMD_CNTL: u64 = AMD_AT;
const AMD_PERIOD: u64 = AMD_AT + 8;
const AMD_LOCK: u64 = AMD_AT + 12;
/// Raven Ridge, Picasso, Renoir, Lucienne, Cezanne, Barcelo.
const AMD: [u16; 6] = [0x15DD, 0x15D8, 0x1636, 0x164C, 0x1638, 0x15E7];

pub fn is_amd(id: u16) -> bool {
    AMD.contains(&id)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// Period and length in one register of the south bridge.
    Lynx,
    /// The same, but the length is the CPU's.
    Cpu,
    /// A register each; the first or the second.
    Cannon(u64),
    Amd,
}

#[derive(Clone, Copy)]
pub struct Pwm<R> {
    r: R,
    kind: Kind,
    /// As the firmware left them, for `woken`.
    kept: [u32; 3],
}

impl<R: Regs> Pwm<R> {
    /// The pulses that light the panel now; `bridge` is the PCI device at
    /// 00:1F.0. None: no panel, or it is lit in another way.
    pub fn intel(r: R, family: Family, bridge: u16) -> Option<Pwm<R>> {
        let kind = match bridge & 0xFF80 {
            // The south bridges with Broadwell to Kaby Lake.
            _ if family == Family::Broxton => None,
            0x8C00 | 0x8C80 | 0x9C00 | 0x9C80 if r.r32(PCH_CTL1) & OVERRIDE == 0 => Some(Kind::Cpu),
            0x8C00 | 0x8C80 | 0x9C00 | 0x9C80 | 0xA100 | 0xA280 | 0xA380 | 0x9D00 => Some(Kind::Lynx),
            _ => None,
        };
        // Both of the newer ones may be there; only one goes.
        let all = [kind, kind.is_none().then_some(Kind::Cannon(0)), kind.is_none().then_some(Kind::Cannon(SECOND))];
        all.into_iter().flatten().find_map(|kind| Pwm::of(r, kind))
    }

    pub fn amd(r: R) -> Option<Pwm<R>> {
        Pwm::of(r, Kind::Amd)
    }

    fn of(r: R, kind: Kind) -> Option<Pwm<R>> {
        let p = Pwm { r, kind, kept: [0; 3] };
        (p.runs() && p.length() <= p.period()).then(|| Pwm { kept: p.registers(), ..p })
    }

    /// The firmware, or `woken`, started the pulses.
    fn runs(&self) -> bool {
        let r = self.r;
        let on = match self.kind {
            Kind::Lynx => r.r32(PCH_CTL1),
            Kind::Cpu => r.r32(PCH_CTL1) & r.r32(CPU_CTL2),
            Kind::Cannon(n) => r.r32(CTL + n),
            // Not while another holds the group's lock.
            Kind::Amd if r.r32(AMD_LOCK) & 1 != 0 => 0,
            Kind::Amd => r.r32(AMD_CNTL),
        };
        // All ones: nothing answers there.
        on & ENABLE != 0 && on != !0 && self.period() >= 16
    }

    /// The registers that say all of it, the one that turns it on last.
    fn places(&self) -> [u64; 3] {
        match self.kind {
            Kind::Lynx | Kind::Cpu => [PCH_CTL2, CPU_CTL, PCH_CTL1],
            Kind::Cannon(n) => [PERIOD + n, LENGTH + n, CTL + n],
            Kind::Amd => [AMD_PERIOD, AMD_LOCK, AMD_CNTL],
        }
    }

    /// For the hardware report too.
    pub fn registers(&self) -> [u32; 3] {
        self.places().map(|at| self.r.r32(at))
    }

    fn period(&self) -> u32 {
        match self.kind {
            Kind::Lynx | Kind::Cpu => self.r.r32(PCH_CTL2) >> 16,
            Kind::Cannon(n) => self.r.r32(PERIOD + n),
            Kind::Amd => {
                // Only so many bits of it count, and the length is in parts
                // of the whole 16.
                let (v, bits) = (self.r.r32(AMD_PERIOD), self.amd_bits());
                (v & ((1 << bits) - 1)) << (16 - bits)
            }
        }
    }

    fn amd_bits(&self) -> u32 {
        match self.r.r32(AMD_PERIOD) >> 16 & 0xF {
            0 => 16,
            n => n,
        }
    }

    /// The length of the pulses, `period` at most.
    pub fn length(&self) -> u32 {
        match self.kind {
            Kind::Lynx => self.r.r32(PCH_CTL2) & 0xFFFF,
            Kind::Cpu => self.r.r32(CPU_CTL) & 0xFFFF,
            Kind::Cannon(n) => self.r.r32(LENGTH + n),
            Kind::Amd => self.r.r32(AMD_CNTL) & 0xFFFF,
        }
    }

    pub fn percent(&self) -> u8 {
        (self.length() as u64 * 100 / self.period().max(1) as u64).min(100) as u8
    }

    /// Lights the panel with `percent` of its pulses, `DARKEST` at least.
    /// Only the length of pulses that run is written, nothing else: this is
    /// done on every PC.
    pub fn set(&self, percent: u8) {
        if !self.runs() {
            return;
        }
        let len = (self.period() as u64 * percent.clamp(DARKEST, 100) as u64 / 100) as u32;
        let put = |at, v| self.r.w32(at, self.r.r32(at) & !0xFFFF | v);
        match self.kind {
            Kind::Lynx => put(PCH_CTL2, len),
            Kind::Cpu => put(CPU_CTL, len),
            Kind::Cannon(n) => self.r.w32(LENGTH + n, len),
            // One write of one register: the group's lock is not needed.
            Kind::Amd => put(AMD_CNTL, len),
        }
    }

    /// After a sleep: as the firmware had it at the start, if it did not
    /// turn it on again. Only for a panel arcane itself lights again.
    pub fn woken(&self) {
        let at = self.places();
        if self.r.r32(at[2]) & ENABLE != 0 && self.period() != 0 {
            return;
        }
        self.r.w32(at[2], self.kept[2] & !ENABLE);
        if self.kind == Kind::Cpu {
            self.r.w32(CPU_CTL2, ENABLE);
        }
        self.r.w32(at[0], self.kept[0]);
        if self.kind != Kind::Amd {
            self.r.w32(at[1], self.kept[1]);
        }
        self.r.w32(at[2], self.kept[2]);
    }
}
