//! view: arcane's picture viewer, for every kind `jinxed::image` knows;
//! GIF and WebP pictures that move do.
//!
//! - `run view FILE`: shows FILE; the arrows go to the other pictures of its
//!   folder.
//! - `run view`: the pictures of /arcane/home/pictures.
//!
//! Tests run on the host:
//! `cd apps && cargo test -p view --target x86_64-unknown-linux-gnu`
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use lang::{t, text};

use jui::{button, key, look, ui, Button, Canvas, Event, Next, Rect};
use jinxed::image;

mod exif;

#[cfg(not(test))]
jrt::entry!(main);

const PICTURES: &str = "/arcane/home/pictures";
/// The most one picture may take: what a program's heap holds, less the
/// window's own and the file read twice.
const MEMORY_MAX: u64 = 200 << 20;
/// In percent.
const ZOOM_MAX: i32 = 800;
const ZOOM_MIN: i32 = 5;

struct Picture {
    px: Vec<u32>,
    w: u32,
    h: u32,
    /// Quarter turns to the right.
    turns: u8,
    moving: Option<Moving>,
}

/// What the next frames are made from.
struct Moving {
    file: Vec<u8>,
    info: image::Info,
    play: image::Play,
    scratch: Vec<u8>,
    /// When the next one comes.
    next: u64,
}

impl Picture {
    /// `w` x `h` is how big a drawing, which has no pixels, should be.
    fn decode(b: Vec<u8>, w: i32, h: i32, now: u64) -> Result<Picture, &'static str> {
        let i = image::info_filling(&b, w.max(1) as u32, h.max(1) as u32).map_err(|e| e.message())?;
        let need = i.w as u64 * i.h as u64 * 4 + i.scratch as u64 + 2 * b.len() as u64;
        if need > MEMORY_MAX {
            return Err(image::Error::TooBig.message());
        }
        let mut px = alloc::vec![0; i.w as usize * i.h as usize];
        let mut scratch = alloc::vec![0; i.scratch];
        let turns = exif::turns(&b);
        let moving = if i.moving {
            let mut m = Moving { file: b, info: i, play: image::Play::default(), scratch, next: 0 };
            m.step(&mut px, now).map_err(|e| e.message())?;
            Some(m)
        } else {
            image::decode(&b, &i, &mut scratch, &mut px).map_err(|e| e.message())?;
            None
        };
        Ok(Picture { px, w: i.w, h: i.h, turns, moving })
    }

    /// Makes the next frame if it is time; false if nothing changed.
    fn tick(&mut self, now: u64) -> bool {
        let Some(m) = self.moving.as_mut().filter(|m| now >= m.next) else { return false };
        // At its end, or at a damaged frame, the last one stays.
        let on = m.step(&mut self.px, now) == Ok(true);
        if !on {
            self.moving = None;
        }
        on
    }

    /// The size it is seen in.
    fn size(&self) -> (i32, i32) {
        let (w, h) = (self.w as i32, self.h as i32);
        if self.turns % 2 == 0 { (w, h) } else { (h, w) }
    }

    /// The average of the seen pixels `x0..x1`, `y0..y1`.
    fn colour(&self, (x0, x1): (usize, usize), (y0, y1): (usize, usize)) -> u32 {
        let (w, h) = (self.w as usize, self.h as usize);
        let ((x0, x1), (y0, y1)) = match self.turns {
            0 => ((x0, x1), (y0, y1)),
            1 => ((y0, y1), (h - x1, h - x0)),
            2 => ((w - x1, w - x0), (h - y1, h - y0)),
            _ => ((w - y1, w - y0), (x0, x1)),
        };
        image::average_over(&self.px, w, (x0, x1), (y0, y1), look::BLACK)
    }

    /// Draws it `w` x `h` big with its corner at `x`, `y`, inside `area`.
    fn draw(&self, c: &mut Canvas, area: Rect, r: Rect) {
        let (sw, sh) = self.size();
        let seen = r.intersect(area);
        for y in seen.y..seen.bottom() {
            let ys = image::span((y - r.y) as usize, r.h as usize, sh as usize, 0);
            for x in seen.x..seen.right() {
                let xs = image::span((x - r.x) as usize, r.w as usize, sw as usize, 0);
                c.fill(Rect::new(x, y, 1, 1), self.colour(xs, ys));
            }
        }
    }
}

