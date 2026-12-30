//! paint: a sheet to draw on with the mouse.
//!
//! In the glass look a bar has the colours, the brushes, the eraser and
//! clear, undo and save. The keys do the same: 1 black, 2 red, 3 white (the
//! eraser), c clears, Ctrl+Z undoes, Ctrl+S saves, q ends it; with the
//! classic look there are only the keys. A picture given to it, or dropped on
//! its window, goes on the sheet.
//!
//! A drawing is saved as a new picture in /arcane/home/pictures. What is not
//! saved when the window closes is on the sheet the next time.
//!
//! Tests run on the host:
//! `cd apps && cargo test -p paint --target x86_64-unknown-linux-gnu`
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use jinxed::image::{self, png};
use jui::{button, key, ui, Button, Canvas, Event, Next, Rect};

#[cfg(not(test))]
jrt::entry!(main);

const PAPER: u32 = 0xffffff;
const RED: u32 = 0xe8331c;
const COLOURS: [u32; 9] = [0x000000, 0x8e8e93, RED, 0xff9500, 0xffcc00, 0x34c759, 0x0a84ff, 0x5e5ce6, 0xff5fa2];
/// The brushes, in pixels across.
const BRUSHES: [i32; 4] = [4, 9, 18, 34];
const BAR: i32 = 52;
/// Of glass round the sheet.
const EDGE: i32 = 12;
/// How round the sheet's corners are.
const R: i32 = 8;
/// The strokes that undo takes back.
/// shortcut: a whole sheet each (4 MB on a large window), keep only what a
/// stroke changed if more are wanted.
const UNDO_MAX: usize = 12;
const PICTURES: &str = "/arcane/home/pictures";
/// What was not saved, until it is.
const KEPT_IN: &str = "/arcane/home/.paint";
const KEPT: &str = "/arcane/home/.paint/unsaved.png";
/// The most a picture may take while it is put on the sheet.
const MEMORY_MAX: u64 = 200 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    Colour(u32),
    Brush(i32),
    Eraser,
    Clear,
    Undo,
    Save,
}

fn words(a: Act) -> &'static str {
    match a {
        Act::Eraser => lang::t!("eraser"),
        Act::Clear => lang::t!("clear"),
        Act::Undo => lang::t!("undo"),
        Act::Save => lang::t!("save"),
        _ => "",
    }
}

fn say(title: &str, text: &str) {
    jrt::sys::notify(&format!("title\t{title}\ntext\t{text}\npassing"));
}

struct Paint {
    w: i32,
    h: i32,
    accent: u32,
    colour: u32,
    brush: i32,
    /// As large as the largest window so far: what a smaller one hides
    /// stays.
    sheet: Vec<u32>,
    sw: i32,
    sh: i32,
    last: Option<(i32, i32)>,
    /// The sheets before the last strokes, and their width.
    undo: VecDeque<(Vec<u32>, i32)>,
    /// Not saved yet.
    changed: bool,
    /// The file this drawing was saved in.
    file: String,
}

impl Paint {
    fn new(w: i32, h: i32, accent: u32) -> Paint {
        let mut p = Paint { w: 0, h: 0, accent, colour: 0, brush: BRUSHES[0], sheet: Vec::new(), sw: 0, sh: 0, last: None, undo: VecDeque::new(), changed: false, file: String::new() };
        jui::App::resize(&mut p, w, h);
        p
    }

    /// Where the sheet shows.
    fn paper(&self) -> Rect {
        if ui::glass() {
            Rect::new(EDGE, BAR + EDGE, (self.w - 2 * EDGE).max(0), (self.h - BAR - 2 * EDGE).max(0))
        } else {
            Rect::new(0, 0, self.w, self.h)
        }
    }

    fn parts(&self) -> Vec<(Rect, Act)> {
        let mut v = Vec::new();
        if !ui::glass() {
            return v;
        }
        let y = (BAR - 28) / 2;
        let mut x = EDGE;
        for c in COLOURS {
            v.push((Rect::new(x, y, 28, 28), Act::Colour(c)));
            x += 32;
        }
        x += 14;
        for b in BRUSHES {
            v.push((Rect::new(x, y, 32, 28), Act::Brush(b)));
            x += 34;
        }
        let mut x = self.w - EDGE;
        for a in [Act::Save, Act::Undo, Act::Clear, Act::Eraser] {
            let w = jui::text_width(words(a), 1) + 16;
            x -= w;
            v.push((Rect::new(x, y, w, 28), a));
            x -= 6;
        }
        v
    }

    fn act(&mut self, a: Act) {
        match a {
            Act::Colour(c) => self.colour = c,
            Act::Brush(b) => self.brush = b,
            Act::Eraser => self.colour = PAPER,
            Act::Clear => {
                self.before();
                self.sheet.fill(PAPER);
            }
            Act::Undo => {
                if let Some((old, w)) = self.undo.pop_back() {
                    self.sheet.fill(PAPER);
                    self.lay(&old, w);
                    self.changed = true;
                }
            }
            Act::Save => self.save(),
        }
    }

