//! What all of a Linux program's files share: whether one is ready
//! (`poll`, `epoll`), waiting for it, and freeing what nothing holds.
//!
//! Pipes, sockets (Unix and IPv4), memfds, epoll lists, eventfds,
//! timerfds and open or mapped files have no counts of their holders. `collect` looks at every
//! program's files and shared mappings, at the files sockets carry and at
//! what the compositor keeps, and frees the rest. Nothing can be forgotten when a program is
//! stopped halfway through a call.

use core::sync::atomic::{AtomicBool, Ordering};

use jinxed::linux::fds::Fd;
use jinxed::linux::opens;
use jinxed::linux::vma::Kind;

use super::{bus, drm, epoll, event, inet, mapped, memfd, mq, notify, pad, pipe, pty, signal, snd, sock, Lx};
use crate::{compositor, sched};

pub const POLLIN: i16 = 0x1;
pub const POLLPRI: i16 = 0x2;
pub const POLLOUT: i16 = 0x4;
pub const POLLHUP: i16 = 0x10;
pub const POLLNVAL: i16 = 0x20;
pub const POLLRDHUP: i16 = 0x2000;

/// What some holder still holds, by id.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    pipes: [u64; 4],
    socks: [u64; sock::MAX / 64],
    inets: [u64; 2],
    mems: [u64; memfd::MAX / 64],
    eps: [u64; epoll::MAX / 64],
    events: [u64; event::MAX / 64],
    timers: [u64; event::MAX / 64],
    notify: u64,
    queues: u64,
    snd: u64,
    drm: u64,
    camera: Option<u32>,
    /// Terminals: the masters, and the other ends.
    ptys: [u64; 2],
    opens: opens::Set,
    mapped: [u64; mapped::MAX / 64],
}

fn bit(set: &mut [u64], i: usize) {
    set[i / 64] |= 1 << (i % 64);
}

fn has(set: &[u64], i: usize) -> bool {
    set.get(i / 64).is_some_and(|w| w & (1 << (i % 64)) != 0)
}

impl Seen {
    /// Marks what file `f` holds (if it is the live object, not an older
    /// one that had the same id).
    pub fn mark(&mut self, f: &Fd) {
        match *f {
            Fd::File { open } | Fd::Dir { open } => bit(&mut self.opens, open as usize),
            Fd::Pipe { id, gen, .. } | Fd::Fifo { id, gen, .. } if pipe::gen_of(id) == Some(gen) => bit(&mut self.pipes, id as usize),
            Fd::Sock { id, gen, .. } if sock::gen_of(id) == Some(gen) => bit(&mut self.socks, id as usize),
            Fd::Inet { id, gen, .. } if inet::gen_of(id) == Some(gen) => bit(&mut self.inets, id as usize),
            Fd::Mem { id, gen, .. } => self.mem_held(id, gen),
            Fd::Pty { id, gen, master, .. } if pty::gen_of(id) == Some(gen) => bit(&mut self.ptys[!master as usize..], id as usize),
            Fd::Epoll { id, gen } if epoll::gen_of(id) == Some(gen) => bit(&mut self.eps, id as usize),
            Fd::Event { id, gen, .. } if event::event_gen(id) == Some(gen) => bit(&mut self.events, id as usize),
            Fd::Timer { id, gen, .. } if event::timer_gen(id) == Some(gen) => bit(&mut self.timers, id as usize),
            Fd::Notify { id, gen, .. } if notify::gen_of(id) == Some(gen) => bit(core::slice::from_mut(&mut self.notify), id as usize),
            Fd::Queue { id, gen, .. } if mq::gen_of(id) == Some(gen) => bit(core::slice::from_mut(&mut self.queues), id as usize),
            Fd::Pcm { id, gen, .. } if snd::gen_of(id) == Some(gen) => bit(core::slice::from_mut(&mut self.snd), id as usize),
            Fd::Drm { id, gen, .. } if drm::gen_of(id) == Some(gen) => bit(core::slice::from_mut(&mut self.drm), id as usize),
            Fd::Camera { open, .. } if crate::camera::file() == Some(open) => self.camera = Some(open),
            _ => {}
        }
    }

    pub fn mem_held(&mut self, id: u8, gen: u16) {
        if memfd::gen_of(id) == Some(gen) {
            bit(&mut self.mems, id as usize);
        }
    }

    pub fn sock(&mut self, id: usize) -> bool {
        bit(&mut self.socks, id);
        true
    }

