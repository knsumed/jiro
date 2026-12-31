//! MosChip's USB Ethernet chips MCS7730, MCS7830 and MCS7832, of 100
//! megabit. How they wrap frames is in `net`. From OpenBSD's if_mos.c:
//!
//! Copyright (c) 2008 Johann Christian Rode <jcrode@gmx.net>
//! Copyright (c) 2005, 2006, 2007 Jonathan Gray <jsg@openbsd.org>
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
//! Copyright (c) 1997, 1998, 1999, 2000-2003
//!    Bill Paul <wpaul@windriver.com>.  All rights reserved.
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
//!    (its registers, if_mosreg.h:)
//!    This product includes software developed by Ravikanth.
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

use super::adapter::{Agreed, Phy, Wire};
use super::net::good;
use crate::net::Mac;

/// Whether the device of these numbers has one of these chips.
pub fn known(vendor: u16, product: u16) -> bool {
    // MosChip; Sitecom.
    matches!((vendor, product), (0x9710, 0x7730 | 0x7830 | 0x7832) | (0x0DF6, 0x0021))
}

const GROUPS: u16 = 0;
const GAPS: u16 = 8;
const PHY_DATA: u16 = 0x0A;
const PHY_CTL: u16 = 0x0C;
const PHY_STATUS: u16 = 0x0D;
const CTL: u16 = 0x0E;
const ADDRESS: u16 = 0x0F;
const DROPPED: u16 = 0x15;
const PAUSE: u16 = 0x16;

/// An adapter that was started.
pub struct MosChip {
    /// What two PHYs agreed on, once its MAC was told.
    agreed: Option<Agreed>,
    pub mac: Mac,
}

fn get(w: &mut impl Wire, at: u16) -> Option<u8> {
    let mut b = [0];
    w.read(0x0E, 0, at, &mut b)?;
    Some(b[0])
}

fn put(w: &mut impl Wire, at: u16, b: &[u8]) -> Option<()> {
    w.write(0x0D, 0, at, b)
}

impl MosChip {
    /// Starts the chip and its PHY, which then looks for the other end of
    /// the cable: `link` says when it is there.
    pub fn start(w: &mut impl Wire) -> Option<MosChip> {
        // Only the third version has this, and it may take a few tries: the
        // others refuse it.
        if get(w, PAUSE).is_some() {
            for _ in 0..3 {
                put(w, PAUSE, &[0])?;
            }
        }
        let mut mac = [0; 6];
        w.read(0x0E, 0, ADDRESS, &mut mac)?;
        let mac = good(mac)?;
        let ctl = get(w, CTL)? & !0x1B;
        put(w, CTL, &[ctl])?;
        let _ = put(w, DROPPED, &[0]);
        w.sleep(1);
        put(w, ADDRESS, &mac)?;
        for at in [GAPS, GAPS + 1] {
            let v = get(w, at)?;
            put(w, at, &[v])?;
        }
        // Groups: all of them, and with them frames for all, which it would
        // leave out else.
        put(w, GROUPS, &[0xFF; 8])?;
        // Awake, both ways on; the speed is what `link` says.
        put(w, CTL, &[ctl & !4 | 0x9A])?;
        let a = MosChip { agreed: None, mac };
        a.offer(w, false)?;
        Some(a)
    }

    /// Whether the cable is in, as two PHYs agreed; the MAC is told of what
    /// they agreed on. None if the adapter does not answer.
    pub fn link(&mut self, w: &mut impl Wire) -> Option<bool> {
        let now = self.agreed(w, false)?;
        if let Some(a) = now.filter(|_| now != self.agreed) {
            // Both ways off while that changes.
            let ctl = get(w, CTL)? & !0x78;
            put(w, CTL, &[ctl])?;
            let _ = put(w, DROPPED, &[0]);
            put(w, CTL, &[ctl | 0x18 | (a.full as u8) << 5 | ((a.speed == 100) as u8) << 6])?;
        }
        self.agreed = now;
        Some(now.is_some())
    }

    /// PHY 1, the chip's own: `what` is done with its register `at`.
    fn mii(&self, w: &mut impl Wire, at: u16, what: u8, v: u16) -> Option<()> {
        put(w, PHY_DATA, &v.to_le_bytes())?;
        put(w, PHY_CTL, &[1 | what])?;
        put(w, PHY_STATUS, &[at as u8 | 0x80])?;
        // Far less than 1 ms, and the cable is looked at twice a second.
        for _ in 0..5 {
            if get(w, PHY_STATUS)? & 0x40 != 0 {
                return Some(());
            }
            w.sleep(1);
        }
        None
    }
}

impl Phy for MosChip {
    fn mii_read(&self, w: &mut impl Wire, at: u16) -> Option<u16> {
        self.mii(w, at, 0x40, 0)?;
        let mut b = [0; 2];
        w.read(0x0E, 0, PHY_DATA, &mut b)?;
        Some(u16::from_le_bytes(b))
    }

    fn mii_write(&self, w: &mut impl Wire, at: u16, v: u16) -> Option<()> {
        self.mii(w, at, 0x20, v)
    }
}

