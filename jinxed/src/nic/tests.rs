use super::virtq::{self, Layout};
use super::*;

/// Zeroed frames for a model of a card, at the start of a page: all in the same 4 GiB,
/// for rings that only have half of an address.
pub fn frames(pages: u64) -> Option<u64> {
    use std::sync::atomic::AtomicUsize;
    use std::sync::OnceLock;
    static ALL: OnceLock<usize> = OnceLock::new();
    static USED: AtomicUsize = AtomicUsize::new(0);
    const LEN: usize = 64 << 20;
    // Twice as much: one half or the other crosses no 4 GiB.
    let all = *ALL.get_or_init(|| {
        let at = (std::vec![0u8; 2 * LEN + 4096].leak().as_ptr() as usize).next_multiple_of(4096);
        if at >> 32 == (at + LEN - 1) >> 32 { at } else { at + LEN }
    });
    let at = USED.fetch_add(pages as usize * 4096, std::sync::atomic::Ordering::Relaxed);
    assert!(at + pages as usize * 4096 <= LEN);
    Some((all + at) as u64)
}

#[test]
fn wired_cards_by_class() {
    assert!(is_wired(2, 0x8086, 0x100E) && is_wired(2, 0x10DE, 0x0269));
    assert!(is_wired(6, 0x10DE, 0x0269), "an nForce port that says it is a bridge");
    assert!(!is_wired(6, 0x10DE, 0x0260), "the same chip's real bridge");
    assert!(!is_wired(6, 0x8086, 0x0269) && !is_wired(1, 0x10DE, 0x0269));
}

#[test]
fn looks_go_by_the_clock() {
    let mut looks = Looks::new(1000);
    // Asked more often, as when something is plugged into USB.
    let at: std::vec::Vec<u64> = (1000..3000).step_by(7).filter(|&now| looks.due(now)).collect();
    assert_eq!(at.len(), 3);
    assert!(at[0] >= 1500 && at.windows(2).all(|w| w[1] - w[0] >= 500));
}

#[test]
fn intel_families() {
    assert_eq!(intel_family(0x100E), Some(Family::E1000), "QEMU's default");
    assert_eq!(intel_family(0x10D3), Some(Family::E1000e), "QEMU's e1000e, the 82574L");
    assert_eq!(intel_family(0x15D8), Some(Family::PchSpt), "the I219-V of a ThinkPad T480s");
    assert_eq!(intel_family(0x10C9), Some(Family::Igb), "QEMU's igb, the 82576");
    assert_eq!(intel_family(0x1539), Some(Family::Igb), "an I211");
    assert_eq!(intel_family(0x15F3), Some(Family::Igc), "an I225-V");
    assert_eq!(intel_family(0x125C), Some(Family::Igc), "an I226-V");
    assert_eq!(intel_family(0x10FB), None, "an 82599, 10 gigabit");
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
    assert_eq!((chip(0x8125, 5), chip(0x8126, 1), chip(0x8127, 1)), (Some(Chip::R8125), Some(Chip::R8125), None));
    // An 8168E, E-VL, G, H and M, and an 8102E.
    let v = [0x2C10_0000, 0x2C80_0000, 0x4C00_0000, 0x5410_0000, 0xEC00_0000, 0x34A0_0000].map(version);
    assert_eq!(v.map(late), [false, false, true, true, true, false]);
    assert_eq!(v.map(kept), [false, true, true, true, true, false]);
    let v = [0x6090_0000, 0x6410_0000, 0x6490_0000, 0x6C90_0000, 0x5410_0000].map(version);
    assert_eq!(v.map(fast), [true, true, true, false, false], "an 8125, 8125B, 8126, 8127 and 8168H");
    assert_eq!(v.map(late), [true; 5]);
    let of = |v| fast_setup(v).iter().find(|r| r.0 == 0xE614).unwrap().2;
    assert_eq!((of(v[0]), of(v[1])), (0x0300, 0x0200));
    assert_eq!((fast_rx(v[0]), fast_rx(v[1])), (0x4000_070E, 0x4000_0F0E));
    assert_eq!(rx_len(Chip::R8168, WHOLE | EOR | 64), Some(60));
    assert_eq!(rx_len(Chip::R8168, WHOLE | 1 << 21 | 64), None);
    assert_eq!(rx_len(Chip::R8168, 1 << 29 | 64), None);
    assert_eq!(rx_len(Chip::R8168, WHOLE), None);
}

#[test]
fn the_card_to_use() {
    let (up, unknown, down, none) = (Some(Link::Up), Some(Link::Unknown), Some(Link::Down), None);
    // The last place is USB's.
    assert_eq!(choose(&[none, none, none], None), None);
    assert_eq!(choose(&[], Some(3)), None);
    assert_eq!(choose(&[down, down, none], None), Some(0), "no link: the first");
    assert_eq!(choose(&[down, down, none], Some(1)), Some(1), "or the one in use");
    assert_eq!(choose(&[down, up, none], Some(0)), Some(1));
    assert_eq!(choose(&[up, up, none], Some(1)), Some(1), "it stays while it has a link");
    assert_eq!(choose(&[up, up, up], Some(1)), Some(2), "USB comes first");
    // Wi-Fi, in the last place: a cable comes first.
    assert_eq!(choose_with_air(&[down, none, up], Some(0)), Some(2));
    assert_eq!(choose_with_air(&[up, none, up], Some(2)), Some(0));
    assert_eq!(choose_with_air(&[down, none, down], Some(2)), Some(0));
    assert_eq!(choose_with_air(&[none, none, down], None), Some(2), "the only one");
    assert_eq!(choose_with_air(&[none, up, up], Some(2)), Some(1), "one on USB too");
    assert_eq!(choose(&[down, down, none], Some(2)), Some(0), "it was taken out");
    assert_eq!(choose(&[none, up, none], Some(0)), Some(1));
    assert_eq!(choose(&[up, none, none], Some(9)), Some(0));
    assert_eq!(choose(&[unknown, up, none], Some(0)), Some(1), "a cable for sure, even over the one in use");
    assert_eq!(choose(&[unknown, up, none], None), Some(1));
    assert_eq!(choose(&[down, unknown, none], Some(0)), Some(1), "perhaps a cable");
    assert_eq!(choose(&[unknown, unknown, none], Some(1)), Some(1));
}

#[test]
fn addresses_of_cards() {
    assert!(is_card([0x52, 0x54, 0, 0x12, 0x34, 0x56]));
    assert!(!is_card([0; 6]) && !is_card([0xFF; 6]) && !is_card([1, 0, 0x5E, 0, 0, 1]));
}
