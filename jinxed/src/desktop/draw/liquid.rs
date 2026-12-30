//! The desktop in liquid glass: the bar
//! along the top, the dock, windows with glass title bars (clear ones are
//! glass all over), and the sheets the menus are on.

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
/// other program, the menu's places, then those that are not in the menu.
pub const ICONS: &str = "/arcane/system/icons/";
pub const ICON_NAMES: [&str; 16] =
    ["files", "jyu", "paint", "edit", "browser", "settings", "app", "home", "system", "store", "music", "monitor", "calc", "camera", "view", "choose"];
const FIRST_MORE: usize = APPS.len() + 1 + PLACES.len();
/// Behind the glass, until the user has another wallpaper.
pub const PICTURE: &str = "/arcane/system/wallpaper.jpg";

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

/// What glass needs: the icons, and room to work in.
pub struct Kit {
    pub icons: [Icon; ICON_NAMES.len()],
    room: RefCell<Room>,
}

struct Room {
    scratch: Scratch,
    kept: [Kept; KEPT],
    /// Where they are.
    panes: &'static mut [Color],
    /// How many times `follow` was called.
    turn: u32,
    sheets: [Sheet; SHEETS],
    /// Where the sheets are.
    room: &'static mut [Color],
}

/// The dock's or a menu's glass without what is on it, from `at` in `room`.
#[derive(Clone, Copy)]
struct Sheet {
    r: Rect,
    at: usize,
}

/// As many as are open at a time: the dock, a menu, a popup, one to spare.
const SHEETS: usize = 4;

impl Room {
    fn new(scratch: &'static mut [Color], kept: &'static mut [Color]) -> Room {
        let (panes, room) = kept.split_at_mut(kept.len() / ROOMS * (ROOMS - 1));
        Room { scratch: Scratch::new(scratch), kept: [Kept { at: 0, of: None, now: false, used: 0 }; KEPT], panes, turn: 0, sheets: [Sheet { r: Rect::EMPTY, at: 0 }; SHEETS], room }
    }
}

/// The first room for `n` pixels between those `taken` (from where, and how
/// many), or after them.
fn free(taken: impl Iterator<Item = (usize, usize)> + Clone, n: usize) -> usize {
    let fits = |&at: &usize| taken.clone().all(|(from, len)| at + n <= from || from + len <= at);
    core::iter::once(0).chain(taken.clone().map(|(from, len)| from + len)).filter(fits).min().unwrap_or(usize::MAX)
}

/// A clear window without its content, from `at` in `panes`, as drawn from
/// `of`.
#[derive(Clone, Copy)]
struct Kept {
    at: usize,
    of: Option<Behind>,
    /// It is what shows now; else what did in `turn` `used`, and may again:
    /// Alt+Tab goes back and forth.
    now: bool,
    used: u32,
}

impl Kept {
    fn shows(&self, w: &Window) -> bool {
        self.now && self.of.is_some_and(|of| (of.id, of.frame) == (w.id, w.frame))
    }

    fn taken(&self) -> Option<(usize, usize)> {
        self.of.map(|of| (self.at, (of.frame.w * of.frame.h) as usize))
    }
}

/// How many panes of clear windows are kept, if there is room: others are
/// drawn from what is under them each time.
pub const KEPT: usize = 10;
/// How many times the screen's pixels are for them, and once for the sheets.
pub const ROOMS: usize = 4 + 1;

impl Kit {
    /// `scratch`: `glass::scratch_len` of the screen; `kept`: `ROOMS` times
    /// the screen's pixels.
    pub fn new(icons: [Icon; ICON_NAMES.len()], scratch: &'static mut [Color], kept: &'static mut [Color]) -> Kit {
        Kit { icons, room: RefCell::new(Room::new(scratch, kept)) }
    }

    /// Room for a screen of another size (as for `new`): nothing kept is
    /// right any more.
    pub fn set_room(&mut self, scratch: &'static mut [Color], kept: &'static mut [Color]) {
        self.room = RefCell::new(Room::new(scratch, kept));
    }

    fn pane(&self, c: &mut Canvas, area: Rect, p: &Pane) {
        glass::pane(c, area, p, &mut self.room.borrow_mut().scratch);
    }

