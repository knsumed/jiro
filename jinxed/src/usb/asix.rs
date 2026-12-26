//! ASIX's USB Ethernet adapters, which speak no language of USB's own: the
//! AX88772 family (100 megabit) and AX88179, AX88178A and AX88179A (gigabit).
//! What is asked of their registers, over endpoint 0; how they wrap frames
//! is in `net`. From OpenBSD's if_axe.c and if_axen.c and FreeBSD's
//! if_axge.c:
//!
//! Copyright (c) 2005, 2006, 2007 Jonathan Gray <jsg@openbsd.org>
//! Copyright (c) 2013 Yojiro UO <yuo@openbsd.org>
//!
//! Permission to use, copy, modify, and distribute this software for any
//! purpose with or without fee is hereby granted, provided that the above
//! copyright notice and this permission notice appear in all copies.
//!
//! THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
//! WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
//! MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
//! ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
//! WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
//! ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
//! OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
//!
//! Copyright (c) 2013-2014 Kevin Lo. All rights reserved.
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
//! ARE DISCLAIMED. IN NO EVENT SHALL THE AUTHOR OR CONTRIBUTORS BE LIABLE
//! FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
//! DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
//! OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
//! HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
//! LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
//! OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
//! SUCH DAMAGE.
//!
//! shortcut: the older AX88172 and AX88178 (USB 2, before about 2008) are
//! left out; add them if somebody still has one.

use super::net::{good, Kind};
use crate::net::Mac;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chip {
    Ax772,
    /// Its address may be in its EEPROM only.
    Ax772b,
    Ax179,
    /// The newer AX88179A, AX88772D and later: they can also speak CDC,
    /// which is preferred; asked so, they speak as the AX88179.
    Ax179a,
}

impl Chip {
    pub fn kind(self) -> Kind {
        match self {
            Chip::Ax772 | Chip::Ax772b => Kind::Ax772,
            Chip::Ax179 | Chip::Ax179a => Kind::Ax179,
        }
    }
}

/// The chip in the device of these numbers, if it is one of ASIX's.
pub fn chip(vendor: u16, product: u16, release: u16) -> Option<Chip> {
    Some(match (vendor, product) {
        // ASIX; Apple's USB Ethernet; Linksys, D-Link, MSI, OQO.
        (0x0B95, 0x7720 | 0x772A) | (0x05AC, 0x1402) | (0x13B1, 0x0018) | (0x2001, 0x3C05) | (0x0DB0, 0xA877) | (0x1557, 0x7720) => Chip::Ax772,
        // ASIX, D-Link, Lenovo, Linksys.
        (0x0B95, 0x772B | 0x7E2B) | (0x2001, 0x1A02) | (0x17EF, 0x7203) | (0x066B, 0x20F9) => Chip::Ax772b,
        // ASIX, D-Link, Sitecom, Samsung, Lenovo, Belkin.
        (0x0B95, 0x178A | 0x1790) | (0x2001, 0x4A00) | (0x0DF6, 0x0072) | (0x04E8, 0xA100) | (0x17EF, 0x304B) | (0x050D, 0x0128) => {
            if release >= 0x200 { Chip::Ax179a } else { Chip::Ax179 }
        }
        _ => return None,
    })
}

/// The device's bulk endpoints, in the first interface of `desc`: as in
/// `net::Found`.
pub fn pipes(desc: &[u8]) -> Option<((u8, u32), (u8, u32))> {
    let (mut into, mut out) = (None, None);
    let mut at = 9;
    while let Some(&len) = desc.get(at).filter(|n| **n >= 2) {
        let d = desc.get(at..at + len as usize)?;
        if d[1] == 5 && d.len() >= 7 && d[3] & 3 == 2 && d[2] & 0xF != 0 {
            let e = (d[2] & 0xF, (d[4] as u32 | (d[5] as u32) << 8) & 0x7FF);
            if d[2] & 0x80 != 0 { into = into.or(Some(e)) } else { out = out.or(Some(e)) }
        }
        if let (Some(i), Some(o)) = (into, out) {
            return (i.1 > 0 && o.1 > 0).then_some((i, o));
        }
        at += d.len();
    }
    None
}

/// Endpoint 0 of the adapter: requests of the maker's own.
pub trait Wire {
    fn read(&mut self, request: u8, value: u16, index: u16, out: &mut [u8]) -> Option<()>;
    fn write(&mut self, request: u8, value: u16, index: u16, data: &[u8]) -> Option<()>;
    fn sleep(&mut self, ms: u32);
}

