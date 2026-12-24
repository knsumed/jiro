use super::*;

macro_rules! fixture {
    ($name:literal) => {
        ($name, include_bytes!(concat!("fixtures/", $name)) as &[u8])
    };
}

const PNGS: [(&str, &[u8]); 9] = [
    fixture!("rgb.png"),
    fixture!("rgba.png"),
    fixture!("palette.png"),
    fixture!("palette4.png"),
    fixture!("grey8.png"),
    fixture!("grey2.png"),
    fixture!("grey1.png"),
    fixture!("rgb16.png"),
    fixture!("big.png"),
];
const BMPS: [(&str, &[u8]); 5] = [
    fixture!("rgb24.bmp"),
    fixture!("rgb32.bmp"),
    fixture!("pal8.bmp"),
    fixture!("topdown.bmp"),
    fixture!("fields.bmp"),
];
const JPEGS: [(&str, &[u8]); 5] =
    [fixture!("j420.jpg"), fixture!("j422.jpg"), fixture!("j444.jpg"), fixture!("jgrey.jpg"), fixture!("jrestart.jpg")];
const UNSUPPORTED: [(&str, &[u8]); 2] = [fixture!("interlaced.png"), fixture!("jprog.jpg")];

/// The expected pixels for a fixture, from its .rgb file.
fn expected(name: &str) -> Vec<Color> {
    let stem = name.rsplit_once('.').unwrap().0;
    let raw = std::fs::read(format!("{}/src/image/fixtures/{}.rgb", env!("CARGO_MANIFEST_DIR"), stem)).unwrap();
    raw.chunks_exact(3).map(|c| crate::gfx::rgb(c[0], c[1], c[2])).collect()
}

fn decoded(bytes: &[u8]) -> Result<(Info, Vec<Color>), Error> {
    let i = info(bytes)?;
    let mut scratch = vec![0u8; i.scratch];
    let mut out = vec![0; i.w as usize * i.h as usize];
    assert_eq!(decode(bytes, &mut scratch, &mut out)?, i);
    Ok((i, out))
}

#[test]
fn lossless_fixtures_decode_exactly() {
    for (name, bytes) in PNGS.iter().chain(&BMPS) {
        let (i, px) = decoded(bytes).unwrap_or_else(|e| panic!("{}: {:?}", name, e));
        let want = expected(name);
        assert_eq!(px.len(), want.len(), "{}", name);
        let bad = px.iter().zip(&want).position(|(a, b)| a != b);
        assert_eq!(bad, None, "{} ({}x{}): first wrong pixel", name, i.w, i.h);
        let format = if name.ends_with(".png") { Format::Png } else { Format::Bmp };
        assert_eq!(i.format, format);
    }
}

#[test]
fn jpegs_are_close_to_pil() {
    for (name, bytes) in JPEGS {
        let (i, px) = decoded(bytes).unwrap_or_else(|e| panic!("{}: {:?}", name, e));
        assert_eq!((i.format, i.w, i.h), (Format::Jpeg, 45, 29), "{}", name);
        let want = expected(name);
        let mut total = 0u64;
        for (a, b) in px.iter().zip(&want) {
            for s in [0, 8, 16] {
                total += ((a >> s & 0xFF) as i64 - (b >> s & 0xFF) as i64).unsigned_abs();
            }
        }
        let mean = total as f64 / (want.len() * 3) as f64;
        assert!(mean <= 2.0, "{}: mean difference {}", name, mean);
    }
}

#[test]
fn unsupported_kinds_say_so() {
    assert_eq!(info(UNSUPPORTED[0].1), Err(Error::Unsupported("interlaced PNG is not supported yet")));
    let e = info(UNSUPPORTED[1].1).unwrap_err();
    assert_eq!(e.message(), "progressive JPEG is not supported yet");
    assert_eq!(info(b"GIF89a....").unwrap_err().message(), "not a PNG, BMP or JPEG file");
    assert_eq!(info(b""), Err(Error::NotAnImage));
}

#[test]
fn scratch_sizes() {
    let png = info(PNGS[0].1).unwrap();
    assert_eq!(png.scratch, 30 * (1 + 40 * 3));
    assert_eq!(info(BMPS[0].1).unwrap().scratch, 0);
    // 4:2:0 at 45 wide: 3 MCUs of 16x16 luma, and 8x8 for each chroma.
    assert_eq!(info(JPEGS[0].1).unwrap().scratch, 48 * 16 + 2 * 24 * 8);
}