impl Moving {
    fn step(&mut self, px: &mut [u32], now: u64) -> Result<bool, image::Error> {
        let ms = image::next(&self.file, &self.info, &mut self.play, &mut self.scratch, px)?;
        self.next = now + ms.unwrap_or(0) as u64;
        Ok(ms.is_some())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    Back,
    Next,
    Less,
    More,
    Fit,
    Turn,
}

/// Reads a file (the tests have their own).
type Read = fn(&str) -> Option<Vec<u8>>;

struct View {
    read: Read,
    /// Milliseconds since some moment.
    now: fn() -> u64,
    w: i32,
    h: i32,
    accent: u32,
    folder: String,
    names: Vec<String>,
    at: usize,
    /// None until it is read.
    shown: Option<Result<Picture, &'static str>>,
    /// In percent; None: as big as the window, or as it is if smaller.
    zoom: Option<i32>,
    /// The seen pixel in the middle of the window, in 1/1000 of the picture.
    middle: (i32, i32),
    held: Option<(i32, i32)>,
}

impl View {
    fn new(read: Read, now: fn() -> u64, path: &str, names: Vec<String>, w: i32, h: i32, accent: u32) -> View {
        let (folder, name) = path.rsplit_once('/').unwrap_or((".", path));
        let mut names: Vec<String> = names.into_iter().filter(|n| image::is_picture(n)).collect();
        // The one asked for, whatever its name ends with.
        if !name.is_empty() && !names.iter().any(|n| n == name) {
            names.push(String::from(name));
        }
        names.sort_by_cached_key(|n| n.to_lowercase());
        let at = names.iter().position(|n| n == name).unwrap_or(0);
        View { read, now, w, h, accent, folder: String::from(folder), names, at, shown: None, zoom: None, middle: (500, 500), held: None }
    }

    fn area(&self) -> Rect {
        Rect::new(0, 0, self.w, self.h - 40)
    }

    fn buttons(&self) -> Vec<(Rect, Act, &'static str, Button)> {
        let y = self.h - 34;
        let many = if self.names.len() > 1 { Button::Plain } else { Button::Off };
        let on = if matches!(self.shown, Some(Ok(_))) { Button::Plain } else { Button::Off };
        let mut b = Vec::from([(Rect::new(8, y, 30, 28), Act::Back, "<", many), (Rect::new(42, y, 30, 28), Act::Next, ">", many)]);
        let mut x = self.w - 8;
        for (a, label) in [(Act::Turn, t!("turn")), (Act::Fit, t!("fit")), (Act::More, "+"), (Act::Less, "-")] {
            let w = if label.len() == 1 { 30 } else { ui::width(label) + 24 };
            b.push((Rect::new(x - w, y, w, 28), a, label, on));
            x -= w + 4;
        }
        b
    }

    /// What stands where no picture is shown.
    fn words(&self) -> String {
        match &self.shown {
            _ if self.names.is_empty() => text!("no picture in {}", self.folder),
            None => String::from(t!("opening...")),
            Some(Err(e)) => text!("{}: {}", self.names[self.at], lang::tr(e)),
            Some(Ok(_)) => String::new(),
        }
    }

    /// The percent that shows all of the picture, never bigger than it is.
    fn fitting(&self, (w, h): (i32, i32)) -> i32 {
        let a = self.area();
        (a.w * 100 / w).min(a.h * 100 / h).clamp(1, 100)
    }

