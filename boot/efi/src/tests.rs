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
    // What is past 4 GiB comes last, and is most of the memory.
    let mut map = map;
    map.push(d(7, 0x1_0000_0000, 0x40_0000));
    let n = regions(&map, &mut out);
    assert_eq!(n, MAX_REGIONS);
    assert_eq!(out[..n].iter().map(|r| r.len).max(), Some(0x4_0000_0000));
    assert_eq!(usable_memory(&map), 0x4_0000_0000 + 100 * 0x10000);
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

#[test]
fn a_jinxed_made_for_another_place_is_refused() {
    let mut head = *b"\xEB\x16JINXED\0\0\0\x04\0\0\0\0OWNSTACKcode";
    assert!(jinxed_head(&head));
    assert!(!jinxed_head(&head[..23]));
    assert!(!jinxed_head(b"\xEB\x0EJINXED\0\0\0\x04\0\0\0\0code, but no stack"));
    head[11] = 0; // 1 MiB, as before
    head[10] = 0x10;
    assert!(!jinxed_head(&head));
    assert!(!jinxed_head(&[0x55; 4096]), "code, no header");
    assert!(!jinxed_head(&[]));
}

/// Free memory below 636 KiB and from 1 MiB to 96 MiB.
fn free_map() -> [Descriptor; 3] {
    [d(7, 0, 0x9F), d(6, 0x9F000, 0x61), d(7, 0x100000, 0x5F00)]
}

#[test]
fn jinxed_memory_must_be_free() {
    let map = free_map();
    let low = d(7, 0, 0xA0);
    let end = jinxed_end(3 << 20);
    assert_eq!(end, 0x4B0_0000);
    let free = |map: &[Descriptor], taken: &[(u64, u64)]| jinxed_memory_free(map, taken, end);
    assert!(free(&map, &[(0x7000_0000, 0x10000)]));
    assert!(free(&map, &[(0x20000, 0x1000)]), "below 1 MiB, nothing has its place");
    assert!(!free(&map, &[(0x440_0000, 0x1000)]), "a buffer where jinxed goes");
    assert!(free(&map, &[(end, 0x1000), (JINXED - 0x1000, 0x1000)]), "just around jinxed");
    assert!(free(&[d(7, 0, 0x58), d(0, 0x58000, 1), d(7, 0x59000, 0x44), map[2]], &[]), "a page many Intel PCs keep");
    assert!(!free(&[low, d(7, 0x100000, 0x4000), d(7, 0x410_1000, 0x3000)], &[]), "a hole");
    assert!(!free(&[low, d(7, 0x100000, 0x4000), d(0, 0x410_0000, 0x10), d(7, 0x411_0000, 0x3000)], &[]), "firmware memory at 65 MiB");
    assert!(!free(&[low, d(7, 0x100000, 0x4900)], &[]), "not enough above 64 MiB");
    assert!(free(&[d(7, 0, 0x10), d(4, 0x10000, 0x90), d(2, JINXED, 0xB00)], &[]));
}

/// The map of QEMU's firmware for Secure Boot, as arcane-boot reads it: its
/// own memory reaches 26 MiB, below jinxed. A bigger jinxed needs more.
#[test]
fn firmware_memory_below_jinxed_does_not_matter() {
    let map = [d(7, 0, 0xA0), d(7, 0x100000, 0x700), d(10, 0x80_0000, 0x1210), d(7, 0x1A1_0000, 0x1DF0), d(0, 0x380_0000, 1), d(7, 0x380_1000, 0x1FFF)];
    assert!(jinxed_memory_free(&map, &[], jinxed_end(JINXED_MAX)));
    assert!(!jinxed_memory_free(&map, &[], jinxed_end(JINXED_MAX) + 1));
}

#[test]
fn jinxed_fits_its_space() {
    assert_eq!(jinxed_end(1), JINXED + 4096 + JINXED_BSS_MAX);
    assert!(jinxed_end(JINXED_MAX) <= MAP_LIMIT);
}

const MANY: u64 = u64::MAX;

const fn m(w: u32, h: u32, format: u32) -> Mode {
    Mode { w, h, format }
}

#[test]
fn the_firmware_mode_is_kept_when_it_can_be() {
    let modes = [m(640, 480, 1), m(1920, 1080, 1), m(1280, 800, 0)];
    assert_eq!(pick_mode(&modes, 1, MANY), Some(1));
    assert_eq!(pick_mode(&modes, 2, MANY), Some(2));
    assert_eq!(pick_mode(&modes, 0, MANY), Some(1));
}

#[test]
fn huge_or_odd_modes_are_avoided() {
    let modes = [m(7680, 4320, 1), m(2560, 1440, 1), m(1024, 768, 2)];
    assert_eq!(pick_mode(&modes, 2, MANY), Some(1));
    assert_eq!(pick_mode(&modes, 0, MANY), Some(1), "larger than the desktop");
    assert_eq!(pick_mode(&[m(7680, 4320, 1)], 5, MANY), Some(0));
    assert_eq!(pick_mode(&[m(640, 480, 1)], 0, MANY), None);
}

#[test]
fn a_pc_with_little_memory_gets_a_smaller_screen() {
    let modes = [m(3840, 2160, 1), m(1920, 1080, 1), m(1280, 1024, 1), m(800, 600, 1)];
    let mib = |n: u64| pixels_for(n << 20);
    assert_eq!(pick_mode(&modes, 0, mib(512)), Some(0));
    assert_eq!(pick_mode(&modes, 0, mib(200)), Some(1));
    assert_eq!(pick_mode(&modes, 0, mib(60)), Some(2));
    // The only one there is: jinxed takes a part of it.
    assert_eq!(pick_mode(&modes[..1], 0, mib(96)), Some(0));
}

#[test]
fn pixels_told_by_masks() {
    let of = |format, masks| Mode::new(1, 1, format, masks).format;
    assert_eq!(of(0, [0; 4]), 0);
    assert_eq!(of(1, [0; 4]), 1);
    assert_eq!(of(2, [0xFF_0000, 0xFF00, 0xFF, 0xFF00_0000]), 1);
    assert_eq!(of(2, [0xFF, 0xFF00, 0xFF_0000, 0]), 0);
    assert_eq!(of(2, [0xF800, 0x07E0, 0x1F, 0]), 9, "16 bits a pixel");
    assert_eq!(of(3, [0; 4]), 9, "no framebuffer");
}

#[test]
fn tables_map_the_first_gib() {
    let mut t = [0u64; 3 * 512];
    page_tables(&mut t, 0x80000);
    assert_eq!(t[0], 0x81003);
    assert_eq!(t[512], 0x82003);
    assert_eq!(t[1024], 0x83);
    assert_eq!(t[1024 + 511], 511 << 21 | 0x83);
}
