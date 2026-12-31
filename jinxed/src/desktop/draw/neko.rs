//! The neko look: windows with a cream title bar and square corners, one
//! taskbar along an edge, and menus of the same flat colours (`mac`). See
//! docs/mockups/neko.png.

use super::*;
use crate::icon::Icon;
use crate::mac::{self, STRONG};

/// The files of the icons in `ICONS`: the apps in the order of `APPS`, any
/// other program, the menu's places, then those that are not in the menu.
pub const ICONS: &str = "/arcane/system/icons/";
pub const ICON_NAMES: [&str; 16] =
    ["files", "jyu", "paint", "edit", "zen", "settings", "app", "home", "system", "store", "music", "monitor", "calc", "camera", "view", "choose"];
const FIRST_MORE: usize = APPS.len() + 1 + PLACES.len();
/// The wallpaper, until the user has another.
pub const PICTURE: &str = "/arcane/system/wallpaper.png";

/// Which of them is `item`'s.
pub fn icon_of(item: Item) -> usize {
    let more = MORE.iter().position(|m| m.0 == item).map(|i| FIRST_MORE + i);
    more.or_else(|| APPS.iter().position(|p| p.0 == item)).unwrap_or(APPS.len())
}

/// And of a window that is of no app in the menu.
fn icon_of_window(kind: Kind) -> usize {
    match kind {
        Kind::View => FIRST_MORE + MORE.len(),
        Kind::Choose => FIRST_MORE + MORE.len() + 1,
        _ => APPS.len(),
    }
}

/// The settings' sections' icons, as pixels: 24 then 48 wide, in the order of
/// SECTIONS (tools/make-icons.js).
pub const SECTIONS_FILE: &str = "/arcane/system/icons/sections.icons";

/// What the look needs from the disk: the icons are not part of jinxed, whose
/// licence is another.
pub struct Kit {
    pub icons: [Icon; ICON_NAMES.len()],
    /// Those of the settings' sections (`SECTIONS_FILE`).
    pub sections: &'static [u8],
}

/// A menu, the edit box, the login: a flat box with an edge.
pub fn sheet(c: &mut Canvas, r: Rect) {
    c.fill(r, mac::BACK);
    c.frame(r, mac::CARD_EDGE);
}

/// The greys of notes and of labels.
pub fn greys(a: &Assets) -> (Color, Color) {
    if a.glass().is_some() { (mac::DIM, mac::GREY) } else { (DIM, GREY) }
}

/// A line between parts of a sheet, and a row under the pointer.
pub fn line(c: &mut Canvas, r: Rect) {
    c.fill(r, mac::RULE);
}

pub fn row(c: &mut Canvas, r: Rect) {
    c.fill(r, mac::BUTTON);
}

/// A window without its content.
pub fn window(c: &mut Canvas, a: &Assets, k: &Kit, w: &Window, focused: bool) {
    let (f, t) = (w.frame, w.title_bar());
    let (bar, ink) = if focused { (mac::CREAM, mac::INK) } else { (mac::CARD, mac::GREY) };
    c.frame(f, if focused { bar } else { mac::CARD_EDGE });
    c.fill(t, bar);
    c.fill(Rect::new(t.x, t.bottom(), t.w, 1), mac::CARD_EDGE);
    let icon = Rect::new(t.x + 6, t.y + (t.h - 16) / 2, 16, 16);
    window_icon(c, a, k, w, icon, ink);
    let clip = c.clip();
    c.set_clip(clip.intersect(w.title_text()));
    c.text(w.title_text().x, t.y + (t.h - CELL_H) / 2, title(w), ink, &font_of(w));
    c.set_clip(clip);
    for (i, (b, m)) in w.buttons().into_iter().zip(&a.buttons).enumerate() {
        if i != 1 || w.sizable {
            c.mask(b.x + (b.w - m.w as i32) / 2, b.y + (b.h - m.h as i32) / 2, m, ink, 255);
        }
    }
    c.fill(w.content(), mac::BACK);
}

/// The icon of `w`'s program, 16 wide.
fn window_icon(c: &mut Canvas, a: &Assets, k: &Kit, w: &Window, at: Rect, ink: Color) {
    match item_of(w.kind) {
        Some(item) => app_icon(c, a, item, at, ink, 16),
        None => k.icons[icon_of_window(w.kind)].draw(c, at.x, at.y, 16),
    }
}

/// The letters of `w`'s title: choose's are all words of arcane's own.
fn font_of(w: &Window) -> Font<'static> {
    if w.kind == Kind::Choose { Font::of(STRONG.capital()) } else { title_font(title(w)) }
}