    /// Where the picture is drawn.
    fn place(&self, p: &Picture) -> Rect {
        let (a, (w, h)) = (self.area(), p.size());
        let (dw, dh) = match self.zoom {
            Some(z) => ((w as i64 * z as i64 / 100) as i32, (h as i64 * z as i64 / 100) as i32),
            None if w <= a.w && h <= a.h => (w, h),
            None if w as i64 * a.h as i64 > h as i64 * a.w as i64 => (a.w, (h as i64 * a.w as i64 / w as i64) as i32),
            None => ((w as i64 * a.h as i64 / h as i64) as i32, a.h),
        };
        let (dw, dh) = (dw.max(1), dh.max(1));
        // In the middle if it fits, else no gap at the edges.
        let at = |d: i32, room: i32, middle: i32| {
            if d <= room { (room - d) / 2 } else { (room / 2 - (d as i64 * middle as i64 / 1000) as i32).clamp(room - d, 0) }
        };
        Rect::new(at(dw, a.w, self.middle.0), at(dh, a.h, self.middle.1), dw, dh)
    }

    /// Moves what is seen by this many pixels.
    fn pan(&mut self, dx: i32, dy: i32) {
        let Some(Ok(p)) = &self.shown else { return };
        let (r, a) = (self.place(p), self.area());
        let to = |at: i32, d: i32, room: i32| if d <= room { 500 } else { ((room / 2 - at.clamp(room - d, 0)) as i64 * 1000 / d as i64) as i32 };
        self.middle = (to(r.x + dx, r.w, a.w), to(r.y + dy, r.h, a.h));
    }

    fn act(&mut self, a: Act) {
        let n = self.names.len().max(1);
        match a {
            Act::Back | Act::Next => {
                self.at = (self.at + if a == Act::Next { 1 } else { n - 1 }) % n;
                if n > 1 {
                    (self.shown, self.zoom, self.middle) = (None, None, (500, 500));
                }
            }
            Act::Fit => (self.zoom, self.middle) = (None, (500, 500)),
            Act::Less | Act::More => {
                if let Some(Ok(p)) = &self.shown {
                    let z = self.zoom.unwrap_or_else(|| self.fitting(p.size()));
                    let new = if a == Act::More { (z * 5 / 4).max(z + 1) } else { z * 4 / 5 };
                    // Not past the size it is without a stop there.
                    let new = if (z < 100 && new > 100) || (z > 100 && new < 100) { 100 } else { new };
                    self.zoom = Some(new.clamp(ZOOM_MIN, ZOOM_MAX));
                }
            }
            Act::Turn => {
                if let Some(Ok(p)) = &mut self.shown {
                    p.turns = (p.turns + 1) % 4;
                    self.middle = (500, 500);
                }
            }
        }
    }
}

const PRINT: u32 = key::ctrl('p');

impl jui::App for View {
    fn event(&mut self, e: Event) -> Next {
        let step = 80;
        match e {
            Event::Key(key::ESCAPE) => return Next::Quit,
            // The arrows move a picture bigger than the window.
            Event::Key(k @ (key::LEFT | key::RIGHT | key::UP | key::DOWN)) if self.zoom.is_some() => match k {
                key::LEFT => self.pan(step, 0),
                key::RIGHT => self.pan(-step, 0),
                key::UP => self.pan(0, step),
                _ => self.pan(0, -step),
            },
            Event::Key(key::LEFT | key::PAGE_UP | key::BACKSPACE) => self.act(Act::Back),
            Event::Key(key::RIGHT | key::PAGE_DOWN) => self.act(Act::Next),
            Event::Key(PRINT) => {
                if let Some(name) = self.names.get(self.at) {
                    jrt::sys::print_file(&alloc::format!("{}/{}", self.folder, name), false);
                }
                return Next::Same;
            }
            Event::Key(k) => match char::from_u32(k) {
                Some(' ') => self.act(Act::Next),
                Some('+' | '=') => self.act(Act::More),
                Some('-') => self.act(Act::Less),
                Some('0') => self.act(Act::Fit),
                Some('1') => self.zoom = Some(100),
                Some('r' | 't') => self.act(Act::Turn),
                _ => return Next::Same,
            },
            Event::Wheel(n) => self.act(if n < 0 { Act::More } else { Act::Less }),
            Event::Click { x, y } => match self.buttons().into_iter().find(|(r, ..)| r.contains(x, y)) {
                Some((_, a, _, look)) if look != Button::Off => self.act(a),
                Some(_) => return Next::Same,
                None => {
                    self.held = Some((x, y));
                    return Next::Same;
                }
            },
            Event::Drag { x, y } => {
                let Some((ox, oy)) = self.held.replace((x, y)) else { return Next::Same };
                self.pan(x - ox, y - oy);
            }
            Event::Release { .. } => {
                self.held = None;
                return Next::Same;
            }
            _ => return Next::Same,
        }
        Next::Redraw
    }

