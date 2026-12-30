//! Events of a program's window, as the `event()` syscall returns them:
//! `kind << 32 | data`, and 0 when nothing happened.
//!
//! | kind | name    | data                                              |
//! |------|---------|---------------------------------------------------|
//! | 1    | key     | the key's code (`key_code`)                       |
//! | 2    | click   | `x << 16 \| y`: the left button went down there   |
//! | 3    | close   | 0: the close button; the window is gone           |
//! | 4    | drag    | `x << 16 \| y`: a move with the button still down |
//! | 5    | wheel   | clicks as an i32 (two's complement), + is down    |
//! | 6    | release | `x << 16 \| y`: the left button went up           |
//! | 7    | move    | `x << 16 \| y`: the pointer moved, no button down |
//! | 8    | size    | `w << 16 \| h`: `resize` the window to that       |
//! | 9    | media   | a player's key: 1 play or hold, 2 next, 3 previous, 4 stop |
//! | 10   | over    | `x << 16 \| y`: something dragged is there; -1, -1: it left |
//! | 11   | drop    | `x << 16 \| y`: it was let go of there: `dropped()` tells its path |
//! | 12   | menu    | `x << 16 \| y`: the right button went down there  |
//! | 13   | held    | with the next event, a click: 1 Shift is down, 2 Ctrl |
//! | 32   | words   | 0: the language changed (jrt reads the new one)   |
//!
//! x and y are in the window's content, 16 bits each; for release they
//! can be outside it, so they are two's complement i16 (click, drag and
//! move are always inside, so never negative).
//!
//! A key that moves (arrows, Home, End, Page Up and Down) with Shift down
//! has `SHIFT` too: programs with text select with it; with Ctrl down,
//! `CTRL`: they go by words.

use crate::keyboard::Key;

pub const KEY: u64 = 1;
pub const CLICK: u64 = 2;
pub const CLOSE: u64 = 3;
pub const DRAG: u64 = 4;
pub const WHEEL: u64 = 5;
pub const RELEASE: u64 = 6;
pub const MOVE: u64 = 7;
pub const SIZE: u64 = 8;
pub const MEDIA: u64 = 9;
pub const OVER: u64 = 10;
pub const DROP: u64 = 11;
pub const MENU: u64 = 12;
pub const HELD: u64 = 13;
pub const WORDS: u64 = 32;

/// The codes keys have for programs: characters as themselves, then
/// Backspace 8, Tab 9, Enter 10, Escape 27, Delete 127, Ctrl and a letter
/// 1 to 26 (so Ctrl+H, I, J are Backspace, Tab, Enter, as in terminals),
/// and the keys with no character from 0x100. F1 to F12 are 0xDF01 to
/// 0xDF0C, that no character has: a program that does not know them does not
/// write them.
pub fn key_code(k: Key) -> u64 {
    match k {
        Key::Char(c) => c as u64,
        Key::Enter => 10,
        Key::Backspace => 8,
        Key::Tab => 9,
        Key::CtrlC | Key::Copy => 3,
        Key::CtrlL => 12,
        Key::CtrlD => 4,
        Key::Paste => 22,
        Key::Ctrl(c) => c as u64 & 0x1F,
        Key::Escape => 27,
        Key::Delete => 127,
        Key::Up => 0x100,
        Key::Down => 0x101,
        Key::Left => 0x102,
        Key::Right => 0x103,
        Key::Home => 0x104,
        Key::End => 0x105,
        Key::PageUp => 0x106,
        Key::PageDown => 0x107,
        Key::F(n) => 0xDF00 + n as u64,
        // Programs in windows have no use for it yet; then the desktop's own.
        Key::Insert => 0,
        Key::PrintScreen | Key::AltTab(_) | Key::Lock | Key::Control | Key::Menu | Key::Desk(_) | Key::VolumeUp | Key::VolumeDown | Key::Mute | Key::Brighter | Key::Darker => 0,
        // Those of players go to the one that plays (`media`).
        Key::Play | Key::Next | Key::Previous | Key::Stop => 0,
    }
}

