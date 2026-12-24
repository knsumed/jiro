//! The message bus of a program kept apart (D-Bus). What connects to `BUS`
//! in a view with one talks to the arcane program that started it: `flat`,
//! which answers for the desktop (`SYS_BUS_NEXT`, `SYS_BUS_SEND`). jinxed only
//! carries bytes and files; it reads none.
//!
//! The programs not kept apart have one too, `SESSION_BUS`: the program
//! `desk` answers there, started when the first of them connects, and ending
//! when none has for a while.

use core::ptr::addr_of_mut;

use jinxed::linux::abi::{EAGAIN, ECONNREFUSED};
use jinxed::linux::fds::Fd;

use super::io::{self, Seen};
use super::{opens, pipe, sock};
use crate::{process, sched, ui};

const MAX: usize = 32;
/// Connections one view may have: the others keep some.
const EACH: usize = 8;
/// Files sent to the desktop that wait to be used, for one connection.
const FILES: usize = 16;

pub const SESSION_ENV: &[u8] = b"DBUS_SESSION_BUS_ADDRESS=unix:path=/arcane/run/bus";
const SESSION_PROGRAM: &str = "/arcane/system/programs/desk.jx";

#[derive(Clone, Copy)]
struct Conn {
    /// Who answers (its task); 0: free.
    task: u32,
    /// Its end of the connection.
    sock: u8,
    gen: u16,
    /// The group of the program that connected.
    group: u32,
    /// The first sent first.
    files: [Fd; FILES],
    n: usize,
}

const FREE: Conn = Conn { task: 0, sock: 0, gen: 0, group: 0, files: [Fd::Free; FILES], n: 0 };

static mut CONNS: [Conn; MAX] = [FREE; MAX];

/// The task that answers the programs not kept apart (0: none does), and
/// whether it was told to end.
static mut SESSION: (u32, bool) = (0, false);

fn conns() -> &'static mut [Conn; MAX] {
    // SAFETY: jinxed runs one task at a time.
    unsafe { &mut *addr_of_mut!(CONNS) }
}

/// Who answers the programs not kept apart, started if need be; 0: nobody.
pub fn session() -> u32 {
    // SAFETY: jinxed runs one task at a time.
    let (id, over) = unsafe { SESSION };
    if id != 0 && !over {
        return id;
    }
    let id = process::launch(SESSION_PROGRAM, "").unwrap_or(0);
    // SAFETY: as above.
    unsafe { SESSION = (id, false) };
    id
}

/// Does `task` answer for the desktop?
pub fn serves(task: u32) -> bool {
    // SAFETY: as above.
    task != 0 && (unsafe { SESSION.0 } == task || super::answers(task))
}

/// A program connected to the bus `task` answers on: `sock` is the other end.
pub fn connect(task: u32, sock: u8, gen: u16) -> Result<(), i64> {
    let slot = sched::slot_of(task).filter(|_| task != 0).ok_or(-ECONNREFUSED)?;
    // SAFETY: as above.
    let most = if unsafe { SESSION.0 } == task { MAX / 2 } else { EACH };
    if conns().iter().filter(|c| c.task == task).count() >= most {
        return Err(-EAGAIN);
    }
    *conns().iter_mut().find(|c| c.task == 0).ok_or(-EAGAIN)? = Conn { task, sock, gen, group: sched::current_group(), ..FREE };
    sched::wake_slot(slot);
    Ok(())
}

/// Something happened to notifications: those who hear of it look.
pub fn wake() {
    for c in conns().iter().filter(|c| c.task != 0 && ui::notes::has_event(c.task)) {
        sched::wake_slot(sched::slot_of(c.task).unwrap_or(0));
    }
}

pub enum Next {
    /// From this connection, so many files, and bytes; 0: it is over, and its
    /// number free.
    Bytes(usize, usize, usize),
    /// Nothing is left of the application; for the session, nobody came.
    Ended,
    Late,
}

