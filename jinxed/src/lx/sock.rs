//! Unix sockets between Linux programs, and to the Wayland compositor:
//! stream sockets (`SOCK_STREAM`) and message sockets (`SOCK_SEQPACKET`,
//! `SOCK_DGRAM`), with files passed along (`SCM_RIGHTS`).
//!
//! Each end of a connection is a socket of its own, with the bytes sent to
//! it in a 16 KiB ring and the files that came with them. A name a socket
//! is bound to lives in jinxed's table, not on the disk. Like pipes, sockets
//! have no counts: one is in use while a program holds a file for it, or a
//! listening socket keeps it for `accept` (see `io::collect`). A socket
//! never travels in a message, so none can keep itself alive.

use core::ptr::addr_of_mut;

use jinxed::linux::abi::{self, *};
use jinxed::fs::MAX_PATH;
use jinxed::linux::fds::Fd;
use jinxed::linux::view::{self, View};
use jinxed::tasks::Slots;

use super::io::{Seen, POLLHUP, POLLIN, POLLNVAL, POLLOUT, POLLRDHUP};
use super::mem::{read_into, user};
use super::inet::{deadline, time_opt};
use super::{bus, Lx, IO_MAX};
use crate::{compositor, process, sched};

/// Unix sockets in all (Wine's server holds one for each program and
/// thread).
pub const MAX: usize = 128;
const RING: usize = 16 << 10;
const RING_PAGES: u64 = (RING as u64) / 4096;
/// Files on their way to one socket.
const QUEUE: usize = 32;
/// Connections waiting for `accept`.
const BACKLOG: usize = 8;
/// Longest name a program gives (`sun_path`).
pub const NAME_MAX: usize = 108;
/// Free frames jinxed keeps for itself.
const RESERVE: u64 = 1024;

const SOCK_STREAM: u64 = 1;
const SOCK_DGRAM: u64 = 2;
const SOCK_SEQPACKET: u64 = 5;
const SOCK_NONBLOCK: u64 = 0o4000;
const SOCK_CLOEXEC: u64 = 0o2000000;
const AF_UNIX: u64 = 1;
const MSG_DONTWAIT: u64 = 0x40;
const MSG_NOSIGNAL: u64 = 0x4000;
const MSG_CMSG_CLOEXEC: u64 = 0x4000_0000;
const MSG_CTRUNC: u32 = 0x8;
const MSG_TRUNC: u64 = 0x20;
const MSG_PEEK: u64 = 0x2;
const MSG_WAITALL: u64 = 0x100;
const SOL_SOCKET: u64 = 1;
const SCM_RIGHTS: u32 = 1;
const SCM_CREDENTIALS: u32 = 2;
/// The most iovecs one call may name, as Linux (Firefox sends up to 256).
const UIO_MAXIOV: u64 = 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Free,
    /// Made, not connected yet.
    Fresh,
    Listening,
    Connected,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Peer {
    None,
    Sock(u8, u16),
    /// A client of the Wayland compositor.
    Compositor(u8),
}

#[derive(Clone, Copy)]
pub struct Name {
    /// An arcane path, or an abstract name.
    bytes: [u8; MAX_PATH],
    len: usize,
    /// Whose abstract name it is: programs with a view have their own.
    scope: usize,
}

impl Name {
    const EMPTY: Name = Name { bytes: [0; MAX_PATH], len: 0, scope: 0 };

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    fn is(&self, other: &Name) -> bool {
        self.as_bytes() == other.as_bytes() && self.scope == other.scope
    }
}

#[derive(Clone, Copy)]
struct Sock {
    state: State,
    gen: u16,
    /// The ring's first frame (0: none).
    buf: u64,
    start: usize,
    len: usize,
    /// Bytes read from it so far: where `start` is in the stream.
    read: u64,
    /// Files sent with the bytes, and where in the stream they start.
    fds: [(Fd, u64); QUEUE],
    nfds: usize,
    peer: Peer,
    /// The peer is gone or sends no more: reading an empty ring gives 0.
    eof: bool,
    /// This end may not send any more (`shutdown`).
    no_send: bool,
    name: Name,
    /// The name leads to it (not to who listens for it, nor nowhere since
    /// `unlink`).
    bound: bool,
    backlog: [(u8, u16); BACKLOG],
    nback: usize,
    /// Task slots waiting for it to change.
    waiters: Slots,
    /// Most ms a call waits to receive and to send (0: no limit).
    limits: [u64; 2],
    /// The Linux process id of who made it (for `SO_PEERCRED`).
    pid: u32,
    /// `SOCK_STREAM`, `SOCK_DGRAM` or `SOCK_SEQPACKET`.
    ty: u8,
    /// Message sockets: where each message waiting in the ring ends.
    bounds: [u64; QUEUE],
    nbounds: usize,
    /// How many of its last bytes are not the message's, but the name of who
    /// sent it (`SOCK_DGRAM`).
    tags: [u16; QUEUE],
    /// Message sockets: messages read so far (their files are stamped
    /// with the message's number, not a place in the stream).
    recs: u64,
}

/// All zeros, so the table is not in jinxed's image (1.2 MiB of it).
const EMPTY: Sock = Sock {
    state: State::Free,
    gen: 0,
    buf: 0,
    start: 0,
    len: 0,
    read: 0,
    fds: [(Fd::Free, 0); QUEUE],
    nfds: 0,
    peer: Peer::None,
    eof: false,
    no_send: false,
    name: Name::EMPTY,
    bound: false,
    backlog: [(0, 0); BACKLOG],
    nback: 0,
    waiters: Slots::EMPTY,
    limits: [0; 2],
    pid: 0,
    ty: 0,
    bounds: [0; QUEUE],
    nbounds: 0,
    tags: [0; QUEUE],
    recs: 0,
};

static mut SOCKS: [Sock; MAX] = [EMPTY; MAX];

fn socks() -> &'static mut [Sock; MAX] {
    unsafe { &mut *addr_of_mut!(SOCKS) }
}

fn get(id: u8, gen: u16) -> Result<&'static mut Sock, i64> {
    socks().get_mut(id as usize).filter(|s| s.state != State::Free && s.gen == gen).ok_or(-EBADF)
}

/// Bytes waiting to be read (FIONREAD); for a message socket, the size
/// of the next message.
pub fn queued(id: u8, gen: u16) -> usize {
    get(id, gen).map_or(0, |s| match (s.msgs(), s.nbounds) {
        (false, _) => s.len,
        (true, 0) => 0,
        (true, _) => (s.bounds[0] - s.read) as usize - s.tags[0] as usize,
    })
}

impl Sock {
    /// Does it carry messages (not a stream of bytes)?
    fn msgs(&self) -> bool {
        self.ty as u64 != SOCK_STREAM
    }

    fn dgram(&self) -> bool {
        self.ty as u64 == SOCK_DGRAM
    }
}

pub fn gen_of(id: u8) -> Option<u16> {
    socks().get(id as usize).filter(|s| s.state != State::Free).map(|s| s.gen)
}

fn ring(s: &Sock) -> &'static mut [u8] {
    // SAFETY: the socket's own contiguous frames.
    unsafe { core::slice::from_raw_parts_mut(process::frame_ptr(s.buf), RING) }
}

fn wake(s: &mut Sock) {
    super::io::changed();
    for slot in s.waiters.iter() {
        sched::wake_slot(slot);
    }
}

