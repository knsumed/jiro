//! rhello: the first Rust program on arcane, and the check that jrt works.
//!
//! - `run rhello`: a 320x200 window titled "hello rust" with a gradient; it
//!   prints each event it gets (`rhello: key 97`, `rhello: click 10 20`,
//!   `rhello: wheel 1`, ...) and ends on Close or `q`. A click leaves a
//!   white square where it was.
//! - `run rhello alloc`: takes and gives back 400 MiB, 1 MiB at a time
//!   (more than a program may take at once: memory must be used again).
//! - `run rhello https HOST PORT` (or `http`): GET / and the reply's size
//!   and first line.
//! - `run rhello guard`: tries what jinxed must refuse: arcane's own files, and
//!   the clipboard and starting programs with no window.
//! - `run rhello panic`: panics (the message, then exit code 101).
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use jrt::println;
use jrt::window::{self, Event, Pixels};

jrt::entry!(main);

fn main(args: &str) -> i64 {
    let mut words = args.split_ascii_whitespace();
    match words.next() {
        None => show(),
        Some("alloc") => alloc_check(),
        Some(how @ ("https" | "http")) => match (words.next(), words.next().and_then(|p| p.parse().ok())) {
            (Some(host), Some(port)) => get(host, port, how == "https"),
            _ => {
                println!("rhello: usage: rhello {} HOST PORT", how);
                1
            }
        },
        Some("guard") => guard(),
        Some("panic") => panic!("rhello: asked to panic"),
        Some(other) => {
            println!("rhello: what is {}? (alloc, https HOST PORT, guard, panic)", other);
            1
        }
    }
}

fn gradient(p: &mut Pixels) {
    let (w, h) = (p.width(), p.height());
    for y in 0..h {
        for x in 0..w {
            let r = x * 255 / w.max(1);
            let g = y * 255 / h.max(1);
            p.set(x as i32, y as i32, r << 16 | g << 8 | 0x40);
        }
    }
}

fn show() -> i64 {
    if !window::open(320, 200, "hello rust") {
        println!("rhello: needs the desktop");
        return 1;
    }
    let mut px = Pixels::for_window();
    println!("rhello: window {}x{}", px.width(), px.height());
    gradient(&mut px);
    window::draw(&px);
    loop {
        let mut changed = false;
        loop {
            match window::event() {
                Event::None => break,
                Event::Key(k) => {
                    println!("rhello: key {}", k);
                    if k == 'q' as u32 {
                        return 0;
                    }
                }
                Event::Click { x, y } => {
                    println!("rhello: click {} {}", x, y);
                    for dy in -3..=3 {
                        for dx in -3..=3 {
                            px.set(x + dx, y + dy, 0xffffff);
                        }
                    }
                    changed = true;
                }
                Event::Drag { x, y } => println!("rhello: drag {} {}", x, y),
                Event::Release { x, y } => println!("rhello: release {} {}", x, y),
                Event::Move { x, y } => println!("rhello: move {} {}", x, y),
                // It never says it is `sizable`, and plays nothing.
                Event::Size { .. } | Event::Media(_) | Event::Menu { .. } => {}
                // Before it is dropped, no one says what it is.
                Event::Over { x, y } => println!("rhello: over {} {} {:?}", x, y, jrt::sys::dropped()),
                Event::Drop { x, y } => println!("rhello: drop {} {} {:?} {:?}", x, y, jrt::sys::dropped(), jrt::sys::dropped()),
                Event::Wheel(n) => println!("rhello: wheel {}", n),
                Event::Close => {
                    println!("rhello: close");
                    return 0;
                }
            }
        }
        if changed {
            window::draw(&px);
        }
        jrt::sys::sleep(10);
    }
}

fn alloc_check() -> i64 {
    let mut total = 0usize;
    for i in 0..400usize {
        let mut v: Vec<u8> = Vec::with_capacity(1 << 20);
        v.resize(1 << 20, i as u8);
        // Small things in between, as a real program has.
        let mut s = String::new();
        for k in 0..100 {
            s.push(char::from(b'a' + (k % 26) as u8));
        }
        let words: Vec<String> = s.as_bytes().chunks(7).map(|c| String::from_utf8_lossy(c).into_owned()).collect();
        if v[12345] != i as u8 || v[(1 << 20) - 1] != i as u8 || words.len() != 15 {
            println!("rhello: alloc wrong at {}", i);
            return 1;
        }
        total += v.len();
    }
    let st = jrt::heap::stats();
    println!("rhello: {} MiB taken and given back, {} KiB from jinxed", total >> 20, st.from_jinxed >> 10);
    println!("rhello: alloc ok");
    0
}

fn guard() -> i64 {
    use jrt::sys;
    let theirs = "/arcane/system/version.txt";
    let mine = "/arcane/home/guard.txt";
    let refused = [
        ("delete", sys::delete(theirs).is_err()),
        ("delete home", sys::delete("/arcane/home").is_err()),
        ("rename", sys::rename(theirs, mine).is_err()),
        ("rename into", sys::append(mine, b"x").is_ok() && sys::rename(mine, "/arcane/system/programs/guard.jx").is_err()),
        ("folder", sys::make_folder("/arcane/system/../system/guard").is_err()),
        ("append", sys::append(theirs, b"x").is_err()),
        ("account", sys::read_at("/arcane/system/account.txt", 0, 16).is_none()),
        ("clip set", !sys::clip_set("x")),
        ("clip get", sys::clip_get().is_none()),
        ("launch", sys::launch("/arcane/system/programs/hello.jx", "").is_none()),
    ];
    let _ = sys::delete(mine);
    for (what, ok) in refused {
        if !ok {
            println!("rhello: guard: {} went through", what);
            return 1;
        }
    }
    println!("rhello: guard ok");
    0
}

fn get(host: &str, port: u16, tls: bool) -> i64 {
    let how = if tls { "https" } else { "http" };
    let conn = match jrt::net::connect(host, port, tls) {
        Ok(c) => c,
        Err(e) => {
            println!("rhello: {} error {}", how, jrt::net::error_text(e));
            return 1;
        }
    };
    let request = alloc::format!("GET / HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n", host);
    if let Err(e) = conn.send(request.as_bytes()) {
        println!("rhello: {} error {}", how, jrt::net::error_text(e));
        return 1;
    }
    let mut reply = Vec::new();
    let mut buf = [0u8; 4096];
    let ended = loop {
        match conn.receive(&mut buf) {
            Ok(0) => break None,
            Ok(n) => reply.extend_from_slice(&buf[..n]),
            Err(e) => break Some(e),
        }
    };
    conn.close();
    if reply.is_empty() {
        println!("rhello: {} error {}", how, jrt::net::error_text(ended.unwrap_or(jrt::net::CLOSED)));
        return 1;
    }
    let first = reply.split(|&b| b == b'\n').next().unwrap_or(&[]);
    println!("rhello: {} {} bytes", how, reply.len());
    println!("rhello: {}", String::from_utf8_lossy(first).trim_end());
    if let Some(e) = ended {
        println!("rhello: {} ended: {}", how, jrt::net::error_text(e));
    }
    0
}