    /// Reads the picture once the window says it is coming, and moves it.
    fn tick(&mut self) -> Next {
        if let Some(Ok(p)) = &mut self.shown {
            return if p.tick((self.now)()) { Next::Redraw } else { Next::Same };
        }
        if self.shown.is_some() || self.names.is_empty() {
            return Next::Same;
        }
        let path = format!("{}/{}", self.folder, self.names[self.at]);
        let read = (self.read)(&path).ok_or(lang::key!("the file could not be read"));
        let a = self.area();
        self.shown = Some(read.and_then(|b| Picture::decode(b, a.w, a.h, (self.now)())));
        Next::Redraw
    }

    fn resize(&mut self, w: i32, h: i32) {
        (self.w, self.h) = (w, h);
    }

    fn draw(&mut self, c: &mut Canvas) {
        let glass = ui::glass();
        c.fill(c.bounds(), if glass { ui::CLEAR } else { look::BLACK });
        let a = self.area();
        let name = self.names.get(self.at).map_or("", |n| n.as_str());
        let right = match &self.shown {
            Some(Ok(p)) => {
                let r = self.place(p);
                p.draw(c, a, r);
                let (w, h) = p.size();
                format!("{w} x {h} · {}%", (r.w as i64 * 100 + w as i64 / 2) / w as i64)
            }
            _ => String::new(),
        };
        let middle = self.words();
        ui::words(c, (a.w - ui::width(&middle)).max(0) / 2, a.h / 2 - 8, &middle, look::DIM);
        let bar = Rect::new(0, a.h, self.w, 40);
        if glass {
            ui::side(c, bar);
            ui::rule(c, Rect::new(0, a.h, self.w, 1));
        } else {
            c.fill(bar, look::PANEL);
            c.line_h(0, a.h, self.w, look::DARK_LINE);
        }
        let buttons = self.buttons();
        let edge = buttons.last().map_or(self.w, |b| b.0.x) - 16 - ui::width(&right);
        ui::text(c, edge, a.h + 13, &right, if glass { ui::mac::DIM } else { look::GREY });
        let count = if self.names.len() > 1 { format!("  {}", text!("{} of {}", self.at + 1, self.names.len())) } else { String::new() };
        ui::text(c, 86, a.h + 13, &ui::fit(&format!("{name}{count}"), edge - 100), look::TEXT);
        for (r, _, label, kind) in buttons {
            button(c, r, label, kind, self.accent);
        }
    }
}

#[cfg_attr(test, allow(dead_code))]
fn main(args: &str) -> i64 {
    let path = match args.trim() {
        "" => format!("{PICTURES}/"),
        a => jrt::sys::full_path(a).unwrap_or_default(),
    };
    let names = jrt::sys::list(path.rsplit_once('/').map_or("", |p| p.0)).unwrap_or_default();
    let read = |p: &str| {
        let mut b = Vec::new();
        jrt::sys::read_file(p, &mut b).then_some(b)
    };
    jui::run("view", 1000, 680, |w, h, accent| View::new(read, jrt::sys::time_ms, &path, names, w, h, accent))
}

#[cfg(test)]
mod tests {
    use super::*;
    use jui::App;

