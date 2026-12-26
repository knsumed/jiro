use super::*;

macro_rules! fixture {
    ($name:literal) => {
        ($name, include_bytes!(concat!("fixtures/", $name)) as &[u8])
    };
}

const PNGS: [(&str, &[u8]); 16] = [
    fixture!("rgb.png"), fixture!("rgba.png"), fixture!("palette.png"), fixture!("palette4.png"), fixture!("grey8.png"),
    fixture!("grey2.png"), fixture!("grey1.png"), fixture!("rgb16.png"), fixture!("big.png"),
    fixture!("interlaced.png"), fixture!("i7rgba.png"), fixture!("i7grey1.png"), fixture!("i7pal.png"),
    fixture!("i7small.png"), fixture!("i7grey16a.png"), fixture!("key.png"),
];
const BMPS: [(&str, &[u8]); 6] = [
    fixture!("rgb24.bmp"), fixture!("rgb32.bmp"), fixture!("pal8.bmp"), fixture!("topdown.bmp"), fixture!("fields.bmp"),
    fixture!("mono.bmp"),
];
const JPEGS: [(&str, &[u8]); 14] = [
    fixture!("j420.jpg"), fixture!("j422.jpg"), fixture!("j444.jpg"), fixture!("jgrey.jpg"), fixture!("jrestart.jpg"),
    fixture!("jprog.jpg"), fixture!("j440.jpg"), fixture!("j411.jpg"), fixture!("j410.jpg"), fixture!("jmixed.jpg"),
    fixture!("jrgb.jpg"), fixture!("jprst.jpg"), fixture!("jscans.jpg"), fixture!("jcmyk.jpg"),
];
const OTHERS: [(&str, &[u8]); 13] = [
    fixture!("gstill.gif"), fixture!("wlossy.webp"), fixture!("wrough.webp"), fixture!("walpha.webp"),
    fixture!("wless.webp"), fixture!("wless16.webp"), fixture!("ibmp.ico"), fixture!("ipng.ico"), fixture!("q.qoi"),
    fixture!("tlzw.tif"), fixture!("tzip.tif"), fixture!("tbits.tif"), fixture!("tplain.tif"),
];
const DRAWINGS: [(&str, &[u8]); 3] = [fixture!("vshapes.svg"), fixture!("vpaints.svg"), fixture!("vplaced.svg")];
/// Moving ones, and how many times all of it is shown.
const MOVING: [((&str, &[u8]), usize); 4] =
    [(fixture!("gmove.gif"), 3), (fixture!("gclear.gif"), 1), (fixture!("wmove.webp"), 1), (fixture!("wmoveless.webp"), 1)];

fn all_fixtures() -> impl Iterator<Item = &'static (&'static str, &'static [u8])> {
    PNGS.iter().chain(&BMPS).chain(&JPEGS).chain(&OTHERS).chain(&DRAWINGS).chain(MOVING.iter().map(|m| &m.0))
}

/// The expected pixels for a fixture, from its .rgb file.
fn expected(name: &str) -> Vec<Color> {
    let stem = name.rsplit_once('.').unwrap().0;
    let raw = std::fs::read(format!("{}/src/image/fixtures/{}.rgb", env!("CARGO_MANIFEST_DIR"), stem)).unwrap();
    raw.chunks_exact(3).map(|c| crate::gfx::rgb(c[0], c[1], c[2])).collect()
}

fn decoded(bytes: &[u8]) -> Result<(Info, Vec<Color>), Error> {
    let i = info(bytes)?;
    // Whatever is there before must not matter.
    let mut scratch = vec![0xA5u8; i.scratch];
    let mut out = vec![0x5A5A5A5A; i.w as usize * i.h as usize];
    decode(bytes, &i, &mut scratch, &mut out)?;
    Ok((i, out))
}

fn on_black(px: &[Color]) -> Vec<Color> {
    px.iter().map(|&p| over(p, 0)).collect()
}

/// The mean difference of a colour part.
fn difference(a: &[Color], b: &[Color]) -> f64 {
    let part = |p: Color, s: u32| (p >> s & 0xFF) as i64;
    let total: u64 = a.iter().zip(b).flat_map(|(&a, &b)| [0, 8, 16].map(|s| (part(a, s) - part(b, s)).unsigned_abs())).sum();
    total as f64 / (b.len() * 3) as f64
}

