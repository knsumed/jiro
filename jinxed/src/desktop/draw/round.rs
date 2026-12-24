//! Rounded corners. What is under a box's corners is kept before the box
//! is drawn and put back outside the arc after, with the arc's border
//! drawn smooth.

use crate::gfx::{blend, isqrt, Canvas, Color, Rect};

const BLACK_SHADOW: Color = 0x000000;

pub const MAX_R: i32 = 14;
const SQ: usize = (MAX_R * MAX_R) as usize;

/// Which corners: top left, top right, bottom left, bottom right.
pub type Which = [bool; 4];
pub const ALL: Which = [true; 4];

pub struct Under {
    r: Rect,
    radius: i32,
    which: Which,
    px: [[u32; SQ]; 4],
}

/// Corner `k`'s square, `radius` wide, and its circle's centre in it.
fn square(r: Rect, radius: i32, k: usize) -> (i32, i32, i32, i32) {
    let (x, cx) = if k.is_multiple_of(2) { (r.x, radius) } else { (r.right() - radius, 0) };
    let (y, cy) = if k < 2 { (r.y, radius) } else { (r.bottom() - radius, 0) };
    (x, y, cx, cy)
}

impl Under {
    pub fn save(c: &Canvas, r: Rect, radius: i32, which: Which) -> Under {
        let radius = radius.clamp(0, MAX_R).min(r.w / 2).min(r.h / 2);
        let mut u = Under { r, radius, which, px: [[0; SQ]; 4] };
        let screen = c.bounds();
        for k in 0..4 {
            let (x, y, _, _) = square(r, radius, k);
            for j in 0..radius {
                for i in 0..radius {
                    if screen.contains(x + i, y + j) {
                        u.px[k][(j * MAX_R + i) as usize] = c.get(x + i, y + j);
                    }
                }
            }
        }
        u
    }

    /// Puts back what was under the corners, outside the arcs, with each
    /// corner's arc drawn in `border`. A pixel put back inside `shadow`
    /// gets the shadow's darkness. With no `border` the arc too is as it was.
    pub fn restore(&self, c: &mut Canvas, border: impl Into<Option<[Color; 4]>>, shadow: Option<(Rect, u8)>) {
        let r16 = self.radius * 16;
        let screen = c.bounds();
        let border = border.into();
        for k in (0..4).filter(|&k| self.which[k]) {
            let (x, y, cx, cy) = square(self.r, self.radius, k);
            for j in 0..self.radius {
                for i in 0..self.radius {
                    let (px, py) = (x + i, y + j);
                    if !screen.contains(px, py) {
                        continue;
                    }
                    let dx = (i * 16 + 8 - cx * 16) as i64;
                    let dy = (j * 16 + 8 - cy * 16) as i64;
                    let d = isqrt((dx * dx + dy * dy) as u64) as i32;
                    let out = (d + 8 - r16).clamp(0, 16);
                    let edge = (d + 8 - (r16 - 16)).clamp(0, 16) - out;
                    if out == 0 && edge == 0 {
                        continue;
                    }
                    let mut under = self.px[k][(j * MAX_R + i) as usize];
                    if let Some((s, a)) = shadow {
                        if s.contains(px, py) {
                            under = blend(under, BLACK_SHADOW, a);
                        }
                    }
                    let mut p = c.get(px, py);
                    p = blend(p, border.map_or(under, |b| b[k]), (edge * 255 / 16) as u8);
                    p = blend(p, under, (out * 255 / 16) as u8);
                    c.fill(Rect::new(px, py, 1, 1), p);
                }
            }
        }
    }
}
