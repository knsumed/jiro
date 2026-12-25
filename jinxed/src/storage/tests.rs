use super::*;

fn identify(model: &str, lba28: u32, lba48: Option<u64>) -> [u16; 256] {
    let mut w = [0u16; 256];
    let mut m = [b' '; 40];
    m[..model.len()].copy_from_slice(model.as_bytes());
    for i in 0..20 {
        w[27 + i] = u16::from_be_bytes([m[2 * i], m[2 * i + 1]]);
    }
    w[60] = lba28 as u16;
    w[61] = (lba28 >> 16) as u16;
    if let Some(n) = lba48 {
        w[83] = 1 << 10;
        for i in 0..4 {
            w[100 + i] = (n >> (16 * i)) as u16;
        }
    }
    w
}

#[test]
fn ata_identity_with_and_without_48_bit_addresses() {
    let (n, m) = ata_identity(&identify("QEMU HARDDISK", 131072, None));
    assert_eq!(n, 131072);
    assert_eq!(model_str(&m), "QEMU HARDDISK");
    // 48-bit: the 28-bit words say at most 2^28 - 1.
    let (n, _) = ata_identity(&identify("big", 0x0FFF_FFFF, Some(1 << 33)));
    assert_eq!(n, 1 << 33);
}

#[test]
fn a_model_keeps_printable_ascii_only() {
    let mut w = identify("ab", 1, None);
    w[28] = 0x0A41; // a newline and 'A'
    let (_, m) = ata_identity(&w);
    assert_eq!(model_str(&m), "ab A");
}

#[test]
fn a_transfer_in_commands() {
    let all = |sectors: u64, lba, n: usize, most| Some(runs(sectors, lba, n * SECTOR, most)?.collect::<Vec<_>>());
    assert_eq!(all(1000, 7, 1, 128), Some(vec![(7, 0..512)]));
    assert_eq!(all(1000, 10, 128, 128), Some(vec![(10, 0..65536)]));
    assert_eq!(all(1000, 10, 130, 128), Some(vec![(10, 0..65536), (138, 65536..66560)]));
    assert_eq!(all(1000, 992, 8, 128).unwrap().len(), 1, "up to the last sector");
    assert_eq!(all(1000, 993, 8, 128), None, "the last one is past the end");
    assert_eq!(all(1000, 1000, 1, 128), None);
    assert_eq!(all(u64::MAX, u64::MAX - 1, 2, 128), None, "the end does not wrap");
    assert_eq!(all(6 << 31, 5 << 31, 2, 1), Some(vec![(5 << 31, 0..512), ((5 << 31) + 1, 512..1024)]));
    assert!(runs(1000, 0, 100, 128).is_none(), "not whole sectors");
}

mod ahci_ {
    use super::super::ahci::*;

    #[test]
    fn only_sata_disks_with_their_link_up() {
        assert!(port_is_disk(0x113, SATA_SIG));
        assert!(!port_is_disk(0x113, 0xEB14_0101), "a CD drive");
        assert!(!port_is_disk(0x000, 0xFFFF_FFFF), "nothing there");
        assert!(!port_is_disk(0x101, SATA_SIG), "found but not talking");
        assert!(!port_is_disk(0x613, SATA_SIG), "link asleep");
    }

    #[test]
    fn a_read_fis() {
        let f = h2d_fis(READ_DMA_EXT, 0, 0x12_3456_789A, 1);
        assert_eq!(f[..4], [0x27, 0x80, 0x25, 0]);
        assert_eq!(f[4..8], [0x9A, 0x78, 0x56, 0x40]);
        assert_eq!(f[8..11], [0x34, 0x12, 0]);
        assert_eq!(f[12..14], [1, 0]);
        let id = h2d_fis(IDENTIFY, 0, 0, 0);
        assert_eq!(id[7], 0, "IDENTIFY has no LBA");
    }

    #[test]
    fn a_header_and_its_prd() {
        let h = header(true, 0x1_2345_6500);
        assert_eq!(h[0], 5 | 1 << 6 | 1 << 16);
        assert_eq!((h[2], h[3]), (0x2345_6500, 1));
        assert_eq!(header(false, 0x500)[0], 5 | 1 << 16);
        assert_eq!(prd(0x800, 512), [0x800, 0, 0, 511]);
    }

    #[test]
    fn the_page_holds_everything_aligned() {
        assert_eq!(PAGE_CLB % 1024, 0);
        assert_eq!(PAGE_FB % 256, 0);
        assert_eq!(PAGE_TABLE % 128, 0);
        assert!(PAGE_CLB + 32 <= PAGE_FB && PAGE_FB + 256 <= PAGE_TABLE);
        assert!(PAGE_TABLE + 0x90 <= PAGE_BUF && PAGE_BUF + 512 <= 4096);
    }
}

#[test]
fn ata_blocks_and_extras() {
    let mut w = identify("x", 131072, None);
    assert_eq!((ata_shift(&w), ata_extras(&w)), (Some(0), (false, false)));
    // 4096-byte sectors behind 512-byte ones (512e), then alone (4Kn).
    w[106] = 0x6003;
    assert_eq!(ata_shift(&w), Some(0));
    (w[106], w[117]) = (0x5000, 2048);
    assert_eq!(ata_shift(&w), Some(3));
    w[118] = 0xFFFF;
    assert_eq!(ata_shift(&w), None);
    (w[169], w[82], w[83]) = (1, 1, 0x4000);
    assert_eq!(ata_extras(&w), (true, true));
    assert_eq!(ata_shift(&[0xFFFF; 256]), Some(0));
}

#[test]
fn trim_ranges() {
    let l = trim_list(5, 65536);
    assert_eq!(l[..8], (5u64 | 65535 << 48).to_le_bytes());
    assert_eq!(l[8..16], (65540u64 | 1 << 48).to_le_bytes());
    assert_eq!(l[16..], [0; 496]);
    assert_eq!(trim_list(0, TRIM_MAX)[504..], (63u64 * 65535 | 65535 << 48).to_le_bytes());
}

#[test]
fn arcanes_own_stick() {
    let mut s = [0u8; 512];
    s[..7].copy_from_slice(b"\x01CD001\x01");
    s[40..72].copy_from_slice(b"ARCANE                          ");
    assert!(arcane_iso(&s));
    s[40..72].copy_from_slice(b"UBUNTU                          ");
    assert!(!arcane_iso(&s), "another system's stick");
    assert!(!arcane_iso(&[0u8; 512]), "a blank disk");
    assert!(!arcane_iso(&s[..40]));
}
