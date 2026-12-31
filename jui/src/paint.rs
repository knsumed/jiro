//! Drawing on a buffer of 32-bit pixels (0x00RRGGBB, row after row). Every call clips to the canvas and to
//! its clip rectangle: a shape partly or wholly outside draws only what is
//! inside, and no coordinate can index out of the buffer.

use alloc::string::String;
use alloc::vec::Vec;

use crate::font::{self, CELL_H, CELL_W};
use jinxed::image;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }

    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    pub fn right(&self) -> i32 {
        self.x.saturating_add(self.w)
    }

    pub fn bottom(&self) -> i32 {
        self.y.saturating_add(self.h)
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }

    /// The part of both; empty (0 wide or high) when they do not meet.
    pub fn intersect(&self, o: Rect) -> Rect {
        let x = self.x.max(o.x);
        let y = self.y.max(o.y);
        let r = self.right().min(o.right());
        let b = self.bottom().min(o.bottom());
        if r <= x || b <= y {
            Rect::new(x, y, 0, 0)
        } else {
            Rect::new(x, y, r - x, b - y)
        }
    }

    pub fn offset(&self, dx: i32, dy: i32) -> Rect {
        Rect::new(self.x.saturating_add(dx), self.y.saturating_add(dy), self.w, self.h)
    }
}

/// `bg` covered by `fg` at `a`/255. The top byte, how much shows
/// through a picture (one that is dragged), is covered as well.
pub fn blend(bg: u32, fg: u32, a: u8) -> u32 {
    let a = a as u32;
    let mix = |shift: u32| {
        let b = (bg >> shift) & 0xFF;
        let f = (fg >> shift) & 0xFF;
        ((b * (255 - a) + f * a + 127) / 255) << shift
    };
    mix(24) | mix(16) | mix(8) | mix(0)
}

/// The width of `s` drawn at `scale`: every character is one cell.
pub fn text_width(s: &str, scale: i32) -> i32 {
    (s.chars().count() as i64 * (CELL_W * scale) as i64).min(i32::MAX as i64) as i32
}

pub struct Canvas<'a> {
    /// `w * h` pixels (or more), row after row.
    pub px: &'a mut [u32],
    pub w: i32,
    pub h: i32,
    /// Drawing only touches this rectangle (always also clipped to the
    /// canvas, whatever is stored here).
    pub clip: Rect,
}

impl<'a> Canvas<'a> {
    /// A canvas over `px`; a buffer shorter than `w * h` gives a canvas
    /// with fewer rows.
    pub fn new(px: &'a mut [u32], w: i32, h: i32) -> Canvas<'a> {
        let w = w.max(0);
        let rows = if w == 0 { 0 } else { (px.len() / w as usize).min(i32::MAX as usize) as i32 };
        let h = h.max(0).min(rows);
        Canvas { px, w, h, clip: Rect::new(0, 0, w, h) }
    }

    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.w, self.h)
    }

    /// `px` (straight alpha, `w` x `h`) over what is there, as big as `r`.
    pub fn picture(&mut self, r: Rect, (px, w, h): (&[u32], usize, usize)) {
        let seen = self.area().intersect(r);
        let xs: Vec<_> = (seen.x..seen.right()).map(|x| image::span((x - r.x) as usize, r.w as usize, w, 0)).collect();
        for y in seen.y..seen.bottom() {
            let ys = image::span((y - r.y) as usize, r.h as usize, h, 0);
            let at = (y * self.w + seen.x) as usize;
            for (to, &xs) in self.px[at..].iter_mut().zip(&xs) {
                *to = image::average_over(px, w, xs, ys, *to);
            }
        }
    }

    pub fn set_clip(&mut self, r: Rect) {
        self.clip = r.intersect(self.bounds());
    }

    /// The pixel at `x, y`, 0 outside the canvas.
    pub fn get(&self, x: i32, y: i32) -> u32 {
        if self.bounds().contains(x, y) {
            self.px[(y * self.w + x) as usize]
        } else {
            0
        }
    }

    fn area(&self) -> Rect {
        self.clip.intersect(self.bounds())
    }

    fn put(&mut self, x: i32, y: i32, c: u32, a: u8, area: Rect) {
        if a != 0 && area.contains(x, y) {
            let p = &mut self.px[(y * self.w + x) as usize];
            *p = if a == 255 { c } else { blend(*p, c, a) };
        }
    }

    pub fn fill(&mut self, r: Rect, c: u32) {
        let r = r.intersect(self.area());
        for y in r.y..r.bottom() {
            let row = (y * self.w) as usize;
            self.px[row + r.x as usize..row + r.right() as usize].fill(c);
        }
    }

    /// `r` covered by `c` at `a`/255.
    pub fn fill_alpha(&mut self, r: Rect, c: u32, a: u8) {
        let r = r.intersect(self.area());
        for y in r.y..r.bottom() {
            let row = (y * self.w) as usize;
            for p in &mut self.px[row + r.x as usize..row + r.right() as usize] {
                *p = blend(*p, c, a);
            }
        }
    }

    /// A 1-pixel outline just inside `r`.
    pub fn frame(&mut self, r: Rect, c: u32) {
        if r.is_empty() {
            return;
        }
        self.fill(Rect::new(r.x, r.y, r.w, 1), c);
        self.fill(Rect::new(r.x, r.bottom() - 1, r.w, 1), c);
        self.fill(Rect::new(r.x, r.y, 1, r.h), c);
        self.fill(Rect::new(r.right() - 1, r.y, 1, r.h), c);
    }

    /// A horizontal line `w` pixels long.
    pub fn line_h(&mut self, x: i32, y: i32, w: i32, c: u32) {
        self.fill(Rect::new(x, y, w, 1), c);
    }

    /// `s` with the top-left of its first cell at `x, y`, cells of
    /// 8*scale x 16*scale (scale 2 doubles each glyph pixel); `bold` draws
    /// it twice, one pixel apart. Returns the x after the last character.
    pub fn text(&mut self, x: i32, y: i32, s: &str, c: u32, scale: i32, bold: bool) -> i32 {
        self.text_styled(x, y, s, c, scale, bold, false)
    }

    /// [`Canvas::text`], slanted when `italic`.
    #[allow(clippy::too_many_arguments)]
    pub fn text_styled(&mut self, x: i32, y: i32, s: &str, c: u32, scale: i32, bold: bool, italic: bool) -> i32 {
        let scale = scale.clamp(1, 4);
        let cw = CELL_W * scale;
        let area = self.area();
        let line = Rect::new(x, y, i32::MAX / 2, CELL_H * scale + 2);
        if line.intersect(area).is_empty() {
            return x.saturating_add(text_width(s, scale));
        }
        let mut cx = x;
        for ch in s.chars() {
            if cx >= area.right() {
                return x.saturating_add(text_width(s, scale));
            }
            if cx + cw + 2 > area.x && ch != ' ' {
                self.glyph(cx, y, ch, c, scale, italic, area);
                if bold {
                    self.glyph(cx + 1, y, ch, c, scale, italic, area);
                }
            }
            cx = cx.saturating_add(cw);
        }
        cx
    }

    /// The width of `s` at `scale` (see [`text_width`]).
    pub fn text_width(&self, s: &str, scale: i32) -> i32 {
        text_width(s, scale)
    }

    #[allow(clippy::too_many_arguments)]
    fn glyph(&mut self, x: i32, y: i32, ch: char, c: u32, scale: i32, italic: bool, area: Rect) {
        let g = font::glyph(ch);
        for gy in 0..CELL_H {
            // Italic: rows above the baseline (row 12) lean right.
            let slant = if italic { (12 - gy) * scale / 5 } else { 0 };
            for gx in 0..CELL_W {
                let a = g[(gy * CELL_W + gx) as usize];
                if a == 0 {
                    continue;
                }
                for sy in 0..scale {
                    for sx in 0..scale {
                        self.put(x + gx * scale + sx + slant, y + gy * scale + sy, c, a, area);
                    }
                }
            }
        }
    }
}

