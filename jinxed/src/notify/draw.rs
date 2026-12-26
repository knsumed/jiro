//! Where the toasts, the list and the bell are, and how they look.

use lang::t;
use super::{wrap, Note, Notes, BODY, KEPT};
use crate::desktop::draw::bar::{check, panel, segment, POPUP_R};
use crate::desktop::draw::{controls, liquid, Assets, BLACK, DARK_LINE, GREY, LINE, ROW_HOVER, TEXT, TEXT_BRIGHT};
use crate::desktop::{self, Desktop};
use crate::gfx::{Canvas, Color, Rect, CELL_H, CELL_W};
use crate::taskbar::Edge;

const TOAST_W: i32 = 304;
const GAP: i32 = 8;
const PAD: i32 = 12;
/// Lines of text in a toast, and in the list.
const TOAST_LINES: usize = 4;
const LIST_LINES: usize = 2;
const BUTTON_H: i32 = 26;
const LIST_W: i32 = 360;
const LIST_H: i32 = 460;
const HEAD: i32 = 34;

/// How far the shadow of a box goes.
pub const ROUND: i32 = crate::glass::SHADOW + 6;

/// What is under the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    /// The cross of a toast.
    Close(u32),
    /// Its button, or the rest of it (`BODY`).
    Press(u32, u8),
    /// The list's buttons: do not disturb, clear.
    Quiet,
    Clear,
    /// The list, but nothing in it.
    List,
}

fn cols(w: i32) -> usize {
    ((w - 2 * PAD) / CELL_W) as usize
}

pub(super) fn toast_h(n: &Note) -> i32 {
    let lines = wrap(n.text.as_str(), cols(TOAST_W)).take(TOAST_LINES).count() as i32;
    8 + CELL_H + 4 + title_h(n) + lines * CELL_H + buttons_h(n) + 10
}

fn title_h(n: &Note) -> i32 {
    if n.title.is_empty() { 0 } else { CELL_H + 2 }
}

fn buttons_h(n: &Note) -> i32 {
    if n.buttons().next().is_some() { BUTTON_H + 8 } else { 0 }
}

/// The toasts and where each is: from the corner of the desktop by the
/// clock, the oldest nearest to it.
pub fn toasts<'a>(notes: &'a Notes, d: &Desktop) -> impl Iterator<Item = (&'a Note, Rect)> {
    // A hiding taskbar comes out over them.
    let l = d.layout();
    let (work, up) = (l.work, l.top.is_empty() && d.bar.edge != Edge::Top);
    let mut y = if up { work.bottom() - GAP } else { work.y + GAP };
    notes.shown().map(move |n| {
        let h = toast_h(n);
        if up {
            y -= h;
        }
        let r = Rect::new(work.right() - TOAST_W - GAP, y, TOAST_W, h);
        y += if up { -GAP } else { h + GAP };
        (n, r)
    })
}

/// All that the toasts cover, shadows too.
pub fn toasts_area(notes: &Notes, d: &Desktop) -> Rect {
    toasts(notes, d).fold(Rect::EMPTY, |all, (_, r)| all.union(r.inset(-ROUND)))
}

fn cross(r: Rect) -> Rect {
    Rect::new(r.right() - 24, r.y + 4, 20, 20)
}

fn button(r: Rect, i: usize, of: usize) -> Rect {
    let w = (r.w - 2 * PAD - (of as i32 - 1) * 8) / of as i32;
    Rect::new(r.x + PAD + i as i32 * (w + 8), r.bottom() - 10 - BUTTON_H, w, BUTTON_H)
}

pub fn toast_at(notes: &Notes, d: &Desktop, x: i32, y: i32) -> Option<Hit> {
    let (n, r) = toasts(notes, d).find(|(_, r)| r.contains(x, y))?;
    if cross(r).contains(x, y) {
        return Some(Hit::Close(n.id));
    }
    Some(press_at(n, r, x, y))
}

/// What a click at `x, y` presses of `n`, which is in `r`.
fn press_at(n: &Note, r: Rect, x: i32, y: i32) -> Hit {
    let of = n.buttons().count();
    let on = (0..of).find(|&i| button(r, i, of).contains(x, y));
    Hit::Press(n.id, on.map_or(BODY, |i| i as u8))
}

