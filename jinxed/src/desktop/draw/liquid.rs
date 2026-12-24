//! The desktop in liquid glass: the bar
//! along the top, the dock, windows with glass title bars (jyu's is glass
//! all over), and the sheets the menus are on.

use core::cell::RefCell;

use super::round::{Under, MAX_R};
use super::*;
use crate::glass::{self, Icon, Pane, Scratch};
use crate::mac::STRONG;

/// How round windows, jyu's window, the dock and the menu are.
pub const APP_R: i32 = MAX_R;
const JYU_R: i32 = 20;
const DOCK_R: i32 = 24;
pub const SHEET_R: i32 = 20;
/// Deep blue behind text.
const NIGHT: Color = 0x0d2657;
const LIGHTS: [Color; 3] = [0xfebc2e, 0x28c840, 0xff5f57];
/// Lines and chosen rows on glass: white, out of 255.
const LINE_A: u8 = 34;
const ROW_A: u8 = 40;

/// The files of the icons in `ICONS`: the apps in the order of `APPS`, any
/// other program, then the menu's places.
pub const ICONS: &str = "/arcane/system/icons/";
pub const ICON_NAMES: [&str; 9] = ["files", "jyu", "paint", "edit", "browser", "settings", "app", "home", "system"];
/// Behind the glass, until the user has another wallpaper.
pub const PICTURE: &str = "/arcane/system/wallpaper.jpg";

/// What glass needs: the icons, and room to work in.
pub struct Kit {
    pub icons: [Icon; ICON_NAMES.len()],
    room: RefCell<Room>,
}

struct Room {
    scratch: Scratch,
    /// jyu's window without its text, and the frame it was drawn for.
    kept: &'static mut [Color],
    frame: Option<Rect>,
}

impl Kit {
    /// `scratch`: `glass::scratch_len` of the screen; `kept`: the screen's
    /// pixels.
    pub fn new(icons: [Icon; ICON_NAMES.len()], scratch: &'static mut [Color], kept: &'static mut [Color]) -> Kit {
        Kit { icons, room: RefCell::new(Room { scratch: Scratch::new(scratch), kept, frame: None }) }
    }

    fn pane(&self, c: &mut Canvas, area: Rect, p: &Pane) {
        glass::pane(c, area, p, &mut self.room.borrow_mut().scratch);
    }

    /// `damage` is to be drawn: jyu's glass is not to be kept if it is there.
    pub fn touched(&self, damage: Rect) {
        let mut room = self.room.borrow_mut();
        if room.frame.is_some_and(|f| !f.intersect(damage).is_empty()) {
            room.frame = None;
        }
    }

    /// Is jyu's glass, drawn before, still right for a window at `frame`?
    pub fn keeps(&self, frame: Rect) -> bool {
        self.room.borrow().frame == Some(frame)
    }
}

/// Glass with text on it, and its shadow: menus, the edit box, the login.
pub fn sheet(c: &mut Canvas, k: &Kit, r: Rect, radius: i32) {
    glass::shadow(c, r, radius, 110);
    k.pane(c, r, &Pane { r, radius, bezel: radius, depth: radius, soft: 5, tint: NIGHT, opacity: 172, light: 200 });
}

/// The greys of notes and of labels: lighter on glass.
pub fn greys(a: &Assets) -> (Color, Color) {
    if a.glass().is_some() { (0xc3cfe6, 0x9fb0d0) } else { (DIM, GREY) }
}

/// A line between parts of a sheet, and a row under the pointer.
pub fn line(c: &mut Canvas, r: Rect) {
    c.fill_alpha(r, WHITE, LINE_A);
}

pub fn row(c: &mut Canvas, r: Rect) {
    c.fill_alpha(r, WHITE, ROW_A);
}

/// A window without its content. Returns what is under its lower corners,
/// for `round` once the content is drawn, if it is not glass all over.
pub fn window(c: &mut Canvas, k: &Kit, w: &Window, focused: bool) -> Option<Under> {
    let f = w.frame;
    let mut low = None;
    let dark = if focused { 130 } else { 80 };
    if w.kind == Kind::Jyu {
        let kept = k.keeps(f);
        glass::shadow(c, f, JYU_R, dark);
        if kept {
            c.image(f.x, f.y, f.w, f.h, k.room.borrow().kept);
        } else {
            let light = if focused { 230 } else { 130 };
            k.pane(c, f, &Pane { r: f, radius: JYU_R, bezel: 20, depth: 26, soft: 2, tint: 0x050d26, opacity: 132, light });
            keep(c, k, f);
        }
    } else {
        glass::shadow(c, f, APP_R, dark);
        low = Some(Under::save(c, f, APP_R, [false, false, true, true]));
        let t = Rect::new(f.x, f.y, f.w, GLASS_TITLE_H + 2);
        let light = if focused { 200 } else { 110 };
        k.pane(c, t, &Pane { r: f, radius: APP_R, bezel: 14, depth: 16, soft: 3, tint: 0x0a1738, opacity: 140, light });
        let edge = edge(focused);
        c.fill(Rect::new(f.x, t.bottom(), 1, f.bottom() - t.bottom()), edge);
        c.fill(Rect::new(f.right() - 1, t.bottom(), 1, f.bottom() - t.bottom()), edge);
        c.fill(Rect::new(f.x, f.bottom() - 1, f.w, 1), edge);
        c.fill(w.content(), BLACK);
    }
    for (i, b) in w.buttons().into_iter().enumerate() {
        let on = focused && (i != 1 || w.sizable);
        c.disc(b.x + BUTTON / 2, b.y + BUTTON / 2, 6, if on { LIGHTS[i] } else { 0x65708f });
    }
    let t = w.title_text();
    let clip = c.clip();
    c.set_clip(clip.intersect(t));
    let font = title_font(w.title.as_str());
    let len = font.width(w.title.as_str());
    let x = (f.x + (f.w - len) / 2).max(t.x);
    c.text(x, t.y + (t.h - CELL_H) / 2 + 1, w.title.as_str(), if focused { WHITE } else { 0xb4bed6 }, &font);
    c.set_clip(clip);
    low
}