/// An app's name starts with a capital; anything else is as it is.
fn title_font(title: &str) -> Font<'static> {
    let of = |name: &str| title.strip_prefix(name).is_some_and(|r| r.is_empty() || r.starts_with(" — "));
    let app = ["view", t!("applications"), t!("find")].into_iter().chain(MORE.iter().flat_map(|m| [m.1, tr(m.1)])).chain(APPS.iter().flat_map(|p| [p.1, tr(p.1)])).any(of);
    Font::of(if app { STRONG.capital() } else { STRONG })
}

/// The taskbar: arcane's button, the launchers, the widgets.
pub fn bar(c: &mut Canvas, d: &Desktop, a: &Assets, k: &Kit, s: &Status, l: &Layout) {
    if !l.shown {
        return c.fill(l.hidden_line(), mac::CREAM);
    }
    c.fill(l.bar, mac::BACK);
    if d.editing {
        super::bar::hatch(c, l.inner(), mac::BUTTON);
    }
    c.fill(l.line(), if d.editing { accent() } else { mac::CARD_EDGE });
    let j = l.arcane;
    let on = if d.menu_open { mac::INK } else { accent() };
    if d.menu_open {
        c.fill(j, mac::CREAM);
    }
    let labelled = d.bar.label && !l.vertical();
    c.mask(j.x + if labelled { 8 } else { (j.w - 24) / 2 }, j.y + (j.h - 24) / 2, &a.logo_24, on, 255);
    if labelled {
        c.text(j.x + 40, j.y + (j.h - CELL_H) / 2, "arcane", if d.menu_open { mac::INK } else { mac::TEXT }, &Font::of(STRONG));
    }
    launchers(c, d, a, k, l);
    if let Some(v) = l.volume {
        let icon = if s.volume == 0 { &a.volume_off } else { &a.volume };
        c.mask(v.x + (v.w - icon.w as i32) / 2, v.y + (v.h - icon.h as i32) / 2, icon, mac::TEXT, 255);
    }
    crate::notify::draw::bell(c, l.bell, s.news, d.bar.quiet, s.list);
    crate::control::button(c, l.control, s.control, true);
    crate::taskbar::draw_signs(c, &l.signs);
    super::bar::desks(c, d, l, [accent(), mac::CARD_EDGE, mac::BUTTON, mac::GREY, mac::CREAM], &mut |c, w, r| window_icon(c, a, k, w, r, mac::INK));
    if let (Some(r), Some(s)) = (l.battery, crate::battery::shown()) {
        crate::battery::draw(c, a, r, l.vertical(), s);
    }
    if let Some(r) = l.clock {
        let (first, second) = if l.vertical() { s.time.split_once(':').unwrap_or((s.time, "")) } else { (s.time, s.date) };
        let top = r.y + (r.h - 2 * CELL_H) / 2;
        for (i, (words, col)) in [(first, mac::TEXT), (second, mac::GREY)].into_iter().enumerate() {
            let y = top + i as i32 * CELL_H;
            controls::label(c, &a.name(), Rect::new(r.x, y, r.w, CELL_H), words, col);
        }
    }
    if let Some(r) = l.show_desktop {
        c.fill(if l.vertical() { Rect::new(r.x, r.y, r.w, 1) } else { Rect::new(r.x, r.y, 1, r.h) }, mac::CARD_EDGE);
    }
}

/// The name of the launcher under the pointer, over everything.
pub fn tip(c: &mut Canvas, d: &Desktop) {
    if let Some((name, r)) = d.tip() {
        c.fill(r, mac::CREAM);
        c.frame(r, mac::CARD_EDGE);
        controls::label(c, &title_font(name), r, name, mac::INK);
    }
}

fn launchers(c: &mut Canvas, d: &Desktop, a: &Assets, k: &Kit, l: &Layout) {
    let focused = d.focused();
    let pinned = d.bar.pinned().len();
    for (i, &s) in d.slots().as_slice().iter().enumerate() {
        let r = l.launcher(i);
        if r.is_empty() {
            continue;
        }
        let active = focused.is_some() && d.slot_windows(s).any(|w| Some(w.id) == focused);
        if d.moving() == Some(i) || d.hover_launcher == Some(i) {
            c.fill(r, mac::RAISED);
        } else if active {
            c.fill(r, mac::BUTTON);
        }
        let size = 24.min(r.w).min(r.h);
        let at = Rect::new(r.x + (r.w - size) / 2, r.y + (r.h - size) / 2, size, size);
        match s {
            Slot::App(item) => app_icon(c, a, item, at, mac::TEXT, size),
            Slot::Window(id) => k.icons[icon_of_window(d.get(id).map_or(Kind::App, |w| w.kind))].draw(c, at.x, at.y, size),
        }
        if d.slot_windows(s).count() > 0 {
            c.fill(l.mark(r, active), if active { accent() } else { mac::GREY });
        }
        if d.editing && i < pinned {
            super::bar::dashed(c, r.inset(2), mac::DIM);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
