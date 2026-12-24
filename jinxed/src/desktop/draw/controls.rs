//! Buttons, switches and the like of the glass look.

use super::*;
use crate::mac;

/// A box with round corners, and a thin edge if it has one.
pub fn panel(c: &mut Canvas, r: Rect, radius: i32, col: Color, edge: Option<Color>) {
    match edge {
        Some(e) => {
            c.round(r, radius, e, 255);
            c.round(r.inset(1), radius - 1, col, 255);
        }
        None => c.round(r, radius, col, 255),
    }
}

/// `s` in the middle of `r`.
pub fn label(c: &mut Canvas, font: &Font, r: Rect, s: &str, col: Color) {
    c.text(r.x + (r.w - font.width(s)) / 2, r.y + (r.h - CELL_H) / 2, s, col, font);
}

pub fn segments(c: &mut Canvas, font: &Font, rects: &[Rect], names: &[&str], on: usize, enabled: bool) {
    let (Some(first), Some(last)) = (rects.first(), rects.last()) else { return };
    c.round(first.union(*last), 7, WHITE, 26);
    for (i, (r, name)) in rects.iter().zip(names).enumerate() {
        if i == on {
            c.round(r.inset(2), 5, if enabled { mac::RAISED } else { mac::BUTTON }, 255);
        }
        label(c, font, *r, name, if enabled { mac::TEXT } else { mac::OFF });
    }
}

/// A box with a tick (`round`: one of several, with a dot), and its words.
pub fn check(c: &mut Canvas, font: &Font, r: Rect, name: &str, on: bool, round: bool) {
    let b = Rect::new(r.x, r.y + (r.h - 14) / 2, 14, 14);
    let radius = if round { 7 } else { 4 };
    if on {
        c.round(b, radius, mac::deep(accent()), 255);
        if round {
            c.round(b.inset(4), 3, WHITE, 255);
        } else {
            for k in 0..2 {
                c.line(b.x + 3, b.y + 6 + k, b.x + 6, b.y + 9 + k, WHITE);
                c.line(b.x + 6, b.y + 9 + k, b.x + 10, b.y + 3 + k, WHITE);
            }
        }
    } else {
        panel(c, b, radius, mac::BUTTON, Some(mac::RAISED));
    }
    c.text(r.x + 21, r.y + (r.h - CELL_H) / 2, name, mac::TEXT, font);
}

pub fn switch(c: &mut Canvas, r: Rect, on: bool, enabled: bool) {
    c.round(r, r.h / 2, if on { accent() } else { mac::BUTTON }, if enabled { 255 } else { 120 });
    let d = r.h - 4;
    let x = if on { r.right() - 2 - d } else { r.x + 2 };
    c.round(Rect::new(x, r.y + 2, d, d), d / 2, if enabled { WHITE } else { mac::GREY }, 255);
}

pub fn slider(c: &mut Canvas, t: Rect, part: i32, whole: i32) {
    let mid = t.y + t.h / 2;
    let x = t.x + t.w * part.clamp(0, whole) / whole.max(1);
    c.round(Rect::new(t.x, mid - 2, t.w, 4), 2, mac::BUTTON, 255);
    c.round(Rect::new(t.x, mid - 2, x - t.x, 4), 2, accent(), 255);
    let k = Rect::new(x - 8, mid - 8, 16, 16);
    c.round(k.offset(0, 1).inset(-1), 9, BLACK, 60);
    c.round(k, 8, WHITE, 255);
}

pub fn button(c: &mut Canvas, font: &Font, r: Rect, name: &str, main: bool, enabled: bool) {
    let col = if main { mac::deep(accent()) } else { WHITE };
    c.round(r, 7, col, if main { 255 } else if enabled { 48 } else { 20 });
    label(c, font, r, name, if enabled { mac::TEXT } else { mac::OFF });
}
