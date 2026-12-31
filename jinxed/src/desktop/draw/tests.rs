use super::*;
use crate::desktop::tests::full as desk;

// The default taskbar's parts.
fn d0() -> Desktop {
    desk()
}
#[allow(dead_code)]
fn taskbar() -> Rect {
    d0().layout().bar
}
#[allow(dead_code)]
fn show_desktop_button() -> Rect {
    d0().layout().show_desktop.unwrap()
}
#[allow(dead_code)]
fn clock_rect() -> Rect {
    d0().clock_rect()
}
#[allow(dead_code)]
fn volume_rect() -> Rect {
    d0().volume_rect()
}
fn menu_rect() -> Rect {
    d0().menu().0
}
fn app_row(i: usize) -> Rect {
    d0().menu().app_row(i)
}
#[allow(dead_code)]
fn place_row(i: usize) -> Rect {
    d0().menu().place_row(i)
}
#[allow(dead_code)]
fn footer() -> Rect {
    d0().menu().footer()
}
fn footer_buttons() -> [Rect; 2] {
    d0().menu().footer_buttons()
}

fn screen() -> Vec<Color> {
    vec![0x123456; (w() * h()) as usize]
}

fn render(px: &mut [Color], d: &Desktop, clip: Rect) {
    let a = Assets::load();
    let s = Status { time: "14:32", date: "2026-12-16", volume: 80, news: false, list: false, control: false };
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
    for m in masks.iter() {
        assert!(m.w > 0 && m.a.iter().any(|&v| v > 200), "an asset is empty");
    }
    for m in a.menu.iter().chain(&a.bar).chain(&a.buttons) {
        assert!(m.w > 0 && m.a.iter().any(|&v| v > 100));
    }
}

#[test]
fn the_empty_desktop() {
    let mut px = screen();
    render(&mut px, &desk(), full());
    assert_eq!(at(&px, 640, 790), PANEL, "taskbar");
    assert_eq!(at(&px, 640, h() - TASKBAR_H), LINE, "taskbar top line");
    assert_eq!(at(&px, 40, h() - TASKBAR_H - 1), accent(), "the accent's line over the arcane button");
    // The wallpaper: arcane's picture in two colours on near-black.
    let wall: Vec<Color> = px[..(h() - TASKBAR_H - 1) as usize * w() as usize].to_vec();
    for c in [dither::BG, accent(), dither::SAND] {
        assert!(wall.iter().filter(|&&p| p == c).count() > 5000, "{c:06x}");
    }
    assert!(wall.iter().all(|p| [dither::BG, accent(), dither::SAND].contains(p)), "nothing else on it");
    assert!(!px.contains(&0x123456), "every pixel drawn");
    assert!(!px.contains(&0x00FF00), "no window, no content");
}

#[test]
fn a_window_and_its_content() {
    let mut d = desk();
    let id = d.add(Owner::Jyu, Kind::Jyu, "terminal — jsh", 664, 441).unwrap();
    let mut px = screen();
    render(&mut px, &d, full());
    let w = d.get(id).unwrap();
    let c = w.content();
    assert_eq!(at(&px, c.x, c.y), 0x00FF00);
    assert_eq!(at(&px, c.right() - 1, c.bottom() - 1), 0x00FF00);
    assert_eq!(at(&px, w.frame.x, w.frame.y), LINE);
    assert_eq!(at(&px, w.title_bar().x + 10, w.title_bar().y + 11), accent(), "focused dot");
    let close = w.buttons()[2];
    assert_eq!(at(&px, close.x, close.y), TITLE_BG, "no box around the buttons");
    let cross = (close.y..close.bottom()).flat_map(|y| (close.x..close.right()).map(move |x| (x, y)));
    assert!(cross.into_iter().any(|(x, y)| at(&px, x, y) != TITLE_BG), "the cross");
}

#[test]
fn the_menu() {
    let mut d = desk();
    d.pointer(10, h() - 10, true, false, 0);
    assert!(d.menu_open);
    let mut px = screen();
    render(&mut px, &d, full());
    let m = menu_rect();
    assert_eq!(at(&px, 200, m.y + 3), PANEL);
    assert_eq!(at(&px, m.right() - 1, m.y + 100), LINE, "right border");
    let shut = footer_buttons()[1];
    let icon = (shut.y..shut.bottom()).flat_map(|y| (shut.x..shut.x + 30).map(move |x| (x, y)));
    assert!(icon.into_iter().any(|(x, y)| at(&px, x, y) == accent()), "shut down's icon");
}

