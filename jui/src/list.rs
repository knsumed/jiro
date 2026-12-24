//! Rows one under the other, one of them chosen: the keys, the wheel, the
//! clicks and what shows. The app draws the rows; `area` is where, and
//! `count` how many there are.

use crate::{key, look, Canvas, Rect};

/// Two clicks on a row within this open it.
const DOUBLE_MS: u64 = 500;
/// The width of the scroll bar, inside the right of the area.
pub const SCROLLBAR: i32 = 8;

pub struct List {
    /// The chosen row (0 when there is none).
    pub at: usize,
    /// The first row shown.
    pub top: usize,
    row_h: i32,
    /// The last click: when, and on which row.
    clicked: Option<(u64, usize)>,
}

impl List {
    pub fn new(row_h: i32) -> List {
        List { at: 0, top: 0, row_h, clicked: None }
    }

    /// Whole rows that fit in `area`.
    fn fits(&self, area: Rect) -> usize {
        (area.h / self.row_h).max(1) as usize
    }

    /// The most `top` can be.
    fn last_top(&self, count: usize, area: Rect) -> usize {
        count.saturating_sub(self.fits(area))
    }

    /// Chooses row `at`, and brings it in view.
    pub fn choose(&mut self, at: usize, count: usize, area: Rect) {
        self.at = at.min(count.saturating_sub(1));
        self.top = self.top.clamp((self.at + 1).saturating_sub(self.fits(area)), self.at).min(self.last_top(count, area));
    }

    /// Arrows, Page Up and Down, Home, End. True if `k` was one of them.
    pub fn key(&mut self, k: u32, count: usize, area: Rect) -> bool {
        let page = self.fits(area);
        let at = match k {
            key::UP => self.at.saturating_sub(1),
            key::DOWN => self.at + 1,
            key::PAGE_UP => self.at.saturating_sub(page),
            key::PAGE_DOWN => self.at + page,
            key::HOME => 0,
            key::END => count,
            _ => return false,
        };
        self.choose(at, count, area);
        true
    }

    /// The wheel: three rows a click, the chosen one stays.
    pub fn wheel(&mut self, n: i32, count: usize, area: Rect) {
        self.top = self.top.saturating_add_signed(3 * n as isize).min(self.last_top(count, area));
    }

    /// A click in `area` at `now` (ms): the row under it is chosen, and
    /// given with whether it was a double click.
    pub fn click(&mut self, x: i32, y: i32, now: u64, count: usize, area: Rect) -> Option<(usize, bool)> {
        let row = self.rows(count, area).find(|(_, r)| r.contains(x, y))?.0;
        let double = self.clicked.is_some_and(|(at, r)| r == row && now - at < DOUBLE_MS);
        self.clicked = (!double).then_some((now, row));
        self.at = row;
        Some((row, double))
    }

    /// The rows that show, and where (the last may be cut: clip to `area`).
    pub fn rows(&self, count: usize, area: Rect) -> impl Iterator<Item = (usize, Rect)> {
        let (top, h) = (self.top, self.row_h);
        let w = area.w - if self.last_top(count, area) > 0 { SCROLLBAR } else { 0 };
        (top..count).map(move |i| (i, Rect::new(area.x, area.y + (i - top) as i32 * h, w, h))).take_while(move |(_, r)| r.y < area.bottom())
    }

    /// The scroll bar, when not all rows fit.
    pub fn scrollbar(&self, c: &mut Canvas, count: usize, area: Rect) {
        let last = self.last_top(count, area) as i64;
        if last == 0 {
            return;
        }
        let bar = Rect::new(area.right() - SCROLLBAR, area.y, SCROLLBAR, area.h);
        let glass = crate::ui::glass();
        if !glass {
            c.fill(bar, look::PANEL);
        }
        let h = (area.h as i64 * self.fits(area) as i64 / count as i64).max(20) as i32;
        let y = area.y + ((area.h - h) as i64 * self.top as i64 / last) as i32;
        let thumb = Rect::new(bar.x + 1, y, SCROLLBAR - 3, h);
        if glass {
            crate::ui::round(c, thumb, 2, 0xffffff, 90);
        } else {
            c.fill(Rect::new(bar.x + 2, y, SCROLLBAR - 4, h), look::LINE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect::new(10, 20, 100, 65);

    #[test]
    fn keys_choose_and_scroll() {
        // Three whole rows of 20 fit.
        let mut l = List::new(20);
        assert!(l.key(key::DOWN, 10, AREA) && l.key(key::DOWN, 10, AREA) && l.key(key::DOWN, 10, AREA));
        assert_eq!((l.at, l.top), (3, 1));
        l.key(key::END, 10, AREA);
        assert_eq!((l.at, l.top), (9, 7));
        l.key(key::DOWN, 10, AREA);
        assert_eq!((l.at, l.top), (9, 7));
        l.key(key::PAGE_UP, 10, AREA);
        assert_eq!((l.at, l.top), (6, 6));
        // Fewer rows now: nothing past the end is chosen.
        l.choose(l.at, 2, AREA);
        assert_eq!((l.at, l.top), (1, 0));
        l.choose(5, 0, AREA);
        assert_eq!((l.at, l.top), (0, 0));
        assert!(!l.key('a' as u32, 10, AREA));
    }

    #[test]
    fn wheel_and_clicks() {
        let mut l = List::new(20);
        l.wheel(1, 10, AREA);
        assert_eq!((l.at, l.top), (0, 3));
        l.wheel(9, 10, AREA);
        assert_eq!(l.top, 7);
        l.wheel(-9, 10, AREA);
        assert_eq!(l.top, 0);
        // The fourth row shows in part; the scroll bar is not a row.
        assert_eq!(l.rows(10, AREA).count(), 4);
        assert_eq!(l.click(15, 41, 100, 10, AREA), Some((1, false)));
        assert_eq!(l.click(15, 45, 300, 10, AREA), Some((1, true)));
        assert_eq!(l.click(15, 45, 400, 10, AREA), Some((1, false)), "a third click is a first one");
        assert_eq!(l.click(15, 45, 1000, 10, AREA), Some((1, false)), "too late");
        assert_eq!(l.click(105, 45, 1100, 10, AREA), None);
        assert_eq!(l.click(105, 45, 1100, 3, AREA), Some((1, true)), "no bar when all fit");
        assert_eq!(l.click(15, 75, 1200, 2, AREA), None);
    }
}
