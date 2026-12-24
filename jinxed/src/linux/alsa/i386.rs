//! `/dev/snd` for i386 programs: the same calls, but a C `long` and a pointer
//! have 4 bytes, so the structures that hold some are smaller and have
//! numbers of their own. Each is a list of parts that go from one shape to
//! the other. Those with times come twice: of 32 bits, and of 64 as musl and
//! newer programs have them.

use super::{io, req};

/// A part of a structure: where it is for i386, where for x86_64, and how
/// many bytes, or `long`s.
enum Part {
    Bytes(usize, usize, usize),
    Longs(usize, usize, usize),
}

use Part::{Bytes, Longs};

pub struct Shape {
    /// The call's i386 number, and the x86_64 one.
    asked: u64,
    pub call: u64,
    parts: &'static [Part],
}

const fn to(asked: u64, call: u64, parts: &'static [Part]) -> Shape {
    Shape { asked, call, parts }
}

const HW: &[Part] = &[Bytes(0, 0, 540)];
const VALUE: &[Part] = &[Bytes(0, 0, 68), Longs(68, 72, 128)];
const XFER: &[Part] = &[Longs(0, 0, 3)];
const ONE: &[Part] = &[Longs(0, 0, 1)];
const STATUS: &[Part] = &[Bytes(0, 0, 4), Longs(4, 8, 4), Longs(20, 40, 5), Bytes(40, 80, 12), Longs(52, 96, 4), Bytes(68, 128, 4)];
const STATUS_64: &[Part] = &[Bytes(0, 0, 4), Bytes(8, 8, 32), Longs(40, 40, 5), Bytes(60, 80, 12), Bytes(72, 96, 36)];
const SYNC: &[Part] = &[Bytes(0, 0, 4), Bytes(4, 8, 4), Longs(12, 16, 3), Bytes(24, 40, 4), Longs(28, 48, 2), Longs(68, 72, 2)];

static SHAPES: [Shape; 19] = [
    to(io(3, b'A', 0x10, 604), req::HW_REFINE, HW),
    to(io(3, b'A', 0x11, 604), req::HW_PARAMS, HW),
    to(io(3, b'A', 0x13, 104), req::SW_PARAMS, &[Bytes(0, 0, 12), Longs(12, 16, 7), Bytes(40, 72, 8)]),
    to(io(2, b'A', 0x20, 108), req::STATUS, STATUS),
    to(io(2, b'A', 0x20, 128), req::STATUS, STATUS_64),
    to(io(3, b'A', 0x24, 108), req::STATUS_EXT, STATUS),
    to(io(3, b'A', 0x24, 128), req::STATUS_EXT, STATUS_64),
    to(io(2, b'A', 0x21, 4), req::DELAY, ONE),
    to(io(3, b'A', 0x23, 132), req::SYNC_PTR, SYNC),
    // As x86_64's but for the last two, which Linux's header meant to pad.
    to(req::SYNC_PTR, req::SYNC_PTR, &[Bytes(0, 0, 72), Longs(72, 72, 2)]),
    to(io(2, b'A', 0x32, 16), req::CHANNEL_INFO, &[Bytes(0, 0, 4), Longs(4, 8, 1), Bytes(8, 16, 8)]),
    to(io(1, b'A', 0x46, 4), req::REWIND, ONE),
    to(io(1, b'A', 0x49, 4), req::FORWARD, ONE),
    to(io(1, b'A', 0x50, 12), req::WRITEI, XFER),
    to(io(2, b'A', 0x51, 12), req::READI, XFER),
    to(io(3, b'U', 0x10, 72), req::ELEM_LIST, &[Bytes(0, 0, 16), Longs(16, 16, 1)]),
    to(io(3, b'U', 0x12, 708), req::ELEM_READ, VALUE),
    to(io(3, b'U', 0x13, 708), req::ELEM_WRITE, VALUE),
    // The same size, but not the same inside.
    to(req::ELEM_INFO, req::ELEM_INFO, &[Bytes(0, 0, 80), Longs(80, 80, 3)]),
];

/// Bytes of the biggest structure, for x86_64.
pub const BIGGEST: usize = 1224;

/// How i386 call `asked` goes over to x86_64's; None if there is nothing to
/// change.
pub fn shape(asked: u64) -> Option<&'static Shape> {
    SHAPES.iter().find(|s| s.asked == asked)
}

impl Shape {
    /// Bytes of the structure, for i386 and for x86_64: the numbers say it.
    pub fn sizes(&self) -> (usize, usize) {
        ((self.asked >> 16 & 0x3FFF) as usize, (self.call >> 16 & 0x3FFF) as usize)
    }

    /// `big`, all zeros, gets what is in `small`.
    pub fn widen(&self, small: &[u8], big: &mut [u8]) {
        for p in self.parts {
            match *p {
                Bytes(a, b, n) => big[b..b + n].copy_from_slice(&small[a..a + n]),
                Longs(a, b, n) => (0..n).for_each(|i| big[b + 8 * i..][..4].copy_from_slice(&small[a + 4 * i..][..4])),
            }
        }
    }

    /// And back: only the low half of each `long`.
    pub fn narrow(&self, big: &[u8], small: &mut [u8]) {
        for p in self.parts {
            match *p {
                Bytes(a, b, n) => small[a..a + n].copy_from_slice(&big[b..b + n]),
                Longs(a, b, n) => (0..n).for_each(|i| small[a + 4 * i..][..4].copy_from_slice(&big[b + 8 * i..][..4])),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_part_is_in_both_and_comes_back() {
        for s in &SHAPES {
            let (small, big) = s.sizes();
            assert!(small <= big && big <= BIGGEST);
            let was: Vec<u8> = (0..small).map(|i| i as u8 | 1).collect();
            let (mut wide, mut back) = (vec![0; big], vec![0; small]);
            s.widen(&was, &mut wide);
            s.narrow(&wide, &mut back);
            // No byte of one is two of the other's, so all that came back is
            // right and only padding did not.
            let count: usize = s.parts.iter().map(|p| match *p { Bytes(_, _, n) => n, Longs(_, _, n) => 4 * n }).sum();
            assert_eq!(back.iter().filter(|b| **b != 0).count(), count, "{:x}", s.asked);
            assert_eq!(wide.iter().filter(|b| **b != 0).count(), count, "{:x}", s.asked);
            assert!(back.iter().zip(&was).all(|(b, w)| *b == 0 || b == w));
        }
        // Numbers strace prints for i386 programs.
        for n in [0xC25C_4110u32, 0xC25C_4111, 0xC068_4113, 0x806C_4120, 0x8080_4120, 0xC084_4123, 0xC088_4123, 0x400C_4150, 0x800C_4151, 0xC048_5510, 0xC2C4_5512] {
            assert!(shape(n as u64).is_some(), "{n:x}");
        }
        assert!(shape(req::PREPARE).is_none() && shape(req::HW_PARAMS).is_none());
    }

    #[test]
    fn a_result_below_zero_and_a_place() {
        let s = shape(0x400C_4150).unwrap();
        let mut wide = [0; 24];
        s.widen(&[0, 0, 0, 0, 0, 0x10, 0, 0xF0, 0xE0, 1, 0, 0], &mut wide);
        assert_eq!((u64::from_le_bytes(wide[8..16].try_into().unwrap()), wide[16], wide[17]), (0xF000_1000, 0xE0, 1));
        wide[..8].copy_from_slice(&(-32i64).to_le_bytes());
        let mut small = [0; 12];
        s.narrow(&wide, &mut small);
        assert_eq!(i32::from_le_bytes(small[..4].try_into().unwrap()), -32);
    }
}
