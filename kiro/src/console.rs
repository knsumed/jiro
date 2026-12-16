//! The console: the VGA screen and COM1, shared by every task.
//!
//! jsh's task writes command output with `Out`. Programs write with
//! `program_write`: if jsh is showing its prompt at that moment, the prompt
//! row is cleared first and jsh is woken to show it again under the output,
//! with the line being typed.
//!
//! kiro is never interrupted by another task in kernel code, so borrows of
//! the screen are short and never live across a task switch.

use core::fmt;
use core::ptr::addr_of_mut;

use kiro::screen::Screen;

use crate::{sched, serial};

static mut SCREEN: Option<Screen<'static>> = None;
/// The row of jsh's input line, while jsh waits for keys.
static mut PROMPT_ROW: Option<usize> = None;
static mut REDRAW: bool = false;

/// Takes over the screen (which shows the boot log). Call once.
pub fn init(screen: Screen<'static>) {
    unsafe { *addr_of_mut!(SCREEN) = Some(screen) };
}

pub fn screen() -> &'static mut Screen<'static> {
    // SAFETY: set once at boot; borrows are short (see the module notes).
    unsafe { (*addr_of_mut!(SCREEN)).as_mut().expect("console::init not called") }
}

/// Command output: to the screen and to COM1.
pub struct Out;

impl fmt::Write for Out {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        screen().write_str(s);
        serial::write_str(s);
        Ok(())
    }
}

/// jsh shows its prompt on `row` and waits for keys.
pub fn prompt_shown(row: usize) {
    unsafe { *addr_of_mut!(PROMPT_ROW) = Some(row) };
}

/// jsh is running a command: output goes where the screen is.
pub fn prompt_hidden() {
    unsafe { *addr_of_mut!(PROMPT_ROW) = None };
}

/// True once if a program wrote over the prompt since the last call.
pub fn take_redraw() -> bool {
    unsafe { core::mem::replace(&mut *addr_of_mut!(REDRAW), false) }
}

/// Output from a program, or a note about one.
pub fn program_write(s: &str) {
    if s.is_empty() {
        return;
    }
    let screen = screen();
    if let Some(row) = unsafe { (*addr_of_mut!(PROMPT_ROW)).take() } {
        screen.set_position(row, 0);
        screen.clear_to_end_of_row();
        unsafe { *addr_of_mut!(REDRAW) = true };
        sched::wake_output();
    }
    screen.write_str(s);
    serial::write_str(s);
}

/// `program_write` with formatting.
pub struct ProgramOut;

impl fmt::Write for ProgramOut {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        program_write(s);
        Ok(())
    }
}
