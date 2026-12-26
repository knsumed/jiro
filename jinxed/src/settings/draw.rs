//! Drawing the settings window: the list of sections and the page.

use core::fmt::Write;

use super::*;
use crate::appearance::Wall;
use crate::battery;
use crate::desktop::draw::{
    accent, paint_wall, Assets, BLACK, DARK_LINE, DIM, GREY, HOVER, LINE, PANEL, TEXT, TEXT_BRIGHT, WHITE,
};
use crate::desktop::draw::controls;
use crate::gfx::{Canvas, Font, CELL_H, CELL_W};
use crate::mac;
use crate::wifi::{bars, Security};
use super::wifi::Chosen;
use crate::taskbar::{VISIBILITY_NAMES, WIDGETS};
use lang::{key, say, t, tr};

const SEP: Color = 0x281f3a;
const OFF: Color = 0x524a66;
const KNOB: Color = HOVER;

/// Text made with `write!`, up to N bytes (the rest is cut).
pub struct Buf<const N: usize> {
    b: [u8; N],
    n: usize,
}

impl<const N: usize> Buf<N> {
    pub fn new() -> Self {
        Buf { b: [0; N], n: 0 }
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.b[..self.n]).unwrap_or("")
    }

    /// For what held a secret.
    pub fn wipe(&mut self) {
        crate::crypto::wipe(&mut self.b);
        self.n = 0;
    }
}

impl<const N: usize> Default for Buf<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Write for Buf<N> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for ch in s.chars() {
            let mut t = [0u8; 4];
            let e = ch.encode_utf8(&mut t).as_bytes();
            if self.n + e.len() > N {
                return Ok(());
            }
            self.b[self.n..self.n + e.len()].copy_from_slice(e);
            self.n += e.len();
        }
        Ok(())
    }
}

/// The page, in the window whose content is at `o`.
struct Page<'a, 'b> {
    c: &'a mut Canvas<'b>,
    a: &'a Assets,
    o: Rect,
    /// The glass look's page: round groups, switches, Inter.
    mac: bool,
}

impl Page<'_, '_> {
    fn at(&self, r: Rect) -> Rect {
        r.offset(self.o.x, self.o.y)
    }

    fn fill(&mut self, r: Rect, col: Color) {
        let r = self.at(r);
        self.c.fill(r, col);
    }

    fn frame(&mut self, r: Rect, col: Color) {
        let r = self.at(r);
        self.c.frame(r, col);
    }

    /// One of arcane's texts, in the language in use. What is not (a name,
    /// a number) is `raw`.
    fn text(&mut self, x: i32, y: i32, s: &str, col: Color) -> i32 {
        self.said(x, y, tr(s), col)
    }

    /// Words already in the language in use.
    fn said(&mut self, x: i32, y: i32, s: &str, col: Color) -> i32 {
        self.write(x, y, s, col, &self.a.label())
    }

