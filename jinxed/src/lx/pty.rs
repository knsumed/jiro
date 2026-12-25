//! The terminals of Linux programs: jyu's own (`JYU`; `tty` brings its keys
//! and shows what is written), and pseudo-terminals (`/dev/ptmx`), whose
//! other end, the master, a program holds: tmux, or an editor's shell.
//!
//! What is typed, line by line or not, is `jinxed::linux::tty`. Here are the
//! files on both ends, who waits for what, and the processes a terminal
//! belongs to: one session, of which one group is in front. The others are
//! stopped (SIGTTIN, SIGTTOU) when they read it or change it.

use core::ptr::addr_of_mut;

use jinxed::linux::abi::{winsize, EAGAIN, EBADF, EFAULT, EINTR, EINVAL, EIO, EMFILE, ENOENT, ENOMEM, ENOSPC, ENOTTY, ENXIO, EPERM, O_CLOEXEC};
use jinxed::linux::fds::Fd;
use jinxed::linux::pending::{SIGCONT, SIGHUP, SIGTTIN, SIGTTOU, SIGWINCH};
use jinxed::linux::tty::{Termios, Tty, COOKED, TERMIOS, TERMIOS2};
use jinxed::linux::view::View;
use jinxed::memory::PAGE;
use jinxed::tasks::Slots;

use super::io::{self, Seen, POLLHUP, POLLIN, POLLOUT, POLLPRI};
use super::mem::user;
use super::{signal, tty, Lx};
use crate::{console, process, sched};

/// jyu's terminal. `/dev/pts/N` is number N + 1.
pub const JYU: u8 = 0;
/// Terminals in all (`Seen` has a bit for each end).
const MAX: usize = 64;
/// What a program wrote and the master has not read yet, at most.
const OUT: usize = 4096;
const O_NOCTTY: u64 = 0o400;
const O_NONBLOCK: u64 = 0o4000;
/// Free frames jinxed keeps for itself.
const RESERVE: u64 = 1024;

/// All zeros but `tty` when new.
pub struct Term {
    pub tty: Tty,
    /// Task slots waiting for it to change.
    waiters: Slots,
    out: Ring,
    /// Some program holds this end; the other one was opened once.
    master: bool,
    slave: bool,
    opened: bool,
    /// Its other end cannot be opened yet (`TIOCSPTLCK`).
    locked: bool,
    /// The master is told with each read what changed (`TIOCPKT`): what it
    /// was not told yet.
    packet: Option<u8>,
    /// The view of the program that made it (`Lx::view`): it is not there
    /// for programs that see another tree.
    view: usize,
}

/// What a master in packet mode is told: the other end flushed its input or
/// its output; Ctrl+S and Ctrl+Q hold the output no more, or do again.
const PKT_FLUSHREAD: u8 = 1;
const PKT_FLUSHWRITE: u8 = 2;
const PKT_NOSTOP: u8 = 16;
const PKT_DOSTOP: u8 = 32;

impl Term {
    fn tell(&mut self, what: u8) {
        if let Some(p) = &mut self.packet {
            *p |= what;
            if what & (PKT_NOSTOP | PKT_DOSTOP) != 0 {
                *p &= !(PKT_NOSTOP | PKT_DOSTOP) | what;
            }
        }
    }
}

struct Ring {
    bytes: [u8; OUT],
    start: usize,
    len: usize,
}

impl Ring {
    /// What does not fit is lost.
    fn put(&mut self, data: &[u8]) {
        for &b in data.iter().take(OUT - self.len) {
            self.bytes[(self.start + self.len) % OUT] = b;
            self.len += 1;
        }
    }

    fn take(&mut self, to: &mut [u8]) {
        for b in to {
            *b = self.bytes[self.start];
            self.start = (self.start + 1) % OUT;
            self.len -= 1;
        }
    }
}

const PAGES: u64 = (core::mem::size_of::<Term>() as u64).div_ceil(PAGE);

