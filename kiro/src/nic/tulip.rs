//! DEC's 21140 and 21143 ("tulip"; also Hyper-V's and Virtual PC's old
//! card): descriptors of four words (status, control and lengths, buffer, a
//! second one) and the setup frame that gives the card its addresses.

/// The vendor and the devices: 21140, 21142 and 21143.
pub fn known(vendor: u16, device: u16) -> bool {
    vendor == 0x1011 && matches!(device, 0x0009 | 0x0019)
}

/// The descriptor is the card's.
pub const OWN: u32 = 1 << 31;
/// In the control word: the last of its ring; a frame, whole; the setup
/// frame.
pub const LAST: u32 = 1 << 25;
pub const WHOLE: u32 = 0b11 << 29;
pub const SETUP: u32 = 1 << 27;
/// The setup frame's bytes.
pub const SETUP_LEN: usize = 192;

/// The setup frame: 16 addresses to receive for, each as three words with
/// two bytes in the low half. The card's own, then the broadcast one.
pub fn setup(mac: [u8; 6]) -> [u32; SETUP_LEN / 4] {
    core::array::from_fn(|i| {
        let a = if i < 3 { mac } else { [0xFF; 6] };
        u16::from_le_bytes([a[i % 3 * 2], a[i % 3 * 2 + 1]]) as u32
    })
}

/// The address in the first words of the EEPROM: at byte 20 as DEC says,
/// or at the start, on cards from before. None if there is none.
pub fn mac(words: &[u16; 13]) -> Option<[u8; 6]> {
    let at = |w: usize| {
        let b = |i: usize| words[w + i / 2].to_le_bytes()[i % 2];
        let a: [u8; 6] = core::array::from_fn(b);
        super::is_card(a).then_some(a)
    };
    at(10).or_else(|| at(0))
}

/// The length of the frame that came, without its CRC; None for a part of
/// one, or a bad one.
pub fn rx_len(status: u32) -> Option<usize> {
    let len = (status >> 16 & 0x3FFF) as usize;
    let whole = status & (OWN | 1 << 15 | 0b11 << 8) == 0b11 << 8;
    (whole && len >= 18).then(|| len - 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setup_frame() {
        let f = setup([0x52, 0x54, 0, 0x12, 0x34, 0x56]);
        assert_eq!(f[..4], [0x5452, 0x1200, 0x5634, 0xFFFF]);
        assert!(f[3..].iter().all(|&w| w == 0xFFFF));
    }

    #[test]
    fn addresses_in_the_eeprom() {
        let mut w = [0; 13];
        assert_eq!(mac(&w), None);
        assert_eq!(mac(&[0xFFFF; 13]), None);
        w[..3].copy_from_slice(&[0x0008, 0x3412, 0x7856]);
        assert_eq!(mac(&w), Some([8, 0, 0x12, 0x34, 0x56, 0x78]));
        w[10..].copy_from_slice(&[0x5452, 0x1200, 0x5634]);
        assert_eq!(mac(&w), Some([0x52, 0x54, 0, 0x12, 0x34, 0x56]));
    }

    #[test]
    fn frames_received() {
        assert_eq!(rx_len(64 << 16 | 0x300), Some(60));
        assert_eq!(rx_len(64 << 16 | 0x100), None);
        assert_eq!(rx_len(64 << 16 | 0x8300), None);
        assert_eq!(rx_len(OWN | 64 << 16 | 0x300), None);
        assert_eq!(rx_len(0x300), None);
        assert_eq!(rx_len(0x3FFF_0300), Some(0x3FFB), "more than a buffer: the driver cuts it");
    }
}
