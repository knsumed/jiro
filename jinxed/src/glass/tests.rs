use super::*;

const W: usize = 200;
const H: usize = 120;

fn scratch() -> Scratch {
    Scratch::new(Box::leak(vec![0; scratch_len(W as i32, H as i32)].into_boxed_slice()))
}

fn clear(r: Rect) -> Pane {
    Pane { r, radius: 20, bezel: 20, depth: 24, soft: 0, tint: 0, opacity: 0, light: 0 }
}

/// Black left of x = `at`, white from there.
fn edge(at: usize) -> Vec<Color> {
    (0..W * H).map(|i| if i % W < at { 0 } else { 0xFFFFFF }).collect()
}

#[test]
fn the_rim_bends_as_snells_law_says() {
    let p = clear(Rect::new(0, 0, 200, 100));
    let got = profile(&p);
    for i in (0..=STEPS).step_by(4) {
        let k = 1.0 - i as f64 / STEPS as f64;
        let body = (1.0 - k.powi(4)).max(1.0 / 4096.0);
        let slope = (k.powi(3) / body.powf(0.75)).min(6.0) * 24.0 / 20.0;
        let nz = 1.0 / (1.0 + slope * slope).sqrt();
        let nx = slope * nz;
        let thick = 24.0 * (0.35 + 0.65 * body.powf(0.25)) * 1.9;
        for (c, ior) in [1.45, 1.5, 1.55f64].into_iter().enumerate() {
            let eta = 1.0 / ior;
            let along = eta * nz - (1.0 - eta * eta * (1.0 - nz * nz)).sqrt();
            let want = along * nx / (eta - along * nz).max(0.15) * thick * 16.0;
            assert!((got[i].off[c] as f64 - want).abs() < 4.0, "step {i} colour {c}: {} for {want}", got[i].off[c]);
        }
    }
    assert_eq!(got[STEPS].off, [0; 3], "flat inside");
    assert!(got[8].off[2] < got[8].off[0], "blue bends more than red: {:?}", got[8].off);
}

#[test]
fn the_middle_is_as_what_is_behind_and_the_rim_is_not() {
    let mut px: Vec<Color> = (0..W * H).map(|i| (i % W) as u32 * 0x010101).collect();
    let before = px.clone();
    let r = Rect::new(20, 10, 160, 100);
    pane(&mut Canvas::new(&mut px, W, H), r, &clear(r), &mut scratch());
    let grey = |p: Color| (p & 0xFF) as i32;
    let at = |x: usize| 60 * W + x;
    assert!((grey(px[at(100)]) - 100).abs() <= 2, "{:06x}", px[at(100)]);
    assert!(grey(px[at(24)]) > 24 + 6, "the left rim shows what is further in: {:06x}", px[at(24)]);
    assert!(grey(px[at(175)]) < 175 - 6, "the right one too: {:06x}", px[at(175)]);
    assert_eq!(px[at(19)], before[at(19)], "nothing outside");
    assert_eq!(px[10 * W + 20], before[10 * W + 20], "nor outside a round corner");
}

#[test]
fn colours_come_apart_at_the_rim_only() {
    let mut px = edge(34);
    let r = Rect::new(20, 10, 160, 100);
    pane(&mut Canvas::new(&mut px, W, H), r, &clear(r), &mut scratch());
    let split = |x: usize| {
        let p = px[60 * W + x];
        (p >> 16 & 0xFF).abs_diff(p & 0xFF)
    };
    assert!((20..40).map(split).max() > Some(8), "red and blue part");
    assert!((45..150).map(split).max() == Some(0));
}

#[test]
fn a_part_is_drawn_as_the_whole() {
    let r = Rect::new(-10, 30, 120, 100);
    let p = Pane { soft: 2, opacity: 90, tint: 0x203050, light: 256, ..clear(r) };
    let mut whole = edge(50);
    pane(&mut Canvas::new(&mut whole, W, H), r, &p, &mut scratch());
    let mut part = edge(50);
    let mut c = Canvas::new(&mut part, W, H);
    let clip = Rect::new(5, 40, 60, 33);
    c.set_clip(clip);
    pane(&mut c, r, &p, &mut scratch());
    let back = edge(50);
    for y in 0..H {
        for x in 0..W {
            let want = if clip.contains(x as i32, y as i32) { whole[y * W + x] } else { back[y * W + x] };
            assert_eq!(part[y * W + x], want, "{x},{y}");
        }
    }
}

#[test]
fn odd_panes_do_not_panic() {
    for (x, y, w, h) in [(0, 0, 1, 1), (-50, -50, 60, 60), (190, 110, 90, 90), (0, 0, 200, 3), (300, 300, 9, 9), (5, 5, 0, 9)] {
        let mut px = edge(9);
        let r = Rect::new(x, y, w, h);
        let mut c = Canvas::new(&mut px, W, H);
        pane(&mut c, r, &Pane { light: 256, ..clear(r) }, &mut scratch());
        shadow(&mut c, r, 20, 120);
    }
    // Larger than the scratch: only a tint.
    let mut px = edge(9);
    let r = Rect::new(0, 0, 200, 120);
    let tiny = &mut Scratch::new(Box::leak(vec![0; 8].into_boxed_slice()));
    pane(&mut Canvas::new(&mut px, W, H), r, &clear(r), tiny);
}

#[test]
fn a_shadow_fades_and_stays_outside() {
    let mut px = vec![0xFFFFFF; W * H];
    let r = Rect::new(50, 30, 100, 50);
    shadow(&mut Canvas::new(&mut px, W, H), r, 10, 120);
    assert_eq!(px[50 * W + 100], 0xFFFFFF);
    assert!(px[82 * W + 100] < px[95 * W + 100], "darker near");
    assert_eq!(px[50 * W + 10], 0xFFFFFF);
}

#[test]
fn icons() {
    let room = || -> &'static mut [u32] { Box::leak(vec![0u32; ICON * ICON].into_boxed_slice()) };
    let mut file = b"ICON".to_vec();
    // Half covered, and more red than a half covered pixel can have.
    file.extend([0, 0, 255, 128].repeat(ICON * ICON));
    let i = Icon::read(&file, room()).unwrap();
    let mut px = vec![0x0000FF; W * H];
    i.draw(&mut Canvas::new(&mut px, W, H), -4, 100, 48);
    assert_eq!(px[110 * W + 10], 0x80007F);
    assert_eq!(px[110 * W + 44], 0x0000FF, "not past its right edge");
    assert!(Icon::read(&file[..file.len() - 1], room()).is_none());
    assert!(Icon::read(b"PNG", room()).is_none());
    assert!(Icon::read(&[b"icon", &file[4..]].concat(), room()).is_none());
}

#[test]
fn a_line_at_once_is_as_pixel_by_pixel() {
    let px: Vec<Color> = (0..7 * 5u32).map(|i| i.wrapping_mul(0x9E3779B1) & 0xFFFFFF).collect();
    let f = Frost { px: &px, w: 7, h: 5 };
    for y in 0..20 {
        let mut line = [0; 7];
        f.line(y * 16 + 8, &mut line);
        for from in 0..28 {
            let mut out = vec![0; 28 - from];
            spread(&line, from as i32, &mut out, |o, v| *o = v);
            for (k, &v) in out.iter().enumerate() {
                assert_eq!(v, f.at((from + k) as i32 * 16 + 8, y * 16 + 8), "{},{y}", from + k);
            }
        }
    }
}