    /// The start of `s` that fits in `w` pixels, or its end.
    fn cut<'b>(&self, mut s: &'b str, w: i32, end: bool) -> &'b str {
        let mut left = s.chars();
        while self.a.name().width(s) > w && if end { left.next() } else { left.next_back() }.is_some() {
            s = left.as_str();
        }
        s
    }

    /// A name or a value, as it is.
    fn raw(&mut self, x: i32, y: i32, s: &str, col: Color) -> i32 {
        self.write(x, y, s, col, &self.a.name())
    }

    fn write(&mut self, x: i32, y: i32, s: &str, col: Color, font: &Font) -> i32 {
        let col = if self.mac { light(col) } else { col };
        self.c.text(self.o.x + x, self.o.y + y, s, col, font) - self.o.x
    }

    /// The round box a page's rows are in, from `y0` to `y1`.
    fn group(&mut self, y0: i32, y1: i32) {
        if self.mac {
            let r = self.at(Rect::new(PX - 14, y0, PR - PX + 28, y1 - y0));
            controls::panel(self.c, r, 10, mac::CARD, Some(mac::CARD_EDGE));
        }
    }

    /// Text centred in `r`.
    fn label(&mut self, r: Rect, s: &str, col: Color) {
        let s = tr(s);
        let w = self.a.label().width(s);
        #[cfg(test)]
        assert!(w <= r.w - 4, "{s:?} does not fit in {} pixels", r.w);
        self.said(r.x + (r.w - w) / 2, r.y + (r.h - CELL_H) / 2, s, col);
    }

    fn line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, col: Color) {
        let (ox, oy) = (self.o.x, self.o.y);
        self.c.line(ox + x0, oy + y0, ox + x1, oy + y1, col);
    }

    /// A row's name, and the line above it (not above the first).
    fn row(&mut self, y: i32, name: &str, first: bool) {
        if !first {
            let sep = if self.mac { mac::RULE } else { SEP };
            self.fill(Rect::new(PX, y, PR - PX + if self.mac { 13 } else { 0 }, 1), sep);
        }
        self.text(PX, y + 10, name, if self.mac { mac::TEXT } else { DIM });
    }

    /// Segments side by side; `on` is lit, all greyed if not `enabled`.
    fn segments(&mut self, rects: &[Rect], names: &[&str], on: usize, enabled: bool) {
        if self.mac {
            let mut at = [Rect::EMPTY; 4];
            for (a, r) in at.iter_mut().zip(rects) {
                *a = self.at(*r);
            }
            return controls::segments(self.c, &self.a.label(), &at[..rects.len().min(4)], names, on, enabled);
        }
        let (Some(first), Some(last)) = (rects.first(), rects.last()) else { return };
        let all = first.union(*last);
        for (i, (r, name)) in rects.iter().zip(names).enumerate() {
            let lit = i == on;
            if lit {
                self.fill(*r, if enabled { HOVER } else { DARK_LINE });
            }
            if i > 0 {
                self.fill(Rect::new(r.x, r.y, 1, r.h), DARK_LINE);
            }
            let col = match (enabled, lit) {
                (true, true) => BLACK,
                (true, false) => TEXT_BRIGHT,
                (false, true) => DIM,
                (false, false) => OFF,
            };
            self.label(*r, name, col);
        }
        self.frame(all, if enabled { LINE } else { DARK_LINE });
    }

    /// A square box ticked in the accent, and its words.
    fn check(&mut self, r: Rect, name: &str, on: bool) {
        if self.mac {
            let r = self.at(r);
            return controls::check(self.c, &self.a.label(), r, name, on, false);
        }
        let b = Rect::new(r.x, r.y + 3, 12, 12);
        self.fill(b, BLACK);
        self.frame(b, if on { TEXT } else { LINE });
        if on {
            self.fill(b.inset(3), accent());
        }
        self.text(r.x + 20, r.y + 1, name, if on { WHITE } else { TEXT_BRIGHT });
    }

    fn toggle(&mut self, r: Rect, on: bool, enabled: bool) {
        if self.mac {
            let r = self.at(r);
            return controls::switch(self.c, r, on, enabled);
        }
        self.fill(r, BLACK);
        self.frame(r, if !enabled { DARK_LINE } else if on { TEXT } else { LINE });
        let k = if on { Rect::new(r.right() - 14, r.y + 3, 11, 12) } else { Rect::new(r.x + 3, r.y + 3, 11, 12) };
        self.fill(k, if !enabled { DARK_LINE } else if on { accent() } else { LINE });
        let word = if on { "on" } else { "off" };
        self.text(r.right() + 10, r.y + 1, word, if enabled { TEXT_BRIGHT } else { OFF });
    }

    /// A track filled up to `part` of `whole`, with a knob.
    fn slider(&mut self, t: Rect, part: i32, whole: i32) {
        if self.mac {
            let t = self.at(t);
            return controls::slider(self.c, t, part, whole);
        }
        self.fill(t, BLACK);
        self.frame(t, LINE);
        let w = (t.w - 4) * part.clamp(0, whole) / whole.max(1);
        self.fill(Rect::new(t.x + 2, t.y + 2, w, t.h - 4), accent());
        let k = Rect::new(t.x + 2 + w - 4, t.y - 5, 8, t.h + 10);
        self.fill(k, KNOB);
        self.frame(k, BLACK);
    }

    fn button(&mut self, r: Rect, name: &str, go: bool) {
        if self.mac {
            let r = self.at(r);
            return controls::button(self.c, &self.a.label(), r, tr(name), go, true);
        }
        self.fill(r, BLACK);
        self.frame(r, if go { accent() } else { LINE });
        self.label(r, name, if go { WHITE } else { TEXT_BRIGHT });
    }

    /// A box with a value in it, greyed if not `enabled`.
    fn field(&mut self, r: Rect, value: &str, enabled: bool) {
        if self.mac {
            let at = self.at(r);
            controls::panel(self.c, at, 7, mac::FIELD, Some(mac::CARD_EDGE));
            self.raw(r.x + 10, r.y + (r.h - CELL_H) / 2, value, if enabled { mac::TEXT } else { mac::GREY });
            return;
        }
        self.fill(r, BLACK);
        self.frame(r, if enabled { LINE } else { DARK_LINE });
        self.raw(r.x + 10, r.y + (r.h - CELL_H) / 2, value, if enabled { TEXT_BRIGHT } else { OFF });
    }

    /// A password's dots, the last ones if they do not all fit, then the
    /// cursor.
    fn dots(&mut self, f: Rect, n: usize, cursor: bool) {
        let mut x = f.x + 12;
        for _ in 0..n.min(((f.w - 34) / 8) as usize) {
            self.fill(Rect::new(x + 2, f.y + 12, 4, 4), TEXT_BRIGHT);
            x += 8;
        }
        if cursor {
            self.fill(Rect::new(x + 1, f.y + 6, 2, 16), TEXT);
        }
    }

    /// "< value >".
    fn selector(&mut self, r: Rect, value: &str) {
        if self.mac {
            let at = self.at(r);
            controls::panel(self.c, at, 7, mac::FIELD, Some(mac::CARD_EDGE));
        } else {
            self.fill(r, BLACK);
            self.frame(r, LINE);
            self.fill(Rect::new(r.x + ARROW_W - 1, r.y + 1, 1, r.h - 2), DARK_LINE);
            self.fill(Rect::new(r.right() - ARROW_W, r.y + 1, 1, r.h - 2), DARK_LINE);
        }
        let (mid, l, rr) = (r.y + r.h / 2, r.x + 12, r.right() - 12);
        self.line(l + 4, mid - 4, l, mid, TEXT_BRIGHT);
        self.line(l, mid, l + 4, mid + 4, TEXT_BRIGHT);
        self.line(rr - 4, mid - 4, rr, mid, TEXT_BRIGHT);
        self.line(rr, mid, rr - 4, mid + 4, TEXT_BRIGHT);
        let w = self.a.name().width(value);
        self.raw(r.x + (r.w - w) / 2, r.y + (r.h - CELL_H) / 2, value, WHITE);
    }

    /// A framed note: `lead` bright, then `rest`, already in the language in
    /// use.
    fn note(&mut self, r: Rect, lead: &str, rest: &str) {
        if self.mac {
            self.group(r.y, r.bottom());
        } else {
            self.frame(r, DARK_LINE);
        }
        self.fill(Rect::new(r.x + 12, r.y + 13, 2, 6), accent());
        let x = self.text(r.x + 22, r.y + 8, lead, TEXT_BRIGHT);
        self.said(x, r.y + 8, rest, DIM);
    }

    /// A table's frame and header; the columns start at `cols`.
    fn table(&mut self, r: Rect, cols: &[(i32, &str)]) {
        if self.mac {
            // As wide as a group, unless it is in one.
            let r = if r.x == PX { Rect::new(r.x - 14, r.y, r.w + 28, r.h) } else { r };
            let at = self.at(r);
            controls::panel(self.c, at, 9, mac::CARD, Some(mac::CARD_EDGE));
            self.fill(Rect::new(r.x + 1, r.y + 24, r.w - 2, 1), mac::RULE);
        } else {
            self.fill(r, BLACK);
            self.frame(r, LINE);
            self.fill(Rect::new(r.x, r.y + 24, r.w, 1), DARK_LINE);
        }
        for (x, name) in cols {
            self.text(r.x + x, r.y + 4, name, DIM);
        }
    }

    /// A status dot: lit in the accent, or an empty grey square.
    fn dot(&mut self, x: i32, y: i32, lit: bool) {
        let d = Rect::new(x, y, 6, 6);
        if self.mac {
            let d = self.at(d.inset(-1));
            return self.c.round(d, 4, if lit { 0x30d158 } else { mac::OFF }, 255);
        }
        if lit {
            self.fill(d, accent());
        } else {
            self.frame(d, GREY);
        }
    }

    /// `left` is one of arcane's texts, `right` as it is.
    fn foot(&mut self, left: &str, right: &str) {
        if !self.mac {
            self.fill(Rect::new(PX, FOOT_Y, PR - PX, 1), DARK_LINE);
        }
        self.text(PX, FOOT_Y + 18, left, GREY);
        let w = self.a.label().width(right);
        self.said(PR - w, FOOT_Y + 18, right, GREY);
    }

    /// The foot, when something did not happen.
    fn warn(&mut self, why: &str) {
        self.foot("", "");
        self.fill(Rect::new(PX, FOOT_Y + 23, 6, 6), accent());
        self.text(PX + 12, FOOT_Y + 18, why, accent());
    }

    /// "name   value" rows from `y`, 28 apart; the values as they are.
    fn pairs(&mut self, y: i32, rows: &[(&str, &str)]) {
        self.group(y - 2, y + rows.len() as i32 * 28 + 2);
        for (i, (k, val)) in rows.iter().enumerate() {
            let ry = y + i as i32 * 28 + 6;
            if self.mac && i > 0 {
                self.fill(Rect::new(PX, ry - 6, PR - PX + 13, 1), mac::RULE);
            }
            self.text(PX, ry, k, DIM);
            self.raw(CX, ry, val, TEXT_BRIGHT);
        }
    }
}

/// The window's content at `o` (screen coordinates).
pub fn draw(c: &mut Canvas, a: &Assets, s: &Settings, v: &View, o: Rect) {
    let mac = a.glass().is_some();
    if !mac {
        c.fill(o, BLACK);
    }
    let mut p = Page { c, a, o, mac };
    side(&mut p, s.section);
    let (_, name, sub) = SECTIONS.iter().find(|x| x.0 == s.section).copied().unwrap_or(SECTIONS[0]);
    let mut title = Buf::<40>::new();
    let _ = write!(title, ">{}", tr(name));
    let (tx, ty) = (o.x + PX, o.y + PY);
    if mac {
        let i = SECTIONS.iter().position(|x| x.0 == s.section).unwrap_or(0);
        tile(&mut p, i, PX - 14, PY + 2, 48);
        p.c.text(tx + 46, ty, tr(name), WHITE, &Font::of(mac::TITLE.capital()));
    } else {
        p.c.text_2x(tx, ty, title.as_str(), WHITE, &a.font);
    }
    p.text(if mac { PX + 46 } else { PX }, PY + 2 * CELL_H + 2, sub, DIM);
    match s.section {
        Section::Appearance => appearance(&mut p, v),
        Section::Taskbar => taskbar_page(&mut p, v),
        Section::Display => display(&mut p, s, v),
        Section::Sound => sound(&mut p, v),
        Section::Bluetooth => bluetooth(&mut p, v),
        Section::WiFi => wifi(&mut p, s, v),
        Section::Drivers => drivers(&mut p, v),
        Section::Account => account(&mut p, s, v),
        Section::Keyboard => keyboard(&mut p, v),
        Section::DateTime => date_time(&mut p, v),
        Section::Power => power(&mut p, v),
        Section::Services => services(&mut p, v),
        Section::About => about(&mut p, v),
        Section::Network => network(&mut p, v),
        Section::Privacy => privacy(&mut p, v),
        Section::Printers => printers(&mut p, s, v),
    }
    if mac {
        return;
    }
    // The status line.
    p.fill(Rect::new(0, MAIN_H, W, 1), DARK_LINE);
    p.text(8, MAIN_H + 2, "jinxed · settings", DIM);
    let w = tr(name).chars().count() as i32 * CELL_W;
    p.text(W - 8 - w, MAIN_H + 2, name, DIM);
}