/// A free socket in state `state`, with a ring if it will carry bytes.
fn alloc(state: State, with_ring: bool, pid: u32) -> Result<(u8, u16), i64> {
    let id = socks().iter().position(|s| s.state == State::Free).ok_or(-ENOMEM)?;
    let mut buf = 0;
    if with_ring {
        if process::frames().free_count() < RESERVE + RING_PAGES {
            return Err(-ENOMEM);
        }
        buf = process::frames().alloc_contiguous(RING_PAGES).ok_or(-ENOMEM)?;
    }
    let s = &mut socks()[id];
    let gen = s.gen.wrapping_add(1);
    *s = Sock { state, gen, buf, pid, ty: SOCK_STREAM as u8, ..EMPTY };
    Ok((id as u8, gen))
}

fn give_ring(id: u8) -> Result<(), i64> {
    let s = &mut socks()[id as usize];
    if s.buf == 0 {
        if process::frames().free_count() < RESERVE + RING_PAGES {
            return Err(-ENOMEM);
        }
        s.buf = process::frames().alloc_contiguous(RING_PAGES).ok_or(-ENOMEM)?;
    }
    Ok(())
}

fn free(id: usize) {
    // Only what is needed, not the whole socket (kernel stacks are small).
    let (buf, peer, gen, backlog, nback) = {
        let s = &socks()[id];
        (s.buf, s.peer, s.gen, s.backlog, s.nback)
    };
    if buf != 0 {
        for k in 0..RING_PAGES {
            process::frames().free(buf + k * 4096);
        }
    }
    match peer {
        Peer::Sock(p, pg) => {
            if let Ok(o) = get(p, pg) {
                // (Any number of datagram sockets may send to one.)
                if o.peer == Peer::Sock(id as u8, gen) {
                    o.eof = true;
                    o.peer = Peer::None;
                }
                wake(o);
            }
        }
        Peer::Compositor(c) => compositor::disconnect(c),
        Peer::None => {}
    }
    wake(&mut socks()[id]);
    socks()[id] = EMPTY;
    socks()[id].gen = gen;
    // Connections it never accepted end too (nothing else holds them).
    for &(b, bg) in &backlog[..nback] {
        if gen_of(b) == Some(bg) {
            free(b as usize);
        }
    }
}

fn open_fd(lx: &mut Lx, id: u8, gen: u16, flags: u64) -> Result<i64, i64> {
    match lx.fds.open(Fd::Sock { id, gen, nonblock: flags & SOCK_NONBLOCK != 0 }, flags & SOCK_CLOEXEC != 0) {
        Some(fd) => Ok(fd),
        None => {
            super::io::collect();
            Err(-EMFILE)
        }
    }
}

/// Checks a socket's type.
fn check_type(domain: u64, ty: u64) -> Result<(), i64> {
    if domain != AF_UNIX {
        return Err(-EAFNOSUPPORT);
    }
    if ty & !(SOCK_NONBLOCK | SOCK_CLOEXEC | 0xf) != 0 {
        return Err(-EINVAL);
    }
    match ty & 0xf {
        SOCK_STREAM | SOCK_DGRAM | SOCK_SEQPACKET => Ok(()),
        _ => Err(-EPROTONOSUPPORT),
    }
}

/// `socket`.
pub fn socket(lx: &mut Lx, domain: u64, ty: u64, proto: u64) -> Result<i64, i64> {
    check_type(domain, ty)?;
    if proto != 0 {
        return Err(-EPROTONOSUPPORT);
    }
    // Anyone may write to a datagram socket once it has a name.
    let (id, gen) = alloc(State::Fresh, ty & 0xf == SOCK_DGRAM, lx.leader)?;
    socks()[id as usize].ty = (ty & 0xf) as u8;
    open_fd(lx, id, gen, ty)
}

/// Joins two sockets.
fn pair(a: (u8, u16), b: (u8, u16)) {
    for (x, y) in [(a, b), (b, a)] {
        let s = &mut socks()[x.0 as usize];
        s.state = State::Connected;
        s.peer = Peer::Sock(y.0, y.1);
    }
}

/// `socketpair`.
pub fn socketpair(lx: &mut Lx, root: u64, domain: u64, ty: u64, proto: u64, out: u64) -> Result<i64, i64> {
    match check_type(domain, ty) {
        // Those of the network come one at a time.
        Err(_) if (domain == 2 || domain == 10) && ty & 0xf <= SOCK_SEQPACKET => return Err(-EOPNOTSUPP),
        r => r?,
    }
    if proto != 0 {
        return Err(-EPROTONOSUPPORT);
    }
    user(lx, root, out, 8, true).ok_or(-EFAULT)?;
    let a = alloc(State::Fresh, true, lx.leader)?;
    let b = match alloc(State::Fresh, true, lx.leader) {
        Ok(b) => b,
        Err(e) => {
            free(a.0 as usize);
            return Err(e);
        }
    };
    pair(a, b);
    socks()[a.0 as usize].ty = (ty & 0xf) as u8;
    socks()[b.0 as usize].ty = (ty & 0xf) as u8;
    let fa = open_fd(lx, a.0, a.1, ty);
    let fb = fa.and_then(|_| open_fd(lx, b.0, b.1, ty));
    let (Ok(fa), Ok(fb)) = (fa, fb) else {
        if let Ok(fa) = fa {
            lx.fds.close(fa);
        }
        super::io::collect();
        return Err(-EMFILE);
    };
    let o = user(lx, root, out, 8, true).ok_or(-EFAULT)?;
    o[..4].copy_from_slice(&(fa as i32).to_le_bytes());
    o[4..].copy_from_slice(&(fb as i32).to_le_bytes());
    Ok(0)
}

/// The socket behind file `fd`.
fn of(lx: &mut Lx, fd: i64) -> Result<(u8, u16, bool), i64> {
    match lx.fds.get(fd) {
        Some(Fd::Sock { id, gen, nonblock }) => Ok((*id, *gen, *nonblock)),
        Some(_) => Err(-ENOTSOCK),
        None => Err(-EBADF),
    }
}

/// The name in a `sockaddr_un`: a path made absolute (and checked), or
/// an abstract name (starting with a 0 byte).
fn name_of(lx: &mut Lx, root: u64, cwd: &jinxed::fs::Path, addr: u64, len: u64) -> Result<Name, i64> {
    if len < 3 || len > 2 + NAME_MAX as u64 {
        return Err(-EINVAL);
    }
    let mut a = [0; 2 + NAME_MAX];
    let a = &mut a[..len as usize];
    if !read_into(lx, root, addr, a) {
        return Err(-EFAULT);
    }
    if u16::from_le_bytes([a[0], a[1]]) as u64 != AF_UNIX {
        return Err(-EAFNOSUPPORT);
    }
    let raw = &a[2..];
    let mut name = Name::EMPTY;
    if raw[0] == 0 {
        name.bytes[..raw.len()].copy_from_slice(raw);
        name.len = raw.len();
        name.scope = lx.view.map_or(0, |v| v as *const View as usize);
        return Ok(name);
    }
    let end = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
    let mut copy = [0u8; NAME_MAX];
    copy[..end].copy_from_slice(&raw[..end]);
    if lx.view.is_some_and(|v| v.is_bus(cwd, &copy[..end])) {
        return Ok(BUS);
    }
    // The compositor's name is its own, whatever links say.
    if let Ok(abi::Target::Arcane(p)) = view::path(lx.view, cwd, &copy[..end]) {
        if p.as_str() == compositor::SOCKET {
            let b = compositor::SOCKET.as_bytes();
            name.bytes[..b.len()].copy_from_slice(b);
            name.len = b.len();
            return Ok(name);
        }
    }
    let p = match super::files::linux_path(lx.view, cwd, &copy[..end], true)? {
        abi::Target::Arcane(p) => p,
        _ => return Err(-EADDRINUSE),
    };
    let b = p.as_str().as_bytes();
    name.bytes[..b.len()].copy_from_slice(b);
    name.len = b.len();
    Ok(name)
}

