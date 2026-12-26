//! camera: what the USB camera sees, and photos of it in
//! /arcane/home/pictures.
//!
//! Tests run on the host:
//! `cd apps && cargo test -p camera --target x86_64-unknown-linux-gnu`
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use jinxed::clock::DateTime;
use jinxed::image;
use jinxed::usb::video::Kind;
use jrt::sys::{self, NoCamera, Value};
use jui::{button, key, look, ui, Button, Canvas, Event, Next, Rect};
use lang::{t, text};

#[cfg(not(test))]
jrt::entry!(main);

const PICTURES: &str = "/arcane/home/pictures";
const BAR: i32 = 40;
/// How often a camera that is not there, or not allowed yet, is tried again.
const TRY_MS: u64 = 500;

struct Camera {
    w: i32,
    h: i32,
    accent: u32,
    /// How the pixels come, their room, and the size.
    open: Result<(Kind, Value, usize, usize), NoCamera>,
    /// The picture, once there is one.
    px: Vec<u32>,
    scratch: Vec<u8>,
    next_try: u64,
    /// What became of the last photo.
    said: String,
}

impl Camera {
    fn new(w: i32, h: i32, accent: u32) -> Camera {
        Camera { w, h, accent, open: Err(NoCamera::Asked), px: Vec::new(), scratch: Vec::new(), next_try: 0, said: String::new() }
    }

    fn shutter(&self) -> (Rect, Button) {
        let w = (ui::width(t!("take a photo")) + 24).max(120);
        (Rect::new(self.w - w - 10, self.h - BAR + 7, w, 26), if self.px.is_empty() { Button::Off } else { Button::Main })
    }

    fn words(&self) -> &'static str {
        match &self.open {
            Ok(_) => t!("waiting for the camera"),
            Err(NoCamera::None) => t!("no camera is plugged in"),
            Err(NoCamera::Busy) => t!("another program is using the camera"),
            Err(NoCamera::Asked) => t!("arcane asks you whether this window may see"),
            Err(NoCamera::No) => t!("the camera is not allowed here"),
        }
    }

    fn photo(&mut self) -> Next {
        let Ok((_, _, w, h)) = self.open else { return Next::Same };
        if self.px.is_empty() {
            return Next::Same;
        }
        let mut file = alloc::vec![0; image::png::size_max(w, h)];
        let mut scratch = alloc::vec![0; image::png::write_scratch(w, h)];
        // Refused when it is there already.
        let _ = sys::make_folder(PICTURES);
        let name = (1..).map(|n| name(&DateTime::from_unix(sys::date()), n)).find(|n| sys::file_size(&format!("{PICTURES}/{n}")).is_none()).unwrap_or_default();
        let done = image::png::write(&self.px, w, &mut scratch, &mut file).is_ok_and(|n| sys::write_file(&format!("{PICTURES}/{name}"), &file[..n]));
        self.said = if done { text!("saved: {}", name) } else { t!("the photo could not be saved").into() };
        Next::Redraw
    }
}

/// The `n`th photo's name of that second.
fn name(at: &DateTime, n: u32) -> String {
    let more = if n > 1 { format!(" {n}") } else { String::new() };
    let date = at.date();
    format!("photo {} {:02}.{:02}.{:02}{more}.png", core::str::from_utf8(&date).unwrap_or(""), at.hour, at.minute, at.second)
}

/// The pixels of a picture `b` of the camera; false if it is damaged.
fn pixels(kind: Kind, b: &[u8], w: usize, h: usize, scratch: &mut Vec<u8>, px: &mut Vec<u32>) -> bool {
    if kind == Kind::Jpeg {
        let Ok(i) = image::info(b).map(|i| (i.w as usize == w && i.h as usize == h).then_some(i)) else { return false };
        let Some(i) = i else { return false };
        px.resize(w * h, 0);
        scratch.resize(i.scratch, 0);
        return image::decode(b, &i, scratch, px).is_ok();
    }
    if b.len() < w * h * if kind == Kind::Yuy2 { 4 } else { 3 } / 2 {
        return false;
    }
    px.clear();
    px.extend((0..w * h).map(|i| {
        let (x, y) = (i % w, i / w);
        let (light, u) = match kind {
            Kind::Yuy2 => (b[2 * i], (i & !1) * 2 + 1),
            _ => (b[i], w * h + y / 2 * w + (x & !1)),
        };
        let v = if kind == Kind::Yuy2 { u + 2 } else { u + 1 };
        rgb(light, b[u], b[v])
    }));
    true
}

/// BT.601's colours, as cameras have them: 16 to 235.
fn rgb(y: u8, u: u8, v: u8) -> u32 {
    let (y, u, v) = (298 * (y as i32 - 16) + 128, u as i32 - 128, v as i32 - 128);
    let c = |n: i32| (n >> 8).clamp(0, 255) as u32;
    c(y + 409 * v) << 16 | c(y - 100 * u - 208 * v) << 8 | c(y + 516 * u)
}

impl jui::App for Camera {
    fn event(&mut self, e: Event) -> Next {
        match e {
            Event::Key(key::ESCAPE) => Next::Quit,
            Event::Key(k) if k == ' ' as u32 || k == key::ENTER => self.photo(),
            Event::Click { x, y } if self.shutter().0.contains(x, y) => self.photo(),
            _ => Next::Same,
        }
    }

