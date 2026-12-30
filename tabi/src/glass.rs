//! The glass look, for tabi and (through `jui::ui`) arcane's other apps: the
//! letters, colours and round corners of jinxed's own windows (the same
//! file, jinxed/src/mac.rs) on the apps' canvas. With the classic look
//! (`style classic` in the settings' file) the words are in the desktop's
//! font, as before.

use alloc::string::String;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::font::CELL_H;
use crate::paint::{text_width, Canvas, Rect};

#[path = "../../jinxed/src/mac.rs"]
pub mod mac;

use mac::{Letters, PLAIN, STRONG};

#[cfg(not(test))]
static GLASS: AtomicBool = AtomicBool::new(false);
// Tests run side by side, each with its own look.
#[cfg(test)]
std::thread_local!(static GLASS: AtomicBool = const { AtomicBool::new(false) });

/// Is it the glass look? What the settings say when the app starts.
pub fn glass() -> bool {
    #[cfg(test)]
    return GLASS.with(|g| g.load(Ordering::Relaxed));
    #[cfg(not(test))]
    GLASS.load(Ordering::Relaxed)
}

pub fn set_glass(on: bool) {
    #[cfg(test)]
    GLASS.with(|g| g.store(on, Ordering::Relaxed));
    #[cfg(not(test))]
    GLASS.store(on, Ordering::Relaxed);
}

/// `style` in appearance.txt: glass unless it says classic.
pub fn glass_in(file: &[u8]) -> bool {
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

pub fn letters(c: &mut Canvas, l: Letters, x: i32, y: i32, s: &str, col: u32) -> i32 {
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
        return crate::app::chrome::fit(s, w);
    }
    cut(s, w, false)
}

/// The same, cut on its left.
pub fn fit_left(s: &str, w: i32) -> String {
    if !glass() {
        return crate::app::chrome::fit_left(s, w);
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

/// Behind a menu, over what the window shows.
pub fn sheet(c: &mut Canvas, r: Rect) {
    round(c, Rect::new(r.x - 1, r.y + 1, r.w + 2, r.h + 2), 12, 0, 70);
    round(c, r, 11, mac::CARD_EDGE, 255);
    round(c, Rect::new(r.x + 1, r.y + 1, r.w - 2, r.h - 2), 10, mac::CARD, 255);
}

/// `s` in the middle of `r`, with a capital.
pub fn centred(c: &mut Canvas, r: Rect, s: &str, col: u32) {
    let l = PLAIN.capital();
    letters(c, l, r.x + (r.w - l.width(s)) / 2, r.y + (r.h - CELL_H) / 2, s, col);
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
}