#[test]
fn short_buffers_give_no_room() {
    for (name, bytes) in PNGS.iter().chain(&BMPS).chain(&JPEGS) {
        let i = info(bytes).unwrap();
        let n = i.w as usize * i.h as usize;
        let mut scratch = vec![0u8; i.scratch];
        let mut out = vec![0; n - 1];
        assert_eq!(decode(bytes, &mut scratch, &mut out), Err(Error::NoRoom), "{}", name);
        if i.scratch > 0 {
            let mut out = vec![0; n];
            assert_eq!(decode(bytes, &mut scratch[1..], &mut out), Err(Error::NoRoom), "{}", name);
        }
    }
}

#[test]
fn huge_sizes_are_too_big() {
    let sized = |bytes: &[u8], at: usize, w: u32, h: u32, put: fn(u32) -> Vec<u8>| {
        let mut b = bytes.to_vec();
        let (w, h) = (put(w), put(h));
        b[at..at + w.len()].copy_from_slice(&w);
        b[at + w.len()..at + w.len() + h.len()].copy_from_slice(&h);
        info(&b)
    };
    let be32 = |v: u32| v.to_be_bytes().to_vec();
    let le32 = |v: u32| v.to_le_bytes().to_vec();
    let png = PNGS[0].1;
    assert_eq!(sized(png, 16, 9000, 10, be32), Err(Error::TooBig));
    assert_eq!(sized(png, 16, 8000, 8000, be32), Err(Error::TooBig));
    assert_eq!(sized(png, 16, 8192, 4096, be32).map(|i| i.w), Ok(8192));
    assert_eq!(sized(png, 16, 0, 10, be32), Err(Error::Damaged));
    let bmp = BMPS[0].1;
    assert_eq!(sized(bmp, 18, 10, 9000, le32), Err(Error::TooBig));
    assert_eq!(sized(bmp, 18, 7000, (-7000i32) as u32, le32), Err(Error::TooBig));
    // The JPEG frame header: height then width, 16 bits each.
    let jpg = JPEGS[0].1;
    let sof = jpg.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap() + 5;
    let be16 = |v: u32| (v as u16).to_be_bytes().to_vec();
    assert_eq!(sized(jpg, sof, 8193, 8, be16), Err(Error::TooBig));
    assert_eq!(sized(jpg, sof, 8000, 8000, be16), Err(Error::TooBig));
}

/// Decodes whatever `bytes` hold; only a panic fails.
fn try_decode(bytes: &[u8]) {
    match info(bytes) {
        Ok(i) if (i.w as u64 * i.h as u64) <= 1 << 20 => {
            let mut scratch = vec![0u8; i.scratch];
            let mut out = vec![0; i.w as usize * i.h as usize];
            let _ = decode(bytes, &mut scratch, &mut out);
        }
        _ => {
            let _ = decode(bytes, &mut [], &mut []);
        }
    }
}

fn all_fixtures() -> impl Iterator<Item = &'static (&'static str, &'static [u8])> {
    PNGS.iter().chain(&BMPS).chain(&JPEGS).chain(&UNSUPPORTED)
}

#[test]
fn truncated_files_do_not_panic() {
    for (_, bytes) in all_fixtures() {
        let step = (bytes.len() / 150).max(1);
        for len in (0..bytes.len()).filter(|&l| l < 300 || l % step == 0) {
            try_decode(&bytes[..len]);
        }
    }
}

#[test]
fn damaged_files_do_not_panic() {
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for (_, bytes) in all_fixtures() {
        for _ in 0..250 {
            let mut b = bytes.to_vec();
            for _ in 0..1 + next() % 3 {
                // Headers matter most: hit the first 400 bytes half the time.
                let span = if next() % 2 == 0 { b.len().min(400) } else { b.len() };
                let at = next() as usize % span;
                b[at] ^= 1 << (next() % 8) | (next() % 256) as u8;
            }
            try_decode(&b);
        }
    }
}

#[test]
fn cover_grows_by_repeating() {
    let src = [1, 2, 3, 4];
    let mut dst = [0; 16];
    cover(&src, 2, 2, &mut dst, 4, 4);
    assert_eq!(dst, [1, 1, 2, 2, 1, 1, 2, 2, 3, 3, 4, 4, 3, 3, 4, 4]);
}

#[test]
fn cover_crops_the_centre() {
    let src = [1, 2, 3, 4, 5, 6, 7, 8];
    let mut dst = [0; 4];
    cover(&src, 4, 2, &mut dst, 2, 2);
    assert_eq!(dst, [2, 3, 6, 7]);
    // Tall source into a square: the middle rows.
    let src = [1, 2, 3, 4, 5, 6];
    let mut dst = [0; 1];
    cover(&src, 1, 6, &mut dst, 1, 1);
    assert_eq!(dst, [3]);
}

