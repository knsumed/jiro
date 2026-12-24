//! The console: the VGA screen and COM1, shared by every task.
//!
//! jsh's task writes command output with `Out`. Programs write with
//! `program_write`: if jsh is showing its prompt at that moment, the prompt
//! row is cleared first and jsh is woken to show it again under the output,
//! with the line being typed.
//!
//! jinxed is never interrupted by another task in kernel code, so borrows of
//! the screen are short and never live across a task switch.

use core::fmt;
use core::ptr::addr_of_mut;

use jinxed::memory::PAGE;
use jinxed::screen::{Cells, Past, Screen, MAX_COLS, MAX_ROWS};

use crate::{cursor, process, sched, serial};

static mut SCREEN: Option<Screen<'static>> = None;
/// The row of jsh's input line, while jsh waits for keys.
static mut PROMPT_ROW: Option<usize> = None;
static mut REDRAW: bool = false;
/// How many rows back the screen shows (0: the end, as usual), and then
/// what the end looks like.
static mut UP: usize = 0;
static mut END: Cells = [0; MAX_COLS * MAX_ROWS];
static mut OLD: Cells = [0; MAX_COLS * MAX_ROWS];

/// Takes over the screen (which shows the boot log). Call once.
pub fn init(mut screen: Screen<'static>) {
    let size = core::mem::size_of::<Past>();
    if let Some(at) = process::frames().alloc_contiguous((size as u64).div_ceil(PAGE)) {
        // SAFETY: fresh, identity-mapped frames, used only here; all zeros
        // is an empty one. Called once.
        screen.keep_past(unsafe {
            core::ptr::write_bytes(at as *mut u8, 0, size);
            &mut *(at as *mut Past)
        });
    }
    unsafe { *addr_of_mut!(SCREEN) = Some(screen) };
}

/// The screen to write on: back at the end if it showed older rows.
pub fn screen() -> &'static mut Screen<'static> {
    let screen = shown();
    unsafe {
        if core::mem::replace(&mut *addr_of_mut!(UP), 0) != 0 {
            screen.show(&*addr_of_mut!(END));
            cursor::show();
        }
    }
    screen
}

/// Shows the rows `by` further back (forward if negative).
pub fn look_back(by: isize) {
    let up = unsafe { *addr_of_mut!(UP) };
    let len = shown().past().map_or(0, |p| p.len());
    let to = up.saturating_add_signed(by).min(len);
    if to == up {
        return;
    }
    let screen = screen();
    if to == 0 {
        return;
    }
    // SAFETY: only here, and nothing here waits.
    let old = unsafe { &mut *addr_of_mut!(OLD) };
    screen.view(to, old);
    unsafe {
        screen.view(0, &mut *addr_of_mut!(END));
        *addr_of_mut!(UP) = to;
    }
    screen.show(old);
    cursor::hide();
}

fn shown() -> &'static mut Screen<'static> {
    // SAFETY: set once at boot; borrows are short (see the module notes).
    unsafe { (*addr_of_mut!(SCREEN)).as_mut().expect("console::init not called") }
}

/// jyu's window has room for `rows` x `cols` now.
pub fn resize(rows: usize, cols: usize) {
    let screen = screen();
    if screen.size() == (rows, cols) {
        return;
    }
    over_prompt(screen);
    screen.resize(rows, cols);
}

/// jsh's prompt, if it shows, goes: `screen` is written where it was, and
/// jsh shows it again under that.
fn over_prompt(screen: &mut Screen) {
    if let Some(row) = unsafe { (*addr_of_mut!(PROMPT_ROW)).take() } {
        screen.set_position(row, 0);
        screen.clear_to_end_of_row();
        unsafe { *addr_of_mut!(REDRAW) = true };
        sched::wake_output();
    }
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
    over_prompt(screen);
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
