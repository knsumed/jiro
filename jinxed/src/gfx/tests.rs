use super::*;

pub mod texts;

const BG: Color = 0x101010;
const FG: Color = 0xF0F0F0;

fn canvas(px: &mut Vec<Color>, w: usize, h: usize) -> Canvas<'_> {
    px.clear();
    px.resize(w * h, BG);
    Canvas::new(px, w, h)
}

fn count(c: &Canvas, colour: Color) -> usize {
    c.pixels().iter().filter(|&&p| p == colour).count()
}

#[test]
fn rects() {
    let a = Rect::new(0, 0, 10, 10);
    assert_eq!(a.intersect(Rect::new(5, 5, 10, 10)), Rect::new(5, 5, 5, 5));
    assert!(a.intersect(Rect::new(10, 0, 5, 5)).is_empty(), "touching is not overlapping");
    assert!(a.intersect(Rect::new(20, 20, 5, 5)).is_empty());
    assert_eq!(a.union(Rect::new(20, 20, 5, 5)), Rect::new(0, 0, 25, 25));
    assert_eq!(Rect::EMPTY.union(a), a);
    assert!(a.contains(9, 9) && !a.contains(10, 9));
    assert_eq!(a.inset(2), Rect::new(2, 2, 6, 6));
}

#[test]
fn fill_clips_at_every_edge() {
    let mut px = Vec::new();
    let mut c = canvas(&mut px, 8, 6);
    c.fill(Rect::new(-5, -5, 7, 7), FG);
    assert_eq!(count(&c, FG), 4);
    c.fill(Rect::new(6, 4, 50, 50), FG);
    assert_eq!(count(&c, FG), 8);
    c.fill(Rect::new(100, 100, 5, 5), FG);
    c.fill(Rect::new(-100, 0, 5, 5), FG);
    assert_eq!(count(&c, FG), 8);
}

#[test]
fn the_clip_rectangle_holds() {
    let mut px = Vec::new();
    let mut c = canvas(&mut px, 8, 8);
    c.set_clip(Rect::new(2, 2, 2, 2));
    c.fill(c.bounds(), FG);
    c.disc(4, 4, 10, FG);
    c.line(0, 0, 7, 7, FG);
    assert_eq!(count(&c, FG), 4);
    assert_eq!(c.get(2, 2), FG);
    assert_eq!(c.get(4, 4), BG);
}

#[test]
fn blend_ends_and_middle() {
    assert_eq!(blend(0x000000, 0xFFFFFF, 0), 0x000000);
    assert_eq!(blend(0x000000, 0xFFFFFF, 255), 0xFFFFFF);
    assert_eq!(blend(0x000000, 0xFF8000, 128), 0x804000);
}

#[test]
fn masks_blend_by_coverage() {
    let mut px = Vec::new();
    let mut c = canvas(&mut px, 4, 1);
    let file = [3, 0, 1, 0, 0, 128, 255];
    let m = Mask::from_a8(&file);
    assert_eq!((m.w, m.h), (3, 1));
    c.mask(0, 0, &m, FG, 255);
    assert_eq!(c.get(0, 0), BG);
    assert_eq!(c.get(1, 0), blend(BG, FG, 128));
    assert_eq!(c.get(2, 0), FG);
    assert_eq!(c.get(3, 0), BG);
}

#[test]
fn a_short_mask_file_is_empty() {
    assert_eq!(Mask::from_a8(&[3, 0, 3, 0, 1, 2]).w, 0);
    assert_eq!(Mask::from_a8(&[1]).w, 0);
}

#[test]
fn masks_clip_and_scale() {
    let mut px = Vec::new();
    let mut c = canvas(&mut px, 4, 4);
    let file = [2, 0, 2, 0, 255, 255, 255, 255];
    let m = Mask::from_a8(&file);
    c.mask(-1, -1, &m, FG, 255);
    assert_eq!(count(&c, FG), 1);
    c.mask(3, 3, &m, FG, 255);
    assert_eq!(count(&c, FG), 2);
    let mut c = canvas(&mut px, 4, 4);
    c.mask_2x(0, 0, &m, FG, 255);
    assert_eq!(count(&c, FG), 16);
}

