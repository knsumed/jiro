use super::*;

fn grey(file: &[u8]) -> Vec<u8> {
    let (w, h) = size(file);
    let mut out = vec![0; w * h];
    assert!(unpack(file, &mut out).is_some());
    out
}

#[test]
fn the_pictures_unpack() {
    for file in [LOGIN, WALL] {
        assert_eq!(size(file), (480, 300));
        let g = grey(file);
        assert!(g.iter().any(|&v| v > 200) && g.iter().any(|&v| v < 20), "light and dark");
    }
    let mut small = vec![0; 100];
    assert!(unpack(WALL, &mut small).is_none(), "too small a buffer");
    assert!(unpack(&WALL[..100], &mut vec![0; 480 * 300]).is_none(), "cut short");
}

#[test]
fn black_stays_dark_and_white_light() {
    for y in 0..8 {
        for x in 0..8 {
            assert_eq!(level(0, x, y), 0);
            assert_eq!(level(255, x, y), 2);
        }
    }
    let mid: usize = (0..64).map(|i| level(128, i % 8, i / 8)).sum();
    assert!((60..=68).contains(&mid), "mid grey is mostly the accent: {mid}");
}

#[test]
fn dots_of_three_at_1280() {
    assert_eq!(dot(1280), 3);
    assert_eq!(dot(800), 2);
    assert_eq!(dot(1920), 4);
    let g = grey(WALL);
    let g = Grey { w: 480, h: 300, px: &g };
    let mut px = vec![0x123456; 1280 * 800];
    let mut c = Canvas::new(&mut px, 1280, 800);
    let ramp = [BG, 0xd0778a, SAND];
    paint(&mut c, g, Rect::new(0, 0, 1280, 800), 3, ramp);
    assert!(px.iter().all(|p| ramp.contains(p)), "three colours, every pixel");
    for colour in ramp {
        assert!(px.contains(&colour), "{colour:06x} is there");
    }
    for y in (0..798).step_by(3) {
        for x in (0..1278).step_by(3) {
            let p = px[y * 1280 + x];
            assert!(px[y * 1280 + x + 2] == p && px[(y + 2) * 1280 + x] == p, "3x3 dot at {x},{y}");
        }
    }
}