#[test]
fn lossless_fixtures_decode_exactly() {
    for (name, bytes) in PNGS.iter().chain(&BMPS).chain(&OTHERS) {
        let (i, px) = decoded(bytes).unwrap_or_else(|e| panic!("{}: {:?}", name, e));
        let (px, want) = (on_black(&px), expected(name));
        assert_eq!(px.len(), want.len(), "{}", name);
        let bad = px.iter().zip(&want).position(|(a, b)| a != b);
        assert_eq!(bad, None, "{} ({}x{}): first wrong pixel", name, i.w, i.h);
        assert!(is_picture(name) && !i.moving, "{}", name);
    }
}

#[test]
fn jpegs_are_close_to_pil() {
    for (name, bytes) in JPEGS {
        let (i, px) = decoded(bytes).unwrap_or_else(|e| panic!("{}: {:?}", name, e));
        assert_eq!((i.format, i.w, i.h), (Format::Jpeg, 45, 29), "{}", name);
        let mean = difference(&px, &expected(name));
        assert!(mean <= 0.25, "{}: mean difference {}", name, mean);
    }
}

#[test]
fn drawings_are_close_to_librsvg() {
    for (name, bytes) in DRAWINGS {
        let (i, px) = decoded(bytes).unwrap_or_else(|e| panic!("{}: {:?}", name, e));
        let want = expected(name);
        assert_eq!((i.format, px.len()), (Format::Svg, want.len()), "{} is {}x{}", name, i.w, i.h);
        let mean = difference(&on_black(&px), &want);
        assert!(mean <= 1.5, "{}: mean difference {}", name, mean);
    }
}

#[test]
fn drawings_have_the_size_that_is_asked_for() {
    let size = |attrs: &str| info(format!("\u{FEFF} <!-- <svg> -->\n<svg {attrs}/>").as_bytes()).map(|i| (i.w, i.h));
    assert_eq!(size("width='30' height='20.5px'"), Ok((30, 21)));
    assert_eq!(size("width='100%' height='50%' viewBox='0 0 16 9'"), Ok((16, 9)));
    assert_eq!(size("height='18' viewBox='0,0,16,9'"), Ok((32, 18)));
    assert_eq!(size("viewBox='0 0 0 9'"), Ok((300, 150)));
    let (w, h) = size("width='1e9' height='5e8'").unwrap();
    assert!(w <= MAX_SIDE && w.abs_diff(2 * h) <= 4, "{w}x{h}: as big as may be, in its shape");
    let small = b"<svg width='16' height='9'><path d='M0 0H8V9H0z' fill='#123'/></svg>";
    let i = info_filling(small, 100, 100).unwrap();
    assert_eq!((i.w, i.h), (178, 100));
    let mut out = vec![7; 17800];
    decode(small, &i, &mut vec![0xA5; i.scratch], &mut out).unwrap();
    assert_eq!([out[50 * 178 + 88], out[50 * 178 + 89]], [0xFF11_2233, 0], "sharp at any size");
    assert_eq!(info_filling(PNGS[0].1, 1000, 1000), info(PNGS[0].1));
    assert_eq!(info(b"<html><svg/></html>"), Err(Error::NotAnImage));
}