    pub fn has_sock(&self, id: usize) -> bool {
        has(&self.socks, id)
    }
    pub fn inet(&mut self, id: usize) {
        bit(&mut self.inets, id);
    }
    pub fn has_inet(&self, id: usize) -> bool {
        has(&self.inets, id)
    }
    pub fn pipe(&self, id: usize) -> bool {
        has(&self.pipes, id)
    }
    pub fn mem(&self, id: usize) -> bool {
        has(&self.mems, id)
    }
    pub fn ep(&self, id: usize) -> bool {
        has(&self.eps, id)
    }
    pub fn event(&self, id: usize) -> bool {
        has(&self.events, id)
    }
    pub fn notify(&self, id: usize) -> bool {
        has(&[self.notify], id)
    }
    pub fn queue(&self, id: usize) -> bool {
        has(&[self.queues], id)
    }
    pub fn snd(&self, id: usize) -> bool {
        has(&[self.snd], id)
    }
    pub fn drm(&self, id: usize) -> bool {
        has(&[self.drm], id)
    }

    /// The master of terminal `id`, and its other end.
    pub fn pty(&self, id: usize) -> (bool, bool) {
        (has(&self.ptys[..1], id), has(&self.ptys[1..], id))
    }
    pub fn timer(&self, id: usize) -> bool {
        has(&self.timers, id)
    }
}

/// A file was dropped somewhere (by a socket read with no room for it).
static DIRTY: AtomicBool = AtomicBool::new(false);

pub fn dirty() {
    DIRTY.store(true, Ordering::Relaxed);
}

pub fn collect_if_needed() {
    if DIRTY.swap(false, Ordering::Relaxed) {
        collect();
    }
}

fn seen() -> Seen {
    let mut seen = Seen {
        pipes: [0; 4], socks: [0; sock::MAX / 64], inets: [0; 2], mems: [0; memfd::MAX / 64], eps: [0; epoll::MAX / 64], events: [0; event::MAX / 64], timers: [0; event::MAX / 64], notify: 0, queues: 0, snd: 0, drm: 0, camera: None, ptys: [0; 2],
        opens: [0; opens::MAX / 64], mapped: [0; mapped::MAX / 64],
    };
    for lx in super::all() {
        for (f, _) in lx.fds.all() {
            seen.mark(&f);
        }
        for v in lx.vmas.all() {
            if let Some((mem, gen)) = v.kind.memfd() {
                seen.mem_held(mem, gen);
            }
            if let Kind::File { file, .. } = v.kind {
                bit(&mut seen.mapped, file as usize);
            }
        }
    }
    inet::mark(&mut seen);
    compositor::mark(&mut seen);
    bus::mark(&mut seen);
    // What the sockets held carry, and what those carry...: until nothing
    // new is found (each round finds another socket, or ends).
    loop {
        let before = seen;
        sock::mark(&mut seen);
        if seen == before {
            break;
        }
    }
    seen
}

/// Frees what nothing holds, and wakes whoever waits on what remains (an
/// end of it may have closed). Call after files are closed.
pub fn collect() {
    DIRTY.store(false, Ordering::Relaxed);
    // Freeing a socket drops the files it carried: a second look frees
    // those too.
    for _ in 0..2 {
        let s = seen();
        let freed = sock::sweep(&s);
        super::shared::sweep(&s);
        inet::sweep(&s);
        pipe::sweep(&s);
        epoll::sweep(&s);
        event::sweep(&s);
        notify::sweep(&s);
        mq::sweep(&s);
        // Before the memory they play from.
        snd::sweep(&s);
        drm::sweep(&s);
        crate::camera::sweep(s.camera);
        memfd::sweep(&s);
        pty::sweep(&s);
        super::opens::sweep(&s.opens);
        mapped::sweep(|i| has(&s.mapped, i));
        if !freed {
            break;
        }
    }
    sock::wake_all();
    inet::wake_all();
}

/// Does a program have `f` open, or a socket carry it? (A look at every
/// file of every program: once a call, not once a file.)
pub fn held(f: &Fd) -> bool {
    super::all().any(|lx| lx.fds.all().any(|(o, _)| o.same(f))) || sock::carries(|o| o.same(f))
}

/// Is `f` still the object it named (not freed, its id not taken again)?
pub fn alive(f: &Fd) -> bool {
    match *f {
        Fd::Pipe { id, gen, .. } | Fd::Fifo { id, gen, .. } => pipe::gen_of(id) == Some(gen),
        Fd::Sock { id, gen, .. } => sock::gen_of(id) == Some(gen),
        Fd::Inet { id, gen, .. } => inet::gen_of(id) == Some(gen),
        Fd::Mem { id, gen, .. } => memfd::gen_of(id) == Some(gen),
        Fd::Epoll { id, gen } => epoll::gen_of(id) == Some(gen),
        Fd::Event { id, gen, .. } => event::event_gen(id) == Some(gen),
        Fd::Timer { id, gen, .. } => event::timer_gen(id) == Some(gen),
        Fd::Notify { id, gen, .. } => notify::gen_of(id) == Some(gen),
        Fd::Queue { id, gen, .. } => mq::gen_of(id) == Some(gen),
        Fd::Pcm { id, gen, .. } => snd::gen_of(id) == Some(gen),
        Fd::Drm { id, gen, .. } => drm::gen_of(id) == Some(gen),
        Fd::Pty { id, gen, .. } => id == pty::JYU || pty::gen_of(id) == Some(gen),
        _ => true,
    }
}