/// Where each terminal is (0: none), and how many had its number: files of
/// an older one find nothing.
static mut TERMS: [(u64, u16); MAX] = [(0, 0); MAX];

fn terms() -> &'static mut [(u64, u16); MAX] {
    // SAFETY: one CPU, and jinxed is not preempted.
    unsafe { &mut *addr_of_mut!(TERMS) }
}

pub fn term(id: u8) -> Option<&'static mut Term> {
    let at = terms().get(id as usize)?.0;
    // SAFETY: frames of its own, filled by `make`, until `sweep` frees them;
    // no one keeps the borrow across a switch.
    (at != 0).then(|| unsafe { &mut *(at as *mut Term) })
}

pub fn gen_of(id: u8) -> Option<u16> {
    terms().get(id as usize).filter(|t| t.0 != 0).map(|t| t.1)
}

fn make(id: u8) -> Option<&'static mut Term> {
    let at = process::frames().alloc_contiguous(PAGES)?;
    // SAFETY: fresh, identity-mapped frames; `Term` is valid as zeros but
    // for `tty`, which is written.
    unsafe {
        core::ptr::write_bytes(at as *mut u8, 0, (PAGES * PAGE) as usize);
        addr_of_mut!((*(at as *mut Term)).tty).write(Tty::new());
        addr_of_mut!((*(at as *mut Term)).packet).write(None);
    }
    terms()[id as usize].0 = at;
    renew(id);
    term(id)
}

/// The files for terminal `id` so far name nothing any more.
pub fn renew(id: u8) {
    let gen = &mut terms()[id as usize].1;
    // 0 is never one: `Lx::tty` of a program with no terminal.
    *gen = gen.checked_add(1).unwrap_or(1);
}

/// jyu's terminal, made when first needed. `None`: no memory for it.
pub fn jyu() -> Option<&'static mut Term> {
    term(JYU).or_else(|| make(JYU))
}

/// A file of a terminal, as a program holds it.
#[derive(Clone, Copy)]
struct End {
    id: u8,
    gen: u16,
    master: bool,
    nonblock: bool,
}

fn end(f: &Fd) -> Option<End> {
    match *f {
        // A program that is not in front has none to read from.
        Fd::Tty => Some(End { id: JYU, gen: if tty::is_front() { terms()[0].1 } else { 0 }, master: false, nonblock: false }),
        Fd::Pty { id, gen, master, nonblock } => Some(End { id, gen, master, nonblock }),
        _ => None,
    }
}

fn live(e: End) -> Option<&'static mut Term> {
    term(e.id).filter(|_| terms()[e.id as usize].1 == e.gen)
}

/// `f` as it is sent to another program (tmux's server gets its client's):
/// jyu's terminal is lent as long as the one that sends it is in front.
pub fn handed(f: Fd) -> Fd {
    if f == Fd::Tty && tty::is_front() { unblocked(f, false) } else { f }
}

/// jyu's `f` with a mark of its own for O_NONBLOCK.
pub fn unblocked(f: Fd, nonblock: bool) -> Fd {
    match end(&f) {
        Some(e) => Fd::Pty { id: e.id, gen: e.gen, master: e.master, nonblock },
        None => f,
    }
}

/// The number of `/dev/pts/N`, if `f` is that end of it.
pub fn number(f: &Fd) -> Option<u8> {
    end(f).filter(|e| e.id != JYU && !e.master).map(|e| e.id - 1)
}

/// Is there a `/dev/pts/n` for a program with this view?
pub fn exists(view: Option<&View>, n: u8) -> bool {
    n < MAX as u8 - 1 && term(n + 1).is_some_and(|t| t.view == key(view))
}

fn key(view: Option<&View>) -> usize {
    view.map_or(0, |v| v as *const _ as usize)
}

/// The terminal of a program's session: its device number, and the group in
/// front there.
pub fn told(lx: &Lx) -> Option<(u64, i64)> {
    let (id, gen) = lx.tty;
    // jyu's stays the terminal of one that is no longer in front.
    let t = term(id).filter(|_| gen != 0 && (id == JYU || gen_of(id) == Some(gen)))?;
    Some((if id == JYU { 0x501 } else { 0x8800 + id as u64 - 1 }, t.tty.group as i64))
}