/// The sections' icons, 24 then 48 pixels wide (tools/make-settings-icons.js):
/// blue, green, red, each times the coverage, and coverage.
const ICONS: &[u8] = include_bytes!("../../assets/settings.icons");

/// The icon of section `i` at `x, y`, `size` (24 or 48) pixels wide.
fn tile(p: &mut Page, i: usize, x: i32, y: i32, size: i32) {
    let one = |size: i32| (size * size * 4) as usize;
    let from = i * one(size) + if size == 24 { 0 } else { SECTIONS.len() * one(24) };
    let at = p.at(Rect::new(x, y, size, size));
    p.c.over(at, &ICONS[from..from + one(size)]);
}

fn side(p: &mut Page, on: Section) {
    if p.mac {
        // The window is glass: the list is on a lighter part of it.
        let all = p.at(Rect::new(0, 0, SIDE_W, H));
        p.c.fill_alpha(all, WHITE, mac::SIDE_A);
        p.c.fill_alpha(Rect::new(all.right() - 1, all.y, 1, all.h), 0, 90);
        for (i, (sec, name, _)) in SECTIONS.iter().enumerate() {
            let r = side_row(i);
            if *sec == on {
                let at = p.at(Rect::new(r.x + 9, r.y + 1, r.w - 19, r.h - 2));
                p.c.round(at, 7, mac::deep(accent()), 255);
            }
            tile(p, i, 16, r.y + 4, 24);
            p.text(49, r.y + (SIDE_ROW_H - CELL_H) / 2, name, mac::TEXT);
        }
        return;
    }
    p.fill(Rect::new(0, 0, SIDE_W, MAIN_H), PANEL);
    p.fill(Rect::new(SIDE_W - 1, 0, 1, MAIN_H), DARK_LINE);
    p.text(16, 16, ">settings", DIM);
    for (i, (sec, name, _)) in SECTIONS.iter().enumerate() {
        let r = side_row(i);
        let lit = *sec == on;
        if lit {
            p.fill(r, HOVER);
            p.fill(Rect::new(r.right() - 22, r.y + 13, 6, 6), accent());
        }
        let col = if lit { BLACK } else { TEXT_BRIGHT };
        icon(p, *sec, 18, r.y + 9, col, if lit { HOVER } else { PANEL });
        p.text(46, r.y + (SIDE_ROW_H - CELL_H) / 2, name, col);
    }
}

/// A 14x14 icon at `(x, y)` in `col` over `bg`.
fn icon(p: &mut Page, s: Section, x: i32, y: i32, col: Color, bg: Color) {
    let r = |dx: i32, dy: i32, w: i32, h: i32| Rect::new(x + dx, y + dy, w, h);
    let (ox, oy) = (p.o.x, p.o.y);
    match s {
        Section::Appearance => {
            p.c.disc(ox + x + 7, oy + y + 7, 7, col);
            p.c.disc(ox + x + 7, oy + y + 7, 5, bg);
            let clip = p.c.clip();
            p.c.set_clip(clip.intersect(r(0, 0, 7, 14).offset(ox, oy)));
            p.c.disc(ox + x + 7, oy + y + 7, 5, col);
            p.c.set_clip(clip);
        }
        Section::Taskbar => {
            p.frame(r(0, 1, 14, 12), col);
            p.fill(r(0, 9, 14, 4), col);
        }
        Section::Display => {
            p.frame(r(0, 1, 14, 10), col);
            p.fill(r(4, 12, 6, 1), col);
        }
        Section::Sound => {
            p.fill(r(1, 5, 3, 5), col);
            p.line(x + 4, y + 5, x + 8, y + 1, col);
            p.line(x + 4, y + 9, x + 8, y + 13, col);
            p.fill(r(8, 1, 1, 13), col);
            p.line(x + 11, y + 4, x + 12, y + 7, col);
            p.line(x + 12, y + 7, x + 11, y + 10, col);
        }
        Section::Bluetooth => {
            p.fill(r(6, 0, 1, 14), col);
            p.line(x + 6, y, x + 10, y + 4, col);
            p.line(x + 10, y + 4, x + 3, y + 10, col);
            p.line(x + 3, y + 4, x + 10, y + 10, col);
            p.line(x + 10, y + 10, x + 6, y + 13, col);
        }
        Section::WiFi => {
            for (k, half) in [(0, 7), (4, 4)] {
                p.line(x + 7 - half, y + 4 + k, x + 7, y + k, col);
                p.line(x + 7, y + k, x + 7 + half, y + 4 + k, col);
            }
            p.fill(r(6, 11, 2, 2), col);
        }
        Section::Drivers => {
            p.frame(r(3, 3, 8, 8), col);
            for k in [5, 8] {
                p.fill(r(k, 0, 1, 3), col);
                p.fill(r(k, 11, 1, 3), col);
                p.fill(r(0, k, 3, 1), col);
                p.fill(r(11, k, 3, 1), col);
            }
        }
        Section::Account => {
            p.c.disc(ox + x + 7, oy + y + 4, 3, col);
            p.frame(r(2, 9, 10, 5), col);
        }
        Section::Keyboard => {
            p.frame(r(0, 3, 14, 9), col);
            for k in 0..4 {
                p.fill(r(2 + 3 * k, 6, 1, 1), col);
            }
            p.fill(r(3, 9, 8, 1), col);
        }
        Section::DateTime => {
            p.c.disc(ox + x + 7, oy + y + 7, 7, col);
            p.c.disc(ox + x + 7, oy + y + 7, 6, bg);
            p.fill(r(7, 3, 1, 5), col);
            p.fill(r(7, 7, 3, 1), col);
        }
        Section::Power => {
            p.c.disc(ox + x + 7, oy + y + 8, 6, col);
            p.c.disc(ox + x + 7, oy + y + 8, 5, bg);
            p.fill(r(5, 0, 5, 6), bg);
            p.fill(r(7, 0, 1, 7), col);
        }
        Section::Services => {
            for k in 0..3 {
                p.frame(r(0, 1 + 4 * k, 14, 4), col);
            }
        }
        Section::About => {
            p.c.disc(ox + x + 7, oy + y + 7, 7, col);
            p.c.disc(ox + x + 7, oy + y + 7, 6, bg);
            p.fill(r(7, 3, 1, 1), col);
            p.fill(r(7, 6, 1, 5), col);
        }
        // A printer, and its paper.
        Section::Printers => {
            p.frame(r(3, 0, 8, 5), col);
            p.frame(r(0, 4, 14, 6), col);
            p.frame(r(3, 8, 8, 6), col);
        }
        // A camera.
        Section::Privacy => {
            p.frame(r(0, 3, 10, 9), col);
            for k in 0..4 {
                p.fill(r(10 + k, 7 - k, 1, 2 * k + 1), col);
            }
        }
        // A machine over two.
        Section::Network => {
            p.frame(r(4, 0, 6, 5), col);
            p.fill(r(7, 5, 1, 2), col);
            p.fill(r(2, 7, 10, 1), col);
            for k in [0, 9] {
                p.fill(r(k + 2, 7, 1, 2), col);
                p.frame(r(k, 9, 5, 5), col);
            }
        }
    }
}

