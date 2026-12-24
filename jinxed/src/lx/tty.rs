//! jyu for Linux programs: what they write, and the keys and the mouse for
//! the one in front (started with `run`), through terminal `pty::JYU`.
//!
//! jsh reads the keys while it waits for that program and hands them here.
//! They are its own until the program first asks the terminal for something:
//! before, they are typed ahead for jsh. Ctrl+C is told apart (`ctrl_c`),
//! and Ctrl+Alt+C never comes here: jsh stops the program, whatever it does
//! with its signals and its terminal.

use core::ptr::addr_of_mut;

use jinxed::jyu::vt::{Mods, Mouse, Point};
use jinxed::keyboard::{self, Key};
use jinxed::linux::pending::SIGWINCH;
use jinxed::memory::PAGE;

use super::{pty, signal};
use crate::{console, process, sched, serial};

struct Front {
    /// The task the keys are for (0: none).
    owner: u32,
    /// The program has asked its terminal for something: keys are its now.
    listening: bool,
    /// It has read since the last Ctrl+C it got as a byte.
    heard: bool,
    /// jyu has the keys (the window in front of the others).
    focused: bool,
    /// The cell the mouse was last seen on.
    mouse: (usize, usize),
    /// What is pasted, in frames of its own, and how much of it is typed:
    /// the terminal holds less than the clipboard.
    paste: u64,
    paste_pages: u64,
    paste_len: usize,
    pasted: usize,
}

static mut FRONT: Front =
    Front { owner: 0, listening: false, heard: true, focused: true, mouse: (0, 0), paste: 0, paste_pages: 0, paste_len: 0, pasted: 0 };

fn front() -> &'static mut Front {
    // SAFETY: jinxed is never preempted in kernel code; borrows are short.
    unsafe { &mut *addr_of_mut!(FRONT) }
}

/// The program `id` is in front (or none is).
pub fn set_foreground(id: Option<u32>) {
    let f = front();
    (f.owner, f.listening, f.heard) = (id.unwrap_or(0), false, true);
    drop_paste();
    let Some(t) = pty::jyu() else { return };
    pty::wake(t);
    pty::renew(pty::JYU);
    t.tty.restart();
    (t.tty.session, t.tty.group) = (f.owner, f.owner);
}

/// Is the running program (or what started it) the one in front?
pub fn is_front() -> bool {
    front().owner != 0 && sched::current_group() == front().owner
}

/// The program in front asks its terminal for something.
pub fn listens() {
    let f = front();
    (f.listening, f.heard) = (f.owner != 0, true);
}

/// It reads the keys as they come, not lines.
pub fn takes_keys() -> bool {
    front().listening && pty::jyu().is_some_and(|t| !t.tty.termios().canonical())
}

/// jyu's window has another size: the program in front hears it.
pub fn resized() {
    if let Some(t) = pty::jyu() {
        signal::to_group(t.tty.group, SIGWINCH, false);
    }
}

/// The line being typed for the program when it ended: back to jsh, to
/// go on with (never run by itself). Lines already entered but not read
/// were meant for the program (a password, say) and are dropped. Call
/// before `set_foreground(None)`.
pub fn take_unread(mut f: impl FnMut(Key)) {
    if let Some(t) = pty::jyu().filter(|t| t.tty.termios().canonical()) {
        t.tty.unread(|c| f(if c == '\t' { Key::Tab } else { Key::Char(c) }));
    }
}

/// `bytes` are typed: how many there was room for.
fn typed(bytes: &[u8]) -> usize {
    let mut n = 0;
    while let Some(t) = pty::jyu().filter(|t| n < bytes.len() && t.tty.room()) {
        let signal = t.tty.input(bytes[n], &mut |echo| write_out(echo, &mut |_| {}));
        n += 1;
        if let Some(sig) = signal {
            signal::to_group(t.tty.group, sig, true);
        }
    }
    if let Some(t) = pty::jyu() {
        pty::wake(t);
    }
    n
}