fn font_file() -> Vec<u8> {
    // 224 glyphs: each is solid in column 0 of its first row only, with
    // glyph k marked by k in column 1, so tests can tell them apart.
    let mut f = vec![8, 0, 0, 14];
    for k in 0..224u8 {
        for row in 0..16 {
            let mut line = [0u8; 8];
            if row == 0 {
                line[0] = 255;
                line[1] = k;
            }
            f.extend_from_slice(&line);
        }
    }
    f
}

#[test]
fn text_advances_by_cells() {
    let file = font_file();
    let font = Font::new(Mask::from_a8(&file));
    let mut px = Vec::new();
    let mut c = canvas(&mut px, 40, 16);
    assert_eq!(c.text(0, 0, "abc", FG, &font), 24);
    assert_eq!((c.get(0, 0), c.get(8, 0), c.get(16, 0)), (FG, FG, FG));
    assert_eq!(c.get(1, 0), blend(BG, FG, (b'a' - 0x20) as u8));
    assert_eq!(count(&c, FG), 3);
}

#[test]
fn unknown_characters_draw_the_fallback() {
    let file = font_file();
    let font = Font::new(Mask::from_a8(&file));
    let mut px = Vec::new();
    let mut c = canvas(&mut px, 16, 16);
    c.text(0, 0, "日é", FG, &font);
    assert_eq!(c.get(1, 0), blend(BG, FG, 223));
    assert_eq!(c.get(9, 0), blend(BG, FG, 95 + 0x69));
}

#[test]
fn look_alikes_draw_as_ascii() {
    let file = font_file();
    let font = Font::new(Mask::from_a8(&file));
    let mut px = Vec::new();
    let mut c = canvas(&mut px, 56, 16);
    // A thin space, a no-break space, a minus, a prime, two of them, a hyphen.
    c.text(0, 0, "\u{2009}\u{a0}−′″‐\u{202f}", FG, &font);
    let at = |k: i32| c.get(k * 8 + 1, 0);
    assert_eq!((at(0), at(1), at(6)), (BG, BG, BG));
    assert_eq!(at(2), blend(BG, FG, b'-' - 0x20));
    assert_eq!(at(3), blend(BG, FG, b'\'' - 0x20));
    assert_eq!(at(4), blend(BG, FG, b'"' - 0x20));
    assert_eq!(at(5), blend(BG, FG, b'-' - 0x20));
}

#[test]
fn big_text_has_scanlines() {
    let mut file = vec![8, 0, (99 * 16) as u8, ((99 * 16) >> 8) as u8];
    file.extend(std::iter::repeat(255).take(8 * 16 * 99));
    let font = Font::new(Mask::from_a8(&file));
    let mut px = Vec::new();
    let mut c = canvas(&mut px, 16, 32);
    assert_eq!(c.text_2x(0, 0, "x", FG, &font), 16);
    for y in 0..32 {
        let want = if y % 3 == 2 { BG } else { FG };
        assert_eq!(c.get(5, y), want, "row {y}");
    }
}

#[test]
fn a_diagonal_line_is_exactly_its_pixels() {
    let mut px = Vec::new();
    let mut c = canvas(&mut px, 6, 6);
    c.line(0, 0, 3, 3, FG);
    assert_eq!(count(&c, FG), 4);
    for k in 0..4 {
        assert_eq!(c.get(k, k), FG);
    }
    assert_eq!(count(&c, BG), 32);
}

#[test]
fn a_flat_line_and_a_half_pixel_line() {
    let mut px = Vec::new();
    let mut c = canvas(&mut px, 6, 4);
    c.line(5, 1, 0, 1, FG);
    assert_eq!(count(&c, FG), 6);
    let mut c = canvas(&mut px, 6, 4);
    // Halfway between rows 1 and 2: both half covered.
    c.line_fx(128, 2 * 256, 5 * 256 + 128, 2 * 256, FG);
    assert_eq!(c.get(3, 1), blend(BG, FG, 128));
    assert_eq!(c.get(3, 2), blend(BG, FG, 127));
}

#[test]
fn a_disc_is_round_and_solid() {
    let mut px = Vec::new();
    let mut c = canvas(&mut px, 21, 21);
    c.disc(10, 10, 5, FG);
    assert_eq!(c.get(10, 10), FG);
    assert_eq!(c.get(10, 6), FG);
    assert_eq!(c.get(10, 16), BG);
    assert_eq!(c.get(14, 14), BG, "corner of the box is outside");
    let solid = count(&c, FG) as i32;
    assert!((60..=90).contains(&solid), "about pi*25 solid pixels, got {solid}");
}