/// The glass look's grey for one of the classic look's.
fn light(col: Color) -> Color {
    match col {
        DIM => mac::DIM,
        GREY => mac::GREY,
        TEXT | TEXT_BRIGHT => mac::TEXT,
        OFF | DARK_LINE => mac::OFF,
        c => c,
    }
}

fn appearance(p: &mut Page, v: &View) {
    p.group(ROWS_Y - 2, row_y(&APPEARANCE_ROWS, 5));
    let look = v.look;
    let y = |i| row_y(&APPEARANCE_ROWS, i);
    p.row(y(0), "accent colour", true);
    for (i, (col, _)) in ACCENTS.iter().enumerate() {
        let r = accent_swatch(i);
        let lit = *col == look.accent;
        if p.mac {
            let at = p.at(r);
            if lit {
                p.c.round(at.inset(-3), 15, mac::TEXT, 255);
                p.c.round(at.inset(-1), 13, mac::CARD, 255);
            }
            p.c.round(at, 12, *col, 255);
        } else {
            p.fill(r, *col);
            if lit {
                p.frame(r.inset(-3), HOVER);
            }
        }
    }
    let after = accent_swatch(ACCENTS.len() - 1).right() + 16;
    let x = p.text(after, y(0) + 18, accent_name(look.accent).unwrap_or("your own"), TEXT_BRIGHT);
    let mut hex = Buf::<8>::new();
    let _ = write!(hex, "#{:06x}", look.accent);
    p.raw(x + 10, y(0) + 18, hex.as_str(), GREY);

    p.row(y(1), "wallpaper", false);
    for (i, (wall, name)) in WALLS.iter().enumerate() {
        let r = wall_thumb(i);
        let screen = p.at(r);
        let clip = p.c.clip();
        p.c.set_clip(clip.intersect(screen));
        if *wall == Wall::Picture && p.a.picture.is_none() {
            p.c.fill(screen, BLACK);
            p.label(Rect::new(r.x, r.y, r.w, r.h), "+", DIM);
        } else {
            paint_wall(p.c, p.a, *wall, screen);
        }
        p.c.set_clip(clip);
        let lit = *wall == look.wall;
        if p.mac {
            if lit {
                // A ring, with a little of the group between.
                for (n, col) in [(4, accent()), (2, mac::CARD)] {
                    let ring = screen.inset(-n);
                    for side in [Rect::new(ring.x, ring.y, ring.w, n), Rect::new(ring.x, ring.bottom() - n, ring.w, n), Rect::new(ring.x, ring.y, n, ring.h), Rect::new(ring.right() - n, ring.y, n, ring.h)] {
                        p.c.fill(side, col);
                    }
                    p.c.round_off(ring, 6 + n, if n == 4 { mac::CARD } else { accent() });
                }
            }
            p.c.round_off(screen, 6, mac::CARD);
        } else {
            p.frame(r, if lit { HOVER } else { OFF });
            if lit {
                p.frame(r.inset(-3), HOVER);
            }
        }
        // The name under the middle of the tile, a dot before the chosen one.
        let x = r.x + (r.w - p.a.label().width(tr(name))) / 2;
        if lit && !p.mac {
            p.fill(Rect::new(x - 10, r.bottom() + 11, 6, 6), accent());
        }
        p.text(x, r.bottom() + 6, name, if lit { TEXT_BRIGHT } else { DIM });
    }

    p.row(y(2), "login picture", false);
    let fronts = [front_seg(0), front_seg(1)];
    let on = FRONTS.iter().position(|f| f.0 == look.login).unwrap_or(0);
    p.segments(&fronts, &[FRONTS[0].1, FRONTS[1].1], on, true);
    p.text(fronts[1].right() + 16, y(2) + 13, "behind the password", DIM);

    p.row(y(3), "your pictures", false);
    if v.pictures.is_empty() {
        p.text(CX, y(3) + 10, "none yet: put .png, .jpg, .svg... files", TEXT_BRIGHT);
        p.text(CX, y(3) + 30, "in /arcane/home/pictures, then come back here", DIM);
    } else {
        p.text(CX, y(3) + 10, "in /arcane/home/pictures: click one to use it", DIM);
        for (i, name) in v.pictures.iter().take(MAX_PICTURES).enumerate() {
            let r = picture_row(i);
            let lit = look.wall == Wall::Picture && look.picture().rsplit('/').next() == Some(name.as_str());
            if p.mac {
                let at = p.at(r);
                p.c.round(at, 6, if lit { mac::deep(accent()) } else { mac::BUTTON }, if lit { 255 } else { 110 });
                p.raw(r.x + 10, r.y + 4, name.as_str(), mac::TEXT);
                continue;
            }
            p.fill(r, if lit { HOVER } else { BLACK });
            p.frame(r, if lit { HOVER } else { DARK_LINE });
            p.raw(r.x + 10, r.y + 4, name.as_str(), if lit { BLACK } else { TEXT_BRIGHT });
        }
    }

    p.row(y(4), "style", false);
    p.segments(&[style_seg(0), style_seg(1)], &["glass", "classic"], if look.glass { 0 } else { 1 }, true);
    p.text(CX + 170, y(4) + 17, "liquid glass, or flat and dark", DIM);
    match v.note {
        Some(why) => p.warn(why),
        None => p.foot("changes apply at once", t!("fonts and scale come later")),
    }
}

fn taskbar_page(p: &mut Page, v: &View) {
    let bar = v.bar;
    p.group(ROWS_Y - 2, pin_table(bar.pinned().len().max(1)).bottom() + 8);
    let y = |i| row_y(&TASKBAR_ROWS, i);
    p.row(y(0), "position", true);
    let edges = [edge_seg(0), edge_seg(1), edge_seg(2), edge_seg(3)];
    p.segments(&edges, &["bottom", "top", "left", "right"], edge_index(bar.edge), true);

    p.row(y(1), "height", false);
    let t = size_track();
    p.slider(t, bar.size - MIN_SIZE, MAX_SIZE - MIN_SIZE);
    let mut px = Buf::<8>::new();
    let _ = write!(px, "{} px", bar.size);
    let x = p.raw(t.right() + 14, t.y - 2, px.as_str(), TEXT_BRIGHT);
    p.text(x + 10, t.y - 2, "32-64", GREY);

    p.row(y(2), "visibility", false);
    let hints = ["windows stop at it", "slides in at the edge", "hides under windows"];
    for (i, (name, hint)) in VISIBILITY_NAMES.iter().zip(hints).enumerate() {
        let r = visibility_row(i);
        p.check(r, name, visibility_index(bar.visibility) == i);
        p.text(CX + 178, r.y + 1, hint, GREY);
    }

    p.row(y(3), "launchers", false);
    p.segments(&[align_seg(false), align_seg(true)], &["left", "centre"], bar.centred as usize, true);

    p.row(y(4), "widgets", false);
    let on = [bar.label, bar.volume, bar.clock, bar.show_desktop];
    for (i, (_, name)) in WIDGETS.iter().enumerate() {
        p.check(widget_check(i), name, on[i]);
    }

    p.row(y(5), "corners", false);
    // Glass is always round.
    p.segments(&[corners_seg(false), corners_seg(true)], &["square", "rounded"], (bar.rounded || p.mac) as usize, !p.mac);

    p.row(y(6), "pinned", false);
    let pinned = &bar.pinned()[..bar.pinned().len().min(PINS_SHOWN)];
    let t = pin_table(pinned.len());
    let order_x = pin_button(0, 0).x - t.x;
    p.table(t, &[(12, "app"), (120, "what"), (order_x, "order")]);
    for (i, item) in pinned.iter().enumerate() {
        let r = pin_row(i);
        let what = crate::desktop::APPS.iter().find(|a| a.0 == *item).map_or("installed", |a| a.2);
        // Cut before the next column.
        let name = crate::desktop::task_name(*item);
        let name = &name[..name.char_indices().nth(13).map_or(name.len(), |(i, _)| i)];
        p.text(r.x + 12, r.y + 3, name, TEXT_BRIGHT);
        p.text(r.x + 120, r.y + 3, what, GREY);
        for k in 0..3 {
            let b = pin_button(i, k);
            let enabled = match k {
                0 => i > 0,
                1 => i + 1 < pinned.len(),
                _ => true,
            };
            if p.mac {
                let at = p.at(b);
                p.c.round(at, 5, WHITE, if enabled { 40 } else { 14 });
            } else {
                p.frame(b, if enabled { LINE } else { DARK_LINE });
            }
            let col = if enabled { TEXT_BRIGHT } else { DARK_LINE };
            let (cx, cy) = (b.x + 9, b.y + 9);
            match k {
                0 => {
                    p.line(cx - 4, cy + 2, cx, cy - 2, col);
                    p.line(cx, cy - 2, cx + 4, cy + 2, col);
                }
                1 => {
                    p.line(cx - 4, cy - 2, cx, cy + 2, col);
                    p.line(cx, cy + 2, cx + 4, cy - 2, col);
                }
                _ => {
                    p.line(cx - 3, cy - 3, cx + 3, cy + 3, col);
                    p.line(cx + 3, cy - 3, cx - 3, cy + 3, col);
                }
            }
        }
    }
    if pinned.is_empty() {
        p.text(t.x + 12, t.y + 30, "nothing pinned: right-click an app in the arcane menu", GREY);
    }
    let more = if bar.pinned().len() > PINS_SHOWN { "the other launchers: right-click the taskbar, edit" } else { "changes apply at once" };
    p.foot(more, "");
    p.button(foot_button(RESET_W), "reset to default", false);
}

