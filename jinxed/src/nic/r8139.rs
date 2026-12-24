//! The RTL8139 before the 8139C+: no descriptors to receive, but one ring
//! of bytes, where each frame comes after four bytes of status and length.

/// The ring, and how far past its end the card may write the frame that
/// starts before it.
pub const RING: usize = 32 * 1024;
pub const SPILL: usize = 4096;
/// A length that says the frame is still coming.
const COMING: u32 = 0xFFF0;

#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    Wait,
    /// Where the frame is, its length without its CRC, and where the next
    /// one's status is.
    Frame { at: usize, len: usize, next: usize },
    /// The card is lost: it must start again.
    Broken,
}

/// The frame whose status and length, at `at` in the ring, are `head`.
pub fn next(head: u32, at: usize) -> Next {
    let len = (head >> 16) as usize;
    if head >> 16 == COMING {
        return Next::Wait;
    }
    if head & 1 == 0 || !(8..=1522).contains(&len) || at >= RING || at % 4 != 0 {
        return Next::Broken;
    }
    Next::Frame { at: at + 4, len: len - 4, next: (at + 4 + len).next_multiple_of(4) % RING }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_in_the_ring() {
        assert_eq!(next(64 << 16 | 1, 0), Next::Frame { at: 4, len: 60, next: 68 });
        assert_eq!(next(65 << 16 | 0x2001, 68), Next::Frame { at: 72, len: 61, next: 140 });
        let last = RING - 4;
        assert_eq!(next(1518 << 16 | 1, last), Next::Frame { at: RING, len: 1514, next: 1520 });
        assert_eq!(next(0xFFF0 << 16, 0), Next::Wait);
    }

    #[test]
    fn whatever_the_card_says_stays_inside() {
        for head in [0, 64 << 16, 1, 7 << 16 | 1, 1523 << 16 | 1, u32::MAX, 0xFFFF_0001] {
            assert_eq!(next(head, 0), Next::Broken, "{head:x}");
        }
        assert_eq!(next(64 << 16 | 1, RING), Next::Broken);
        assert_eq!(next(64 << 16 | 1, 2), Next::Broken);
        for at in (0..RING).step_by(4) {
            for len in 0..2000 {
                if let Next::Frame { at, len, next } = next(len << 16 | 1, at) {
                    assert!(at + len + 4 <= RING + SPILL && next < RING && next % 4 == 0);
                }
            }
        }
    }
}
