//! jui: what arcane's own apps share, over jrt's window and tabi's canvas:
//! the window loop (`App`, `run`), the look (`look`, `accent`), a list, a
//! text field, buttons and small pictures.
//!
//! An app keeps its state in a struct and draws all of its window when
//! something changed:
//!
//! ```ignore
//! struct Hello;
//! impl jui::App for Hello {
//!     fn event(&mut self, e: Event) -> Next {
//!         if e == Event::Key(key::ESCAPE) { Next::Quit } else { Next::Same }
//!     }
//!     fn draw(&mut self, c: &mut Canvas) {
//!         c.fill(c.bounds(), look::PANEL);
//!     }
//! }
//! jui::run("hello", 320, 200, |_w, _h, _accent| Hello)
//! ```
#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use lang::text;

pub use jrt::window::{key, Event};
pub use tabi::app::chrome::{fit, fit_left};
pub use tabi::font::{CELL_H, CELL_W};
pub use tabi::paint::{text_width, Canvas, Rect};

mod field;
mod list;
mod popup;
pub mod ui;
pub use field::{word_after, word_before, Field};
pub use list::{List, SCROLLBAR};
pub use popup::{Picked, Popup};

/// The desktop's colours (jinxed/src/desktop/draw.rs).
pub mod look {
    pub const BLACK: u32 = 0x000000;
    /// Behind lists and text.
    pub const BG: u32 = 0x100b18;
    pub const PANEL: u32 = 0x161020;
    pub const BUTTON: u32 = 0x2c2140;
    /// Between parts of a window.
    pub const DARK_LINE: u32 = 0x3a3050;
    /// Around buttons and fields.
    pub const LINE: u32 = 0x54486a;
    pub const TEXT: u32 = 0xecdfd4;
    pub const DIM: u32 = 0x9c93ad;
    /// What cannot be used now, and labels.
    pub const GREY: u32 = 0x655f7a;
    /// Something chosen (a place, a page): light, with `PANEL` text.
    pub const CHOSEN: u32 = 0xa99ac4;
    /// The accent when the settings name none.
    pub const JINX: u32 = 0x48b4dc;
}

fn appearance() -> Vec<u8> {
    let mut b = Vec::new();
    jrt::sys::read_file("/arcane/system/appearance.txt", &mut b);
    b
}

/// Is it the glass look? For an app whose window depends on it; `run` sets
/// `ui::glass`.
pub fn styled() -> bool {
    ui::glass_in(&appearance())
}

/// The accent chosen in the settings (`accent rrggbb` in appearance.txt).
pub fn accent() -> u32 {
    accent_in(&appearance())
}

fn accent_in(file: &[u8]) -> u32 {
    let text = String::from_utf8_lossy(file);
    let colour = |v: &str| if v.len() == 6 { u32::from_str_radix(v, 16).ok() } else { None };
    text.lines().filter_map(|l| l.trim().strip_prefix("accent ")).filter_map(|v| colour(v.trim())).next_back().unwrap_or(look::JINX)
}

/// What to do after an event or a tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    Same,
    Redraw,
    Quit,
}

pub trait App {
    /// Something happened. After `Event::Close` the window is gone and the
    /// app ends, whatever it says: the moment to save.
    fn event(&mut self, e: Event) -> Next;

    /// The user let go of the file or folder `path` at `x, y`.
    fn dropped(&mut self, _path: String, _x: i32, _y: i32) -> Next {
        Next::Same
    }

    /// Called about every 10 ms, for the clock or for long work in pieces:
    /// after `Redraw` it is called again at once.
    fn tick(&mut self) -> Next {
        Next::Same
    }

    /// The window is `w` x `h` now; `draw` comes next.
    fn resize(&mut self, w: i32, h: i32);

    /// Draws all of the window.
    fn draw(&mut self, c: &mut Canvas);
}

/// Ctrl+W: as the close button.
const CLOSE: u32 = key::ctrl('w');

