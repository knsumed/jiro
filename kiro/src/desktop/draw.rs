//! Draws the desktop as in docs/mockups/desktop.html (1440x900 there,
//! 1280x800 here: the wallpaper is scaled by 8/9, the controls keep their
//! pixel sizes).

use super::*;
use crate::gfx::{Canvas, Color, Font, Mask, CELL_H, CELL_W};

pub const BG_TOP: Color = 0x1b1b1b;
pub const BG_MID: Color = 0x111111;
pub const BG_BOTTOM: Color = 0x0a0a0a;
pub const LINE: Color = 0x8a8a8a;
pub const TEXT: Color = 0xd9d9d9;
pub const TEXT_BRIGHT: Color = 0xe6e6e6;
pub const WHITE: Color = 0xffffff;
pub const DIM: Color = 0x8a8a8a;
pub const GREY: Color = 0x5a5a5a;
pub use crate::appearance::accent;
pub const PANEL: Color = 0x0d0d0d;
pub const TITLE_BG: Color = 0x151515;
pub const BUTTON_BG: Color = 0x1e1e1e;
pub const DARK_LINE: Color = 0x333333;
pub const HOVER: Color = 0xd9d9d9;
pub const BLACK: Color = 0x000000;

macro_rules! asset {
    ($name:literal) => {
        Mask::from_a8(include_bytes!(concat!("../../assets/", $name, ".a8")))
    };
}