pub fn draw_toasts(c: &mut Canvas, a: &Assets, notes: &Notes, d: &Desktop, hover: Option<Hit>) {
    let clip = c.clip();
    for (n, r) in toasts(notes, d) {
        if r.inset(-ROUND).intersect(clip).is_empty() {
            continue;
        }
        let (under, shade) = panel(c, d, a, r, POPUP_R);
        if a.glass().is_none() {
            c.fill(Rect::new(r.x + 1, r.y + 1, 3, r.h - 2), if n.urgent { crate::appearance::accent() } else { LINE });
        } else if n.urgent {
            c.round(Rect::new(r.x + 5, r.y + 14, 3, r.h - 28), 1, crate::appearance::accent(), 255);
        }
        head(c, a, n, r);
        let x = cross(r);
        let on = hover == Some(Hit::Close(n.id));
        for (x0, x1) in [(x.x + 6, x.x + 13), (x.x + 13, x.x + 6)] {
            c.line(x0, x.y + 6, x1, x.y + 13, if on { TEXT_BRIGHT } else { liquid::greys(a).0 });
        }
        text(c, a, n, r.x + PAD, r.y + 8 + CELL_H + 4, cols(r.w), TOAST_LINES);
        buttons(c, a, n, r, hover);
        if let Some(u) = under {
            u.restore(c, [LINE; 4], shade);
        }
    }
}

fn buttons(c: &mut Canvas, a: &Assets, n: &Note, r: Rect, hover: Option<Hit>) {
    let of = n.buttons().count();
    for (i, label) in n.buttons().enumerate() {
        let b = button(r, i, of);
        let on = hover == Some(Hit::Press(n.id, i as u8));
        if a.glass().is_some() {
            controls::button(c, &a.label(), b, label, on, true);
            continue;
        }
        c.fill(b, if on { ROW_HOVER } else { BLACK });
        c.frame(b, if on { LINE } else { DARK_LINE });
        let fits = ((b.w - 8) / CELL_W) as usize;
        let len = label.chars().count().min(fits);
        cut(c, a, b.x + (b.w - len as i32 * CELL_W) / 2, b.y + (b.h - CELL_H) / 2, label, fits, if on { TEXT_BRIGHT } else { TEXT });
    }
}

/// The first `n` letters of `s`.
fn cut(c: &mut Canvas, a: &Assets, x: i32, y: i32, s: &str, n: usize, colour: Color) {
    let end = s.char_indices().nth(n).map_or(s.len(), |(i, _)| i);
    c.text(x, y, &s[..end], colour, &a.name());
}

/// Who it is from, and when.
fn head(c: &mut Canvas, a: &Assets, n: &Note, r: Rect) {
    let time = core::str::from_utf8(&n.time).unwrap_or("");
    cut(c, a, r.x + PAD, r.y + 8, n.who.as_str(), cols(r.w) - 10, liquid::greys(a).0);
    c.text(r.right() - 32 - 5 * CELL_W, r.y + 8, time, liquid::greys(a).1, &a.name());
}

/// The title and the text, `lines` of it.
fn text(c: &mut Canvas, a: &Assets, n: &Note, x: i32, mut y: i32, cols: usize, lines: usize) {
    if !n.title.is_empty() {
        let title = n.title.as_str();
        let end = title.char_indices().nth(cols).map_or(title.len(), |(i, _)| i);
        c.text(x, y, &title[..end], TEXT_BRIGHT, &a.name());
        y += CELL_H + 2;
    }
    for (i, l) in wrap(n.text.as_str(), cols).take(lines).enumerate() {
        c.text(x, y + i as i32 * CELL_H, l, TEXT, &a.name());
    }
}

/// The list, open from the bell.
pub fn list(d: &Desktop) -> Rect {
    let l = d.layout();
    let bell = l.bell;
    l.beside(Rect::new(bell.right() - LIST_W, bell.bottom() - LIST_H, 0, 0), LIST_W, LIST_H.min(desktop::h() - 2 * d.bar.size))
}

fn list_h(n: &Note) -> i32 {
    let lines = wrap(n.text.as_str(), cols(LIST_W)).take(LIST_LINES).count() as i32;
    8 + CELL_H + 2 + title_h(n) + lines * CELL_H + buttons_h(n) + 9
}

/// The newest first, from the `top`th on, as far as there is room.
fn rows(notes: &Notes, r: Rect, top: usize) -> impl Iterator<Item = (&Note, Rect)> {
    let mut y = r.y + HEAD;
    notes.all().iter().rev().skip(top).map_while(move |n| {
        let row = Rect::new(r.x + 1, y, r.w - 2, list_h(n));
        y = row.bottom();
        (y <= r.bottom() - HEAD).then_some((n, row))
    })
}

