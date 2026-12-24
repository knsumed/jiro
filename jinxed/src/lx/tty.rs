//! jyu for Linux programs: what they write, and the lines typed for the
//! one in the foreground (started with `run`).
//!
//! jsh reads the keys while it waits for that program and hands them
//! here: they are shown as typed, and a line goes to the program when
//! Enter is pressed. Ctrl+D on an empty line is the end of input; Ctrl+C
//! still stops the program (jsh does that).

use core::ptr::addr_of_mut;

use jinxed::keyboard::Key;

use super::mem::user;
use super::Lx;
use crate::{console, process, sched};

const LINE: usize = 256;
const READY: usize = 1024;

struct Input {
    /// The task the keys are for (0: none).
    owner: u32,
    line: [u8; LINE],
    len: usize,
    /// Typed lines the program has not read yet.
    ready: [u8; READY],
    ready_len: usize,
    eof: bool,
    /// The program has read the keyboard: keys are its from now on.
    /// Before, they are typed ahead for jsh.
    listening: bool,
}

static mut INPUT: Input =
    Input { owner: 0, line: [0; LINE], len: 0, ready: [0; READY], ready_len: 0, eof: false, listening: false };

fn input() -> &'static mut Input {
    // SAFETY: jinxed is never preempted in kernel code; borrows are short.
    unsafe { &mut *addr_of_mut!(INPUT) }
}

/// The program `id` is in the foreground (or none is).
pub fn set_foreground(id: Option<u32>) {
    let i = input();
    i.owner = id.unwrap_or(0);
    i.len = 0;
    i.ready_len = 0;
    i.eof = false;
    i.listening = false;
}

/// jyu's window has another size: the program in the foreground hears it.
pub fn resized() {
    if let Some(group) = sched::group_of(input().owner) {
        super::signal::window_resized(group);
    }
}

/// The line being typed for the program when it ended: back to jsh, to
/// go on with (never run by itself). Lines already entered but not read
/// were meant for the program (a password, say) and are dropped. Call
/// before `set_foreground(None)`.
pub fn take_unread(mut f: impl FnMut(Key)) {
    let i = input();
    for c in core::str::from_utf8(&i.line[..i.len]).unwrap_or("").chars() {
        f(if c == '\t' { Key::Tab } else { Key::Char(c) });
    }
    i.ready_len = 0;
    i.len = 0;
}

fn hand_over(i: &mut Input, with_newline: bool) {
    let n = i.len.min(READY - i.ready_len);
    i.ready[i.ready_len..i.ready_len + n].copy_from_slice(&i.line[..n]);
    i.ready_len += n;
    if with_newline && i.ready_len < READY {
        i.ready[i.ready_len] = b'\n';
        i.ready_len += 1;
    }
    i.len = 0;
    sched::wake_key();
}

/// A key for the foreground program `id`; false if it is not a Linux
/// program that reads the keyboard (jsh keeps the key).
pub fn key(id: u32, k: Key) -> bool {
    let i = input();
    if i.owner == 0 || i.owner != id || !i.listening || k == Key::Copy {
        return false;
    }
    match k {
        Key::Char(c) => {
            let mut b = [0u8; 4];
            let s = c.encode_utf8(&mut b);
            if i.len + s.len() <= LINE {
                i.line[i.len..i.len + s.len()].copy_from_slice(s.as_bytes());
                i.len += s.len();
                console::program_write(s);
            }
        }
        Key::Tab if i.len < LINE => {
            i.line[i.len] = b'\t';
            i.len += 1;
            console::program_write(" ");
        }
        Key::Backspace if i.len > 0 => {
            i.len -= 1;
            while i.len > 0 && i.line[i.len] & 0xC0 == 0x80 {
                i.len -= 1;
            }
            let screen = console::screen();
            let (row, col) = screen.position();
            if col > 0 {
                screen.set_position(row, col - 1);
                screen.write_str(" ");
                screen.set_position(row, col - 1);
            }
        }
        Key::Paste => {
            for c in crate::ui::clip().line() {
                key(id, Key::Char(c));
            }
        }
        Key::Enter => {
            console::program_write("\n");
            hand_over(i, true);
        }
        Key::CtrlD if i.len == 0 => {
            i.eof = true;
            sched::wake_key();
        }
        Key::CtrlD => hand_over(i, false),
        _ => {}
    }
    true
}

/// `read` from jyu: a typed line (blocking until there is one), or 0 at
/// the end of input and for programs not in the foreground.
pub fn read(lx: &mut Lx, root: u64, buf: u64, len: u64) -> Result<i64, i64> {
    // The program jsh runs, and the ones it started (forks, threads).
    let me = sched::current_group();
    loop {
        let i = input();
        if i.owner != me {
            return Ok(0);
        }
        i.listening = true;
        if i.ready_len > 0 {
            let n = (len as usize).min(i.ready_len);
            let dest = user(lx, root, buf, n as u64, true).ok_or(-jinxed::linux::abi::EFAULT)?;
            let i = input();
            dest.copy_from_slice(&i.ready[..n]);
            i.ready.copy_within(n..i.ready_len, 0);
            i.ready_len -= n;
            return Ok(n as i64);
        }
        if i.eof {
            i.eof = false;
            return Ok(0);
        }
        if super::signal::interrupted() {
            return Err(-jinxed::linux::abi::EINTR);
        }
        sched::wait_key();
    }
}

/// The last task that wrote, and where it stopped: a colour code or a
/// letter may be cut between two writes.
static mut TERM: Option<(u32, jinxed::linux::term::Term)> = None;

/// What a Linux program writes to jyu: text and tabs and new lines;
/// colour codes are dropped, what is not text shown as `?`.
/// It may let other tasks run between pieces: `data` must be jinxed's own
/// copy.
pub fn write(data: &[u8]) {
    use jinxed::linux::term::{Out, Term};
    let me = sched::current_id();
    // SAFETY: only copied, and nothing here waits meanwhile.
    let mut term = unsafe { *addr_of_mut!(TERM) }.filter(|t| t.0 == me).map_or(Term::default(), |t| t.1);
    let mut buf = [0u8; 128];
    let mut n = term.cut.1 as usize;
    buf[..n].copy_from_slice(&term.cut.0[..n]);
    let mut chunks = 0;
    let mut put = |c: u8, n: &mut usize| {
        buf[*n] = c;
        *n += 1;
        if *n == buf.len() {
            flush(&mut buf, n, &mut chunks);
        }
    };
    for &b in data {
        match term.feed(b) {
            Out::Nothing | Out::Byte(b'\r') => {}
            Out::Spaces(k) => (0..k).for_each(|_| put(b' ', &mut n)),
            Out::Byte(c) => put(c, &mut n),
        }
    }
    flush(&mut buf, &mut n, &mut chunks);
    term.cut.1 = n as u8;
    term.cut.0[..n].copy_from_slice(&buf[..n]);
    unsafe { *addr_of_mut!(TERM) = Some((me, term)) };
}

/// Shows the first `n` bytes of `buf`, but a letter cut at their end, which
/// goes to its start.
fn flush(buf: &mut [u8; 128], n: &mut usize, chunks: &mut u32) {
    let whole = *n - jinxed::latin::cut(&buf[..*n]);
    if whole == 0 {
        return;
    }
    // A slow serial line holds the CPU: let the others run between pieces.
    if *chunks > 0 {
        sched::yield_now();
    }
    *chunks += 1;
    process::output(jinxed::latin::clean(&mut buf[..whole], false));
    buf.copy_within(whole..*n, 0);
    *n -= whole;
}
