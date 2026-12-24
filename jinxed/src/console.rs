//! The console: the VGA screen and COM1, shared by every task.
//!
//! jsh's task writes command output with `Out`. Programs write with
//! `program_write`: if jsh is showing its prompt at that moment, the prompt
//! row is cleared first and jsh is woken to show it again under the output,
//! with the line being typed. What a Linux program writes to its terminal
//! goes through `terminal_write`, which does what its escape sequences say.
//!
//! jinxed is never interrupted by another task in kernel code, so borrows of
//! the screen are short and never live across a task switch.

use core::fmt;
use core::ptr::addr_of_mut;

use jinxed::jyu::vt::Vt;
use jinxed::memory::PAGE;
use jinxed::screen::{Cell, Cells, Past, Screen};

use crate::{cursor, process, sched, serial, ui};

static mut SCREEN: Option<Screen<'static>> = None;
/// The row of jsh's input line, while jsh waits for keys.
static mut PROMPT_ROW: Option<usize> = None;
static mut REDRAW: bool = false;
/// How many rows back the screen shows (0: the end, as usual).
static mut UP: usize = 0;
/// What Linux programs' sequences asked of the screen, and how they write
/// on it (jsh's own way of writing stays the screen's).
static mut VT: Vt = Vt::new();
static mut PEN: Cell = Cell::BLANK;
/// A program holds the screen (`Vt::hold`) since then, in ms.
static mut HELD: u64 = 0;
/// For at most this long: it may have forgotten.
const HOLD_MS: u64 = 150;

/// The screen's cells put aside, in frames of their own.
struct Aside {
    /// What the end looks like while older rows show, and those.
    end: Cells,
    old: Cells,
    /// The usual screen, while a program has the alternate one.
    usual: Cells,
}

static mut ASIDE: Option<&'static mut Aside> = None;

/// Frames for a `T` that is all zeros when new.
fn zeroed<T>() -> Option<&'static mut T> {
    let size = core::mem::size_of::<T>();
    let at = process::frames().alloc_contiguous((size as u64).div_ceil(PAGE))?;
    // SAFETY: fresh, identity-mapped frames nobody else has; the callers'
    // types are valid as zeros.
    Some(unsafe {
        core::ptr::write_bytes(at as *mut u8, 0, size);
        &mut *(at as *mut T)
    })
}

/// Takes over the screen (which shows the boot log). Call once.
pub fn init(mut screen: Screen<'static>) {
    if let Some(past) = zeroed::<Past>() {
        screen.keep_past(past);
    }
    unsafe {
        *addr_of_mut!(ASIDE) = Some(zeroed().expect("no memory for the screen"));
        *addr_of_mut!(SCREEN) = Some(screen);
    }
}

fn aside() -> &'static mut Aside {
    // SAFETY: as `shown`.
    unsafe { (*addr_of_mut!(ASIDE)).as_mut().expect("console::init not called") }
}

/// The terminal's state, for the keys and the mouse, and the window's title.
pub fn vt() -> &'static mut Vt {
    // SAFETY: as `shown`.
    unsafe { &mut *addr_of_mut!(VT) }
}

/// Until when what is on the screen is not to be shown yet.
pub fn held() -> Option<u64> {
    let until = unsafe { HELD } + HOLD_MS;
    (vt().hold && until > sched::now_ms()).then_some(until)
}

/// The screen to write on: back at the end if it showed older rows.
pub fn screen() -> &'static mut Screen<'static> {
    let screen = shown();
    unsafe {
        if core::mem::replace(&mut *addr_of_mut!(UP), 0) != 0 {
            screen.show(&aside().end);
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
    let Aside { end, old, .. } = aside();
    screen.view(to, old);
    screen.view(0, end);
    unsafe { *addr_of_mut!(UP) = to };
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
    serial::write_str(s);
    // Not over what a full-screen program shows (an editor's text).
    if vt().alternate() {
        return;
    }
    let screen = screen();
    over_prompt(screen);
    screen.write_str(s);
    ui::cells_written();
}

/// What a Linux program writes to its terminal, `front`: the one jsh waits
/// for. What it asked of the terminal goes to `answer`.
pub fn terminal_write(data: &[u8], front: bool, answer: &mut dyn FnMut(&[u8])) {
    let screen = screen();
    over_prompt(screen);
    let (vt, usual) = (vt(), &mut aside().usual);
    let pen = unsafe { &mut *addr_of_mut!(PEN) };
    let held = vt.hold;
    core::mem::swap(&mut screen.pen, pen);
    vt.feed(data, screen, usual, answer);
    core::mem::swap(&mut screen.pen, pen);
    if vt.hold && !held {
        unsafe { HELD = sched::now_ms() };
    }
    if front {
        place_cursor();
    } else if vt.alternate() || screen.margins() != (0, screen.size().0 - 1) {
        // Behind jsh's prompt a program shows lines, not a screen.
        terminal_reset();
    }
    ui::cells_written();
}

/// The cursor where the program in front writes next, or none if it hid it.
pub fn place_cursor() {
    let screen = shown();
    let ((row, col), cols) = (screen.position(), screen.size().1);
    cursor::set_hidden(vt().hidden);
    cursor::move_to(row, col.min(cols - 1));
}

/// The program in front ended: the screen is jsh's again.
pub fn terminal_reset() {
    vt().reset(screen(), &mut aside().usual);
    unsafe { *addr_of_mut!(PEN) = Cell::BLANK };
    cursor::set_hidden(false);
    ui::cells_written();
}

/// `program_write` with formatting.
pub struct ProgramOut;

impl fmt::Write for ProgramOut {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        program_write(s);
        Ok(())
    }
}