/// The bus of the program's view (no name on disk is it).
const BUS: Name = {
    let mut n = Name::EMPTY;
    n.bytes[1] = b'/';
    n.len = 2;
    n
};

/// The socket `name` leads to, if it is one like `ok`.
fn at(name: &Name, ok: impl Fn(&Sock) -> bool) -> Option<usize> {
    socks().iter().position(|s| s.state != State::Free && s.bound && s.name.is(name) && ok(s))
}

/// The datagram socket called `name`.
fn dgram_at(name: &Name) -> Result<(u8, u16), i64> {
    let i = at(name, |_| true).ok_or(if name.bytes[0] == 0 { -ECONNREFUSED } else { -ENOENT })?;
    if socks()[i].dgram() { Ok((i as u8, socks()[i].gen)) } else { Err(-EPROTOTYPE) }
}

/// An abstract name nobody has, for a socket that asks for any.
fn any_name(lx: &Lx) -> Name {
    static mut NUMBER: u32 = 0;
    loop {
        // SAFETY: jinxed runs one task at a time.
        let n = unsafe {
            NUMBER = NUMBER.wrapping_add(1);
            NUMBER
        };
        let mut name = Name { len: 6, scope: lx.view.map_or(0, |v| v as *const View as usize), ..Name::EMPTY };
        for (i, d) in name.bytes[1..6].iter_mut().enumerate() {
            *d = b"0123456789abcdef"[(n >> (16 - 4 * i) & 15) as usize];
        }
        if at(&name, |_| true).is_none() {
            return name;
        }
    }
}

/// `bind`.
pub fn bind(lx: &mut Lx, root: u64, cwd: &jinxed::fs::Path, fd: i64, addr: u64, len: u64) -> Result<i64, i64> {
    let (id, gen, _) = of(lx, fd)?;
    let name = if len == 2 && user(lx, root, addr, 2, false).ok_or(-EFAULT)? == (AF_UNIX as u16).to_le_bytes() {
        any_name(lx)
    } else {
        name_of(lx, root, cwd, addr, len)?
    };
    if [compositor::SOCKET, abi::SESSION_BUS].iter().any(|s| name.as_bytes() == s.as_bytes()) || name.is(&BUS) || at(&name, |_| true).is_some() {
        return Err(-EADDRINUSE);
    }
    if name.bytes[0] != 0 {
        let p = core::str::from_utf8(name.as_bytes()).unwrap_or("");
        if process::files().info(p).is_ok() {
            return Err(-EADDRINUSE);
        }
        if process::files().info(jfs::parent(p)).map_err(super::files::errno)?.kind != jfs::Kind::Folder {
            return Err(-ENOTDIR);
        }
    }
    // A name on disk is put where the program may write.
    if name.bytes[0] != 0 && !core::str::from_utf8(name.as_bytes()).is_ok_and(|p| super::files::may_change(lx.view, p)) {
        return Err(-EACCES);
    }
    let s = get(id, gen)?;
    if s.state == State::Listening || (s.state != State::Fresh && !s.dgram()) || s.name.len != 0 {
        return Err(-EINVAL);
    }
    (s.name, s.bound) = (name, true);
    Ok(0)
}

/// `listen`.
pub fn listen(lx: &mut Lx, fd: i64) -> Result<i64, i64> {
    let (id, gen, _) = of(lx, fd)?;
    let s = get(id, gen)?;
    match s.state {
        _ if s.dgram() => Err(-EOPNOTSUPP),
        State::Fresh if s.name.len != 0 => {
            s.state = State::Listening;
            Ok(0)
        }
        State::Listening => Ok(0),
        _ => Err(-EINVAL),
    }
}

/// `connect`: to a listening socket, or to the compositor. A datagram
/// socket only notes where its messages go.
pub fn connect(lx: &mut Lx, root: u64, cwd: &jinxed::fs::Path, fd: i64, addr: u64, len: u64) -> Result<i64, i64> {
    let (id, gen, _) = of(lx, fd)?;
    let name = name_of(lx, root, cwd, addr, len)?;
    let ty = get(id, gen)?.ty;
    if ty as u64 == SOCK_DGRAM {
        let (p, pg) = dgram_at(&name)?;
        let s = get(id, gen)?;
        (s.state, s.peer) = (State::Connected, Peer::Sock(p, pg));
        return Ok(0);
    }
    match get(id, gen)?.state {
        State::Fresh => {}
        State::Connected => return Err(-EISCONN),
        _ => return Err(-EINVAL),
    }
    if ty as u64 != SOCK_STREAM && (name.as_bytes() == compositor::SOCKET.as_bytes() || name.is(&BUS)) {
        return Err(-EPROTOTYPE);
    }
    if name.as_bytes() == compositor::SOCKET.as_bytes() {
        give_ring(id)?;
        let c = compositor::connect(id, gen, sched::current_id()).ok_or(-ECONNREFUSED)?;
        let s = get(id, gen)?;
        s.state = State::Connected;
        s.peer = Peer::Compositor(c);
        return Ok(0);
    }
    if name.is(&BUS) || lx.view.is_none() && name.as_bytes() == abi::SESSION_BUS.as_bytes() {
        let task = lx.view.map_or_else(bus::session, |v| v.bus);
        give_ring(id)?;
        let other = alloc(State::Fresh, true, task)?;
        if let Err(e) = bus::connect(task, other.0, other.1) {
            free(other.0 as usize);
            return Err(e);
        }
        pair((id, gen), other);
        return Ok(0);
    }
    let l = at(&name, |_| true).ok_or(if name.bytes[0] == 0 { -ECONNREFUSED } else { -ENOENT })?;
    if socks()[l].ty != ty {
        return Err(-EPROTOTYPE);
    }
    if socks()[l].state != State::Listening {
        return Err(-ECONNREFUSED);
    }
    if socks()[l].nback == BACKLOG {
        return Err(-EAGAIN);
    }
    give_ring(id)?;
    let other = alloc(State::Fresh, true, socks()[l].pid)?;
    pair((id, gen), other);
    let o = &mut socks()[other.0 as usize];
    (o.ty, o.name) = (ty, socks()[l].name);
    let ls = &mut socks()[l];
    ls.backlog[ls.nback] = other;
    ls.nback += 1;
    wake(ls);
    Ok(0)
}

/// `accept4`.
pub fn accept(lx: &mut Lx, root: u64, fd: i64, addr: u64, alen: u64, flags: u64) -> Result<i64, i64> {
    let (id, gen, nonblock) = of(lx, fd)?;
    if flags & !(SOCK_NONBLOCK | SOCK_CLOEXEC) != 0 {
        return Err(-EINVAL);
    }
    let until = deadline(get(id, gen)?.limits[0]);
    loop {
        let s = get(id, gen)?;
        if s.state != State::Listening {
            return Err(-EINVAL);
        }
        if s.nback > 0 {
            let (n, ng) = s.backlog[0];
            s.backlog.copy_within(1..s.nback, 0);
            s.nback -= 1;
            if get(n, ng).is_err() {
                continue;
            }
            let fd = open_fd(lx, n, ng, flags)?;
            if addr != 0 {
                let peer = match socks()[n as usize].peer {
                    Peer::Sock(p, pg) => get(p, pg).map_or(Name::EMPTY, |o| o.name),
                    _ => Name::EMPTY,
                };
                tell(lx, root, &peer, addr, alen)?;
            }
            return Ok(fd);
        }
        if nonblock {
            return Err(-EAGAIN);
        }
        wait(id, until)?;
    }
}