#[test]
fn frame_and_shadow() {
    let mut px = Vec::new();
    let mut c = canvas(&mut px, 5, 5);
    c.frame(c.bounds(), FG);
    assert_eq!(count(&c, FG), 16);
    c.fill_alpha(Rect::new(2, 2, 1, 1), 0, 255);
    assert_eq!(c.get(2, 2), 0);
}

#[test]
fn images_clip() {
    let mut px = Vec::new();
    let mut c = canvas(&mut px, 4, 4);
    let img: Vec<Color> = (0..9).collect();
    c.image(2, 2, 3, 3, &img);
    assert_eq!((c.get(2, 2), c.get(3, 2), c.get(2, 3), c.get(3, 3)), (0, 1, 3, 4));
    c.image(-1, -1, 3, 3, &img);
    assert_eq!(c.get(0, 0), 4);
    c.image(0, 0, 3, 3, &img[..5]);
    assert_eq!(c.get(0, 0), 4, "too few pixels: nothing drawn");
}

#[test]
fn copy_between_canvases() {
    let mut a = Vec::new();
    let mut b = Vec::new();
    let mut src = canvas(&mut a, 4, 4);
    src.fill(src.bounds(), FG);
    let mut dst = canvas(&mut b, 4, 4);
    dst.copy_from(&src, Rect::new(1, 1, 10, 2));
    assert_eq!(count(&dst, FG), 6);
}

#[test]
fn square_roots() {
    assert_eq!(isqrt(0), 0);
    assert_eq!(isqrt(1), 1);
    assert_eq!(isqrt(15), 3);
    assert_eq!(isqrt(16), 4);
    assert_eq!(isqrt(u32::MAX as u64 * 4), 131071);
}

#[test]
fn a_padded_screen_keeps_its_padding() {
    let mut src = vec![0x112233; 4 * 3];
    let mut dst = vec![0xAAAAAA; 6 * 3];
    let s = Canvas::new(&mut src, 4, 3);
    let mut d = Canvas::with_stride(&mut dst, 4, 3, 6);
    d.copy_from(&s, Rect::new(0, 0, 4, 3));
    for y in 0..3 {
        assert_eq!(&dst[y * 6..y * 6 + 4], &[0x112233; 4]);
        assert_eq!(&dst[y * 6 + 4..y * 6 + 6], &[0xAAAAAA; 2]);
    }
}

#[test]
fn a_red_first_screen_gets_its_bytes_swapped() {
    let mut src = vec![0x00e8331c; 2];
    let mut dst = vec![0; 2];
    let s = Canvas::new(&mut src, 2, 1);
    Canvas::new(&mut dst, 2, 1).copy_from_rgb(&s, Rect::new(0, 0, 2, 1));
    assert_eq!(dst, [0x001c33e8; 2]);
}

#[test]
fn update_finds_what_changed() {
    let mut px = vec![0u32; 5 * 4];
    let mut data = vec![0u8; 5 * 4 * 4];
    assert_eq!(update(&mut px, 5, &data, false), Rect::EMPTY);
    // The unused byte is not a change.
    data[3] = 255;
    assert_eq!(update(&mut px, 5, &data, false), Rect::EMPTY);
    data[4 * (5 + 3)] = 1;
    data[4 * (2 * 5 + 1) + 2] = 2;
    assert_eq!(update(&mut px, 5, &data, false), Rect::new(1, 1, 3, 2));
    assert_eq!((px[5 + 3], px[2 * 5 + 1]), (1, 0x020000));
    assert_eq!(px.iter().filter(|&&p| p != 0).count(), 2);
    assert_eq!(update(&mut px, 5, &data, false), Rect::EMPTY);
    data.fill(255);
    assert_eq!(update(&mut px, 5, &data, false), Rect::new(0, 0, 5, 4));
    assert!(px.iter().all(|&p| p == 0xFFFFFF));
}

