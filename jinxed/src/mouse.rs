//! PS/2 mouse packets: three bytes per move or click, four with a wheel.
//!
//! Byte 0: bit 0 left, 1 right, 2 middle, 3 always 1, 4 x sign, 5 y sign,
//! 6 x overflow, 7 y overflow. Bytes 1 and 2: the low 8 bits of the x and y
//! moves (9-bit two's complement with the sign bits). y grows upwards on the
//! wire; `Packet::dy` grows downwards, like the screen. A wheel mouse
//! (IntelliMouse, ID 3) sends a fourth byte: the wheel's turn, a signed
//! byte, positive towards the user (scrolling down), as `Packet::dz`. One
//! with buttons at the side (ID 4) has the turn in that byte's low 4 bits,
//! and the two buttons in bits 4 and 5.

pub mod alps;
pub mod elantech;
pub mod gestures;
pub mod pad;
pub mod port;
pub mod touchpad;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Packet {
    pub dx: i16,
    pub dy: i16,
    /// Where the pointer is, of the whole screen (0 to 0xFFFF), from a
    /// tablet or a touch screen: no move then.
    pub at: Option<(u16, u16)>,
    /// Wheel clicks, positive down (towards the user).
    pub dz: i8,
    /// The same sideways, positive to the right.
    pub dh: i8,
    /// Fingers scrolled: pixels right and down, of which `dz` and `dh` are
    /// the whole clicks; none once they are lifted.
    pub glide: Option<(i16, i16)>,
    pub left: bool,
    pub right: bool,
    pub middle: bool,
    /// The buttons at the side.
    pub back: bool,
    pub forward: bool,
    /// Three fingers went up a touchpad.
    pub up: bool,
}

impl Packet {
    pub const NOTHING: Packet =
        Packet { dx: 0, dy: 0, at: None, dz: 0, dh: 0, glide: None, left: false, right: false, middle: false, back: false, forward: false, up: false };

    /// The buttons down, one bit each, in the order of the fields.
    pub fn buttons(&self) -> u8 {
        self.left as u8 | (self.right as u8) << 1 | (self.middle as u8) << 2 | (self.back as u8) << 3 | (self.forward as u8) << 4
    }

    pub fn set_buttons(&mut self, b: u8) {
        [self.left, self.right, self.middle, self.back, self.forward] = core::array::from_fn(|i| b & 1 << i != 0);
    }
}

#[derive(Default)]
pub struct Decoder {
    bytes: [u8; 4],
    n: usize,
    /// What the mouse says it is: with a wheel (3, 4), packets are 4 bytes.
    id: u8,
}

impl Decoder {
    pub const fn new(id: u8) -> Decoder {
        Decoder { bytes: [0; 4], n: 0, id }
    }

    pub fn has_wheel(&self) -> bool {
        self.id >= 3
    }

    /// One byte from the mouse; a packet once three (or four) have come.
    /// A first byte without bit 3 is dropped, so after a lost byte the
    /// decoder finds the start of a packet again; so are a late
    /// acknowledgement (0xFA) and a self-test result (0xAA). A packet that
    /// overflowed is dropped.
    pub fn feed(&mut self, b: u8) -> Option<Packet> {
        if self.n == 0 && (b & 0x08 == 0 || b == 0xFA || b == 0xAA) {
            return None;
        }
        self.bytes[self.n] = b;
        self.n += 1;
        if self.n < if self.has_wheel() { 4 } else { 3 } {
            return None;
        }
        self.n = 0;
        let [flags, x, y, z] = self.bytes;
        if flags & 0xC0 != 0 {
            return None;
        }
        let dx = x as i16 - if flags & 0x10 != 0 { 256 } else { 0 };
        let dy = y as i16 - if flags & 0x20 != 0 { 256 } else { 0 };
        // Some mice put buttons 4 and 5 in the high nibble: the wheel is
        // the low 4 bits, sign-extended.
        let dz = if self.has_wheel() { ((z << 4) as i8) >> 4 } else { 0 };
        let mut p = Packet { dx, dy: -dy, dz, ..Packet::default() };
        p.set_buttons(flags & 7 | if self.id == 4 { (z & 0x30) >> 1 } else { 0 });
        Some(p)
    }
}

#[cfg(test)]
mod tests;