pub fn wake(t: &mut Term) {
    io::changed();
    for slot in t.waiters.iter() {
        sched::wake_slot(slot);
    }
}

/// The task in `slot` waits for no terminal anymore.
pub fn ended(slot: usize) {
    for id in 0..MAX as u8 {
        if let Some(t) = term(id) {
            t.waiters.remove(slot);
        }
    }
}

/// Does a program wait for keys from terminal `id`?
pub fn awaited(id: u8) -> bool {
    term(id).is_some_and(|t| !t.waiters.is_empty())
}

pub fn watch(f: &Fd) {
    if let Some(t) = end(f).and_then(live) {
        t.waiters.add(sched::current_slot());
    }
}

/// `open` of `/dev/ptmx`.
pub fn open_master(lx: &mut Lx, flags: u64) -> Result<Fd, i64> {
    let id = (1..MAX).find(|&i| terms()[i].0 == 0).ok_or(-ENOSPC)? as u8;
    if process::frames().free_count() < RESERVE {
        return Err(-ENOMEM);
    }
    let t = make(id).ok_or(-ENOMEM)?;
    (t.master, t.locked, t.view) = (true, true, key(lx.view));
    Ok(Fd::Pty { id, gen: terms()[id as usize].1, master: true, nonblock: flags & O_NONBLOCK != 0 })
}

/// `open` of `/dev/pts/n`.
pub fn open_slave(lx: &mut Lx, n: u8, flags: u64) -> Result<Fd, i64> {
    if !exists(lx.view, n) {
        return Err(-ENOENT);
    }
    let id = n + 1;
    let t = term(id).ok_or(-ENOENT)?;
    if t.locked || !t.master {
        return Err(-EIO);
    }
    (t.slave, t.opened) = (true, true);
    if flags & O_NOCTTY == 0 && lx.sid() == lx.leader && own(lx).is_none() && t.tty.session == 0 {
        take(lx, id, t);
    }
    Ok(Fd::Pty { id, gen: terms()[id as usize].1, master: false, nonblock: flags & O_NONBLOCK != 0 })
}

/// Terminal `id` is that of the session `lx` leads from now on.
fn take(lx: &mut Lx, id: u8, t: &mut Term) {
    lx.tty = (id, terms()[id as usize].1);
    (t.tty.session, t.tty.group) = (lx.sid(), lx.pgid());
}

/// The terminal the program belongs to.
fn own(lx: &Lx) -> Option<End> {
    let e = End { id: lx.tty.0, gen: lx.tty.1, master: false, nonblock: false };
    live(e).filter(|t| t.tty.session == lx.sid()).map(|_| e)
}

/// `open` of `/dev/tty`.
pub fn open_own(lx: &Lx, flags: u64) -> Result<Fd, i64> {
    let e = own(lx).ok_or(-ENXIO)?;
    let nonblock = flags & O_NONBLOCK != 0;
    if e.id == JYU && !nonblock {
        return Ok(Fd::Tty);
    }
    let t = live(e).ok_or(-ENXIO)?;
    t.slave = true;
    Ok(Fd::Pty { id: e.id, gen: e.gen, master: false, nonblock })
}

/// The leader of a session ended, or gave up its terminal: who is in front
/// there hears it (SIGHUP). Not on jyu's: what `run` started and left
/// behind goes on.
pub fn left(lx: &mut Lx) {
    if let Some(e) = own(lx).filter(|e| e.id != JYU && lx.sid() == lx.leader) {
        hang_up(e.id);
    }
    lx.tty = (0, 0);
}

fn hang_up(id: u8) {
    let Some(t) = term(id) else { return };
    let group = core::mem::take(&mut t.tty.group);
    t.tty.session = 0;
    if group != 0 {
        signal::to_group(group, SIGHUP, false);
        signal::to_group(group, SIGCONT, false);
    }
}