/// How far the list can go down.
pub fn list_end(notes: &Notes, d: &Desktop) -> usize {
    let r = list(d);
    (0..KEPT).find(|&top| rows(notes, r, top).count() + top >= notes.all().len()).unwrap_or(0)
}

fn quiet_box(r: Rect) -> Rect {
    Rect::new(r.x + PAD, r.bottom() - HEAD + 5, 22 + 14 * CELL_W, HEAD - 10)
}

fn clear_box(r: Rect) -> Rect {
    Rect::new(r.right() - PAD - 60, r.bottom() - HEAD + 5, 60, HEAD - 10)
}

pub fn list_at(notes: &Notes, d: &Desktop, top: usize, x: i32, y: i32) -> Option<Hit> {
    let r = list(d);
    if !r.contains(x, y) {
        return None;
    }
    Some(match () {
        _ if quiet_box(r).contains(x, y) => Hit::Quiet,
        _ if clear_box(r).contains(x, y) => Hit::Clear,
        _ => rows(notes, r, top).find(|(_, r)| r.contains(x, y)).map_or(Hit::List, |(n, r)| press_at(n, r, x, y)),
    })
}

pub fn draw_list(c: &mut Canvas, a: &Assets, notes: &Notes, d: &Desktop, top: usize, hover: Option<Hit>) {
    let r = list(d);
    if r.inset(-ROUND).intersect(c.clip()).is_empty() {
        return;
    }
    let (under, shade) = panel(c, d, a, r, POPUP_R);
    let glass = a.glass().is_some();
    let line = |c: &mut Canvas, y: i32| match glass {
        true => liquid::line(c, Rect::new(r.x + 14, y, r.w - 28, 1)),
        false => c.fill(Rect::new(r.x + 1, y, r.w - 2, 1), DARK_LINE),
    };
    c.text(r.x + PAD, r.y + (HEAD - CELL_H) / 2, if glass { t!("Notifications") } else { t!(">notifications") }, TEXT_BRIGHT, &a.name());
    line(c, r.y + HEAD - 1);
    if notes.all().is_empty() {
        c.text(r.x + PAD, r.y + HEAD + 12, t!("nothing yet"), liquid::greys(a).1, &a.label());
    }
    for (n, row) in rows(notes, r, top) {
        if hover == Some(Hit::Press(n.id, BODY)) {
            match glass {
                true => c.round(row.inset(3), 9, crate::desktop::draw::WHITE, 40),
                false => c.fill(row, ROW_HOVER),
            }
        }
        head(c, a, n, row);
        text(c, a, n, row.x + PAD, row.y + 8 + CELL_H + 2, cols(LIST_W), LIST_LINES);
        buttons(c, a, n, row, hover);
        line(c, row.bottom() - 1);
    }
    let (quiet, clear) = (quiet_box(r), clear_box(r));
    line(c, r.bottom() - HEAD);
    check(c, a, quiet, t!("do not disturb"), d.bar.quiet);
    match glass {
        true => controls::button(c, &a.label(), clear, t!("Clear"), false, true),
        false => segment(c, a, clear, t!("clear"), false),
    }
    if let Some(u) = under {
        u.restore(c, [LINE; 4], shade);
    }
}

/// The bell, 13 x 14, with its top left corner at `x, y`.
const BELL: [&str; 14] = [
    "......#......",
    "....#####....",
    "...#######...",
    "..#########..",
    "..#########..",
    "..#########..",
    "..#########..",
    "..#########..",
    ".###########.",
    ".###########.",
    "#############",
    ".............",
    ".....###.....",
    "......#......",
];

/// The taskbar's bell in `r`: with a dot when something came, struck out
/// for do not disturb.
pub fn bell(c: &mut Canvas, r: Rect, news: bool, quiet: bool, on: bool) {
    if on {
        c.fill(Rect::new(r.x + 1, r.y, r.w - 1, r.h), ROW_HOVER);
    }
    let (x, y) = (r.x + (r.w - 13) / 2, r.y + (r.h - 14) / 2);
    let colour = match (quiet, crate::appearance::glass()) {
        (true, true) => crate::mac::GREY,
        (true, false) => GREY,
        _ => TEXT,
    };
    for (j, row) in BELL.iter().enumerate() {
        let from = row.find('#').unwrap_or(row.len());
        let to = row.rfind('#').map_or(from, |i| i + 1);
        c.fill(Rect::new(x + from as i32, y + j as i32, (to - from) as i32, 1), colour);
    }
    if quiet {
        c.line(x, y + 13, x + 12, y, TEXT);
    }
    if news {
        c.disc(x + 11, y + 2, 3, crate::appearance::accent());
    }
}