fn display(p: &mut Page, s: &Settings, v: &View) {
    p.group(ROWS_Y - 6, ROWS_Y + 114);
    p.group(ROWS_Y + 124, ROWS_Y + 124 + 132);
    let f = v.facts;
    let (w, h) = f.screen;
    let pre = Rect::new(CX, ROWS_Y + 4, 160, 100);
    let screen = p.at(pre);
    let clip = p.c.clip();
    p.c.set_clip(clip.intersect(screen));
    paint_wall(p.c, p.a, crate::appearance::wall(), screen);
    p.c.set_clip(clip);
    if p.mac {
        p.c.round_off(screen, 8, mac::CARD);
    } else {
        p.frame(pre, LINE);
    }
    let mut size = Buf::<16>::new();
    let _ = write!(size, "{}x{}", w, h);
    p.raw(pre.right() + 20, pre.y + 30, size.as_str(), WHITE);
    let g = gcd(w, h).max(1);
    let mut kind = Buf::<32>::new();
    let _ = say!(kind, "{}:{} · 32-bit colour", w / g, h / g);
    p.raw(pre.right() + 20, pre.y + 50, kind.as_str(), DIM);
    p.raw(pre.right() + 20, pre.y + 66, f.display, DIM);
    p.text(PX, ROWS_Y + 4, "screen 0", DIM);

    let ry = ROWS_Y + 124;
    p.row(ry, "resolution", p.mac);
    if f.modes.is_empty() {
        p.field(Rect::new(CX, ry + 6, 160, 26), size.as_str(), false);
        p.text(CX + 176, ry + 11, "chosen at boot by the firmware", GREY);
    } else {
        let mode = s.mode(f);
        let mut chosen = Buf::<16>::new();
        let _ = write!(chosen, "{}x{}", mode.0, mode.1);
        p.selector(mode_selector(), chosen.as_str());
        p.button(mode_button(), "use", (mode.0 as i32, mode.1 as i32) != f.screen);
    }
    p.row(ry + 44, "refresh rate", false);
    let mut hz = Buf::<16>::new();
    let _ = write!(hz, "{} Hz", if f.hz == 0 { 60 } else { f.hz });
    p.field(Rect::new(CX, ry + 50, 160, 26), hz.as_str(), false);
    if f.hz == 0 {
        p.text(CX + 176, ry + 55, "the screen does not say", GREY);
    } else {
        p.raw(CX + 176, ry + 55, f.monitor, GREY);
    }
    p.row(ry + 88, "scale", false);
    let seg = |i| Rect::new(CX + i * 70, ry + 94, 70, SEG_H);
    p.segments(&[seg(0), seg(1), seg(2), seg(3)], &["100%", "125%", "150%", "200%"], 0, false);
    match v.note {
        Some(why) => p.warn(why),
        None if f.modes.is_empty() => p.foot("another resolution needs a display driver", ""),
        None => p.foot("a resolution you do not keep goes back by itself", ""),
    }
}

fn gcd(a: i32, b: i32) -> i32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

fn sound(p: &mut Page, v: &View) {
    let Some(card) = v.facts.sound else {
        p.note(Rect::new(PX, ROWS_Y + 4, PR - PX, 32), "no sound card found", t!(" - jinxed knows HD Audio and the AC'97 so far."));
        p.foot("", t!("output 0 of 0"));
        return;
    };
    p.group(ROWS_Y - 2, ROWS_Y + 222);
    p.row(ROWS_Y, "output device", true);
    // Headphones by their name.
    let phones = v.bluetooth.and_then(|b| b.plays).filter(|_| card == "Bluetooth");
    p.field(Rect::new(CX, ROWS_Y + 6, 260, 26), phones.as_ref().map_or(card, |n| short(n, 28)), true);
    p.row(ROWS_Y + 40, "volume", false);
    let t = volume_track();
    p.slider(t, if v.muted { 0 } else { v.volume as i32 }, 100);
    let mut pc = Buf::<8>::new();
    let _ = say!(pc, "{}%", v.volume);
    p.said(t.right() + 14, t.y - 2, if v.muted { t!("muted") } else { pc.as_str() }, TEXT_BRIGHT);
    p.row(ROWS_Y + 80, "mute", false);
    p.toggle(mute_toggle(), v.muted, true);
    p.row(ROWS_Y + 120, "test", false);
    p.button(test_button(), if p.mac { "play test sound" } else { "> play test sound" }, false);
    p.row(ROWS_Y + 160, "input", false);
    p.field(Rect::new(CX, ROWS_Y + 166, 260, 26), lang::pick(&lang::desk::NO_INPUT), false);
    p.text(CX, ROWS_Y + 198, "no microphone driver yet", GREY);
    p.foot("48 kHz · 16-bit stereo", t!("output 1 of 1"));
}

/// Up to `n` characters of a device's name.
fn short(name: &Name, n: usize) -> &str {
    let s = name.as_str();
    s.char_indices().nth(n).map_or(s, |(at, _)| &s[..at])
}

/// A question of Bluetooth's, for the settings and jsh.
pub fn question(name: &str, q: Question, out: &mut dyn Write) -> core::fmt::Result {
    /// As the device shows them, or as they are typed.
    struct Digits(u32);
    impl core::fmt::Display for Digits {
        fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
            write!(f, "{:06}", self.0)
        }
    }
    match q {
        Question::Type(n) => say!(out, "type {} on {}, then enter", Digits(n), name),
        Question::Compare(n) => say!(out, "does {1} show {0}?", Digits(n), name),
        Question::NoCode => say!(out, "{} shows no code: anyone near could be it. Pair?", name),
    }
}

/// The state of the adapter, in words.
pub fn bluetooth_state(b: &host::View) -> &'static str {
    match b.state {
        host::State::Off => key!("off"),
        host::State::Starting => key!("starting"),
        host::State::Dead => key!("does not work"),
        host::State::On if b.searching => key!("looking for devices"),
        host::State::On => key!("on"),
    }
}

