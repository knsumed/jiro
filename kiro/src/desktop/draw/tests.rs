use super::*;

fn screen() -> Vec<Color> {
    vec![0x123456; (w() * h()) as usize]
}

fn render(px: &mut [Color], d: &Desktop, clip: Rect) {
    let a = Assets::load();
    let s = Status { time: "14:32", date: "2026-12-16", volume: 80 };
    let mut c = Canvas::new(px, w() as usize, h() as usize);
    c.set_clip(clip);
    draw(&mut c, d, &a, &s, &mut |_, c| {
        let r = c.clip();
        c.fill(r, 0x00FF00);
    });
}

fn at(px: &[Color], x: i32, y: i32) -> Color {
    px[(y * w() + x) as usize]
}

fn full() -> Rect {
    Rect::new(0, 0, w(), h())
}

#[test]
fn the_assets_are_all_there() {
    let a = Assets::load();
    let masks = [&a.logo_24, &a.logo_40, &a.logo_128, &a.volume, &a.volume_off, &a.restart, &a.shutdown];
    for m in masks.iter().chain(a.icons.iter().collect::<Vec<_>>().iter()) {
        assert!(m.w > 0 && m.a.iter().any(|&v| v > 200), "an asset is empty");
    }
    for m in a.menu.iter().chain(&a.bar).chain(&a.buttons) {
        assert!(m.w > 0 && m.a.iter().any(|&v| v > 100));
    }
}

#[test]
fn the_empty_desktop() {
    let mut px = screen();
    render(&mut px, &Desktop::new(), full());
    assert_eq!(at(&px, 640, 790), PANEL, "taskbar");
    assert_eq!(at(&px, 640, h() - TASKBAR_H), LINE, "taskbar top line");
    assert_eq!(at(&px, 40, h() - TASKBAR_H - 1), accent(), "red line over the jiro button");
    assert_eq!(at(&px, sc(1176), sc(140)), accent(), "the sun");
    assert_eq!(at(&px, 300, 2), BG_TOP);
    assert!(!px.contains(&0x123456), "every pixel drawn");
    assert!(!px.contains(&0x00FF00), "no window, no content");
}

#[test]
fn a_window_and_its_content() {
    let mut d = Desktop::new();
    let id = d.add(Owner::Jyu, Kind::Jyu, "jyu — jsh", 664, 441).unwrap();
    let mut px = screen();
    render(&mut px, &d, full());
    let w = d.get(id).unwrap();
    let c = w.content();
    assert_eq!(at(&px, c.x, c.y), 0x00FF00);
    assert_eq!(at(&px, c.right() - 1, c.bottom() - 1), 0x00FF00);
    assert_eq!(at(&px, w.frame.x, w.frame.y), LINE);
    assert_eq!(at(&px, w.title_bar().x + 10, w.title_bar().y + 11), accent(), "focused dot");
    let close = w.buttons()[2];
    assert_eq!(at(&px, close.x, close.y), LINE);
}

#[test]
fn the_menu() {
    let mut d = Desktop::new();
    d.pointer(10, h() - 10, true, 0);
    assert!(d.menu_open);
    let mut px = screen();
    render(&mut px, &d, full());
    let m = menu_rect();
    assert_eq!(at(&px, 200, m.y + 3), PANEL);
    assert_eq!(at(&px, m.right() - 1, m.y + 100), LINE, "right border");
    assert_eq!(at(&px, footer_buttons()[1].x, footer_buttons()[1].y + 5), accent(), "shut down border");
}

#[test]
fn drawing_stays_in_the_clip() {
    let mut d = Desktop::new();
    d.add(Owner::Jyu, Kind::Jyu, "jyu", 664, 441).unwrap();
    let mut px = screen();
    let clip = Rect::new(500, 100, 40, 30);
    render(&mut px, &d, clip);
    for y in 0..h() {
        for x in 0..w() {
            let inside = clip.contains(x, y);
            assert_eq!(at(&px, x, y) != 0x123456, inside, "{x},{y}");
        }
    }
}

#[test]
fn the_pointer() {
    let mut px = screen();
    let mut c = Canvas::new(&mut px, w() as usize, h() as usize);
    pointer(&mut c, w() - 2, h() - 2);
    pointer(&mut c, 100, 100);
    assert_eq!(at(&px, 100, 100), BLACK);
    assert_eq!(at(&px, 102, 104), WHITE);
    assert_eq!(at(&px, 110, 100), 0x123456);
}

/// `JIRO_PREVIEW=out.ppm cargo test --lib preview` writes a picture of the
/// desktop with a jyu window and the menu open.
#[test]
fn preview() {
    let Ok(path) = std::env::var("JIRO_PREVIEW") else { return };
    let mut d = Desktop::new();
    d.add(Owner::Jyu, Kind::Jyu, "jyu — jsh", 664, 441).unwrap();
    d.add(Owner::Task(3), Kind::Paint, "paint", 320, 240).unwrap();
    d.pointer(10, h() - 10, true, 0);
    d.pointer(10, h() - 10, false, 0);
    let (x, y) = (app_row(1).x + 100, app_row(1).y + 10);
    d.pointer(x, y, false, 0);
    let a = Assets::load();
    let s = Status { time: "14:32", date: "2026-12-16", volume: 80 };
    let mut px = screen();
    let mut c = Canvas::new(&mut px, w() as usize, h() as usize);
    draw(&mut c, &d, &a, &s, &mut |w, c| {
        if w.kind == Kind::Jyu {
            let r = w.content();
            let lines = ["jsh> help", "ls  cat  cd  where  run  help", "jsh> ls /jiro", "home/  system/", "jsh> "];
            for (i, l) in lines.iter().enumerate() {
                c.text(r.x + 12, r.y + 10 + i as i32 * 16, l, TEXT_BRIGHT, &a.font);
            }
        } else {
            let r = c.clip();
            c.fill(r, WHITE);
        }
    });
    pointer(&mut c, x, y);
    let mut out = format!("P6 {} {} 255\n", w(), h()).into_bytes();
    for p in px {
        out.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
    }
    std::fs::write(path, out).unwrap();
}

#[test]
fn a_full_hd_desktop_draws() {
    set_size(1920, 1080);
    let mut px = vec![0x123456; 1920 * 1080];
    let a = Assets::load();
    let mut d = Desktop::new();
    d.add(Owner::Jyu, Kind::Jyu, "jyu — jsh", 664, 441).unwrap();
    let mut c = Canvas::new(&mut px, 1920, 1080);
    draw(&mut c, &d, &a, &Status { time: "12:00", date: "2026-12-16", volume: 80 }, &mut |_, _| {});
    assert_eq!(px[1044 * 1920 + 960], LINE, "taskbar top line");
    assert!(!px.contains(&0x123456), "every pixel drawn");
    set_size(W, H);
}
