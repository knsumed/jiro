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

mod nvme_ {
    use super::super::nvme::*;

    #[test]
    fn caps_from_qemus_cap() {
        // QEMU: MQES 2047, CQR, TO 15, DSTRD 0, CSS NVM, MPSMIN 0.
        let c = caps(0x0020_0000_0F01_07FF | 1 << 37);
        assert_eq!(c, Caps { max_entries: 2048, stride: 0, timeout: 15, nvm: true, page_4k: true });
        assert!(!caps(1 << 48).page_4k, "8 KiB pages at least");
    }

    #[test]
    fn doorbells() {
        assert_eq!(doorbell(0, 0, false), 0x1000);
        assert_eq!(doorbell(0, 0, true), 0x1004);
        assert_eq!(doorbell(0, 1, false), 0x1008);
        assert_eq!(doorbell(2, 1, true), 0x1000 + 3 * 16);
        assert_eq!(regs_len(0), 0x1010);
    }

    #[test]
    fn commands() {
        let e = rw(7, true, 1, 0x1_0000_0002, 1, 0, 0xABC000, 0xDEF000);
        assert_eq!(e[0], 0x01 | 7 << 16);
        assert_eq!((e[1], e[6], e[7]), (1, 0xABC000, 0));
        assert_eq!((e[10], e[11], e[12]), (2, 1, 0));
        assert_eq!((e[8], e[9]), (0, 0), "one page needs no second pointer");
        assert_eq!(rw(1, false, 1, 0, 1, 0, 0, 0)[0] & 0xFF, 0x02);
        let i = identify(3, 1, 0, 0x5000);
        assert_eq!((i[0], i[10]), (0x06 | 3 << 16, 1));
        let cq = create_cq(4, 1, 16, 0x6000);
        assert_eq!((cq[0] & 0xFF, cq[10], cq[11]), (0x05, 15 << 16 | 1, 1));
        let sq = create_sq(5, 1, 16, 0x7000, 1);
        assert_eq!((sq[0] & 0xFF, sq[10], sq[11]), (0x01, 15 << 16 | 1, 1 << 16 | 1));
        assert_eq!(flush(6, 1)[..2], [6 << 16, 1]);
        let e = rw(7, true, 1, 128, 16, 3, 0xABC000, 0);
        assert_eq!((e[10], e[12], e[8]), (16, 1, 0xABD000), "blocks of 4096 bytes");
        let l = log(8, 2, 0x5000);
        assert_eq!((l[0], l[1], l[10]), (0x02 | 8 << 16, u32::MAX, 127 << 16 | 2));
        assert_eq!((deallocate(9, 1, 0x5000)[0] as u8, deallocate(9, 1, 0x5000)[11]), (9, 4));
        assert_eq!(range(2, 3), [0, 0, 0, 0, 3, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn runs_of_blocks() {
        let (buf, list) = (0x1_2345_0000, 0x1_2346_0000);
        let run = |n| {
            let e = rw(1, false, 1, 0, n, 0, buf, list);
            (e[12] as usize + 1, e[8] as u64 | (e[9] as u64) << 32)
        };
        assert_eq!(run(8), (8, 0));
        assert_eq!(run(9), (9, buf + 4096));
        assert_eq!(run(16), (16, buf + 4096));
        assert_eq!(run(17), (17, list));
        assert_eq!(run(128), (128, list));
        let l = prp_list(buf);
        assert_eq!((l.len(), l[0], l[14]), (15, buf + 4096, buf + 15 * 4096));
    }

    #[test]
    fn the_most_blocks_a_command_takes() {
        let run = |mdts| {
            let mut p = [0u8; 4096];
            p[77] = mdts;
            max_run(&p)
        };
        assert_eq!([0, 1, 3, 4, 5, 255].map(run), [128, 16, 64, 128, 128, 128]);
    }

    #[test]
    fn completions_by_phase() {
        assert_eq!(cqe_done(9 | 1 << 16, true), Some((9, 0)));
        assert_eq!(cqe_done(9, true), None, "last round's entry");
        assert_eq!(cqe_done(9, false), Some((9, 0)));
        // Status: SCT 0, SC 0x80 (LBA out of range).
        assert_eq!(cqe_done(2 | 1 << 16 | 0x80 << 17, true), Some((2, 0x80)));
    }

    fn ns(nsze: u64, flbas: u8, formats: &[(usize, u8)]) -> [u8; 4096] {
        let mut p = [0u8; 4096];
        p[0..8].copy_from_slice(&nsze.to_le_bytes());
        p[26] = flbas;
        for &(i, lbads) in formats {
            p[128 + 4 * i + 2] = lbads;
        }
        // NLBAF: the last format there is.
        p[25] = formats.iter().map(|f| f.0 as u8).max().unwrap_or(0);
        p
    }

    #[test]
    fn namespaces_and_their_blocks() {
        assert_eq!(ns_blocks(&ns(131072, 0, &[(0, 9)])), Some((131072, 0)));
        assert_eq!(ns_blocks(&ns(16384, 1, &[(0, 9), (1, 12)])), Some((16384, 3)), "4 KiB blocks");
        assert_eq!(ns_blocks(&ns(131072, 1, &[(0, 12), (1, 9)])), Some((131072, 0)));
        for lbads in [0, 8, 13, 32, 255] {
            assert_eq!(ns_blocks(&ns(131072, 0, &[(0, lbads)])), None);
        }
        assert_eq!(ns_blocks(&ns(0, 0, &[(0, 9)])), None, "no blocks");
        // Format 17: the high bits of FLBAS (bits 5-6).
        let mut p = ns(8, 1 | 1 << 5, &[(17, 9)]);
        p[25] = 17; // NLBAF: formats 0 to 17
        assert_eq!(ns_blocks(&p), Some((8, 0)));
        p[25] = 16;
        assert_eq!(ns_blocks(&p), None, "a format past NLBAF");
    }

    #[test]
    fn namespaces_with_metadata_are_not_used() {
        let mut p = ns(64, 0, &[(0, 9)]);
        p[128] = 8; // MS: 8 bytes of metadata a block
        assert_eq!(ns_blocks(&p), None);
        let mut p = ns(64, 1 << 4, &[(0, 9)]);
        p[129] = 1; // 256 bytes, at the end of each block
        assert_eq!(ns_blocks(&p), None);
    }

    #[test]
    fn the_controllers_model() {
        let mut p = [0u8; 4096];
        p[24..38].copy_from_slice(b"QEMU NVMe Ctrl");
        for b in &mut p[38..64] {
            *b = b' ';
        }
        assert_eq!(super::super::model_str(&ctrl_model(&p)), "QEMU NVMe Ctrl");
    }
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
