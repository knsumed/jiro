use super::*;

fn block(flags: u32, w: u32, h: u32, stride: u32, format: u32) -> [u8; SIZE] {
    let mut b = [0u8; SIZE];
    b[0..4].copy_from_slice(&MAGIC.to_le_bytes());
    b[4..8].copy_from_slice(&flags.to_le_bytes());
    b[8..16].copy_from_slice(&0x8000_0000u64.to_le_bytes());
    b[16..20].copy_from_slice(&w.to_le_bytes());
    b[20..24].copy_from_slice(&h.to_le_bytes());
    b[24..28].copy_from_slice(&stride.to_le_bytes());
    b[28..32].copy_from_slice(&format.to_le_bytes());
    b[32..40].copy_from_slice(&0x0200_0000u64.to_le_bytes());
    b[40..48].copy_from_slice(&(4u64 << 20).to_le_bytes());
    b[48..56].copy_from_slice(&0xF_0000u64.to_le_bytes());
    b[56..64].copy_from_slice(&0xF_1000u64.to_le_bytes());
    b
}

#[test]
fn the_uefi_block_is_read() {
    let e = parse(&block(7, 1920, 1080, 1920, 0));
    assert_eq!(e.fb, Some(Framebuffer { phys: 0x8000_0000, w: 1920, h: 1080, stride: 1920, rgb: false }));
    assert_eq!(e.files, Some((0x0200_0000, 4 << 20)));
    assert_eq!((e.rsdp, e.smbios), (0xF_0000, 0xF_1000));
    assert_eq!(e.flags & UEFI, UEFI);
}

#[test]
fn no_magic_no_block() {
    let mut b = block(7, 1920, 1080, 1920, 0);
    b[0] = 0;
    assert_eq!(parse(&b), Extra::default());
}

#[test]
fn a_screen_that_does_not_add_up_is_ignored() {
    assert_eq!(parse(&block(7, 1920, 1080, 1000, 0)).fb, None);
    assert_eq!(parse(&block(7, 1920, 1080, 1920, 2)).fb, None);
    assert_eq!(parse(&block(7, 0, 1080, 1920, 0)).fb, None);
    assert!(parse(&block(7, 1280, 800, 1300, 1)).fb.is_some_and(|f| f.rgb));
}

#[test]
fn flags_say_what_is_there() {
    let e = parse(&block(0, 1920, 1080, 1920, 0));
    assert_eq!((e.fb, e.files), (None, None));
}

fn kumi(magic: u32, option: u32) -> [u8; 8] {
    let mut b = [0u8; 8];
    b[0..4].copy_from_slice(&magic.to_le_bytes());
    b[4..8].copy_from_slice(&option.to_le_bytes());
    b
}

#[test]
fn the_kumi_option_is_read() {
    assert_eq!(&kumi(KUMI_MAGIC, 0)[..4], b"KUMI");
    assert_eq!(start(&kumi(KUMI_MAGIC, 0)), Start::Normal);
    assert_eq!(start(&kumi(KUMI_MAGIC, 1)), Start::Text);
    assert_eq!(start(&kumi(KUMI_MAGIC, 2)), Start::Safe);
    assert_eq!(start(&kumi(KUMI_MAGIC, 3)), Start::Check);
    assert_eq!(start(&kumi(KUMI_MAGIC, 9)), Start::Normal, "unknown");
    assert_eq!(start(&kumi(0, 1)), Start::Normal, "no block");
}