/// Opens the window (`w` x `h`, less on a small screen) and runs the app
/// that `make` gives for its real size and the accent, until it ends.
/// Returns the program's exit code.
pub fn run<A: App>(title: &str, w: u32, h: u32, make: impl FnOnce(i32, i32, u32) -> A) -> i64 {
    if !jrt::window::open(w, h, title) {
        jrt::println!("{}", text!("{}: needs the desktop, and room for a window", title));
        return 1;
    }
    jrt::window::sizable();
    let mut px = jrt::window::Pixels::for_window();
    let (mut w, mut h) = (px.width() as i32, px.height() as i32);
    let look = appearance();
    ui::set_glass(ui::glass_in(&look));
    if ui::glass() {
        jrt::window::clear();
    }
    let mut app = make(w, h, accent_in(&look));
    let mut next = Next::Redraw;
    loop {
        match next {
            Next::Quit => return 0,
            Next::Redraw => {
                app.draw(&mut Canvas::new(px.px(), w, h));
                jrt::window::draw(&px);
            }
            Next::Same => jrt::sys::sleep(10),
        }
        next = Next::Same;
        loop {
            let e = jrt::window::event();
            match e {
                Event::None => break,
                Event::Close | Event::Key(CLOSE) => {
                    app.event(Event::Close);
                    return 0;
                }
                Event::Size { w: nw, h: nh } => {
                    if jrt::window::resize(nw, nh) {
                        px = jrt::window::Pixels::new(nw, nh);
                        (w, h) = (nw as i32, nh as i32);
                        app.resize(w, h);
                        next = Next::Redraw;
                    }
                    continue;
                }
                _ => {}
            }
            let after = match e {
                Event::Drop { x, y } => jrt::sys::dropped().map_or(Next::Same, |path| app.dropped(path, x, y)),
                _ => app.event(e),
            };
            match after {
                Next::Same => {}
                Next::Quit => return 0,
                Next::Redraw => next = Next::Redraw,
            }
        }
        match app.tick() {
            Next::Same => {}
            n => next = n,
        }
    }
}

/// How a button looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Plain,
    /// The one Enter stands for, or the main one: an accent outline.
    Main,
    /// Cannot be used now.
    Off,
}

/// Where the two answers to a question go, at the right end of its row
/// `strip`: 94 wide, more where the words need it.
pub fn answers(strip: Rect, yes: &str, no: &str) -> (Rect, Rect) {
    let wide = |s| (text_width(s, 1) + 16).max(94);
    let no = Rect::new(strip.right() - 10 - wide(no), strip.y + 9, wide(no), 26);
    (Rect::new(no.x - 6 - wide(yes), no.y, wide(yes), 26), no)
}

pub fn button(c: &mut Canvas, r: Rect, label: &str, kind: Button, accent: u32) {
    if ui::glass() {
        return ui::button(c, r, label, kind, accent);
    }
    c.fill(r, if kind == Button::Off { look::PANEL } else { look::BUTTON });
    c.frame(r, match kind {
        Button::Plain => look::LINE,
        Button::Main => accent,
        Button::Off => look::DARK_LINE,
    });
    let label = fit(label, r.w - 8);
    let x = r.x + (r.w - text_width(&label, 1)) / 2;
    c.text(x, r.y + (r.h - CELL_H) / 2, &label, if kind == Button::Off { look::GREY } else { look::TEXT }, 1, false);
}

/// A small picture drawn in the source: a pixel for each `X`.
pub fn icon(c: &mut Canvas, x: i32, y: i32, rows: &[&str], colour: u32) {
    for (dy, row) in rows.iter().enumerate() {
        for (dx, _) in row.bytes().enumerate().filter(|(_, b)| *b == b'X') {
            c.fill(Rect::new(x + dx as i32, y + dy as i32, 1, 1), colour);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_accent_is_the_settings() {
        assert_eq!(accent_in(b""), look::JINX);
        assert_eq!(accent_in(b"wallpaper arcane\naccent 3a7bd5\n"), 0x3a7bd5);
        assert_eq!(accent_in(b"accent 12\naccent red\n"), look::JINX);
    }
}
