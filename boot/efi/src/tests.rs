use super::*;

fn d(kind: u32, start: u64, pages: u64) -> Descriptor {
    Descriptor { kind, start, pages }
}

#[test]
fn firmware_memory_becomes_jinxeds() {
    let map = [d(7, 0, 0xA0), d(6, 0xA0000, 0x60), d(3, 0x100000, 0x100), d(4, 0x200000, 0x100), d(7, 0x300000, 0x1000), d(9, 0x1300000, 1), d(ARCANE_MEMORY, 0x1301000, 1024)];
    let mut out = [Region::default(); MAX_REGIONS];
    let n = regions(&map, &mut out);
    assert_eq!(
        &out[..n],
        &[
            Region { base: 0, len: 0xA0000, kind: USABLE, attrs: 1 },
            Region { base: 0xA0000, len: 0x60000, kind: RESERVED, attrs: 1 },
            Region { base: 0x100000, len: 0x1200000, kind: USABLE, attrs: 1 },
            Region { base: 0x1300000, len: 0x1000, kind: ACPI, attrs: 1 },
            Region { base: 0x1301000, len: 1024 * 4096, kind: IMAGE, attrs: 1 },
        ]
    );
}

#[test]
fn a_long_map_keeps_the_usable_memory() {
    let map: Vec<Descriptor> = (0..200u64).map(|i| d(if i % 2 == 0 { 7 } else { 0 }, i * 0x10000, 16)).collect();
    let mut out = [Region::default(); MAX_REGIONS];
    let n = regions(&map, &mut out);
    assert_eq!(n, MAX_REGIONS);
    assert!(out[..n].iter().all(|r| r.kind == USABLE));
    assert_eq!(out[0].base, 0);
}

#[test]
fn a_long_map_keeps_the_image_first() {
    let mut map: Vec<Descriptor> = (0..200u64).map(|i| d(if i % 2 == 0 { 7 } else { 0 }, i * 0x10000, 16)).collect();
    map.push(d(ARCANE_MEMORY, 0x200_0000, 1024));
    let mut out = [Region::default(); MAX_REGIONS];
    let n = regions(&map, &mut out);
    assert_eq!(n, MAX_REGIONS);
    assert_eq!(out[0], Region { base: 0x200_0000, len: 1024 * 4096, kind: IMAGE, attrs: 1 });
    assert!(out[1..n].iter().all(|r| r.kind == USABLE));
}

#[test]
fn a_short_map_is_not_cut() {
    let map: Vec<Descriptor> = (0..64u64).map(|i| d(if i % 2 == 0 { 7 } else { 0 }, i * 0x10000, 16)).collect();
    let mut out = [Region::default(); MAX_REGIONS];
    assert_eq!(regions(&map, &mut out), 64);
}

/// Free memory below 636 KiB and from 1 MiB to 72 MiB.
fn free_map() -> [Descriptor; 3] {
    [d(7, 0, 0x9F), d(6, 0x9F000, 0x61), d(7, 0x100000, 0x4700)]
}

#[test]
fn jinxed_memory_must_be_free() {
    let map = free_map();
    assert!(jinxed_memory_free(&map, &[(0x7000_0000, 0x10000)]));
    assert!(!jinxed_memory_free(&map, &[(0x20000, 0x1000)]), "the loader itself is there");
    assert!(!jinxed_memory_free(&map, &[(0x3F0000, 0x1000)]), "a buffer where jinxed goes");
    assert!(jinxed_memory_free(&map, &[(JINXED_END, 0x1000), (BSS_END, 0x1000)]), "just past jinxed");
    assert!(!jinxed_memory_free(&map, &[(BSS_END - 0x1000, 0x2000)]), "a buffer where its zeroed data goes");
    assert!(!jinxed_memory_free(&[d(7, 0, 0x50), d(0, 0x50000, 0x50), d(7, 0x100000, 0x4700)], &[]), "firmware memory");
    assert!(!jinxed_memory_free(&[d(7, 0, 0x50), d(7, 0x100000, 0x4700)], &[]), "a hole");
    assert!(!jinxed_memory_free(&[d(7, 0, 0xA0), d(7, 0x100000, 0x100), d(0, 0x200000, 0x10), d(7, 0x210000, 0x5000)], &[]), "firmware memory at 2 MiB");
    assert!(!jinxed_memory_free(&[d(7, 0, 0xA0), d(7, 0x100000, 0x3F00)], &[]), "not enough above 1 MiB");
    assert!(jinxed_memory_free(&[d(7, 0, 0x10), d(4, 0x10000, 0x90), d(2, 0x100000, 0x300), d(7, BSS, 0x400)], &[]));
}

#[test]
fn jinxed_fits_its_space() {
    assert!(JINXED_MAX <= JINXED_END - JINXED);
    assert!(LOW_END <= 0x9F000 && STACK_TOP <= TABLES);
}

#[test]
fn the_firmware_mode_is_kept_when_it_can_be() {
    let modes = [Mode { w: 640, h: 480, format: 1 }, Mode { w: 1920, h: 1080, format: 1 }, Mode { w: 1280, h: 800, format: 0 }];
    assert_eq!(pick_mode(&modes, 1), Some(1));
    assert_eq!(pick_mode(&modes, 2), Some(2));
    assert_eq!(pick_mode(&modes, 0), Some(1));
}

#[test]
fn huge_or_odd_modes_are_avoided() {
    let modes = [Mode { w: 7680, h: 4320, format: 1 }, Mode { w: 2560, h: 1440, format: 1 }, Mode { w: 1024, h: 768, format: 2 }];
    assert_eq!(pick_mode(&modes, 2), Some(1));
    assert_eq!(pick_mode(&[Mode { w: 7680, h: 4320, format: 1 }], 5), Some(0));
    assert_eq!(pick_mode(&[Mode { w: 640, h: 480, format: 1 }], 0), None);
}

#[test]
fn tables_map_the_first_gib() {
    let mut t = [0u64; 3 * 512];
    page_tables(&mut t);
    assert_eq!(t[0], 0x81003);
    assert_eq!(t[512], 0x82003);
    assert_eq!(t[1024], 0x83);
    assert_eq!(t[1024 + 511], 511 << 21 | 0x83);
}