/// A key for the program in front, `id`; false if it is not a Linux
/// program that uses its terminal (jsh keeps the key).
pub fn key(id: u32, k: Key) -> bool {
    let f = front();
    if f.owner == 0 || f.owner != id || !f.listening || k == Key::Copy {
        return false;
    }
    if k == Key::Paste {
        paste();
        return true;
    }
    // Where lines are typed, the arrows and the like do nothing.
    if takes_keys() || matches!(k, Key::Char(_) | Key::Ctrl(_) | Key::CtrlD | Key::Enter | Key::Backspace | Key::Tab) {
        let mods = Mods { shift: keyboard::shift(), alt: keyboard::alt(), ctrl: keyboard::ctrl() };
        let mut b = [0; 16];
        let n = console::vt().key(k, mods, &mut b);
        typed(&b[..n]);
    }
    true
}

/// Ctrl+C for the program in front, `id`, `since` ms after the last one.
/// False: jsh is to stop it.
pub fn ctrl_c(id: u32, since: Option<u64>) -> bool {
    let f = front();
    // A shell may put a job in front and never read a key.
    let t = pty::jyu().filter(|t| f.owner == id && (f.listening || t.tty.group != f.owner));
    let Some(t) = t else { return since.is_none_or(|t| t >= 2000) && signal::interrupt(id) };
    if !t.tty.signals(3) {
        // A byte like another; but one that waits unread for 2 s is for a
        // program that hangs.
        if !f.heard && since.is_some_and(|t| t >= 2000) {
            return false;
        }
        f.heard = false;
        typed(&[3]);
        return true;
    }
    if t.tty.group == f.owner {
        // One that waits for keys is there to answer, whatever it does
        // with SIGINT.
        let twice = since.is_some_and(|t| t < 2000) && !pty::awaited(pty::JYU);
        if twice || !signal::interrupt(id) {
            return false;
        }
        t.tty.input(3, &mut |echo| write_out(echo, &mut |_| {}));
    } else {
        // Another group than the program's own: a shell runs it.
        typed(&[3]);
    }
    true
}

/// The mouse did `what` at cell `at` of jyu's window: true if that is for
/// the program in front, and not for jyu.
pub fn point(what: Point, at: (usize, usize)) -> bool {
    if !takes_keys() || keyboard::shift() {
        return false;
    }
    let vt = console::vt();
    let mut b = [0; 16];
    if vt.mouse == Mouse::Off {
        let Point::Wheel(up) = what else { return false };
        if !vt.alternate() {
            return false;
        }
        let n = vt.key(if up { Key::Up } else { Key::Down }, Mods::default(), &mut b);
        (0..3).for_each(|_| _ = typed(&b[..n]));
        return true;
    }
    let moved = core::mem::replace(&mut front().mouse, at) != at;
    if moved || !matches!(what, Point::Move | Point::Drag) {
        let mods = Mods { shift: false, alt: keyboard::alt(), ctrl: keyboard::ctrl() };
        let n = vt.point(what, at, mods, &mut b);
        typed(&b[..n]);
    }
    true
}

/// jyu has the keys, or not any more.
pub fn focus(on: bool) {
    if core::mem::replace(&mut front().focused, on) != on && console::vt().focus && takes_keys() {
        typed(if on { b"\x1b[I" } else { b"\x1b[O" });
    }
}

/// The clipboard, as if typed. A program that marks pasted text gets all
/// of it; another one gets one line, that is never entered by itself.
fn paste() {
    drop_paste();
    let clip = crate::ui::clip();
    let marked = console::vt().paste && takes_keys();
    // The marks, or nothing longer than the text itself.
    let room = clip.text().len() + 12;
    let pages = (room as u64).div_ceil(PAGE);
    let Some(at) = process::frames().alloc_contiguous(pages) else { return };
    // SAFETY: fresh, identity-mapped frames, `room` bytes; `drop_paste`
    // gives them back.
    let to = unsafe {
        core::ptr::write_bytes(at as *mut u8, 0, room);
        core::slice::from_raw_parts_mut(at as *mut u8, room)
    };
    let mut n = 0;
    let mut add = |s: &str| {
        to[n..n + s.len()].copy_from_slice(s.as_bytes());
        n += s.len();
    };
    if marked {
        add("\x1b[200~");
        let mut last = ' ';
        for c in clip.text().chars() {
            match c {
                '\n' if last == '\r' => {}
                '\n' | '\r' => add("\r"),
                // Above all no ESC: it could end the marks.
                c if c.is_control() && c != '\t' => {}
                c => add(c.encode_utf8(&mut [0; 4])),
            }
            last = c;
        }
        add("\x1b[201~");
    } else {
        clip.line().for_each(|c| add(c.encode_utf8(&mut [0; 4])));
    }
    let f = front();
    (f.paste, f.paste_pages, f.paste_len, f.pasted) = (at, pages, n, 0);
    more();
}

