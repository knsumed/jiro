use super::*;

fn labels(m: &Menu) -> Vec<&'static str> {
    m.entries().iter().map(|e| e.label()).collect()
}

#[test]
fn the_entries() {
    let m = Menu::new(true, &Config::DEFAULT);
    assert_eq!(
        labels(&m),
        ["arcane", "arcane (text mode)", "arcane (safe mode)", "check the disk", "hardware report", "UEFI firmware settings", "reboot", "power off"]
    );
    assert_eq!(m.sel, 0);
    let m = Menu::new(false, &Config::DEFAULT);
    assert!(!labels(&m).contains(&"UEFI firmware settings"), "hidden when the firmware cannot");
    assert_eq!(m.entries().len(), 7);
}

#[test]
fn keys_move_round_and_stop_the_countdown() {
    let mut m = Menu::new(true, &Config::DEFAULT);
    assert_eq!(m.key(Key::Up), None);
    assert_eq!(m.sel, 7, "up from the first is the last");
    assert_eq!(m.left, None);
    assert_eq!(m.key(Key::Down), None);
    assert_eq!(m.sel, 0);
    m.key(Key::Down);
    assert_eq!(m.key(Key::Enter), Some(Entry::Text));
    let mut m = Menu::new(true, &Config::DEFAULT);
    assert_eq!(m.key(Key::Other), None);
    assert_eq!((m.sel, m.left), (0, None), "any key stops it");
    assert_eq!(m.second(), None, "stopped: nothing boots by itself");
}

#[test]
fn the_countdown_boots_the_default() {
    let mut m = Menu::new(false, &Config::DEFAULT);
    let mut buf = [0; 64];
    assert_eq!(m.countdown(&mut buf), "arcane boots in 5 s");
    for left in [4, 3, 2, 1] {
        assert_eq!(m.second(), None);
        assert_eq!(m.countdown(&mut buf), format!("arcane boots in {} s", left));
    }
    assert_eq!(m.second(), Some(Entry::Arcane));
    m.key(Key::Down);
    assert_eq!(m.countdown(&mut buf), "countdown stopped");
    // The default stays the default when another entry is chosen.
    let mut m = Menu::new(false, &Config { default: Entry::Safe, wait: 12 });
    assert_eq!(m.sel, 2);
    assert_eq!(m.countdown(&mut buf), "arcane (safe mode) boots in 12 s");
    for _ in 0..11 {
        assert_eq!(m.second(), None);
    }
    assert_eq!(m.second(), Some(Entry::Safe));
}

#[test]
fn options_for_jinxed() {
    assert_eq!(&MAGIC.to_le_bytes(), b"KUMI");
    let o: Vec<_> = [Entry::Arcane, Entry::Text, Entry::Safe, Entry::Check, Entry::Report, Entry::Firmware, Entry::Reboot, Entry::PowerOff]
        .iter()
        .map(|e| e.option())
        .collect();
    assert_eq!(o, [Some(0), Some(1), Some(2), Some(3), Some(4), None, None, None]);
}

#[test]
fn the_config_file() {
    assert_eq!(Config::parse(b""), Config::DEFAULT);
    assert_eq!(Config::parse(b"# kumi\ndefault text\nwait 3\n"), Config { default: Entry::Text, wait: 3 });
    assert_eq!(Config::parse(b"default  check \r\nwait 0"), Config { default: Entry::Check, wait: 0 });
    assert_eq!(Config::parse(b"default reboot\nwait 900\n"), Config { default: Entry::Arcane, wait: 60 }, "not an entry jinxed starts; too long");
    assert_eq!(Config::parse(b"wait soon\ncolour red\n\xff\xfe"), Config::DEFAULT);
}

#[test]
fn the_layout_fits_every_screen() {
    for (w, h) in [(800, 600), (1024, 768), (1280, 800), (1440, 900), (1920, 1080), (1920, 1200), (2560, 1600), (3840, 2160), (3840, 2400)] {
        let l = layout(w, h, MAX_ENTRIES, sig_h());
        let menu_right = l.list_x + 30 * CELL_W * l.k;
        assert!(l.count_y + CELL_H * l.k < l.sig.1, "{}x{}: the countdown above the signature", w, h);
        assert!(l.sig.0 >= 0 && l.sig.1 + sig_h() * l.k <= h, "{}x{}: the signature on the screen", w, h);
        let p = l.picture.unwrap_or_else(|| panic!("{}x{}: no picture", w, h));
        assert!(p.x >= menu_right, "{}x{}: the picture clears the menu", w, h);
        assert_eq!(p.x + PIC_W * p.scale, w, "{}x{}: the picture at the right edge", w, h);
        assert!(p.y <= 0 && p.y + PIC_H * p.scale >= h, "{}x{}: the picture is the screen's height", w, h);
        // The logo (source rows 300..670) is all on the screen.
        assert!(p.y + 300 * p.scale >= 0 && p.y + 670 * p.scale <= h, "{}x{}: the logo is whole", w, h);
    }
    assert_eq!(layout(1440, 900, 7, 36).picture, Some(Picture { x: 600, y: 450 - 940, scale: 2 }));
    assert_eq!(layout(3840, 2400, 7, 36).k, 3);
    assert!(layout(640, 600, 7, 36).picture.is_none(), "no room: no picture");
    assert!(layout(1080, 1920, 7, 36).picture.is_none(), "upright: no room either");
}

#[test]
fn drawing() {
    let (w, h) = (1440, 900);
    let mut px = vec![0u32; (w * h) as usize];
    let mut s = Screen { px: &mut px, w, h, stride: w, rgb: false };
    let m = Menu::new(true, &Config::DEFAULT);
    let l = layout(w, h, m.entries().len(), sig_h());
    draw(&mut s, &m, &l);
    let at = |s: &Screen, x: i32, y: i32| s.px[(y * w + x) as usize];
    assert_eq!(at(&s, 5, 5), PAPER);
    // Some pixel of the first entry is the red of the choice, none of the
    // second is.
    let line = |s: &Screen, i: i32, c: u32| (0..l.line).any(|dy| (0..200).any(|dx| at(s, l.list_x + dx, l.list_y + i * l.line + dy) == c));
    assert!(line(&s, 0, RED) && !line(&s, 1, RED) && line(&s, 1, INK));
    // The picture: its colours only, some of its dark red.
    let p = l.picture.unwrap();
    assert!((p.x..w).any(|x| at(&s, x, h / 2) == 0x7a1f1f));
    // Blue first: the same pixels, red and blue swapped.
    let mut px2 = vec![0u32; (w * h) as usize];
    let mut s2 = Screen { px: &mut px2, w, h, stride: w, rgb: true };
    draw(&mut s2, &m, &l);
    assert_eq!(at(&s2, 5, 5), 0xcbd4d4);
}

#[test]
fn drawing_fits_any_screen() {
    for (w, h) in [(800, 600), (640, 480), (3840, 2400)] {
        let stride = w + 64;
        let mut px = vec![1u32; (stride * h) as usize];
        let mut s = Screen { px: &mut px, w, h, stride, rgb: false };
        let m = Menu::new(false, &Config::DEFAULT);
        let l = layout(w, h, m.entries().len(), sig_h());
        draw(&mut s, &m, &l);
        assert!((0..h).all(|y| px[(y * stride + w) as usize..((y + 1) * stride) as usize].iter().all(|&p| p == 1)), "{}x{}: past the width", w, h);
        assert_ne!(px[((h - 1) * stride + w - 1) as usize], 1, "{}x{}: the last pixel", w, h);
    }
}
