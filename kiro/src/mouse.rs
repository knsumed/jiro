//! PS/2 mouse packets: three bytes per move or click.
//!
//! Byte 0: bit 0 left, 1 right, 2 middle, 3 always 1, 4 x sign, 5 y sign,
//! 6 x overflow, 7 y overflow. Bytes 1 and 2: the low 8 bits of the x and y
//! moves (9-bit two's complement with the sign bits). y grows upwards on the
//! wire; `Packet::dy` grows downwards, like the screen.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Packet {
    pub dx: i16,
    pub dy: i16,
    pub left: bool,
    pub right: bool,
    pub middle: bool,
}

#[derive(Default)]
pub struct Decoder {
    bytes: [u8; 3],
    n: usize,
}

impl Decoder {
    pub const fn new() -> Decoder {
        Decoder { bytes: [0; 3], n: 0 }
    }

    /// One byte from the mouse; a packet once three have come. A first
    /// byte without bit 3 is dropped, so after a lost byte the decoder finds
    /// the start of a packet again; so are a late acknowledgement (0xFA)
    /// and a self-test result (0xAA). A packet that overflowed is dropped.
    pub fn feed(&mut self, b: u8) -> Option<Packet> {
        if self.n == 0 && (b & 0x08 == 0 || b == 0xFA || b == 0xAA) {
            return None;
        }
        self.bytes[self.n] = b;
        self.n += 1;
        if self.n < 3 {
            return None;
        }
        self.n = 0;
        let [flags, x, y] = self.bytes;
        if flags & 0xC0 != 0 {
            return None;
        }
        let dx = x as i16 - if flags & 0x10 != 0 { 256 } else { 0 };
        let dy = y as i16 - if flags & 0x20 != 0 { 256 } else { 0 };
        Some(Packet { dx, dy: -dy, left: flags & 1 != 0, right: flags & 2 != 0, middle: flags & 4 != 0 })
    }
}

#[cfg(test)]
mod tests;