// Registers of the PHY that every one has.
const CONTROL: u16 = 0;
const STATUS: u16 = 1;
const OFFER: u16 = 4;
const OTHER: u16 = 5;
const OFFER_GIGA: u16 = 9;
const OTHER_GIGA: u16 = 10;

/// An adapter that was started.
pub struct Asix {
    chip: Chip,
    phy: u16,
    /// What its MAC was last told of the cable; None: there is none.
    medium: Option<u16>,
    pub mac: Mac,
}

impl Asix {
    /// Starts the chip and its PHY, which then looks for the other end of
    /// the cable: `link` says when it is there.
    pub fn start(w: &mut impl Wire, chip: Chip) -> Option<Asix> {
        let mut a = Asix { chip, phy: 3, medium: None, mac: [0; 6] };
        match chip.kind() {
            Kind::Ax772 => a.start_772(w)?,
            _ => a.start_179(w)?,
        }
        good(a.mac)?;
        // The PHY from nothing, offering all but half duplex at a gigabit.
        a.mii_write(w, CONTROL, 0x8000)?;
        w.sleep(10);
        a.mii_write(w, OFFER, 0x01E1)?;
        if chip.kind() == Kind::Ax179 {
            a.mii_write(w, OFFER_GIGA, 0x0200)?;
        }
        a.mii_write(w, CONTROL, 0x1200)?;
        Some(a)
    }

    fn start_772(&mut self, w: &mut impl Wire) -> Option<()> {
        // Two PHYs may be there; types 0 and 1 of them are ones it can use.
        let mut ids = [0; 2];
        w.read(0x19, 0, 0, &mut ids)?;
        self.phy = [ids[1], ids[0]].into_iter().find(|id| id >> 5 <= 1).map_or(0, |id| id as u16 & 0x1F);
        // GPIO: read the EEPROM again, and power for the PHY.
        w.write(0x1F, if self.chip == Chip::Ax772 { 0xB0 } else { 0x80 }, 0, &[])?;
        w.sleep(40);
        // Its own PHY is number 16.
        let own = self.phy == 0x10;
        w.write(0x22, own as u16, 0, &[])?;
        w.sleep(10);
        let steps: &[(u16, u32)] = if own { &[(0, 60), (0x48, 150), (0x08, 1), (0x28, 150)] } else { &[(0x48, 150)] };
        for &(reset, ms) in steps {
            w.write(0x20, reset, 0, &[])?;
            w.sleep(ms);
        }
        w.write(0x10, 0, 0, &[])?;
        w.read(0x13, 0, 0, &mut self.mac)?;
        if self.chip == Chip::Ax772b && self.mac == [0; 6] {
            for (i, two) in self.mac.chunks_mut(2).enumerate() {
                w.read(0x0B, 4 + i as u16, 0, two)?;
            }
        }
        w.write(0x14, 0, 0, &self.mac)?;
        // The gaps between frames, as they are.
        let mut gaps = [0; 3];
        w.read(0x11, 0, 0, &mut gaps)?;
        w.write(0x12, u16::from_le_bytes([gaps[0], gaps[1]]), gaps[2] as u16, &[])?;
        // Frames for this card, for all, and for groups; on the B, with the
        // same header before them as the others have.
        w.write(0x10, 0x8A | if self.chip == Chip::Ax772b { 0x100 } else { 0 }, 0, &[])
    }

    fn start_179(&mut self, w: &mut impl Wire) -> Option<()> {
        let one = |w: &mut _, at: u16, v: u8| Wire::write(w, 1, at, 1, &[v]);
        let two = |w: &mut _, at: u16, v: u16| Wire::write(w, 1, at, 2, &v.to_le_bytes());
        // Power for the PHY, then its clocks.
        two(w, 0x26, 0)?;
        two(w, 0x26, 0x20)?;
        w.sleep(200);
        one(w, 0x33, 3)?;
        w.sleep(100);
        if self.chip == Chip::Ax179a {
            // Frames wrapped as by the AX88179.
            w.write(8, 0, 1, &[0])?;
        }
        w.read(1, 0x10, 6, &mut self.mac)?;
        w.write(1, 0x10, 6, &self.mac)?;
        // When it asks the other end to pause, and to go on.
        one(w, 0x55, 0x34)?;
        one(w, 0x54, 0x52)?;
        // No checksums made or checked, no waking of the PC.
        one(w, 0x34, 0)?;
        one(w, 0x35, 0)?;
        one(w, 0x24, 0)?;
        // Frames for this card, for all, and for groups, that came whole.
        two(w, 0x0B, 0x18A)
    }