    /// The sheet is about to change.
    fn before(&mut self) {
        if self.undo.len() >= UNDO_MAX {
            self.undo.pop_front();
        }
        self.undo.push_back((self.sheet.clone(), self.sw));
        self.changed = true;
    }

    /// An older sheet, `w` wide and not larger than this one, on it.
    fn lay(&mut self, old: &[u32], w: i32) {
        if w > 0 {
            for (to, from) in self.sheet.chunks_exact_mut(self.sw as usize).zip(old.chunks_exact(w as usize)) {
                to[..from.len()].copy_from_slice(from);
            }
        }
    }

    /// The sheet as a PNG file.
    fn png(&self) -> Option<Vec<u8>> {
        let (w, h) = (self.sw as usize, self.sh as usize);
        let mut out = alloc::vec![0; png::size_max(w, h)];
        let n = png::write(&self.sheet, w, &mut alloc::vec![0; png::write_scratch(w, h)], &mut out).ok()?;
        out.truncate(n);
        Some(out)
    }

    /// The window goes.
    fn keep(&mut self) {
        if !self.changed {
            return;
        }
        let _ = jrt::sys::make_folder(KEPT_IN);
        // Another window's may be there still: then this one is saved.
        if jrt::sys::file_size(KEPT).is_some() || !self.png().is_some_and(|b| jrt::sys::write_file(KEPT, &b)) {
            self.save();
        }
    }

    fn take_back(&mut self) {
        let mut b = Vec::new();
        if jrt::sys::read_file(KEPT, &mut b) && self.put(&b).is_ok() {
            self.changed = jrt::sys::delete(KEPT).is_ok();
        }
    }

    fn save(&mut self) {
        let _ = jrt::sys::make_folder(PICTURES);
        if self.file.is_empty() {
            let name = lang::t!("drawing");
            let all = (1..).map(|n| if n == 1 { format!("{PICTURES}/{name}.png") } else { format!("{PICTURES}/{name} {n}.png") });
            self.file = all.into_iter().find(|p| jrt::sys::file_size(p).is_none()).unwrap_or_default();
        }
        let done = self.png().is_some_and(|b| jrt::sys::write_file(&self.file, &b));
        let name = self.file.rsplit('/').next().unwrap_or("");
        if done {
            self.changed = false;
            say(lang::t!("saved"), &lang::text!("{}: in the pictures", name));
        } else {
            say(name, lang::t!("the drawing was not saved"));
            self.file.clear();
        }
    }

    /// A round dot at a point of the sheet.
    fn dot(&mut self, x: i32, y: i32) {
        let b = self.brush;
        for dy in 0..b {
            for dx in 0..b {
                // From the middle, in half pixels.
                let (hx, hy) = (2 * dx + 1 - b, 2 * dy + 1 - b);
                let (px, py) = (x + dx - b / 2, y + dy - b / 2);
                if hx * hx + hy * hy <= b * b && (0..self.sw).contains(&px) && (0..self.sh).contains(&py) {
                    self.sheet[(py * self.sw + px) as usize] = self.colour;
                }
            }
        }
    }

    /// The picture of a file, in the middle of what shows of the sheet and as
    /// large as it, or as it is if smaller.
    /// shortcut: how a camera was held is not looked at (`view` does).
    fn put(&mut self, file: &[u8]) -> Result<(), &'static str> {
        let p = self.paper();
        let i = image::info_filling(file, p.w.max(1) as u32, p.h.max(1) as u32).map_err(|e| e.message())?;
        let (iw, ih) = (i.w as i64, i.h as i64);
        if (iw * ih * 4) as u64 + i.scratch as u64 + file.len() as u64 > MEMORY_MAX {
            return Err(image::Error::TooBig.message());
        }
        let mut px = alloc::vec![0; (iw * ih) as usize];
        image::decode(file, &i, &mut alloc::vec![0; i.scratch], &mut px).map_err(|e| e.message())?;
        let (pw, ph) = (p.w as i64, p.h as i64);
        let (w, h) = if iw <= pw && ih <= ph { (iw, ih) } else if iw * ph > ih * pw { (pw, (ih * pw / iw).max(1)) } else { ((iw * ph / ih).max(1), ph) };
        let (x0, y0) = ((pw - w) / 2, (ph - h) / 2);
        for y in 0..h {
            let ys = image::span(y as usize, h as usize, ih as usize, 0);
            for x in 0..w {
                let xs = image::span(x as usize, w as usize, iw as usize, 0);
                self.sheet[((y0 + y) * self.sw as i64 + x0 + x) as usize] = image::average_over(&px, iw as usize, xs, ys, PAPER) & 0xFF_FFFF;
            }
        }
        Ok(())
    }

    fn open(&mut self, path: &str) {
        let mut b = Vec::new();
        self.before();
        let done = if jrt::sys::read_file(path, &mut b) { self.put(&b) } else { Err(lang::key!("the file could not be read")) };
        if let Err(why) = done {
            say(path.rsplit('/').next().unwrap_or(""), lang::tr(why));
        }
    }

    /// Dots from the last point to this one, a pixel apart.
    fn line(&mut self, (x, y): (i32, i32)) {
        let (lx, ly) = self.last.replace((x, y)).unwrap_or((x, y));
        let (dx, dy) = (x - lx, y - ly);
        let n = dx.abs().max(dy.abs());
        self.dot(x, y);
        for i in 0..n {
            self.dot(lx + dx * i / n, ly + dy * i / n);
        }
    }
}

