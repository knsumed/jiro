//! SMSC's (now Microchip's) USB Ethernet chips LAN9500 to LAN9530, of 100
//! megabit, also in hubs with an Ethernet port (LAN9512, LAN9514). How they
//! wrap frames is in `net`. From OpenBSD's if_smsc.c, and FreeBSD's where
//! that asks the PHY:
//!
//! Copyright (c) 2012
//!    Ben Gray <bgray@freebsd.org>.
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
//! THIS SOFTWARE IS PROVIDED BY THE AUTHOR ``AS IS'' AND ANY EXPRESS OR
//! IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES
//! OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED.
//! IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY DIRECT, INDIRECT,
//! INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT
//! NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
//! DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
//! THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
//! (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF
//! THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

use super::adapter::{Agreed, Phy, Wire};
use super::net::good;
use crate::net::Mac;

/// Whether the device of these numbers has one of these chips.
pub fn known(vendor: u16, product: u16) -> bool {
    vendor == 0x0424 && matches!(product, 0x9500 | 0x9505 | 0x9530 | 0x9730 | 0x9900..=0x9909 | 0x9E00 | 0x9E01 | 0x9E08 | 0xEC00)
}

const TX_CFG: u16 = 0x10;
const HW_CFG: u16 = 0x14;
const PM_CTRL: u16 = 0x20;
const AFC_CFG: u16 = 0x2C;
const MAC_CSR: u16 = 0x100;
const ADDR_HIGH: u16 = 0x104;
const ADDR_LOW: u16 = 0x108;
const MII_ADDR: u16 = 0x114;
const MII_DATA: u16 = 0x118;
const FLOW: u16 = 0x11C;
const CHECKSUMS: u16 = 0x130;

/// When its queue is so full that it slows the other end down.
const AFC: u32 = 0x00F8_30A0;

/// An adapter that was started.
pub struct Smsc {
    /// What its MAC was last told: how it listens and sends.
    csr: u32,
    /// What two PHYs agreed on, once its MAC was told.
    agreed: Option<Agreed>,
    pub mac: Mac,
}

fn get(w: &mut impl Wire, at: u16) -> Option<u32> {
    let mut b = [0; 4];
    w.read(0xA1, 0, at, &mut b)?;
    Some(u32::from_le_bytes(b))
}

fn put(w: &mut impl Wire, at: u16, v: u32) -> Option<()> {
    w.write(0xA0, 0, at, &v.to_le_bytes())
}

/// Waits until `bits` are gone: None if they are there `tries` ms.
fn gone(w: &mut impl Wire, at: u16, bits: u32, tries: u32) -> Option<()> {
    for _ in 0..tries {
        if get(w, at)? & bits == 0 {
            return Some(());
        }
        w.sleep(1);
    }
    None
}

impl Smsc {
    /// Starts the chip and its PHY, which then looks for the other end of
    /// the cable: `link` says when it is there.
    pub fn start(w: &mut impl Wire) -> Option<Smsc> {
        // The chip read its address from its EEPROM. One without (as in some
        // boards) has none: it is left alone.
        let (low, high) = (get(w, ADDR_LOW)?, get(w, ADDR_HIGH)?);
        let (l, h) = (low.to_le_bytes(), high.to_le_bytes());
        let mac = good([l[0], l[1], l[2], l[3], h[0], h[1]])?;
        put(w, HW_CFG, 8)?;
        gone(w, HW_CFG, 8, 100)?;
        put(w, PM_CTRL, 0x10)?;
        gone(w, PM_CTRL, 0x10, 100)?;
        w.sleep(40);
        put(w, ADDR_LOW, low)?;
        put(w, ADDR_HIGH, high)?;
        // One frame in a transfer, right after its header; silence while
        // there is none.
        let v = get(w, HW_CFG)? & !0x622 | 0x1000;
        put(w, HW_CFG, v)?;
        put(w, 0x38, 0)?;
        put(w, 0x6C, 0x2000)?;
        // Old events; the lights.
        put(w, 0x08, u32::MAX)?;
        put(w, 0x24, 0x0111_0000)?;
        put(w, FLOW, 0)?;
        put(w, AFC_CFG, AFC | 1)?;
        put(w, 0x120, 0x8100)?;
        // No checksums made or checked.
        let v = get(w, CHECKSUMS)? & !0x1_0001;
        put(w, CHECKSUMS, v)?;
        // Frames for this card, for all, and for groups; then both ways on.
        let csr = get(w, MAC_CSR)? & !0xC_2000 | 0x8_0000 | 0xC;
        put(w, MAC_CSR, csr & !4)?;
        put(w, TX_CFG, 4)?;
        put(w, MAC_CSR, csr)?;
        let a = Smsc { csr, agreed: None, mac };
        a.offer(w, false)?;
        Some(a)
    }

