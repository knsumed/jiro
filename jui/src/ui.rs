//! The glass look, for apps that have it: the letters, colours and round
//! corners of jinxed's own windows (the same file, jinxed/src/mac.rs) on
//! the apps' canvas. With the classic look (`style classic` in the
//! settings' file) the words are in the desktop's font, as before.

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::{text_width, Button, Canvas, Rect, CELL_H};

#[path = "../../jinxed/src/mac.rs"]
pub mod mac;

use mac::{Letters, PLAIN, STRONG};

static GLASS: AtomicBool = AtomicBool::new(false);

/// Is it the glass look? What the settings say when the app starts.
pub fn glass() -> bool {
    GLASS.load(Ordering::Relaxed)
}

pub fn set_glass(on: bool) {
    GLASS.store(on, Ordering::Relaxed);
}

/// `style` in appearance.txt: glass unless it says classic.
pub(crate) fn glass_in(file: &[u8]) -> bool {
    let text = String::from_utf8_lossy(file);
    let last = text.lines().filter_map(|l| l.trim().strip_prefix("style ")).next_back().map(|v| v.trim() == "classic");
    last != Some(true)
}

/// The window's glass, with nothing on it (`jrt::window::clear`).
pub const CLEAR: u32 = 0xFF00_0000;

/// A list on the left, a bar: a little lighter than the glass it is on.
pub fn side(c: &mut Canvas, r: Rect) {
    c.fill_alpha(r, 0xffffff, mac::SIDE_A);
}

/// A line between parts of the window.
pub fn rule(c: &mut Canvas, r: Rect) {
    c.fill_alpha(r, 0, 90);
}

fn blend(c: &mut Canvas, x: i32, y: i32, col: u32, a: u8) {
    if a > 0 {
        c.fill_alpha(Rect::new(x, y, 1, 1), col, a);
    }
}

fn letters(c: &mut Canvas, l: Letters, x: i32, y: i32, s: &str, col: u32) -> i32 {
    l.each(x, s, |x, m| {
        for (i, &a) in m.a.iter().enumerate() {
            let i = i as i32;
            blend(c, x + m.left + i % m.w, y + i / m.w, col, a);
        }
    })
}

/// A name, as it is. Returns the x after it.
pub fn text(c: &mut Canvas, x: i32, y: i32, s: &str, col: u32) -> i32 {
    if glass() { letters(c, PLAIN, x, y, s, col) } else { c.text(x, y, s, col, 1, false) }
}

/// Words of the app's own: they start with a capital in the glass look.
pub fn words(c: &mut Canvas, x: i32, y: i32, s: &str, col: u32) -> i32 {
    if glass() { letters(c, PLAIN.capital(), x, y, s, col) } else { c.text(x, y, s, col, 1, false) }
}

pub fn strong(c: &mut Canvas, x: i32, y: i32, s: &str, col: u32) -> i32 {
    if glass() { letters(c, STRONG, x, y, s, col) } else { c.text(x, y, s, col, 1, true) }
}

/// How wide `s` is; `strong` and a capital are wider by a pixel or so.
pub fn width(s: &str) -> i32 {
    if glass() { PLAIN.width(s) } else { text_width(s, 1) }
}

/// `s` cut to `w` pixels, with "…" when it does not fit.
pub fn fit(s: &str, w: i32) -> String {
    if !glass() {
        return crate::fit(s, w);
    }
    cut(s, w, false)
}

/// The same, cut on its left.
pub fn fit_left(s: &str, w: i32) -> String {
    if !glass() {
        return crate::fit_left(s, w);
    }
    cut(s, w, true)
}

fn cut(s: &str, w: i32, left: bool) -> String {
    if PLAIN.width(s) <= w {
        return String::from(s);
    }
    let mut room = w - PLAIN.width("…");
    let mut one = [0u8; 4];
    let mut fits = |c: &char| {
        // A pixel more for the rounding.
        room -= PLAIN.width(c.encode_utf8(&mut one)) + 1;
        room >= 0
    };
    if left {
        let n = s.chars().rev().take_while(|c| fits(c)).count();
        core::iter::once('…').chain(s.chars().skip(s.chars().count() - n)).collect()
    } else {
        let kept: String = s.chars().take_while(|c| fits(c)).collect();
        kept + "…"
    }
}

/// `r` with round corners, covered by `col` at `a`/255.
pub fn round(c: &mut Canvas, r: Rect, radius: i32, col: u32, a: u8) {
    let seen = r.intersect(c.clip).intersect(c.bounds());
    for y in seen.y..seen.bottom() {
        for x in seen.x..seen.right() {
            let part = mac::cover(x - r.x, y - r.y, r.w, r.h, radius) as u32 * a as u32 / 255;
            blend(c, x, y, col, part as u8);
        }
    }
}