impl jui::App for Paint {
    fn event(&mut self, e: Event) -> Next {
        const UNDO: u32 = key::ctrl('z');
        const SAVE: u32 = key::ctrl('s');
        let paper = self.paper();
        match e {
            Event::Key(k) if k == 'q' as u32 => {
                self.keep();
                return Next::Quit;
            }
            Event::Close => self.keep(),
            Event::Key(UNDO) => self.act(Act::Undo),
            Event::Key(SAVE) => self.act(Act::Save),
            Event::Key(k) => match char::from_u32(k) {
                Some('1') => self.act(Act::Colour(0)),
                Some('2') => self.act(Act::Colour(RED)),
                Some('3') => self.act(Act::Eraser),
                Some('c') => self.act(Act::Clear),
                _ => return Next::Same,
            },
            Event::Click { x, y } => {
                self.last = None;
                if let Some((_, a)) = self.parts().into_iter().find(|(r, _)| r.contains(x, y)) {
                    self.act(a);
                } else if paper.contains(x, y) {
                    self.before();
                    self.line((x - paper.x, y - paper.y));
                } else {
                    return Next::Same;
                }
            }
            // Only one that began on the sheet.
            Event::Drag { x, y } if self.last.is_some() => self.line((x - paper.x, y - paper.y)),
            Event::Release { .. } => {
                self.last = None;
                return Next::Same;
            }
            _ => return Next::Same,
        }
        Next::Redraw
    }

    fn dropped(&mut self, path: String, _: i32, _: i32) -> Next {
        self.open(&path);
        Next::Redraw
    }

    fn resize(&mut self, w: i32, h: i32) {
        (self.w, self.h) = (w, h);
        let p = self.paper();
        let (sw, sh) = (p.w.max(self.sw), p.h.max(self.sh));
        if (sw, sh) != (self.sw, self.sh) {
            let old = (core::mem::replace(&mut self.sheet, alloc::vec![PAPER; (sw * sh) as usize]), self.sw);
            (self.sw, self.sh) = (sw, sh);
            self.lay(&old.0, old.1);
        }
        self.last = None;
    }

    fn draw(&mut self, c: &mut Canvas) {
        let r = self.paper();
        if ui::glass() {
            c.fill(c.bounds(), ui::CLEAR);
            let bar = Rect::new(0, 0, self.w, BAR);
            ui::side(c, bar);
            ui::rule(c, Rect::new(0, BAR - 1, self.w, 1));
            for (r, a) in self.parts() {
                let ring = |c: &mut Canvas, d: i32, col, a| ui::round(c, Rect::new(r.x + (r.w - d) / 2, r.y + (r.h - d) / 2, d, d), d / 2, col, a);
                match a {
                    Act::Colour(col) => {
                        ring(c, 26, 0xffffff, if col == self.colour { 255 } else { 50 });
                        ring(c, if col == self.colour { 20 } else { 24 }, col, 255);
                    }
                    Act::Brush(b) => {
                        if b == self.brush {
                            ui::round(c, r, 7, 0xffffff, 60);
                        }
                        // The largest are shown smaller than they are.
                        ring(c, 4 + b * 14 / BRUSHES[3], ui::mac::TEXT, 255);
                    }
                    _ => {
                        let look = match a {
                            Act::Undo if self.undo.is_empty() => Button::Off,
                            Act::Eraser if self.colour == PAPER => Button::Main,
                            Act::Save if self.changed => Button::Main,
                            _ => Button::Plain,
                        };
                        button(c, r, words(a), look, self.accent);
                    }
                }
            }
        }
        for y in 0..r.h {
            let row = &self.sheet[(y * self.sw) as usize..][..r.w as usize];
            let at = ((r.y + y) * self.w + r.x) as usize;
            if !ui::glass() || (R..r.h - R).contains(&y) {
                c.px[at..at + row.len()].copy_from_slice(row);
                continue;
            }
            for (x, &px) in row.iter().enumerate() {
                c.fill_alpha(Rect::new(r.x + x as i32, r.y + y, 1, 1), px, ui::mac::cover(x as i32, y, r.w, r.h, R));
            }
        }
    }
}