    /// Whether the cable is in, as two PHYs agreed; the MAC is told of what
    /// they agreed on. None if the adapter does not answer.
    pub fn link(&mut self, w: &mut impl Wire) -> Option<bool> {
        let now = self.agreed(w, false)?;
        if let Some(a) = now.filter(|_| now != self.agreed) {
            // It hears itself only where one end sends at a time; there it
            // may also make noise when its queue is full.
            self.csr = self.csr & !0x90_0000 | if a.full { 0x10_0000 } else { 0x80_0000 };
            put(w, MAC_CSR, self.csr)?;
            put(w, FLOW, 0)?;
            put(w, AFC_CFG, AFC | if a.full { 0 } else { 0xF })?;
        }
        self.agreed = now;
        Some(now.is_some())
    }

    /// PHY 1, the chip's own; its register `at` is read or written.
    fn mii(&self, w: &mut impl Wire, at: u16, write: u32) -> Option<()> {
        put(w, MII_ADDR, 1 << 11 | (at as u32) << 6 | write << 1 | 1)?;
        self.free(w)
    }

    /// The way to the PHY is free: that takes far less than 1 ms, and the
    /// cable is looked at twice a second.
    fn free(&self, w: &mut impl Wire) -> Option<()> {
        gone(w, MII_ADDR, 1, 5)
    }
}

impl Phy for Smsc {
    fn mii_read(&self, w: &mut impl Wire, at: u16) -> Option<u16> {
        self.free(w)?;
        self.mii(w, at, 0)?;
        Some(get(w, MII_DATA)? as u16)
    }

    fn mii_write(&self, w: &mut impl Wire, at: u16, v: u16) -> Option<()> {
        self.free(w)?;
        put(w, MII_DATA, v as u32)?;
        self.mii(w, at, 1)
    }
}

#[cfg(test)]
mod tests {
    use super::super::adapter::tests::Cable;
    use super::super::net::{unwrap, wrap, Carry, Kind, Layout, BUF};
    use super::*;
    use std::collections::BTreeMap;

    const LOW: u32 = 0x3322_1102;
    const HIGH: u32 = 0x5544;

    struct Model {
        regs: BTreeMap<u16, u32>,
        cable: Cable,
        left: usize,
        asked: usize,
        slept: u32,
        /// Looks at the way to the PHY until it is free.
        busy: u32,
        looks: u32,
    }

    impl Model {
        fn new() -> Model {
            let regs = [(ADDR_LOW, LOW), (ADDR_HIGH, HIGH), (MAC_CSR, 0x4_2000), (CHECKSUMS, 0x1_0003), (HW_CFG, 0x622)].into();
            Model { regs, cable: Cable::default(), left: 1000, asked: 0, slept: 0, busy: 1, looks: 0 }
        }
        fn flows(&self, half: bool) -> bool {
            self.regs[&MAC_CSR] == 0x8_000C | if half { 0x80_0000 } else { 0x10_0000 }
                && (self.regs[&TX_CFG], self.regs[&HW_CFG] & 0x1622) == (4, 0x1000)
                && (self.regs[&ADDR_LOW], self.regs[&ADDR_HIGH]) == (LOW, HIGH)
                && self.regs[&CHECKSUMS] == 2
        }
    }

