//! PS/2 mouse packets: three bytes per move or click, four with a wheel.
//!
//! Byte 0: bit 0 left, 1 right, 2 middle, 3 always 1, 4 x sign, 5 y sign,
//! 6 x overflow, 7 y overflow. Bytes 1 and 2: the low 8 bits of the x and y
//! moves (9-bit two's complement with the sign bits). y grows upwards on the
//! wire; `Packet::dy` grows downwards, like the screen. A wheel mouse
//! (IntelliMouse, ID 3) sends a fourth byte: the wheel's turn, a signed
//! byte, positive towards the user (scrolling down), as `Packet::dz`.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Packet {
    pub dx: i16,
    pub dy: i16,
    /// Wheel clicks, positive down (towards the user).
    pub dz: i8,
    pub left: bool,
    pub right: bool,
    pub middle: bool,
}

#[derive(Default)]
pub struct Decoder {
    bytes: [u8; 4],
    n: usize,
    /// Packets are 4 bytes long (the mouse said ID 3).
    wheel: bool,
}

impl Decoder {
    /// Three-byte packets.
    pub const fn new() -> Decoder {
        Decoder { bytes: [0; 4], n: 0, wheel: false }
    }

    /// Four-byte packets if `wheel`.
    pub const fn with_wheel(wheel: bool) -> Decoder {
        Decoder { bytes: [0; 4], n: 0, wheel }
    }

    pub fn has_wheel(&self) -> bool {
        self.wheel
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
        if self.n < if self.wheel { 4 } else { 3 } {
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
        let dz = if self.wheel { ((z << 4) as i8) >> 4 } else { 0 };
        Some(Packet { dx, dy: -dy, dz, left: flags & 1 != 0, right: flags & 2 != 0, middle: flags & 4 != 0 })
    }
}

#[cfg(test)]
mod tests;
