use super::*;

fn data(n: usize, seed: u8) -> Vec<u8> {
    (0..n).map(|i| (i as u32 * 7 + seed as u32 * 13 + (i >> 9) as u32) as u8).collect()
}

const OLD: u32 = 32768;
const NEW: u32 = 49152;
const WIDE: u32 = 65536;

fn image(sectors: u32, efi: &[u8], jinxed: &[u8]) -> Vec<u8> {
    let shift = if sectors == WIDE { 3 } else { 0 };
    let f = Files { sectors, efi_len: efi.len() as u32, jinxed_len: jinxed.len() as u32, shift };
    assert!(f.fit());
    let mut img = Vec::with_capacity(sectors as usize * SECTOR);
    let mut read = |which: File, offset: u32, out: &mut [u8; SECTOR]| {
        let src = if which == File::Efi { efi } else { jinxed };
        let at = offset as usize;
        let n = (src.len() - at).min(SECTOR);
        out.fill(0xEE); // garbage past the end must be cleaned up by `sector`
        out[..n].copy_from_slice(&src[at..at + n]);
    };
    for lba in 0..sectors {
        img.extend_from_slice(&sector(lba, &f, &mut read));
    }
    img
}

fn u16_at(img: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([img[at], img[at + 1]])
}

/// Reads `path` back the way a firmware does (as make-iso.py's read_fat).
fn read_back(img: &[u8], path: &str) -> Option<Vec<u8>> {
    let bps = u16_at(img, 11) as usize;
    let spc = img[13] as usize;
    let reserved = u16_at(img, 14) as usize;
    let fats = img[16] as usize;
    let roots = u16_at(img, 17) as usize;
    let fat_size = u16_at(img, 22) as usize;
    let root = (reserved + fats * fat_size) * bps;
    let data = root + roots * 32;
    let next = |c: usize| u16_at(img, reserved * bps + 2 * c) as usize;
    let chain = |mut c: usize| {
        let mut out = Vec::new();
        while c < 0xFFF8 {
            let at = data + (c - 2) * spc * bps;
            out.extend_from_slice(&img[at..at + spc * bps]);
            c = next(c);
        }
        out
    };
    let mut dir = img[root..data].to_vec();
    let parts: Vec<&str> = path.split('/').collect();
    for (i, p) in parts.iter().enumerate() {
        let (base, ext) = p.split_once('.').unwrap_or((p, ""));
        let want = format!("{:<8}{:<3}", base, ext);
        let e = dir.chunks(32).take_while(|e| e[0] != 0).find(|e| &e[..11] == want.as_bytes())?;
        let (attr, c, size) = (e[11], u16_at(e, 26) as usize, u32::from_le_bytes(e[28..32].try_into().unwrap()));
        let bytes = chain(c);
        if i == parts.len() - 1 {
            return (attr & 0x10 == 0).then(|| bytes[..size as usize].to_vec());
        }
        dir = bytes;
    }
    None
}

#[test]
fn the_files_read_back_exactly() {
    let efi = data(13_000, 1);
    let jinxed = data(200_001, 2);
    let img = image(OLD, &efi, &jinxed);
    assert_eq!(&img[54..62], b"FAT16   ");
    assert_eq!(&img[510..512], &[0x55, 0xAA]);
    assert_eq!(u16_at(&img, 19), 32768);
    assert_eq!(read_back(&img, "EFI/BOOT/BOOTX64.EFI").unwrap(), efi);
    assert_eq!(read_back(&img, "ARCANE/JINXED.BIN").unwrap(), jinxed);
    assert_eq!(read_back(&img, "ARCANE/DISK.IMG"), None);
    // Both FAT copies agree, and the chains end.
    let fat = 4 * SECTOR;
    assert_eq!(img[fat..fat + 32 * SECTOR], img[fat + 32 * SECTOR..fat + 64 * SECTOR]);
    let jinxed_first = 4 + 7 + 1; // 13 000 bytes are 7 clusters of 2 KiB
    let jinxed_last = jinxed_first + 200_001usize.div_ceil(2048) - 1;
    assert_eq!(u16_at(&img, fat + 2 * jinxed_last), 0xFFFF);
    assert_eq!(u16_at(&img, fat + 2 * (jinxed_last + 1)), 0, "free after");
    // Nothing past the end of a file but zeros.
    let tail = 100 * SECTOR + (jinxed_last - 2) * 2048 + 200_001 % 2048;
    assert!(img[tail..tail + 100].iter().all(|&b| b == 0));
}

