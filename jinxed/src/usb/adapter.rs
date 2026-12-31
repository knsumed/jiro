//! USB Ethernet adapters that speak their maker's own way: which chip is in
//! one, how it is started, and whether its cable is in. How each wraps its
//! frames is in `net`.

use super::asix::{self, Asix};
use super::moschip::{self, MosChip};
use super::net::Kind;
use super::realtek::{self, Realtek};
use super::smsc::{self, Smsc};
use crate::net::Mac;

/// Endpoint 0 of the adapter: requests of the maker's own.
pub trait Wire {
    fn read(&mut self, request: u8, value: u16, index: u16, out: &mut [u8]) -> Option<()>;
    fn write(&mut self, request: u8, value: u16, index: u16, data: &[u8]) -> Option<()>;
    fn sleep(&mut self, ms: u32);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chip {
    Asix(asix::Chip),
    /// Its version, which it was asked.
    Realtek(u16),
    Smsc,
    MosChip,
}

impl Chip {
    /// The chip in the device of these numbers. Not Realtek's: those are
    /// asked first (`realtek::version`).
    pub fn find(vendor: u16, product: u16, release: u16) -> Option<Chip> {
        if let Some(c) = asix::chip(vendor, product, release) {
            return Some(Chip::Asix(c));
        }
        if smsc::known(vendor, product) {
            return Some(Chip::Smsc);
        }
        moschip::known(vendor, product).then_some(Chip::MosChip)
    }

    pub fn kind(self) -> Kind {
        match self {
            Chip::Asix(c) => c.kind(),
            Chip::Realtek(_) => Kind::Realtek,
            Chip::Smsc => Kind::Smsc,
            Chip::MosChip => Kind::MosChip,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Chip::Asix(c) => c.name(),
            Chip::Realtek(v) => realtek::name(v),
            Chip::Smsc => "USB (LAN95xx)",
            Chip::MosChip => "USB (MCS7830)",
        }
    }
}

/// An adapter that was started.
pub enum Adapter {
    Asix(Asix),
    Realtek(Realtek),
    Smsc(Smsc),
    MosChip(MosChip),
}

impl Adapter {
    /// `speed`: of its bus, as in `hub`.
    pub fn start(w: &mut impl Wire, chip: Chip, speed: u32) -> Option<Adapter> {
        Some(match chip {
            Chip::Asix(c) => Adapter::Asix(Asix::start(w, c)?),
            Chip::Realtek(v) => Adapter::Realtek(Realtek::start(w, v, speed)?),
            Chip::Smsc => Adapter::Smsc(Smsc::start(w)?),
            Chip::MosChip => Adapter::MosChip(MosChip::start(w)?),
        })
    }

    pub fn mac(&self) -> Mac {
        match self {
            Adapter::Asix(a) => a.mac,
            Adapter::Realtek(a) => a.mac,
            Adapter::Smsc(a) => a.mac,
            Adapter::MosChip(a) => a.mac,
        }
    }

    /// Whether the cable is in. None if the adapter does not answer.
    pub fn link(&mut self, w: &mut impl Wire) -> Option<bool> {
        match self {
            Adapter::Asix(a) => a.link(w),
            Adapter::Realtek(a) => a.link(w),
            Adapter::Smsc(a) => a.link(w),
            Adapter::MosChip(a) => a.link(w),
        }
    }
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

// Registers of the PHY that every one has.
const CONTROL: u16 = 0;
const STATUS: u16 = 1;
const OFFER: u16 = 4;
const OTHER: u16 = 5;
const OFFER_GIGA: u16 = 9;
const OTHER_GIGA: u16 = 10;

/// What two PHYs agreed on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Agreed {
    /// Megabits.
    pub speed: u32,
    /// Both ways at once.
    pub full: bool,
}

/// The registers of an adapter's PHY, reached through its chip.
pub trait Phy {
    fn mii_read(&self, w: &mut impl Wire, at: u16) -> Option<u16>;
    fn mii_write(&self, w: &mut impl Wire, at: u16, v: u16) -> Option<()>;