/// Writes a `sockaddr_un` with `name` (only its family if there is none).
fn tell(lx: &mut Lx, root: u64, name: &Name, addr: u64, alen: u64) -> Result<(), i64> {
    let mut full = [0u8; 2 + MAX_PATH + 1];
    full[..2].copy_from_slice(&(AF_UNIX as u16).to_le_bytes());
    let size = 2 + if name.len == 0 || name.bytes[0] == 0 {
        full[2..2 + name.len].copy_from_slice(name.as_bytes());
        name.len
    } else {
        // An arcane path: as the program knows it.
        let p = view::shown(lx.view, core::str::from_utf8(name.as_bytes()).unwrap_or("/"));
        let b = p.as_str().as_bytes();
        full[2..2 + b.len()].copy_from_slice(b);
        b.len() + 1
    };
    let l = user(lx, root, alen, 4, true).ok_or(-EFAULT)?;
    let have = u32::from_le_bytes(l[..4].try_into().unwrap()) as usize;
    if (have as i32) < 0 {
        return Err(-EINVAL);
    }
    l.copy_from_slice(&(size as u32).to_le_bytes());
    let n = have.min(size);
    user(lx, root, addr, n as u64, true).ok_or(-EFAULT)?.copy_from_slice(&full[..n]);
    Ok(())
}

/// Err(EAGAIN): the time a call waits is over.
fn late(until: Option<u64>) -> Result<(), i64> {
    if until.is_some_and(|t| sched::now_ms() >= t) { Err(-EAGAIN) } else { Ok(()) }
}

/// Err(EINTR): a signal came first.
fn wait(id: u8, until: Option<u64>) -> Result<(), i64> {
    if super::signal::interrupted() {
        return Err(-jinxed::linux::abi::EINTR);
    }
    late(until)?;
    let me = sched::current_slot();
    socks()[id as usize].waiters.add(me);
    sched::block(until);
    socks()[id as usize].waiters.remove(me);
    Ok(())
}

/// The compositor sends bytes (and files) to the client socket `id`.
/// Takes what fits; files go with the first byte. Returns the bytes
/// taken, or `None` if the files didn't fit.
pub fn deliver(id: u8, gen: u16, data: &[u8], fds: &[Fd]) -> Option<usize> {
    let s = get(id, gen).ok()?;
    if s.nfds + fds.len() > QUEUE {
        return None;
    }
    let n = (RING - s.len).min(data.len());
    if n == 0 && !fds.is_empty() {
        return Some(0);
    }
    let at = s.read + s.len as u64;
    for f in fds {
        s.fds[s.nfds] = (*f, at);
        s.nfds += 1;
    }
    let r = ring(s);
    for (k, b) in data[..n].iter().enumerate() {
        r[(s.start + s.len + k) % RING] = *b;
    }
    s.len += n;
    wake(s);
    Some(n)
}

/// Bytes sent to socket `id`, which jinxed reads for an arcane program: 0 at
/// the end, `None` if there are none yet. `file` gets those sent with them.
pub fn take(id: u8, gen: u16, out: &mut [u8], mut file: impl FnMut(Fd)) -> Option<usize> {
    let Ok(s) = get(id, gen) else { return Some(0) };
    if s.len == 0 {
        return s.eof.then_some(0);
    }
    let n = s.len.min(out.len());
    let r = ring(s);
    for (k, b) in out[..n].iter_mut().enumerate() {
        *b = r[(s.start + k) % RING];
    }
    // They came in order.
    let came = s.fds[..s.nfds].iter().take_while(|f| f.1 < s.read + n as u64).count();
    for (f, _) in &s.fds[..came] {
        file(*f);
    }
    s.fds.copy_within(came..s.nfds, 0);
    s.nfds -= came;
    s.start = (s.start + n) % RING;
    s.len -= n;
    s.read += n as u64;
    wake(s);
    super::io::collect_if_needed();
    Some(n)
}

/// Sends `data` from socket `id`, as far as the other end has room.
pub fn give(id: u8, gen: u16, data: &[u8]) -> usize {
    match get(id, gen).map(|s| s.peer) {
        Ok(Peer::Sock(p, pg)) => deliver(p, pg, data, &[]).unwrap_or(0),
        // It hung up: `take` says so.
        _ => data.len(),
    }
}

/// The compositor hung up on client socket `id`.
pub fn hang_up(id: u8, gen: u16) {
    if let Ok(s) = get(id, gen) {
        s.eof = true;
        s.peer = Peer::None;
        wake(s);
    }
}

/// The files numbered `fds` in `lx`, checked before anything is sent.
fn travellers(lx: &mut Lx, fds: &[i32]) -> Result<[Fd; 28], i64> {
    let mut files = [Fd::Free; 28];
    if fds.len() > files.len() {
        return Err(-ETOOMANYREFS);
    }
    for (k, &n) in fds.iter().enumerate() {
        let f = *lx.fds.get(n as i64).ok_or(-EBADF)?;
        if !f.may_travel() {
            return Err(-EINVAL);
        }
        files[k] = super::pty::handed(f);
    }
    Ok(files)
}

/// Where a message's bytes come from or go to: one buffer, or an array
/// of iovecs (read from the program each time: there may be 1024).
#[derive(Clone, Copy)]
enum Bufs {
    One(u64, u64),
    Iov(u64, u64),
}

impl Bufs {
    fn count(self) -> u64 {
        match self {
            Bufs::One(..) => 1,
            Bufs::Iov(_, n) => n,
        }
    }

    fn at(self, lx: &mut Lx, root: u64, i: u64) -> Result<(u64, u64), i64> {
        match self {
            Bufs::One(b, l) => Ok((b, l)),
            Bufs::Iov(iov, _) => {
                let v: [u8; 16] = user(lx, root, iov + i * 16, 16, false).ok_or(-EFAULT)?.try_into().unwrap();
                Ok((u64_at(&v, 0), u64_at(&v, 8)))
            }
        }
    }

    fn total(self, lx: &mut Lx, root: u64) -> Result<u64, i64> {
        let mut t = 0u64;
        for i in 0..self.count() {
            t = t.checked_add(self.at(lx, root, i)?.1).ok_or(-EINVAL)?;
        }
        Ok(t)
    }
}

/// Is file `fd` a message socket?
fn is_msgs(lx: &mut Lx, fd: i64) -> Result<bool, i64> {
    let (id, gen, _) = of(lx, fd)?;
    Ok(get(id, gen)?.msgs())
}