/// The font and the icons, from kiro/assets.
pub struct Assets {
    pub font: Font<'static>,
    pub icons: [Mask<'static>; 3],
    /// files, jyu, paint, edit, browser, settings (the order of `APPS`).
    pub menu: [Mask<'static>; 6],
    /// jyu, paint, app (the order of `Kind`).
    pub bar: [Mask<'static>; 3],
    pub logo_24: Mask<'static>,
    pub logo_40: Mask<'static>,
    pub logo_128: Mask<'static>,
    pub volume: Mask<'static>,
    pub volume_off: Mask<'static>,
    /// minimize, maximize, close.
    pub buttons: [Mask<'static>; 3],
    pub restart: Mask<'static>,
    pub shutdown: Mask<'static>,
}

impl Assets {
    pub fn load() -> Assets {
        Assets {
            font: Font::new(asset!("font")),
            icons: [asset!("icon-home"), asset!("icon-system"), asset!("icon-jyu")],
            menu: [
                asset!("menu-files"),
                asset!("menu-jyu"),
                asset!("menu-paint"),
                asset!("menu-edit"),
                asset!("menu-browser"),
                asset!("menu-settings"),
            ],
            bar: [asset!("bar-jyu"), asset!("bar-paint"), asset!("bar-app")],
            logo_24: asset!("logo-24"),
            logo_40: asset!("logo-40"),
            logo_128: asset!("logo-128"),
            volume: asset!("vol"),
            volume_off: asset!("vol-off"),
            buttons: [asset!("btn-min"), asset!("btn-max"), asset!("btn-close")],
            restart: asset!("restart"),
            shutdown: asset!("shutdown"),
        }
    }
}

/// What the taskbar shows on the right.
pub struct Status<'a> {
    /// "14:32"
    pub time: &'a str,
    /// "2026-12-16"
    pub date: &'a str,
    pub volume: u8,
}

/// Draws everything inside the canvas's clip. `content` draws a window's
/// content; the canvas is clipped to it.
pub fn draw(c: &mut Canvas, d: &Desktop, a: &Assets, s: &Status, content: &mut dyn FnMut(&Window, &mut Canvas)) {
    let clip = c.clip();
    if clip.is_empty() {
        return;
    }
    wallpaper(c, a);
    for (i, (_, label)) in ICONS.iter().enumerate() {
        if icon_rect(i).intersect(clip).is_empty() {
            continue;
        }
        desktop_icon(c, a, i, label, d.selected_icon == Some(i));
    }
    for w in d.windows().filter(|w| !w.minimized) {
        if w.area().intersect(clip).is_empty() {
            continue;
        }
        window(c, a, w, d.focused() == Some(w.id));
        let inner = w.content().intersect(clip);
        if !inner.is_empty() {
            c.set_clip(inner);
            content(w, c);
            c.set_clip(clip);
        }
    }
    if d.menu_open {
        menu(c, a, d.hover);
    }
    if !taskbar().intersect(clip).is_empty() {
        bar(c, d, a, s);
    }
}

/// The mockup is 1440x900: its x and y, on this screen.
pub fn sx(v: i32) -> i32 {
    v * w() / 1440
}

pub fn sy(v: i32) -> i32 {
    v * h() / 900
}

/// A length that keeps its shape (the sun, the steel).
pub fn sc(v: i32) -> i32 {
    v * w().min(h() * 1440 / 900) / 1440
}

pub fn wallpaper(c: &mut Canvas, a: &Assets) {
    c.gradient_v(Rect::new(0, 0, w(), h()), &[(0, BG_TOP), (55, BG_MID), (100, BG_BOTTOM)]);
    c.disc(sx(1176), sy(140), sc(56), accent());
    let q = |c: &mut Canvas, p: [i32; 6], col: Color| {
        c.quad((sx(p[0]), sy(p[1])), (sx(p[2]), sy(p[3])), (sx(p[4]), sy(p[5])), col)
    };
    let wire = 0x6a6a6a;
    q(c, [0, 118, 700, 300, 1440, 560], wire);
    c.line(0, sy(640), sx(1440), sy(60), 0x3a3a3a);
    q(c, [1192, 262, 650, 360, 0, 330], wire);
    q(c, [1206, 296, 650, 420, 0, 470], wire);
    q(c, [1328, 262, 1390, 272, 1440, 262], wire);
    q(c, [1314, 296, 1380, 306, 1440, 300], wire);
    // The pylon.
    let steel = |c: &mut Canvas, x: i32, y: i32, w: i32, h: i32| {
        let r = Rect::new(sx(x), sy(y), sc(w).max(3), sy(h).max(3));
        c.fill(r, 0x262626);
        c.frame(r, 0x7a7a7a);
    };
    steel(c, 1255, 214, 9, 700);
    steel(c, 1188, 258, 144, 7);
    steel(c, 1202, 292, 116, 6);
    for (x, y) in [(1192, 250), (1324, 250)] {
        steel(c, x, y, 5, 9);
    }
    for (x, y) in [(1206, 285), (1310, 285)] {
        steel(c, x, y, 5, 8);
    }
    c.line(sx(1230), sy(265), sx(1259), sy(300), 0x7a7a7a);
    c.line(sx(1290), sy(265), sx(1260), sy(300), 0x7a7a7a);
    // The logo, faint, and the name.
    c.mask_2x(sx(600) + 6, sy(500) + 6, &a.logo_128, WHITE, 15);
    let right = w() - sx(28);
    let bottom = h() - sy(54);
    for (k, line) in [">jiro 0.1", ">kiro"].iter().enumerate() {
        let wd = line.len() as i32 * CELL_W * 2;
        c.text_2x(right - wd, bottom - (2 - k as i32) * CELL_H * 2, line, 0x6a6a6a, &a.font);
    }
}

fn desktop_icon(c: &mut Canvas, a: &Assets, i: usize, label: &str, selected: bool) {
    let r = icon_rect(i);
    let (ix, iy) = (r.x + (r.w - 40) / 2, r.y + 6);
    if i == 2 {
        // jyu: a black screen inside the outline.
        c.fill(Rect::new(ix + 4, iy + 7, 32, 26), BLACK);
    }
    c.mask(ix, iy, &a.icons[i], TEXT, 255);
    let lw = label.len() as i32 * CELL_W + 8;
    let lr = Rect::new(r.x + (r.w - lw) / 2, iy + 46, lw, CELL_H);
    let (bg, fg) = if selected { (HOVER, BLACK) } else { (BG_BOTTOM, TEXT) };
    c.fill(lr, bg);
    c.text(lr.x + 4, lr.y, label, fg, &a.font);
}

fn window(c: &mut Canvas, a: &Assets, w: &Window, focused: bool) {
    let f = w.frame;
    c.fill_alpha(Rect::new(f.x + 6, f.bottom(), f.w, 6), BLACK, 153);
    c.fill_alpha(Rect::new(f.right(), f.y + 6, 6, f.h - 6), BLACK, 153);
    c.frame(f, LINE);
    let t = w.title_bar();
    c.fill(t, TITLE_BG);
    c.fill(Rect::new(f.x + 1, t.bottom(), f.w - 2, 1), LINE);
    c.fill(Rect::new(t.x + 8, t.y + 9, 6, 6), if focused { accent() } else { GREY });
    let clip = c.clip();
    c.set_clip(clip.intersect(w.title_text()));
    c.text(t.x + 22, t.y + 4, w.title.as_str(), if focused { TEXT } else { DIM }, &a.font);
    c.set_clip(clip);
    for (b, m) in w.buttons().iter().zip(&a.buttons) {
        c.fill(*b, BLACK);
        c.frame(*b, LINE);
        c.mask(b.x + 4, b.y + 4, m, TEXT, 255);
    }
    c.fill(w.content(), BLACK);
}

fn menu(c: &mut Canvas, a: &Assets, hover: Option<Row>) {
    let m = menu_rect();
    // Shadow, 6 px right and up.
    c.fill_alpha(Rect::new(m.x + 6, m.y - 6, m.w, 6), BLACK, 128);
    c.fill_alpha(Rect::new(m.right(), m.y, 6, m.h - 6), BLACK, 128);
    c.fill(m, PANEL);
    c.frame(Rect::new(m.x - 1, m.y, m.w + 1, m.h + 1), LINE);
    // Header.
    let hy = m.y + 1;
    c.mask(16, hy + 12, &a.logo_40, WHITE, 255);
    c.text_2x(70, hy + 16, "jiro", WHITE, &a.font);
    c.text(m.right() - 16 - 3 * CELL_W, hy + 14, "0.1", DIM, &a.font);
    c.text(m.right() - 16 - 4 * CELL_W, hy + 30, "kiro", DIM, &a.font);
    c.fill(Rect::new(m.x, hy + MENU_HEADER_H, m.w - 1, 1), LINE);
    // Applications.
    c.text(16, app_row(0).y - LABEL_H + 2, ">applications", DIM, &a.font);
    for (i, (item, name, note)) in APPS.iter().enumerate() {
        let r = app_row(i);
        let on = hover == Some(Row::App(i)) && !item.later();
        if on {
            c.fill(r, HOVER);
        }
        let (fg, note_fg) = match (on, item.later()) {
            (true, _) => (BLACK, DARK_LINE),
            (false, true) => (GREY, 0x4a4a4a),
            (false, false) => (TEXT_BRIGHT, DIM),
        };
        c.mask(16, r.y + 7, &a.menu[i], fg, 255);
        c.text(46, r.y + 8, name, fg, &a.font);
        c.text(46 + 80 + 12, r.y + 8, note, note_fg, &a.font);
    }
    // Places.
    let py = place_row(0).y - LABEL_H - 8 - 1;
    c.fill(Rect::new(m.x, py, m.w - 1, 1), DARK_LINE);
    c.text(16, place_row(0).y - LABEL_H + 2, ">places", DIM, &a.font);
    for (i, (_, name)) in PLACES.iter().enumerate() {
        let r = place_row(i);
        let on = hover == Some(Row::Place(i));
        if on {
            c.fill(r, HOVER);
        }
        c.text(16, r.y + 7, "/", if on { DARK_LINE } else { DIM }, &a.font);
        c.text(46, r.y + 7, name, if on { BLACK } else { TEXT_BRIGHT }, &a.font);
    }
    // Footer.
    let f = footer();
    c.fill(Rect::new(m.x, f.y, m.w - 1, 1), LINE);
    c.text(16, f.y + 18, ">user", DIM, &a.font);
    let [restart, shut] = footer_buttons();
    for (r, label, icon, border, row) in [
        (restart, "restart", &a.restart, LINE, Row::Restart),
        (shut, "shut down", &a.shutdown, accent(), Row::ShutDown),
    ] {
        c.fill(r, if hover == Some(row) { 0x1c1c1c } else { BLACK });
        c.frame(r, border);
        let icon_colour = if row == Row::ShutDown { accent() } else { TEXT_BRIGHT };
        c.mask(r.x + 12, r.y + 8, icon, icon_colour, 255);
        c.text(r.x + 32, r.y + 6, label, TEXT_BRIGHT, &a.font);
    }
}

fn bar(c: &mut Canvas, d: &Desktop, a: &Assets, s: &Status) {
    let t = taskbar();
    c.fill(t, PANEL);
    c.fill(Rect::new(0, t.y, w(), 1), LINE);
    // The jiro button.
    let j = jiro_button();
    c.fill(Rect::new(j.x, j.y + 1, j.w - 1, j.h - 1), if d.menu_open { 0x2a2a2a } else { BUTTON_BG });
    c.fill(Rect::new(j.right() - 1, j.y, 1, j.h), LINE);
    c.fill(Rect::new(j.x, j.y - 1, j.w - 1, 2), accent());
    c.mask(10, j.y + 6, &a.logo_24, WHITE, 255);
    c.text(42, j.y + 10, "jiro", WHITE, &a.font);
    // Windows.
    let focused = d.focused();
    for (r, w) in d.task_buttons() {
        let active = focused == Some(w.id);
        if active {
            c.fill(r, BUTTON_BG);
        }
        c.frame(r, if active { TEXT } else { 0x4a4a4a });
        let fg = if active { WHITE } else if w.minimized { DIM } else { TEXT };
        let icon = match w.kind {
            Kind::Jyu => &a.bar[0],
            Kind::Paint => &a.bar[1],
            Kind::App => &a.bar[2],
        };
        let clip = c.clip();
        c.set_clip(clip.intersect(Rect::new(r.x + 1, r.y, r.w - 2, r.h)));
        c.mask(r.x + 10, r.y + 6, icon, fg, 255);
        let end = c.text(r.x + 32, r.y + 5, w.title.as_str(), fg, &a.font);
        c.set_clip(clip.intersect(Rect::new(r.x + 1, r.y, r.w - 2, r.h)));
        if active {
            c.fill(Rect::new(end + 8, r.y + 11, 5, 5), accent());
        }
        c.set_clip(clip);
    }
    // Volume, clock, show desktop.
    let v = volume_rect();
    c.fill(Rect::new(v.x, t.y + 1, 1, t.h - 1), DARK_LINE);
    let icon = if s.volume == 0 { &a.volume_off } else { &a.volume };
    c.mask(v.x + 8 + 6, t.y + 10, icon, TEXT, 255);
    let k = clock_rect();
    c.fill(Rect::new(k.x, t.y + 1, 1, t.h - 1), DARK_LINE);
    let tw = s.time.len() as i32 * CELL_W;
    let dw = s.date.len() as i32 * CELL_W;
    c.text(k.right() - 12 - tw, t.y + 2, s.time, TEXT_BRIGHT, &a.font);
    c.text(k.right() - 12 - dw, t.y + 18, s.date, DIM, &a.font);
    let sd = show_desktop_button();
    c.fill(Rect::new(sd.x, t.y + 1, 1, t.h - 1), LINE);
}

/// The mouse pointer, 12 x 19: 'X' black, 'o' white, anything else clear.
pub const POINTER: [&str; 19] = [
    "X",
    "XX",
    "XoX",
    "XooX",
    "XoooX",
    "XooooX",
    "XoooooX",
    "XooooooX",
    "XoooooooX",
    "XooooooooX",
    "XoooooooooX",
    "XooooooXXXXX",
    "XoooXooX",
    "XooX XooX",
    "XoX  XooX",
    "XX    XooX",
    "X     XooX",
    "       XooX",
    "        XX",
];
pub const POINTER_W: i32 = 12;
pub const POINTER_H: i32 = 19;

/// Draws the pointer with its tip at `x, y`.
pub fn pointer(c: &mut Canvas, x: i32, y: i32) {
    for (dy, row) in POINTER.iter().enumerate() {
        for (dx, ch) in row.bytes().enumerate() {
            let colour = match ch {
                b'X' => BLACK,
                b'o' => WHITE,
                _ => continue,
            };
            c.fill(Rect::new(x + dx as i32, y + dy as i32, 1, 1), colour);
        }
    }
}

#[cfg(test)]
mod tests;