    /// The PHY from nothing, offering all but half duplex at a gigabit.
    fn offer(&self, w: &mut impl Wire, gigabit: bool) -> Option<()> {
        self.mii_write(w, CONTROL, 0x8000)?;
        w.sleep(10);
        self.mii_write(w, OFFER, 0x01E1)?;
        if gigabit {
            self.mii_write(w, OFFER_GIGA, 0x0200)?;
        }
        self.mii_write(w, CONTROL, 0x1200)
    }

    /// Some(None): the cable is out, or they still talk.
    fn agreed(&self, w: &mut impl Wire, gigabit: bool) -> Option<Option<Agreed>> {
        // The first answer is of the past: it holds a loss of the link.
        self.mii_read(w, STATUS)?;
        let status = self.mii_read(w, STATUS)?;
        if status == 0xFFFF || status & 0x24 != 0x24 {
            return Some(None);
        }
        let both = self.mii_read(w, OFFER)? & self.mii_read(w, OTHER)?;
        let giga = gigabit && self.mii_read(w, OFFER_GIGA)? << 2 & self.mii_read(w, OTHER_GIGA)? & 0x800 != 0;
        let (speed, full) = match both {
            _ if giga => (1000, true),
            b if b & 0x100 != 0 => (100, true),
            b if b & 0x80 != 0 => (100, false),
            b => (10, b & 0x40 != 0),
        };
        Some(Some(Agreed { speed, full }))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// The other end of a cable for a model's PHY: it answers when it is
    /// asked to talk.
    #[derive(Clone, Default)]
    pub struct Cable {
        pub phy: [u16; 32],
        /// What the other end offers: up to 100 megabit, and a gigabit.
        pub other: Option<(u16, u16)>,
    }

    impl Cable {
        pub fn read(&self, at: u16) -> u16 {
            let up = self.other.filter(|_| self.phy[0] == 0x1200);
            match (at, up) {
                (1, Some(_)) => 0x796D,
                (1, None) => 0x7949,
                (5, Some(o)) => o.0,
                (10, Some(o)) => o.1,
                (5 | 10, None) => 0,
                _ => self.phy[at as usize],
            }
        }
        pub fn write(&mut self, at: u16, v: u16) {
            self.phy[at as usize] = if at == 0 { v & 0x7FFF } else { v };
        }
    }

    #[test]
    fn has_pipes() {
        let d = [9, 2, 39, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 3, 255, 255, 0, 0, 7, 5, 0x81, 3, 8, 0, 11, 7, 5, 0x82, 2, 0, 2, 0, 7, 5, 3, 2, 0, 2, 0];
        assert_eq!(pipes(&d), Some(((2, 512), (3, 512))));
        for n in 0..d.len() {
            assert_eq!(pipes(&d[..n]), None);
        }
    }

    #[test]
    fn each_is_known() {
        assert_eq!(Chip::find(0x0B95, 0x1790, 0x100), Some(Chip::Asix(asix::Chip::Ax179)));
        assert_eq!(Chip::find(0x0424, 0xEC00, 0x200), Some(Chip::Smsc));
        assert_eq!(Chip::find(0x9710, 0x7830, 0x100), Some(Chip::MosChip));
        // A hub and a card reader of SMSC's, and a serial port of MosChip's.
        for (v, p) in [(0x0424, 0x9514), (0x0424, 0x4060), (0x9710, 0x7720), (0x0BDA, 0x8153)] {
            assert_eq!(Chip::find(v, p, 0x100), None);
        }
        assert!(realtek::known(0x0BDA, 0x8153) && realtek::known(0x17EF, 0x3082));
        // Realtek's Wi-Fi sticks and card readers.
        assert!(!realtek::known(0x0BDA, 0x8179) && !realtek::known(0x0BDA, 0x0129));
    }
}
