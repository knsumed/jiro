//! Bluetooth, from the Core specification and the profiles': what does not
//! touch the hardware. `host` is the whole of it, a state machine that eats
//! the adapter's events and data, and leaves commands and data for it; the
//! driver (`bluetooth.rs` in the bin) carries them.
//!
//! What comes over the radio is hostile. arcane pairs only with a device the
//! user chose, and never lets itself be found; it takes no debug key, no key
//! shorter than 16 bytes, no public key off the curve or equal to its own,
//! and no old PIN; and an input device is heard only once its link is
//! encrypted with a key both have.
//!
//! - `firmware`: what most adapters need before anything else
//! - `hci`: what the adapter is told and says
//! - `l2cap`: the channels of a link, classic and LE
//! - `smp`: pairing over LE; `toolbox`: its functions
//! - `gatt`: the client for keyboards and mice over LE (HOGP), and batteries
//! - `sdp`: what a classic device says it is, and what arcane is
//! - `avdtp`: a stream of sound agreed on; `a2dp` and `sbc`: what is in it
//! - `avrcp`: the buttons and the volume of headphones
//! - `bonds`: the paired devices' file

pub mod a2dp;
pub mod avdtp;
pub mod avrcp;
pub mod bonds;
pub mod firmware;
pub mod gatt;
pub mod hfp;
pub mod hci;
pub mod host;
pub mod l2cap;
pub mod rfcomm;
pub mod sbc;
pub mod sdp;
pub mod smp;
pub mod toolbox;
pub mod voice;

/// The longest report descriptor kept.
pub const DESC_MAX: usize = 1024;

/// How a device is reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Kind {
    /// Basic rate: "classic" Bluetooth.
    #[default]
    Classic,
    /// Low energy, with a public address, or a random one.
    Public,
    Random,
}

/// A device's address, its low byte first as on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Addr {
    pub kind: Kind,
    pub bytes: [u8; 6],
}

impl Addr {
    pub fn is_le(&self) -> bool {
        self.kind != Kind::Classic
    }

    /// It changes from time to time, and only who has the device's identity
    /// key knows whose it is.
    pub fn is_resolvable(&self) -> bool {
        self.kind == Kind::Random && self.bytes[5] >> 6 == 0b01
    }

    /// The device keeps it: public, or random and static.
    pub fn is_identity(&self) -> bool {
        self.kind != Kind::Random || self.bytes[5] >> 6 == 0b11
    }

    /// Its 7 bytes in the pairing functions: the type, then high to low.
    pub fn whole(&self) -> [u8; 7] {
        let b = self.bytes;
        [(self.kind == Kind::Random) as u8, b[5], b[4], b[3], b[2], b[1], b[0]]
    }
}

/// "AA:BB:CC:DD:EE:FF".
impl core::fmt::Display for Addr {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        let b = self.bytes;
        write!(f, "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}", b[5], b[4], b[3], b[2], b[1], b[0])
    }
}

/// What a device is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Class {
    Keyboard,
    Mouse,
    /// An input device that says no more: a gamepad, or a remote.
    #[default]
    Input,
    /// Headphones, speakers.
    Audio,
}

impl Class {
    /// Its name, for the settings and `bluetooth`.
    pub fn name(self) -> &'static str {
        match self {
            Class::Keyboard => lang::key!("keyboard"),
            Class::Mouse => lang::key!("mouse"),
            Class::Input => lang::key!("controller"),
            Class::Audio => lang::key!("audio"),
        }
    }

    /// Nothing it could type is taken: no one has to say that it is the right
    /// one, when it shows no code.
    pub fn is_harmless(self) -> bool {
        matches!(self, Class::Mouse | Class::Audio)
    }
}

/// `N` bytes at `at`, if they are there.
pub(crate) fn bytes<const N: usize>(b: &[u8], at: usize) -> Option<[u8; N]> {
    b.get(at..at.checked_add(N)?)?.try_into().ok()
}

pub(crate) fn le16(b: &[u8], at: usize) -> Option<u16> {
    bytes(b, at).map(u16::from_le_bytes)
}

pub(crate) fn be16(b: &[u8], at: usize) -> Option<u16> {
    bytes(b, at).map(u16::from_be_bytes)
}

/// The same number, its bytes the other way round: the pairing functions
/// are written high byte first, and sent low byte first.
pub(crate) fn turned<const N: usize>(mut b: [u8; N]) -> [u8; N] {
    b.reverse();
    b
}

/// A packet being written, up to `N` bytes.
#[derive(Clone, Copy)]
pub struct Packet<const N: usize> {
    b: [u8; N],
    n: usize,
}

impl<const N: usize> Default for Packet<N> {
    fn default() -> Self {
        Packet { b: [0; N], n: 0 }
    }
}

impl<const N: usize> Packet<N> {
    /// The parts, one after the other. What jinxed writes is made to fit;
    /// what does not is cut.
    pub fn of(parts: &[&[u8]]) -> Packet<N> {
        let mut p = Packet::default();
        parts.iter().for_each(|b| p.put(b));
        p
    }

    pub fn put(&mut self, b: &[u8]) {
        let n = b.len().min(N - self.n);
        self.b[self.n..self.n + n].copy_from_slice(&b[..n]);
        self.n += n;
    }
}

impl<const N: usize> core::ops::Deref for Packet<N> {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.b[..self.n]
    }
}
