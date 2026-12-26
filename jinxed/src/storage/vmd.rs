//! Intel VMD ("Volume Management Device"): a PCI bus of its own inside a PCI
//! device, where laptops since about 2020 hide their NVMe disks when the
//! firmware is set to "RST" or "Intel RAID". Its first BAR is the
//! configuration space of that bus, its second the addresses for what is on
//! it. Which chips have one, and how the first bus is numbered, is from
//! FreeBSD's vmd.c:
//!
//! Copyright (c) 2021 Alexander Motin <mav@FreeBSD.org>
//! Copyright 2019 Cisco Systems, Inc.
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

use super::SECTOR;

/// Xeons; Ice Lake and later Xeons; Alder, Rocket, Meteor, Tiger, Raptor and
/// Arrow Lake.
const CHIPS: [u16; 8] = [0x201D, 0x28C0, 0x467F, 0x4C3D, 0x7D0B, 0x9A0B, 0xA77F, 0xAD0B];

pub fn is((vendor, device): (u16, u16)) -> bool {
    vendor == 0x8086 && CHIPS.contains(&device)
}

/// The number of the bus the first BAR begins with, from the device's
/// registers 0x40 and 0x44. None: one nobody knows.
pub fn first_bus(device: u16, cap: u32, config: u32) -> Option<u8> {
    // The oldest is not told.
    if device == 0x201D || cap & 1 == 0 {
        return Some(0);
    }
    [Some(0), Some(128), Some(224), None][(config >> 8 & 3) as usize]
}

/// Bus (0: VMD's first), slot, function.
pub type Place = (u8, u8, u8);

/// The configuration space behind the first BAR.
pub trait Config {
    fn read(&mut self, at: Place, offset: u8) -> u32;
    fn write(&mut self, at: Place, offset: u8, v: u32);
}

const MIB: u64 = 1 << 20;
/// What the registers of one bus take in the first BAR.
pub const BUS: u64 = MIB;

/// Gives everything on the bus its number and its addresses, out of the
/// `window` (where, how much) of the second BAR; `found` gets each function,
/// bridges first. The firmware's own are not kept: some leave none, and all
/// that is known of them is that they were enough to start from.
///
/// shortcut: bridges behind the first ones (disks in a Thunderbolt box or on a
/// switch) are not followed; do so when a PC has them behind a VMD.
pub fn set_up(c: &mut impl Config, first: u8, buses: u8, window: (u64, u64), mut found: impl FnMut(Place)) {
    let (mut next, end) = (window.0, window.0.saturating_add(window.1));
    let mut bus = 0;
    for slot in 0..32 {
        for func in functions(c, 0, slot) {
            let at = (0, slot, func);
            if kind(c, at) != 1 {
                if device(c, at, &mut next, end) {
                    found(at);
                }
                continue;
            }
            let command = c.read(at, 4) & 0xFFFF;
            c.write(at, 4, command & !0b111);
            if bus as u32 + 1 >= buses as u32 {
                continue;
            }
            bus += 1;
            let number = (first + bus) as u32;
            let latency = c.read(at, 0x18) & 0xFF00_0000;
            c.write(at, 0x18, latency | number << 16 | number << 8 | first as u32);
            found(at);
            // What a bridge lets through begins and ends at whole MiBs.
            let Some(from) = next.checked_next_multiple_of(MIB) else { continue };
            let mut to = from;
            for func in functions(c, bus, 0) {
                if device(c, (bus, 0, func), &mut to, end) {
                    found((bus, 0, func));
                }
            }
            let limit = to.next_multiple_of(MIB);
            let none = 0x0000_FFF0;
            let mut range = none;
            if to > from && limit <= end {
                range = (limit - MIB) as u32 & 0xFFF0_0000 | (from >> 16) as u32 & 0xFFF0;
                next = limit;
            }
            // Below 4 GiB through the plain window; above it only the
            // "prefetchable" one reaches, and takes any memory.
            let low = limit <= 1 << 32;
            c.write(at, 0x20, if low { range } else { none });
            c.write(at, 0x24, if low { none } else { range });
            c.write(at, 0x28, if low { 0 } else { (from >> 32) as u32 });
            c.write(at, 0x2C, if low { 0 } else { ((limit - MIB) >> 32) as u32 });
            c.write(at, 4, command & !1 | 0b110);
        }
    }
}