/// Sends one message (all of `bufs`, or nothing) with the files `fds`, to
/// the datagram socket called `to` if one is given.
fn send_msg(lx: &mut Lx, root: u64, fd: i64, bufs: Bufs, fds: &[i32], flags: u64, to: Option<&Name>) -> Result<i64, i64> {
    let (id, gen, nonblock) = of(lx, fd)?;
    let nonblock = nonblock || flags & MSG_DONTWAIT != 0;
    let files = travellers(lx, fds)?;
    let files = &files[..fds.len()];
    let total = bufs.total(lx, root)? as usize;
    // Its receiver is told who sent it.
    let from = {
        let s = get(id, gen)?;
        if s.dgram() { s.name } else { Name::EMPTY }
    };
    let whole = total.checked_add(from.len).filter(|n| *n <= RING).ok_or(-EMSGSIZE)?;
    let until = deadline(get(id, gen)?.limits[1]);
    loop {
        let s = get(id, gen)?;
        if to.is_some() && !s.dgram() {
            return Err(if s.state == State::Connected { -EISCONN } else { -EOPNOTSUPP });
        }
        if to.is_none() && s.state != State::Connected {
            return Err(-ENOTCONN);
        }
        if s.no_send {
            return Err(-EPIPE);
        }
        let (p, pg) = match (to, s.peer) {
            (Some(n), _) => dgram_at(n)?,
            (None, Peer::Sock(p, pg)) => (p, pg),
            _ => return Err(-EPIPE),
        };
        let o = get(p, pg).map_err(|_| -ECONNREFUSED)?;
        // One that is connected hears only its peer.
        if matches!(o.peer, Peer::Sock(q, qg) if (q, qg) != (id, gen)) {
            return Err(-EPERM);
        }
        if RING - o.len >= whole && o.nbounds < QUEUE && o.nfds + files.len() <= QUEUE {
            // Copied first, kept only once all of it is there.
            let mut off = 0;
            for i in 0..bufs.count() {
                let (b, l) = bufs.at(lx, root, i)?;
                // Another thread may have changed the lengths since.
                if l > (total - off) as u64 {
                    return Err(-EFAULT);
                }
                if l == 0 {
                    continue;
                }
                let src = user(lx, root, b, l, false).ok_or(-EFAULT)?;
                let o = get(p, pg)?;
                let r = ring(o);
                for (k, c) in src.iter().enumerate() {
                    r[(o.start + o.len + off + k) % RING] = *c;
                }
                off += l as usize;
            }
            if off != total {
                return Err(-EFAULT);
            }
            let o = get(p, pg)?;
            let r = ring(o);
            for (k, c) in from.as_bytes().iter().enumerate() {
                r[(o.start + o.len + total + k) % RING] = *c;
            }
            let serial = o.recs + o.nbounds as u64;
            for f in files {
                o.fds[o.nfds] = (*f, serial);
                o.nfds += 1;
            }
            o.len += whole;
            o.bounds[o.nbounds] = o.read + o.len as u64;
            o.tags[o.nbounds] = from.len as u16;
            o.nbounds += 1;
            wake(o);
            return Ok(total as i64);
        }
        if nonblock {
            return Err(-EAGAIN);
        }
        if super::signal::interrupted() {
            return Err(-EINTR);
        }
        late(until)?;
        let me = sched::current_slot();
        o.waiters.add(me);
        sched::block(until);
        if let Ok(o) = get(p, pg) {
            o.waiters.remove(me);
        }
        // As in `send`: the files must still be the ones it was asked.
        if fds.iter().zip(files).any(|(&n, f)| lx.fds.get(n as i64).copied() != Some(*f)) {
            return Err(-EBADF);
        }
    }
}

/// The files that come before `end`, for a look (`MSG_PEEK`): they stay.
fn look(s: &Sock, end: u64, files: Option<&mut ([Fd; QUEUE], usize)>) {
    if let Some(o) = files {
        for (f, _) in s.fds[..s.nfds].iter().filter(|f| f.1 < end) {
            if o.1 < QUEUE {
                o.0[o.1] = *f;
                o.1 += 1;
            }
        }
    }
}

/// Receives one message into `bufs`; what does not fit is lost. Returns
/// its size if `MSG_TRUNC` asks it, else the bytes kept, and whether some
/// were lost. `from` gets the name of who sent it. With `MSG_PEEK` it stays
/// to be read again.
fn recv_msg(lx: &mut Lx, root: u64, fd: i64, bufs: Bufs, flags: u64, files: Option<&mut ([Fd; QUEUE], usize)>, from: &mut Name) -> Result<(i64, bool), i64> {
    let (id, gen, nonblock) = of(lx, fd)?;
    let nonblock = nonblock || flags & MSG_DONTWAIT != 0;
    let until = deadline(get(id, gen)?.limits[0]);
    loop {
        let s = get(id, gen)?;
        if s.state != State::Connected && !s.dgram() {
            return Err(-ENOTCONN);
        }
        if s.nbounds > 0 {
            let whole = (s.bounds[0] - s.read) as usize;
            let size = whole - s.tags[0] as usize;
            let mut off = 0;
            for i in 0..bufs.count() {
                if off == size {
                    break;
                }
                let (b, l) = bufs.at(lx, root, i)?;
                let n = (l as usize).min(size - off);
                if n == 0 {
                    continue;
                }
                let dest = user(lx, root, b, n as u64, true).ok_or(-EFAULT)?;
                let s = get(id, gen)?;
                let r = ring(s);
                for (k, c) in dest.iter_mut().enumerate() {
                    *c = r[(s.start + off + k) % RING];
                }
                off += n;
            }
            let s = get(id, gen)?;
            from.len = whole - size;
            for k in 0..from.len {
                from.bytes[k] = ring(s)[(s.start + size + k) % RING];
            }
            let kept = if flags & MSG_TRUNC != 0 { size } else { off };
            let mut out = files;
            let mut k = 0;
            if flags & MSG_PEEK != 0 {
                look(s, s.recs + 1, out);
                return Ok((kept as i64, off < size));
            }
            while k < s.nfds {
                if s.fds[k].1 == s.recs {
                    match out.as_deref_mut() {
                        Some(o) if o.1 < QUEUE => {
                            o.0[o.1] = s.fds[k].0;
                            o.1 += 1;
                        }
                        _ => super::io::dirty(),
                    }
                    s.fds.copy_within(k + 1..s.nfds, k);
                    s.nfds -= 1;
                } else {
                    k += 1;
                }
            }
            s.start = (s.start + whole) % RING;
            s.len -= whole;
            s.read += whole as u64;
            s.bounds.copy_within(1..s.nbounds, 0);
            s.tags.copy_within(1..s.nbounds, 0);
            s.nbounds -= 1;
            s.recs += 1;
            wake(s);
            return Ok((kept as i64, off < size));
        }
        if s.eof {
            return Ok((0, false));
        }
        if nonblock {
            return Err(-EAGAIN);
        }
        wait(id, until)?;
    }
}

/// Sends `len` bytes at `buf` with the files `fds` (numbers in `lx`).
fn send(lx: &mut Lx, root: u64, fd: i64, buf: u64, len: u64, fds: &[i32], flags: u64) -> Result<i64, i64> {
    let (id, gen, nonblock) = of(lx, fd)?;
    let nonblock = nonblock || flags & MSG_DONTWAIT != 0;
    let len = len.min(IO_MAX) as usize;
    let files = travellers(lx, fds)?;
    let files = &files[..fds.len()];
    let until = deadline(get(id, gen)?.limits[1]);
    let mut done = 0;
    loop {
        let s = get(id, gen)?;
        if s.state != State::Connected {
            return Err(-ENOTCONN);
        }
        if s.no_send {
            return Err(-EPIPE);
        }
        let carried = if done == 0 { files } else { &[][..] };
        match s.peer {
            Peer::None => return if done > 0 { Ok(done as i64) } else { Err(-EPIPE) },
            Peer::Compositor(c) => {
                let src = user(lx, root, buf, len as u64, false).ok_or(-EFAULT)?;
                return compositor::receive(c, src, carried).map(|n| n as i64);
            }
            Peer::Sock(p, pg) => {
                let o = get(p, pg)?;
                let room = RING - o.len;
                if room > 0 && done < len {
                    if o.nfds + carried.len() > QUEUE {
                        return if done > 0 { Ok(done as i64) } else { Err(-ETOOMANYREFS) };
                    }
                    let n = room.min(len - done);
                    let src = user(lx, root, buf + done as u64, n as u64, false).ok_or(-EFAULT)?;
                    let o = get(p, pg)?;
                    let at = o.read + o.len as u64;
                    for f in carried {
                        o.fds[o.nfds] = (*f, at);
                        o.nfds += 1;
                    }
                    let r = ring(o);
                    for (k, b) in src.iter().enumerate() {
                        r[(o.start + o.len + k) % RING] = *b;
                    }
                    o.len += n;
                    done += n;
                    wake(o);
                }
                if done == len {
                    return Ok(done as i64);
                }
                if nonblock {
                    return if done > 0 { Ok(done as i64) } else { Err(-EAGAIN) };
                }
                // Wait for the peer to read.
                if super::signal::interrupted() {
                    return if done > 0 { Ok(done as i64) } else { Err(-EINTR) };
                }
                if let Err(e) = late(until) {
                    return if done > 0 { Ok(done as i64) } else { Err(e) };
                }
                let me = sched::current_slot();
                get(p, pg)?.waiters.add(me);
                sched::block(until);
                if let Ok(o) = get(p, pg) {
                    o.waiters.remove(me);
                }
                // The files are still to go: they must still be open here,
                // or the copies above could name objects freed (and their
                // ids taken again) while this waited.
                if done == 0 && fds.iter().zip(files).any(|(&n, f)| lx.fds.get(n as i64).copied() != Some(*f)) {
                    return Err(-EBADF);
                }
            }
        }
    }
}