    /// Finds which of the panes kept show now, and forgets the sheets that are
    /// no longer right.
    pub fn follow(&self, d: &mut Desktop) {
        let mut room = self.room.borrow_mut();
        room.turn = room.turn.wrapping_add(1);
        let turn = room.turn;
        for k in &mut room.kept {
            let Some(of) = k.of else { continue };
            let Some(w) = d.get(of.id).filter(|w| w.frame == of.frame) else {
                k.of = None;
                continue;
            };
            let behind = d.behind(w);
            k.now = w.shows() && (of == behind || k.now && d.holds(of.id, of.frame));
            if k.now {
                (k.of, k.used) = (Some(behind), turn);
            } else if of.ground != behind.ground {
                // Never again.
                k.of = None;
            }
        }
        for s in room.sheets.iter_mut().filter(|s| !d.sheet_holds(s.r)) {
            s.r = Rect::EMPTY;
        }
        d.fresh();
    }

    /// Is the glass of the sheet at `r`, drawn before, still right?
    pub fn lays(&self, r: Rect) -> bool {
        !r.is_empty() && self.room.borrow().sheets.iter().any(|s| s.r == r)
    }

    /// The glass `p` of a sheet, whole: as it was kept, or drawn, and kept if
    /// all of it was drawn.
    fn sheet(&self, c: &mut Canvas, p: &Pane) {
        let (r, n) = (p.r, (p.r.w.max(0) as i64 * p.r.h.max(0) as i64) as usize);
        if self.lays(r) {
            let room = self.room.borrow();
            if let Some(s) = room.sheets.iter().find(|s| s.r == r) {
                c.image(r.x, r.y, r.w, r.h, &room.room[s.at..s.at + n]);
            }
            return;
        }
        self.pane(c, r, p);
        let room = &mut *self.room.borrow_mut();
        let old = room.sheets;
        let Some(s) = room.sheets.iter_mut().find(|s| s.r.is_empty()) else { return };
        if r.intersect(c.clip()) != r {
            return;
        }
        let at = free(old.iter().filter(|s| !s.r.is_empty()).map(|s| (s.at, (s.r.w * s.r.h) as usize)), n);
        let Some(px) = room.room.get_mut(at..at.saturating_add(n)) else { return };
        for (to, y) in px.chunks_exact_mut(r.w.max(1) as usize).zip(r.y..) {
            to.copy_from_slice(&c.row(y)[r.x as usize..r.right() as usize]);
        }
        *s = Sheet { r, at };
    }

    /// Is `w`'s glass, drawn before, still right?
    pub fn keeps(&self, w: &Window) -> bool {
        self.room.borrow().kept.iter().any(|k| k.shows(w))
    }
}

