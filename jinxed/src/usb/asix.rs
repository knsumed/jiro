//! ASIX's USB Ethernet adapters, which speak no language of USB's own: the
//! AX88172 and the AX88772 family (100 megabit), the AX88178, AX88179,
//! AX88178A and AX88179A (gigabit).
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
//! Copyright (c) 1997, 1998, 1999, 2000-2003
//!     Bill Paul <wpaul@windriver.com>.  All rights reserved.
//!
//! Redistribution and use in source and binary forms, with or without
//! modification, are permitted provided that the following conditions
//! are met:
//! 1. Redistributions of source code must retain the above copyright
//!    notice, this list of conditions and the following disclaimer.
//! 2. Redistributions in binary form must reproduce the above copyright
//!    notice, this list of conditions and the following disclaimer in the
//!    documentation and/or other materials provided with the distribution.
//! 3. All advertising materials mentioning features or use of this software
//!    must display the following acknowledgement:
//!    This product includes software developed by Bill Paul.
//! 4. Neither the name of the author nor the names of any co-contributors
//!    may be used to endorse or promote products derived from this software
//!    without specific prior written permission.
//!
//! THIS SOFTWARE IS PROVIDED BY Bill Paul AND CONTRIBUTORS ``AS IS'' AND
//! ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
//! IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
//! ARE DISCLAIMED.  IN NO EVENT SHALL Bill Paul OR THE VOICES IN HIS HEAD
//! BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR
//! CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
//! SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
//! INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN
//! CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
//! ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF
//! THE POSSIBILITY OF SUCH DAMAGE.

use super::adapter::{Phy, Wire};
use super::net::{good, Kind};
use crate::net::Mac;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chip {
    /// The first, of USB 2: frames without a header, a PHY beside it.
    Ax172,
    /// As the AX88772, but at a gigabit, with a PHY beside it.
    Ax178,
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
            Chip::Ax172 => Kind::Ecm,
            Chip::Ax178 | Chip::Ax772 | Chip::Ax772b => Kind::Ax772,
            Chip::Ax179 | Chip::Ax179a => Kind::Ax179,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Chip::Ax172 => "USB (AX88172)",
            Chip::Ax178 => "USB (AX88178)",
            _ => self.kind().name(),
        }
    }

    fn gigabit(self) -> bool {
        matches!(self, Chip::Ax178 | Chip::Ax179 | Chip::Ax179a)
    }
}