#[test]
fn an_image_over_glass() {
    let mut px = [0x808080; 4];
    let mut c = Canvas::new(&mut px, 4, 1);
    // Solid; all glass; half; more light than there can be.
    c.image_over(0, 0, 4, 1, &[0x112233, 0xFF00_0000, 0x8010_2030, 0xFFFF_FFFF]);
    assert_eq!(px, [0x112233, 0x808080, 0x506070, 0xffffff]);
    let data = [1, 2, 3, 4];
    let mut one = [0];
    update(&mut one, 1, &data, false);
    assert_eq!(one, [0x030201]);
    update(&mut one, 1, &data, true);
    assert_eq!(one, [0x04030201]);
}

#[test]
fn the_characters_of_terminals() {
    let more = include_bytes!("../../assets/font-more.a4");
    let font = Font::new(Mask::from_a8(include_bytes!("../../assets/font.a8"))).with(more);
    let row = |c: &[u8; GLYPH], y: usize| c[y * 8..(y + 1) * 8].to_vec();
    let of = |s: &str| font.cell(&cell_of(s));
    // Lines reach the sides of their cell: they join the next one.
    assert_eq!(row(&of("─"), 7), [255; 8]);
    assert!((0..16).all(|y| of("│")[y * 8 + 3] == 255));
    assert_eq!(row(&of("┌"), 7), [0, 0, 0, 255, 255, 255, 255, 255]);
    assert_eq!(of("█"), [255; GLYPH]);
    let fallback = of("\u{e000}");
    assert_eq!(fallback, of("日"));
    for c in "ĀłαΩЖщ←→⇒≤√●✓⣿╬╭▒№₽".chars() {
        assert_ne!(of(c.encode_utf8(&mut [0; 4])), fallback, "{c}");
    }
    // Cut short: the first font's `?`, and no panic.
    for n in 0..200 {
        Font::new(Mask::EMPTY).with(&more[..n]).cell(&cell_of("─"));
    }
}

#[test]
fn weights_and_lines_of_a_cell() {
    let font = Font::new(Mask::from_a8(include_bytes!("../../assets/font.a8")));
    let plain = cell_of("l");
    let with = |flag| {
        let mut c = plain;
        c.flags(flag, 0);
        font.cell(&c)
    };
    let ink = |c: [u8; GLYPH]| c.iter().map(|&v| v as u32).sum::<u32>();
    let l = font.cell(&plain);
    assert!(ink(with(screen::BOLD)) > ink(l) && with(screen::ITALIC) != l);
    assert_eq!(with(screen::UNDERLINE)[14 * 8..15 * 8], [255; 8]);
    assert_eq!(with(screen::STRIKE)[8 * 8..9 * 8], [255; 8]);
    assert_eq!(with(screen::TAIL), [0; GLYPH]);
}

fn cell_of(s: &str) -> Cell {
    let mut cells: Box<screen::Cells> = vec![Cell::default(); screen::MAX_COLS * screen::MAX_ROWS].try_into().unwrap();
    screen::Screen::sizable(&mut cells).write_str(s);
    cells[0]
}

#[test]
fn mixing_two_colours_at_once_is_as_one_by_one() {
    let each = |f: &dyn Fn(i32, i32) -> i32, a: Color, b: Color| {
        [16, 8, 0].map(|s| (f((a >> s & 0xFF) as i32, (b >> s & 0xFF) as i32) as u32) << s).iter().sum::<u32>()
    };
    for i in 0..=255u32 {
        for a in 0..=255 {
            let (bg, fg) = (i << 16 | (255 - i) << 8 | i * 7 % 256, a << 16 | i << 8 | (a * 31 + i) % 256);
            let k = a as i32;
            assert_eq!(blend(bg | 0xAB00_0000, fg | 0xCD00_0000, a as u8), each(&|b, f| (b * (255 - k) + f * k + 127) / 255, bg, fg));
            assert_eq!(scale_add(bg | 0xAB00_0000, a, fg | 0xCD00_0000), each(&|d, s| (s + (d * k + 127) / 255).min(255), bg, fg));
            assert_eq!(lighten(bg, k), each(&|b, _| (b + k).min(255), bg, 0));
            assert_eq!(lighten(bg, -k), each(&|b, _| (b - k).max(0), bg, 0));
        }
    }
}