/// What comes next for the running program, until `until`.
pub fn next(buf: &mut [u8], until: u64) -> Next {
    static mut LAST: usize = 0;
    let me = sched::current_id();
    loop {
        // Each in turn: one that never stops does not keep the others out.
        // SAFETY: jinxed runs one task at a time.
        let first = unsafe { LAST } + 1;
        for i in (first..first + MAX).map(|i| i % MAX) {
            let c = conns()[i];
            if c.task != me {
                continue;
            }
            let c = &mut conns()[i];
            let (mut many, had) = (false, c.n);
            let took = sock::take(c.sock, c.gen, buf, |f| match c.files.get_mut(c.n) {
                Some(place) => {
                    *place = f;
                    c.n += 1;
                }
                None => many = true,
            });
            // It sends files nobody asked for: it is not listened to.
            let Some(n) = (if many { Some(0) } else { took }) else { continue };
            // SAFETY: as above.
            unsafe { LAST = i };
            let files = c.n - had;
            if n == 0 {
                conns()[i] = FREE;
                io::collect();
            }
            return Next::Bytes(i, files, n);
        }
        // SAFETY: as above.
        let session = unsafe { &mut *addr_of_mut!(SESSION) };
        if session.0 != me && !super::answers(me) {
            return Next::Ended;
        }
        if sched::now_ms() >= until {
            session.1 = session.0 == me && !conns().iter().any(|c| c.task == me);
            return if session.1 { Next::Ended } else { Next::Late };
        }
        if ui::notes::has_event(me) {
            return Next::Late;
        }
        for c in conns().iter().filter(|c| c.task == me) {
            sock::watch(c.sock);
        }
        sched::block(Some(until));
        io::unwatch(sched::current_slot());
    }
}

/// Sends what connection `i` has room for; `None` if it is not the running
/// program's.
pub fn send(i: usize, data: &[u8]) -> Option<usize> {
    let c = conns().get(i).filter(|c| c.task == sched::current_id())?;
    Some(sock::give(c.sock, c.gen, data))
}

/// The group of the program at the other end of the running program's
/// connection `i`, if some of it is left.
pub fn group(i: usize) -> Option<u32> {
    let c = conns().get(i).filter(|c| c.task == sched::current_id())?;
    (sched::group_size(c.group) > 0).then_some(c.group)
}

/// The first file connection `i` sent that was not used yet, for what `op`
/// says. 0: the path of what it names goes in `buf`, for its length, with
/// `1 << 32` if the program may change it; 1: `buf` is written to it (a pipe or a
/// socket, as much as it has room for), and it is closed; 2: it is closed.
/// 3: the connection is over, whatever it still sends.
pub fn file(i: usize, op: u32, buf: &mut [u8]) -> Option<usize> {
    if op == 3 {
        *conns().get_mut(i).filter(|c| c.task == sched::current_id())? = FREE;
        io::collect();
        return Some(0);
    }
    let c = conns().get_mut(i).filter(|c| c.n > 0 && c.task == sched::current_id())?;
    let f = c.files[0];
    if op == 0 {
        let (Fd::File { open } | Fd::Dir { open }) = f else { return None };
        let path = opens::get(open).path;
        let view = super::all().find_map(|l| l.view.filter(|v| v.bus == c.task));
        // An application that ended meanwhile changes nothing.
        let may = (view.is_some() || !super::answers(c.task) && serves(c.task)) && super::files::may_change(view, path.as_str());
        buf.get_mut(..path.as_str().len())?.copy_from_slice(path.as_str().as_bytes());
        return Some(path.as_str().len() | (may as usize) << 32);
    }
    let n = match f {
        Fd::Pipe { id, gen, write: true, .. } if op == 1 => pipe::put(id, gen, buf),
        Fd::Sock { id, gen, .. } if op == 1 => sock::give(id, gen, buf),
        _ => 0,
    };
    c.files.copy_within(1..c.n, 0);
    c.n -= 1;
    io::collect();
    Some(n)
}

/// Does a file that waits here match `f`?
pub fn carries(mut f: impl FnMut(&Fd) -> bool) -> bool {
    conns().iter().filter(|c| c.task != 0).any(|c| c.files[..c.n].iter().any(&mut f))
}

/// Task `id` ended: whoever talked to it hears so. True if it was the
/// session's.
pub fn ended(id: u32) -> bool {
    let mut any = false;
    for c in conns().iter_mut().filter(|c| id != 0 && c.task == id) {
        *c = FREE;
        any = true;
    }
    if any {
        io::collect();
    }
    // SAFETY: jinxed runs one task at a time.
    let session = unsafe { &mut *addr_of_mut!(SESSION) };
    let its = id != 0 && session.0 == id;
    if its {
        *session = (0, false);
    }
    its
}

/// The ends kept here are in use.
pub fn mark(seen: &mut Seen) {
    for c in conns().iter().filter(|c| c.task != 0) {
        if sock::gen_of(c.sock) == Some(c.gen) {
            seen.sock(c.sock as usize);
        }
        for f in &c.files[..c.n] {
            seen.mark(f);
        }
    }
}