/// What no honest drawing holds must end soon, and well.
#[test]
fn drawings_that_are_traps_end() {
    let draw = |inside: &str| decoded(format!("<svg width='64' height='64'>{inside}</svg>").as_bytes()).map(|(_, px)| px[32 * 64 + 32]);
    // Each name is ten of the one before.
    let mut laughs = String::from("<g id='a0'><rect width='64' height='64'/></g>");
    for i in 1..12 {
        laughs += &format!("<g id='a{i}'>{}</g>", format!("<use href='#a{}'/>", i - 1).repeat(10));
    }
    assert_eq!(draw(&laughs), Err(Error::TooBig));
    assert_eq!(draw("<g id='a'><use href='#a'/><rect width='64' height='64' fill='red'/></g>"), Ok(0xFFFF_0000));
    let deep = |n| "<g opacity='.99' clip-path='url(#c)'>".repeat(n) + "<circle r='99'/>";
    assert_eq!(draw(&deep(10_000)), Ok(0), "too deep is left out");
    assert!(draw(&("<clipPath id='c'><rect width='64' height='64'/></clipPath>".to_string() + &deep(20))).unwrap() >> 24 > 200);
    let gaps = "<path d='M0 0H1e9' stroke='red' stroke-width='9' stroke-dasharray='1e-6'/>";
    assert_eq!(draw(gaps), Err(Error::TooBig));
    assert_eq!(draw(&format!("<path d='M0 0{}'/>", "l9 9 0 1".repeat(70_000))), Err(Error::TooBig), "too many points");
    for d in ["M0 0L1e999 5", "M-1e9-1e9 1e9 1e9-1e9 1e9z", "M0 0A1e9 1e-9 1e9 1 1 1 1", "M", "L1", "zzz", "M1 1a", "M0 0C1 1e9 1e9 1 1 1"] {
        for m in ["scale(1e9)", "matrix(0 0 0 0 0 0)", "rotate(1e30)", "skewX(90)", "scale(1e-30) translate(1e9)", "((((", ")"] {
            let _ = draw(&format!("<path d='{d}' transform='{m}' stroke='url(#a)' stroke-width='1e9' stroke-linecap='round'/>"));
        }
    }
}

/// The pixels of a drawing made to fill `w` x `h`.
fn filling(text: &str, w: u32, h: u32) -> Result<Vec<Color>, Error> {
    let i = info_filling(text.as_bytes(), w, h)?;
    assert_eq!((i.w, i.h), (w, h));
    memory(&i, 0, 200 << 20)?;
    let mut out = vec![7; w as usize * h as usize];
    decode(text.as_bytes(), &i, &mut vec![0xA5; i.scratch], &mut out).map(|_| out)
}

#[test]
fn clips_and_masks_cut_at_any_size() {
    for cut in ["<clipPath id='c'><circle cx='80' cy='45' r='20'/></clipPath><g clip-path='url(#c)'>",
        "<mask id='c'><circle cx='80' cy='45' r='20' fill='#fff'/></mask><g mask='url(#c)'>"] {
        let text = format!("<svg width='160' height='90'><path d='M0 0H160V90H0z' fill='#00f'/>{cut}<path d='M0 0H160V90H0z' fill='red'/></g></svg>");
        for (w, h) in [(160, 90), (2560, 1440), (3840, 2160)] {
            let px = filling(&text, w, h).unwrap();
            let at = |x: u32, y: u32| px[(y * h / 90 * w + x * w / 160) as usize];
            assert_eq!([at(3, 3), at(80, 45), at(63, 45), at(57, 45), at(157, 87)],
                [0xFF00_00FF, 0xFFFF_0000, 0xFFFF_0000, 0xFF00_00FF, 0xFF00_00FF], "{w}x{h}");
        }
    }
    // More of them inside each other than there are layers at full size.
    let deep = "<svg width='160' height='90'><clipPath id='c'><path d='M0 0H80V90H0z'/></clipPath>".to_string()
        + &"<g clip-path='url(#c)' opacity='.99'>".repeat(20) + "<path d='M0 0H160V90H0z'/>" + &"</g>".repeat(20) + "</svg>";
    let px = filling(&deep, 1280, 720).unwrap();
    assert!(px[300 * 1280 + 400] >> 24 > 200 && px[300 * 1280 + 900] == 0);
}

#[test]
fn boxes_inside_a_drawing_cut_off_what_is_outside() {
    let big = "<path d='M-90-90H90V90H-90z' fill='red'/>";
    let symbol = |more: &str| format!("<symbol id='s' viewBox='0 0 10 10' {more}>{big}</symbol><use href='#s' x='10' width='50' height='50'/>");
    for (inside, cut) in [
        (symbol(""), true), (symbol("overflow='visible'"), false), (symbol("style='overflow:visible'"), false),
        (format!("<svg x='10' width='50' height='50'>{big}</svg>"), true),
        (format!("<svg x='10' width='50' height='50' overflow='visible'>{big}</svg>"), false),
        // Of the box around it, and only that, what is inside keeps the edge.
        (format!("<svg x='10' width='50' height='50'><svg width='90' height='90' overflow='visible'>{big}</svg></svg>"), true),
    ] {
        let px = filling(&format!("<svg width='100' height='100'>{inside}<path d='M95 95h5v5h-5z'/></svg>"), 100, 100).unwrap();
        let out = if cut { 0 } else { 0xFFFF_0000 };
        assert_eq!([px[25 * 100 + 30], px[49 * 100 + 59], px[25 * 100 + 60], px[50 * 100 + 30], px[25 * 100 + 9]],
            [0xFFFF_0000, 0xFFFF_0000, out, out, out], "{inside}");
        assert_eq!(px[97 * 100 + 97], OPAQUE, "what comes after is not cut");
    }
}

