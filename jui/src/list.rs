//! Rows one under the other, or cells side by side in rows (`grid`), one of
//! them chosen: the keys, the wheel, the clicks and what shows. The app draws
//! them; `area` is where, and `count` how many there are.

use crate::{key, look, Canvas, Rect};

/// Two clicks on a row within this open it.
const DOUBLE_MS: u64 = 500;
/// The width of the scroll bar, inside the right of the area.
pub const SCROLLBAR: i32 = 8;

pub struct List {
    /// The chosen row (0 when there is none).
    pub at: usize,
    /// The first row shown; in a grid, the first cell of that row.
    pub top: usize,
    row_h: i32,
    /// The least a cell is wide; 0 for rows as wide as the area.
    cell_w: i32,
    /// The last click: when, and on which row.
    clicked: Option<(u64, usize)>,
}

impl List {
    pub fn new(row_h: i32) -> List {
        List { at: 0, top: 0, row_h, cell_w: 0, clicked: None }
    }

    /// Cells of this size, wider where the row has room left.
    pub fn grid(cell_w: i32, row_h: i32) -> List {
        List { cell_w, ..List::new(row_h) }
    }

    /// How many are side by side.
    fn columns(&self, area: Rect) -> usize {
        if self.cell_w == 0 { 1 } else { ((area.w - SCROLLBAR) / self.cell_w).max(1) as usize }
    }

    /// Whole rows that fit in `area`.
    fn fits(&self, area: Rect) -> usize {
        (area.h / self.row_h).max(1) as usize
    }

    /// The most `top` can be.
    fn last_top(&self, count: usize, area: Rect) -> usize {
        let columns = self.columns(area);
        count.div_ceil(columns).saturating_sub(self.fits(area)) * columns
    }

    /// Chooses row `at`, and brings it in view.
    pub fn choose(&mut self, at: usize, count: usize, area: Rect) {
        let columns = self.columns(area);
        self.at = at.min(count.saturating_sub(1));
        let row = self.at / columns;
        let top = (self.top / columns).clamp((row + 1).saturating_sub(self.fits(area)), row);
        self.top = (top * columns).min(self.last_top(count, area));
    }

    /// Arrows, Page Up and Down, Home, End. True if `k` was one of them.
    pub fn key(&mut self, k: u32, count: usize, area: Rect) -> bool {
        let columns = self.columns(area);
        let page = self.fits(area) * columns;
        let at = match k {
            key::LEFT if self.cell_w > 0 => self.at.saturating_sub(1),
            key::RIGHT if self.cell_w > 0 => self.at + 1,
            // The first row has none above, the last none below.
            key::UP => self.at.checked_sub(columns).unwrap_or(self.at),
            key::DOWN if self.at / columns + 1 >= count.div_ceil(columns) => self.at,
            key::DOWN => self.at + columns,
            key::PAGE_UP => self.at.saturating_sub(page),
            key::PAGE_DOWN => self.at + page,
            key::HOME => 0,
            key::END => count,
            _ => return false,
        };
        self.choose(at, count, area);
        true
    }

    /// The wheel: three rows a click, or one of cells; the chosen one stays.
    pub fn wheel(&mut self, n: i32, count: usize, area: Rect) {
        let columns = self.columns(area);
        let rows = if self.cell_w > 0 { n } else { 3 * n };
        self.top = ((self.top / columns).saturating_add_signed(rows as isize) * columns).min(self.last_top(count, area));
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
        let (top, h, columns) = (self.top, self.row_h, self.columns(area));
        // Cells do not move when a bar comes.
        let w = (area.w - if self.cell_w > 0 || self.last_top(count, area) > 0 { SCROLLBAR } else { 0 }) / columns as i32;
        let place = move |n: usize| Rect::new(area.x + (n % columns) as i32 * w, area.y + (n / columns) as i32 * h, w, h);
        (top..count).map(move |i| (i, place(i - top))).take_while(move |(_, r)| r.y < area.bottom())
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
        let shown = self.fits(area) * self.columns(area);
        let h = (area.h as i64 * shown as i64 / count as i64).max(20) as i32;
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

    #[test]
    fn a_grid_moves_in_two_ways() {
        // Three columns (the bar's room is kept), two whole rows.
        let area = Rect::new(10, 20, 3 * 40 + SCROLLBAR + 5, 90);
        let mut l = List::grid(40, 40);
        for (k, at, top) in [(key::RIGHT, 1, 0), (key::DOWN, 4, 0), (key::DOWN, 7, 3), (key::LEFT, 6, 3), (key::LEFT, 5, 3), (key::END, 10, 6),
            (key::DOWN, 10, 6), (key::UP, 7, 6), (key::DOWN, 10, 6), (key::PAGE_UP, 4, 3), (key::HOME, 0, 0), (key::UP, 0, 0), (key::LEFT, 0, 0)] {
            assert!(l.key(k, 11, area));
            assert_eq!((l.at, l.top), (at, top));
        }
        // Down from a full row to a shorter one: its last.
        l.choose(8, 11, area);
        l.key(key::DOWN, 11, area);
        assert_eq!(l.at, 10);
        l.wheel(-1, 11, area);
        assert_eq!(l.top, 3);
        let r = l.rows(11, area).find(|(i, _)| *i == 7).unwrap().1;
        assert_eq!((r.x, r.y), (10 + 41, 20 + 40));
        assert_eq!(l.click(r.x + 1, r.y + 1, 100, 11, area), Some((7, false)));
        assert_eq!(l.click(r.x + 1, r.y + 1, 200, 11, area), Some((7, true)));
        // Another width: the first cell shown still starts a row.
        l.wheel(0, 11, Rect::new(10, 20, 2 * 40 + SCROLLBAR, 90));
        assert_eq!(l.top, 2);
        for w in [0, 10, 41] {
            l.choose(9, 11, Rect::new(0, 0, w, 0));
            assert_eq!(l.rows(11, Rect::new(0, 0, w, 90)).next().unwrap().0, l.top);
        }
        assert_eq!(l.click(0, 0, 0, 0, area), None);
    }
}