/// Glass with text on it, and its shadow: menus, the edit box, the login.
pub fn sheet(c: &mut Canvas, k: &Kit, r: Rect, radius: i32) {
    glass::shadow(c, r, radius, 110);
    k.sheet(c, &Pane { r, radius, bezel: radius, depth: radius, soft: 5, tint: NIGHT, opacity: 172, light: 200 });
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
pub fn window(c: &mut Canvas, d: &Desktop, k: &Kit, w: &Window, focused: bool) -> Option<Under> {
    let f = w.frame;
    let mut low = None;
    let dark = if focused { 130 } else { 80 };
    if w.clear {
        let jyu = w.kind == Kind::Jyu;
        let radius = if jyu { JYU_R } else { APP_R };
        glass::shadow(c, f, radius, dark);
        let room = k.room.borrow();
        if let Some((at, n)) = room.kept.iter().find(|k| k.shows(w)).and_then(Kept::taken) {
            c.image(f.x, f.y, f.w, f.h, &room.panes[at..at + n]);
        }
        drop(room);
        if !k.keeps(w) {
            let light = if focused { 230 } else { 130 };
            let p = Pane { r: f, radius, bezel: 20, depth: 26, soft: 2, tint: 0x050d26, opacity: 132, light };
            k.pane(c, f, &if jyu { p } else { Pane { soft: 4, tint: 0x0b1530, opacity: 128, ..p } });
            keep(c, d, k, w);
        }
        if !jyu {
            low = Some(Under::save(c, f, APP_R, [false, false, true, true]));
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
    let title = title(w);
    let font = font_of(w);
    let len = font.width(title);
    let x = (f.x + (f.w - len) / 2).max(t.x);
    c.text(x, t.y + (t.h - CELL_H) / 2 + 1, title, if focused { WHITE } else { 0xb4bed6 }, &font);
    c.set_clip(clip);
    low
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

fn edge(focused: bool) -> Color {
    if focused { 0x4a6390 } else { 0x2b3a5c }
}

/// The lower corners of a window, once its content is drawn.
pub fn round(c: &mut Canvas, u: Under, w: &Window, focused: bool) {
    u.restore(c, (!w.clear).then_some([edge(focused); 4]), None);
}

/// `w` as it is now is right until something under it changes, if all of it
/// was drawn. In the place of those that no longer show, the oldest first;
/// never of one that does: that one may be about to be used.
fn keep(c: &Canvas, d: &Desktop, k: &Kit, w: &Window) {
    let f = w.frame;
    let seen = f.intersect(c.bounds());
    let n = (f.w as i64 * f.h as i64) as usize;
    let room = &mut *k.room.borrow_mut();
    if seen.intersect(c.clip()) != seen || room.panes.len() < n {
        return;
    }
    let (kept, at) = loop {
        let at = free(room.kept.iter().filter_map(Kept::taken), n);
        let none = room.kept.iter().position(|k| k.of.is_none());
        if let Some(i) = none.filter(|_| at <= room.panes.len() - n) {
            break (&mut room.kept[i], at);
        }
        let old = room.kept.iter_mut().filter(|k| k.of.is_some() && !k.now).max_by_key(|k| room.turn.wrapping_sub(k.used));
        let Some(old) = old else { return };
        old.of = None;
    };
    for y in seen.y..seen.bottom() {
        let to = at + ((y - f.y) * f.w + seen.x - f.x) as usize;
        room.panes[to..to + seen.w as usize].copy_from_slice(&c.row(y)[seen.x as usize..seen.right() as usize]);
    }
    *kept = Kept { at, of: Some(d.behind(w)), now: true, used: room.turn };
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
            c.text(l.arcane.right() + 10, y, title(w), 0xd5e2f5, &font_of(w));
        }
        if let Some(v) = l.volume {
            let icon = if s.volume == 0 { &a.volume_off } else { &a.volume };
            c.mask(v.x + (v.w - icon.w as i32) / 2, v.y + (v.h - icon.h as i32) / 2, icon, WHITE, 255);
        }
        crate::notify::draw::bell(c, l.bell, s.news, d.bar.quiet, false);
        if s.list {
            row(c, l.bell);
        }
        crate::control::button(c, l.control, s.control, true);
        crate::taskbar::draw_signs(c, &l.signs);
        super::bar::desks(c, d, l.desks, WHITE, 0x8fa3c8, 0x3d5078);
        if let (Some(r), Some(s)) = (l.battery, crate::battery::shown()) {
            crate::battery::draw(c, a, r, false, s);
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
        dock(c, d, a, k, l);
    }
    if let Some((name, r)) = d.tip() {
        k.pane(c, r, &Pane { r, radius: 12, bezel: 8, depth: 8, soft: 4, tint: NIGHT, opacity: 170, light: 160 });
        controls::label(c, &title_font(name), r, name, WHITE);
    }
}

fn dock(c: &mut Canvas, d: &Desktop, a: &Assets, k: &Kit, l: &Layout) {
    let r = l.bar;
    glass::shadow(c, r, DOCK_R, 100);
    k.sheet(c, &Pane { r, radius: DOCK_R, bezel: 24, depth: 28, soft: 1, tint: WHITE, opacity: 30, light: 243 });
    let focused = d.focused();
    let pinned = d.bar.pinned().len();
    for (i, &s) in d.slots().as_slice().iter().enumerate() {
        let r = l.launcher(i);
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
        match s {
            Slot::App(item) => app_icon(c, a, item, Rect::new(x, y, size, size), WHITE, size),
            Slot::Window(id) => k.icons[icon_of_window(d.get(id).map_or(Kind::App, |w| w.kind))].draw(c, x, y, size),
        }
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
pub(crate) mod tests;