#[cfg_attr(test, allow(dead_code))]
fn main(args: &str) -> i64 {
    let (w, h) = if jui::styled() { (860, 580) } else { (320, 240) };
    jui::run("paint", w, h, |w, h, accent| {
        let mut p = Paint::new(w, h, accent);
        if let Some(path) = jrt::sys::full_path(args.trim()).filter(|_| !args.trim().is_empty()) {
            p.open(&path);
            // It is in its file.
            p.changed = false;
        } else {
            p.take_back();
        }
        p
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use jui::App;

    fn seen(p: &mut Paint, x: i32, y: i32) -> u32 {
        let (w, h) = (p.w, p.h);
        let mut px = vec![0; (w * h) as usize];
        p.draw(&mut Canvas::new(&mut px, w, h));
        px[(y * w + x) as usize]
    }

    #[test]
    fn draws_and_clears() {
        // One test: the look is one for the whole program.
        let mut p = Paint::new(320, 240, 0x48b4dc);
        p.event(Event::Click { x: 100, y: 100 });
        p.event(Event::Drag { x: 140, y: 120 });
        assert_eq!((seen(&mut p, 120, 110), seen(&mut p, 120, 130)), (0, PAPER));
        // Past the edges, and from off the sheet.
        p.event(Event::Drag { x: -500, y: 9000 });
        p.event(Event::Release { x: 0, y: 0 });
        assert_eq!(p.event(Event::Drag { x: 5, y: 5 }), Next::Same);
        p.resize(200, 100);
        p.resize(400, 300);
        assert_eq!((seen(&mut p, 120, 110), seen(&mut p, 390, 290)), (0, PAPER), "what was hidden is back");
        p.event(Event::Key('c' as u32));
        assert_eq!(seen(&mut p, 120, 110), PAPER);
        let undo = Event::Key(key::ctrl('z'));
        p.event(undo);
        assert_eq!(seen(&mut p, 120, 110), 0, "clear is undone");
        // Saved, it is the same picture; it is undone at its older size.
        let file = p.png().unwrap();
        let mut q = Paint::new(400, 300, 0);
        assert_eq!(q.put(&file), Ok(()));
        assert!(q.sheet == p.sheet);
        for _ in 0..2 {
            p.event(undo);
        }
        assert!(p.sheet.iter().all(|&c| c == PAPER));
        // (What is not saved is written, and there is no arcane here.)
        assert!(core::mem::take(&mut p.changed));
        assert_eq!(p.event(Event::Key('q' as u32)), Next::Quit);

        // A picture: 2 x 1, red and green, where the middle of the sheet is.
        let mut bmp = b"BM\x3e\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0\x02\0\0\0\x01\0\0\0\x01\0\x18\0".to_vec();
        bmp.resize(54, 0);
        bmp.extend([0, 0, 255, 0, 255, 0, 0, 0]);
        let mut p = Paint::new(320, 240, 0);
        assert_eq!(p.put(&bmp), Ok(()));
        assert_eq!([158, 159, 160, 161].map(|x| seen(&mut p, x, 119)), [PAPER, 0xff0000, 0x00ff00, PAPER]);
        assert!(p.put(b"no picture").is_err());

        ui::set_glass(true);
        for (w, h) in [(860, 580), (120, 16), (1278, 735)] {
            let mut p = Paint::new(w, h, 0x48b4dc);
            seen(&mut p, 0, 0);
            if w < 860 {
                continue;
            }
            for l in 0..4 {
                lang::set(l);
                let parts = p.parts();
                assert!(parts.iter().enumerate().all(|(i, a)| parts[..i].iter().all(|b| a.0.intersect(b.0).is_empty())), "{l}");
            }
            lang::set(0);
            let press = |p: &mut Paint, a: Act| {
                let r = p.parts().into_iter().find(|b| b.1 == a).unwrap().0;
                p.event(Event::Click { x: r.x + 3, y: r.y + 3 });
                p.event(Event::Drag { x: 400, y: 300 });
            };
            press(&mut p, Act::Brush(34));
            press(&mut p, Act::Colour(RED));
            assert_eq!(seen(&mut p, 400, 300), PAPER, "a drag from the bar does not draw");
            p.event(Event::Click { x: 400, y: 300 });
            assert_eq!((seen(&mut p, 412, 300), seen(&mut p, 420, 300)), (RED, PAPER));
            press(&mut p, Act::Clear);
            assert_eq!((seen(&mut p, 412, 300), seen(&mut p, 2, 200)), (PAPER, ui::CLEAR));
        }
    }
}