/// 0: a device, 1: a bridge.
fn kind(c: &mut impl Config, at: Place) -> u32 {
    c.read(at, 0x0C) >> 16 & 0x7F
}

/// Addresses for `at`, if it is a device. A bridge has other registers where
/// a device has its BARs: it is only shut.
fn device(c: &mut impl Config, at: Place, next: &mut u64, end: u64) -> bool {
    let is = kind(c, at) == 0;
    if is {
        addresses(c, at, next, end);
    } else {
        let command = c.read(at, 4) & 0xFFFF;
        c.write(at, 4, command & !0b111);
    }
    is
}

fn functions(c: &mut impl Config, bus: u8, slot: u8) -> impl Iterator<Item = u8> {
    let mut there = 0u8;
    if c.read((bus, slot, 0), 0) as u16 != 0xFFFF {
        let many = c.read((bus, slot, 0), 0x0C) & 0x80_0000 != 0;
        for f in 0..if many { 8 } else { 1 } {
            there |= ((c.read((bus, slot, f), 0) as u16 != 0xFFFF) as u8) << f;
        }
    }
    (0..8).filter(move |f| there >> f & 1 != 0)
}

/// Addresses for the memory BARs of `at`, from `next` on; one that does not
/// fit gets 0, which no driver takes.
fn addresses(c: &mut impl Config, at: Place, next: &mut u64, end: u64) {
    let command = c.read(at, 4) & 0xFFFF;
    c.write(at, 4, command & !0b111);
    let mut offset = 0x10;
    while offset < 0x28 {
        let this = offset;
        offset += 4;
        c.write(at, this, !0);
        let bits = c.read(at, this);
        // I/O ports there are none.
        if bits & 1 != 0 || bits & !0xF == 0 {
            c.write(at, this, 0);
            continue;
        }
        let mut mask = !0 << 32 | (bits & !0xF) as u64;
        let wide = bits & 0b110 == 0b100 && offset < 0x28;
        if wide {
            c.write(at, offset, !0);
            mask = (c.read(at, offset) as u64) << 32 | (bits & !0xF) as u64;
        }
        let size = (!mask).wrapping_add(1);
        let place = next.checked_next_multiple_of(size.max(1)).filter(|p| size != 0 && p.checked_add(size).is_some_and(|e| e <= end && (wide || e <= 1 << 32)));
        c.write(at, this, place.unwrap_or(0) as u32);
        if wide {
            c.write(at, offset, (place.unwrap_or(0) >> 32) as u32);
            offset += 4;
        }
        if let Some(p) = place {
            *next = p + size;
        }
    }
}

/// Whether a disk of `sectors` belongs to an "Intel RAID" (or to an Optane
/// cache): its last block but one says so, whatever the version. One disk of
/// several, or with a cache elsewhere: written to alone, all would be lost.
/// None: `read` cannot read there. As FreeBSD's g_raid's md_intel.c finds
/// them.
pub fn raid_member(sectors: u64, shift: u8, read: impl FnOnce(u64, &mut [u8]) -> bool) -> Option<bool> {
    let mut sector = [0; SECTOR];
    let at = sectors.checked_sub(2 << shift)?;
    read(at, &mut sector).then(|| sector.starts_with(b"Intel Raid ISM Cfg Sig. "))
}

/// The NVMe disks that an Intel SATA controller hides among its own registers
/// when it is set to "RST" (laptops of about 2016 to 2019): where in its
/// last BAR, of `size` bytes, each has its registers, of `REMAPPED` bytes. As
/// FreeBSD's ahci_pci.c finds them.
pub fn remapped(size: u64, r32: impl Fn(u64) -> u32) -> impl Iterator<Item = u64> {
    let there = if size >= 512 << 10 && r32(0xA4) & 1 != 0 { r32(0x800) } else { 0 };
    (0..3).filter(move |i| there >> i & 1 != 0 && r32(0x880 + i * 0x80) == 0x01_08_02).map(|i| 0x4000 + i * REMAPPED)
}

