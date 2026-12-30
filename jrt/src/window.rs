//! The program's window on the desktop: open it, draw its pixels, read
//! its events (see `jinxed/src/desktop/event.rs` for jinxed's side).

use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::sys::{call, Value, DRAW, EVENT, RESIZE, WINDOW, WINDOW_SIZE};

/// Key codes in `Event::Key` besides characters.
pub mod key {
    pub const BACKSPACE: u32 = 8;
    pub const TAB: u32 = 9;
    pub const ENTER: u32 = 10;
    pub const CTRL_L: u32 = 12;
    pub const ESCAPE: u32 = 27;
    pub const DELETE: u32 = 127;
    pub const UP: u32 = 0x100;
    pub const DOWN: u32 = 0x101;
    pub const LEFT: u32 = 0x102;
    pub const RIGHT: u32 = 0x103;
    pub const HOME: u32 = 0x104;
    pub const END: u32 = 0x105;
    pub const PAGE_UP: u32 = 0x106;
    pub const PAGE_DOWN: u32 = 0x107;
    /// F1 is one less: no character has these codes.
    pub const F2: u32 = 0xDF02;

    /// The code of Ctrl and `letter` (`a` to `z`). Ctrl+H, I and J are
    /// `BACKSPACE`, `TAB` and `ENTER`: leave them.
    pub const fn ctrl(letter: char) -> u32 {
        letter as u32 & 0x1F
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// Nothing happened (`event()` never waits).
    None,
    /// A key: a character's code, or one of `key::*`.
    Key(u32),
    /// The left button went down at x, y (in the window's content).
    Click { x: i32, y: i32 },
    /// The pointer moved with the button still down.
    Drag { x: i32, y: i32 },
    /// The wheel turned: clicks, positive down (towards the user).
    Wheel(i32),
    /// The close button: the window is gone.
    Close,
    /// The left button went up (x, y may be outside the content).
    Release { x: i32, y: i32 },
    /// The pointer moved over the content with no button down.
    Move { x: i32, y: i32 },
    /// The maximize button: `resize` the window to this, then draw it. Only
    /// after `sizable`.
    Size { w: u32, h: u32 },
    /// A key of players, for the program that played last (`sound`),
    /// whichever window has the keys.
    Media(Media),
    /// Something the user drags is at x, y in the window: what, no one knows
    /// yet. -1, -1: it is there no more.
    Over { x: i32, y: i32 },
    /// It was let go of there: `sys::dropped` tells its path.
    Drop { x: i32, y: i32 },
    /// The right button went down there: what can be done with it.
    Menu { x: i32, y: i32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Media {
    /// Play, or hold what plays.
    Play,
    Next,
    Previous,
    Stop,
}

/// Shift was down with the last event, if that was a click, or the key of an
/// arrow, Home, End, Page Up or Page Down: they select then.
pub fn shift() -> bool {
    SHIFT_DOWN.load(Ordering::Relaxed)
}

/// The same for Ctrl: they go by words then.
pub fn ctrl() -> bool {
    CTRL_DOWN.load(Ordering::Relaxed)
}

static SHIFT_DOWN: AtomicBool = AtomicBool::new(false);
static CTRL_DOWN: AtomicBool = AtomicBool::new(false);
/// The user chose another language: the program gets it as `Event::Size`
/// with the size it has, and draws again.
const WORDS: u64 = 32;
/// jinxed's marks in the event for them.
const SHIFT: u64 = 1 << 63;
const CTRL: u64 = 1 << 62;
/// Before a click: 1 if Shift is down, 2 if Ctrl.
const HELD: u64 = 13;

/// An event as jinxed gives it (`kind << 32 | data`); `None` for 0 and for
/// kinds this jrt does not know.
pub fn decode(e: u64) -> Event {
    let data = e as u32;
    let (x, y) = ((data >> 16) as u16 as i16 as i32, data as u16 as i16 as i32);
    match (e & !(SHIFT | CTRL)) >> 32 {
        1 => Event::Key(data),
        2 => Event::Click { x, y },
        3 => Event::Close,
        4 => Event::Drag { x, y },
        5 => Event::Wheel(data as i32),
        6 => Event::Release { x, y },
        7 => Event::Move { x, y },
        8 => Event::Size { w: data >> 16, h: data & 0xFFFF },
        9 => match data {
            1 => Event::Media(Media::Play),
            2 => Event::Media(Media::Next),
            3 => Event::Media(Media::Previous),
            4 => Event::Media(Media::Stop),
            _ => Event::None,
        },
        10 => Event::Over { x, y },
        11 => Event::Drop { x, y },
        12 => Event::Menu { x, y },
        _ => Event::None,
    }
}

/// Opens the program's one window, `w` x `h` (120x16 to 1200x720), with
/// `title`. On a small screen the window may be smaller: see `size`.
/// False with no desktop, a second window, a bad size or too many windows.
pub fn open(w: u32, h: u32, title: &str) -> bool {
    let t = Value::of(title.as_bytes());
    unsafe { call(WINDOW, w as u64, h as u64, t.addr()) == 0 }
}

/// The window may fill the screen: it gets a maximize button, and the
/// program `Event::Size`.
pub fn sizable() {
    unsafe { call(RESIZE, 0, 0, 0) };
}

/// On a desktop of glass, the window is glass all over from now on: the top
/// byte of a pixel says how much of the glass shows, and its colours are
/// added to that. `0xFF00_0000` is glass alone, 0 in the top byte none.
pub fn clear() {
    unsafe { call(RESIZE, 0, 1, 0) };
}

/// Takes the size of the last `Event::Size`: `Pixels` of that size are for
/// `draw` now. False if jinxed has no memory for it.
pub fn resize(w: u32, h: u32) -> bool {
    unsafe { call(RESIZE, w as u64, h as u64, 0) == 0 }
}

/// The size of the window's content; (0, 0) with no window (or once the
/// user closed it).
pub fn size() -> (u32, u32) {
    let v = unsafe { call(WINDOW_SIZE, 0, 0, 0) };
    if v == crate::sys::FAIL {
        return (0, 0);
    }
    (((v >> 16) & 0xFFFF) as u32, (v & 0xFFFF) as u32)
}

/// The next event; `Event::None` when there is none.
pub fn event() -> Event {
    let mut held = 0;
    loop {
        let e = unsafe { call(EVENT, 0, 0, 0) };
        if e == 0 || e == crate::sys::FAIL {
            return Event::None;
        }
        if e >> 32 == HELD {
            held = e;
            continue;
        }
        if e >> 32 == WORDS {
            crate::speak();
            let (w, h) = size();
            return Event::Size { w, h };
        }
        // An event of a kind jinxed added later: skip it.
        match decode(e) {
            Event::None => continue,
            ev => {
                SHIFT_DOWN.store(e & SHIFT != 0 || held & 1 != 0, Ordering::Relaxed);
                CTRL_DOWN.store(e & CTRL != 0 || held & 2 != 0, Ordering::Relaxed);
                return ev;
            }
        }
    }
}

/// Pixels for the window: `w * h` of 0x00RRGGBB, row after row. jrt keeps
/// them as jinxed reads them (a length, then blue, green, red, 0 for each),
/// so drawing copies nothing.
pub struct Pixels {
    /// Two words of length, then the pixels.
    buf: Vec<u32>,
    w: u32,
    h: u32,
}

impl Pixels {
    pub fn new(w: u32, h: u32) -> Pixels {
        let n = w as usize * h as usize;
        let mut buf = alloc::vec![0u32; 2 + n];
        let len = (n * 4) as u64;
        buf[0] = len as u32;
        buf[1] = (len >> 32) as u32;
        Pixels { buf, w, h }
    }

    /// Pixels the size of the window (as `size` says).
    pub fn for_window() -> Pixels {
        let (w, h) = size();
        Pixels::new(w, h)
    }

    pub fn width(&self) -> u32 {
        self.w
    }

    pub fn height(&self) -> u32 {
        self.h
    }

    pub fn px(&mut self) -> &mut [u32] {
        &mut self.buf[2..]
    }

    pub fn pixels(&self) -> &[u32] {
        &self.buf[2..]
    }

    pub fn fill(&mut self, colour: u32) {
        self.px().fill(colour);
    }

    /// Pixel x, y; nothing outside.
    pub fn set(&mut self, x: i32, y: i32, colour: u32) {
        if x >= 0 && y >= 0 && (x as u32) < self.w && (y as u32) < self.h {
            let w = self.w as usize;
            self.px()[y as usize * w + x as usize] = colour;
        }
    }

    fn addr(&self) -> u64 {
        self.buf.as_ptr() as u64
    }
}

/// Shows `p` in the window. False with no window, or if `p` is smaller
/// than it.
pub fn draw(p: &Pixels) -> bool {
    unsafe { call(DRAW, p.addr(), 0, 0) == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_from_jinxed() {
        assert_eq!(decode(0), Event::None);
        assert_eq!(decode(1 << 32 | 97), Event::Key('a' as u32));
        assert_eq!(decode(1 << 32 | 0x107), Event::Key(key::PAGE_DOWN));
        assert_eq!(decode(SHIFT | 1 << 32 | 0x102), Event::Key(key::LEFT));
        assert_eq!(decode(SHIFT | CTRL | 1 << 32 | 0x102), Event::Key(key::LEFT));
        assert_eq!(decode(12 << 32 | 3 << 16 | 4), Event::Menu { x: 3, y: 4 });
        assert_eq!((key::ctrl('a'), key::ctrl('l'), key::ctrl('v')), (1, key::CTRL_L, 22));
        assert_eq!(decode(2 << 32 | 10 << 16 | 20), Event::Click { x: 10, y: 20 });
        assert_eq!(decode(3 << 32), Event::Close);
        assert_eq!(decode(4 << 32 | 1199 << 16 | 719), Event::Drag { x: 1199, y: 719 });
        assert_eq!(decode(5 << 32 | 1), Event::Wheel(1));
        assert_eq!(decode(5 << 32 | 0xFFFF_FFFE), Event::Wheel(-2));
        assert_eq!(decode(6 << 32 | 0xFFFF << 16 | 0xFFF0), Event::Release { x: -1, y: -16 });
        assert_eq!(decode(7 << 32 | 3 << 16 | 4), Event::Move { x: 3, y: 4 });
        assert_eq!(decode(8 << 32 | 1278 << 16 | 735), Event::Size { w: 1278, h: 735 });
        assert_eq!(decode(9 << 32 | 2), Event::Media(Media::Next));
        assert_eq!(decode(9 << 32 | 9), Event::None);
        assert_eq!(decode(99 << 32 | 3), Event::None);
    }

    #[test]
    fn pixels_are_what_jinxed_reads() {
        let mut p = Pixels::new(3, 2);
        p.set(2, 1, 0x00e8321e);
        p.set(3, 0, 1);
        p.set(-1, 0, 1);
        // The length word, then B, G, R, 0 for each pixel.
        let bytes: Vec<u8> = p.buf.iter().flat_map(|w| w.to_le_bytes()).collect();
        assert_eq!(u64::from_le_bytes(bytes[..8].try_into().unwrap()), 24);
        assert_eq!(&bytes[8 + 20..8 + 24], &[0x1e, 0x32, 0xe8, 0]);
        assert_eq!(bytes[8..8 + 20].iter().filter(|&&b| b != 0).count(), 0);
    }
}