/// Small files that would take minutes: each is refused, or read once.
#[test]
fn files_made_to_be_slow_end_soon() {
    let soon = |name: &str, file: &[u8], want: Result<(), Error>| {
        let start = std::time::Instant::now();
        assert_eq!(decoded(file).map(|_| ()), want, "{name}");
        // It is a small part of that, even in a build for tests.
        assert!(start.elapsed().as_secs() < 20, "{name}: {:?}", start.elapsed());
    };
    let svg = |s: String| format!("<svg width='64' height='64'>{s}</svg>").into_bytes();
    soon("a prolog without end", ("<!a]".repeat(1 << 18) + "[>").as_bytes(), Err(Error::NotAnImage));
    let classes = format!("<style>{}b{{fill:red}}</style><g class='{}'/>", ".b,".repeat(16_000), "a ".repeat(16_000));
    soon("classes and rules", &svg(classes), Err(Error::TooBig));
    let ids = format!("<g x='{}'/>{}", "a".repeat(1 << 20), format!("<use href='#{}b'/>", "a".repeat(20_000)).repeat(20));
    soon("names nearly there", &svg(ids), Ok(()));
    let quotes = format!("<g x=\"{}\"/>{}", "'".repeat(1 << 18), format!("<use href=\"#{}b\"/>", "'".repeat(20_000)).repeat(20));
    soon("quotes nearly there", &svg(quotes), Ok(()));
    let dash = "<path stroke='red' stroke-linecap='round' stroke-width='9999' stroke-dasharray='1 0' d='M0-99999H1000000'/>";
    soon("round caps outside", &svg(dash.into()), Err(Error::TooBig));
    let turns = format!("<g id='q' transform='{}'/>{}", "rotate(1)".repeat(20_000), "<use href='#q'/>".repeat(2_000));
    soon("turns", &svg(turns), Err(Error::TooBig));

    // 2000 strips of one row that are all the same bytes, which say nothing.
    let rows = 2000u32;
    let data = 126 + 8 * rows;
    let mut tiff = b"II*\0\x08\0\0\0\x09\0".to_vec();
    for (tag, count, value) in [(256u16, 1, 1), (257, 1, rows), (258, 1, 8), (259, 1, 32773), (262, 1, 1), (273, rows, 126),
        (277, 1, 1), (278, 1, 1), (279, rows, 126 + 4 * rows)] {
        tiff.extend(tag.to_le_bytes().iter().chain(&[4, 0]));
        tiff.extend([count, value].iter().flat_map(|v: &u32| v.to_le_bytes()));
    }
    tiff.resize(126, 0);
    let alone = |empty: u32| [data, empty + 2].into_iter().flat_map(move |v| std::iter::repeat_n(v.to_le_bytes(), rows as usize).flatten());
    let whole = |empty: u32| [tiff.clone(), alone(empty).collect(), vec![0x80; empty as usize], vec![0, 0x55]].concat();
    soon("strips that share many bytes", &whole(1 << 20), Err(Error::Damaged));
    soon("strips that share a few", &whole(4), Ok(()));

    // Scans that only say that each block has nothing more.
    let scans = |n: usize| {
        let mut b = [&[0xFF, 0xD8, 0xFF, 0xDB, 0, 67, 0][..], &[1; 64], &[0xFF, 0xC2, 0, 11, 8, 4, 0, 4, 0, 1, 1, 0x11, 0],
            &[0xFF, 0xC4, 0, 20, 0x10, 1], &[0; 15], &[0xE0]].concat();
        for _ in 0..n {
            // 128 x 128 blocks: the code for 2^14 of them, and no more.
            b.extend([0xFF, 0xDA, 0, 8, 1, 1, 0, 1, 63, 0x10, 0, 1]);
        }
        b.extend([0xFF, 0xD9]);
        b
    };
    soon("many scans", &scans(250), Err(Error::Damaged));
    soon("some scans", &scans(20), Ok(()));
}

