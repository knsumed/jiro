//! Realtek's USB Ethernet chips by their own protocol: RTL8152 (100
//! megabit), RTL8153 and 8153B (gigabit), RTL8156, 8156B and 8153D (2.5
//! gigabit but the last), in most USB-C docks and adapters. A version that
//! is not known here (RTL8157, 8159, later ones) is left to its CDC
//! configuration. How they wrap frames is in `net`. From OpenBSD's if_ure.c:
//!
//! Copyright (c) 2015, 2016, 2019 Kevin Lo <kevlo@openbsd.org>
//! Copyright (c) 2020 Jonathon Fletcher <jonathon.fletcher@gmail.com>
//! All rights reserved.
//!
//! Redistribution and use in source and binary forms, with or without
//! modification, are permitted provided that the following conditions
//! are met:
//! 1. Redistributions of source code must retain the above copyright
//!    notice, this list of conditions and the following disclaimer.
//! 2. Redistributions in binary form must reproduce the above copyright
//!    notice, this list of conditions and the following disclaimer in the
//!    documentation and/or other materials provided with the distribution.
//!
//! THIS SOFTWARE IS PROVIDED BY THE AUTHOR AND CONTRIBUTORS ``AS IS'' AND
//! ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
//! IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
//! ARE DISCLAIMED.  IN NO EVENT SHALL THE AUTHOR OR CONTRIBUTORS BE LIABLE
//! FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
//! DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
//! OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
//! HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
//! LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
//! OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
//! SUCH DAMAGE.

use super::adapter::Wire;
use super::hub::{HIGH, SUPER};
use super::net::{good, BIG};
use crate::net::Mac;