#[test]
fn cover_same_size_is_a_copy() {
    let src: Vec<Color> = (0..12).map(|i| i * 0x010203).collect();
    let mut dst = vec![0; 12];
    cover(&src, 4, 3, &mut dst, 4, 3);
    assert_eq!(dst, src);
}

#[test]
fn cover_shrinks_by_averaging() {
    let src = [0x000000, 0x0A1420, 0x020406, 0xFFFFFF];
    let mut dst = [0; 1];
    cover(&src, 2, 2, &mut dst, 1, 1);
    // (0 + 10 + 2 + 255) / 4, and so on, rounded.
    assert_eq!(dst, [0x43_46_49]);
    // Bad sizes give black, not a panic.
    let mut dst = [7; 4];
    cover(&src, 3, 3, &mut dst, 2, 2);
    assert_eq!(dst, [0; 4]);
    cover(&src, 2, 2, &mut dst, 0, 5);
}

#[test]
fn decoding_takes_at_most_its_share_of_memory() {
    let small = Info { format: Format::Png, w: 1280, h: 800, scratch: 1280 * 800 * 4 };
    assert_eq!(super::memory(&small, 32 * 1024, 120 << 20), Ok(()));
    assert_eq!(super::memory(&small, 32 * 1024, 14 << 20), Err(Error::NoRoom), "half of what is free at most");
    let huge = Info { format: Format::Bmp, w: 8192, h: 4096, scratch: 0 };
    assert_eq!(super::memory(&huge, 54, u64::MAX), Err(Error::TooBig), "64 MiB at most");
}

/// A baseline JPEG of `w`x`h` with 1x1 sampling, given SOS component ids
/// and scan bytes. Every Huffman code is one bit: DC 0 -> size 0, AC 0 -> end of block.
fn jpeg(w: u16, h: u16, sos_ids: [u8; 3], scan: &[u8]) -> Vec<u8> {
    let mut b = vec![0xFF, 0xD8];
    b.extend([0xFF, 0xDB, 0, 67, 0]);
    b.extend([1u8; 64]);
    b.extend([0xFF, 0xC0, 0, 17, 8]);
    b.extend(h.to_be_bytes());
    b.extend(w.to_be_bytes());
    b.extend([3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0]);
    for tc in [0x00u8, 0x10] {
        b.extend([0xFF, 0xC4, 0, 20, tc, 1]);
        b.extend([0u8; 15]);
        b.push(0);
    }
    b.extend([0xFF, 0xDA, 0, 12, 3]);
    for id in sos_ids {
        b.extend([id, 0x00]);
    }
    b.extend([0, 63, 0]);
    b.extend(scan);
    b.extend([0xFF, 0xD9]);
    b
}

#[test]
fn a_tiny_jpeg_decodes() {
    // 3 blocks of two zero bits each, padded with ones.
    let (_, px) = decoded(&jpeg(8, 8, [1, 2, 3], &[0b0000_0011])).unwrap();
    assert!(px.iter().all(|&p| p == 0x808080), "{:06x}", px[0]);
}

#[test]
fn a_jpeg_scan_cut_short_is_damaged() {
    let b = jpeg(2048, 2048, [1, 2, 3], &[]);
    assert_eq!(decoded(&b).map(|_| ()), Err(Error::Damaged));
}

#[test]
fn a_jpeg_scan_naming_a_component_twice_is_damaged() {
    let b = jpeg(8, 8, [1, 1, 1], &[0b0000_0011]);
    assert_eq!(decoded(&b).map(|_| ()), Err(Error::Damaged));
}

#[test]
fn a_written_bmp_reads_back() {
    for (w, h) in [(1, 1), (5, 3), (8, 2)] {
        let px: Vec<Color> = (0..w * h).map(|i| (i as u32 * 0x01_2345 + 0xFF_0080) & 0xFF_FFFF).collect();
        let mut file = vec![0xEE; bmp::size(w, h)];
        bmp::write(&px, w, &mut file);
        let i = info(&file).unwrap();
        assert_eq!((i.format, i.w as usize, i.h as usize), (Format::Bmp, w, h));
        assert_eq!(le32(&file, 2), Ok(file.len() as u32));
        let mut out = vec![0; w * h];
        decode(&file, &mut [], &mut out).unwrap();
        assert_eq!(out, px, "{w}x{h}");
    }
}
