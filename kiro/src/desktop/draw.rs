//! Draws the desktop as in docs/mockups/desktop.html (1440x900 there,
//! 1280x800 here: the wallpaper is scaled by 8/9, the controls keep their
//! pixel sizes).

pub mod bar;
pub mod round;

use super::*;
use crate::appearance::Wall;
use crate::gfx::{Canvas, Color, Font, Mask, CELL_H, CELL_W};
use round::{Under, ALL};

/// How round windows and the jiro menu are, with rounded corners.
pub const WINDOW_R: i32 = 8;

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
    /// The user's picture as the wallpaper, screen-sized, if one is loaded.
    pub picture: Option<&'static [Color]>,
}

impl Assets {
    pub fn load() -> Assets {
        Assets {
            font: Font::new(asset!("font")),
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
            picture: None,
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
    let rounded = d.bar.rounded;
    for w in d.windows().filter(|w| !w.minimized) {
        if w.area().intersect(clip).is_empty() {
            continue;
        }
        let f = w.frame;
        // The shadow first: the corners keep what is under them.
        c.fill_alpha(Rect::new(f.x + 6, f.bottom(), f.w, 6), BLACK, 153);
        c.fill_alpha(Rect::new(f.right(), f.y + 6, 6, f.h - 6), BLACK, 153);
        let under = rounded.then(|| Under::save(c, f, WINDOW_R, ALL));
        window(c, a, w, d.focused() == Some(w.id));
        let inner = w.content().intersect(clip);
        if !inner.is_empty() {
            c.set_clip(inner);
            content(w, c);
            c.set_clip(clip);
        }
        if let Some(u) = under {
            u.restore(c, [LINE; 4], Some((f.offset(6, 6), 153)));
        }
    }
    if d.menu_open {
        menu(c, a, d);
    }
    let l = d.layout();
    if !l.bar.intersect(clip).is_empty() {
        bar::bar(c, d, a, s, &l);
    }
    if d.editing {
        bar::edit_box(c, d, a);
    }
    if let Some(p) = &d.popup {
        bar::popup(c, d, a, p);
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

/// The wallpaper chosen in the settings, on the whole screen.
pub fn wallpaper(c: &mut Canvas, a: &Assets) {
    paint_wall(c, a, crate::appearance::wall(), Rect::new(0, 0, w(), h()));
}

/// Wallpaper `wall` drawn to fill `r` (the screen, or a thumbnail in the
/// settings). A picture with none loaded draws the gradient.
pub fn paint_wall(c: &mut Canvas, a: &Assets, wall: Wall, r: Rect) {
    let x = |v: i32| r.x + v * r.w / 1440;
    let y = |v: i32| r.y + v * r.h / 900;
    let k = |v: i32| v * r.w.min(r.h * 1440 / 900) / 1440;
    let gradient = |c: &mut Canvas| c.gradient_v(r, &[(0, BG_TOP), (55, BG_MID), (100, BG_BOTTOM)]);
    let wires = |c: &mut Canvas| {
        let q = |c: &mut Canvas, p: [i32; 6], col: Color| c.quad((x(p[0]), y(p[1])), (x(p[2]), y(p[3])), (x(p[4]), y(p[5])), col);
        let wire = 0x6a6a6a;
        q(c, [0, 118, 700, 300, 1440, 560], wire);
        c.line(r.x, y(640), x(1440), y(60), 0x3a3a3a);
        q(c, [1192, 262, 650, 360, 0, 330], wire);
        q(c, [1206, 296, 650, 420, 0, 470], wire);
        q(c, [1328, 262, 1390, 272, 1440, 262], wire);
        q(c, [1314, 296, 1380, 306, 1440, 300], wire);
    };
    match wall {
        Wall::Pylon => {
            gradient(c);
            c.disc(x(1176), y(140), k(56).max(2), accent());
            wires(c);
            let steel = |c: &mut Canvas, sx: i32, sy: i32, sw: i32, sh: i32| {
                let least = if r.w < 400 { 1 } else { 3 };
                let s = Rect::new(x(sx), y(sy), k(sw).max(least), (sh * r.h / 900).max(least));
                c.fill(s, 0x262626);
                c.frame(s, 0x7a7a7a);
            };
            steel(c, 1255, 214, 9, 700);
            steel(c, 1188, 258, 144, 7);
            steel(c, 1202, 292, 116, 6);
            if r.w >= 400 {
                for (sx, sy) in [(1192, 250), (1324, 250)] {
                    steel(c, sx, sy, 5, 9);
                }
                for (sx, sy) in [(1206, 285), (1310, 285)] {
                    steel(c, sx, sy, 5, 8);
                }
                c.line(x(1230), y(265), x(1259), y(300), 0x7a7a7a);
                c.line(x(1290), y(265), x(1260), y(300), 0x7a7a7a);
            }
        }
        Wall::Sun => {
            gradient(c);
            c.disc(x(720), y(400), k(110).max(3), accent());
        }
        Wall::Wires => {
            gradient(c);
            wires(c);
        }
        Wall::Grid => {
            c.fill(r, 0x0d0d0d);
            let step = (r.w / 45).max(4);
            let mut gx = r.x + step;
            while gx < r.right() {
                c.fill(Rect::new(gx, r.y, 1, r.h), 0x1f1f1f);
                gx += step;
            }
            let mut gy = r.y + step;
            while gy < r.bottom() {
                c.fill(Rect::new(r.x, gy, r.w, 1), 0x1f1f1f);
                gy += step;
            }
        }
        Wall::Gradient => gradient(c),
        Wall::Solid => c.fill(r, BG_MID),
        Wall::Picture => match a.picture {
            Some(p) if r.w == w() && r.h == h() => c.image(r.x, r.y, r.w, r.h, p),
            Some(p) => {
                // A thumbnail: every n-th pixel.
                let clip = r.intersect(c.clip());
                for ty in clip.y..clip.bottom() {
                    let sy = ((ty - r.y) * h() / r.h.max(1)) as usize;
                    for tx in clip.x..clip.right() {
                        let sx = ((tx - r.x) * w() / r.w.max(1)) as usize;
                        let col = p.get(sy * w() as usize + sx).copied().unwrap_or(0);
                        c.fill(Rect::new(tx, ty, 1, 1), col);
                    }
                }
            }
            None => gradient(c),
        },
    }
    // The logo, faint, and the name, on the screen (not on a picture).
    if r.w >= 400 && wall != Wall::Picture {
        c.mask_2x(x(600) + 6, y(500) + 6, &a.logo_128, WHITE, 15);
        let right = r.right() - x(28) + r.x;
        let bottom = r.bottom() - y(54) + r.y;
        for (n, line) in [">jiro 0.1", ">kiro"].iter().enumerate() {
            let wd = line.len() as i32 * CELL_W * 2;
            c.text_2x(right - wd, bottom - (2 - n as i32) * CELL_H * 2, line, 0x6a6a6a, &a.font);
        }
    }
}

fn window(c: &mut Canvas, a: &Assets, w: &Window, focused: bool) {
    let f = w.frame;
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

fn menu(c: &mut Canvas, a: &Assets, d: &Desktop) {
    let hover = d.hover;
    let menu = d.menu();
    let m = menu.0;
    let x0 = m.x;
    let shade = shadow(c, m, d.bar.edge);
    let outline = Rect::new(m.x - 1, m.y, m.w + 1, m.h + 1);
    let under = d.bar.rounded.then(|| Under::save(c, outline, WINDOW_R, ALL));
    c.fill(m, PANEL);
    c.frame(outline, LINE);
    // Header.
    let hy = m.y + 1;
    c.mask(x0 + 16, hy + 12, &a.logo_40, WHITE, 255);
    c.text_2x(x0 + 70, hy + 16, "jiro", WHITE, &a.font);
    c.text(m.right() - 16 - 3 * CELL_W, hy + 14, "0.1", DIM, &a.font);
    c.text(m.right() - 16 - 4 * CELL_W, hy + 30, "kiro", DIM, &a.font);
    c.fill(Rect::new(m.x, hy + MENU_HEADER_H, m.w - 1, 1), LINE);
    // Applications.
    c.text(x0 + 16, menu.app_row(0).y - LABEL_H + 2, ">applications", DIM, &a.font);
    for (i, (item, name, note)) in APPS.iter().enumerate() {
        let r = menu.app_row(i);
        let on = hover == Some(Row::App(i)) && !item.later();
        if on {
            c.fill(r, HOVER);
        }
        let (fg, note_fg) = match (on, item.later()) {
            (true, _) => (BLACK, DARK_LINE),
            (false, true) => (GREY, 0x4a4a4a),
            (false, false) => (TEXT_BRIGHT, DIM),
        };
        c.mask(x0 + 16, r.y + 7, &a.menu[i], fg, 255);
        c.text(x0 + 46, r.y + 8, name, fg, &a.font);
        c.text(x0 + 46 + 80 + 12, r.y + 8, note, note_fg, &a.font);
        if d.bar.is_pinned(*item) {
            pin_mark(c, r.right() - 24, r.y + 10, if on { DARK_LINE } else { GREY });
        }
    }
    // Places.
    let py = menu.place_row(0).y - LABEL_H - 8 - 1;
    c.fill(Rect::new(m.x, py, m.w - 1, 1), DARK_LINE);
    c.text(x0 + 16, menu.place_row(0).y - LABEL_H + 2, ">places", DIM, &a.font);
    for (i, (_, name)) in PLACES.iter().enumerate() {
        let r = menu.place_row(i);
        let on = hover == Some(Row::Place(i));
        if on {
            c.fill(r, HOVER);
        }
        c.text(x0 + 16, r.y + 7, "/", if on { DARK_LINE } else { DIM }, &a.font);
        c.text(x0 + 46, r.y + 7, name, if on { BLACK } else { TEXT_BRIGHT }, &a.font);
    }
    // Footer.
    let f = menu.footer();
    c.fill(Rect::new(m.x, f.y, m.w - 1, 1), LINE);
    c.text(x0 + 16, f.y + 18, ">user", DIM, &a.font);
    let [restart, shut] = menu.footer_buttons();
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
    if let Some(u) = under {
        u.restore(c, [LINE; 4], shade);
    }
}

/// The shadow of a box that opens from the taskbar: 6 pixels to the right
/// and away from the taskbar (to the left by a taskbar on the right).
/// Returns it for `Under::restore`.
pub fn shadow(c: &mut Canvas, r: Rect, edge: crate::taskbar::Edge) -> Option<(Rect, u8)> {
    use crate::taskbar::Edge;
    let (dx, dy) = match edge {
        Edge::Bottom => (6, -6),
        Edge::Top | Edge::Left => (6, 6),
        Edge::Right => (-6, 6),
    };
    let s = r.offset(dx, dy);
    let rows = if dy > 0 { Rect::new(s.x, r.bottom(), s.w, dy) } else { Rect::new(s.x, s.y, s.w, -dy) };
    let (top, bottom) = (s.y.max(r.y), s.bottom().min(r.bottom()));
    let x = if dx > 0 { r.right() } else { s.x };
    c.fill_alpha(rows, BLACK, 128);
    c.fill_alpha(Rect::new(x, top, dx.abs(), bottom - top), BLACK, 128);
    Some((s, 128))
}

/// The small pin by a pinned app in the menu, 8 x 11.
fn pin_mark(c: &mut Canvas, x: i32, y: i32, colour: Color) {
    c.fill(Rect::new(x + 2, y, 4, 4), colour);
    c.fill(Rect::new(x, y + 4, 8, 1), colour);
    c.fill(Rect::new(x + 3, y + 5, 2, 6), colour);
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
