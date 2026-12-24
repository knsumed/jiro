//! AMD's PCnet-PCI II and later (Am79C970A to 79C976; VMware's "vlance" and
//! VirtualBox's default for old systems), with 32-bit descriptors: buffer,
//! then the bits and the length as a negative number, then what came.

/// The descriptor is the card's; the frame starts, and ends, in it.
pub const OWN: u32 = 1 << 31;
const ERR: u32 = 1 << 30;
pub const WHOLE: u32 = 0b11 << 24;

/// The length field of a buffer of `len` bytes.
pub fn length(len: usize) -> u32 {
    0xF000 | (len as u32).wrapping_neg() & 0xFFF
}

/// The block the card reads at its start: no special mode, rings of
/// 2^`rx` and 2^`tx` descriptors at `rx_at` and `tx_at`, its address, and
/// every multicast group (IPv6 is found that way).
pub fn init_block(mac: [u8; 6], (rx, rx_at): (u32, u32), (tx, tx_at): (u32, u32)) -> [u32; 7] {
    let [a, b, c, d, e, f] = mac;
    [tx << 28 | rx << 20, u32::from_le_bytes([a, b, c, d]), u32::from_le_bytes([e, f, 0, 0]), !0, !0, rx_at, tx_at]
}

/// The length of the frame that came, without its CRC, from the second and
/// third words of its descriptor; None for a part of one, or a bad one.
pub fn rx_len(bits: u32, count: u32) -> Option<usize> {
    let len = (count & 0xFFF) as usize;
    (bits & (OWN | ERR | WHOLE) == WHOLE && len >= 18).then(|| len - 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_are_negative() {
        assert_eq!(length(2048), 0xF800);
        assert_eq!(length(60), 0xFFC4);
    }

    #[test]
    fn the_first_block() {
        let b = init_block([0x52, 0x54, 0, 0x12, 0x34, 0x56], (8, 0x10_0000), (6, 0x20_0000));
        assert_eq!(b, [0x6080_0000, 0x1200_5452, 0x5634, !0, !0, 0x10_0000, 0x20_0000]);
    }

    #[test]
    fn frames_received() {
        assert_eq!(rx_len(WHOLE | 0xF800, 64), Some(60));
        assert_eq!(rx_len(OWN | WHOLE, 64), None);
        assert_eq!(rx_len(ERR | WHOLE, 64), None);
        assert_eq!(rx_len(1 << 25, 64), None, "its start only");
        assert_eq!(rx_len(WHOLE, 0xF000), None);
        assert_eq!(rx_len(WHOLE, u32::MAX), Some(4091), "more than a buffer: the driver cuts it");
    }
}