#[test]
fn a_tiff_need_not_say_how_long_strips_are() {
    for (name, bytes) in OTHERS.iter().filter(|f| f.0.ends_with(".tif")) {
        let mut b = bytes.to_vec();
        let dir = le32(&b, 4).unwrap() as usize;
        let at = (0..).map(|e| dir + 2 + 12 * e).find(|&at| le16(&b, at) == Ok(279)).unwrap();
        b[at..at + 2].copy_from_slice(&[0xE7, 0xFF]);
        assert!(on_black(&decoded(&b).unwrap().1) == expected(name), "{name}");
    }
}

#[test]
fn moving_pictures_show_every_frame() {
    for ((name, bytes), turns) in MOVING {
        let i = info(bytes).unwrap();
        assert!(i.moving, "{}", name);
        let (mut scratch, mut out) = (vec![0xA5u8; i.scratch], vec![7; i.w as usize * i.h as usize]);
        let (mut play, mut frames, mut times) = (Play::default(), Vec::new(), Vec::new());
        while let Some(ms) = next(bytes, &i, &mut play, &mut scratch, &mut out).unwrap() {
            frames.extend(on_black(&out));
            times.push(ms);
        }
        let last = out.clone();
        assert_eq!(next(bytes, &i, &mut play, &mut scratch, &mut out), Ok(None), "{} has ended", name);
        assert!(out == last);
        assert!(frames == expected(name).repeat(turns), "{}", name);
        assert_eq!(decoded(bytes).unwrap().1.iter().map(|&p| over(p, 0)).collect::<Vec<_>>(), frames[..out.len()], "{}", name);
        if name == "gmove.gif" {
            assert_eq!(times[..5], [50, 100, 70, 80, 90], "no time is browsers' 100 ms");
        }
    }
}

#[test]
fn unsupported_kinds_say_so() {
    let mut jpg = JPEGS[0].1.to_vec();
    let sof = jpg.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
    jpg[sof + 1] = 0xC9;
    assert_eq!(info(&jpg), Err(Error::Unsupported("arithmetic-coded JPEG is not supported")));
    assert_eq!(info(b"hello, world").unwrap_err().message(), "not a picture arcane knows");
    assert_eq!(info(b"GIF89a\x04\0\x04\0\0\0\0"), Err(Error::Damaged));
    assert_eq!(info(b""), Err(Error::NotAnImage));
}

#[test]
fn scratch_sizes() {
    let png = info(PNGS[0].1).unwrap();
    assert_eq!(png.scratch, 30 * (1 + 40 * 3));
    assert_eq!(info(BMPS[0].1).unwrap().scratch, 0);
    // 4:2:0 at 45 wide: 3 MCUs of 16x16 luma, and 8x8 for each chroma,
    // and a line before them.
    assert_eq!(info(JPEGS[0].1).unwrap().scratch, 48 * 17 + 2 * 24 * 9);
}

