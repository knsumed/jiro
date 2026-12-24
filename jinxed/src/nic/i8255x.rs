//! Intel's 100 megabit cards, 82557 to 82562 ("EtherExpress PRO/100", and
//! in the chipsets of PCs up to 2006). The card follows lists of blocks in
//! memory: commands to do and frames to fill, each with its data after it.

/// Whether jinxed knows card `device` (vendor 0x8086).
pub fn known(device: u16) -> bool {
    matches!(
        device,
        0x1029..=0x1034 | 0x1038..=0x103E | 0x1050..=0x1057 | 0x1059 | 0x105B | 0x1064..=0x106B | 0x1091..=0x1095
            | 0x1209 | 0x1227..=0x1229 | 0x2449 | 0x2459 | 0x245D | 0x27DC
    )
}

/// Bits of a block's first word: done, and it went well; the command; stop
/// after this block (for ever, or until told to go on).
pub const DONE: u32 = 1 << 15;
pub const OK: u32 = 1 << 13;
pub const ADDRESS: u32 = 1 << 16;
pub const CONFIGURE: u32 = 2 << 16;
pub const TRANSMIT: u32 = 4 << 16;
pub const PAUSE: u32 = 1 << 30;
pub const END: u32 = 1 << 31;

/// How the card works: Intel's own defaults, but for frames of its simple
/// kind, no address put in by the card, short frames filled up, full duplex
/// when the PHY says so, and every multicast group (for IPv6).
const CONFIG: [u8; 22] = [
    22, 8, 0, 0, 0, 0, 0x32, 0x07, 0x01, 0, 0x2E, 0, 0x60, 0, 0xF2, 0x48, 0, 0x40, 0xF2, 0x80, 0x3F, 0x0D,
];

/// The same for a card with a PHY on its MII bus or, on the first cards at
/// 10 Mb/s, a plain serial chip there.
pub fn config(phy: bool) -> [u8; 22] {
    let mut c = CONFIG;
    c[8] = phy as u8;
    c
}

/// The length of the frame in a receive block, from its first and fourth
/// words, once it is done; None for a bad one.
pub fn rx_len(status: u32, count: u32) -> Option<usize> {
    // Its two high bits say it is whole, which any frame is in a block of
    // this size, and QEMU does not set them.
    let len = (count & 0x3FFF) as usize;
    (status & (DONE | OK) == DONE | OK && len >= 14).then_some(len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards() {
        assert!([0x1229, 0x1209, 0x2449, 0x1050, 0x27DC].map(known).iter().all(|&k| k));
        assert!([0x100E, 0x10D3, 0, 0x122A].map(known).iter().all(|&k| !k));
    }

    #[test]
    fn plugs() {
        assert_eq!(config(true), CONFIG);
        assert_eq!((config(false)[8], &config(false)[9..]), (0, &CONFIG[9..]));
    }

    #[test]
    fn frames_received() {
        let there = DONE | OK;
        assert_eq!(rx_len(there, 0xC03C), Some(60));
        assert_eq!(rx_len(DONE, 0xC03C), None, "bad");
        assert_eq!(rx_len(0, 0xC03C), None);
        assert_eq!(rx_len(there, 0x3C), Some(60), "as QEMU says it");
        assert_eq!(rx_len(there, 0xC000), None);
        assert_eq!(rx_len(there, u32::MAX), Some(0x3FFF), "more than a buffer: the driver cuts it");
    }
}