fn bluetooth(p: &mut Page, v: &View) {
    const NAME: usize = 20;
    p.group(ROWS_Y - 2, ROWS_Y + 40);
    p.row(ROWS_Y, "bluetooth", true);
    let Some(b) = v.bluetooth else {
        p.toggle(bluetooth_toggle(), false, false);
        p.note(Rect::new(PX, ROWS_Y + 48, PR - PX, 32), "no bluetooth adapter", t!(" - plug one into a USB port."));
        p.foot("paired devices will appear here", "");
        return;
    };
    let on = b.state == host::State::On;
    let toggle = bluetooth_toggle();
    p.toggle(toggle, on || b.state == host::State::Starting, true);
    p.text(toggle.right() + 60, toggle.y + 1, bluetooth_state(b), DIM);

    // One line: a question, why something did not work, or what happened.
    let mut said = Buf::<200>::new();
    let _ = match (b.question, v.note, b.note) {
        (Some((name, q)), ..) => question(short(&name, NAME), q, &mut said),
        (_, Some(why), _) => said.write_str(tr(why)),
        (_, _, Some((name, what))) if name.as_str().is_empty() => said.write_str(tr(what)),
        (_, _, Some((name, what))) => write!(said, "{}: {}", short(&name, NAME), tr(what)),
        _ => Ok(()),
    };
    if !said.as_str().is_empty() {
        let r = Rect::new(PX, ROWS_Y + 48, PR - PX, 32);
        #[cfg(test)]
        assert!(p.a.name().width(said.as_str()) <= r.w - 24, "{:?} does not fit", said.as_str());
        p.note(r, "", "");
        p.raw(r.x + 22, r.y + 8, said.as_str(), TEXT_BRIGHT);
    }
    match b.question {
        Some((_, Question::Type(_))) => p.button(bluetooth_answer(0), "cancel", false),
        Some(_) => {
            p.button(bluetooth_answer(0), "yes", true);
            p.button(bluetooth_answer(1), "no", false);
        }
        None => {}
    }

    let n = b.devices.iter().flatten().count().min(BLUETOOTH_ROWS);
    let first = bluetooth_row(0);
    let cols = [12, 212, 304];
    p.table(Rect::new(first.x, first.y - 25, first.w, 26 + n.max(1) as i32 * 26), &[(cols[0], "device"), (cols[1], "kind"), (cols[2], "state")]);
    if n == 0 {
        p.label(first, "nothing to show", GREY);
    }
    for (i, d) in b.devices.iter().flatten().take(n).enumerate() {
        let r = bluetooth_row(i);
        if i > 0 {
            p.fill(Rect::new(r.x + 1, r.y, r.w - 2, 1), if p.mac { mac::RULE } else { 0x1a1a1a });
        }
        let lit = d.status == Status::Connected;
        p.raw(r.x + cols[0], r.y + 5, short(&d.name, 24), if lit { WHITE } else { TEXT_BRIGHT });
        p.text(r.x + cols[1], r.y + 5, d.class.name(), DIM);
        let x = p.text(r.x + cols[2], r.y + 5, d.status.name(), if lit { TEXT_BRIGHT } else { GREY });
        if let Some(full) = d.percent {
            let mut t = Buf::<16>::new();
            let _ = t.write_str(" · ").and_then(|()| say!(t, "{}%", full));
            p.said(x, r.y + 5, t.as_str(), DIM);
        }
        if !on {
            continue;
        }
        p.button(bluetooth_button(i, 0), bluetooth_order(d).0, false);
        if !matches!(d.status, Status::Found | Status::Pairing) {
            p.button(bluetooth_button(i, 1), "forget", false);
        }
    }
    p.foot("press the pairing button of a device, then search", "");
    if on {
        p.button(foot_button(SEARCH_W), "search", true);
    }
}

fn wifi(p: &mut Page, s: &Settings, v: &View) {
    let (air, form) = (&v.air, &s.wifi);
    p.group(ROWS_Y - 2, ROWS_Y + 40);
    p.row(ROWS_Y, "wi-fi", true);
    p.toggle(air_toggle(), air.on && air.lack.is_none(), air.lack.is_none());
    if let Some((why, what)) = air.lack {
        return p.note(Rect::new(PX, ROWS_Y + 48, PR - PX, 32), why, what);
    }
    let mut now = Buf::<128>::new();
    let _ = air.say(&mut now);
    // A name can be long: not past the page.
    let clip = p.c.clip();
    p.c.set_clip(clip.intersect(p.at(Rect::new(PX, ROWS_Y, PR - PX, 40))));
    p.said(air_toggle().right() + 40, ROWS_Y + 11, now.as_str(), DIM);
    p.c.set_clip(clip);

    let t = near_table();
    p.table(t, &[(12, "network"), (330, "security"), (470, "signal")]);
    if air.near.is_empty() {
        p.label(Rect::new(t.x, t.y + 24, t.w, t.h - 24), "nothing to show", GREY);
    }
    let chosen = form.now(air.near);
    for (i, n) in air.near.iter().take(super::wifi::SHOWN).enumerate() {
        let r = near_row(i);
        let lit = chosen == Some(*n);
        if lit {
            p.fill(r, if p.mac { mac::deep(accent()) } else { HOVER });
        }
        let (col, dim) = if lit && !p.mac { (BLACK, BLACK) } else { (TEXT_BRIGHT, DIM) };
        let mut name = Buf::<100>::new();
        let _ = write!(name, "{}", n.name);
        let x = p.raw(r.x + 12, r.y + 5, name.as_str(), col);
        if n.used || n.known && n.signal != super::wifi::NOT_NEAR {
            p.text(x + 12, r.y + 5, if n.used { "in use" } else { "known" }, dim);
        }
        if n.security != Security::Open {
            lock(p, r.x + 332, r.y + 7, col);
        }
        p.said(r.x + 350, r.y + 5, n.security.name(), dim);
        if n.signal == super::wifi::NOT_NEAR {
            p.text(r.x + 470, r.y + 5, "not near", dim);
            continue;
        }
        for k in 0..4 {
            let h = 4 + 3 * k;
            let on = k < bars(n.signal) as i32;
            p.fill(Rect::new(r.x + 470 + k * 6, r.y + 19 - h, 4, h), if on { col } else { OFF });
        }
        let mut dbm = Buf::<12>::new();
        let _ = write!(dbm, "{} dBm", n.signal);
        p.raw(r.x + 504, r.y + 5, dbm.as_str(), dim);
    }

    if let Some(what) = form.chosen {
        let (n, f, j) = (name_field(), secret_field(), join_button());
        p.group(n.y - 6, j.bottom() + 6);
        p.row(n.y - 6, "network", true);
        let mut name = Buf::<100>::new();
        let _ = match what {
            Chosen::Near(n) => write!(name, "{}", n.name),
            Chosen::Hidden => name.write_str(form.name.get()),
        };
        p.field(n, name.as_str(), form.asks_name());
        if form.asks_name() && form.at_name {
            let x = n.x + 11 + p.a.name().width(name.as_str());
            p.fill(Rect::new(x, n.y + 6, 2, 16), TEXT);
        }
        if form.asks_secret() {
            p.row(f.y - 6, "password", true);
            p.field(f, "", true);
            p.dots(f, form.secret.get().len(), !form.at_name);
            let hint = match chosen {
                Some(n) if n.known => "empty: the one known",
                Some(_) => "then Enter",
                None => "empty: no password",
            };
            p.text(f.right() + 12, f.y + 6, hint, GREY);
        }
        p.button(j, if chosen.is_some_and(|n| n.used) { "disconnect" } else { "connect" }, true);
        if chosen.is_some_and(|n| n.known) {
            p.button(forget_button(), "forget", false);
        }
        p.text(CX, j.bottom() + 12, form.note, accent());
    }
    p.foot("click a network to join it", "");
    if air.on {
        p.button(foot_button(HIDDEN_W), "a hidden network", false);
    }
}