#[test]
fn short_buffers_give_no_room() {
    for (name, bytes) in all_fixtures() {
        let i = info(bytes).unwrap();
        let n = i.w as usize * i.h as usize;
        let mut scratch = vec![0u8; i.scratch];
        let mut out = vec![0; n - 1];
        assert_eq!(decode(bytes, &i, &mut scratch, &mut out), Err(Error::NoRoom), "{}", name);
        if i.scratch > 0 {
            let mut out = vec![0; n];
            assert_eq!(decode(bytes, &i, &mut scratch[1..], &mut out), Err(Error::NoRoom), "{}", name);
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

/// Decodes whatever `bytes` hold, all frames; only a panic fails.
fn try_decode(bytes: &[u8]) {
    let Ok(i) = info(bytes) else { return };
    assert!(i.w <= MAX_SIDE && i.h <= MAX_SIDE && i.w as u64 * i.h as u64 <= MAX_PIXELS);
    // As the users of this do: what is said to need too much is not tried.
    if memory(&i, bytes.len() as u64, 16 << 20).is_err() {
        return;
    }
    let mut scratch = vec![0xA5u8; i.scratch];
    let mut out = vec![0; i.w as usize * i.h as usize];
    let _ = decode(bytes, &i, &mut scratch, &mut out);
    let mut play = Play::default();
    for _ in 0..20 {
        if !matches!(next(bytes, &i, &mut play, &mut scratch, &mut out), Ok(Some(_))) {
            break;
        }
    }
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
    let small = Info { format: Format::Png, w: 1280, h: 800, scratch: 1280 * 800 * 4, moving: false };
    assert_eq!(super::memory(&small, 32 * 1024, 120 << 20), Ok(()));
    assert_eq!(super::memory(&small, 32 * 1024, 14 << 20), Err(Error::NoRoom), "half of what is free at most");
    let huge = Info { format: Format::Bmp, w: 8192, h: 4096, scratch: 0, moving: false };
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
    assert!(px.iter().all(|&p| p == 0xFF808080), "{:06x}", px[0]);
}

#[test]
fn a_webcams_jpeg_has_no_huffman_tables() {
    // PIL's are the usual ones: without them it is the same picture.
    let whole = include_bytes!("fixtures/j422.jpg");
    let (mut bare, mut at) = (whole[..2].to_vec(), 2);
    while whole[at + 1] != 0xDA {
        let end = at + 2 + u16::from_be_bytes([whole[at + 2], whole[at + 3]]) as usize;
        if whole[at + 1] != 0xC4 {
            bare.extend_from_slice(&whole[at..end]);
        }
        at = end;
    }
    bare.extend_from_slice(&whole[at..]);
    assert!(bare.len() < whole.len() && decoded(&bare).unwrap().1 == decoded(whole).unwrap().1);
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

/// Pixels that pack well in places and not at all in others.
fn screen(w: usize, h: usize) -> Vec<Color> {
    let mut seed = 9u32;
    (0..w * h).map(|i| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        match (i % w / 20 + i / w / 9) % 3 {
            0 => 0x0E1420,
            1 => (i % w * 3 + i / w) as u32 * 0x010101 & 0xFF_FFFF,
            _ => seed >> 8,
        }
    }).collect()
}

#[test]
fn a_written_png_reads_back() {
    for (w, h) in [(1, 1), (5, 3), (300, 2), (641, 480)] {
        let px = screen(w, h);
        let (mut scratch, mut file) = (vec![0xEE; png::write_scratch(w, h)], vec![0xEE; png::size_max(w, h)]);
        let n = png::write(&px, w, &mut scratch, &mut file).unwrap();
        assert_eq!(png::write(&px, w, &mut scratch, &mut file[..n - 1]), Err(Error::NoRoom));
        assert_eq!(png::write(&px, w, &mut scratch, &mut file[..n]), Ok(n));
        let (i, out) = decoded(&file[..n]).unwrap();
        assert_eq!((i.format, i.w as usize, i.h as usize), (Format::Png, w, h));
        assert!(on_black(&out) == px, "{w}x{h}");
        assert_eq!(&file[n - 12..n], b"\0\0\0\0IEND\xAE\x42\x60\x82", "as in every PNG file");
    }
}

#[test]
fn packed_bytes_unpack() {
    let mut scratch = vec![0xEE; deflate::SCRATCH];
    let noise: Vec<u8> = screen(300, 300).iter().flat_map(|p| p.to_le_bytes()).collect();
    let words: Vec<u8> = (0..40_000u32).flat_map(|i| format!("{} ", i * i % 1000).into_bytes()).collect();
    let one: Vec<u8> = (0..150_000u32).map(|i| (i / 40_000) as u8).collect();
    for (src, most) in [(&b""[..], 11), (b"a", 12), (&noise, noise.len()), (&words, words.len() / 2), (&one, 600)] {
        let mut file = vec![0xEE; deflate::size_max(src.len())];
        let n = deflate::zlib(src, &mut scratch, &mut file).unwrap();
        assert!(n <= most, "{} bytes in {}", src.len(), n);
        let mut out = vec![0; src.len()];
        assert_eq!(inflate::zlib(file[..n].iter().copied(), &mut out), Ok(src.len()));
        assert!(out == src);
    }
}
