//! Draws the desktop as in docs/mockups/desktop-simple.html (1440x900
//! there, 1280x800 here: the wallpaper is scaled by 8/9, the controls keep
//! their pixel sizes).

pub mod bar;
pub mod controls;
pub mod liquid;
pub mod round;

use super::dither::{self, Grey};
use super::*;
use crate::appearance::Wall;
use crate::gfx::{Canvas, Color, Font, Mask, CELL_H, CELL_W};
use lang::{t, tr};
use round::{Under, ALL};

/// How round windows and the arcane menu are, with rounded corners.
pub const WINDOW_R: i32 = 8;

/// arcane's other wallpapers' greys.
/// Warm darks and lights, as in the mockups.
pub const LINE: Color = 0x54486a;
pub const TEXT: Color = 0xecdfd4;
pub const TEXT_BRIGHT: Color = 0xf1e6dc;
pub const WHITE: Color = 0xffffff;
pub const DIM: Color = 0x9c93ad;
pub const GREY: Color = 0x655f7a;
pub use crate::appearance::accent;
pub const PANEL: Color = 0x161020;
pub const TITLE_BG: Color = 0x1a1426;
pub const BUTTON_BG: Color = 0x2c2140;
pub const DARK_LINE: Color = 0x3a3050;
/// Something chosen (a segment, a page): light, with dark text.
pub const HOVER: Color = 0xa99ac4;
/// A menu row under the pointer.
pub const ROW_HOVER: Color = 0x2c2140;
pub const BLACK: Color = 0x000000;

macro_rules! asset {
    ($name:literal) => {
        Mask::from_a8(include_bytes!(concat!("../../assets/", $name, ".a8")))
    };
}

/// The font and the icons, from jinxed/assets.
pub struct Assets {
    pub font: Font<'static>,
    /// files, jyu, paint, edit, browser, settings (the order of `APPS`).
    pub menu: [Mask<'static>; 6],
    /// Of those in `MORE`.
    pub more: [Mask<'static>; MORE.len()],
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
    /// arcane's own pictures, unpacked (`dither::LOGIN`, `dither::WALL`).
    pub login_grey: Option<Grey<'static>>,
    pub wall_grey: Option<Grey<'static>>,
    /// One of them dithered at the screen's size, and the accent it was
    /// drawn in: drawn once, copied when the screen is redrawn.
    pub backdrop: Option<Backdrop>,
    /// What the glass look is drawn with, once loaded.
    pub kit: Option<liquid::Kit>,
}

/// A screen-sized copy of a dithered picture, or of the glass look's.
#[derive(Clone, Copy)]
pub struct Backdrop {
    pub login: bool,
    pub accent: Color,
    /// Not dithered: the glass look's, the same whatever the accent.
    pub smooth: bool,
    pub px: &'static [Color],
}

impl Assets {
    pub fn load() -> Assets {
        Assets {
            font: Font::new(asset!("font")).with(include_bytes!("../../assets/font-more.a4")),
            menu: [
                asset!("menu-files"),
                asset!("menu-jyu"),
                asset!("menu-paint"),
                asset!("menu-edit"),
                asset!("menu-browser"),
                asset!("menu-settings"),
            ],
            more: [asset!("menu-store"), asset!("menu-music"), asset!("menu-monitor"), asset!("menu-calc"), asset!("menu-camera")],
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
            login_grey: test_grey(dither::LOGIN),
            wall_grey: test_grey(dither::WALL),
            backdrop: None,
            kit: None,
        }
    }

    /// The kit, when the desktop is drawn in glass.
    pub fn glass(&self) -> Option<&liquid::Kit> {
        self.kit.as_ref().filter(|_| crate::appearance::glass())
    }

    /// What labels are written in: the glass look's letters, starting with
    /// a capital, or jyu's font.
    pub fn label(&self) -> Font<'static> {
        if self.glass().is_some() { Font::of(crate::mac::PLAIN.capital()) } else { self.font }
    }

    /// The same for names, which are left as they are.
    pub fn name(&self) -> Font<'static> {
        if self.glass().is_some() { Font::of(crate::mac::PLAIN) } else { self.font }
    }

    /// The copy of the login's picture (`login`) or the wallpaper's, if it
    /// is there and in the accent now.
    pub fn backdrop(&self, login: bool) -> Option<&'static [Color]> {
        self.backdrop.filter(|b| b.smooth || b.login == login && b.accent == accent()).map(|b| b.px)
    }
}