    /// Whether the cable is in, as two PHYs agreed; the MAC is told of what
    /// they agreed on. None if the adapter does not answer.
    pub fn link(&mut self, w: &mut impl Wire) -> Option<bool> {
        // The first answer is of the past: it holds a loss of the link.
        self.mii_read(w, STATUS)?;
        let status = self.mii_read(w, STATUS)?;
        if status == 0xFFFF || status & 0x24 != 0x24 {
            self.medium = None;
            return Some(false);
        }
        let gigabit = self.chip.kind() == Kind::Ax179;
        let mut both = self.mii_read(w, OFFER)? & self.mii_read(w, OTHER)?;
        if gigabit && self.mii_read(w, OFFER_GIGA)? << 2 & self.mii_read(w, OTHER_GIGA)? & 0x800 != 0 {
            both |= 0x8000;
        }
        // Receive; then the speed, and both ways at once.
        let medium = 0x104 | match both {
            b if b & 0x8000 != 0 => 0x0B,
            b if b & 0x100 != 0 => 0x202,
            b if b & 0x80 != 0 => 0x200,
            b if b & 0x40 != 0 => 2,
            _ => 0,
        };
        if self.medium != Some(medium) {
            if gigabit {
                // How long it gathers frames, and how many KiB: then one
                // more frame, and a page is not full.
                let mut bus = [0];
                w.read(1, 2, 1, &mut bus)?;
                let gather = match (medium & 1 != 0, bus[0]) {
                    (true, 4) => [7, 0x4F, 0, 2, 0xFF],
                    (true, 2) => [7, 0x20, 3, 2, 0xFF],
                    (false, 2 | 4) => [7, 0xAE, 7, 2, 0xFF],
                    _ => [7, 0xCC, 0x4C, 2, 8],
                };
                w.write(1, 0x2E, 5, &gather)?;
                w.write(1, 0x22, 2, &medium.to_le_bytes())?;
            } else {
                w.write(0x1B, medium, 0, &[])?;
            }
            self.medium = Some(medium);
        }
        Some(true)
    }

    fn mii_read(&self, w: &mut impl Wire, at: u16) -> Option<u16> {
        let mut v = [0; 2];
        if self.chip.kind() == Kind::Ax179 {
            w.read(2, self.phy, at, &mut v)?;
        } else {
            // The bus of the PHY is the host's, then the chip's again.
            w.write(6, 0, 0, &[])?;
            w.read(7, self.phy, at, &mut v)?;
            w.write(0x0A, 0, 0, &[])?;
        }
        Some(u16::from_le_bytes(v))
    }

