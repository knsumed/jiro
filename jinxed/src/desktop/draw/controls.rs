//! Buttons, switches and the like of the neko look.

use super::*;
use crate::mac;

/// A box, with a thin edge if it has one.
pub fn panel(c: &mut Canvas, r: Rect, col: Color, edge: Option<Color>) {
    c.fill(r, col);
    if let Some(e) = edge {
        c.frame(r, e);
    }
}

/// `s` in the middle of `r`.
pub fn label(c: &mut Canvas, font: &Font, r: Rect, s: &str, col: Color) {
    c.text(r.x + (r.w - font.width(s)) / 2, r.y + (r.h - CELL_H) / 2, s, col, font);
}

pub fn segments(c: &mut Canvas, font: &Font, rects: &[Rect], names: &[&str], on: usize, enabled: bool) {
    let (Some(first), Some(last)) = (rects.first(), rects.last()) else { return };
    panel(c, first.union(*last), mac::FIELD, Some(mac::CARD_EDGE));
    for (i, (r, name)) in rects.iter().zip(names).enumerate() {
        let back = if enabled { mac::CREAM } else { mac::BUTTON };
        if i == on {
            c.fill(r.inset(2), back);
        }
        label(c, font, *r, name, if !enabled { mac::OFF } else if i == on { mac::INK } else { mac::DIM });
    }
}

/// A box with a tick (`round`: one of several, with a square), and its words.
pub fn check(c: &mut Canvas, font: &Font, r: Rect, name: &str, on: bool, round: bool) {
    let b = Rect::new(r.x, r.y + (r.h - 14) / 2, 14, 14);
    panel(c, b, mac::FIELD, Some(if on { accent() } else { mac::GREY }));
    if on && round {
        c.fill(b.inset(4), accent());
    } else if on {
        for k in 0..2 {
            c.line(b.x + 3, b.y + 6 + k, b.x + 6, b.y + 9 + k, accent());
            c.line(b.x + 6, b.y + 9 + k, b.x + 10, b.y + 3 + k, accent());
        }
    }
    c.text(r.x + 21, r.y + (r.h - CELL_H) / 2, name, mac::TEXT, font);
}

pub fn switch(c: &mut Canvas, r: Rect, on: bool, enabled: bool) {
    let a = if enabled { 255 } else { 120 };
    c.fill_alpha(r, if on { accent() } else { mac::BUTTON }, a);
    c.frame(r, mac::CARD_EDGE);
    let d = r.h - 6;
    let x = if on { r.right() - 3 - d } else { r.x + 3 };
    c.fill_alpha(Rect::new(x, r.y + 3, d, d), if on { mac::on(accent()) } else { mac::DIM }, a);
}

pub fn slider(c: &mut Canvas, t: Rect, part: i32, whole: i32) {
    let mid = t.y + t.h / 2;
    let x = t.x + t.w * part.clamp(0, whole) / whole.max(1);
    c.fill(Rect::new(t.x, mid - 2, t.w, 4), mac::RAISED);
    c.fill(Rect::new(t.x, mid - 2, x - t.x, 4), accent());
    c.fill(Rect::new(x - 4, mid - 8, 8, 16), mac::TEXT);
}

pub fn button(c: &mut Canvas, font: &Font, r: Rect, name: &str, main: bool, enabled: bool) {
    let (back, edge) = if main { (accent(), accent()) } else { (mac::BUTTON, mac::CARD_EDGE) };
    panel(c, r, back, Some(edge));
    label(c, font, r, name, if !enabled { mac::OFF } else if main { mac::on(accent()) } else { mac::TEXT });
}
