//! VGA hardware cursor (CRT controller, ports 0x3D4/0x3D5).

use crate::arch::outb;
use jinxed::screen::{MAX_ROWS, WIDTH};

static mut AT: (usize, usize) = (0, 0);
/// The program in front wants none.
static mut HIDDEN: bool = false;

pub fn set_hidden(hidden: bool) {
    unsafe { HIDDEN = hidden };
}

pub fn move_to(row: usize, col: usize) {
    unsafe { AT = (row, col) };
    show();
}

/// Off the screen, until the next `move_to` or `show`.
pub fn hide() {
    place(MAX_ROWS, 0);
}

/// Back where `move_to` last put it.
pub fn show() {
    let (row, col) = unsafe { if HIDDEN { (MAX_ROWS, 0) } else { AT } };
    place(row, col);
}

fn place(row: usize, col: usize) {
    if crate::ui::active() {
        crate::ui::cursor_at(row, col);
        return;
    }
    let pos = (row * WIDTH + col) as u16;
    unsafe {
        outb(0x3D4, 0x0F);
        outb(0x3D5, pos as u8);
        outb(0x3D4, 0x0E);
        outb(0x3D5, (pos >> 8) as u8);
    }
}