/// A padlock, 9 x 11.
fn lock(p: &mut Page, x: i32, y: i32, col: Color) {
    let col = if p.mac { light(col) } else { col };
    p.frame(Rect::new(x + 2, y, 5, 6), col);
    p.fill(Rect::new(x, y + 5, 9, 6), col);
}

fn drivers(p: &mut Page, v: &View) {
    let t = Rect::new(PX, ROWS_Y + 4, PR - PX, 25 + v.facts.drivers.len() as i32 * 30);
    p.table(t, &[(12, "device"), (180, "driver"), (380, "status")]);
    let mut used = 0;
    for (i, (device, driver, on)) in v.facts.drivers.iter().enumerate() {
        let ry = t.y + 25 + i as i32 * 30;
        if i > 0 {
            p.fill(Rect::new(t.x + 1, ry, t.w - 2, 1), if p.mac { mac::RULE } else { 0x1a1a1a });
        }
        let planned = driver.is_empty();
        let col = if planned { GREY } else { TEXT_BRIGHT };
        p.text(t.x + 12, ry + 7, device, col);
        p.raw(t.x + 180, ry + 7, if planned { "-" } else { driver }, col);
        p.dot(t.x + 380, ry + 12, *on);
        let state = match (on, planned) {
            (true, _) => "in use",
            (false, true) => "planned",
            (false, false) => "not found",
        };
        used += *on as usize;
        p.text(t.x + 394, ry + 7, state, if *on { TEXT_BRIGHT } else { GREY });
    }
    if !v.facts.health.is_empty() {
        p.note(Rect::new(PX, t.bottom() + 12, PR - PX, 32), "disk health:  ", v.facts.health);
    }
    let planned = v.facts.drivers.iter().filter(|d| d.1.is_empty()).count();
    let mut right = Buf::<48>::new();
    let _ = say!(right, "{} in use · {} planned", used, planned);
    p.foot("drivers are built into jinxed", right.as_str());
}

fn account(p: &mut Page, s: &Settings, v: &View) {
    let user = if v.facts.user.is_empty() { t!("none (live arcane)") } else { v.facts.user };
    p.pairs(ROWS_Y, &[("name", user), ("accounts", t!("one"))]);
    if !v.facts.user.is_empty() {
        let f = password_field();
        p.group(f.y - 6, f.bottom() + 50);
        p.row(f.y - 6, "password", p.mac);
        p.field(f, "", true);
        p.dots(f, s.password.len(), true);
        p.text(f.x, f.bottom() + 8, s.password.asks(), GREY);
        p.text(f.x, f.bottom() + 28, s.password.note, accent());
    }
    p.note(Rect::new(PX, ROWS_Y + 160, PR - PX, 32), "coming later:", t!(" changing the name."));
    p.foot("the account lives in /arcane/system/account.txt", "");
}

fn keyboard(p: &mut Page, v: &View) {
    p.group(ROWS_Y - 2, ROWS_Y + if v.touchpad.is_some() { 218 } else { 86 });
    p.row(ROWS_Y, "layout", true);
    p.selector(selector(0), tr(layout_label(v.region.keyboard)));
    p.text(selector(0).right() + 12, selector(0).y + 6, "applies at once", GREY);
    p.row(ROWS_Y + 44, "language", false);
    p.selector(selector(1), v.region.language_name());
    p.text(selector(1).right() + 12, selector(1).y + 6, "applies at once", GREY);
    if let Some(t) = v.touchpad {
        p.row(ROWS_Y + 88, "touchpad", false);
        p.segments(&[0, 1, 2].map(speed_seg), &["slow", "normal", "fast"], t.speed as usize, true);
        for (i, (name, on)) in [("tap to click", t.tap), ("natural scroll", t.natural)].into_iter().enumerate() {
            p.row(ROWS_Y + 132 + 44 * i as i32, name, false);
            p.toggle(touch_toggle(i), on, true);
        }
    }
    p.foot("keyboards and mice: PS/2, USB, I2C, Bluetooth", "");
}

fn date_time(p: &mut Page, v: &View) {
    p.group(ROWS_Y - 2, ROWS_Y + 130);
    p.row(ROWS_Y, "time zone", true);
    p.selector(selector(0), v.region.zone_name());
    p.row(ROWS_Y + 44, "now", false);
    let t = v.now;
    let mut time = Buf::<8>::new();
    let _ = write!(time, "{:02}:{:02}", t.hour, t.minute);
    if p.mac {
        p.c.text(p.o.x + CX, p.o.y + ROWS_Y + 50, time.as_str(), WHITE, &Font::of(mac::TITLE));
    } else {
        p.c.text_2x(p.o.x + CX, p.o.y + ROWS_Y + 50, time.as_str(), WHITE, &p.a.font);
    }
    p.raw(CX + 100, ROWS_Y + 58, core::str::from_utf8(&lang::date(t.date())).unwrap_or(""), DIM);
    p.row(ROWS_Y + 88, "network time", false);
    p.toggle(clock_toggle(), v.clock.0, true);
    p.text(CX + 100, ROWS_Y + 99, v.clock.1, DIM);
    p.foot("this PC's clock is taken as UTC, and is not changed", "");
}

fn power(p: &mut Page, v: &View) {
    // The rows are as far apart as the selectors.
    const ROW: i32 = 44;
    p.group(ROWS_Y - 6, ROWS_Y + 8 * ROW);
    p.row(ROWS_Y, "now", true);
    p.button(power_button(0), "restart", false);
    p.button(power_button(1), "shut down", true);
    p.button(power_button(2), "suspend", false);
    let minutes = |m: u16| {
        let mut b = Buf::<24>::new();
        let _ = if m == 0 { b.write_str(t!("never")) } else { say!(b, "after {} min", m) };
        b
    };
    p.row(ROWS_Y + ROW, "lid closed", false);
    p.selector(selector(1), if v.sleep.lid { t!("suspend") } else { t!("lock the screen") });
    p.row(ROWS_Y + 2 * ROW, "power button", false);
    p.selector(selector(2), if v.sleep.button { t!("suspend") } else { t!("ask") });
    p.row(ROWS_Y + 3 * ROW, "on battery", false);
    p.selector(selector(3), minutes(v.sleep.battery).as_str());
    p.row(ROWS_Y + 4 * ROW, "on mains", false);
    p.selector(selector(4), minutes(v.sleep.mains).as_str());
    let s = &v.facts.power;
    let y = ROWS_Y + 5 * ROW;
    p.row(y, "battery", false);
    let mut text = Buf::<64>::new();
    let mut more = Buf::<64>::new();
    if let Some(b) = s.battery() {
        let _ = battery::describe(&b, &mut text);
        let _ = battery::amounts(&b, &mut more);
    } else {
        let _ = text.write_str("none");
    }
    p.text(CX, y + 4, text.as_str(), if s.battery().is_some() { TEXT_BRIGHT } else { GREY });
    p.text(CX, y + 22, more.as_str(), DIM);
    p.row(y + ROW, "mains", false);
    let (mains, colour) = match s.mains {
        Some(true) => ("plugged in", TEXT_BRIGHT),
        Some(false) => ("not plugged in", TEXT_BRIGHT),
        None => ("this machine does not say", GREY),
    };
    p.text(CX, y + ROW + 10, mains, colour);
    p.row(y + 2 * ROW, "temperature", false);
    let mut heat = Buf::<16>::new();
    let _ = match s.temperature {
        Some(t) => battery::degrees(t, &mut heat),
        None => Ok(()),
    };
    let known = s.temperature.is_some();
    p.text(CX, y + 2 * ROW + 10, if known { heat.as_str() } else { "this machine does not say" }, if known { TEXT_BRIGHT } else { GREY });
    p.foot(match v.facts.suspend {
        (false, _) => "no suspend to RAM on this machine: only the screen goes off",
        (_, false) => "this screen may stay black after a suspend: arcane does none by itself",
        _ => "unsaved work in programs is lost if you restart or shut down",
    }, "");
}

