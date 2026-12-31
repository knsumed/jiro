//! What can be done with the thing under the pointer: a short list that a right
//! click opens. Each row stands for a key, so an app's keys and its popup do
//! the same.

use alloc::vec::Vec;

use crate::{key, look, text_width, ui, Canvas, Event, Rect, CELL_H};

const ROW: i32 = 28;
const PAD: i32 = 6;

pub struct Popup {
    r: Rect,
    rows: Vec<(u32, &'static str)>,
    over: Option<usize>,
}

/// What an event did to an open popup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picked {
    /// It stays.
    No,
    /// It goes; this key's work is to be done, if any.
    Gone(Option<u32>),
}

impl Popup {
    /// `rows` (a key, its words) by the pointer at `x, y`, inside a window
    /// `w` x `h`.
    pub fn new(x: i32, y: i32, w: i32, h: i32, rows: Vec<(u32, &'static str)>) -> Popup {
        let pw = rows.iter().map(|r| text_width(r.1, 1)).max().unwrap_or(0) + 40;
        let ph = rows.len() as i32 * ROW + 2 * PAD;
        Popup { r: Rect::new(x.min(w - pw - 2).max(0), y.min(h - ph - 2).max(0), pw, ph), rows, over: None }
    }

    fn row(&self, i: usize) -> Rect {
        Rect::new(self.r.x + 5, self.r.y + PAD + i as i32 * ROW, self.r.w - 10, ROW)
    }

    fn at(&self, x: i32, y: i32) -> Option<usize> {
        (0..self.rows.len()).find(|&i| self.row(i).contains(x, y))
    }

    /// Every event is the popup's while it is open; not `Close`.
    pub fn event(&mut self, e: Event) -> Picked {
        let n = self.rows.len();
        match e {
            Event::Move { x, y } | Event::Drag { x, y } => self.over = self.at(x, y),
            Event::Click { x, y } if self.r.contains(x, y) => {
                if let Some(i) = self.at(x, y) {
                    return Picked::Gone(Some(self.rows[i].0));
                }
            }
            Event::Key(key::DOWN) => self.over = Some(self.over.map_or(0, |i| (i + 1) % n)),
            Event::Key(key::UP) => self.over = Some((self.over.unwrap_or(0) + n - 1) % n),
            Event::Key(key::ENTER) => return Picked::Gone(self.over.map(|i| self.rows[i].0)),
            Event::Click { .. } | Event::Key(_) | Event::Wheel(_) => return Picked::Gone(None),
            _ => {}
        }
        Picked::No
    }

    pub fn draw(&self, c: &mut Canvas, accent: u32) {
        let glass = ui::glass();
        if glass {
            ui::sheet(c, self.r);
        } else {
            c.fill(self.r, look::PANEL);
            c.frame(self.r, look::LINE);
        }
        for (i, (_, name)) in self.rows.iter().enumerate() {
            let r = self.row(i);
            if self.over == Some(i) {
                if glass {
                    c.fill(r, accent);
                } else {
                    c.fill(r, look::BUTTON);
                }
            }
            ui::words(c, r.x + 12, r.y + (r.h - CELL_H) / 2, name, if glass && self.over == Some(i) { ui::mac::on(accent) } else { look::TEXT });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_popup_stays_in_the_window_and_gives_keys() {
        let mut p = Popup::new(390, 290, 400, 300, Vec::from([(key::ENTER, "open"), (key::DELETE, "delete")]));
        assert_eq!(p.r.intersect(Rect::new(0, 0, 400, 300)), p.r);
        let r = p.row(1);
        assert_eq!(p.event(Event::Release { x: 390, y: 290 }), Picked::No);
        assert_eq!(p.event(Event::Move { x: r.x + 2, y: r.y + 2 }), Picked::No);
        assert_eq!(p.over, Some(1));
        assert_eq!(p.event(Event::Click { x: r.x + 2, y: r.y + 2 }), Picked::Gone(Some(key::DELETE)));
        assert_eq!(p.event(Event::Click { x: 1, y: 1 }), Picked::Gone(None));
        assert_eq!(p.event(Event::Key(key::DOWN)), Picked::No);
        assert_eq!(p.event(Event::Key(key::ENTER)), Picked::Gone(Some(key::ENTER)));
        assert_eq!(p.event(Event::Key(key::ESCAPE)), Picked::Gone(None));
        p.draw(&mut Canvas::new(&mut [0; 400 * 300], 400, 300), 0);
    }
}