/// An app's name starts with a capital; anything else is as it is.
fn title_font(title: &str) -> Font<'static> {
    let app = APPS.iter().any(|p| title.strip_prefix(p.1).is_some_and(|r| r.is_empty() || r.starts_with(" — ")));
    Font::of(if app { STRONG.capital() } else { STRONG })
}

fn edge(focused: bool) -> Color {
    if focused { 0x4a6390 } else { 0x2b3a5c }
}

/// The lower corners of a window, once its content is drawn.
pub fn round(c: &mut Canvas, u: Under, focused: bool) {
    u.restore(c, [edge(focused); 4], None);
}

/// jyu's window as it is now is right until something near it changes, if
/// all of it was drawn.
fn keep(c: &Canvas, k: &Kit, f: Rect) {
    let seen = f.intersect(c.bounds());
    let mut room = k.room.borrow_mut();
    if seen.intersect(c.clip()) != seen || room.kept.len() < (f.w as i64 * f.h as i64) as usize {
        return;
    }
    for y in seen.y..seen.bottom() {
        let at = ((y - f.y) * f.w + seen.x - f.x) as usize;
        room.kept[at..at + seen.w as usize].copy_from_slice(&c.row(y)[seen.x as usize..seen.right() as usize]);
    }
    room.frame = Some(f);
}

/// The bar along the top, then the dock.
pub fn bars(c: &mut Canvas, d: &Desktop, a: &Assets, k: &Kit, s: &Status, l: &Layout) {
    let t = l.top;
    if !t.intersect(c.clip()).is_empty() {
        k.pane(c, t, &Pane { r: t, radius: 0, bezel: 1, depth: 0, soft: 5, tint: 0x0a1838, opacity: 96, light: 0 });
        if d.menu_open {
            row(c, l.arcane);
        }
        c.mask(l.arcane.x + 8, 2, &a.logo_24, WHITE, 255);
        let y = (t.h - CELL_H) / 2;
        if d.bar.label {
            c.text(l.arcane.x + 38, y, "arcane", WHITE, &Font::of(STRONG.capital()));
        }
        if let Some(w) = d.focused().and_then(|id| d.get(id)) {
            c.text(l.arcane.right() + 10, y, w.title.as_str(), 0xd5e2f5, &title_font(w.title.as_str()));
        }
        if let Some(v) = l.volume {
            let icon = if s.volume == 0 { &a.volume_off } else { &a.volume };
            c.mask(v.x + (v.w - icon.w as i32) / 2, v.y + (v.h - icon.h as i32) / 2, icon, WHITE, 255);
        }
        if let Some(r) = l.clock {
            let font = a.name();
            let x = r.right() - 12 - font.width(s.time);
            c.text(x, y, s.time, WHITE, &font);
            c.text(x - 10 - font.width(s.date), y, s.date, 0xd5e2f5, &font);
        }
        if let Some(r) = l.show_desktop {
            c.frame(Rect::new(r.x + 3, r.y + 8, 14, 11), WHITE);
        }
    }
    if l.shown && !l.bar.inset(-glass::SHADOW - 6).intersect(c.clip()).is_empty() {
        dock(c, d, k, l);
    }
    if let Some((name, r)) = d.tip() {
        k.pane(c, r, &Pane { r, radius: 12, bezel: 8, depth: 8, soft: 4, tint: NIGHT, opacity: 170, light: 160 });
        controls::label(c, &title_font(name), r, name, WHITE);
    }
}

fn dock(c: &mut Canvas, d: &Desktop, k: &Kit, l: &Layout) {
    let r = l.bar;
    glass::shadow(c, r, DOCK_R, 100);
    k.pane(c, r, &Pane { r, radius: DOCK_R, bezel: 24, depth: 28, soft: 1, tint: WHITE, opacity: 30, light: 243 });
    let focused = d.focused();
    let pinned = d.bar.pinned().len();
    for (i, &s) in d.slots().as_slice().iter().enumerate() {
        let r = l.launcher(i);
        let icon = match s {
            Slot::App(item) => APPS.iter().position(|p| p.0 == item).unwrap_or(APPS.len()),
            Slot::Window(_) => APPS.len(),
        };
        let mut size = r.w;
        let (mut x, mut y) = (r.x, r.y);
        if d.moving() == Some(i) {
            row(c, r.inset(-4));
        } else if d.hover_launcher == Some(i) {
            use crate::taskbar::{Edge, GROW};
            size += GROW;
            (x, y) = match l.edge {
                Edge::Bottom => (x - GROW / 2, y - GROW),
                Edge::Top => (x - GROW / 2, y),
                Edge::Left => (x, y - GROW / 2),
                Edge::Right => (x - GROW, y - GROW / 2),
            };
        }
        k.icons[icon].draw(c, x, y, size);
        if d.slot_windows(s).count() > 0 {
            let active = focused.is_some() && d.slot_windows(s).any(|w| Some(w.id) == focused);
            let m = l.mark(r, active);
            c.fill(m, if active { accent() } else { WHITE });
        }
        if d.editing && i < pinned {
            super::bar::dashed(c, r.inset(-3), WHITE);
        }
    }
}

#[cfg(test)]
mod tests;