    /// A 24-bit BMP, `w` x `h`: red left half, blue right half.
    fn bmp(w: u32, h: u32) -> Vec<u8> {
        let row = (w * 3).div_ceil(4) * 4;
        let mut b = Vec::from(*b"BM");
        for n in [54 + row * h, 0, 54, 40, w, h, 1 | 24 << 16, 0, row * h, 0, 0, 0, 0] {
            b.extend(n.to_le_bytes());
        }
        for _ in 0..h {
            let mut r: Vec<u8> = (0..w).flat_map(|x| if x < w / 2 { [0, 0, 255] } else { [255, 0, 0] }).collect();
            r.resize(row as usize, 0);
            b.extend(r);
        }
        b
    }

    /// 2 x 1: red and clear for 50 ms, then all blue for 70, once.
    fn gif() -> Vec<u8> {
        let mut b = Vec::from(*b"GIF89a\x02\0\x01\0\x91\0\0");
        b.extend([255, 0, 0, 0, 0, 255, 0, 0, 0, 0, 0, 0]);
        // Codes of 3 bits: clear, the two pixels, the end.
        for (ms, codes) in [(5, 4 | 2 << 6 | 5 << 9u32), (7, 4 | 1 << 3 | 1 << 6 | 5 << 9)] {
            b.extend([0x21, 0xF9, 4, 1, ms, 0, 2, 0, 0x2C, 0, 0, 0, 0, 2, 0, 1, 0, 0, 2, 2, codes as u8, (codes >> 8) as u8, 0]);
        }
        b.push(0x3B);
        b
    }

    fn read(p: &str) -> Option<Vec<u8>> {
        match p {
            "/p/big.bmp" => Some(bmp(4000, 1000)),
            "/p/a.PNG" => Some(b"nothing".to_vec()),
            "/p/small.bmp" => Some(bmp(4, 2)),
            "/p/moves.gif" => Some(gif()),
            "/p/draw.svg" => Some(b"<svg viewBox='0 0 2 1'><path d='M0 0h1v1H0z' fill='red'/></svg>".to_vec()),
            _ => None,
        }
    }

    std::thread_local!(static NOW: std::cell::Cell<u64> = const { std::cell::Cell::new(0) });

    fn now() -> u64 {
        NOW.get()
    }

    #[test]
    fn a_moving_picture_moves_and_ends() {
        let mut v = view("/p/moves.gif");
        let both = |v: &mut View| {
            let px = paint(v);
            (px[319 * 1000 + 499], px[319 * 1000 + 500])
        };
        assert_eq!(both(&mut v), (0xFF0000, look::BLACK));
        NOW.set(49);
        assert_eq!(v.tick(), Next::Same);
        NOW.set(50);
        assert_eq!(v.tick(), Next::Redraw);
        assert_eq!(both(&mut v), (0x0000FF, 0x0000FF));
        NOW.set(119);
        assert_eq!(v.tick(), Next::Same);
        NOW.set(120);
        assert_eq!((v.tick(), v.tick()), (Next::Same, Next::Same), "shown once, it stays");
        assert_eq!(both(&mut v), (0x0000FF, 0x0000FF));
    }

    #[test]
    fn a_drawing_is_as_big_as_the_window() {
        let mut v = view("/p/draw.svg");
        let px = paint(&mut v);
        // 2 to 1 in 1000 x 640: 1000 x 500, sharp in the middle.
        let at = |x: usize, y: usize| px[y * 1000 + x];
        assert_eq!((at(5, 75), at(498, 565), at(501, 320), at(5, 60)), (0xFF0000, 0xFF0000, look::BLACK, look::BLACK));
    }

    fn view(path: &str) -> View {
        let names = ["small.bmp", "notes.txt", "a.PNG", "big.bmp", "docs/"].map(String::from).to_vec();
        let mut v = View::new(read, now, path, names, 1000, 680, look::JINX);
        v.tick();
        v
    }