    fn tick(&mut self) -> Next {
        let now = sys::time_ms();
        if let Ok((kind, buf, w, h)) = &mut self.open {
            return match sys::camera_picture(buf) {
                Some(0) => Next::Same,
                Some(n) if pixels(*kind, &buf.bytes_mut()[..n], *w, *h, &mut self.scratch, &mut self.px) => Next::Redraw,
                Some(_) => Next::Same,
                None => {
                    sys::close_camera();
                    (self.open, self.next_try) = (Err(NoCamera::None), now);
                    self.px.clear();
                    Next::Redraw
                }
            };
        }
        if now < self.next_try || matches!(self.open, Err(NoCamera::No)) {
            return Next::Same;
        }
        self.next_try = now + TRY_MS;
        let was = self.words();
        self.open = sys::open_camera(1280, 720).and_then(|(kind, w, h)| {
            let kind = [Kind::Yuy2, Kind::Nv12, Kind::Jpeg].into_iter().find(|k| *k as u8 == kind).ok_or(NoCamera::None)?;
            Ok((kind, Value::zeroed(2 * w as usize * h as usize), w as usize, h as usize))
        });
        if was == self.words() { Next::Same } else { Next::Redraw }
    }

    fn resize(&mut self, w: i32, h: i32) {
        (self.w, self.h) = (w, h);
    }

    fn draw(&mut self, c: &mut Canvas) {
        let glass = ui::glass();
        c.fill(c.bounds(), if glass { ui::CLEAR } else { look::BLACK });
        let area = (self.w.max(1) as usize, (self.h - BAR).max(1) as usize);
        match self.open {
            Ok((_, _, w, h)) if !self.px.is_empty() => {
                // As large as it fits; nothing of glass shows through.
                let (dw, dh) = if area.0 * h <= area.1 * w { (area.0, area.0 * h / w) } else { (area.1 * w / h, area.1) };
                let (x0, y0) = ((area.0 - dw) / 2, (area.1 - dh) / 2);
                for y in 0..dh {
                    let row = &self.px[y * h / dh * w..][..w];
                    for x in 0..dw {
                        c.fill(Rect::new((x0 + x) as i32, (y0 + y) as i32, 1, 1), row[x * w / dw] & 0xFF_FFFF);
                    }
                }
            }
            _ => {
                let s = self.words();
                ui::words(c, (self.w - ui::width(s)).max(0) / 2, area.1 as i32 / 2 - 8, s, look::DIM);
            }
        }
        let bar = Rect::new(0, self.h - BAR, self.w, BAR);
        if glass {
            ui::side(c, bar);
            ui::rule(c, Rect::new(0, bar.y, self.w, 1));
        } else {
            c.fill(bar, look::PANEL);
            c.line_h(0, bar.y, self.w, look::DARK_LINE);
        }
        let (r, kind) = self.shutter();
        ui::text(c, 14, bar.y + 13, &ui::fit(&self.said, r.x - 28), look::TEXT);
        button(c, r, t!("take a photo"), kind, self.accent);
    }
}

#[cfg_attr(test, allow(dead_code))]
fn main(_: &str) -> i64 {
    jui::run("camera", 960, 580, Camera::new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jui::App;

    #[test]
    fn each_kind_of_pixels_gives_its_colours() {
        // Red, then blue, 2 x 2 each; what is short is refused.
        let (red, blue) = ([81u8, 90, 240], [41u8, 240, 110]);
        let near = |px: u32, to: u32| (0..3).all(|i| (px >> (8 * i) & 255).abs_diff(to >> (8 * i) & 255) < 4);
        let pair = |c: [u8; 3]| [c[0], c[1], c[0], c[2]];
        let yuy2 = [pair(red), pair(blue), pair(red), pair(blue)].concat();
        let nv12 = [[red[0], red[0], blue[0], blue[0]].repeat(2), [red[1], red[2], blue[1], blue[2]].to_vec()].concat();
        for (kind, b) in [(Kind::Yuy2, yuy2), (Kind::Nv12, nv12)] {
            let (mut s, mut px) = (Vec::new(), Vec::new());
            assert!(pixels(kind, &b, 4, 2, &mut s, &mut px));
            assert!(px.len() == 8 && [0, 1, 4, 5].iter().all(|i| near(px[*i], 0xFF0000)) && [2, 3, 6, 7].iter().all(|i| near(px[*i], 0x0000FF)), "{px:x?}");
            assert!(!pixels(kind, &b[1..], 4, 2, &mut s, &mut px));
        }
        assert!(!pixels(Kind::Jpeg, b"nothing", 4, 2, &mut Vec::new(), &mut Vec::new()));
        assert_eq!((rgb(16, 128, 128), rgb(255, 128, 128)), (0, 0xFFFFFF));
    }

    #[test]
    fn photos_of_one_second_have_their_own_names() {
        let at = DateTime::from_unix(1_798_207_385);
        assert_eq!(name(&at, 1), "photo 2026-12-25 14.03.05.png");
        assert_eq!(name(&at, 2), "photo 2026-12-25 14.03.05 2.png");
    }

    #[test]
    fn it_draws_at_any_size_and_the_words_fit() {
        for l in 0..4 {
            lang::set(l);
            for (w, h) in [(960, 580), (320, 200), (100, 45)] {
                let mut a = Camera::new(w, h, look::JINX);
                for open in [Err(NoCamera::None), Err(NoCamera::Busy), Err(NoCamera::Asked), Err(NoCamera::No), Ok((Kind::Yuy2, Value::zeroed(16), 4, 2))] {
                    a.open = open;
                    assert!(w < 900 || ui::width(a.words()) < w);
                    a.draw(&mut Canvas::new(&mut vec![0; (w * h) as usize], w, h));
                }
                a.px = vec![0xFF0000; 8];
                let mut px = vec![0; (w * h) as usize];
                a.draw(&mut Canvas::new(&mut px, w, h));
                assert_eq!(px[((h - BAR) / 2 * w + w / 2) as usize] & 0xFFFFFF, 0xFF0000);
            }
        }
    }
}
