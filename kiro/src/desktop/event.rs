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
//!
//! x and y are in the window's content, 16 bits each; for release they
//! can be outside it, so they are two's complement i16 (click, drag and
//! move are always inside, so never negative).

use crate::keyboard::Key;

pub const KEY: u64 = 1;
pub const CLICK: u64 = 2;
pub const CLOSE: u64 = 3;
pub const DRAG: u64 = 4;
pub const WHEEL: u64 = 5;
pub const RELEASE: u64 = 6;
pub const MOVE: u64 = 7;

/// The codes keys have for programs: characters as themselves, then
/// Backspace 8, Tab 9, Enter 10, Ctrl+L 12, Escape 27, Delete 127, and
/// the keys with no character from 0x100.
pub fn key_code(k: Key) -> u64 {
    match k {
        Key::Char(c) => c as u64,
        Key::Enter => 10,
        Key::Backspace => 8,
        Key::Tab => 9,
        Key::CtrlC => 3,
        Key::CtrlL => 12,
        Key::CtrlD => 4,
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
    }
}

pub fn key(k: Key) -> u64 {
    KEY << 32 | key_code(k)
}

/// A pointer event of `kind` at content `x, y`.
pub fn at(kind: u64, x: i32, y: i32) -> u64 {
    kind << 32 | (x as u16 as u64) << 16 | y as u16 as u64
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