#[test]
fn a_region_holds_all_that_was_added() {
    let mut r = Region::EMPTY;
    r.add(Rect::EMPTY);
    assert!(r.is_empty());
    let (a, b) = (Rect::new(0, 0, 1280, 30), Rect::new(300, 700, 600, 80));
    for p in [a, b] {
        r.add(p);
    }
    assert_eq!(r.iter().count(), 2, "far apart");
    r.add(Rect::new(310, 710, 20, 20));
    assert_eq!(r.iter().count(), 2, "in one already");
    assert_eq!(r.all(), a.union(b));
    // More than there is room for.
    let all: Vec<Rect> = (0..40).map(|i| Rect::new(i * 97 % 1200, i * 61 % 700, 10 + i, 20)).collect();
    all.iter().for_each(|&p| r.add(p));
    for p in all.iter().chain([&a, &b]) {
        assert!(r.iter().any(|q| q.intersect(*p) == *p), "{p:?}");
    }
}

#[test]
fn an_image_over_is_as_pixel_by_pixel() {
    // Glass with nothing on it, but for a few pixels of each kind.
    let px: Vec<u32> = (0..61 * 9u32).map(|i| match i % 37 {
        5 => 0x0012_3456,
        6 | 30 => 0x8010_2030,
        _ => 0xFF00_0000,
    }).collect();
    let back: Vec<Color> = (0..80 * 12u32).map(|i| i.wrapping_mul(0x9E37_79B1) & 0xFF_FFFF).collect();
    for x in -9..9 {
        let mut out = back.clone();
        Canvas::new(&mut out, 80, 12).image_over(x, 1, 61, 9, &px);
        for (i, &o) in out.iter().enumerate() {
            let (at, y) = (i as i32 % 80 - x, i as i32 / 80 - 1);
            let want = if (0..61).contains(&at) && (0..9).contains(&y) {
                let p = px[(y * 61 + at) as usize];
                if p >> 24 == 0 { p } else { scale_add(back[i], p >> 24, p) }
            } else {
                back[i]
            };
            assert_eq!(o, want, "{x}: {i}");
        }
    }
}

#[test]
fn covered_two_at_a_time() {
    let from: Vec<Color> = (0..99u32).map(|i| i.wrapping_mul(0x9E37_79B1) & 0xFF_FFFF).collect();
    for (a, c) in (0..=255).flat_map(|a| [0, 0xFFFFFF, 0x3D91F2].map(|c| (a, c))) {
        let mut px = from.clone();
        Canvas::new(&mut px, 99, 1).fill_alpha(Rect::new(3, 0, 95, 1), c, a);
        for (i, &p) in px.iter().enumerate() {
            assert_eq!(p, if (3..98).contains(&i) { blend(from[i], c, a) } else { from[i] });
        }
    }
}

#[test]
fn round_boxes_are_as_pixel_by_pixel() {
    let back: Vec<Color> = (0..70 * 60u32).map(|i| i.wrapping_mul(0x9E37_79B1) & 0xFF_FFFF).collect();
    for (r, radius) in [(Rect::new(5, 6, 50, 40), 9), (Rect::new(-4, 50, 31, 17), 40), (Rect::new(20, 20, 8, 1), 5), (Rect::new(3, 3, 9, 9), 0), (Rect::new(9, 9, 0, 5), 3)] {
        for (a, clip) in [(255, Rect::new(0, 0, 70, 60)), (110, Rect::new(8, 9, 30, 44))] {
            let (mut px, mut off) = (back.clone(), back.clone());
            let mut c = Canvas::new(&mut px, 70, 60);
            c.set_clip(clip);
            c.round(r, radius, 0x4080FF, a);
            let mut c = Canvas::new(&mut off, 70, 60);
            c.set_clip(clip);
            c.round_off(r, radius, 0x4080FF);
            for (i, &b) in back.iter().enumerate() {
                let (x, y) = (i as i32 % 70, i as i32 / 70);
                let part = if clip.contains(x, y) && r.contains(x, y) { cover(x - r.x, y - r.y, r.w, r.h, radius) as u32 } else { 0 };
                assert_eq!(px[i], blend(b, 0x4080FF, (part * a as u32 / 255) as u8), "{r:?} {x},{y}");
                let left = if clip.contains(x, y) && r.contains(x, y) { 255 - part } else { 0 };
                assert_eq!(off[i], blend(b, 0x4080FF, left as u8), "{r:?} {x},{y}");
            }
        }
    }
}