/// Text cut to `w` pixels, with "…" when it does not fit.
pub fn fit(s: &str, w: i32) -> String {
    if text_width(s, 1) <= w {
        return String::from(s);
    }
    let n = (w / 8 - 1).max(0) as usize;
    let mut o: String = s.chars().take(n).collect();
    o.push('…');
    o
}

/// Text cut to `w` pixels from the left, with "…" first when it does not
/// fit: "…ification.evil.example".
pub fn fit_left(s: &str, w: i32) -> String {
    if text_width(s, 1) <= w {
        return String::from(s);
    }
    let n = (w / 8 - 1).max(0) as usize;
    let count = s.chars().count();
    let mut o = String::from("…");
    o.extend(s.chars().skip(count.saturating_sub(n)));
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn clipping_never_panics() {
        let mut px = vec![0u32; 20 * 10];
        let mut c = Canvas::new(&mut px, 20, 10);
        c.fill(Rect::new(-5, -5, 100, 100), 0x123456);
        assert_eq!(c.get(0, 0), 0x123456);
        assert_eq!(c.get(19, 9), 0x123456);
        c.clip = Rect::new(-50, -50, 1000, 1000); // out of bounds on purpose
        c.fill(Rect::new(i32::MIN / 2, i32::MIN / 2, i32::MAX, i32::MAX), 1);
        c.text(-30, -7, "hello", 2, 2, true);
        c.text(i32::MAX - 10, 0, "x", 2, 1, false);
        c.fill_alpha(Rect::new(0, 0, 50, 50), 0xffffff, 128);
        c.frame(Rect::new(1, 1, 0, 0), 3);
        // A buffer too short for its size gives fewer rows.
        let mut short = vec![0u32; 30];
        let c = Canvas::new(&mut short, 10, 10);
        assert_eq!(c.h, 3);
    }

    #[test]
    fn text_and_lines() {
        let mut px = vec![0xffffffu32; 64 * 40];
        let mut c = Canvas::new(&mut px, 64, 40);
        let end = c.text(0, 0, "Hi", 0x000000, 1, false);
        assert_eq!(end, 16);
        // 'H' has ink in its left stem.
        assert!((0..16).any(|y| c.get(1, y) != 0xffffff || c.get(2, y) != 0xffffff));
        let end = c.text(0, 16, "W", 0xff0000, 2, true);
        assert_eq!(end, 16);
        assert_eq!(text_width("héllo", 2), 80);
        c.line_h(0, 39, 64, 0x00ff00);
        assert_eq!(c.get(63, 39), 0x00ff00);
        c.frame(Rect::new(10, 10, 5, 5), 0x0000ff);
        assert_eq!(c.get(14, 12), 0x0000ff);
        assert_eq!(c.get(12, 12) & 0xff, 0xff); // inside: untouched blue channel of white
        assert_eq!(blend(0x000000, 0xffffff, 255), 0xffffff);
        assert_eq!(blend(0x000000, 0xffffff, 0), 0);
    }
}
