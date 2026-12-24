//! NE2000 cards on PCI (Realtek's RTL8029 and its like): a DP8390 with 16 KiB
//! of memory of its own, in pages of 256 bytes: two frames to send, then a
//! ring where each frame that came follows four bytes: status, the page
//! after it, and its length.

const KNOWN: [(u16, u16); 8] = [
    (0x10EC, 0x8029), // Realtek RTL8029
    (0x1050, 0x0940), // Winbond 89C940
    (0x1050, 0x5A5A), // Winbond 89C940F
    (0x11F6, 0x1401), // Compex RL2000
    (0x8E2E, 0x3000), // KTI ET32P2
    (0x4A14, 0x5000), // NetVin NV5000SC
    (0x1106, 0x0926), // VIA 86C926
    (0x10BD, 0x0E34), // SureCom NE34
];

pub fn known(vendor: u16, device: u16) -> bool {
    KNOWN.contains(&(vendor, device))
}

/// The pages: each of the two frames to send, and the ring.
pub const TX: [u8; 2] = [0x40, 0x46];
pub const RX: u8 = 0x4C;
pub const END: u8 = 0x80;

/// The frame at page `page` with header `h`: its length and the page of
/// the next one; None if the header cannot be true.
pub fn next(h: [u8; 4], page: u8) -> Option<(usize, u8)> {
    let [status, next, lo, hi] = h;
    // The four bytes count too.
    let all = u16::from_le_bytes([lo, hi]) as usize;
    let ring = (END - RX) as usize;
    if status & 1 == 0 || !(4 + 14..=4 + 1518).contains(&all) || !(RX..END).contains(&next) || !(RX..END).contains(&page) {
        return None;
    }
    // Where it ends, or a page on: the CRC may have its own.
    let used = (next as usize + ring - page as usize) % ring;
    let pages = all.div_ceil(256);
    (used == pages || used == pages + 1).then_some((all - 4, next))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_in_the_ring() {
        assert_eq!(next([1, 0x4D, 64, 0], 0x4C), Some((60, 0x4D)));
        assert_eq!(next([1, 0x4E, 0, 1], 0x4C), Some((252, 0x4E)), "its CRC is on the next page");
        assert_eq!(next([0x21, 0x4D, 0xEE, 5], 0x7B), Some((1514, 0x4D)), "round the end");
    }

    #[test]
    fn headers_that_cannot_be() {
        for h in [[0, 0x4D, 64, 0], [1, 0x4B, 64, 0], [1, 0x80, 64, 0], [1, 0x4C, 64, 0], [1, 0x50, 64, 0], [1, 0x4D, 17, 0], [1, 0x52, 0xF3, 5], [0xFF; 4]] {
            assert_eq!(next(h, 0x4C), None, "{h:?}");
        }
        assert_eq!(next([1, 0x4D, 64, 0], 0), None);
        // Whatever it says, the ring goes on.
        for n in 0..=255 {
            for page in 0..=255 {
                if let Some((len, to)) = next([1, n, 64, 1], page) {
                    assert!(len <= 1514 && to != page && (RX..END).contains(&to));
                }
            }
        }
    }
}
