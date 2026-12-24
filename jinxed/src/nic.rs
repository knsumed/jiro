//! Network cards, what does not touch the hardware: which Intel family a
//! card is and where its registers are, Realtek's chips and descriptors, and
//! the virtqueues of virtio-net.

/// Intel gigabit cards: all take the same legacy descriptors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    /// 8254x: QEMU's default card and older PCs.
    E1000,
    /// 82574, 82583 and the I217, I218 and I219 of PCs from 2013 on.
    E1000e,
    /// 82575, 82576, 82580, I350, I210 and I211 (many desktop boards).
    Igb,
}

const E1000_IDS: [u16; 5] = [0x100E, 0x100F, 0x1004, 0x1008, 0x100C];
const E1000E_IDS: [u16; 47] = [
    0x10D3, 0x10F6, 0x150C, // 82574L, 82574LA, 82583V
    0x153A, 0x153B, // I217
    0x155A, 0x1559, 0x15A0, 0x15A1, 0x15A2, 0x15A3, // I218
    0x156F, 0x1570, 0x15B7, 0x15B8, 0x15B9, 0x15BB, 0x15BC, 0x15BD, 0x15BE, 0x15D6, 0x15D7, 0x15D8, 0x15E3, // I219
    0x0D4E, 0x0D4F, 0x0D4C, 0x0D4D, 0x0D53, 0x0D55, 0x15DF, 0x15E0, 0x15E1, 0x15E2, 0x15F9, 0x15FA, 0x15FB,
    0x15FC, 0x1A1C, 0x1A1D, 0x1A1E, 0x1A1F, 0x0DC5, 0x0DC6, 0x0DC7, 0x0DC8, 0x550A,
];
const IGB_IDS: [u16; 21] = [
    0x10A7, 0x10A9, 0x10D6, // 82575
    0x10C9, 0x10E6, 0x10E7, 0x10E8, 0x1526, 0x150A, 0x1518, 0x150D, // 82576
    0x150E, 0x150F, 0x1510, 0x1511, // 82580
    0x1521, 0x1522, // I350
    0x1533, 0x1536, 0x157B, // I210
    0x1539, // I211
];

/// The family of Intel card `device` (vendor 0x8086), if jinxed knows it.
pub fn intel_family(device: u16) -> Option<Family> {
    if E1000_IDS.contains(&device) {
        Some(Family::E1000)
    } else if E1000E_IDS.contains(&device) {
        Some(Family::E1000e)
    } else if IGB_IDS.contains(&device) {
        Some(Family::Igb)
    } else {
        None
    }
}

impl Family {
    pub fn name(self) -> &'static str {
        match self {
            Family::E1000 => "e1000",
            Family::E1000e => "e1000e",
            Family::Igb => "igb",
        }
    }

    /// Where the registers of receive queue 0 start (RDBAL; RDBAH, RDLEN,
    /// RDH and RDT follow at +4, +8, +0x10 and +0x18), and of transmit
    /// queue 0. igb has no copies at the old addresses.
    pub fn queues(self) -> (u64, u64) {
        match self {
            Family::Igb => (0xC000, 0xE000),
            _ => (0x2800, 0x3800),
        }
    }

    /// What to write in EERD to read EEPROM word `word`.
    pub fn eerd(self, word: u8) -> u32 {
        match self {
            Family::E1000 => 1 | (word as u32) << 8,
            _ => 1 | (word as u32) << 2,
        }
    }

    /// The word EERD holds once the read is done.
    pub fn eerd_done(self, v: u32) -> Option<u16> {
        let done = match self {
            Family::E1000 => 1 << 4,
            _ => 1 << 1,
        };
        (v & done != 0).then_some((v >> 16) as u16)
    }
}

/// Realtek's cards: which are alike, and the bits of a descriptor.
pub mod realtek {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Chip {
        /// The 8139C+ (100 megabit, QEMU's).
        R8139,
        /// On PCI.
        R8169,
        /// On PCI Express: RTL8111, 8168, 8411, and the 810x (100 megabit).
        R8168,
    }

    /// The chip of card `device` (vendor 0x10EC), revision `rev`, if jinxed
    /// knows it.
    pub fn chip(device: u16, rev: u8) -> Option<Chip> {
        match device {
            // Older 8139s have no descriptors.
            0x8139 if rev >= 0x20 => Some(Chip::R8139),
            0x8167 | 0x8169 => Some(Chip::R8169),
            0x8168 | 0x8161 | 0x8162 | 0x8136 | 0x2502 | 0x2600 => Some(Chip::R8168),
            _ => None,
        }
    }