pub const REMAPPED: u64 = 0x4000;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// Registers, and which bits of each can be written.
    #[derive(Default)]
    struct Bus(BTreeMap<(Place, u8), (u32, u32)>);

    impl Bus {
        fn with(mut self, at: Place, regs: &[(u8, u32, u32)]) -> Bus {
            for o in (0..0x40).step_by(4) {
                self.0.insert((at, o), (0, 0));
            }
            for &(o, v, writes) in regs {
                self.0.insert((at, o), (v, writes));
            }
            self
        }
        /// A bridge, with the numbers and windows some firmware left.
        fn port(self, slot: u8, func: u8) -> Bus {
            self.with((0, slot, func), &[(0, 0x9A09_8086, 0), (4, 0x10_0007, 0x7), (0x0C, 0x81_0000, 0), (0x18, 0x0505_05, !0), (0x20, 0xFFF0_0000, !0xF_000F), (0x24, 0x1_FFF1, !0xF_000F), (0x28, 7, !0), (0x2C, 7, !0)])
        }
        /// An NVMe disk: 16 KiB of 64-bit memory, and a port BAR.
        fn disk(self, bus: u8) -> Bus {
            self.with((bus, 0, 0), &[(0, 0xA80A_144D, 0), (4, 0x10_0406, 0x7), (8, 0x0108_0200, 0), (0x10, 4, 0xFFFF_C000), (0x14, 0, !0), (0x18, 1, 0xFFFF_FF00)])
        }
        fn is(&self, at: Place, o: u8) -> u32 {
            self.0[&(at, o)].0
        }
    }

    impl Config for Bus {
        fn read(&mut self, at: Place, offset: u8) -> u32 {
            self.0.get(&(at, offset)).map_or(!0, |r| r.0)
        }
        fn write(&mut self, at: Place, offset: u8, v: u32) {
            if let Some(r) = self.0.get_mut(&(at, offset)) {
                r.0 = r.0 & !r.1 | v & r.1;
            }
        }
    }

    fn all(c: &mut Bus, first: u8, buses: u8, window: (u64, u64)) -> Vec<Place> {
        let mut v = vec![];
        set_up(c, first, buses, window, |at| v.push(at));
        v
    }

    #[test]
    fn two_disks_and_a_sata_controller() {
        let mut c = Bus::default().port(28, 0).disk(1).port(28, 4).disk(2).with((0, 23, 0), &[(0, 0xA0D3_8086, 0), (0x24, 0, 0xFFFF_F000)]);
        assert_eq!(all(&mut c, 224, 32, (0x8000_0000, 32 * MIB)), [(0, 23, 0), (0, 28, 0), (1, 0, 0), (0, 28, 4), (2, 0, 0)]);
        assert_eq!(c.is((0, 23, 0), 0x24), 0x8000_0000);
        // Each disk in the MiB its bridge lets through; the other window shut.
        assert_eq!((c.is((0, 28, 0), 0x18), c.is((0, 28, 0), 0x20), c.is((0, 28, 0), 0x24) & 0xFFF0_FFF0), (0xE1E1E0, 0x8010_8010, 0xFFF0));
        assert_eq!((c.is((1, 0, 0), 0x10), c.is((1, 0, 0), 0x14), c.is((1, 0, 0), 0x18)), (0x8010_0004, 0, 1));
        assert_eq!((c.is((0, 28, 4), 0x18), c.is((0, 28, 4), 0x20), c.is((2, 0, 0), 0x10)), (0xE2E2E0, 0x8020_8020, 0x8020_0004));
        assert_eq!((c.is((0, 28, 0), 4) & 7, c.is((1, 0, 0), 4) & 7), (6, 0));
    }

    #[test]
    fn a_window_above_4_gib_and_one_too_small() {
        let mut c = Bus::default().port(6, 0).disk(1).port(7, 0).disk(2);
        all(&mut c, 0, 32, (0x60_0000_0000, MIB));
        let port = |c: &Bus, o| c.is((0, 6, 0), o);
        assert_eq!((port(&c, 0x20), port(&c, 0x24) & 0xFFF0_FFF0, port(&c, 0x28), port(&c, 0x2C)), (0xFFF0, 0, 0x60, 0x60));
        assert_eq!((c.is((1, 0, 0), 0x10), c.is((1, 0, 0), 0x14)), (4, 0x60));
        assert_eq!((c.is((2, 0, 0), 0x10), c.is((2, 0, 0), 0x14), c.is((0, 7, 0), 0x24) & 0xFFF0_FFF0), (4, 0, 0xFFF0));
        // No bus number left for the second.
        let mut c = Bus::default().port(6, 0).disk(1).port(7, 0).disk(2);
        assert_eq!(all(&mut c, 0, 2, (0x8000_0000, 32 * MIB)), [(0, 6, 0), (1, 0, 0)]);
        for w in [(0, 0), (u64::MAX - 5, 5), (u64::MAX, u64::MAX)] {
            all(&mut Bus::default().port(6, 0).disk(1), 224, 32, w);
        }
    }

    #[test]
    fn a_switch_behind_a_port_is_shut_and_kept() {
        // Its bus numbers and windows are where a device has BARs.
        let mut c = Bus::default().port(6, 0).with((1, 0, 0), &[(0, 0x1578_8086, 0), (4, 0x10_0007, 0x7), (0x0C, 0x1_0000, 0), (0x18, 0x0302_01, !0), (0x20, 0xA000_9000, !0)]);
        assert_eq!(all(&mut c, 0, 32, (0x8000_0000, 32 * MIB)), [(0, 6, 0)]);
        assert_eq!([0x18, 0x20, 4].map(|o| c.is((1, 0, 0), o)), [0x0302_01, 0xA000_9000, 0x10_0000]);
    }

    /// md_intel.c: INTEL_MAGIC, INTEL_VERSION_*, and
    /// "pp->mediasize - (2 * pp->sectorsize)".
    #[test]
    fn members_of_an_intel_raid() {
        for (bytes, block, shift) in [(500_107_862_016u64, 512u64, 0), (4_000_787_030_016, 4096, 3)] {
            let end = bytes - 2 * block;
            for version in ["1.0.00", "1.1.00", "1.2.01", "1.2.06", "1.3.00"] {
                let is = raid_member(bytes / 512, shift, |lba, s| {
                    assert_eq!((lba * 512, s.len()), (end, 512));
                    s[..30].copy_from_slice(format!("Intel Raid ISM Cfg Sig. {version}").as_bytes());
                    true
                });
                assert_eq!(is, Some(true));
            }
            assert_eq!(raid_member(bytes / 512, shift, |_, s| { s[..8].copy_from_slice(b"EFI PART"); true }), Some(false));
            assert_eq!(raid_member(bytes / 512, shift, |_, _| false), None);
        }
        assert_eq!(raid_member(1, 0, |_, _| true), None);
    }

    #[test]
    fn which_and_where() {
        assert!(is((0x8086, 0x9A0B)) && !is((0x8086, 0x09AB)));
        assert_eq!([0, 0x100, 0x200, 0x300].map(|c| first_bus(0x9A0B, 1, c)), [Some(0), Some(128), Some(224), None]);
        assert_eq!((first_bus(0x9A0B, 0, 0x200), first_bus(0x201D, 1, 0x200)), (Some(0), Some(0)));
        let r = |at| match at { 0xA4 => 1, 0x800 => 0b1011, 0x880 => 0x10802, 0x900 => 0x10601, 0x980 => 0x10802, _ => panic!() };
        assert_eq!(remapped(512 << 10, r).collect::<Vec<_>>(), [0x4000]);
        assert_eq!(remapped(2048, r).count(), 0);
    }
}