    fn mii_write(&self, w: &mut impl Wire, at: u16, v: u16) -> Option<()> {
        if self.chip.kind() == Kind::Ax179 {
            return w.write(2, self.phy, at, &v.to_le_bytes());
        }
        w.write(6, 0, 0, &[])?;
        w.write(8, self.phy, at, &v.to_le_bytes())?;
        w.write(0x0A, 0, 0, &[])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An adapter: its PHY's registers, and what it was told.
    struct Model {
        chip: Chip,
        phy: [u16; 32],
        host_has_phy: bool,
        told: Vec<(u8, u16, u16, Vec<u8>)>,
        eeprom: Mac,
        /// Requests it answers before it falls silent.
        left: usize,
        slept: u32,
    }

    impl Model {
        fn new(chip: Chip) -> Model {
            Model { chip, phy: [0; 32], host_has_phy: false, told: vec![], eeprom: [2, 1, 2, 3, 4, 5], left: 1000, slept: 0 }
        }
        /// The other end of the cable offers `other`.
        fn plug(&mut self, other: u16, giga: u16) {
            (self.phy[1], self.phy[5], self.phy[10]) = (0x7949 | 0x24, other, giga);
        }
        fn medium(&self) -> u16 {
            let t = self.told.iter().rfind(|t| matches!((t.0, t.1), (0x1B, _)) || (t.0, t.1) == (1, 0x22)).unwrap();
            if t.0 == 1 { u16::from_le_bytes([t.3[0], t.3[1]]) } else { t.1 }
        }
    }

    impl Wire for Model {
        fn read(&mut self, request: u8, value: u16, index: u16, out: &mut [u8]) -> Option<()> {
            self.left = self.left.checked_sub(1)?;
            let old = self.chip.kind() == Kind::Ax772;
            let answer: Vec<u8> = match (old, request, value) {
                (true, 0x19, _) => vec![0xE0, 0x10],
                (true, 0x13, _) if self.chip == Chip::Ax772b => vec![0; 6],
                (true, 0x13, _) => self.eeprom.to_vec(),
                (true, 0x0B, 4..=6) => self.eeprom[2 * (value as usize - 4)..][..2].to_vec(),
                (true, 0x11, _) => vec![0x15, 0x0C, 0x12],
                (true, 7, 16) if self.host_has_phy => self.phy[index as usize].to_le_bytes().to_vec(),
                (false, 1, 0x10) => self.eeprom.to_vec(),
                (false, 1, 2) => vec![4],
                (false, 2, 3) => self.phy[index as usize].to_le_bytes().to_vec(),
                r => panic!("read {r:x?}"),
            };
            out.copy_from_slice(&answer);
            Some(())
        }
        fn write(&mut self, request: u8, value: u16, index: u16, data: &[u8]) -> Option<()> {
            self.left = self.left.checked_sub(1)?;
            let old = self.chip.kind() == Kind::Ax772;
            match (old, request) {
                (true, 6) => self.host_has_phy = true,
                (true, 0x0A) => self.host_has_phy = false,
                (true, 8) | (false, 2) => {
                    assert!(value == if old { 16 } else { 3 } && self.host_has_phy == old);
                    self.phy[index as usize] = u16::from_le_bytes([data[0], data[1]]);
                }
                (false, 1) => assert_eq!(index as usize, data.len()),
                _ => {}
            }
            self.told.push((request, value, index, data.to_vec()));
            Some(())
        }
        fn sleep(&mut self, ms: u32) {
            self.slept += ms;
        }
    }

    const ALL: [Chip; 4] = [Chip::Ax772, Chip::Ax772b, Chip::Ax179, Chip::Ax179a];

    #[test]
    fn starts_and_follows_the_cable() {
        for chip in ALL {
            let mut m = Model::new(chip);
            let mut a = Asix::start(&mut m, chip).unwrap();
            assert_eq!(a.mac, m.eeprom, "{chip:?}");
            assert_eq!((m.phy[0], m.phy[4], m.host_has_phy), (0x1200, 0x01E1, false));
            assert!(m.slept < 600);
            let filter = match chip {
                Chip::Ax772 => (0x10, 0x8A, 0, vec![]),
                Chip::Ax772b => (0x10, 0x18A, 0, vec![]),
                _ => (1, 0x0B, 2, vec![0x8A, 1]),
            };
            assert!(m.told.contains(&filter), "{chip:?}");
            assert_eq!(a.link(&mut m), Some(false));
            // A fast switch; then an old one, at half duplex.
            m.plug(0x01E1, 0x0800);
            assert_eq!(a.link(&mut m), Some(true));
            assert_eq!(m.medium(), if chip.kind() == Kind::Ax179 { 0x10F } else { 0x306 });
            let n = m.told.len();
            assert_eq!(a.link(&mut m), Some(true));
            assert!(m.told[n..].iter().all(|t| matches!(t.0, 6 | 10)), "told once");
            m.phy[1] = 0;
            assert_eq!(a.link(&mut m), Some(false));
            m.plug(0x0080, 0);
            assert_eq!(a.link(&mut m), Some(true));
            assert_eq!(m.medium(), 0x304);
        }
    }

    /// One that falls silent anywhere, or has no address, is let go.
    #[test]
    fn broken_ones() {
        for chip in ALL {
            for left in 0..20 {
                let mut m = Model { left, ..Model::new(chip) };
                let a = Asix::start(&mut m, chip);
                assert!(a.is_none() || left > 12, "{chip:?} {left}");
                a.map(|mut a| a.link(&mut m));
            }
            assert!(Asix::start(&mut Model { eeprom: [0xFF; 6], ..Model::new(chip) }, chip).is_none());
        }
    }

    #[test]
    fn is_known_and_has_pipes() {
        assert_eq!(chip(0x0B95, 0x1790, 0x100), Some(Chip::Ax179));
        assert_eq!(chip(0x0B95, 0x1790, 0x200), Some(Chip::Ax179a));
        assert_eq!(chip(0x05AC, 0x1402, 1), Some(Chip::Ax772));
        assert_eq!(chip(0x0B95, 0x1720, 1), None);
        let d = [9, 2, 39, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 3, 255, 255, 0, 0, 7, 5, 0x81, 3, 8, 0, 11, 7, 5, 0x82, 2, 0, 2, 0, 7, 5, 3, 2, 0, 2, 0];
        assert_eq!(pipes(&d), Some(((2, 512), (3, 512))));
        for n in 0..d.len() {
            assert_eq!(pipes(&d[..n]), None);
        }
    }
}
