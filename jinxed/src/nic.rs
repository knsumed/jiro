//! Network cards, what does not touch the hardware: which Intel family a
//! card is and where its registers are, Realtek's chips and descriptors, and
//! the virtqueues of virtio-net; the other cards each have a file. And of
//! several cards, the one to use.

pub mod alc;
pub mod bge;
pub mod e1000;
pub mod i8255x;
pub mod jme;
pub mod msk;
pub mod ne2k;
pub mod nfe;
pub mod pcnet;
pub mod r8139;
pub mod r8169;
pub mod tulip;
pub mod vge;
pub mod vmxnet3;
pub mod vr;
pub mod wires;

/// Whether `mac` can be one card's address: not empty, nor a group's.
pub fn is_card(mac: [u8; 6]) -> bool {
    mac != [0; 6] && mac[0] & 1 == 0
}

/// A card that takes frames to send and sends none: how far it was when last
/// looked at, twice a second, and for how many looks.
#[derive(Default)]
pub struct Stall {
    at: usize,
    looks: u8,
}

impl Stall {
    /// Whether it has been `at` the same place for some 5 seconds with frames
    /// `waiting`.
    pub fn stuck(&mut self, waiting: bool, at: usize) -> bool {
        self.looks = if waiting && at == self.at { self.looks + 1 } else { 0 };
        self.at = at;
        if self.looks < 10 {
            return false;
        }
        self.looks = 0;
        true
    }
}

/// Whether a PCI function of that class (its first byte) is a wired network
/// card. NVIDIA's say, on many boards, that they are a bridge.
pub fn is_wired(class: u8, vendor: u16, device: u16) -> bool {
    class == 2 || class == 6 && vendor == 0x10DE && nfe::known(device)
}

/// When the PC's cards are looked at (`link`): twice a second at most, by the
/// clock. The drivers count on it: they time a stall in looks, and leave a
/// card that was reset alone until the next one.
pub struct Looks(u64);

impl Looks {
    const MS: u64 = 500;

    /// The cards were just started, at `now`.
    pub const fn new(now: u64) -> Looks {
        Looks(now + Looks::MS)
    }

    /// Whether it is time.
    pub fn due(&mut self, now: u64) -> bool {
        let due = now >= self.0;
        if due {
            *self = Looks::new(now);
        }
        due
    }
}

/// How often a card was started again: one that keeps going wrong, even after
/// good starts, is given up, as each one stops the PC for a while.
#[derive(Default)]
pub struct Restarts {
    n: u8,
    fine: u8,
}

impl Restarts {
    /// Whether to start it once more: three times, if it did not work for a
    /// minute in between.
    pub fn again(&mut self) -> bool {
        self.fine = 0;
        self.n = (self.n + 1).min(4);
        self.n < 4
    }

    /// It worked, when looked at, twice a second.
    pub fn fine(&mut self) {
        self.fine += 1;
        if self.fine == 120 {
            *self = Restarts::default();
        }
    }
}

/// What a card says of its cable, the worst first; some cannot tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Link {
    Down,
    Unknown,
    Up,
}

impl From<bool> for Link {
    fn from(up: bool) -> Link {
        if up { Link::Up } else { Link::Down }
    }
}

/// Which card to use, of those there and the one in use: what is plugged
/// into USB (the last place) comes first, then the best link: the one in
/// use if it has it, or else the first.
pub fn choose(links: &[Option<Link>], now: Option<usize>) -> Option<usize> {
    let best = links.iter().flatten().max()?;
    let good = |i: &usize| links.get(*i) == Some(&Some(*best));
    let usb = links.len().checked_sub(1).filter(|&i| links[i].is_some());
    usb.or(now.filter(good)).or_else(|| (0..links.len()).find(good))
}

/// As `choose`, with a Wi-Fi card in the last place: used when it is on a
/// network and no other card has a cable, or when it is the only one.
pub fn choose_with_air(links: &[Option<Link>], now: Option<usize>) -> Option<usize> {
    let (air, wired) = links.split_last()?;
    let air = air.map(|l| (l, wired.len()));
    let cable = wired.iter().flatten().any(|l| *l == Link::Up);
    let alone = air.filter(|a| a.0 == Link::Up && !cable);
    alone.map(|a| a.1).or_else(|| choose(wired, now.filter(|n| *n < wired.len()))).or(air.map(|a| a.1))
}