/// More of what is pasted, as far as there is room.
pub fn more() {
    let f = front();
    if f.paste == 0 {
        return;
    }
    // SAFETY: filled by `paste`, until `drop_paste`.
    let text = unsafe { core::slice::from_raw_parts(f.paste as *const u8, f.paste_len) };
    f.pasted += typed(&text[f.pasted..]);
    if f.pasted == f.paste_len {
        drop_paste();
    }
}

fn drop_paste() {
    let f = front();
    let at = core::mem::take(&mut f.paste);
    if at != 0 {
        process::frames().free_contiguous(at, f.paste_pages);
    }
}

/// The last task that wrote, and where it stopped: a colour code or a
/// letter may be cut between two writes.
static mut TERM: Option<(u32, jinxed::linux::term::Term)> = None;

/// The running program writes `data` to jyu. What is kept of it (a
/// service's log, `run prog | ...`) is only its text.
pub fn show(data: &[u8]) {
    let Some(t) = pty::jyu().filter(|_| process::on_screen()) else { return text(data, process::output) };
    let mut answers = [0; 256];
    let mut n = 0;
    t.tty.output(data, &mut |b| {
        write_out(b, &mut |a| {
            if let Some(to) = answers.get_mut(n..n + a.len()) {
                to.copy_from_slice(a);
                n += a.len();
            }
        })
    });
    if takes_keys() {
        typed(&answers[..n]);
    }
}

/// `data` goes to the screen, and its text to COM1: not that of a
/// full-screen program, which is no log.
fn write_out(data: &[u8], answer: &mut dyn FnMut(&[u8])) {
    let full = console::vt().alternate();
    console::terminal_write(data, front().owner != 0, answer);
    if !full && !console::vt().alternate() {
        text(data, serial::write_str);
    }
}

/// The text in `data`, with new lines, tabs and nothing else, goes to `to`;
/// what is not text is shown as `?`.
fn text(data: &[u8], to: impl Fn(&str)) {
    use jinxed::linux::term::{Out, Term};
    let me = sched::current_id();
    // SAFETY: only copied, and nothing here waits meanwhile.
    let mut term = unsafe { *addr_of_mut!(TERM) }.filter(|t| t.0 == me).map_or(Term::default(), |t| t.1);
    let mut buf = [0u8; 128];
    let mut n = term.cut.1 as usize;
    buf[..n].copy_from_slice(&term.cut.0[..n]);
    let mut put = |c: u8, n: &mut usize| {
        buf[*n] = c;
        *n += 1;
        if *n == buf.len() {
            flush(&mut buf, n, &to);
        }
    };
    for &b in data {
        match term.feed(b) {
            Out::Nothing | Out::Byte(b'\r') => {}
            Out::Spaces(k) => (0..k).for_each(|_| put(b' ', &mut n)),
            Out::Byte(c) => put(c, &mut n),
        }
    }
    flush(&mut buf, &mut n, &to);
    term.cut.1 = n as u8;
    term.cut.0[..n].copy_from_slice(&buf[..n]);
    unsafe { *addr_of_mut!(TERM) = Some((me, term)) };
}

/// Gives `to` the first `n` bytes of `buf`, but a letter cut at their end,
/// which goes to its start.
fn flush(buf: &mut [u8; 128], n: &mut usize, to: &impl Fn(&str)) {
    let whole = *n - jinxed::latin::cut(&buf[..*n]);
    if whole == 0 {
        return;
    }
    to(jinxed::latin::clean(&mut buf[..whole], false));
    buf.copy_within(whole..*n, 0);
    *n -= whole;
}