fn services(p: &mut Page, v: &View) {
    let n = v.services.len().min(MAX_SERVICES);
    let t = Rect::new(PX, ROWS_Y, PR - PX, 26 + n.max(1) as i32 * 30);
    p.table(t, &[(12, "service"), (200, "state"), (360, "at boot")]);
    for (i, s) in v.services.iter().take(n).enumerate() {
        let r = service_row(i);
        if p.mac && i > 0 {
            p.fill(Rect::new(r.x + 1, r.y, r.w - 2, 1), mac::RULE);
        }
        p.raw(r.x + 12, r.y + 7, s.name.as_str(), TEXT_BRIGHT);
        p.dot(r.x + 200, r.y + 12, s.running);
        p.text(r.x + 214, r.y + 7, s.state, if s.running { TEXT_BRIGHT } else { GREY });
        p.text(r.x + 360, r.y + 7, if s.at_boot { "yes" } else { "no" }, DIM);
        p.button(service_button(i), if s.running { "stop" } else { "start" }, false);
    }
    if n == 0 {
        p.text(t.x + 12, t.y + 32, "no services", GREY);
    }
    p.foot("services live in /arcane/system/services", "");
}

fn network(p: &mut Page, v: &View) {
    p.group(ROWS_Y - 2, ROWS_Y + 42);
    p.row(ROWS_Y, "firewall", true);
    p.toggle(wall_toggle(), v.wall, true);
    p.text(CX + 100, ROWS_Y + 11, if v.wall { "others reach only what is listed here" } else { "others reach every program that listens" }, DIM);
    let n = v.open.len().min(MAX_OPEN);
    let r = open_row(0);
    p.table(Rect::new(r.x, r.y - 26, r.w, 26 + n.max(1) as i32 * 30), &[(12, "port"), (100, "program")]);
    for (i, o) in v.open.iter().take(n).enumerate() {
        let r = open_row(i);
        if p.mac && i > 0 {
            p.fill(Rect::new(r.x + 1, r.y, r.w - 2, 1), mac::RULE);
        }
        let mut port = Buf::<8>::new();
        let _ = write!(port, "{}", o.port);
        p.raw(r.x + 12, r.y + 7, port.as_str(), TEXT_BRIGHT);
        if o.to == Name::EMPTY {
            p.text(r.x + 100, r.y + 7, "any program", TEXT_BRIGHT);
        } else {
            p.raw(r.x + 100, r.y + 7, o.to.as_str(), TEXT_BRIGHT);
        }
        p.button(open_button(i), "close", false);
    }
    if n == 0 {
        p.text(r.x + 12, r.y + 6, "nothing: a program that listens makes arcane ask you", GREY);
    }
    let mut more = Buf::<64>::new();
    if v.n_open > n {
        let _ = say!(more, "and {} more", v.n_open - n);
    }
    p.foot("to open a port: firewall allow <port>, in jsh", more.as_str());
}

fn printers(p: &mut Page, s: &Settings, v: &View) {
    let n = v.printers.len().min(MAX_SERVICES);
    let t = Rect::new(PX, ROWS_Y, PR - PX, 26 + n.max(1) as i32 * 30);
    p.table(t, &[(12, "printer"), (260, "address")]);
    for (i, q) in v.printers.iter().take(n).enumerate() {
        let r = service_row(i);
        if p.mac && i > 0 {
            p.fill(Rect::new(r.x + 1, r.y, r.w - 2, 1), mac::RULE);
        }
        // The one that prints is lit.
        p.dot(r.x + 12, r.y + 12, i == 0 && v.chosen > 0);
        let place = crate::printers::place(q.uri());
        for (x, w, text) in [(26, 226, q.name()), (260, 176, place.map_or("", |p| p.host))] {
            let text = p.cut(text, w, false);
            p.raw(r.x + x, r.y + 7, text, if i < v.chosen { TEXT_BRIGHT } else { DIM });
        }
        if i > 0 && i < v.chosen {
            p.button(use_button(i), "use", false);
        }
        p.button(service_button(i), if i < v.chosen { "remove" } else { "add" }, false);
    }
    if n == 0 {
        p.text(t.x + 12, t.y + 32, if v.asking { "looking for printers" } else { "no printer answers" }, GREY);
    }
    let f = address_field();
    p.text(PX, f.y + 5, "address", DIM);
    let typed = p.cut(s.address.get(), f.w - 24, true);
    p.field(f, typed, true);
    let x = f.x + 11 + p.a.name().width(typed);
    p.fill(Rect::new(x, f.y + 5, 2, 16), TEXT);
    for (i, (name, main)) in [("add", false), ("search again", false), ("print a test page", true)].into_iter().enumerate() {
        if i < 2 || v.chosen > 0 {
            p.button(printer_button(i), name, main);
        }
    }
    p.foot("print FILE in jsh, ctrl+p in edit and view", if v.asking { "looking for printers" } else { "" });
}

fn privacy(p: &mut Page, v: &View) {
    let n = v.seers.len().min(MAX_SERVICES);
    let t = Rect::new(PX, ROWS_Y, PR - PX, 26 + n.max(1) as i32 * 30);
    p.table(t, &[(12, "may use the camera")]);
    for (i, s) in v.seers.iter().take(n).enumerate() {
        let r = service_row(i);
        if p.mac && i > 0 {
            p.fill(Rect::new(r.x + 1, r.y, r.w - 2, 1), mac::RULE);
        }
        p.raw(r.x + 12, r.y + 7, s.as_str(), TEXT_BRIGHT);
        p.button(service_button(i), "forbid", false);
    }
    if n == 0 {
        p.text(t.x + 12, t.y + 32, "nothing: a program that wants to makes arcane ask you", GREY);
    }
    p.foot("the camera is off while the screen is locked", "");
}

fn about(p: &mut Page, v: &View) {
    let f = v.facts;
    let (ox, oy) = (p.o.x, p.o.y);
    p.c.mask(ox + PX, oy + ROWS_Y - 2, &p.a.logo_40, accent(), 255);
    if p.mac {
        p.c.text(ox + PX + 56, oy + ROWS_Y - 4, "arcane 0.1", WHITE, &Font::of(mac::TITLE.capital()));
    } else {
        p.c.text_2x(ox + PX + 56, oy + ROWS_Y - 4, "arcane 0.1", WHITE, &p.a.font);
    }
    p.text(PX + 56, ROWS_Y + 28, "an operating system written from scratch", DIM);
    if !p.mac {
        p.fill(Rect::new(PX, ROWS_Y + 56, PR - PX, 1), DARK_LINE);
    }
    let mut mem = Buf::<48>::new();
    let _ = say!(mem, "{} MiB · {} MiB used", f.memory_total >> 20, f.memory_used >> 20);
    let mut screen = Buf::<32>::new();
    let _ = write!(screen, "{}x{} · {}", f.screen.0, f.screen.1, f.display);
    let mut disk = Buf::<64>::new();
    let _ = say!(disk, "{} · {} of {} MiB used", if f.disk == "in memory" { t!("in memory") } else { f.disk }, f.disk_used >> 20, f.disk_total >> 20);
    let mut up = Buf::<24>::new();
    let mins = f.uptime_ms / 60_000;
    let _ = if mins < 60 { say!(up, "{} min", mins) } else { say!(up, "{} h {} min", mins / 60, mins % 60) };
    p.pairs(
        ROWS_Y + 64,
        &[
            ("kernel", "jinxed 0.1"),
            ("cpu", if f.cpu.is_empty() { "x86_64" } else { f.cpu }),
            ("memory", mem.as_str()),
            ("screen", screen.as_str()),
            ("disk", disk.as_str()),
            ("boot", if f.uefi { "uefi" } else { "bios" }),
            ("uptime", up.as_str()),
        ],
    );
    p.foot("made with care, line by line", "");
}