pub(crate) fn button(c: &mut Canvas, r: Rect, label: &str, kind: Button, accent: u32) {
    match kind {
        Button::Main => round(c, r, 7, mac::deep(accent), 255),
        Button::Plain => round(c, r, 7, 0xffffff, 44),
        Button::Off => round(c, r, 7, 0xffffff, 16),
    }
    let label = fit(label, r.w - 8);
    let l = PLAIN.capital();
    letters(c, l, r.x + (r.w - l.width(&label)) / 2, r.y + (r.h - CELL_H) / 2, &label, if kind == Button::Off { mac::OFF } else { mac::TEXT });
}

/// One of the system's icons at one size, each colour already times the
/// coverage.
pub struct Picture {
    size: i32,
    px: Vec<u32>,
}

const SIDE: usize = 128;

impl Picture {
    /// `name` ("files") at each of `sizes`, if the system has it.
    pub fn load(name: &str, sizes: &[usize]) -> Option<Vec<Picture>> {
        let mut file = Vec::new();
        if !jrt::sys::read_file(&alloc::format!("/arcane/system/icons/{name}.icon"), &mut file) {
            return None;
        }
        let body = file.strip_prefix(b"ICON").filter(|b| b.len() == SIDE * SIDE * 4)?;
        Some(sizes.iter().map(|&n| Picture::small(body, n.clamp(1, SIDE))).collect())
    }

    /// Each pixel is the middle of the ones it stands for.
    fn small(body: &[u8], n: usize) -> Picture {
        let mut px = Vec::with_capacity(n * n);
        let span = |i: usize| (i * SIDE / n, ((i + 1) * SIDE).div_ceil(n));
        for y in 0..n {
            for x in 0..n {
                let ((x0, x1), (y0, y1)) = (span(x), span(y));
                let mut sum = [0u32; 4];
                for sy in y0..y1 {
                    for b in body[(sy * SIDE + x0) * 4..(sy * SIDE + x1) * 4].chunks_exact(4) {
                        for (s, v) in sum.iter_mut().zip(b) {
                            *s += *v as u32;
                        }
                    }
                }
                let count = ((x1 - x0) * (y1 - y0)) as u32;
                px.push(u32::from_le_bytes(sum.map(|s| (s / count) as u8)));
            }
        }
        Picture { size: n as i32, px }
    }

    pub fn draw(&self, c: &mut Canvas, x: i32, y: i32) {
        let seen = Rect::new(x, y, self.size, self.size).intersect(c.clip).intersect(c.bounds());
        for py in seen.y..seen.bottom() {
            for px in seen.x..seen.right() {
                let p = self.px[((py - y) * self.size + px - x) as usize];
                let out = &mut c.px[(py * c.w + px) as usize];
                let bare = 255 - (p >> 24);
                let ch = |k: u32| ((p >> k & 0xFF) + ((*out >> k & 0xFF) * bare + 127) / 255).min(255) << k;
                *out = ((*out >> 24) * bare + 127) / 255 << 24 | ch(16) | ch(8) | ch(0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_cut_to_fit() {
        assert!(glass_in(b"") && glass_in(b"style glass\n") && !glass_in(b"accent 3a7bd5\nstyle classic\n"));
        for left in [false, true] {
            for w in 0..200 {
                let s = cut("a rather long name for a file.txt", w, left);
                assert!(PLAIN.width(&s) <= w.max(PLAIN.width("…")) + 1, "{w} {s}");
            }
        }
    }

    #[test]
    fn a_small_picture_keeps_its_colours() {
        let body: Vec<u8> = (0..SIDE * SIDE).flat_map(|_| [10, 20, 30, 128]).collect();
        let p = Picture::small(&body, 20);
        assert_eq!((p.px.len(), p.px[0]), (400, 0x801e140a));
        let mut px = [0xffffff; 100];
        // Half out of the canvas.
        p.draw(&mut Canvas::new(&mut px, 10, 10), -15, 5);
        assert_eq!((px[0], px[99]), (0xffffff, 0xffffff));
        assert_eq!(px[50], 0x9d9389);
        // On glass, half of it still shows.
        px[50] = CLEAR;
        p.draw(&mut Canvas::new(&mut px, 10, 10), -15, 5);
        assert_eq!(px[50], 0x7f1e140a);
    }
}