    fn paint(v: &mut View) -> Vec<u32> {
        let mut px = vec![1u32; (v.w * v.h) as usize];
        let (w, h) = (v.w, v.h);
        v.draw(&mut Canvas::new(&mut px, w, h));
        px
    }

    #[test]
    fn the_words_fit_in_every_language() {
        for l in 0..4 {
            lang::set(l);
            for (r, _, label, _) in view("/p/big.bmp").buttons() {
                assert!(ui::width(label) + 8 <= r.w, "{label:?}");
            }
        }
    }

    #[test]
    fn what_is_wrong_with_a_picture_is_in_the_language_in_use() {
        lang::set(1);
        assert_eq!(view("/p/a.PNG").words(), "a.PNG : ce n’est pas une image qu’arcane connaît");
        assert_eq!(view("/p/gone").words(), "gone : impossible de lire le fichier");
    }

    #[test]
    fn a_picture_fits_and_the_arrows_go_round() {
        let mut v = view("/p/big.bmp");
        assert_eq!(v.names, ["a.PNG", "big.bmp", "small.bmp"]);
        let px = paint(&mut v);
        // 4000 x 1000 in 1000 x 640: 250 high, in the middle.
        let at = |x: usize, y: usize| px[y * 1000 + x];
        assert_eq!((at(10, 194), at(10, 200), at(990, 440), at(990, 446)), (0, 0xFF0000, 0x0000FF, 0));
        v.event(Event::Key(key::LEFT));
        assert!(v.shown.is_none());
        paint(&mut v);
        v.tick();
        assert!(matches!(v.shown, Some(Err(_))));
        paint(&mut v);
        v.event(Event::Key(key::LEFT));
        v.tick();
        assert!(v.shown.as_ref().is_some_and(|s| s.as_ref().is_ok_and(|p| p.size() == (4, 2))));
        assert_eq!(paint(&mut v)[320 * 1000 + 499], 0xFF0000);
    }

    #[test]
    fn zoom_turn_and_move() {
        let mut v = view("/p/big.bmp");
        v.event(Event::Key('r' as u32));
        let place = |v: &View| v.shown.as_ref().unwrap().as_ref().map(|p| v.place(p)).unwrap();
        assert_eq!((place(&v).w, place(&v).h), (160, 640));
        let px = paint(&mut v);
        assert_eq!((px[5 * 1000 + 500], px[630 * 1000 + 500]), (0xFF0000, 0x0000FF), "left is up");
        for _ in 0..3 {
            v.event(Event::Key('r' as u32));
        }
        v.event(Event::Key('1' as u32));
        assert_eq!(place(&v), Rect::new(-1500, -180, 4000, 1000));
        v.event(Event::Click { x: 500, y: 300 });
        v.event(Event::Drag { x: 9000, y: 9000 });
        assert_eq!((place(&v).x, place(&v).y), (0, 0), "no gap at the edge");
        assert_eq!(paint(&mut v)[0], 0xFF0000);
        for _ in 0..60 {
            v.event(Event::Wheel(-1));
            paint(&mut v);
        }
        assert_eq!(v.zoom, Some(ZOOM_MAX));
        for _ in 0..60 {
            v.event(Event::Wheel(1));
            paint(&mut v);
        }
        assert_eq!(v.zoom, Some(ZOOM_MIN));
    }

    #[test]
    fn nothing_to_show() {
        let mut v = View::new(read, now, "/p/", Vec::new(), 1000, 680, 0);
        assert_eq!(v.tick(), Next::Same);
        for e in [Event::Key(key::RIGHT), Event::Key('+' as u32), Event::Wheel(1), Event::Drag { x: 1, y: 1 }] {
            v.event(e);
        }
        paint(&mut v);
        assert!(!view("/p/gone").names.is_empty());
    }
}