/// Intel gigabit cards: all take the same legacy descriptors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    /// 8254x: QEMU's default card and older PCs.
    E1000,
    /// 82574 and 82583.
    E1000e,
    /// The I217 and I218 in the chipsets of PCs from 2013 on.
    Pch,
    /// The first I219 (chipsets of 2015 to 2017), and those after it.
    PchSpt,
    PchNew,
    /// 82575, 82576, 82580, I350, I210 and I211 (many desktop boards).
    Igb,
    /// I225 and I226, 2.5 gigabit (boards from 2020 on).
    Igc,
}

const E1000_IDS: [u16; 5] = [0x100E, 0x100F, 0x1004, 0x1008, 0x100C];
const E1000E_IDS: [u16; 3] = [0x10D3, 0x10F6, 0x150C]; // 82574L, 82574LA, 82583V
const PCH_IDS: [u16; 8] = [
    0x153A, 0x153B, // I217
    0x155A, 0x1559, 0x15A0, 0x15A1, 0x15A2, 0x15A3, // I218
];
const PCH_SPT_IDS: [u16; 9] = [0x156F, 0x1570, 0x15B7, 0x15B8, 0x15B9, 0x15D6, 0x15D7, 0x15D8, 0x15E3];
const PCH_NEW_IDS: [u16; 27] = [
    0x15BB, 0x15BC, 0x15BD, 0x15BE, 0x0D4E, 0x0D4F, 0x0D4C, 0x0D4D, 0x0D53, 0x0D55, 0x15DF, 0x15E0, 0x15E1, 0x15E2, 0x15F9, 0x15FA, 0x15FB,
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
const IGC_IDS: [u16; 14] = [
    0x15F2, 0x15F3, 0x15F7, 0x15F8, 0x3100, 0x3101, 0x0D9F, 0x5502, // I225, I220 and I221
    0x125B, 0x125C, 0x125D, 0x3102, 0x5503, 0x125E, // I226
];

/// The family of Intel card `device` (vendor 0x8086), if jinxed knows it.
pub fn intel_family(device: u16) -> Option<Family> {
    if E1000_IDS.contains(&device) {
        Some(Family::E1000)
    } else if E1000E_IDS.contains(&device) {
        Some(Family::E1000e)
    } else if PCH_IDS.contains(&device) {
        Some(Family::Pch)
    } else if PCH_SPT_IDS.contains(&device) {
        Some(Family::PchSpt)
    } else if PCH_NEW_IDS.contains(&device) {
        Some(Family::PchNew)
    } else if IGB_IDS.contains(&device) {
        Some(Family::Igb)
    } else if IGC_IDS.contains(&device) {
        Some(Family::Igc)
    } else {
        None
    }
}

impl Family {
    pub fn name(self) -> &'static str {
        match self {
            Family::E1000 => "e1000",
            Family::E1000e | Family::Pch | Family::PchSpt | Family::PchNew => "e1000e",
            Family::Igb => "igb",
            Family::Igc => "igc",
        }
    }

    /// Whether the card is half in the chipset, half a PHY that the
    /// Management Engine uses too.
    pub fn pch(self) -> bool {
        matches!(self, Family::Pch | Family::PchSpt | Family::PchNew)
    }

    /// Whether the card takes the advanced descriptors (82575 and later).
    pub fn advanced(self) -> bool {
        matches!(self, Family::Igb | Family::Igc)
    }

    /// Where the registers of receive queue 0 start (RDBAL; RDBAH, RDLEN,
    /// RDH and RDT follow at +4, +8, +0x10 and +0x18), and of transmit
    /// queue 0. igb has no copies at the old addresses.
    pub fn queues(self) -> (u64, u64) {
        match self {
            Family::Igb | Family::Igc => (0xC000, 0xE000),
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
        /// 2.5 and 5 gigabit: RTL8125 and RTL8126 (also Killer's E3000 and
        /// E5000).
        R8125,
    }

    /// The chip of card `device` (vendor 0x10EC), revision `rev`, if it has
    /// descriptors jinxed knows.
    pub fn chip(device: u16, rev: u8) -> Option<Chip> {
        match device {
            // Older 8139s have none: `r8139`.
            0x8139 if rev >= 0x20 => Some(Chip::R8139),
            0x8167 | 0x8169 => Some(Chip::R8169),
            0x8168 | 0x8161 | 0x8162 | 0x8136 | 0x2502 | 0x2600 => Some(Chip::R8168),
            0x8125 | 0x8126 | 0x3000 | 0x5000 => Some(Chip::R8125),
            _ => None,
        }
    }

    impl Chip {
        pub fn name(self) -> &'static str {
            match self {
                Chip::R8139 => "rtl8139c+",
                Chip::R8169 => "rtl8169",
                Chip::R8168 => "rtl8168",
                Chip::R8125 => "rtl8125",
            }
        }

        /// The register that tells the card there are frames to send, and
        /// what to write in it.
        pub fn poll(self) -> (u64, u8) {
            match self {
                Chip::R8139 => (0xD9, 1 << 6),
                Chip::R8125 => (0x90, 1),
                _ => (0x38, 1 << 6),
            }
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

    /// The first RTL8125, and the RTL8125B, by their version.
    const V8125A: u32 = 0x609;
    const V8125B: u32 = 0x641;

    /// Whether version `v` is a 2.5 or 5 gigabit chip jinxed knows: RTL8125,
    /// 8125B, 8126, 8125BP and 8125D (not the 10 gigabit 8127).
    pub fn fast(v: u32) -> bool {
        matches!(v, 0x608 | V8125A | V8125B | 0x649 | 0x64A | 0x681 | 0x688 | 0x689)
    }

    /// Whether `v` is an RTL8126, of these.
    pub fn newest(v: u32) -> bool {
        matches!(v, 0x649 | 0x64A)
    }

    /// What such a chip has to have in its registers behind `MAC_OCP`
    /// before it starts: the register, the bits cleared, those set. One
    /// queue each way, old descriptors, and how its buffers fill, as
    /// OpenBSD's rge(4) documents them.
    pub fn fast_setup(v: u32) -> [(u16, u16, u16); 22] {
        let d = matches!(v, 0x688 | 0x689);
        [
            // No waking on its own, nor sleep when the cable is out; and no
            // saving power between frames, as in `fast_phy`.
            (0xC0BC, 0xFFFF, 0x00FF),
            (0xD40A, 0x0010, 0),
            (0xD434, 0, if d { 0x0002 } else { 0 }),
            (0xEB62, if v <= V8125A { 0x0006 } else { 0 }, 0),
            (0xE0C0, 0xFFFF, if newest(v) { 0x4000 } else if d { 0x4403 } else { 0x4400 }),
            (0xC0AC, 0, 0x1F80),
            (0xE032, 0x0003, 0),
            (0xC140, 0xFFFF, 0xFFFF),
            (0xC142, 0xFFFF, 0xFFFF),
            (0xEB58, 0x0001, 0),
            (0xE614, 0x0700, if v == V8125B { 0x0200 } else { 0x0300 }),
            (0xE63E, 0x0C30, 0x0020),
            (0xC0B4, 0, 0x000C),
            (0xEB6A, 0x00FF, 0x0033),
            (0xEB50, 0x03E0, 0x0040),
            (0xE056, 0x00F0, 0),
            (0xE040, 0x1003, 0),
            (0xEA1C, if newest(v) { 0x0307 } else { 0x0007 }, 0x0001),
            (0xE052, 0x0089, 0x0060),
            (0xD430, 0x0FFF, 0x045F),
            (0xE080, 0x0002, 0),
            (0xE098, 0xFFFF, 0xC302),
        ]
    }

    /// And in its PHY's: every speed offered (10 and 100 megabit with
    /// pauses, 1, 2.5 and on an RTL8126 5 gigabit), and no sleep between
    /// frames.
    pub fn fast_phy(v: u32) -> [(u16, u16, u16); 7] {
        let five = if newest(v) { 1 << 8 } else { 0 };
        [
            (0xA408, 0, 0x0DE0),
            (0xA412, 0, 0x0200),
            (0xA5D4, 0, 1 << 7 | five),
            (0xA5D0, 0x0006, 0),
            (0xA6D4, if newest(v) { 0x0003 } else { 0x0001 }, 0),
            (0xA428, 0x0080, 0),
            (0xA4A2, 0x0200, 0),
        ]
    }

    /// Its RX_CONFIG: frames for this card, for all and for
    /// groups (IPv6), bursts of any length, eight descriptors fetched at a time.
    pub fn fast_rx(v: u32) -> u32 {
        8 << 27 | 7 << 8 | 1 << 3 | 1 << 2 | 1 << 1 | if v <= V8125A { 0 } else { 1 << 11 }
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
/// The features jinxed takes from virtio-net: it says its MAC address, and
/// whether its link is up.
pub const VIRTIO_NET_F_MAC: u32 = 1 << 5;
pub const VIRTIO_NET_F_STATUS: u32 = 1 << 16;

#[cfg(test)]
mod tests;
