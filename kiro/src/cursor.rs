//! VGA hardware cursor (CRT controller, ports 0x3D4/0x3D5).

use crate::arch::outb;
use kiro::screen::WIDTH;

pub fn move_to(row: usize, col: usize) {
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