/// Frees the terminals nobody holds; an end that closed is told to the
/// other. `io::collect` calls it.
pub fn sweep(seen: &Seen) {
    for id in 1..MAX as u8 {
        let Some(t) = term(id) else { continue };
        let (master, slave) = seen.pty(id as usize);
        if (master, slave) == (t.master, t.slave) {
            continue;
        }
        let gone = t.master && !master;
        (t.master, t.slave) = (master, slave);
        wake(t);
        if gone {
            // The session's leader, and who is in front.
            if t.tty.session != t.tty.group {
                signal::to_group(t.tty.session, SIGHUP, false);
                signal::to_group(t.tty.session, SIGCONT, false);
            }
            hang_up(id);
        }
        if !master && !slave {
            process::frames().free_contiguous(terms()[id as usize].0, PAGES);
            terms()[id as usize].0 = 0;
        }
    }
}

/// Waits until the program may do what it does to terminal `e`: its group
/// is in front. Else `sig` stops it (the group), and it goes on from here
/// when it is told to.
fn in_front(lx: &mut Lx, e: End, sig: u32) -> Result<(), i64> {
    loop {
        // Stopped while it waited: what is typed now is for others.
        signal::park(lx, || !super::ptrace::traced(sched::current_slot()));
        let Some(t) = live(e) else { return Ok(()) };
        if e.master || lx.tty != (e.id, e.gen) || t.tty.session != lx.sid() || t.tty.group == lx.pgid() || t.tty.group == 0 {
            return Ok(());
        }
        let deaf = signal::refuses(lx, sig);
        if deaf && sig == SIGTTOU {
            return Ok(());
        }
        if deaf || signal::orphaned(lx.pgid(), lx.sid()) {
            return Err(-EIO);
        }
        signal::to_group(lx.pgid(), sig, false);
        if !lx.stopped || signal::interrupted() {
            return Err(-EINTR);
        }
    }
}

/// Blocks the running task until `t` changes, a signal comes or `until`.
fn wait(e: End, until: Option<u64>) -> Result<(), i64> {
    let me = sched::current_slot();
    if let Some(t) = live(e) {
        t.waiters.add(me);
    }
    let r = signal::block(until);
    if let Some(t) = live(e) {
        t.waiters.remove(me);
    }
    r
}

pub fn read(lx: &mut Lx, root: u64, f: &Fd, buf: u64, len: u64) -> Result<i64, i64> {
    let e = end(f).ok_or(-EBADF)?;
    if len == 0 {
        return Ok(0);
    }
    let start = sched::now_ms();
    // How much there was, and since when (VTIME counts between two bytes).
    let (mut had, mut since) = (0, start);
    loop {
        in_front(lx, e, SIGTTIN)?;
        let Some(t) = live(e) else { return if e.id == JYU { Ok(0) } else { Err(-EIO) } };
        let mut until = None;
        if e.master {
            if let Some(news) = t.packet.filter(|&p| p != 0 || t.out.len > 0) {
                let n = if news == 0 { t.out.len.min(len as usize - 1) } else { 0 };
                let to = user(lx, root, buf, n as u64 + 1, true).ok_or(-EFAULT)?;
                to[0] = news;
                t.out.take(&mut to[1..]);
                t.packet = Some(0);
                wake(t);
                return Ok(n as i64 + 1);
            }
            if t.out.len > 0 {
                let n = t.out.len.min(len as usize);
                t.out.take(user(lx, root, buf, n as u64, true).ok_or(-EFAULT)?);
                wake(t);
                return Ok(n as i64);
            }
            if t.opened && !t.slave {
                return Err(-EIO);
            }
        } else {
            if e.id != JYU && !t.master {
                return Ok(0);
            }
            if e.id == JYU {
                tty::listens();
            }
            let now = sched::now_ms();
            let have = t.tty.waiting();
            if have != had {
                (had, since) = (have, now);
            }
            let (least, time) = t.tty.termios().wait();
            let bytes = !t.tty.termios().canonical();
            until = match (least, time) {
                _ if !bytes => None,
                (0, _) => Some(start + time),
                (_, 1..) if have > 0 => Some(since + time),
                _ => None,
            };
            let over = until.is_some_and(|u| u <= now);
            let enough = if bytes { least.min(len as usize).max(1) } else { 1 };
            if have >= enough || have > 0 && (over || e.nonblock) {
                let n = have.min(len as usize) as u64;
                let n = t.tty.read(user(lx, root, buf, n, true).ok_or(-EFAULT)?);
                wake(t);
                if e.id == JYU {
                    tty::more();
                }
                return Ok(n as i64);
            }
            if over {
                return Ok(0);
            }
        }
        if e.nonblock {
            return Err(-EAGAIN);
        }
        wait(e, until)?;
    }
}

