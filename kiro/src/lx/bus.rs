//! The message bus of a program kept apart (D-Bus). What connects to `BUS`
//! in a view with one talks to the jiro program that started it: `flat`,
//! which answers for the desktop (`SYS_BUS_NEXT`, `SYS_BUS_SEND`). kiro only
//! carries bytes; it reads none.

use core::ptr::addr_of_mut;

use kiro::linux::abi::{EAGAIN, ECONNREFUSED};
use kiro::linux::view::View;

use super::io::{self, Seen};
use super::sock;
use crate::sched;

const MAX: usize = 32;
/// Connections one view may have: the others keep some.
const EACH: usize = 8;

#[derive(Clone, Copy)]
struct Conn {
    /// Who answers (its task); 0: free.
    task: u32,
    /// Its end of the connection.
    sock: u8,
    gen: u16,
}

static mut CONNS: [Conn; MAX] = [Conn { task: 0, sock: 0, gen: 0 }; MAX];

fn conns() -> &'static mut [Conn; MAX] {
    // SAFETY: kiro runs one task at a time.
    unsafe { &mut *addr_of_mut!(CONNS) }
}

/// A program of `view` connected: `sock` is the other end.
pub fn connect(view: &View, sock: u8, gen: u16) -> Result<(), i64> {
    if sched::slot_of(view.bus).is_none() {
        return Err(-ECONNREFUSED);
    }
    if conns().iter().filter(|c| c.task == view.bus).count() >= EACH {
        return Err(-EAGAIN);
    }
    *conns().iter_mut().find(|c| c.task == 0).ok_or(-EAGAIN)? = Conn { task: view.bus, sock, gen };
    sched::wake_slot(sched::slot_of(view.bus).unwrap_or(0));
    Ok(())
}

pub enum Next {
    /// So many bytes of this connection; 0: it is over, and its number free.
    Bytes(usize, usize),
    /// The task named ended.
    Ended,
    Late,
}

/// What comes next for the running program, until `until`; `child` is a
/// task it started.
pub fn next(buf: &mut [u8], until: u64, child: u32) -> Next {
    static mut LAST: usize = 0;
    let me = sched::current_id();
    loop {
        // Each in turn: one that never stops does not keep the others out.
        // SAFETY: kiro runs one task at a time.
        let first = unsafe { LAST } + 1;
        for i in (first..first + MAX).map(|i| i % MAX) {
            let c = conns()[i];
            if c.task != me {
                continue;
            }
            let Some(n) = sock::take(c.sock, c.gen, buf) else { continue };
            // SAFETY: as above.
            unsafe { LAST = i };
            if n == 0 {
                conns()[i].task = 0;
                io::collect();
            }
            return Next::Bytes(i, n);
        }
        if sched::has_ended(child) {
            return Next::Ended;
        }
        if sched::now_ms() >= until {
            return Next::Late;
        }
        for c in conns().iter().filter(|c| c.task == me) {
            sock::watch(c.sock);
        }
        sched::block_for(child, until);
        io::unwatch(sched::current_slot());
    }
}

/// Sends what connection `i` has room for; `None` if it is not the running
/// program's.
pub fn send(i: usize, data: &[u8]) -> Option<usize> {
    let c = conns().get(i).filter(|c| c.task == sched::current_id())?;
    Some(sock::give(c.sock, c.gen, data))
}

/// Task `id` ended: whoever talked to it hears so.
pub fn ended(id: u32) {
    let mut any = false;
    for c in conns().iter_mut().filter(|c| id != 0 && c.task == id) {
        c.task = 0;
        any = true;
    }
    if any {
        io::collect();
    }
}

/// The ends kept here are in use.
pub fn mark(seen: &mut Seen) {
    for c in conns().iter().filter(|c| c.task != 0) {
        if sock::gen_of(c.sock) == Some(c.gen) {
            seen.sock(c.sock as usize);
        }
    }
}