/// Whether the device of these numbers has one of these chips.
pub fn known(vendor: u16, product: u16) -> bool {
    match vendor {
        // Realtek itself: 8157 and 815A too, to be asked their version.
        0x0BDA => matches!(product, 0x8050 | 0x8152 | 0x8153 | 0x8156 | 0x8157 | 0x815A),
        // Lenovo: docks and adapters.
        0x17EF => matches!(
            product,
            0x304F | 0x3052 | 0x3054 | 0x3057 | 0x3062 | 0x3065 | 0x3069 | 0x3082 | 0x3098 | 0x309B..=0x309D | 0x7205 | 0x720A..=0x720C | 0x7214 | 0x721E | 0x8153 | 0xA359 | 0xA387 | 0xA3C1
        ),
        // Microsoft: Surface docks and adapters, the Windows developer kit.
        0x045E => matches!(product, 0x07AB | 0x07C6 | 0x0927 | 0x0C5E),
        // Asus, Belkin, Linksys, Clevo, Club 3D, D-Link.
        0x0B05 => product == 0x18D1,
        0x050D => matches!(product, 0x047A | 0x048A),
        0x13B1 => product == 0x0041,
        0x30DA => product == 0x5101,
        0x2D1C => product == 0x8153,
        0x2001 => matches!(product, 0x7E34 | 0xA710),
        // Dynabook, Elecom, I-O Interconnect, LG, Luxshare, Nvidia.
        0x30F3 => matches!(product, 0x0419 | 0x0425),
        0x056E => matches!(product, 0x4013 | 0x4017),
        0x0F21 => product == 0x8153,
        0x043E => matches!(product, 0x9819 | 0x9820),
        0x208E => product == 0xD003,
        0x0955 => product == 0x09FF,
        // Pioneer DJ, Samsung, Toshiba, TP-Link, Trendnet, TTL, Twinhead,
        // Xiaomi.
        0x2B73 => matches!(product, 0x0007 | 0x0031),
        0x04E8 => product == 0xA101,
        0x0930 => product == 0x0416,
        0x2357 => matches!(product, 0x0601..=0x0603),
        0x20F4 => product == 0xE02B,
        0x1025 => product == 0x104E,
        0x14FF => product == 0x1400,
        0x2717 => product == 0x0011,
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Family {
    F8152,
    F8153,
    F8153b,
    F8156,
    F8156b,
}
use Family::*;

fn family(version: u16) -> Option<Family> {
    Some(match version {
        0x4C00 | 0x4C10 => F8152,
        0x5C00 | 0x5C10 | 0x5C20 | 0x5C30 => F8153,
        0x6000 | 0x6010 => F8153b,
        0x7020 | 0x7030 => F8156,
        0x7410 | 0x7420 => F8156b,
        _ => return None,
    })
}

pub fn name(version: u16) -> &'static str {
    match family(version) {
        Some(F8152) => "USB (RTL8152)",
        Some(F8156 | F8156b) => "USB (RTL8156)",
        _ => "USB (RTL8153)",
    }
}

/// The registers are in two halves: the network's (PLA), and USB's, whose
/// addresses are given as they are.
const PLA: u32 = 0x1_0000;

const FILTER: u32 = PLA | 0xC010;
const FIFO_HAND: u32 = PLA | 0xE8DE;
const PLA_CR: u32 = PLA | 0xE813;
const LOCK: u32 = PLA | 0xE81C;
const OOB: u32 = PLA | 0xE84F;
const LINK: u32 = PLA | 0xE908;
const EXTRA: u32 = PLA | 0xD398;
/// Two ways in which its side of USB may sleep.
const U2P3: u32 = 0xB460;
const TOLERANCE: u16 = 0xD490;

// The PHY's registers, by the chip's own numbers.
const PHY_MII: u16 = 0xA400;
const PHY_POWER: u16 = 0xA430;

/// A register of 1, 2 or 4 bytes: the bits that go, the bits that come.
/// With all of them gone it is written without a look.
type Step = (u32, u32, u32, u32);
const ALL: u32 = u32::MAX;

/// How long (ms) the chip has to load its settings after power (OpenBSD
/// gives it 10 s; `Wire` may end this earlier),
const LOAD_MS: u32 = 2000;
/// its PHY to start, twice; one that does not is used as it is, so this
/// leaves time for the rest,
const PHY_MS: u32 = 300;
/// and all else.
const WAIT_MS: u32 = 1000;

/// Whether an adapter should be left to CDC from the next time on, at `now`
/// ms: nothing was ever `heard` from it, and it is `dead` for a while (one
/// that was only pulled out is gone by then), or frames were sent for long,
/// since `asked`. A network may be that silent: then CDC does as well.
pub fn useless(now: u64, heard: bool, dead: Option<u64>, asked: Option<u64>) -> bool {
    let since = |t: Option<u64>, ms| t.is_some_and(|t| now.saturating_sub(t) >= ms);
    !heard && (since(dead, 3000) || since(asked, 30_000))
}

/// The version of the chip, if it is one that is known here.
pub fn version(w: &mut impl Wire) -> Option<u16> {
    let v = get(w, 2, PLA | 0xE612)? as u16 & 0x7CF0;
    family(v).map(|_| v)
}

/// Where a register's four bytes are, and how far into them it is.
fn place(width: u32, at: u32) -> (u16, u16, u32) {
    let inside = at & if width == 4 { 0 } else { 4 - width };
    (at as u16 & !3, if at & PLA != 0 { 0x100 } else { 0 }, inside)
}

fn get(w: &mut impl Wire, width: u32, at: u32) -> Option<u32> {
    let (addr, half, inside) = place(width, at);
    let mut b = [0; 4];
    w.read(5, addr, half, &mut b)?;
    Some(u32::from_le_bytes(b) >> (8 * inside) & ALL >> (32 - 8 * width))
}

fn put(w: &mut impl Wire, width: u32, at: u32, v: u32) -> Option<()> {
    let (addr, half, inside) = place(width, at);
    // Four bytes go; these bits say which of them count.
    let bytes = [0, 0x11, 0x33, 0, 0xFF][width as usize] << inside;
    let v = (v & ALL >> (32 - 8 * width)) << (8 * inside);
    w.write(5, addr, half | bytes, &v.to_le_bytes())
}

fn steps(w: &mut impl Wire, all: &[Step]) -> Option<()> {
    for &(width, at, gone, come) in all {
        let old = if gone == ALL { 0 } else { get(w, width, at)? & !gone };
        put(w, width, at, old | come)?;
    }
    Some(())
}

/// Waits until all of `bits` are there, or none: false if that took `ms`.
fn wait(w: &mut impl Wire, width: u32, at: u32, bits: u32, there: bool, ms: u32) -> Option<bool> {
    for _ in 0..ms {
        if get(w, width, at)? & bits == if there { bits } else { 0 } {
            return Some(true);
        }
        w.sleep(1);
    }
    Some(false)
}

fn phy_place(w: &mut impl Wire, at: u16) -> Option<u32> {
    put(w, 2, PLA | 0xE86C, at as u32 & 0xF000)?;
    Some(PLA | 0xB000 | at as u32 & 0xFFF)
}

fn phy_get(w: &mut impl Wire, at: u16) -> Option<u16> {
    let at = phy_place(w, at)?;
    Some(get(w, 2, at)? as u16)
}

fn phy_put(w: &mut impl Wire, at: u16, v: u16) -> Option<()> {
    let at = phy_place(w, at)?;
    put(w, 2, at, v as u32)
}

/// An adapter that was started.
pub struct Realtek {
    family: Family,
    version: u16,
    /// As in `hub`.
    speed: u32,
    up: bool,
    pub mac: Mac,
}

impl Realtek {
    /// Starts the chip of `version`, on a bus of `speed`, and its PHY, which
    /// then looks for the other end of the cable: `link` says when it is
    /// there.
    pub fn start(w: &mut impl Wire, version: u16, speed: u32) -> Option<Realtek> {
        let family = family(version)?;
        let mut a = Realtek { family, version, speed, up: false, mac: [0; 6] };
        match family {
            F8152 => a.wake_8152(w)?,
            F8153 => a.wake_8153(w)?,
            _ => a.wake_new(w)?,
        }
        // Frames are gathered in one transfer, none is empty; its counters
        // from 0.
        steps(w, &[(2, 0xD406, 0x90, 0), (2, PLA | 0xE800, 0, 1)])?;
        let mut mac = [0; 8];
        w.read(5, if version == 0x4C00 { 0xC000 } else { 0xD000 }, 0x100, &mut mac)?;
        a.mac.copy_from_slice(&mac[..6]);
        good(a.mac)?;
        a.reset(w)?;
        if family == F8152 { a.queues_8152(w)? } else { a.queues(w)? }
        a.enable(w)?;
        // Groups: all of them. Then frames for this card, for all, and for
        // groups.
        w.write(5, 0xCD00, 0x1FF, &[0xFF; 8])?;
        steps(w, &[(4, FILTER, 0xF, 0xE)])?;
        a.offer(w)?;
        Some(a)
    }

    /// Whether it is one of the two families of 2.5 gigabit.
    fn fast(&self) -> bool {
        self.family >= F8156
    }

    /// Stops both ways, and forgets what is in its queues.
    fn reset(&self, w: &mut impl Wire) -> Option<()> {
        if self.family == F8156 {
            return steps(w, &[
                (1, PLA_CR, 4, 0),
                (2, 0xD4B0, 1, 0),
                (2, 0xD406, 0, 8),
                (1, PLA_CR, 8, 0),
                (2, 0xD4B0, 0, 1),
                (2, 0xD406, 8, 0),
            ]);
        }
        put(w, 1, PLA_CR, 0x10)?;
        // One that does not say it is done is tried as it is.
        wait(w, 1, PLA_CR, 0x10, false, 100).map(|_| ())
    }

    fn wake_8152(&self, w: &mut impl Wire) -> Option<()> {
        // The PHY does not sleep meanwhile.
        phy_put(w, 0x2010, 0x0310)?;
        w.sleep(20);
        if self.version == 0x4C00 {
            steps(w, &[(2, PLA | 0xDD92, 0x700, 0)])?;
        }
        steps(w, &[
            // No power cut, no sign of having been woken.
            (2, 0xD800, 0x100, 0),
            (2, 0xD432, 1, 0),
            // Its clocks, and what of the PHY it hears of.
            (2, PLA | 0xE84C, 0, 0xC0),
            (4, PLA | 0xE0C0, 0x0F0F_0F0F, 0x0701_4F07),
            (2, PLA | 0xE022, ALL, 0xF),
        ])
    }

    /// Waits until the chip has read its settings.
    fn loaded(&self, w: &mut impl Wire) -> Option<()> {
        wait(w, 2, PLA | 0xE004, 2, true, LOAD_MS)?.then_some(())
    }

    /// Waits until the PHY says that it is on, or in one of `other` states
    /// that end a start. One that does not is used as it is.
    fn phy_ready(&self, w: &mut impl Wire, other: &[u16]) -> Option<()> {
        for _ in 0..PHY_MS / 20 {
            let s = phy_get(w, 0xA420)? & 7;
            if s == 3 || other.contains(&s) {
                break;
            }
            w.sleep(20);
        }
        Some(())
    }

    fn wake_8153(&self, w: &mut impl Wire) -> Option<()> {
        // No sleep of the USB link meanwhile.
        w.write(5, TOLERANCE, 0x3F, &[0; 8])?;
        self.loaded(w)?;
        self.phy_ready(w, &[2, 5])?;
        if self.version != 0x5C30 {
            phy_put(w, 0xBC06, 0x01C0)?;
        }
        self.phy_ready(w, &[])?;
        steps(w, &[(2, U2P3, 1, 0)])?;
        match self.version {
            0x5C10 => steps(w, &[(2, 0xB428, 0x3FFE, 96 << 1), (1, 0xB41E, 0, 3)])?,
            0x5C20 => steps(w, &[(1, PLA | 0xC0B0, 2, 0)])?,
            _ => {}
        }
        if self.version >= 0x5C20 {
            let burst = get(w, 2, 0xCFC0)? != 0;
            steps(w, &[(1, 0xB464, 1, burst as u32)])?;
        }
        let idle = if self.version == 0x5C10 && self.speed < SUPER { 4 } else { 0xC };
        steps(w, &[
            (1, 0xB466, 0, 1),
            (2, 0xE43C, 1, 0),
            (2, PLA | 0xDD92, 0x700, 0),
            // When its USB side may sleep, and how it hears the wire.
            (1, 0xD41A, ALL, 0x32 | idle),
            (2, 0xD824, 0xF800, 0xA100),
            (2, 0xCBF8, ALL, 1),
            // No power cut.
            (2, 0xD80A, 9, 0),
            (2, 0xD81A, 1, 0),
        ])?;
        w.write(5, TOLERANCE, 0x3F, &[0xFF; 8])?;
        steps(w, &[(2, PLA | 0xE0C0, ALL, 0), (2, PLA | 0xE0CA, ALL, 0), (2, PLA | 0xE0CC, ALL, 0), (2, PLA | 0xE0CE, ALL, 0)])
    }

    /// The 8153B and those after it.
    fn wake_new(&self, w: &mut impl Wire) -> Option<()> {
        let (fast, b) = (self.fast(), self.family == F8156b);
        if fast {
            steps(w, &[(1, 0xD26B, 1, 0), (2, 0xD32A, ALL, 0), (2, 0xCFEE, 0, 0x20)])?;
        }
        if b {
            steps(w, &[(2, U2P3, 0, 8)])?;
        }
        steps(w, &[(2, 0xCFD8, 1, 0)])?;
        // The PHY's program, if it comes from the chip's flash.
        if b && get(w, 2, PLA | 0xD3AE)? & 2 != 0 && get(w, 2, 0xD284)? & 0x20 == 0 {
            wait(w, 2, 0xD284, 4, true, 100)?.then_some(())?;
        }
        self.loaded(w)?;
        self.phy_ready(w, &[2, 5])?;
        self.phy_ready(w, &[])?;
        steps(w, &[(2, U2P3, 1, 0), (2, 0xCBFC, ALL, 4095)])?;
        if fast {
            steps(w, &[(2, 0xD4DA, ALL, 500)])?;
        }
        steps(w, &[
            // No power cut.
            (2, 0xD80A, 1, 0),
            (2, 0xD81A, 1, 0),
            (1, 0xD80A, 0x30, 0),
            (1, 0xCFFF, 0x81, 0),
            // It does not sleep, and forgets past changes of the link.
            (1, PLA | 0xD38C, 1, 0),
            (1, PLA | 0xD38A, 1, 0),
            (2, EXTRA, 0x100, 0),
            // No waking of the PC when the cable goes.
            (1, LOCK, ALL, 0xC0),
            (2, PLA | 0xE820, 8, 0),
            (1, LOCK, ALL, 0),
        ])?;
        if !fast {
            self.tell_link(w)?;
        }
        if self.speed >= SUPER {
            steps(w, &[(2, 0xCFD8, 0, 1)])?;
        }
        if b {
            // It asks the other end to pause, for 600 ms at most.
            steps(w, &[(2, FILTER, 0x800, 0), (2, PLA | 0xE854, 0, 1), (2, 0xD340, ALL, 0x8000 | 75)])?;
            let patch = if get(w, 2, PLA | 0xDC6A)? & 0x8000 == 0 { 0x100 } else { 0 };
            steps(w, &[(2, 0xD334, 8, patch), (2, 0xD4E8, 0, 2)])?;
        }
        if fast {
            steps(w, &[(2, PLA | 0xE0CC, 0x4000, 0)])?;
            self.tell_link(w)?;
        } else {
            steps(w, &[(2, PLA | 0xE0CA, 0, 0x8000)])?;
        }
        if self.family == F8156 {
            steps(w, &[(1, 0xD4B4, 0, 2)])?;
        }
        if fast {
            let v = phy_get(w, 0xA5B4)?;
            phy_put(w, 0xA5B4, v & !0x8000)?;
        }
        Some(())
    }

    /// Tells the chip's own program what the link is now, and to look at it.
    fn tell_link(&self, w: &mut impl Wire) -> Option<()> {
        let up = get(w, 2, LINK)? & 2 != 0;
        steps(w, &[(2, EXTRA, 0x8000, if up { 0x8001 } else { 1 })])
    }

    /// Nothing is let in, and no packet of the "Teredo" kind is answered by
    /// the chip itself.
    fn shut(&self, w: &mut impl Wire) -> Option<()> {
        steps(w, &[
            (2, PLA | 0xE85A, 0, 8),
            if self.family >= F8153b { (1, PLA | 0xC0BC, ALL, 0xFF) } else { (2, PLA | 0xC0BC, 0x80FF, 0) },
            (2, PLA | 0xE428, ALL, 0x10),
            (2, PLA | 0xD2E8, ALL, 0),
            (4, PLA | 0xD2CC, ALL, 0),
        ])
    }

    /// The queues are the PC's, no longer those of the chip's own program.
    fn take_queues(&self, w: &mut impl Wire) -> Option<()> {
        steps(w, &[(1, OOB, 0x80, 0), (2, FIFO_HAND, 0x4000, 0)])?;
        if self.fast() {
            return Some(());
        }
        wait(w, 1, OOB, 2, true, WAIT_MS)?.then_some(())?;
        steps(w, &[(2, FIFO_HAND, 0, 0x8000)])?;
        wait(w, 1, OOB, 2, true, WAIT_MS)?.then_some(())
    }

    fn queues_8152(&self, w: &mut impl Wire) -> Option<()> {
        phy_put(w, 0x2010, 0x0310)?;
        w.sleep(20);
        steps(w, &[(4, FILTER, 0xF, 0)])?;
        self.shut(w)?;
        steps(w, &[(1, LOCK, ALL, 0), (1, PLA_CR, ALL, 0)])?;
        self.take_queues(w)?;
        self.reset(w)?;
        let (low, high) = if self.speed < HIGH { (0x60, 0x78) } else { (0x38, 0x48) };
        steps(w, &[
            // How full its queues may be.
            (4, PLA | 0xC0A0, ALL, 0x0008_0002),
            (4, PLA | 0xC0A4, ALL, low),
            (4, PLA | 0xC0A8, ALL, high),
            (4, PLA | 0xE618, ALL, 0x0040_0008),
            // How transfers are gathered.
            (1, 0xD40A, ALL, 3),
            (4, 0xD40C, ALL, 0x7A12_0180),
            (4, 0xD434, ALL, 0x101),
            // VLAN tags stay in the frame; no longer frame than with one.
            (2, PLA | 0xE854, 0x40, 0),
            (2, PLA | 0xC016, ALL, 1522),
            (2, PLA | 0xE610, 0, 0x80),
        ])?;
        phy_put(w, 0x2010, 0x8310)
    }

    /// All but the 8152's.
    fn queues(&self, w: &mut impl Wire) -> Option<()> {
        let fast = self.fast();
        if self.family == F8153 {
            w.write(5, TOLERANCE, 0x3F, &[0; 8])?;
        } else {
            steps(w, &[(2, 0xCFD8, 1, 0)])?;
        }
        steps(w, &[(2, U2P3, 1, 0)])?;
        // The PHY does not sleep meanwhile.
        let power = phy_get(w, PHY_POWER)?;
        phy_put(w, PHY_POWER, power & !4)?;
        wait(w, 2, PLA | 0xE000, 0x100, true, 20)?;
        self.shut(w)?;
        steps(w, &[(4, FILTER, 0xF, 0)])?;
        self.reset(w)?;
        steps(w, &[(1, 0xD4B0, 3, 0), (1, 0xD4B0, 0, 3)])?;
        self.take_queues(w)?;
        // VLAN tags stay in the frame; no longer frame than with one.
        steps(w, &[
            if fast { (2, PLA | 0xC012, 0xC0, 0) } else { (2, PLA | 0xE854, 0x40, 0) },
            (2, PLA | 0xC016, ALL, 1522),
            (1, PLA | 0xE615, ALL, 192),
        ])?;
        // How full its queues may be, and how transfers are gathered.
        if fast {
            let n = if self.family == F8156 { 1024 } else { 512 };
            steps(w, &[(2, PLA | 0xC0A6, ALL, n), (2, PLA | 0xC0AA, ALL, 2 * n), (2, PLA | 0xE618, ALL, 8), (2, PLA | 0xE61A, ALL, 128)])?;
            if self.family == F8156 {
                steps(w, &[(2, 0xD4B4, 0, 2)])?;
            }
            steps(w, &[
                (2, PLA | 0xC0A2, 0xFFF, 8),
                (2, PLA | 0xE0CC, 0x4000, 0),
                (2, 0xD32A, 0x300, 0),
                (4, 0xD40C, ALL, 0x0060_0400),
            ])?;
        } else {
            steps(w, &[(2, PLA | 0xE610, 0, 0x80)])?;
            self.reset(w)?;
            steps(w, &[
                (4, PLA | 0xC0A0, ALL, 0x0008_0002),
                (2, PLA | 0xC0A4, ALL, 0xA0),
                (2, PLA | 0xC0A8, ALL, 0x110),
                (4, PLA | 0xE618, ALL, 0x0100_0008),
            ])?;
            if self.family == F8153b {
                steps(w, &[(4, 0xD40C, ALL, 0x0001_0001), (2, PLA | 0xE0CC, 0x4000, 0)])?;
            } else {
                steps(w, &[(1, PLA | 0xE90A, 0, 1), (1, PLA | 0xE007, 0x80, 0), (2, 0xB426, 2, 0)])?;
            }
        }
        let power = phy_get(w, PHY_POWER)?;
        phy_put(w, PHY_POWER, power | 4)?;
        if self.version == 0x5C20 || self.version == 0x5C30 || fast {
            steps(w, &[(2, U2P3, 0, 1)])?;
        }
        if self.family == F8153 {
            w.write(5, TOLERANCE, 0x3F, &[0xFF; 8])?;
        } else if self.speed >= SUPER {
            steps(w, &[(2, 0xCFD8, 0, 1)])?;
        }
        Some(())
    }

    /// Its address, how it gathers frames, and both ways on. The older ones
    /// forget it when the link changes.
    fn enable(&self, w: &mut impl Wire) -> Option<()> {
        put(w, 1, LOCK, 0xC0)?;
        let mut mac = [0; 8];
        mac[..6].copy_from_slice(&self.mac);
        w.write(5, 0xC000, 0x13F, &mac)?;
        put(w, 1, LOCK, 0)?;
        if self.family == F8156b {
            steps(w, &[(2, 0xD4EE, 0x1FF, 0)])?;
        }
        // A transfer ends when the longest frame with its header would no
        // longer fit in what jinxed reads at once, or after a while.
        let room = (BIG - 1522 - 24 - 8) as u32;
        match self.family {
            F8152 => {}
            F8153 => {
                let after = match self.speed {
                    SUPER.. => 85_000,
                    HIGH => 250_000,
                    _ => 524_280,
                };
                steps(w, &[(2, 0xD42E, ALL, room / 4), (2, 0xD42C, ALL, after / 8)])?;
            }
            _ => {
                let after = if self.family == F8153b { 158 } else { 80 };
                steps(w, &[(2, 0xD42E, ALL, room / 8), (2, 0xD42C, ALL, after), (2, 0xD432, ALL, 1875)])?;
                if self.speed == HIGH {
                    steps(w, &[(2, 0xB45E, 0xF, 1)])?;
                }
            }
        }
        if self.version == 0x7420 {
            steps(w, &[(2, PLA | 0xE0CE, 0, 0x40)])?;
        }
        if self.version == 0x6010 || self.family == F8156b {
            steps(w, &[(2, 0xD4E8, 2, 0)])?;
            w.sleep(1);
            steps(w, &[(2, 0xD4E8, 0, 2)])?;
        }
        // The filter from the start; then receive and send.
        steps(w, &[(2, PLA | 0xC0B4, 1, 0), (2, PLA | 0xC0B4, 0, 1), (1, PLA_CR, 0, 0xC)])?;
        if self.family >= F8153b {
            put(w, 1, 0xD437, 3)?;
        }
        steps(w, &[(2, PLA | 0xE85A, 8, 0)])
    }

    /// The PHY offers all it can, but half duplex at a gigabit and more.
    fn offer(&self, w: &mut impl Wire) -> Option<()> {
        if !self.fast() {
            phy_put(w, PHY_MII, 0x8000)?;
            for _ in 0..300 {
                if phy_get(w, PHY_MII)? & 0x8000 == 0 {
                    break;
                }
                w.sleep(1);
            }
        }
        // All but the oldest can be asked to pause.
        phy_put(w, PHY_MII + 2 * 4, if self.family == F8152 { 0x01E1 } else { 0x0DE1 })?;
        if self.family != F8152 {
            phy_put(w, PHY_MII + 2 * 9, 0x0200)?;
        }
        if self.fast() && self.version != 0x7420 {
            let v = phy_get(w, 0xA5D4)?;
            phy_put(w, 0xA5D4, v | 0x80)?;
        }
        phy_put(w, PHY_MII, 0x1200)
    }

    /// Whether the cable is in. None if the adapter does not answer.
    pub fn link(&mut self, w: &mut impl Wire) -> Option<bool> {
        let up = get(w, 2, LINK)? & 2 != 0;
        if up && !self.up {
            if self.fast() { steps(w, &[(1, PLA_CR, 0, 0xC)])? } else { self.enable(w)? }
        }
        self.up = up;
        Some(up)
    }
}

#[cfg(test)]
mod tests {
    use super::super::adapter::tests::Cable;
    use super::super::net::{unwrap, wrap, Carry, Kind, Layout, BUF};
    use super::*;

    const ADDRESS: Mac = [2, 0xE0, 0x4C, 3, 4, 5];
    const ALL_VERSIONS: [u16; 10] = [0x4C00, 0x4C10, 0x5C00, 0x5C10, 0x5C20, 0x5C30, 0x6000, 0x6010, 0x7020, 0x7410];

    /// A chip: both halves of its registers, and its PHY.
    struct Model {
        regs: Vec<u8>,
        phy: Vec<u16>,
        cable: Cable,
        version: u16,
        /// Reads until it has loaded its settings, and its queues are ready.
        busy: u32,
        /// Requests it answers before it falls silent.
        left: usize,
        asked: usize,
        slept: u32,
        /// As `Xhci::nap`: nothing is answered after so many ms of sleep.
        patience: u32,
        phy_off: bool,
    }

    impl Model {
        fn new(version: u16) -> Model {
            let mut m = Model { regs: vec![0; 0x20000], phy: vec![0; 0x8000], cable: Cable::default(), version, busy: 5, left: 10_000, asked: 0, slept: 0, patience: u32::MAX, phy_off: false };
            m.set(PLA | 0xE612, &(version | 0x8001).to_le_bytes());
            m.set(PLA | if version == 0x4C00 { 0xC000 } else { 0xD000 }, &ADDRESS);
            // As its own program leaves it: its queues are its own, and
            // nothing gets through; 0xFF where bits must be kept.
            m.set(OOB, &[0x80]);
            m.set(FIFO_HAND, &[0xFF, 0x7F]);
            m.set(PLA | 0xE85A, &[0xF7, 0xFF]);
            m.set(FILTER, &[0xF1, 0xFF, 0xFF, 0xFF]);
            m.set(0xD406, &[0x90, 0]);
            m
        }
        fn set(&mut self, at: u32, b: &[u8]) {
            self.regs[at as usize..][..b.len()].copy_from_slice(b);
        }
        fn byte(&self, at: u32) -> u8 {
            self.regs[at as usize]
        }
        fn two(&self, at: u32) -> u16 {
            u16::from_le_bytes([self.byte(at), self.byte(at + 1)])
        }
        fn plug(&mut self, other: Option<(u16, u16)>) {
            self.cable.other = other;
        }
        fn up(&self) -> bool {
            self.cable.read(1) & 4 != 0
        }
        /// Whether frames get through, both ways.
        fn flows(&self) -> bool {
            self.up()
                && self.byte(PLA_CR) == 0xC
                && self.two(PLA | 0xE85A) & 8 == 0
                && self.byte(OOB) & 0x80 == 0
                && self.two(FIFO_HAND) & 0x4000 == 0
                && self.byte(FILTER) & 0xF == 0xE
                && self.regs[(PLA | 0xCD00) as usize..][..8] == [0xFF; 8]
                && self.regs[(PLA | 0xC000) as usize..][..6] == ADDRESS
                && self.two(PLA | 0xC016) == 1522
                && self.byte(0xD406) == 0
        }
        /// `frames` as it sends them: gathered until the next might not fit.
        fn gather(&self, frames: &[Vec<u8>]) -> Vec<Vec<u8>> {
            let full = match family(self.version).unwrap() {
                // It knows no end of its own but its queue's.
                F8152 => 14_000,
                F8153 => self.two(0xD42E) as usize * 4,
                _ => self.two(0xD42E) as usize * 8,
            };
            let mut all = vec![vec![]];
            for f in frames {
                if all.last().unwrap().len() > full {
                    all.push(vec![]);
                }
                let b = all.last_mut().unwrap();
                b.resize(b.len().next_multiple_of(8), 0);
                b.extend((f.len() as u32 + 4 | 0xABCD_8000).to_le_bytes());
                b.extend([0x5A; 20]);
                b.extend(f);
                b.extend([1, 2, 3, 4]);
            }
            all
        }
    }

    impl Wire for Model {
        fn read(&mut self, request: u8, value: u16, index: u16, out: &mut [u8]) -> Option<()> {
            (self.slept <= self.patience).then_some(())?;
            self.left = self.left.checked_sub(1)?;
            self.asked += 1;
            assert!(request == 5 && value % 4 == 0 && matches!(index, 0 | 0x100) && matches!(out.len(), 4 | 8));
            let at = value as u32 | (index as u32) << 8;
            if at >= PLA | 0xB000 && at < PLA | 0xC000 {
                let base = self.two(PLA | 0xE86C);
                let one = |a: u16| match a {
                    0xA400..=0xA43E if !matches!(a, 0xA420..) => self.cable.read((a - 0xA400) / 2),
                    // The PHY is on after a while.
                    0xA420 => if self.busy > 2 || self.phy_off { 0 } else { 3 },
                    _ => self.phy[a as usize / 2],
                };
                let a = base | value & 0xFFF;
                out[..2].copy_from_slice(&one(a).to_le_bytes());
                out[2..].copy_from_slice(&one(a + 2).to_le_bytes());
                self.busy = self.busy.saturating_sub(1);
                return Some(());
            }
            let ready = self.busy == 0;
            if at == PLA | 0xE004 {
                self.busy = self.busy.saturating_sub(1);
                self.set(at, &[if self.busy < 4 { 2 } else { 0 }]);
            }
            if at == OOB & !3 {
                self.busy = self.busy.saturating_sub(1);
                let v = self.byte(OOB) & 0x80 | if ready { 2 } else { 0 };
                self.set(OOB, &[v]);
            }
            if at == LINK {
                let v = if self.up() { 0x12 } else { 0 };
                self.set(LINK, &[v]);
            }
            let n = out.len();
            out.copy_from_slice(&self.regs[at as usize..][..n]);
            Some(())
        }

        fn write(&mut self, request: u8, value: u16, index: u16, data: &[u8]) -> Option<()> {
            self.left = self.left.checked_sub(1)?;
            self.asked += 1;
            let bytes = index as u8;
            let at = value as u32 | (index as u32 & 0x100) << 8;
            assert!(request == 5 && value % 4 == 0 && index < 0x200 && (data.len() == 4 || data.len() == 8 && matches!(bytes, 0x3F | 0xFF)));
            if at >= PLA | 0xB000 && at < PLA | 0xC000 {
                assert!(matches!(bytes, 0x33 | 0xCC));
                let half = (bytes == 0xCC) as usize;
                let a = self.two(PLA | 0xE86C) | value & 0xFFF | 2 * half as u16;
                let v = u16::from_le_bytes([data[2 * half], data[2 * half + 1]]);
                match a {
                    0xA400..0xA420 => self.cable.write((a - 0xA400) / 2, v),
                    _ => self.phy[a as usize / 2] = v,
                }
                return Some(());
            }
            // The address is written only while it is unlocked.
            assert!(at != PLA | 0xC000 || self.byte(LOCK) == 0xC0);
            for (i, v) in data.iter().enumerate() {
                if bytes >> if data.len() == 8 { i } else { i % 4 } & 1 != 0 {
                    self.regs[at as usize + i] = *v;
                }
            }
            if self.byte(PLA_CR) & 0x10 != 0 {
                self.set(PLA_CR, &[0]);
            }
            Some(())
        }

        fn sleep(&mut self, ms: u32) {
            self.slept += ms;
        }
    }

    fn started(m: &mut Model, speed: u32) -> Realtek {
        let v = version(m).unwrap();
        Realtek::start(m, v, speed).unwrap()
    }

    #[test]
    fn starts_and_follows_the_cable() {
        for v in ALL_VERSIONS.into_iter().chain([0x7030, 0x7420]) {
            for speed in [super::super::hub::FULL, HIGH, SUPER] {
                let mut m = Model::new(v);
                let mut a = started(&mut m, speed);
                assert_eq!(a.mac, ADDRESS, "{v:x}");
                assert!(m.slept < 500 && m.asked < 600, "{v:x}: {} ms, {} requests", m.slept, m.asked);
                // What was there and is not its business stays.
                assert_eq!((m.byte(FILTER + 1) | 8, m.two(FIFO_HAND) & 0x3FFF), (0xFF, 0x3FFF), "{v:x}");
                assert_eq!((m.cable.phy[0], m.cable.phy[4] & 0x1E1), (0x1200, 0x1E1));
                let giga = v & 0xFF00 != 0x4C00;
                assert_eq!(m.cable.phy[9], if giga { 0x200 } else { 0 });
                assert_eq!(m.phy[0xA5D4 / 2], if v >= 0x7020 && v != 0x7420 { 0x80 } else { 0 });
                assert_eq!(a.link(&mut m), Some(false));
                m.plug(Some((0x41E1, 0x0800)));
                let n = m.asked;
                assert_eq!(a.link(&mut m), Some(true));
                assert!(m.flows(), "{v:x}");
                // Within the time of one look, 1 ms or less each; looking
                // again asks once.
                assert!(m.asked - n <= 50, "{v:x} {}", m.asked - n);
                let n = m.asked;
                assert_eq!(a.link(&mut m), Some(true));
                assert_eq!(m.asked, n + 1);
                // The older ones forget when the link changes.
                m.plug(None);
                assert_eq!(a.link(&mut m), Some(false));
                m.set(PLA_CR, &[0]);
                if v < 0x7000 {
                    m.set(0xD42E, &[0, 0]);
                    m.set(PLA | 0xC000, &[0; 6]);
                }
                m.plug(Some((0x41E1, 0)));
                assert_eq!(a.link(&mut m), Some(true));
                assert!(m.flows(), "{v:x} again");
            }
        }
    }

    /// Several rings of frames both ways, as each chip gathers them.
    #[test]
    fn frames() {
        let lens = [60, 1514, 61, 1500, 512 - 28, 14, 1514, 1514, 1518, 99, 4096 - 1514 - 56];
        let sent: Vec<Vec<u8>> = (0..500).map(|i| (0..lens[i % 11].min(1518)).map(|j| (i + j) as u8).collect()).collect();
        for v in ALL_VERSIONS {
            let mut m = Model::new(v);
            started(&mut m, HIGH);
            let mut carry = Carry::new();
            let mut got = vec![];
            for (i, t) in m.gather(&sent).iter().enumerate() {
                // Only the 8152 fills more than one of jinxed's buffers.
                assert!(t.len() < BIG || v < 0x5000, "{v:x}: {}", t.len());
                // Nonsense now and then costs only itself.
                if i % 7 == 3 {
                    unwrap(Kind::Realtek, &mut carry, &[0xEE; 40], &mut |_| panic!());
                }
                t.chunks(BIG).for_each(|b| unwrap(Kind::Realtek, &mut carry, b, &mut |f| got.push(f.to_vec())));
                if t.len() % BIG == 0 {
                    unwrap(Kind::Realtek, &mut carry, &[], &mut |_| panic!());
                }
            }
            assert!(got == sent, "{v:x}");
        }
        for f in &sent {
            let mut out = [0xAA; BUF];
            let n = wrap(Kind::Realtek, Layout::PLAIN, 0, 512, f, &mut out).unwrap();
            assert!(n % 512 != 0 && out[8..].starts_with(f));
            assert_eq!(u32::from_le_bytes(out[..4].try_into().unwrap()), (n - 8) as u32 | 0xC000_0000);
            assert_eq!(out[4..8], [0; 4]);
        }
    }

    /// One that falls silent anywhere, is never ready, or has no address is
    /// let go, and does not take long.
    #[test]
    fn broken_ones() {
        for v in ALL_VERSIONS {
            let mut m = Model::new(v);
            started(&mut m, HIGH);
            for left in 0..m.asked - 1 {
                let mut m = Model { left, ..Model::new(v) };
                assert!(Realtek::start(&mut m, v, HIGH).is_none(), "{v:x} {left}");
            }
            let mut m = Model { busy: u32::MAX, ..Model::new(v) };
            let a = Realtek::start(&mut m, v, SUPER);
            assert!(a.is_none(), "{v:x}");
            assert!(m.slept < 3700 && m.asked < 4000, "{v:x} {} {}", m.slept, m.asked);
            // The kernel's limit ends it earlier.
            let mut m = Model { busy: u32::MAX, patience: 1000, ..Model::new(v) };
            assert!(Realtek::start(&mut m, v, SUPER).is_none() && m.slept <= 1020, "{v:x} {}", m.slept);
            let mut m = Model::new(v);
            m.set(PLA | if v == 0x4C00 { 0xC000 } else { 0xD000 }, &[0xFF; 6]);
            assert!(Realtek::start(&mut m, v, HIGH).is_none());
            let mut m = Model::new(v);
            let mut a = started(&mut m, HIGH);
            m.left = 0;
            assert_eq!(a.link(&mut m), None);
        }
        // Those that are left to CDC: RTL8157, 8159, nothing, all ones.
        for v in [0x1030, 0x2020, 0, 0xFFFF] {
            assert_eq!(version(&mut Model::new(v)), None);
        }
        assert_eq!(version(&mut Model { left: 0, ..Model::new(0x5C30) }), None);
    }

    /// A PHY that never says it is on is no reason to give up, nor does it
    /// use up the kernel's second.
    #[test]
    fn a_silent_phy() {
        for v in ALL_VERSIONS {
            let mut m = Model { phy_off: true, patience: 1000, ..Model::new(v) };
            started(&mut m, HIGH);
            assert!(m.slept < 800, "{v:x} {}", m.slept);
        }
    }

    #[test]
    fn left_to_cdc() {
        // It works, or did.
        assert!(!useless(100_000, true, Some(1), Some(1)));
        // Pulled out, or just plugged in without a cable.
        assert!(!useless(100_000, false, None, None) && !useless(12_999, false, Some(10_000), None));
        assert!(useless(13_000, false, Some(10_000), None));
        // Frames go, and none comes.
        assert!(!useless(39_999, false, None, Some(10_000)) && useless(40_000, false, None, Some(10_000)));
        assert!(!useless(0, false, Some(10), Some(10)));
    }

    /// Whatever it sends: only bytes of its transfers come out.
    #[test]
    fn hostile_transfers() {
        let (mut x, mut carry) = (1u32, Carry::new());
        let good = Model::new(0x4C10).gather(&vec![vec![7; 1000]; 12]).remove(0);
        for i in 0..20_000 {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let mut b = good[(x >> 8) as usize % 24 * (i % 2)..][..BIG].to_vec();
            b[(x >> 16) as usize % 2 + 1032 * ((x >> 4) as usize % 4)] = (x >> 24) as u8;
            b.truncate(if i % 3 == 0 { BIG } else { (x >> 12) as usize % BIG });
            let mut n = 0;
            unwrap(Kind::Realtek, &mut carry, &b, &mut |f| n += f.len());
            assert!(n <= b.len() + BUF);
        }
    }
}