/// jinxed unpacks the pictures into frames of its own (jinxed's ui); the
/// tests on the host unpack them here.
#[cfg(test)]
fn test_grey(file: &'static [u8]) -> Option<Grey<'static>> {
    let (w, h) = dither::size(file);
    let out: &'static mut [u8] = Box::leak(vec![0u8; w * h].into_boxed_slice());
    dither::unpack(file, out)
}

#[cfg(not(test))]
fn test_grey(_: &'static [u8]) -> Option<Grey<'static>> {
    None
}

/// `g` dithered over `r`: from the screen-sized copy when there is one,
/// else drawn now. Without the picture, the ramp's dark end.
pub fn paint_dithered(c: &mut Canvas, g: Option<Grey>, copy: Option<&[Color]>, r: Rect) {
    match (g, copy) {
        (_, Some(px)) if r == Rect::new(0, 0, w(), h()) => c.image(0, 0, r.w, r.h, px),
        (Some(g), _) => dither::paint(c, g, r, dither::dot(r.w), dither::ramp()),
        (None, _) => c.fill(r, dither::BG),
    }
}

/// What the taskbar shows on the right.
pub struct Status<'a> {
    /// "14:32"
    pub time: &'a str,
    /// "2026-12-16"
    pub date: &'a str,
    pub volume: u8,
    /// Notifications came; their list is open.
    pub news: bool,
    pub list: bool,
    /// The control centre is open.
    pub control: bool,
}

/// Draws everything inside the canvas's clip. `content` draws a window's
/// content; the canvas is clipped to it.
pub fn draw(c: &mut Canvas, d: &Desktop, a: &Assets, s: &Status, content: &mut dyn FnMut(&Window, &mut Canvas)) {
    let clip = c.clip();
    if clip.is_empty() {
        return;
    }
    let glass = a.glass();
    let rounded = d.bar.rounded && glass.is_none();
    let shown = || d.windows().filter(|w| w.shows());
    // A window's content hides all that is under it (but not at its round
    // corners): when it holds the clip, the drawing starts there.
    let hides = |w: &Window| {
        if let Some(k) = glass {
            // A clear one shows what is under it, unless that is kept.
            let lower = Rect::new(clip.x, w.frame.bottom() - liquid::APP_R, clip.w, liquid::APP_R);
            return if w.clear {
                k.keeps(w) && w.frame.intersect(clip) == clip
            } else {
                w.content().intersect(clip) == clip && lower.intersect(clip).is_empty()
            };
        }
        let r = w.content();
        (if rounded { r.inset(WINDOW_R) } else { r }).intersect(clip) == clip
    };
    let hidden = shown().enumerate().filter(|(_, w)| hides(w)).last().map(|(i, _)| i);
    // The same under a menu's glass that is kept.
    let menu_hides = d.menu_open && glass.is_some_and(|k| k.lays(d.menu().0)) && d.menu().0.intersect(clip) == clip;
    if hidden.is_none() && !menu_hides {
        wallpaper(c, a);
    }
    for w in shown().skip(if menu_hides { usize::MAX } else { hidden.unwrap_or(0) }) {
        if w.area().intersect(clip).is_empty() {
            continue;
        }
        one(c, d, a, w, content);
    }
    if let Some(r) = d.preview() {
        let r = r.inset(6);
        c.fill_alpha(r, accent(), 70);
        for i in 0..2 {
            c.frame(r.inset(i), accent());
        }
    }
    if d.menu_open {
        menu(c, a, d);
    }
    let l = d.layout();
    if let Some(k) = glass {
        liquid::bars(c, d, a, k, s, &l);
    } else if !l.bar.intersect(clip).is_empty() {
        bar::bar(c, d, a, s, &l);
    }
    if d.editing {
        bar::edit_box(c, d, a);
    }
    if let Some(p) = &d.popup {
        bar::popup(c, d, a, p);
    }
}

/// Window `w` over what is drawn already.
fn one(c: &mut Canvas, d: &Desktop, a: &Assets, w: &Window, content: &mut dyn FnMut(&Window, &mut Canvas)) {
    let (clip, glass) = (c.clip(), a.glass());
    let rounded = d.bar.rounded && glass.is_none();
    let f = w.frame;
    let focused = d.focused() == Some(w.id);
    let under = rounded.then(|| Under::save(c, f, WINDOW_R, ALL));
    let low = match glass {
        Some(k) => liquid::window(c, d, k, w, focused),
        None => {
            window(c, a, w, focused);
            None
        }
    };
    let inner = w.content().intersect(clip);
    if !inner.is_empty() {
        c.set_clip(inner);
        content(w, c);
        c.set_clip(clip);
    }
    if let Some(u) = under {
        u.restore(c, [border(focused); 4], None);
    }
    if let Some(u) = low {
        liquid::round(c, u, w, focused);
    }
}

/// Window `w` over the wallpaper, whatever is over it on the desktop.
pub fn alone(c: &mut Canvas, d: &Desktop, a: &Assets, w: &Window, content: &mut dyn FnMut(&Window, &mut Canvas)) {
    wallpaper(c, a);
    one(c, d, a, w, content);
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
/// settings). A picture with none loaded draws arcane's.
pub fn paint_wall(c: &mut Canvas, a: &Assets, wall: Wall, r: Rect) {
    match a.picture.filter(|_| wall == Wall::Picture) {
        Some(p) if r.w == w() && r.h == h() => c.image(r.x, r.y, r.w, r.h, p),
        Some(p) => thumb(c, p, r),
        None => match a.backdrop.filter(|b| b.smooth && r != Rect::new(0, 0, w(), h())) {
            Some(b) => thumb(c, b.px, r),
            None => paint_dithered(c, a.wall_grey, a.backdrop(false), r),
        },
    }
}

/// A thumbnail of the screen-sized `p` in `r`: every n-th pixel.
fn thumb(c: &mut Canvas, p: &[Color], r: Rect) {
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

/// A window's border: lighter on the focused one.
fn border(focused: bool) -> Color {
    if focused { LINE } else { DARK_LINE }
}

/// A window's title: arcane's own programs have a name in each language.
pub fn title(w: &Window) -> &str {
    if matches!(w.kind, Kind::App | Kind::View | Kind::Choose) { w.title.as_str() } else { tr(w.title.as_str()) }
}

/// A thin border, the title bar with its dot, title, minimize and close.
fn window(c: &mut Canvas, a: &Assets, w: &Window, focused: bool) {
    let f = w.frame;
    c.frame(f, border(focused));
    let t = w.title_bar();
    c.fill(t, TITLE_BG);
    c.fill(Rect::new(f.x + 1, t.bottom(), f.w - 2, 1), DARK_LINE);
    c.fill(Rect::new(t.x + 9, t.y + 9, 7, 7), if focused { accent() } else { LINE });
    let clip = c.clip();
    c.set_clip(clip.intersect(w.title_text()));
    c.text(t.x + 22, t.y + 4, title(w), if focused { TEXT } else { DIM }, &a.font);
    c.set_clip(clip);
    for (i, (b, m)) in w.buttons().into_iter().zip(&a.buttons).enumerate() {
        if i == 1 && !w.sizable {
            continue;
        }
        c.mask(b.x + 4, b.y + 4, m, if focused { TEXT } else { DIM }, 255);
    }
    c.fill(w.content(), BLACK);
}

/// `item`'s icon in the middle of `r`: arcane's own in `colour`, a listed
/// program's in its colours; on glass, `size` wide.
fn app_icon(c: &mut Canvas, a: &Assets, item: Item, r: Rect, colour: Color, size: i32) {
    let square = |n: i32| Rect::new(r.x + (r.w - n) / 2, r.y + (r.h - n) / 2, n, n);
    let listed = if let Item::Listed(l) = item { launchers::icon(l) } else { None };
    if let Some(px) = listed {
        crate::glass::icon(c, px, launchers::ICON, square(if a.glass().is_some() { size } else { 24 }));
        return;
    }
    if let Some(k) = a.glass() {
        let r = square(size);
        k.icons[liquid::icon_of(item)].draw(c, r.x, r.y, size);
        return;
    }
    let more = MORE.iter().position(|m| m.0 == item).map(|i| &a.more[i]);
    let m = more.or_else(|| APPS.iter().position(|p| p.0 == item).map(|i| &a.menu[i])).unwrap_or(&a.bar[2]);
    c.mask(r.x + (r.w - m.w as i32) / 2, r.y + (r.h - m.h as i32) / 2, m, colour, 255);
}

fn menu(c: &mut Canvas, a: &Assets, d: &Desktop) {
    let hover = d.hover;
    let menu = d.menu();
    let m = menu.0;
    let x0 = m.x;
    let outline = Rect::new(m.x - 1, m.y, m.w + 1, m.h + 1);
    let glass = a.glass();
    let (dim, grey) = liquid::greys(a);
    let font = a.label();
    let under = (d.bar.rounded && glass.is_none()).then(|| Under::save(c, outline, WINDOW_R, ALL));
    if let Some(k) = glass {
        liquid::sheet(c, k, m, liquid::SHEET_R);
    } else {
        c.fill(m, PANEL);
        c.frame(outline, LINE);
    }
    let line = |c: &mut Canvas, y: i32| match glass {
        Some(_) => liquid::line(c, Rect::new(m.x + 14, y, m.w - 28, 1)),
        None => c.fill(Rect::new(m.x, y, m.w - 1, 1), DARK_LINE),
    };
    let lit = |c: &mut Canvas, r: Rect| match glass {
        Some(_) => liquid::row(c, r.intersect(m.inset(8))),
        None => c.fill(r, ROW_HOVER),
    };
    // Header: the logo, the name, the version.
    let hy = m.y + 1;
    c.mask(x0 + 16, hy + 12, &a.logo_40, accent(), 255);
    c.text(x0 + 70, hy + 14, "arcane", TEXT_BRIGHT, &font);
    c.text(x0 + 70, hy + 32, "jinxed 0.1", dim, &font);
    line(c, hy + MENU_HEADER_H);
    // Applications: name, and what it is on the right.
    c.text(x0 + 16, menu.app_row(0).y - LABEL_H + 2, t!("applications"), grey, &font);
    for (i, (item, name, note)) in APPS.iter().enumerate() {
        let r = menu.app_row(i);
        let on = hover == Some(Row::App(i));
        if on {
            lit(c, r);
        }
        let fg = if on { TEXT_BRIGHT } else { TEXT };
        match glass {
            Some(k) => k.icons[i].draw(c, x0 + 14, r.y + 4, 24),
            None => c.mask(x0 + 16, r.y + 7, &a.menu[i], dim, 255),
        }
        let note = tr(note);
        c.text(x0 + 46, r.y + 8, tr(name), fg, &font);
        c.text(r.right() - 40 - font.width(note), r.y + 8, note, dim, &font);
        if d.bar.is_pinned(*item) {
            pin_mark(c, r.right() - 24, r.y + 10, grey);
        }
    }
    // What is installed, beside them.
    let first = menu.listed_row(0);
    c.text(first.x + 16, first.y - LABEL_H + 2, if a.glass().is_some() { t!("Installed") } else { t!("installed") }, grey, &font);
    for x in (first.x..m.right()).step_by(LIST_W as usize) {
        let r = Rect::new(x - 1, hy + MENU_HEADER_H, 1, menu.footer().y - hy - MENU_HEADER_H);
        match glass {
            Some(_) => liquid::line(c, r),
            None => c.fill(r, DARK_LINE),
        }
    }
    for (i, item) in (0..).map_while(|i| Some((i, listed(i)?))) {
        let r = menu.listed_row(i);
        if r.is_empty() {
            break;
        }
        let on = hover == Some(Row::Listed(i));
        if on {
            lit(c, r);
        }
        app_icon(c, a, item, Rect::new(r.x + 12, r.y, 26, r.h), dim, 24);
        let clip = c.clip();
        c.set_clip(clip.intersect(Rect::new(r.x, r.y, r.w - 28, r.h)));
        // Another's name stays as it gave it.
        let name = if matches!(item, Item::Listed(_)) { task_name(item) } else { tr(task_name(item)) };
        c.text(r.x + 46, r.y + 8, name, if on { TEXT_BRIGHT } else { TEXT }, &font);
        c.set_clip(clip);
        if d.bar.is_pinned(item) {
            pin_mark(c, r.right() - 20, r.y + 10, grey);
        }
    }
    // Places.
    let py = menu.place_row(0).y - LABEL_H - 8 - 1;
    line(c, py);
    c.text(x0 + 16, menu.place_row(0).y - LABEL_H + 2, t!("places"), grey, &font);
    for (i, (_, name)) in PLACES.iter().enumerate() {
        let r = menu.place_row(i);
        let on = hover == Some(Row::Place(i));
        if on {
            lit(c, r);
        }
        match glass {
            Some(k) => k.icons[APPS.len() + 1 + i].draw(c, x0 + 14, r.y + 3, 24),
            None => {
                c.text(x0 + 20, r.y + 7, "/", dim, &font);
            }
        }
        c.text(x0 + 46, r.y + 7, tr(name), if on { TEXT_BRIGHT } else { TEXT }, &font);
    }
    // Footer: lock, suspend, restart and shut down, as plain links.
    let f = menu.footer();
    line(c, f.y);
    let (pad, room) = super::Menu::footer_pads();
    let [lock, suspend] = menu.left_buttons();
    for (r, label, row, can) in [(lock, t!("lock"), Row::Lock, d.can_lock), (suspend, t!("suspend"), Row::Suspend, true)] {
        let on = hover == Some(row) && can;
        if on {
            lit(c, r);
        }
        c.text(r.x + pad, r.y + 6, label, if !can { grey } else if on { TEXT_BRIGHT } else { TEXT }, &font);
    }
    let [restart, shut] = menu.footer_buttons();
    for (r, label, icon, row) in [(restart, t!("restart"), &a.restart, Row::Restart), (shut, t!("shut down"), &a.shutdown, Row::ShutDown)] {
        let on = hover == Some(row);
        if on {
            lit(c, r);
        }
        let icon_colour = if row == Row::ShutDown { accent() } else { dim };
        if room > 0 {
            c.mask(r.x + pad, r.y + 8, icon, icon_colour, 255);
        }
        c.text(r.x + pad + room, r.y + 6, label, if on { TEXT_BRIGHT } else { TEXT }, &font);
    }
    if let Some(u) = under {
        u.restore(c, [LINE; 4], None);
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