#[test]
fn drawing_stays_in_the_clip() {
    let mut d = desk();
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

/// `ARCANE_PREVIEW=out.ppm cargo test --lib preview` writes a picture of the
/// desktop with a jyu window and the menu open.
#[test]
fn preview() {
    let Ok(path) = std::env::var("ARCANE_PREVIEW") else { return };
    let mut d = desk();
    d.add(Owner::Jyu, Kind::Jyu, "terminal — jsh", 664, 441).unwrap();
    d.add(Owner::Task(3), Kind::Paint, "paint", 320, 240).unwrap();
    d.pointer(10, h() - 10, true, false, 0);
    d.pointer(10, h() - 10, false, false, 0);
    let (x, y) = (app_row(1).x + 100, app_row(1).y + 10);
    d.pointer(x, y, false, false, 0);
    let a = Assets::load();
    let s = Status { time: "14:32", date: "2026-12-16", volume: 80, news: false, list: false, control: false };
    let mut px = screen();
    let mut c = Canvas::new(&mut px, w() as usize, h() as usize);
    draw(&mut c, &d, &a, &s, &mut |w, c| {
        if w.kind == Kind::Jyu {
            let r = w.content();
            let lines = ["jsh> help", "ls  cat  cd  where  run  help", "jsh> ls /arcane", "home/  system/", "jsh> "];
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
    let mut d = desk();
    d.add(Owner::Jyu, Kind::Jyu, "terminal — jsh", 664, 441).unwrap();
    let mut c = Canvas::new(&mut px, 1920, 1080);
    draw(&mut c, &d, &a, &Status { time: "12:00", date: "2026-12-16", volume: 80, news: false, list: false, control: false }, &mut |_, _| {});
    assert_eq!(px[1044 * 1920 + 960], LINE, "taskbar top line");
    assert!(!px.contains(&0x123456), "every pixel drawn");
    set_size(W, H);
}

#[test]
fn what_a_window_hides_is_not_drawn() {
    for rounded in [false, true] {
        let mut d = desk();
        d.bar.rounded = rounded;
        let under = d.add(Owner::Jyu, Kind::Jyu, "jyu", 664, 441).unwrap();
        let top = d.add(Owner::Task(3), Kind::Paint, "paint", 320, 240).unwrap();
        let (under, top) = (d.get(under).unwrap().content(), d.get(top).unwrap().content());
        assert!(!under.intersect(top).is_empty());
        let mut whole = screen();
        render(&mut whole, &d, full());
        // Any part drawn again over rubbish gives the same picture.
        for clip in [top, top.inset(20), top.inset(-20), under, Rect::new(0, 0, 50, 50), Rect::new(top.x, top.y, 8, 16)] {
            let mut px = whole.clone();
            Canvas::new(&mut px, w() as usize, h() as usize).fill(clip, 0x123456);
            render(&mut px, &d, clip);
            assert!(px == whole, "{clip:?}, rounded {rounded}");
        }
        let mut drawn = 0;
        let mut px = screen();
        let mut c = Canvas::new(&mut px, w() as usize, h() as usize);
        c.set_clip(top.inset(20));
        draw(&mut c, &d, &Assets::load(), &Status { time: "", date: "", volume: 0, news: false, list: false, control: false }, &mut |_, _| drawn += 1);
        assert_eq!(drawn, 1, "only the window on top");
    }
}

mod taskbar_drawing {
    use super::*;
    use crate::taskbar::{Edge, Visibility};

    fn with(f: impl Fn(&mut crate::taskbar::Config)) -> Desktop {
        let mut d = desk();
        let mut c = d.bar;
        f(&mut c);
        d.set_bar(c);
        d
    }

    #[test]
    fn launchers_and_their_marks() {
        let mut d = desk();
        d.add(Owner::Jyu, Kind::Jyu, "terminal — jsh", 300, 200).unwrap();
        let mut px = screen();
        render(&mut px, &d, full());
        let l = d.layout();
        let jyu = l.launcher(0);
        assert_eq!(at(&px, jyu.x + 1, jyu.y + 1), PANEL, "the active app: no box, a mark");
        let m = l.mark(jyu, true);
        assert_eq!(at(&px, m.x, m.y), accent());
        let files = l.launcher(1);
        assert_eq!(at(&px, files.x + 1, files.y + 1), PANEL);
        let row: Vec<Color> = (files.y..files.bottom()).flat_map(|y| (files.x..files.right()).map(move |x| (x, y))).map(|(x, y)| at(&px, x, y)).collect();
        assert!(row.contains(&bar::IDLE), "an idle icon");
        assert!(!row.contains(&GREY), "no mark: not running");
    }

    #[test]
    fn square_corners_by_default() {
        let mut d = desk();
        let id = d.add(Owner::Jyu, Kind::Jyu, "terminal — jsh", 300, 200).unwrap();
        let mut px = screen();
        render(&mut px, &d, full());
        let f = d.get(id).unwrap().frame;
        assert_eq!(at(&px, f.x, f.y), LINE);
        assert_eq!(at(&px, w() - 1, h() - TASKBAR_H), LINE);
    }

    #[test]
    fn rounded_corners() {
        let mut d = with(|c| c.rounded = true);
        let id = d.add(Owner::Jyu, Kind::Jyu, "terminal — jsh", 300, 200).unwrap();
        let mut px = screen();
        render(&mut px, &d, full());
        let f = d.get(id).unwrap().frame;
        for (x, y) in [(f.x, f.y), (f.right() - 1, f.y), (f.x, f.bottom() - 1), (f.right() - 1, f.bottom() - 1)] {
            assert_ne!(at(&px, x, y), LINE, "corner {x},{y} is cut");
            assert_ne!(at(&px, x, y), 0x00FF00);
        }
        assert_eq!(at(&px, f.x + f.w / 2, f.y), LINE, "the straight edge");
        assert_eq!(at(&px, f.x + f.w / 2, f.bottom() - 1), LINE);
        // The content's corners are cut too.
        assert_ne!(at(&px, f.x + 1, f.bottom() - 2), 0x00FF00);
        // The taskbar's top corners, and the bottom ones on the screen's edge stay.
        let b = d.layout().bar;
        assert_ne!(at(&px, 0, b.y), PANEL);
        assert_ne!(at(&px, 0, b.y), accent());
        assert_ne!(at(&px, w() - 1, b.y), LINE);
        assert_eq!(at(&px, w() / 2, b.y), LINE);
        assert_eq!(at(&px, 40, b.y), accent(), "the accent stays on the line");
        // The menu.
        let (bx, by) = (40, b.y + 10);
        d.pointer(bx, by, true, false, 0);
        d.pointer(bx, by, false, false, 0);
        render(&mut px, &d, full());
        let m = d.menu().0;
        assert_ne!(at(&px, m.right() - 1, m.y), LINE);
        assert_eq!(at(&px, m.x + m.w / 2, m.y), LINE);
    }

    #[test]
    fn edit_mode_and_its_box() {
        let mut d = desk();
        d.set_editing(true);
        let mut px = screen();
        render(&mut px, &d, full());
        let b = d.layout().bar;
        assert_eq!(at(&px, 640, b.y), accent(), "the line in the accent");
        let e = d.edit_box();
        assert_eq!(at(&px, e.0.x + 100, e.0.y), accent(), "the box's top edge");
        let bottom = e.edge(0);
        assert_eq!(at(&px, bottom.x + 2, bottom.y + 2), HOVER, "bottom is chosen");
        let top = e.edge(1);
        assert_eq!(at(&px, top.x + 2, top.y + 2), BLACK);
        assert_eq!(at(&px, e.done().x, e.done().y + 5), accent());
        assert!(!px.contains(&0x123456));
    }

    #[test]
    fn a_right_click_menu() {
        let mut d = desk();
        d.add(Owner::Jyu, Kind::Jyu, "terminal — jsh", 300, 200).unwrap();
        let r = d.layout().launcher(0);
        let (x, y) = (r.x + 10, r.y + 10);
        d.pointer(x, y, false, true, 0);
        d.pointer(x, y, false, false, 0);
        let p = d.popup.unwrap();
        let row = p.row(1);
        d.pointer(row.x + 100, row.y + 10, false, false, 0);
        let mut px = screen();
        render(&mut px, &d, full());
        assert_eq!(at(&px, row.right() - 2, row.y + 1), ROW_HOVER);
        assert_eq!(at(&px, p.rect.x, p.rect.y + 10), LINE);
        let sep = p.row(2).y - POPUP_SEP + 4;
        assert_eq!(at(&px, p.rect.x + 50, sep), DARK_LINE);
    }

    #[test]
    fn every_edge_size_and_corner_draws() {
        for edge in [Edge::Bottom, Edge::Top, Edge::Left, Edge::Right] {
            for size in [32, 47, 64] {
                for rounded in [false, true] {
                    let mut d = with(|c| {
                        c.edge = edge;
                        c.size = size;
                        c.rounded = rounded;
                        c.centred = size == 47;
                    });
                    d.add(Owner::Task(3), Kind::App, "clock", 200, 80).unwrap();
                    d.set_editing(rounded);
                    let mut px = screen();
                    render(&mut px, &d, full());
                    assert!(!px.contains(&0x123456), "{edge:?} {size} {rounded}");
                    let l = d.layout();
                    let line = l.line();
                    let mid = (line.x + line.w / 2, line.y + line.h / 2);
                    let want = if rounded { accent() } else { LINE };
                    assert_eq!(at(&px, mid.0, mid.1), want, "{edge:?} {size}");
                }
            }
        }
    }

    #[test]
    fn a_hidden_taskbar_is_a_line() {
        let d = with(|c| c.visibility = Visibility::AutoHide);
        let mut px = screen();
        render(&mut px, &d, full());
        assert_eq!(at(&px, 640, h() - 1), LINE);
        assert_ne!(at(&px, 640, h() - 10), PANEL, "the wallpaper");
    }
}

/// The old hatch: one long line per stripe, clipped.
fn long_hatch(c: &mut Canvas, r: Rect) {
    let clip = c.clip();
    c.set_clip(clip.intersect(r));
    let m = r.h.max(r.w);
    let mut x = r.x - m;
    while x < r.right() {
        c.line(x, r.bottom(), x + m, r.bottom() - m, bar::HATCH);
        x += 8;
    }
    c.set_clip(clip);
}

#[test]
fn the_hatch_draws_what_the_long_lines_drew() {
    for r in [Rect::new(3, 700, 300, 36), Rect::new(0, 0, 40, 300), Rect::new(17, 5, 9, 9), Rect::new(5, 5, 1, 1)] {
        let mut a = vec![0u32; 400 * 800];
        let mut b = vec![0u32; 400 * 800];
        bar::hatch(&mut Canvas::new(&mut a, 400, 800), r, bar::HATCH);
        long_hatch(&mut Canvas::new(&mut b, 400, 800), r);
        assert!(a == b, "{r:?}");
        assert!(r.w < 30 || a.iter().any(|&p| p != 0), "{r:?} has stripes");
    }
    // Nothing at all for an empty rect.
    let mut a = vec![0u32; 16];
    bar::hatch(&mut Canvas::new(&mut a, 4, 4), Rect::EMPTY, bar::HATCH);
    assert!(a.iter().all(|&p| p == 0));
}

#[test]
fn the_menus_fit_in_every_language() {
    use crate::gfx::tests::texts::fit;
    let a = Assets::load();
    let mut px = screen();
    let mut d = desk();
    d.menu_open = true;
    fit("the menu", &[menu_rect()], || menu(&mut Canvas::new(&mut px, w() as usize, h() as usize), &a, &d));
    let e = d.edit_box().0;
    fit("the edit box", &[e], || bar::edit_box(&mut Canvas::new(&mut px, w() as usize, h() as usize), &d, &a));
    for (i, choices) in [
        [Choice::Open, Choice::Unpin, Choice::Close].as_slice(),
        &[Choice::OpenNew, Choice::Pin],
        &[Choice::Edit, Choice::ShowDesktop],
    ]
    .iter()
    .enumerate()
    {
        for target in [Target::Slot(Slot::App(Item::Files)), Target::Bar, Target::MenuApp(Item::Settings), Target::Slot(Slot::Window(99))] {
            let p = Popup::new(target, choices, (i == 0).then_some(2));
            fit("a right-click menu", &[p.rect], || bar::popup(&mut Canvas::new(&mut px, w() as usize, h() as usize), &d, &a, &p));
        }
    }
    crate::gfx::tests::texts::all_fit();
}
