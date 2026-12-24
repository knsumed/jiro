//! tabi on arcane: the window, the network and the disk for the engine in
//! the `tabi` crate (`tabi::app::Browser`).
//!
//! - `run tabi`: the start page.
//! - `run tabi ADDRESS`: opens ADDRESS (an http address becomes https).
//!
//! tabi only ever opens TLS connections: `fetch` has no plain mode.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use jrt::println;
use jrt::window::{self, Event, Pixels};
use tabi::app::{chrome, Action, Browser, FetchError, Host};
use tabi::http::{MAX_BODY, MAX_HEADER};
use tabi::url::Url;

jrt::entry!(main);

/// The accent when appearance.txt names none (jinxed's own).
const JINX: u32 = 0x48b4dc;

/// arcane as tabi's engine sees it.
struct Arcane {
    px: Pixels,
    accent: u32,
}

impl Host for Arcane {
    fn fetch(&mut self, url: &Url, request: &[u8]) -> Result<Vec<u8>, FetchError> {
        let fail = |code: i64| FetchError { code, text: String::from(jrt::net::error_text(code)) };
        // TLS, always: jinxed checks the certificate for this host.
        let conn = jrt::net::connect(&url.host, url.port, true).map_err(fail)?;
        conn.send(request).map_err(fail)?;
        let limit = MAX_BODY + MAX_HEADER;
        let mut out = Vec::new();
        let mut buf = alloc::vec![0u8; 32 << 10];
        loop {
            match conn.receive(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if out.len() + n > limit {
                        // Too big: give what came; the engine says so.
                        out.extend_from_slice(&buf[..limit - out.len()]);
                        break;
                    }
                    out.extend_from_slice(&buf[..n]);
                }
                // The connection ended with no proper TLS end (someone may
                // have cut it): what came counts only if its own framing
                // says it is whole.
                Err(code) => {
                    if tabi::http::framed(&out) {
                        break;
                    }
                    return Err(fail(code));
                }
            }
        }
        Ok(out)
    }

    fn read(&mut self, path: &str) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        if jrt::sys::read_file(path, &mut out) { Some(out) } else { None }
    }

    fn write(&mut self, path: &str, data: &[u8]) -> bool {
        jrt::sys::write_file(path, data)
    }

    fn exists(&mut self, path: &str) -> bool {
        jrt::sys::file_size(path).is_some()
    }

    fn list(&mut self, folder: &str) -> Vec<String> {
        // Every file below `folder`, folders first in, at most 2000 files
        // and 8 folders deep.
        let mut out = Vec::new();
        let mut todo = alloc::vec![(String::from(folder.trim_end_matches('/')), 0)];
        while let Some((dir, depth)) = todo.pop() {
            for name in jrt::sys::list(&dir).unwrap_or_default() {
                if let Some(sub) = name.strip_suffix('/') {
                    if depth < 8 {
                        todo.push((alloc::format!("{}/{}", dir, sub), depth + 1));
                    }
                } else if out.len() < 2000 {
                    out.push(alloc::format!("{}/{}", dir, name));
                }
            }
        }
        out
    }

    fn copy(&mut self, text: &str) {
        jrt::sys::clip_set(text);
    }

    fn pasted(&mut self) -> String {
        jrt::sys::clip_get().unwrap_or_default()
    }

    fn log(&mut self, line: &str) {
        println!("{}", line);
    }

    fn now(&mut self) -> u64 {
        jrt::sys::time_ms()
    }

    fn status(&mut self, text: &str) {
        let (w, h) = (self.px.width() as i32, self.px.height() as i32);
        chrome::draw_status(self.px.px(), w, h, text, self.accent);
        window::draw(&self.px);
    }
}

/// The accent from /arcane/system/appearance.txt (`accent rrggbb`).
fn accent() -> u32 {
    let mut b = Vec::new();
    if !jrt::sys::read_file("/arcane/system/appearance.txt", &mut b) {
        return JINX;
    }
    let text = String::from_utf8_lossy(&b);
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("accent "))
        .filter_map(|v| {
            let v = v.trim();
            if v.len() == 6 { u32::from_str_radix(v, 16).ok() } else { None }
        })
        .last()
        .unwrap_or(JINX)
}

/// Does the desktop have the glass look? Then tabi has it too.
fn glass() -> bool {
    let mut b = Vec::new();
    jrt::sys::read_file("/arcane/system/appearance.txt", &mut b);
    tabi::glass::set_glass(tabi::glass::glass_in(&b));
    tabi::glass::glass()
}

fn main(args: &str) -> i64 {
    if !window::open(1200, 720, "tabi") {
        println!("{}", lang::t!("tabi: needs the desktop"));
        return 1;
    }
    window::sizable();
    if glass() {
        window::clear();
    }
    let mut host = Arcane { px: Pixels::for_window(), accent: accent() };
    let (w, h) = (host.px.width() as i32, host.px.height() as i32);
    let mut b = Browser::new(w, h, host.accent);
    chrome::draw(&b, host.px.px());
    window::draw(&host.px);
    b.load_state(&mut host);
    let first = args.trim();
    if first.is_empty() {
        b.open(&mut host, "about:start", false);
    } else {
        b.go(&mut host, first);
    }
    chrome::draw(&b, host.px.px());
    window::draw(&host.px);
    let mut spoken = lang::current();
    loop {
        let mut redraw = false;
        loop {
            let a = match window::event() {
                Event::None => break,
                Event::Close => return 0,
                Event::Key(k) => b.key(&mut host, k),
                Event::Click { x, y } => b.click(&mut host, x, y),
                Event::Wheel(n) => b.wheel(n),
                Event::Size { w, h } if window::resize(w, h) => {
                    host.px = Pixels::new(w, h);
                    b.resize(w as i32, h as i32);
                    Action::Redraw
                }
                _ => Action::Nothing,
            };
            match a {
                Action::Quit => return 0,
                Action::Redraw => redraw = true,
                Action::Nothing => {}
            }
        }
        // tabi's own pages are said in the language there was.
        if spoken != lang::current() {
            spoken = lang::current();
            if b.doc().is_some_and(|d| d.address.starts_with("about:")) {
                b.reload(&mut host);
            }
        }
        let more = b.tick(&mut host) == Action::Redraw;
        if redraw || more {
            chrome::draw(&b, host.px.px());
            window::draw(&host.px);
        }
        if !more {
            jrt::sys::sleep(10);
        }
    }
}