pub const SHIFT: u64 = 1 << 63;
pub const CTRL: u64 = 1 << 62;

pub fn key(k: Key, shift: bool, ctrl: bool) -> u64 {
    let code = key_code(k);
    let moves = (0x100..=0x107).contains(&code);
    KEY << 32 | code | if shift && moves { SHIFT } else { 0 } | if ctrl && moves { CTRL } else { 0 }
}

/// One of a player's keys; `None` for any other.
pub fn media(k: Key) -> Option<u64> {
    let what = match k {
        Key::Play => 1,
        Key::Next => 2,
        Key::Previous => 3,
        Key::Stop => 4,
        _ => return None,
    };
    Some(MEDIA << 32 | what)
}

/// A pointer event of `kind` at content `x, y`.
pub fn at(kind: u64, x: i32, y: i32) -> u64 {
    kind << 32 | (x as u16 as u64) << 16 | y as u16 as u64
}

/// What goes before a click if Shift or Ctrl is down. Not a mark in the click:
/// programs that do not know of it would take that for no click.
pub fn held(shift: bool, ctrl: bool) -> Option<u64> {
    (shift || ctrl).then_some(HELD << 32 | shift as u64 | (ctrl as u64) << 1)
}

pub fn wheel(dz: i32) -> u64 {
    WHEEL << 32 | dz as u32 as u64
}

pub fn close() -> u64 {
    CLOSE << 32
}

/// The kind of an event.
pub fn kind(e: u64) -> u64 {
    e >> 32
}

/// Events waiting for a program.
const WAITING: usize = 32;

/// A window's events until its program reads them. A program that reads
/// none misses what does not fit.
#[derive(Default)]
pub struct Queue {
    events: [u64; WAITING],
    head: usize,
    len: usize,
}

impl Queue {
    pub fn push(&mut self, e: u64) {
        if self.len < WAITING {
            self.events[(self.head + self.len) % WAITING] = e;
            self.len += 1;
        }
    }

    /// An event the program must not miss: in a full queue it takes the
    /// place of the last one.
    pub fn push_sure(&mut self, e: u64) {
        if self.len == WAITING {
            self.len -= 1;
        }
        self.push(e);
    }

    /// A pointer move, or one of something dragged: it takes the place of a move still waiting at the
    /// end of the queue, so moves never fill it.
    pub fn push_move(&mut self, e: u64) {
        if self.len > 0 {
            let last = (self.head + self.len - 1) % WAITING;
            if kind(self.events[last]) == kind(e) {
                self.events[last] = e;
                return;
            }
        }
        self.push(e);
    }

    /// The next event; 0 if none.
    pub fn pop(&mut self) -> u64 {
        if self.len == 0 {
            return 0;
        }
        let e = self.events[self.head];
        self.head = (self.head + 1) % WAITING;
        self.len -= 1;
        e
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_and_release_reach_a_program_that_reads_nothing() {
        let mut q = Queue::default();
        for i in 0..40 {
            q.push(wheel(i));
        }
        q.push_sure(at(RELEASE, 1, 2));
        q.push_sure(close());
        let got: Vec<u64> = core::iter::from_fn(|| Some(q.pop()).filter(|&e| e != 0)).collect();
        assert_eq!(got.len(), WAITING);
        assert_eq!(got[..31], (0..31).map(wheel).collect::<Vec<_>>());
        assert_eq!(got[31], close());
        // With room, nothing is lost.
        q.push(wheel(1));
        q.push_sure(at(RELEASE, 1, 2));
        q.push_sure(close());
        assert_eq!([q.pop(), q.pop(), q.pop(), q.pop()], [wheel(1), at(RELEASE, 1, 2), close(), 0]);
    }

    #[test]
    fn moves_take_one_place() {
        let mut q = Queue::default();
        for x in 0..50 {
            q.push_move(at(MOVE, x, 0));
        }
        assert_eq!([q.pop(), q.pop()], [at(MOVE, 49, 0), 0]);
    }
}