/// The chip in the device of these numbers, if it is one of ASIX's.
pub fn chip(vendor: u16, product: u16, release: u16) -> Option<Chip> {
    Some(match (vendor, product) {
        // ASIX, Abocom, Acer, Aten, Billionton, Corega, D-Link, Goodway, JVC.
        (0x0B95, 0x1720) | (0x07B8, 0x420A) | (0x1189, 0x0893) | (0x0557, 0x2009) | (0x08DD, 0x90FF) | (0x07AA, 0x0017) | (0x2001, 0x1A00) | (0x1631, 0x6200) | (0x04F1, 0x3008)
        // Linksys, Melco, Netgear, System Talks, Sitecom.
        | (0x077B, 0x2226) | (0x0411, 0x003D) | (0x0846, 0x1040) | (0x086E, 0x1920) | (0x6189, 0x182D) => Chip::Ax172,
        // ASIX, Belkin, I-O Data, Linksys, Logitec, Melco, Planex, Sitecom.
        (0x0B95, 0x1780) | (0x050D, 0x5055) | (0x04BB, 0x0930) | (0x1737, 0x0039) | (0x0789, 0x0102) | (0x0411, 0x006E) | (0x14EA, 0xAB11) | (0x0DF6, 0x061C) => Chip::Ax178,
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
            Kind::Ax179 => a.start_179(w)?,
            _ => a.start_old(w)?,
        }
        good(a.mac)?;
        a.offer(w, chip.gigabit())?;
        Some(a)
    }

    /// The AX88178 has its PHY beside it, switched on by lines that its
    /// EEPROM tells of.
    fn power_178(&self, w: &mut impl Wire) -> Option<()> {
        w.write(0x0D, 0, 0, &[])?;
        let mut b = [0; 2];
        w.read(0x0B, 0x17, 0, &mut b)?;
        w.write(0x0E, 0, 0, &[])?;
        // With nothing written in it: line 0, and Marvell's PHY.
        let (phy, first, led) = if b == [0xFF; 2] { (0, true, 0) } else { (b[0] & 0x7F, b[0] & 0x80 == 0, b[1]) };
        let on = if first { 0x03 } else { 0x0C };
        let lines: &[(u16, u32)] = if led == 1 { &[(0x8C, 40), (0x04, 30), (0x0C, 30)] } else { &[(0x8C, 40), (on | 0x30, 30), (on | 0x10, 300), (on | 0x30, 30)] };
        for &(line, ms) in lines {
            w.write(0x1F, line, 0, &[])?;
            w.sleep(ms);
        }
        if phy == 0x0C {
            // Realtek's RTL8211CL: a setting of its own, on another page.
            self.mii_write(w, 0x1F, 5)?;
            self.mii_write(w, 0x0C, 0)?;
            let v = self.mii_read(w, 1)?;
            self.mii_write(w, 1, v | 0x80)?;
            self.mii_write(w, 0x1F, 0)?;
        }
        for (reset, ms) in [(0, 150), (0x48, 150)] {
            w.write(0x20, reset, 0, &[])?;
            w.sleep(ms);
        }
        w.write(0x22, 0, 0, &[])?;
        w.sleep(10);
        w.write(0x10, 0, 0, &[])
    }

    /// The gaps between frames, as they are.
    fn gaps(&self, w: &mut impl Wire) -> Option<[u8; 3]> {
        let mut gaps = [0; 3];
        w.read(0x11, 0, 0, &mut gaps)?;
        Some(gaps)
    }

    /// All before the AX88179.
    fn start_old(&mut self, w: &mut impl Wire) -> Option<()> {
        // Two PHYs may be there; types 0 and 1 of them are ones it can use.
        let mut ids = [0; 2];
        w.read(0x19, 0, 0, &mut ids)?;
        self.phy = [ids[1], ids[0]].into_iter().find(|id| id >> 5 <= 1).map_or(0, |id| id as u16 & 0x1F);
        if self.chip == Chip::Ax172 {
            w.read(0x17, 0, 0, &mut self.mac)?;
            for (i, gap) in self.gaps(w)?.into_iter().enumerate() {
                w.write(0x12 + i as u8, gap as u16, 0, &[])?;
            }
            // Frames for this card, for all, and for groups.
            return w.write(0x10, 0x8E, 0, &[]);
        }
        if self.chip == Chip::Ax178 { self.power_178(w)? } else { self.power_772(w)? }
        w.read(0x13, 0, 0, &mut self.mac)?;
        if self.chip == Chip::Ax772b && self.mac == [0; 6] {
            for (i, two) in self.mac.chunks_mut(2).enumerate() {
                w.read(0x0B, 4 + i as u16, 0, two)?;
            }
        }
        w.write(0x14, 0, 0, &self.mac)?;
        let gaps = self.gaps(w)?;
        w.write(0x12, u16::from_le_bytes([gaps[0], gaps[1]]), gaps[2] as u16, &[])?;
        // Frames for this card, for all, and for groups; on the B, with the
        // same header before them as the others have.
        w.write(0x10, 0x8A | if self.chip == Chip::Ax772b { 0x100 } else { 0 }, 0, &[])
    }

    fn power_772(&self, w: &mut impl Wire) -> Option<()> {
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
        w.write(0x10, 0, 0, &[])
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
        let Some(agreed) = self.agreed(w, self.chip.gigabit())? else {
            self.medium = None;
            return Some(false);
        };
        // Receive; then the speed, and both ways at once.
        let medium = agreed.full as u16 * 2
            | match (self.chip, agreed.speed) {
                (Chip::Ax172, _) => 0,
                (_, 1000) => 0x10D,
                (Chip::Ax178, 100) => 0x30C,
                (Chip::Ax178, _) => 0x10C,
                (_, 100) => 0x304,
                _ => 0x104,
            };
        if self.medium != Some(medium) {
            if self.chip.kind() == Kind::Ax179 {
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

}

impl Phy for Asix {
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
        /// How the AX88178's PHY is wired.
        wiring: [u8; 2],
        /// Requests it answers before it falls silent.
        left: usize,
        slept: u32,
    }

    impl Model {
        fn new(chip: Chip) -> Model {
            Model { chip, phy: [0; 32], host_has_phy: false, told: vec![], eeprom: [2, 1, 2, 3, 4, 5], wiring: [0x0C, 0], left: 1000, slept: 0 }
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
            let old = self.chip.kind() != Kind::Ax179;
            let answer: Vec<u8> = match (old, request, value) {
                (true, 0x19, _) => vec![0xE0, 0x10],
                (true, 0x17, _) if self.chip == Chip::Ax172 => self.eeprom.to_vec(),
                (true, 0x0B, 0x17) if self.chip == Chip::Ax178 => self.wiring.to_vec(),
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
            let old = self.chip.kind() != Kind::Ax179;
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

    const ALL: [Chip; 6] = [Chip::Ax172, Chip::Ax178, Chip::Ax772, Chip::Ax772b, Chip::Ax179, Chip::Ax179a];

    #[test]
    fn starts_and_follows_the_cable() {
        for chip in ALL {
            let mut m = Model::new(chip);
            let mut a = Asix::start(&mut m, chip).unwrap();
            assert_eq!(a.mac, m.eeprom, "{chip:?}");
            assert_eq!((m.phy[0], m.phy[4], m.host_has_phy), (0x1200, 0x01E1, false));
            assert!(m.slept < 800);
            let filter = match chip {
                Chip::Ax172 => (0x10, 0x8E, 0, vec![]),
                Chip::Ax178 | Chip::Ax772 => (0x10, 0x8A, 0, vec![]),
                Chip::Ax772b => (0x10, 0x18A, 0, vec![]),
                _ => (1, 0x0B, 2, vec![0x8A, 1]),
            };
            assert!(m.told.contains(&filter), "{chip:?}");
            assert_eq!(a.link(&mut m), Some(false));
            // A fast switch; then an old one, at half duplex.
            m.plug(0x01E1, 0x0800);
            assert_eq!(a.link(&mut m), Some(true));
            assert_eq!(m.medium(), if chip == Chip::Ax172 { 2 } else if chip.gigabit() { 0x10F } else { 0x306 });
            let n = m.told.len();
            assert_eq!(a.link(&mut m), Some(true));
            assert!(m.told[n..].iter().all(|t| matches!(t.0, 6 | 10)), "told once");
            m.phy[1] = 0;
            assert_eq!(a.link(&mut m), Some(false));
            m.plug(0x0080, 0);
            assert_eq!(a.link(&mut m), Some(true));
            assert_eq!(m.medium(), match chip {
                Chip::Ax172 => 0,
                Chip::Ax178 => 0x30C,
                _ => 0x304,
            });
        }
    }

    /// The lines that switch the AX88178's PHY on, as its EEPROM says.
    #[test]
    fn wiring_of_the_ax88178() {
        for (wiring, lines) in [
            ([0xFF, 0xFF], &[0x8C, 0x33, 0x13, 0x33][..]),
            ([0x8C, 0], &[0x8C, 0x3C, 0x1C, 0x3C]),
            ([0x01, 1], &[0x8C, 0x04, 0x0C]),
        ] {
            let mut m = Model { wiring, ..Model::new(Chip::Ax178) };
            Asix::start(&mut m, Chip::Ax178).unwrap();
            assert_eq!(m.told.iter().filter(|t| t.0 == 0x1F).map(|t| t.1).collect::<Vec<_>>(), lines);
            assert_eq!(m.told.iter().any(|t| (t.0, t.2) == (8, 0x0C)), wiring[0] == 0x8C, "the RTL8211CL");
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
    fn is_known() {
        assert_eq!(chip(0x0B95, 0x1790, 0x100), Some(Chip::Ax179));
        assert_eq!(chip(0x0B95, 0x1790, 0x200), Some(Chip::Ax179a));
        assert_eq!(chip(0x05AC, 0x1402, 1), Some(Chip::Ax772));
        assert_eq!(chip(0x0B95, 0x1720, 1), Some(Chip::Ax172));
        assert_eq!(chip(0x0B95, 0x1780, 1), Some(Chip::Ax178));
        assert_eq!(chip(0x0B95, 0x7E2C, 1), None);
    }
}
