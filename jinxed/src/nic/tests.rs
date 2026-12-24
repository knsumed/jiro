use super::virtq::{self, Layout};
use super::*;

#[test]
fn intel_families() {
    assert_eq!(intel_family(0x100E), Some(Family::E1000), "QEMU's default");
    assert_eq!(intel_family(0x10D3), Some(Family::E1000e), "QEMU's e1000e, the 82574L");
    assert_eq!(intel_family(0x15B8), Some(Family::E1000e), "an I219-V");
    assert_eq!(intel_family(0x10C9), Some(Family::Igb), "QEMU's igb, the 82576");
    assert_eq!(intel_family(0x1539), Some(Family::Igb), "an I211");
    assert_eq!(intel_family(0x15F3), None, "an I225: another driver");
    assert_eq!(intel_family(0), None);
}

#[test]
fn registers_and_eeprom_by_family() {
    assert_eq!(Family::E1000.queues(), (0x2800, 0x3800));
    assert_eq!(Family::E1000e.queues(), (0x2800, 0x3800));
    assert_eq!(Family::Igb.queues(), (0xC000, 0xE000));
    assert_eq!(Family::E1000.eerd(2), 0x201);
    assert_eq!(Family::Igb.eerd(2), 0x9);
    assert_eq!(Family::E1000.eerd_done(0x1234_0010), Some(0x1234));
    assert_eq!(Family::E1000.eerd_done(0x1234_0002), None);
    assert_eq!(Family::E1000e.eerd_done(0x5678_0002), Some(0x5678));
    assert_eq!(Family::E1000e.eerd_done(0x5678_0010), None);
}

#[test]
fn virtqueue_layouts() {
    // QEMU's virtio-net: 256 entries, three pages.
    let l = Layout::new(256).unwrap();
    assert_eq!((l.avail, l.used, l.bytes), (4096, 8192, 12288));
    let l = Layout::new(8).unwrap();
    assert_eq!((l.avail, l.used, l.bytes), (128, 4096, 8192));
    assert_eq!(Layout::new(0), None);
    assert_eq!(Layout::new(100), None, "not a power of two");
    assert_eq!(Layout::new(2048), None, "past the most jinxed takes");
    assert!(Layout::new(virtq::MAX).unwrap().bytes <= 32 * 4096);
}

#[test]
fn virtqueue_entries_wrap() {
    let l = Layout::new(8).unwrap();
    assert_eq!(l.avail_entry(0), 128 + 4);
    assert_eq!(l.avail_entry(9), 128 + 4 + 2);
    assert_eq!(l.used_entry(65535), 4096 + 4 + 8 * 7);
    assert_eq!(l.desc(10), 32);
    assert_eq!((l.avail_idx(), l.used_idx()), (130, 4098));
}

#[test]
fn used_entries_a_device_says_it_has() {
    assert_eq!(virtq::new_used(5, 7, 8), 2);
    assert_eq!(virtq::new_used(65534, 1, 8), 3, "the index wraps");
    assert_eq!(virtq::new_used(0, 500, 8), 8, "not more than a queue");
    assert_eq!(virtq::new_used(3, 3, 8), 0);
}

#[test]
fn realteks_cards() {
    use super::realtek::*;
    assert_eq!(chip(0x8168, 0x15), Some(Chip::R8168));
    assert_eq!(chip(0x8169, 0x10), Some(Chip::R8169));
    assert_eq!((chip(0x8139, 0x10), chip(0x8139, 0x20)), (None, Some(Chip::R8139)));
    assert_eq!(chip(0x8125, 5), None);
    // An 8168E, E-VL, G, H and M, and an 8102E.
    let v = [0x2C10_0000, 0x2C80_0000, 0x4C00_0000, 0x5410_0000, 0xEC00_0000, 0x34A0_0000].map(version);
    assert_eq!(v.map(late), [false, false, true, true, true, false]);
    assert_eq!(v.map(kept), [false, true, true, true, true, false]);
    assert_eq!(rx_len(Chip::R8168, WHOLE | EOR | 64), Some(60));
    assert_eq!(rx_len(Chip::R8168, WHOLE | 1 << 21 | 64), None);
    assert_eq!(rx_len(Chip::R8168, 1 << 29 | 64), None);
    assert_eq!(rx_len(Chip::R8168, WHOLE), None);
}