/// Receives at most `len` bytes into `buf`; the files that came with them
/// go to `files` (or are dropped when `files` is `None`). Never reads past
/// the start of the next files, so files arrive with their bytes. With
/// `MSG_PEEK`, looks at the bytes after the first `skip`, which stay.
fn recv(lx: &mut Lx, root: u64, fd: i64, buf: u64, len: u64, flags: u64, mut files: Option<&mut ([Fd; QUEUE], usize)>, skip: usize) -> Result<i64, i64> {
    let (id, gen, nonblock) = of(lx, fd)?;
    let nonblock = nonblock || flags & MSG_DONTWAIT != 0;
    let len = len.min(IO_MAX) as usize;
    let until = deadline(get(id, gen)?.limits[0]);
    let peek = flags & MSG_PEEK != 0;
    // What came before, when all of `len` is waited for.
    let mut done = 0;
    loop {
        let s = get(id, gen)?;
        if s.state != State::Connected {
            return Err(-ENOTCONN);
        }
        let from = s.read + skip as u64;
        if s.len > skip && len > 0 {
            let mut n = (len - done).min(s.len - skip);
            if let Some(next) = s.fds[..s.nfds].iter().map(|f| f.1).filter(|p| *p > from).min() {
                n = n.min((next - from) as usize);
            }
            let dest = user(lx, root, buf + done as u64, n as u64, true).ok_or(-EFAULT)?;
            let s = get(id, gen)?;
            let r = ring(s);
            for (k, b) in dest.iter_mut().enumerate() {
                *b = r[(s.start + skip + k) % RING];
            }
            if peek {
                look(s, from + n as u64, files);
                return Ok(n as i64);
            }
            // The files of these bytes.
            let end = s.read + n as u64;
            let had = s.nfds;
            let mut k = 0;
            while k < s.nfds {
                if s.fds[k].1 < end {
                    match files.as_deref_mut() {
                        Some(o) if o.1 < QUEUE => {
                            o.0[o.1] = s.fds[k].0;
                            o.1 += 1;
                        }
                        _ => super::io::dirty(),
                    }
                    s.fds.copy_within(k + 1..s.nfds, k);
                    s.nfds -= 1;
                } else {
                    k += 1;
                }
            }
            s.start = (s.start + n) % RING;
            s.len -= n;
            s.read = end;
            wake(s);
            if let Peer::Compositor(c) = s.peer {
                compositor::flush(c);
            }
            done += n;
            if flags & MSG_WAITALL == 0 || done == len || s.nfds != had {
                return Ok(done as i64);
            }
            continue;
        }
        if len == 0 || s.eof {
            return Ok(done as i64);
        }
        if let Err(e) = if nonblock { Err(-EAGAIN) } else { wait(id, until) } {
            return if done > 0 { Ok(done as i64) } else { Err(e) };
        }
    }
}

pub fn read(lx: &mut Lx, root: u64, fd: i64, buf: u64, len: u64) -> Result<i64, i64> {
    let r = if is_msgs(lx, fd)? { recv_msg(lx, root, fd, Bufs::One(buf, len.min(IO_MAX)), 0, None, &mut { Name::EMPTY }).map(|r| r.0) } else { recv(lx, root, fd, buf, len, 0, None, 0) };
    super::io::collect_if_needed();
    r
}

/// `readv` and `writev` on a socket that keeps messages apart: one message.
/// None: not such a socket.
pub fn vector(lx: &mut Lx, root: u64, fd: i64, iov: u64, count: u64, out: bool) -> Result<Option<i64>, i64> {
    if !is_msgs(lx, fd)? {
        return Ok(None);
    }
    let bufs = Bufs::Iov(iov, count);
    if bufs.total(lx, root)? == 0 {
        return Ok(Some(0));
    }
    if out {
        return send_msg(lx, root, fd, bufs, &[], 0, None).map(Some);
    }
    let r = recv_msg(lx, root, fd, bufs, 0, None, &mut { Name::EMPTY });
    super::io::collect_if_needed();
    r.map(|r| Some(r.0))
}

pub fn write(lx: &mut Lx, root: u64, fd: i64, buf: u64, len: u64) -> Result<i64, i64> {
    if is_msgs(lx, fd)? {
        return send_msg(lx, root, fd, Bufs::One(buf, len), &[], 0, None);
    }
    send(lx, root, fd, buf, len, &[], 0)
}

/// `sendto` (with an address only to a datagram socket).
pub fn sendto(lx: &mut Lx, root: u64, cwd: &jinxed::fs::Path, a: [u64; 6]) -> Result<i64, i64> {
    // MSG_EOR and MSG_MORE change nothing here.
    if a[3] & !(MSG_DONTWAIT | MSG_NOSIGNAL | 0x80 | 0x8000) != 0 {
        return Err(-EOPNOTSUPP);
    }
    if is_msgs(lx, a[0] as i64)? {
        let to = if a[4] != 0 && a[5] != 0 { Some(name_of(lx, root, cwd, a[4], a[5])?) } else { None };
        return send_msg(lx, root, a[0] as i64, Bufs::One(a[1], a[2]), &[], a[3], to.as_ref());
    }
    if a[4] != 0 {
        return Err(-EISCONN);
    }
    send(lx, root, a[0] as i64, a[1], a[2], &[], a[3])
}

/// The same for a message: nothing at all if who sent it has no name.
fn tell_from(lx: &mut Lx, root: u64, from: &Name, addr: u64, alen: u64) -> Result<(), i64> {
    if from.len > 0 {
        return tell(lx, root, from, addr, alen);
    }
    user(lx, root, alen, 4, true).ok_or(-EFAULT)?.fill(0);
    Ok(())
}