#[cfg(test)]
mod tests {
    use super::super::adapter::tests::Cable;
    use super::super::net::{unwrap, wrap, Carry, Kind, Layout, BUF};
    use super::*;

    const MAC: Mac = [2, 1, 2, 3, 4, 5];

    struct Model {
        regs: [u8; 0x17],
        cable: Cable,
        /// The third version, with two registers more.
        third: bool,
        left: usize,
        asked: usize,
        slept: u32,
        /// It never says that its PHY answered.
        busy: bool,
    }

    impl Model {
        fn new(third: bool) -> Model {
            let mut regs = [0; 0x17];
            regs[ADDRESS as usize..][..6].copy_from_slice(&MAC);
            regs[CTL as usize] = 0x1D;
            (regs[8], regs[9]) = (0x15, 0x0C);
            Model { regs, cable: Cable::default(), third, left: 1000, asked: 0, slept: 0, busy: false }
        }
    }

    impl Wire for Model {
        fn read(&mut self, request: u8, value: u16, index: u16, out: &mut [u8]) -> Option<()> {
            self.left = self.left.checked_sub(1)?;
            self.asked += 1;
            assert_eq!((request, value), (0x0E, 0));
            if index >= DROPPED && !self.third {
                return None;
            }
            out.copy_from_slice(&self.regs[index as usize..][..out.len()]);
            Some(())
        }
        fn write(&mut self, request: u8, value: u16, index: u16, data: &[u8]) -> Option<()> {
            self.left = self.left.checked_sub(1)?;
            self.asked += 1;
            assert_eq!((request, value), (0x0D, 0));
            if index >= DROPPED && !self.third {
                return None;
            }
            self.regs[index as usize..][..data.len()].copy_from_slice(data);
            if index == PHY_STATUS && data[0] & 0x80 != 0 {
                let at = (data[0] & 0x1F) as u16;
                match self.regs[PHY_CTL as usize] {
                    0x21 => self.cable.write(at, u16::from_le_bytes([self.regs[10], self.regs[11]])),
                    0x41 => [self.regs[10], self.regs[11]] = self.cable.read(at).to_le_bytes(),
                    v => panic!("{v:x}"),
                }
                self.regs[PHY_STATUS as usize] = if self.busy { 0x80 } else { 0x40 };
            }
            Some(())
        }
        fn sleep(&mut self, ms: u32) {
            self.slept += ms;
        }
    }

    #[test]
    fn starts_and_follows_the_cable() {
        for third in [false, true] {
            let mut m = Model::new(third);
            let mut a = MosChip::start(&mut m).unwrap();
            assert_eq!((a.mac, m.regs[CTL as usize], &m.regs[..8]), (MAC, 0x9A, &[0xFF; 8][..]));
            assert_eq!(a.link(&mut m), Some(false));
            m.cable.other = Some((0x41E1, 0));
            assert_eq!(a.link(&mut m), Some(true));
            assert_eq!(m.regs[CTL as usize], 0xFA);
            m.cable.other = None;
            assert_eq!(a.link(&mut m), Some(false));
            m.cable.other = Some((0x0021, 0));
            assert_eq!(a.link(&mut m), Some(true));
            assert_eq!(m.regs[CTL as usize], 0x9A);
            (m.busy, m.slept) = (true, 0);
            assert!(a.link(&mut m).is_none() && m.slept <= 5);
            (m.busy, m.left) = (false, 0);
            assert_eq!(a.link(&mut m), None);
        }
    }

    #[test]
    fn broken_ones() {
        let mut m = Model::new(true);
        MosChip::start(&mut m).unwrap();
        for left in (0..m.asked).filter(|n| *n != 6) {
            // The count of lost frames may be refused: that is the seventh.
            assert!(MosChip::start(&mut Model { left, ..Model::new(true) }).is_none(), "{left}");
        }
        let mut m = Model::new(true);
        m.regs[ADDRESS as usize..][..6].fill(0);
        assert!(MosChip::start(&mut m).is_none());
    }

    #[test]
    fn frames() {
        for i in 0..200usize {
            let f: Vec<u8> = (0..[60, 1514, 61, 512][i % 4]).map(|j| (i + j) as u8).collect();
            let mut out = [0xAA; BUF];
            let n = wrap(Kind::MosChip, Layout::PLAIN, 0, 512, &f, &mut out).unwrap();
            assert!(n % 512 != 0 && n - f.len() < 2 && out.starts_with(&f));
            // Good, with a type that looks like a wrong length; then bad.
            for (state, good) in [(0x20, true), (0x22, true), (0x28, false), (0x21, false), (0, false)] {
                let mut b = f.clone();
                b.push(state);
                let mut got = vec![];
                unwrap(Kind::MosChip, &mut Carry::new(), &b, &mut |f| got.push(f.to_vec()));
                assert_eq!(got, if good { vec![f.clone()] } else { vec![] });
            }
            for b in [&[][..], &[0x20], &[0x20; 14]] {
                unwrap(Kind::MosChip, &mut Carry::new(), b, &mut |_| panic!());
            }
        }
    }
}
