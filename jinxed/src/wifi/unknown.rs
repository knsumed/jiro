//! Wi-Fi cards jinxed has no driver for, so that the settings can say which
//! one is there.

/// Who made a card with this PCI vendor number (on USB most have another).
pub fn maker(vendor: u16) -> Option<&'static str> {
    Some(match vendor {
        0x8086 => "Intel",
        0x10EC => "Realtek",
        0x14C3 => "MediaTek",
        0x1814 => "Ralink",
        0x168C => "Atheros",
        0x17CB => "Qualcomm",
        0x14E4 => "Broadcom",
        0x11AB | 0x1B4B => "Marvell",
        _ => return None,
    })
}

/// The maker of the PCI card with these class numbers, if it is a Wi-Fi card:
/// a network card of no kind PCI has a number for, of a maker of such cards.
pub fn pci(class: u8, sub: u8, vendor: u16) -> Option<&'static str> {
    (class == 2 && sub == 0x80 || class == 0x0D).then(|| maker(vendor)).flatten()
}

/// The maker of the Wi-Fi adapter with these USB numbers, for the common
/// ones: on USB nothing else tells what they are.
pub fn usb(vendor: u16, product: u16) -> Option<&'static str> {
    const REALTEK: [u16; 7] = [
        0x8171, 0x8172, 0x8174, 0xB711, 0x8832, 0x885A, 0xB851,
    ];
    match vendor {
        0x148F if matches!(product, 0x2000..=0x8FFF) && super::mt76::usb(vendor, product).is_none() => Some("Ralink"),
        0x0E8D if matches!(product, 0x7610 | 0x7630 | 0x7650 | 0x7663 | 0x7668 | 0x7921 | 0x7922 | 0x7925) => Some("MediaTek"),
        0x0BDA if REALTEK.contains(&product) => Some("Realtek"),
        0x0CF3 if matches!(product, 0x7010 | 0x7015 | 0x9170 | 0x9374 | 0x9377 | 0x9378) => Some("Atheros"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_by_their_numbers() {
        assert_eq!(pci(2, 0x80, 0x8086), Some("Intel"));
        assert_eq!(pci(2, 0, 0x8086), None, "with a cable");
        assert_eq!(usb(0x0BDA, 0x8832), Some("Realtek"));
        assert_eq!(usb(0x0BDA, 0x8153), None, "with a cable");
        assert_eq!(usb(0x0CF3, 0x7010), Some("Atheros"), "AR7010: not driven yet");
        assert_eq!(usb(0x0CF3, 0x9271), None, "that one has a driver");
        assert_eq!(usb(0x148F, 0x5370), Some("Ralink"));
        assert_eq!((usb(0x148F, 0x7601), usb(0x0E8D, 0x7612)), (None, None), "these too");
        assert_eq!(usb(0x0E8D, 0x7610), Some("MediaTek"));
    }
}