/// Pieces written since the others last ran, by all calls: `writev` makes
/// many.
static mut PIECES: u32 = 0;

pub fn write(lx: &mut Lx, root: u64, f: &Fd, buf: u64, len: u64) -> Result<i64, i64> {
    let e = end(f).ok_or(-EBADF)?;
    user(lx, root, buf, len, false).ok_or(-EFAULT)?;
    let mut done = 0;
    // The program may unmap `buf` while it waits: a piece at a time, looked
    // up each time.
    let mut piece = [0u8; 256];
    while done < len {
        let n = (len - done).min(piece.len() as u64) as usize;
        piece[..n].copy_from_slice(user(lx, root, buf + done, n as u64, false).ok_or(-EFAULT)?);
        match put(lx, e, &piece[..n]) {
            Ok(0) if e.nonblock && done > 0 => break,
            Ok(0) if e.nonblock => return Err(-EAGAIN),
            Ok(0) => match wait(e, None) {
                Err(_) if done > 0 => break,
                r => r?,
            },
            Ok(k) => {
                done += k as u64;
                // SAFETY: one CPU, and jinxed is not preempted.
                let pieces = unsafe { &mut *addr_of_mut!(PIECES) };
                *pieces += 1;
                // A full screen takes a while, and so do lines typed and
                // rubbed out: the others run between.
                if *pieces >= 16 || e.id == JYU && done < len {
                    *pieces = 0;
                    sched::yield_now();
                }
            }
            Err(_) if done > 0 => break,
            Err(r) => return Err(r),
        }
    }
    Ok(done as i64)
}

/// Writes as much of `data` as there is room for: how many bytes.
fn put(lx: &mut Lx, e: End, data: &[u8]) -> Result<usize, i64> {
    if live(e).is_some_and(|t| t.tty.termios().tostop()) {
        in_front(lx, e, SIGTTOU)?;
    }
    let Some(t) = live(e) else {
        if e.id != JYU {
            return Err(-EIO);
        }
        // Not the program in front: jyu shows it all the same.
        tty::show(data);
        return Ok(data.len());
    };
    if e.master {
        let mut signal = None;
        let mut n = 0;
        while n < data.len() && signal.is_none() && t.tty.room() {
            signal = t.tty.input(data[n], &mut |b| t.out.put(b));
            n += 1;
        }
        let group = t.tty.group;
        wake(t);
        if let Some(sig) = signal {
            signal::to_group(group, sig, true);
        }
        return Ok(n);
    }
    if e.id != JYU && !t.master {
        return Err(-EIO);
    }
    if t.tty.held {
        return Ok(0);
    }
    if e.id == JYU {
        tty::show(data);
        return Ok(data.len());
    }
    // A new line may take two.
    let n = data.len().min((OUT - t.out.len) / 2);
    t.tty.output(&data[..n], &mut |b| t.out.put(b));
    if n > 0 {
        wake(t);
    }
    Ok(n)
}