    impl Wire for Model {
        fn read(&mut self, request: u8, value: u16, index: u16, out: &mut [u8]) -> Option<()> {
            self.left = self.left.checked_sub(1)?;
            self.asked += 1;
            assert_eq!((request, value, index % 4, out.len()), (0xA1, 0, 0, 4));
            out.copy_from_slice(&self.regs.get(&index).unwrap_or(&0).to_le_bytes());
            // What it was told to do is done by the second look.
            let ends = match index {
                HW_CFG => 8,
                PM_CTRL => 0x10,
                MII_ADDR => {
                    self.looks += 1;
                    (self.looks % self.busy == 0) as u32
                }
                _ => 0,
            };
            if let Some(v) = self.regs.get_mut(&index) {
                *v &= !ends;
            }
            Some(())
        }
        fn write(&mut self, request: u8, value: u16, index: u16, data: &[u8]) -> Option<()> {
            self.left = self.left.checked_sub(1)?;
            self.asked += 1;
            assert_eq!((request, value, index % 4), (0xA0, 0, 0));
            let v = u32::from_le_bytes(data.try_into().unwrap());
            if index == HW_CFG && v & 8 != 0 {
                *self = Model { cable: self.cable.clone(), left: self.left, asked: self.asked, slept: self.slept, ..Model::new() };
                (self.regs.remove(&ADDR_LOW), self.regs.remove(&ADDR_HIGH));
            }
            self.regs.insert(index, v);
            if index == MII_ADDR {
                assert_eq!((v >> 11, v & 1), (1, 1));
                self.looks = 0;
                let at = (v >> 6 & 31) as u16;
                if v & 2 != 0 {
                    self.cable.write(at, self.regs[&MII_DATA] as u16);
                } else {
                    self.regs.insert(MII_DATA, self.cable.read(at) as u32 | 0xABCD_0000);
                }
            }
            Some(())
        }
        fn sleep(&mut self, ms: u32) {
            self.slept += ms;
        }
    }

    #[test]
    fn starts_and_follows_the_cable() {
        let mut m = Model::new();
        let mut a = Smsc::start(&mut m).unwrap();
        assert_eq!(a.mac, [2, 0x11, 0x22, 0x33, 0x44, 0x55]);
        assert!(m.slept < 200);
        assert_eq!(a.link(&mut m), Some(false));
        m.cable.other = Some((0x41E1, 0x3800));
        assert_eq!(a.link(&mut m), Some(true));
        assert!(m.flows(false) && m.regs[&AFC_CFG] & 0xF == 0);
        m.cable.other = None;
        assert_eq!(a.link(&mut m), Some(false));
        m.cable.other = Some((0x0021, 0));
        assert_eq!(a.link(&mut m), Some(true));
        assert!(m.flows(true) && m.regs[&AFC_CFG] & 0xF == 0xF);
        m.left = 0;
        assert_eq!(a.link(&mut m), None);
    }

    /// One that keeps the way to its PHY busy does not hold the PC up.
    #[test]
    fn slow_ones() {
        for busy in 2..200 {
            let mut m = Model::new();
            let mut a = Smsc::start(&mut m).unwrap();
            m.cable.other = Some((0x41E1, 0));
            (m.busy, m.slept) = (busy, 0);
            let up = a.link(&mut m);
            assert!(up.is_none() || busy <= 5, "{busy}");
            assert!(m.slept <= 40, "{busy}: {} ms", m.slept);
        }
    }

    #[test]
    fn broken_ones() {
        let mut m = Model::new();
        Smsc::start(&mut m).unwrap();
        for left in 0..m.asked {
            assert!(Smsc::start(&mut Model { left, ..Model::new() }).is_none(), "{left}");
        }
        // No EEPROM.
        let mut m = Model::new();
        m.regs.insert(ADDR_LOW, u32::MAX);
        assert!(Smsc::start(&mut m).is_none() && m.asked == 2);
    }

    #[test]
    fn frames() {
        let mut carry = Carry::new();
        let mut take = |b: &[u8]| {
            let mut got = vec![];
            unwrap(Kind::Smsc, &mut carry, b, &mut |f| got.push(f.to_vec()));
            got
        };
        for i in 0..200usize {
            let f: Vec<u8> = (0..[60, 1514, 61, 504][i % 4]).map(|j| (i + j) as u8).collect();
            let mut out = [0xAA; BUF];
            let n = wrap(Kind::Smsc, Layout::PLAIN, 0, 512, &f, &mut out).unwrap();
            let len = (n - 8) as u32;
            assert!(n % 512 != 0 && out[8..].starts_with(&f));
            assert_eq!(out[..8], [(len | 0x3000).to_le_bytes(), len.to_le_bytes()].concat());
            let mut b = ((f.len() as u32) << 16 | 0x20).to_le_bytes().to_vec();
            b.extend(&f);
            assert_eq!(take(&b), [f.clone()]);
            // Two in one, the first bad; then cut, and longer than it is.
            b.resize(b.len().next_multiple_of(4), 0);
            let mut two = b.clone();
            two[1] = 0x80;
            two.extend(&b);
            assert_eq!(take(&two), [f]);
            assert!(take(&b[..30]).is_empty() && take(&[0xFF; 40]).is_empty() && take(&[]).is_empty());
        }
    }
}