    impl Chip {
        pub fn name(self) -> &'static str {
            match self {
                Chip::R8139 => "rtl8139",
                Chip::R8169 => "rtl8169",
                Chip::R8168 => "rtl8168",
            }
        }

        /// The register that tells the card there are frames to send.
        pub fn poll(self) -> u16 {
            if self == Chip::R8139 { 0xD9 } else { 0x38 }
        }
    }

    /// The version of a chip on PCI Express, from TX_CONFIG.
    pub fn version(tx_config: u32) -> u32 {
        tx_config >> 20 & 0x7CF
    }

    /// Whether version `v` is an 8168G or later: they start another way.
    pub fn late(v: u32) -> bool {
        (0x4C0..0x700).contains(&v)
    }

    /// Whether the firmware may have kept version `v` for Wake-on-LAN: an
    /// 8168E-VL, 8402, 8168F or 8411, and the late ones.
    pub fn kept(v: u32) -> bool {
        matches!(v, 0x2C8 | 0x440 | 0x480..=0x488) || late(v)
    }

    /// The descriptor is the card's; it is the last of its ring; the frame
    /// starts, and ends, in it.
    pub const OWN: u32 = 1 << 31;
    pub const EOR: u32 = 1 << 30;
    pub const WHOLE: u32 = 0b11 << 28;

    /// The length of the frame a receive descriptor says came, without its
    /// CRC; None for a part of one, or a bad one.
    pub fn rx_len(chip: Chip, bits: u32) -> Option<usize> {
        let bad = if chip == Chip::R8139 { 1 << 20 } else { 1 << 21 };
        let len = (bits & 0x1FFF) as usize;
        (bits & WHOLE == WHOLE && bits & bad == 0 && len >= 18).then(|| len - 4)
    }
}

/// A virtqueue in the legacy layout: descriptors, then the ring the driver
/// fills, then (on the next 4 KiB) the ring the device fills.
pub mod virtq {
    pub const ALIGN: u64 = 4096;
    /// Descriptor flags.
    pub const NEXT: u16 = 1;
    pub const WRITE: u16 = 2;
    /// The largest queue the device may ask for that jinxed takes.
    pub const MAX: u16 = 1024;

    /// Offsets of the parts of a queue of `size` entries, and its bytes.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Layout {
        pub size: u16,
        pub avail: u64,
        pub used: u64,
        pub bytes: u64,
    }

    impl Layout {
        /// None for a size of 0, past `MAX`, or not a power of two.
        pub fn new(size: u16) -> Option<Layout> {
            if size == 0 || size > MAX || !size.is_power_of_two() {
                return None;
            }
            let q = size as u64;
            let avail = 16 * q;
            let used = (avail + 2 * (3 + q)).next_multiple_of(ALIGN);
            let bytes = used + (6 + 8 * q).next_multiple_of(ALIGN);
            Some(Layout { size, avail, used, bytes })
        }

        pub fn desc(&self, i: u16) -> u64 {
            16 * (i % self.size) as u64
        }

        /// Where entry `n` of the driver's ring is (n counts on, wrapping).
        pub fn avail_entry(&self, n: u16) -> u64 {
            self.avail + 4 + 2 * (n % self.size) as u64
        }

        pub fn avail_idx(&self) -> u64 {
            self.avail + 2
        }

        pub fn used_idx(&self) -> u64 {
            self.used + 2
        }

        /// Where entry `n` of the device's ring is: its id, then its length.
        pub fn used_entry(&self, n: u16) -> u64 {
            self.used + 4 + 8 * (n % self.size) as u64
        }
    }

    /// The used entries not seen yet, from what the device says its index
    /// is: at most a queue's worth, so a device that says more is not
    /// believed past that.
    pub fn new_used(seen: u16, device: u16, size: u16) -> u16 {
        device.wrapping_sub(seen).min(size)
    }
}

/// The header virtio-net puts before each frame (no merged buffers).
pub const VIRTIO_NET_HDR: usize = 10;
/// The one feature jinxed takes from virtio-net: it says its MAC address.
pub const VIRTIO_NET_F_MAC: u32 = 1 << 5;
/// It says whether there is a link, after its address.
pub const VIRTIO_NET_F_STATUS: u32 = 1 << 16;

#[cfg(test)]
mod tests;