/// `poll` events.
pub fn events(f: &Fd) -> i16 {
    let Some(e) = end(f) else { return io::POLLNVAL };
    let Some(t) = live(e) else {
        // jyu, for a program that is not in front: a read ends at once.
        return if e.id == JYU { POLLIN | POLLOUT } else { POLLIN | POLLOUT | POLLHUP };
    };
    let on = |cond: bool, event| if cond { event } else { 0 };
    if e.master {
        let news = t.packet.is_some_and(|p| p != 0);
        return on(t.out.len > 0 || news, POLLIN) | on(news, POLLPRI) | on(t.opened && !t.slave, POLLHUP) | on(t.tty.room(), POLLOUT);
    }
    if e.id != JYU && !t.master {
        return POLLIN | POLLOUT | POLLHUP;
    }
    if e.id == JYU {
        tty::listens();
    }
    on(t.tty.readable(), POLLIN) | on(!t.tty.held && t.out.len < OUT / 2, POLLOUT)
}

/// The window of terminal `id` has another size: who is in front hears it.
fn resize(t: &mut Term, size: [u16; 4]) {
    if core::mem::replace(&mut t.tty.size, size) != size {
        signal::to_group(t.tty.group, SIGWINCH, false);
    }
}

pub fn ioctl(lx: &mut Lx, root: u64, fd: i64, f: &Fd, req: u64, arg: u64) -> Result<i64, i64> {
    let e = end(f).ok_or(-ENOTTY)?;
    // An `int` to programs: musl's comes with its sign spread.
    let req = req & 0xFFFF_FFFF;
    let int = |v: u32| v.to_le_bytes();
    let give = |lx: &mut Lx, bytes: &[u8]| -> Result<i64, i64> {
        user(lx, root, arg, bytes.len() as u64, true).ok_or(-EFAULT)?.copy_from_slice(bytes);
        Ok(0)
    };
    // jyu's size is its window's, whoever asks.
    if e.id == JYU && matches!(req, 0x5413 | 0x5414) {
        let (rows, cols) = console::screen().size();
        return if req == 0x5413 { give(lx, &winsize(rows as u16, cols as u16)) } else { Ok(0) };
    }
    // What a program changes, it changes from the front.
    if matches!(req, 0x5402..=0x5404 | 0x402C_542B..=0x402C_542D | 0x5410) {
        in_front(lx, e, SIGTTOU)?;
    }
    let Some(t) = live(e) else {
        return match req {
            _ if e.id != JYU => Err(-EIO),
            // It is a terminal, though not for this one to change.
            0x5401 => give(lx, &COOKED.to_bytes()[..TERMIOS]),
            0x802C_542A => give(lx, &COOKED.to_bytes()),
            0x5402..=0x5404 | 0x402C_542B..=0x402C_542D | 0x5421 => Ok(0),
            _ => Err(-ENOTTY),
        };
    };
    let mine = own(lx).is_some_and(|o| (o.id, o.gen) == (e.id, e.gen));
    match req {
        // TCGETS, TCGETS2
        0x5401 => give(lx, &t.tty.termios().to_bytes()[..TERMIOS]),
        0x802C_542A => give(lx, &t.tty.termios().to_bytes()),
        // TCSETS, TCSETSW, TCSETSF, and the same with a struct termios2
        0x5402..=0x5404 | 0x402C_542B..=0x402C_542D => {
            let len = if req < 0x5405 { TERMIOS } else { TERMIOS2 };
            let new = Termios::from_bytes(user(lx, root, arg, len as u64, false).ok_or(-EFAULT)?);
            if matches!(req, 0x5404 | 0x402C_542D) {
                t.tty.flush();
            }
            let was = t.tty.termios().stops();
            t.tty.set_termios(new);
            let stops = t.tty.termios().stops();
            if stops != was {
                t.tell(if stops { PKT_DOSTOP } else { PKT_NOSTOP });
            }
            wake(t);
            if e.id == JYU {
                tty::listens();
            }
            Ok(0)
        }
        // TCSBRK, TCSBRKP, TIOCEXCL, TIOCNXCL
        0x5409 | 0x5425 | 0x540C | 0x540D => Ok(0),
        // TCXONC: hold the output, or let it go on
        0x540A => {
            match arg {
                0 => t.tty.held = true,
                1 => t.tty.held = false,
                2 | 3 => {}
                _ => return Err(-EINVAL),
            }
            wake(t);
            Ok(0)
        }
        // TCFLSH: what was typed (0), written (1), or both (2) goes
        0x540B => {
            if arg > 2 {
                return Err(-EINVAL);
            }
            // The master's input is the other end's output.
            if (arg != 1) != e.master || arg == 2 {
                t.tty.flush();
                t.tell(PKT_FLUSHREAD);
            }
            if (arg != 1) == e.master || arg == 2 {
                t.out.len = 0;
                t.tell(PKT_FLUSHWRITE);
            }
            wake(t);
            Ok(0)
        }
        // TIOCSCTTY
        0x540E => {
            if mine {
                return Ok(0);
            }
            if e.master || lx.sid() != lx.leader || own(lx).is_some() || t.tty.session != 0 {
                return Err(-EPERM);
            }
            take(lx, e.id, t);
            Ok(0)
        }
        // TIOCGPGRP, TIOCGSID
        0x540F if mine || e.master => give(lx, &int(t.tty.group)),
        0x5429 if mine || e.master => give(lx, &int(t.tty.session)),
        // TIOCSPGRP
        0x5410 if mine => {
            let group = u32::from_le_bytes(user(lx, root, arg, 4, false).ok_or(-EFAULT)?.try_into().unwrap());
            if !signal::in_session(group, lx.sid()) {
                return Err(-EPERM);
            }
            t.tty.group = group;
            Ok(0)
        }
        // TIOCNOTTY
        0x5422 if mine => {
            left(lx);
            Ok(0)
        }
        // TIOCOUTQ, FIONREAD
        0x5411 => give(lx, &int(t.out.len as u32)),
        0x541B => give(lx, &int(if e.master { t.out.len } else { t.tty.waiting() } as u32)),
        // TIOCGWINSZ, TIOCSWINSZ
        0x5413 => {
            let mut b = [0; 8];
            for (to, v) in b.chunks_exact_mut(2).zip(t.tty.size) {
                to.copy_from_slice(&v.to_le_bytes());
            }
            give(lx, &b)
        }
        0x5414 => {
            let b = user(lx, root, arg, 8, false).ok_or(-EFAULT)?;
            resize(t, core::array::from_fn(|k| u16::from_le_bytes([b[2 * k], b[2 * k + 1]])));
            Ok(0)
        }
        // FIONBIO
        0x5421 => {
            let on = user(lx, root, arg, 4, false).ok_or(-EFAULT)?.iter().any(|b| *b != 0);
            if let Some(f) = lx.fds.get(fd) {
                *f = unblocked(*f, on);
            }
            Ok(0)
        }
        // TIOCGETD: lines and keys, no other kind is known
        0x5424 => give(lx, &int(0)),
        // TIOCGPTN, TIOCSPTLCK, TIOCGPTLCK, TIOCGPTPEER
        0x8004_5430 if e.master => give(lx, &int(e.id as u32 - 1)),
        0x4004_5431 if e.master => {
            t.locked = user(lx, root, arg, 4, false).ok_or(-EFAULT)?.iter().any(|b| *b != 0);
            Ok(0)
        }
        0x8004_5439 if e.master => give(lx, &int(t.locked as u32)),
        0x5441 if e.master => {
            let f = open_slave(lx, e.id - 1, arg)?;
            lx.fds.open(f, arg & O_CLOEXEC as u64 != 0).ok_or(-EMFILE)
        }
        // TIOCPKT, TIOCGPKT
        0x5420 if e.master => {
            let on = user(lx, root, arg, 4, false).ok_or(-EFAULT)?.iter().any(|b| *b != 0);
            t.packet = on.then_some(t.packet.unwrap_or(0));
            Ok(0)
        }
        0x8004_5438 if e.master => give(lx, &int(t.packet.is_some() as u32)),
        _ => Err(-ENOTTY),
    }
}