/// `poll` events of the file `f`; `depth` stops epoll lists that watch
/// each other.
pub fn of(lx: &mut Lx, f: &Fd, depth: u32) -> i16 {
    match *f {
        Fd::Tty | Fd::Pty { .. } => pty::events(f),
        Fd::Pipe { id, gen, write, .. } => pipe::events(id, gen, write),
        Fd::Fifo { id, gen, .. } => pipe::events(id, gen, false) | pipe::events(id, gen, true),
        Fd::Sock { id, gen, .. } => sock::events(id, gen),
        Fd::Inet { id, gen, .. } => inet::events(id, gen),
        Fd::Event { id, gen, .. } => event::event_events(id, gen),
        Fd::Timer { id, gen, .. } => event::timer_events(id, gen),
        Fd::Notify { id, gen, .. } => notify::events(id, gen),
        Fd::Queue { id, gen, .. } => mq::events(id, gen),
        Fd::Pcm { id, gen, .. } => snd::events(id, gen),
        Fd::Ctl { seen, .. } => snd::volume_events(seen),
        Fd::Camera { open, .. } => super::video::events(open),
        Fd::Signals { mask, .. } => if signal::ready(lx, mask) { POLLIN } else { 0 },
        Fd::Input { id, gen, seen, .. } => pad::events(id, gen, seen),
        Fd::Epoll { id, gen } => epoll::events(lx, id, gen, depth),
        // It tells nothing by itself.
        Fd::Drm { .. } => 0,
        Fd::Pid { id, .. } => if super::jobs::is_over(id) { POLLIN } else { 0 },
        Fd::Free => POLLNVAL,
        _ => POLLIN | POLLOUT,
    }
}

/// Counts changes to pipes, sockets, eventfds and timerfds (for
/// edge-triggered `epoll`).
static CHANGES: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);

/// Something a program may wait on changed.
pub fn changed() {
    CHANGES.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
}

pub fn changes() -> u32 {
    CHANGES.load(core::sync::atomic::Ordering::Relaxed)
}

/// The running task wants to hear when file `f` changes.
pub fn watch(lx: &mut Lx, f: &Fd, depth: u32) {
    match *f {
        Fd::Tty | Fd::Pty { .. } => pty::watch(f),
        Fd::Pipe { id, .. } | Fd::Fifo { id, .. } => pipe::watch(id),
        Fd::Sock { id, .. } => sock::watch(id),
        Fd::Inet { id, .. } => inet::watch(id),
        Fd::Event { id, .. } => event::watch_event(id),
        Fd::Timer { id, .. } => event::watch_timer(id),
        Fd::Notify { id, .. } => notify::watch(id),
        Fd::Queue { id, .. } => mq::watch(id),
        Fd::Pcm { id, .. } => snd::watch(id),
        Fd::Ctl { .. } => snd::watch_volume(),
        Fd::Camera { .. } => super::video::watch(),
        Fd::Signals { mask, .. } => signal::watch(mask),
        Fd::Pid { .. } => super::jobs::watch(),
        Fd::Input { .. } => pad::watch(),
        Fd::Epoll { id, gen } => epoll::watch(lx, id, gen, depth),
        _ => {}
    }
}

/// When file `f` becomes ready by itself (a timerfd), in jinxed's ms.
pub fn deadline(lx: &mut Lx, f: &Fd, depth: u32) -> Option<u64> {
    match *f {
        Fd::Timer { id, gen, .. } => event::timer_deadline(id, gen),
        Fd::Epoll { id, gen } => epoll::deadline(lx, id, gen, depth),
        _ => None,
    }
}

/// The task in `slot` waits for nothing anymore.
pub fn unwatch(slot: usize) {
    pipe::ended(slot);
    pty::ended(slot);
    sock::ended(slot);
    inet::ended(slot);
    event::ended(slot);
    notify::ended(slot);
    mq::ended(slot);
    snd::ended(slot);
    super::video::ended(slot);
    signal::unwatch(slot);
    pad::ended(slot);
    epoll::ended(slot);
    super::jobs::unwatch(slot);
}

/// Blocks the running task until something it watches changes, or
/// `until` (jinxed's ms). Err(EINTR): a signal came first.
pub fn wait(until: Option<u64>) -> Result<(), i64> {
    let r = super::signal::block(until);
    unwatch(sched::current_slot());
    r
}

/// The earlier of two deadlines.
pub fn earlier(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, None) => x,
        (None, y) => y,
    }
}