#[test]
fn files_of_whole_clusters_and_tiny_ones() {
    for (e, k) in [(2048, 4096), (1, 1), (0, 10), (2049, 2047)] {
        let img = image(NEW, &data(e, 3), &data(k, 4));
        assert_eq!(read_back(&img, "EFI/BOOT/BOOTX64.EFI").unwrap().len(), e);
        assert_eq!(read_back(&img, "ARCANE/JINXED.BIN").unwrap(), data(k, 4));
    }
}

#[test]
fn too_much_does_not_fit() {
    let fit = |sectors, efi_len, jinxed_len| Files { sectors, efi_len, jinxed_len, shift: (sectors == WIDE) as u8 * 3 }.fit();
    assert!(fit(OLD, 13_000, 393_216));
    // The largest jinxed, with an arcane-boot of 1 MiB.
    assert!(fit(NEW, 1 << 20, 16 << 20));
    assert!(!fit(OLD, 13_000, 16 << 20));
    assert!(!fit(NEW, 13_000, 24 << 20));
    for sectors in [OLD, NEW, WIDE] {
        assert!(!fit(sectors, 13_000, u32::MAX));
        // To the last cluster: 3 folders and 1 for the loader.
        let f = Files { sectors, efi_len: 1, jinxed_len: 1, shift: (sectors == WIDE) as u8 * 3 };
        let last = ((sectors - f.data()) / f.cluster() - 4) * f.cluster_bytes();
        assert!(fit(sectors, 1, last) && !fit(sectors, 1, last + 1));
        let full = Files { jinxed_len: last, ..f };
        assert_eq!(used(&full), f.data() + (sectors - f.data()) / f.cluster() * f.cluster());
    }
}

/// jinxed of 16 MiB in the partition of today, and one of 15 in the older.
#[test]
fn a_big_jinxed_reads_back() {
    for (sectors, len) in [(NEW, 16 << 20), (OLD, 15 << 20)] {
        let (efi, jinxed) = (data(300_000, 5), data(len, 6));
        let img = image(sectors, &efi, &jinxed);
        assert_eq!(u16_at(&img, 19) as u32, sectors);
        assert!(read_back(&img, "ARCANE/JINXED.BIN").unwrap() == jinxed);
        assert!(read_back(&img, "EFI/BOOT/BOOTX64.EFI").unwrap() == efi);
    }
}

#[test]
fn past_the_used_sectors_all_is_zero() {
    let (efi, jinxed) = (data(3000, 1), data(70000, 2));
    let f = Files { sectors: NEW, efi_len: efi.len() as u32, jinxed_len: jinxed.len() as u32, shift: 0 };
    let img = image(NEW, &efi, &jinxed);
    let end = used(&f) as usize * SECTOR;
    assert!(img[end..].iter().all(|&b| b == 0));
    let last = end - f.cluster_bytes() as usize;
    assert!(img[last..end].iter().any(|&b| b != 0), "the last used cluster holds jinxed");
}

#[test]
fn a_disk_of_4096_byte_blocks_has_a_fat_that_counts_in_them() {
    let (efi, jinxed) = (data(13_000, 1), data(200_001, 2));
    let img = image(WIDE, &efi, &jinxed);
    assert_eq!((u16_at(&img, 11), img[13], u16_at(&img, 19)), (4096, 1, 8192));
    assert_eq!(read_back(&img, "EFI/BOOT/BOOTX64.EFI").unwrap(), efi);
    assert_eq!(read_back(&img, "ARCANE/JINXED.BIN").unwrap(), jinxed);
    let f = Files { sectors: WIDE, efi_len: 1, jinxed_len: 1, shift: 3 };
    let clusters = (WIDE - f.data()) / f.cluster();
    assert!((4085..65525).contains(&clusters), "FAT16");
    assert!((clusters + 2) * 2 <= f.fat_size() * SECTOR as u32, "its FAT holds them");
}