/// `recvfrom`.
pub fn recvfrom(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    super::inet::unheard(a[3])?;
    let mut from = Name::EMPTY;
    let n = if is_msgs(lx, a[0] as i64)? {
        recv_msg(lx, root, a[0] as i64, Bufs::One(a[1], a[2].min(IO_MAX)), a[3], None, &mut from)?.0
    } else {
        recv(lx, root, a[0] as i64, a[1], a[2], a[3], None, 0)?
    };
    if a[4] != 0 {
        tell_from(lx, root, &from, a[4], a[5])?;
    }
    super::io::collect_if_needed();
    Ok(n)
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

/// `sendmsg`: the bytes of every iovec, one after the other; files go
/// with the first byte.
pub fn sendmsg(lx: &mut Lx, root: u64, cwd: &jinxed::fs::Path, fd: i64, msg: u64, flags: u64) -> Result<i64, i64> {
    let h: [u8; 56] = user(lx, root, msg, 56, false).ok_or(-EFAULT)?.try_into().unwrap();
    let (iov, iovlen, ctl, ctllen) = (u64_at(&h, 16), u64_at(&h, 24), u64_at(&h, 32), u64_at(&h, 40));
    let msgs = is_msgs(lx, fd)?;
    let (to, tolen) = (u64_at(&h, 0), u32::from_le_bytes(h[8..12].try_into().unwrap()) as u64);
    let to = match (to != 0 && tolen != 0, msgs) {
        (true, true) => Some(name_of(lx, root, cwd, to, tolen)?),
        (true, false) => return Err(-EISCONN),
        _ => None,
    };
    if iovlen > UIO_MAXIOV {
        return Err(-EINVAL);
    }
    // The files of the SCM_RIGHTS messages.
    let mut fds = [0i32; 28];
    let mut nfds = 0;
    let mut at = 0;
    // What is of use takes a few hundred bytes.
    if ctllen > 4096 {
        return Err(-ENOBUFS);
    }
    while at + 16 <= ctllen {
        let c: [u8; 16] = user(lx, root, ctl + at, 16, false).ok_or(-EFAULT)?.try_into().unwrap();
        let clen = u64_at(&c, 0);
        let (level, ty) = (u32::from_le_bytes(c[8..12].try_into().unwrap()), u32::from_le_bytes(c[12..16].try_into().unwrap()));
        if clen < 16 || at + clen > ctllen {
            return Err(-EINVAL);
        }
        if level as u64 == SOL_SOCKET && ty == SCM_RIGHTS {
            let n = ((clen - 16) / 4) as usize;
            if nfds + n > fds.len() {
                return Err(-ETOOMANYREFS);
            }
            let body = user(lx, root, ctl + at + 16, n as u64 * 4, false).ok_or(-EFAULT)?;
            for k in 0..n {
                fds[nfds] = i32::from_le_bytes(body[k * 4..k * 4 + 4].try_into().unwrap());
                nfds += 1;
            }
        } else if level as u64 == SOL_SOCKET && ty == SCM_CREDENTIALS {
            // Who it is (D-Bus says so): nobody here asks to be told
            // (`SO_PASSCRED`), only a lie is refused.
            let who = user(lx, root, ctl + at + 16, 12, false).ok_or(-EFAULT)?;
            if clen != 28 || who[4..8] != abi::UID.to_le_bytes() || who[8..12] != abi::UID.to_le_bytes() {
                return Err(-EPERM);
            }
        } else {
            return Err(-EINVAL);
        }
        at += (clen + 7) & !7;
    }
    if msgs {
        return send_msg(lx, root, fd, Bufs::Iov(iov, iovlen), &fds[..nfds], flags & MSG_DONTWAIT, to.as_ref());
    }
    let mut total = 0i64;
    for i in 0..iovlen {
        let v: [u8; 16] = user(lx, root, iov + i * 16, 16, false).ok_or(-EFAULT)?.try_into().unwrap();
        let (base, len) = (u64_at(&v, 0), u64_at(&v, 8));
        if len == 0 && !(total == 0 && nfds > 0 && i + 1 == iovlen) {
            continue;
        }
        let carried = if total == 0 { &fds[..nfds] } else { &[][..] };
        match send(lx, root, fd, base, len, carried, flags & MSG_DONTWAIT) {
            Ok(n) => {
                total += n;
                if (n as u64) < len {
                    break;
                }
            }
            Err(e) if total == 0 => return Err(e),
            Err(_) => break,
        }
    }
    Ok(total)
}

/// `recvmsg`: the bytes into the iovecs, the files that came with them as
/// one SCM_RIGHTS message.
pub fn recvmsg(lx: &mut Lx, root: u64, fd: i64, msg: u64, flags: u64) -> Result<i64, i64> {
    let h: [u8; 56] = user(lx, root, msg, 56, false).ok_or(-EFAULT)?.try_into().unwrap();
    let (iov, iovlen, ctl, ctllen) = (u64_at(&h, 16), u64_at(&h, 24), u64_at(&h, 32), u64_at(&h, 40));
    if iovlen > UIO_MAXIOV {
        return Err(-EINVAL);
    }
    let mut got = ([Fd::Free; QUEUE], 0usize);
    let mut total = 0i64;
    let mut out_flags = 0u32;
    let msgs = is_msgs(lx, fd)?;
    let mut from = Name::EMPTY;
    if msgs {
        let (n, cut) = recv_msg(lx, root, fd, Bufs::Iov(iov, iovlen), flags, Some(&mut got), &mut from)?;
        total = n;
        if cut {
            out_flags |= MSG_TRUNC as u32;
        }
    }
    for i in 0..if msgs { 0 } else { iovlen } {
        let v: [u8; 16] = user(lx, root, iov + i * 16, 16, false).ok_or(-EFAULT)?.try_into().unwrap();
        let (base, len) = (u64_at(&v, 0), u64_at(&v, 8));
        if len == 0 {
            continue;
        }
        // No wait with files in hand: nothing else keeps them open.
        let f = if (total == 0 || flags & MSG_WAITALL != 0) && got.1 == 0 { flags } else { flags | MSG_DONTWAIT };
        match recv(lx, root, fd, base, len, f, Some(&mut got), if flags & MSG_PEEK != 0 { total as usize } else { 0 }) {
            Ok(n) => {
                total += n;
                if (n as u64) < len {
                    break;
                }
            }
            Err(e) if total == 0 => return Err(e),
            Err(_) => break,
        }
    }
    // The files: as many as fit in the control buffer and the table.
    let room = if ctllen >= 16 { ((ctllen - 16) / 4) as usize } else { 0 };
    let mut nums = [0i32; QUEUE];
    let mut n = 0;
    for &f in &got.0[..got.1] {
        if !super::io::alive(&f) {
            continue; // freed while it travelled: as if closed
        }
        if n < room {
            if let Some(num) = lx.fds.open(f, flags & MSG_CMSG_CLOEXEC != 0) {
                nums[n] = num as i32;
                n += 1;
                continue;
            }
        }
        out_flags |= MSG_CTRUNC;
    }
    let mut ctl_used = 0u64;
    if n > 0 {
        let clen = 16 + 4 * n as u64;
        let c = user(lx, root, ctl, clen, true).ok_or(-EFAULT)?;
        c[..8].copy_from_slice(&clen.to_le_bytes());
        c[8..12].copy_from_slice(&(SOL_SOCKET as u32).to_le_bytes());
        c[12..16].copy_from_slice(&SCM_RIGHTS.to_le_bytes());
        for k in 0..n {
            c[16 + 4 * k..20 + 4 * k].copy_from_slice(&nums[k].to_le_bytes());
        }
        ctl_used = (clen + 7) & !7;
        ctl_used = ctl_used.min(ctllen);
    }
    let name = u64_at(&h, 0);
    if name != 0 {
        tell_from(lx, root, &from, name, msg + 8)?;
    }
    let hw = user(lx, root, msg, 56, true).ok_or(-EFAULT)?;
    hw[40..48].copy_from_slice(&ctl_used.to_le_bytes());
    hw[48..52].copy_from_slice(&out_flags.to_le_bytes());
    if out_flags != 0 {
        super::io::collect();
    }
    Ok(total)
}

/// `shutdown`.
pub fn shutdown(lx: &mut Lx, fd: i64, how: u64) -> Result<i64, i64> {
    let (id, gen, _) = of(lx, fd)?;
    let s = get(id, gen)?;
    if s.state != State::Connected {
        return Err(-ENOTCONN);
    }
    if how > 2 {
        return Err(-EINVAL);
    }
    if how != 1 {
        s.eof = true;
        wake(s);
    }
    if how != 0 {
        s.no_send = true;
        if let Peer::Sock(p, pg) = s.peer {
            if let Some(o) = get(p, pg).ok().filter(|o| o.peer == Peer::Sock(id, gen)) {
                o.eof = true;
                wake(o);
            }
        }
    }
    Ok(0)
}

/// `getsockname` and `getpeername`.
pub fn name(lx: &mut Lx, root: u64, fd: i64, addr: u64, alen: u64, peer: bool) -> Result<i64, i64> {
    let (id, gen, _) = of(lx, fd)?;
    let s = get(id, gen)?;
    let name = match (peer, s.peer) {
        (false, _) => s.name,
        (true, Peer::Compositor(_)) => {
            let mut n = Name::EMPTY;
            let b = compositor::SOCKET.as_bytes();
            n.bytes[..b.len()].copy_from_slice(b);
            n.len = b.len();
            n
        }
        (true, Peer::Sock(p, pg)) => get(p, pg).map(|o| o.name).unwrap_or(Name::EMPTY),
        (true, Peer::None) => return Err(-ENOTCONN),
    };
    tell(lx, root, &name, addr, alen)?;
    Ok(0)
}

/// `setsockopt`: the time limits; the others change nothing here.
pub fn setsockopt(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    let (id, gen, _) = of(lx, a[0] as i64)?;
    match (a[1], a[2]) {
        (SOL_SOCKET, 20) => get(id, gen)?.limits[0] = time_opt(lx, root, a[3], a[4])?,
        (SOL_SOCKET, 21) => get(id, gen)?.limits[1] = time_opt(lx, root, a[3], a[4])?,
        (SOL_SOCKET, _) => {}
        _ => return Err(-EOPNOTSUPP),
    }
    Ok(0)
}

/// `getsockopt`: the few options programs ask.
pub fn getsockopt(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    let (id, gen, _) = of(lx, a[0] as i64)?;
    let s = get(id, gen)?;
    if a[1] != SOL_SOCKET {
        return Err(-EOPNOTSUPP);
    }
    let mut v = [0u8; 16];
    let int = |x: u32| [x, 0, 0, 0];
    let (words, size) = match a[2] {
        // SO_TYPE, SO_ERROR, SO_SNDBUF, SO_RCVBUF, SO_ACCEPTCONN
        3 => (int(s.ty as u32), 4),
        4 => (int(0), 4),
        7 | 8 => (int(RING as u32), 4),
        30 => (int((s.state == State::Listening) as u32), 4),
        // SO_PROTOCOL, SO_DOMAIN
        38 => (int(0), 4),
        39 => (int(AF_UNIX as u32), 4),
        // SO_RCVTIMEO, SO_SNDTIMEO: a `timeval`
        n @ (20 | 21) => {
            let ms = s.limits[n as usize - 20];
            let sec = ms / 1000;
            ([sec as u32, (sec >> 32) as u32, (ms % 1000) as u32 * 1000, 0], 16)
        }
        // SO_PEERCRED: the peer's process (the compositor is jinxed: 0).
        17 => {
            let pid = match s.peer {
                Peer::Sock(p, pg) => get(p, pg).map_or(0, |o| o.pid),
                _ => 0,
            };
            ([pid, abi::UID, abi::UID, 0], 12)
        }
        _ => return Err(-ENOPROTOOPT),
    };
    for (b, w) in v.chunks_mut(4).zip(words) {
        b.copy_from_slice(&w.to_le_bytes());
    }
    let l = user(lx, root, a[4], 4, true).ok_or(-EFAULT)?;
    let have = (u32::from_le_bytes(l[..4].try_into().unwrap()) as usize).min(size);
    l.copy_from_slice(&(have as u32).to_le_bytes());
    user(lx, root, a[3], have as u64, true).ok_or(-EFAULT)?.copy_from_slice(&v[..have]);
    Ok(0)
}

/// `poll` events of a socket: POLLIN, POLLOUT, POLLHUP, POLLRDHUP.
pub fn events(id: u8, gen: u16) -> i16 {
    let Ok(s) = get(id, gen) else { return POLLNVAL };
    match s.state {
        State::Listening => if s.nback > 0 { POLLIN } else { 0 },
        State::Fresh | State::Free => POLLOUT | if s.nbounds > 0 { POLLIN } else { 0 },
        State::Connected => {
            let mut e = 0;
            if s.len > 0 || s.nbounds > 0 || s.eof {
                e |= POLLIN;
            }
            if s.eof {
                e |= POLLRDHUP;
            }
            match s.peer {
                Peer::None => e |= POLLHUP,
                Peer::Sock(p, pg) => {
                    // (Whoever sends to a datagram socket that is gone hears of it.)
                    if get(p, pg).map_or(s.dgram(), |o| o.len < RING && o.nbounds < QUEUE) && !s.no_send {
                        e |= POLLOUT;
                    }
                }
                Peer::Compositor(_) => e |= POLLOUT,
            }
            e
        }
    }
}

/// The running task wants to hear when socket `id` (or its peer)
/// changes.
pub fn watch(id: u8) {
    let me = sched::current_slot();
    let s = &mut socks()[id as usize];
    s.waiters.add(me);
    if let Peer::Sock(p, _) = s.peer {
        socks()[p as usize].waiters.add(me);
    }
}

/// The task in `slot` waits for no socket anymore.
pub fn ended(slot: usize) {
    for s in socks().iter_mut() {
        s.waiters.remove(slot);
    }
}

/// Marks what the sockets someone holds hold: files on their way, and
/// connections waiting for `accept`. A socket only another socket nobody
/// holds carries stays unmarked, and goes.
pub fn mark(seen: &mut Seen) {
    for (id, s) in socks().iter().enumerate() {
        if s.state == State::Free || !seen.has_sock(id) {
            continue;
        }
        for (f, _) in &s.fds[..s.nfds] {
            seen.mark(f);
        }
        if s.state == State::Listening {
            for &(b, bg) in &s.backlog[..s.nback] {
                if gen_of(b) == Some(bg) {
                    seen.sock(b as usize);
                }
            }
        }
    }
}

/// Does some socket carry a file `f` matches?
pub fn carries(mut f: impl FnMut(&Fd) -> bool) -> bool {
    socks().iter().filter(|s| s.state != State::Free).any(|s| s.fds[..s.nfds].iter().any(|(x, _)| f(x)))
}

/// Frees the sockets nothing holds; true if it freed some.
pub fn sweep(seen: &Seen) -> bool {
    let mut freed = false;
    for id in 0..MAX {
        if socks()[id].state != State::Free && !seen.has_sock(id) {
            free(id);
            freed = true;
        }
    }
    freed
}

/// Wakes everyone waiting on a socket (something closed).
pub fn wake_all() {
    for s in socks().iter_mut().filter(|s| s.state != State::Free) {
        wake(s);
    }
}

/// A socket bound to `path`: its inode number, for `stat` of the name
/// (Linux shows the name in its folder).
pub fn named(path: &str) -> Option<u64> {
    socks().iter().position(|s| s.state != State::Free && s.bound && s.name.as_bytes() == path.as_bytes()).map(|i| ino(i as u8))
}

/// `unlink` of a socket's name: it is free again, and no one can connect
/// to it (sockets already joined stay). False if no socket has it.
pub fn unname(path: &str) -> bool {
    let mut found = false;
    for s in socks().iter_mut().filter(|s| s.state != State::Free && s.bound && s.name.as_bytes() == path.as_bytes()) {
        s.bound = false;
        found = true;
    }
    found
}

/// Calls `f` with each socket: does it listen, is it connected, its type
/// and its name.
pub fn each(mut f: impl FnMut(u8, bool, bool, u8, &[u8])) {
    for (i, s) in socks().iter().enumerate().filter(|(_, s)| s.state != State::Free) {
        f(i as u8, s.state == State::Listening, s.state == State::Connected, s.ty, s.name.as_bytes());
    }
}

/// `fstat` of a socket: its inode number.
pub fn ino(id: u8) -> u64 {
    0x2000 + id as u64
}
