//! IPv4 and IPv6 sockets for Linux programs (`AF_INET`, `AF_INET6`): TCP
//! connections and UDP datagrams over jinxed's own stack (`jinxed::net`,
//! through `netdev`), and both inside jinxed for 127.0.0.1 and ::1.
//!
//! A TCP socket that connects to another host is a socket of the stack,
//! whose rings hold the bytes. One that connects to 127.0.0.1 (or to
//! one of arcane's own addresses) meets a listening socket of a Linux
//! program here: each end then gets a 16 KiB ring of its own, as Unix
//! sockets do. A listening socket also listens in the stack, for other
//! hosts and arcane's own programs. A UDP socket holds a port in the stack;
//! datagrams for it wait in its ring, 8 at most, each in one frame (1472
//! bytes).
//!
//! The firewall (`crate::firewall`) goes by the program that listens, or
//! that bound the UDP port: each socket keeps whose it is, and whether the
//! rules let others in to it.
//!
//! An IPv4 address is `::ffff:a.b.c.d` inside (`jinxed::net::Addr`), as an
//! IPv6 socket for both sees it (RFC 3493, 3.7).
//!
//! The stack runs on the timer (`netdev::poll`); after each poll,
//! `changed` wakes the tasks waiting on a socket whose readiness moved.
//! Like Unix sockets, these have no counts: one lives while a program
//! holds a file for it, or a listening socket keeps it for `accept`
//! (`io::collect`).

use jinxed::tasks::Slots;
use core::ptr::addr_of_mut;

use jinxed::linux::abi::*;
use jinxed::linux::fds::Fd;
use jinxed::net::wall::who;
use jinxed::net::{clash, hears, Addr as Ip, Error, Listener, Poll, Socket};
use jinxed::linux::procfs;

use super::io::{self, Seen, POLLHUP, POLLIN, POLLOUT, POLLRDHUP};
use super::mem::{bytes, read_into, user};
use super::{Lx, IO_MAX};
use crate::{firewall, netdev, process, sched};

pub const MAX: usize = 96;
const TCP_MAX: usize = 64;
const UDP_MAX: usize = 32;
/// A socket's ring: loopback bytes, or datagrams in slots.
const RING: usize = 16 << 10;
const RING_PAGES: u64 = (RING as u64) / 4096;
const SLOT: usize = 2048;
const SLOTS: usize = RING / SLOT;
/// The largest datagram.
const DGRAM: usize = jinxed::net::UDP_MAX;
/// Loopback connections waiting for `accept`.
const BACKLOG: usize = 8;
/// Free frames jinxed keeps for itself.
const RESERVE: u64 = 1024;
/// How long a call waits for arcane to have an address.
const DHCP_MS: u64 = 5000;

pub const AF_INET: u64 = 2;
pub const AF_INET6: u64 = 10;
const SOCK_STREAM: u64 = 1;
const SOCK_DGRAM: u64 = 2;
const SOCK_NONBLOCK: u64 = 0o4000;
const SOCK_CLOEXEC: u64 = 0o2000000;
const IPPROTO_IP: u64 = 0;
const IPPROTO_TCP: u64 = 6;
const IPPROTO_UDP: u64 = 17;
const IPPROTO_IPV6: u64 = 41;
const IPV6_V6ONLY: u64 = 26;
const SOL_SOCKET: u64 = 1;
const MSG_OOB: u64 = 0x1;
const MSG_PEEK: u64 = 0x2;
const MSG_TRUNC: u64 = 0x20;
const MSG_DONTWAIT: u64 = 0x40;
const MSG_WAITALL: u64 = 0x100;
const MSG_ERRQUEUE: u64 = 0x2000;
const POLLERR: i16 = 0x8;
const FIONREAD: u64 = 0x541B;

// Error numbers only sockets give.

const EADDRNOTAVAIL: i64 = 99;
const ENETUNREACH: i64 = 101;
const ECONNRESET: i64 = 104;
const EALREADY: i64 = 114;
const EINPROGRESS: i64 = 115;

/// Options kept only to be read back.
const OPT_REUSEADDR: u32 = 1;
const OPT_KEEPALIVE: u32 = 2;
const OPT_NODELAY: u32 = 4;
const OPT_BROADCAST: u32 = 8;
const OPT_REUSEPORT: u32 = 16;

type Addr = (Ip, u16);
const ANY: Addr = (Ip::ANY, 0);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Free,
    /// Not connected (UDP sockets stay so: `peer` is where they send).
    Fresh,
    /// A connection through the stack: its socket there.
    Net(Socket),
    /// Waiting for connections: from this machine in `backlog`, others in
    /// the stack.
    Listening(Listener),
    /// A loopback connection, and its other end (None: gone).
    Local(Option<(u8, u16)>),
    /// The connection is over; `err` may tell why, once.
    Over,
}

#[derive(Clone, Copy)]
struct Inet {
    state: State,
    tcp: bool,
    /// `AF_INET6`, and then only that (`IPV6_V6ONLY`).
    v6: bool,
    only6: bool,
    gen: u16,
    /// The address it is bound to (port 0: none yet).
    local: Addr,
    /// Where it is connected, or sends (port 0: nowhere).
    peer: Addr,
    /// An error to tell once (`SO_ERROR`, or the next call): -errno, 0 none.
    err: i64,
    shut_rd: bool,
    shut_wr: bool,
    /// Loopback: the other end sends no more.
    eof: bool,
    /// The connection was up once (reading after its end gives 0, not
    /// ENOTCONN).
    opened: bool,
    /// Its UDP port is held in the stack.
    in_stack: bool,
    /// The program that listens with it, or chose its port (`wall::who`;
    /// 0: none did), and whether the firewall lets others in to it.
    who: u64,
    let_in: bool,
    opts: u32,
    /// `TCP_KEEPIDLE`, `TCP_KEEPINTVL` (seconds) and `TCP_KEEPCNT`.
    keep: [u32; 3],
    tos: u32,
    /// `connect` chose the address of `local`, not `bind` (UDP).
    chosen: bool,
    /// `SO_RCVTIMEO` and `SO_SNDTIMEO`, in ms (0: none).
    rcv_ms: u64,
    snd_ms: u64,
    /// Its ring's first frame (0: none); where the bytes (or slots) start,
    /// and how many there are.
    ring: u64,
    head: usize,
    len: usize,
    backlog: [(u8, u16); BACKLOG],
    nback: usize,
    /// Task slots waiting for it to change, and what it was then.
    waiters: Slots,
    last: i16,
}

const EMPTY: Inet = Inet {
    state: State::Free,
    tcp: false,
    v6: false,
    only6: false,
    gen: 0,
    local: ANY,
    peer: ANY,
    err: 0,
    shut_rd: false,
    shut_wr: false,
    eof: false,
    opened: false,
    in_stack: false,
    who: 0,
    let_in: false,
    opts: 0,
    keep: [7200, 75, 9],
    tos: 0,
    chosen: false,
    rcv_ms: 0,
    snd_ms: 0,
    ring: 0,
    head: 0,
    len: 0,
    backlog: [(0, 0); BACKLOG],
    nback: 0,
    waiters: Slots::EMPTY,
    last: 0,
};

static mut INETS: [Inet; MAX] = [EMPTY; MAX];

fn all() -> &'static mut [Inet; MAX] {
    unsafe { &mut *addr_of_mut!(INETS) }
}

fn get(id: u8, gen: u16) -> Result<&'static mut Inet, i64> {
    all().get_mut(id as usize).filter(|s| s.state != State::Free && s.gen == gen).ok_or(-EBADF)
}

pub fn gen_of(id: u8) -> Option<u16> {
    all().get(id as usize).filter(|s| s.state != State::Free).map(|s| s.gen)
}

fn ring(s: &Inet) -> &'static mut [u8] {
    // SAFETY: the socket's own contiguous frames.
    unsafe { core::slice::from_raw_parts_mut(process::frame_ptr(s.ring), RING) }
}

fn give_ring(s: &mut Inet) -> Result<(), i64> {
    if s.ring == 0 {
        if process::frames().free_count() < RESERVE + RING_PAGES {
            return Err(-ENOMEM);
        }
        s.ring = process::frames().alloc_contiguous(RING_PAGES).ok_or(-ENOMEM)?;
        (s.head, s.len) = (0, 0);
    }
    Ok(())
}

fn wake(s: &mut Inet) {
    super::io::changed();
    for slot in s.waiters.iter() {
        sched::wake_slot(slot);
    }
}

/// The other end of a loopback connection, if it is still there.
fn other(s: &Inet) -> Option<&'static mut Inet> {
    match s.state {
        State::Local(Some((p, pg))) => get(p, pg).ok(),
        _ => None,
    }
}

impl Inet {
    /// Any address, for its family.
    fn any(&self) -> Ip {
        if self.v6 { Ip::ANY } else { Ip::ANY4 }
    }

    /// Can it send to `to`? Not to IPv4 if it is for IPv6 only, or has an
    /// address of the other kind.
    fn reaches(&self, to: Ip) -> Result<(), i64> {
        let own = self.local.0;
        let no = to.is_v4() && self.only6 || !own.unspecified() && own.is_v4() != to.is_v4();
        if no { Err(-ENETUNREACH) } else { Ok(()) }
    }
}

/// Is `ip` this machine?
fn is_local(ip: Ip) -> bool {
    ip.unspecified() || netdev::stack_now().is_some_and(|(st, _)| st.ours(ip))
}

/// Where a program that sends to `to` means: to any address is to this
/// machine.
fn aim(to: Addr) -> Addr {
    match to.0 {
        Ip::ANY => (Ip::LOCAL, to.1),
        Ip::ANY4 => (Ip::LOCAL4, to.1),
        _ => to,
    }
}

fn errno(e: Error) -> i64 {
    -match e {
        Error::Refused => ECONNREFUSED,
        Error::Closed => ECONNRESET,
        Error::TimedOut => ETIMEDOUT,
        Error::Busy => EAGAIN,
        Error::BadArgument | Error::NoNetwork | Error::NotFound => ENETUNREACH,
        _ => ECONNRESET,
    }
}

/// A free socket, of the family and with the options of `like`.
fn alloc(tcp: bool, with_ring: bool, like: &Inet) -> Result<(u8, u16), i64> {
    let used = all().iter().filter(|s| s.state != State::Free && s.tcp == tcp).count();
    if used >= if tcp { TCP_MAX } else { UDP_MAX } {
        return Err(-ENOMEM);
    }
    let id = all().iter().position(|s| s.state == State::Free).ok_or(-ENOMEM)?;
    let s = &mut all()[id];
    let gen = s.gen.wrapping_add(1);
    *s = Inet { state: State::Fresh, tcp, gen, v6: like.v6, only6: like.only6, opts: like.opts, keep: like.keep, ..EMPTY };
    if with_ring {
        if let Err(e) = give_ring(s) {
            s.state = State::Free;
            return Err(e);
        }
    }
    Ok((id as u8, gen))
}

fn free(id: usize) {
    let s = all()[id];
    if s.ring != 0 {
        for k in 0..RING_PAGES {
            process::frames().free(s.ring + k * 4096);
        }
    }
    match s.state {
        State::Net(sock) => {
            if let Some((st, now)) = netdev::stack_now() {
                st.close(sock, now);
            }
        }
        State::Listening(door) => {
            if let Some((st, _)) = netdev::stack_now() {
                st.unlisten(door);
            }
        }
        State::Local(_) => {
            if let Some(o) = other(&s) {
                o.eof = true;
                o.state = State::Local(None);
                wake(o);
            }
        }
        _ => {}
    }
    if s.in_stack && !shared(id, s.local.1) {
        if let Some((st, _)) = netdev::stack_now() {
            st.udp_close(s.local.1);
        }
    }
    wake(&mut all()[id]);
    all()[id] = Inet { gen: s.gen, ..EMPTY };
    // Connections it never accepted end too (nothing else holds them).
    for &(b, bg) in &s.backlog[..s.nback] {
        if gen_of(b) == Some(bg) {
            free(b as usize);
        }
    }
}

fn open_fd(lx: &mut Lx, id: u8, gen: u16, flags: u64) -> Result<i64, i64> {
    match lx.fds.open(Fd::Inet { id, gen, nonblock: flags & SOCK_NONBLOCK != 0 }, flags & SOCK_CLOEXEC != 0) {
        Some(fd) => Ok(fd),
        None => {
            io::collect();
            Err(-EMFILE)
        }
    }
}

/// Is file `fd` one of these sockets?
pub fn is(lx: &mut Lx, fd: u64) -> bool {
    matches!(lx.fds.get(fd as i64), Some(Fd::Inet { .. }))
}

fn of(lx: &mut Lx, fd: i64) -> Result<(u8, u16, bool), i64> {
    match lx.fds.get(fd) {
        Some(Fd::Inet { id, gen, nonblock }) => Ok((*id, *gen, *nonblock)),
        Some(_) => Err(-ENOTSOCK),
        None => Err(-EBADF),
    }
}

/// `socket(AF_INET, ...)` and `socket(AF_INET6, ...)`.
pub fn socket(lx: &mut Lx, domain: u64, ty: u64, proto: u64) -> Result<i64, i64> {
    if ty & !(SOCK_NONBLOCK | SOCK_CLOEXEC | 0xf) != 0 {
        return Err(-EINVAL);
    }
    let tcp = match (ty & 0xf, proto) {
        (SOCK_STREAM, IPPROTO_IP | IPPROTO_TCP) => true,
        (SOCK_DGRAM, IPPROTO_IP | IPPROTO_UDP) => false,
        (SOCK_STREAM | SOCK_DGRAM, _) => return Err(-EPROTONOSUPPORT),
        _ => return Err(-EPROTONOSUPPORT),
    };
    let (id, gen) = alloc(tcp, !tcp, &Inet { v6: domain == AF_INET6, ..EMPTY })?;
    open_fd(lx, id, gen, ty)
}

/// The address for a socket like `s` in a `sockaddr_in` or `sockaddr_in6`
/// (`AF_UNSPEC` reads as None).
fn addr_in(lx: &mut Lx, root: u64, s: &Inet, addr: u64, len: u64) -> Result<Option<Addr>, i64> {
    if len < 2 {
        return Err(-EINVAL);
    }
    let mut a = [0; 28];
    let a = &mut a[..len.min(28) as usize];
    if !read_into(lx, root, addr, a) {
        return Err(-EFAULT);
    }
    let port = |a: &[u8]| u16::from_be_bytes([a[2], a[3]]);
    match u16::from_le_bytes([a[0], a[1]]) as u64 {
        0 => Ok(None),
        // A UDP socket for both takes IPv4's too, as on Linux.
        AF_INET if s.v6 && (s.tcp || s.only6) => Err(if len < 24 { -EINVAL } else { -EAFNOSUPPORT }),
        AF_INET if len >= 16 => Ok(Some((Ip::v4([a[4], a[5], a[6], a[7]]), port(a)))),
        // The scope at the end was not always there.
        AF_INET6 if s.v6 && len >= 24 => Ok(Some((Ip(a[8..24].try_into().unwrap()), port(a)))),
        AF_INET => Err(-EINVAL),
        AF_INET6 if s.v6 => Err(-EINVAL),
        _ => Err(-EAFNOSUPPORT),
    }
}

/// Writes `a` at `addr` as a `sockaddr_in`, or for an IPv6 socket a
/// `sockaddr_in6`, cut to the length at `alen`, which becomes the whole one.
fn put_addr(lx: &mut Lx, root: u64, addr: u64, alen: u64, a: Addr, v6: bool) -> Result<(), i64> {
    if alen == 0 {
        return Ok(());
    }
    let l = user(lx, root, alen, 4, true).ok_or(-EFAULT)?;
    let have = u32::from_le_bytes(l[..4].try_into().unwrap()) as usize;
    if (have as i32) < 0 {
        return Err(-EINVAL);
    }
    let mut b = [0u8; 28];
    b[2..4].copy_from_slice(&a.1.to_be_bytes());
    let size = if v6 {
        b[0] = AF_INET6 as u8;
        b[8..24].copy_from_slice(&a.0 .0);
        // The link it is on: the card, after "lo".
        b[24] = if a.0.link_local() { 2 } else { 0 };
        28
    } else {
        b[0] = AF_INET as u8;
        b[4..8].copy_from_slice(&a.0.as_v4().unwrap_or([0; 4]));
        16
    };
    l.copy_from_slice(&(size as u32).to_le_bytes());
    let n = have.min(size);
    user(lx, root, addr, n as u64, true).ok_or(-EFAULT)?.copy_from_slice(&b[..n]);
    Ok(())
}

/// Does another UDP socket here have `port` in the stack too?
fn shared(id: usize, port: u16) -> bool {
    all().iter().enumerate().any(|(i, s)| i != id && s.state != State::Free && s.in_stack && s.local.1 == port)
}

/// Is `ip`:`port` taken for socket `id` by another one here? As on Linux,
/// two for different addresses share a port, and with `SO_REUSEADDR` a
/// server may start again while its old connections go on.
fn port_taken(id: usize, ip: Ip, port: u16) -> bool {
    let me = &all()[id];
    all().iter().enumerate().any(|(i, s)| {
        let again = s.tcp && s.opts & me.opts & OPT_REUSEADDR != 0 && !matches!(s.state, State::Listening(_));
        i != id && s.state != State::Free && s.tcp == me.tcp && s.local.1 == port && !again && clash((s.local.0, s.only6), (ip, me.only6))
    })
}

/// A free port from 49152 up, for a socket with none.
fn ephemeral() -> u16 {
    loop {
        let mut r = [0u8; 2];
        crate::rng::bytes(&mut r);
        let p = 49152 + u16::from_le_bytes(r) % 16384;
        if !all().iter().any(|s| s.state != State::Free && s.local.1 == p) {
            return p;
        }
    }
}

/// Gives socket `id` its port: `port`, or a free one if 0. A UDP port is
/// also taken in the stack, so that datagrams for it come here.
fn take_port(id: usize, ip: Ip, port: u16) -> Result<(), i64> {
    if port != 0 && port_taken(id, ip, port) {
        return Err(-EADDRINUSE);
    }
    let mut port = port;
    if !all()[id].tcp {
        if let Some((st, _)) = netdev::stack_now() {
            if port == 0 || !shared(id, port) {
                port = st.udp_open(port).map_err(|_| -EADDRINUSE)?;
            }
            let s = &mut all()[id];
            (s.in_stack, s.local, s.let_in) = (true, (ip, port), firewall::rules().lets_in(s.who, port));
            st.udp_let_in(port, all().iter().any(|s| s.in_stack && s.local.1 == port && s.let_in));
        }
    }
    if port == 0 {
        port = ephemeral();
    }
    all()[id].local = (ip, port);
    Ok(())
}

/// The firewall's rules changed: what they say of each socket.
pub fn let_in() {
    let Some((st, _)) = netdev::stack_now() else { return };
    for s in all().iter_mut() {
        s.let_in = firewall::rules().lets_in(s.who, s.local.1);
        match s.state {
            State::Listening(door) => st.let_in(door, s.let_in),
            _ if s.in_stack => st.udp_let_in(s.local.1, false),
            _ => {}
        }
    }
    // A port of two sockets is open if one of them is; `datagram` tells
    // them apart.
    for s in all().iter().filter(|s| s.in_stack && s.let_in) {
        st.udp_let_in(s.local.1, true);
    }
}

/// The ports programs listen on and that the firewall keeps from others,
/// with the program that holds each.
pub fn kept_from(mut f: impl FnMut(u16, &str)) {
    let (mut said, mut last) = ([false; MAX], (0, 0));
    for lx in super::all() {
        for (fd, _) in lx.fds.all() {
            let Fd::Inet { id, gen, .. } = fd else { continue };
            let Ok(s) = get(id, gen) else { continue };
            let waits = matches!(s.state, State::Listening(_)) || s.in_stack && s.who != 0 && s.peer.1 == 0;
            if waits && !s.let_in && !s.local.0.loopback() && !core::mem::replace(&mut said[id as usize], true) {
                // Once for TCP and UDP.
                if core::mem::replace(&mut last, (s.local.1, s.who)) != (s.local.1, s.who) {
                    f(s.local.1, lx.exe.as_str());
                }
            }
        }
    }
}

/// `bind`.
pub fn bind(lx: &mut Lx, root: u64, fd: i64, addr: u64, len: u64) -> Result<i64, i64> {
    let (id, gen, _) = of(lx, fd)?;
    let s = get(id, gen)?;
    let a = addr_in(lx, root, s, addr, len)?.ok_or(-EAFNOSUPPORT)?;
    if s.v6 && s.only6 && a.0.is_v4() {
        return Err(-EINVAL);
    }
    if !is_local(a.0) {
        return Err(-EADDRNOTAVAIL);
    }
    if s.local.1 != 0 || s.state != State::Fresh {
        return Err(-EINVAL);
    }
    if a.1 != 0 {
        s.who = who(lx.exe.as_str());
    }
    take_port(id as usize, a.0, a.1)?;
    // One with a port of its own waits for others; TCP's do by `listen`.
    let s = get(id, gen)?;
    if !s.tcp && a.1 != 0 && !s.let_in && !a.0.loopback() {
        firewall::asks(&lx.exe, a.1);
    }
    Ok(0)
}

/// `listen`.
pub fn listen(lx: &mut Lx, fd: i64) -> Result<i64, i64> {
    let (id, gen, _) = of(lx, fd)?;
    let s = get(id, gen)?;
    if !s.tcp {
        return Err(-EOPNOTSUPP);
    }
    match s.state {
        State::Listening(_) => Ok(0),
        State::Fresh => {
            if s.local.1 == 0 {
                take_port(id as usize, s.any(), 0)?;
            }
            let s = get(id, gen)?;
            let (st, _) = netdev::stack_now().ok_or(-ENETUNREACH)?;
            let door = st.listen(s.local.0, s.only6, s.local.1).map_err(|_| -EADDRINUSE)?;
            s.state = State::Listening(door);
            // A port jinxed chose is another at the next start: a rule for it
            // would be of no use, so the user is not asked.
            let chosen = s.who != 0;
            s.who = who(lx.exe.as_str());
            s.let_in = firewall::rules().lets_in(s.who, s.local.1);
            st.let_in(door, s.let_in);
            if chosen && !s.let_in && !s.local.0.loopback() {
                firewall::asks(&lx.exe, s.local.1);
            }
            Ok(0)
        }
        _ => Err(-EINVAL),
    }
}

/// Waits (with DHCP's time at most) for a way to `to`: for one over IPv6
/// only while that starts, as many networks have none.
fn configured(to: Ip) -> Result<(), i64> {
    let until = sched::now_ms() + DHCP_MS;
    loop {
        let (st, now) = netdev::stack_now().ok_or(-ENETUNREACH)?;
        if st.from(to, now).is_some() {
            return Ok(());
        }
        if !netdev::present() || now >= until || !to.is_v4() && !st.starting6() {
            return Err(-ENETUNREACH);
        }
        if super::signal::interrupted() {
            return Err(-EINTR);
        }
        sched::sleep(20);
    }
}

/// The running task waits for socket `id` (and the other end of a
/// loopback connection) to change, or until `until`.
/// Err(EINTR): a signal came first.
fn wait(id: u8, until: Option<u64>) -> Result<(), i64> {
    watch(id);
    io::wait(until)
}

/// When a call that waits gives up: its timeout from now, if it has one.
pub(super) fn deadline(ms: u64) -> Option<u64> {
    (ms != 0).then(|| sched::after_ns(ms.saturating_mul(1_000_000)))
}

/// `connect`.
pub fn connect(lx: &mut Lx, root: u64, fd: i64, addr: u64, len: u64) -> Result<i64, i64> {
    let (id, gen, nonblock) = of(lx, fd)?;
    let s = get(id, gen)?;
    let to = addr_in(lx, root, s, addr, len)?.map(aim);
    if !s.tcp {
        return udp_connect(id, gen, to);
    }
    let to = to.ok_or(-EAFNOSUPPORT)?;
    match s.state {
        State::Fresh | State::Over => {}
        State::Net(sock) => {
            return match settle(id, gen, sock) {
                Poll::Pending => Err(-EALREADY),
                Poll::Ready(_) if get(id, gen)?.state == State::Over => Err(take_err(id, gen).unwrap_or(-ECONNRESET)),
                Poll::Ready(_) => Err(-EISCONN),
            };
        }
        State::Local(_) => return Err(-EISCONN),
        State::Listening(_) | State::Free => return Err(-EINVAL),
    }
    s.reaches(to.0)?;
    if to.1 == 0 {
        return Err(-ECONNREFUSED);
    }
    s.err = 0;
    (s.shut_rd, s.shut_wr, s.eof, s.opened) = (false, false, false, false);
    if is_local(to.0) {
        return local_connect(id, gen, to);
    }
    configured(to.0)?;
    // It may have waited: another thread closed it, or was faster?
    match get(id, gen)?.state {
        State::Fresh | State::Over => {}
        State::Net(_) => return Err(-EALREADY),
        State::Local(_) => return Err(-EISCONN),
        State::Listening(_) | State::Free => return Err(-EINVAL),
    }
    let sock = netdev::tcp_connect(to.0, to.1).map_err(errno)?;
    let s = get(id, gen)?;
    s.state = State::Net(sock);
    s.peer = to;
    if let Some((st, _)) = netdev::stack_now() {
        if let Some(i) = st.info(sock) {
            s.local = i.local;
        }
    }
    keep_alive(id, gen)?;
    // The SYN goes now, not at the next tick.
    netdev::poll();
    if nonblock {
        return Err(-EINPROGRESS);
    }
    loop {
        // Still this connection's: its number may be another's by now.
        if !matches!(get(id, gen)?.state, State::Net(k) if k == sock) {
            return Err(take_err(id, gen).unwrap_or(-ECONNREFUSED));
        }
        match settle(id, gen, sock) {
            Poll::Pending => wait(id, None)?,
            Poll::Ready(()) => {
                return match get(id, gen)?.state {
                    State::Net(_) => Ok(0),
                    _ => Err(take_err(id, gen).unwrap_or(-ECONNREFUSED)),
                }
            }
        }
    }
}

/// A connection to a listening socket of this machine.
fn local_connect(id: u8, gen: u16, to: Addr) -> Result<i64, i64> {
    let l = all()
        .iter()
        .position(|s| s.tcp && matches!(s.state, State::Listening(_)) && s.local.1 == to.1 && hears(s.local.0, s.only6, to.0))
        .ok_or(-ECONNREFUSED)?;
    if all()[l].nback == BACKLOG {
        return Err(-ECONNREFUSED);
    }
    give_ring(get(id, gen)?)?;
    if get(id, gen)?.local.1 == 0 {
        take_port(id as usize, to.0, 0)?;
    }
    let (a, ag) = alloc(true, true, &all()[l])?;
    let me = get(id, gen)?;
    let my_addr = (if me.local.0.unspecified() { to.0 } else { me.local.0 }, me.local.1);
    (me.state, me.peer, me.local) = (State::Local(Some((a, ag))), to, my_addr);
    let n = &mut all()[a as usize];
    (n.state, n.local, n.peer) = (State::Local(Some((id, gen))), to, my_addr);
    let ls = &mut all()[l];
    ls.backlog[ls.nback] = (a, ag);
    ls.nback += 1;
    wake(ls);
    Ok(0)
}

/// `connect` of a UDP socket: where it sends, and the only place it
/// hears from (None: anywhere again). The address it sends from is chosen
/// now and stays: the peer knows it by that.
fn udp_connect(id: u8, gen: u16, to: Option<Addr>) -> Result<i64, i64> {
    let s = get(id, gen)?;
    if s.chosen {
        (s.local.0, s.chosen) = (s.any(), false);
    }
    s.peer = ANY;
    let Some(to) = to else { return Ok(0) };
    if to.1 == 0 {
        return Err(-EINVAL);
    }
    get(id, gen)?.reaches(to.0)?;
    configured(to.0)?;
    let s = get(id, gen)?;
    if s.local.1 == 0 {
        take_port(id as usize, s.any(), 0)?;
    }
    let (s, (st, now)) = (get(id, gen)?, netdev::stack_now().ok_or(-ENETUNREACH)?);
    if s.local.0.unspecified() {
        (s.local.0, s.chosen) = (st.from(to.0, now).ok_or(-ENETUNREACH)?, true);
    }
    s.peer = to;
    Ok(0)
}

/// `accept4`.
pub fn accept(lx: &mut Lx, root: u64, fd: i64, addr: u64, alen: u64, flags: u64) -> Result<i64, i64> {
    let (id, gen, nonblock) = of(lx, fd)?;
    if flags & !(SOCK_NONBLOCK | SOCK_CLOEXEC) != 0 {
        return Err(-EINVAL);
    }
    let until = deadline(get(id, gen)?.rcv_ms);
    loop {
        let s = get(id, gen)?;
        if !s.tcp {
            return Err(-EOPNOTSUPP);
        }
        let State::Listening(door) = s.state else { return Err(-EINVAL) };
        if s.nback > 0 {
            let (n, ng) = s.backlog[0];
            s.backlog.copy_within(1..s.nback, 0);
            s.nback -= 1;
            let Ok(c) = get(n, ng) else { continue };
            let peer = c.peer;
            let fd = open_fd(lx, n, ng, flags)?;
            put_addr(lx, root, addr, alen, peer, c.v6)?;
            return Ok(fd);
        }
        if let Some((st, _)) = netdev::stack_now().filter(|(st, _)| st.can_accept(door)) {
            let (n, ng) = alloc(true, false, s)?;
            let Some((sock, i)) = st.accept(door).and_then(|k| Some((k, st.info(k)?))) else { continue };
            let c = get(n, ng)?;
            (c.state, c.local, c.peer, c.opened) = (State::Net(sock), i.local, i.remote, true);
            keep_alive(n, ng)?;
            let fd = open_fd(lx, n, ng, flags)?;
            put_addr(lx, root, addr, alen, i.remote, c.v6)?;
            return Ok(fd);
        }
        if nonblock {
            return Err(-EAGAIN);
        }
        if until.is_some_and(|u| u <= sched::now_ms()) {
            return Err(-EAGAIN);
        }
        wait(id, until)?;
    }
}

/// Looks at the stack's socket behind `id`: once it is over, the socket
/// becomes `Over` with the error to tell, and the stack's slot is freed.
/// Pending while connecting.
fn settle(id: u8, gen: u16, sock: Socket) -> Poll<()> {
    let Some((st, now)) = netdev::stack_now() else { return Poll::Ready(()) };
    let Some(info) = st.info(sock) else {
        if let Ok(s) = get(id, gen) {
            s.state = State::Over;
        }
        return Poll::Ready(());
    };
    match info.state {
        Poll::Pending => Poll::Pending,
        Poll::Ready(Ok(())) => {
            if let Ok(s) = get(id, gen) {
                s.opened = true;
            }
            Poll::Ready(())
        }
        Poll::Ready(Err(e)) => {
            st.close(sock, now);
            if let Ok(s) = get(id, gen) {
                s.state = State::Over;
                s.err = errno(e);
            }
            Poll::Ready(())
        }
    }
}

/// The error waiting to be told, taken.
fn take_err(id: u8, gen: u16) -> Option<i64> {
    let s = get(id, gen).ok()?;
    let e = core::mem::take(&mut s.err);
    (e != 0).then_some(e)
}

// Bytes and datagrams

/// The other end of a loopback connection sends no more, or went away.
fn local_eof(s: &Inet) -> bool {
    s.eof || matches!(s.state, State::Local(None)) || other(s).is_none()
}

/// Receives at most `len` bytes of a TCP stream into `buf`.
fn tcp_recv(lx: &mut Lx, root: u64, id: u8, gen: u16, nonblock: bool, buf: u64, len: u64, flags: u64) -> Result<i64, i64> {
    let len = len.min(IO_MAX) as usize;
    let until = deadline(get(id, gen)?.rcv_ms);
    let mut done = 0usize;
    loop {
        let s = get(id, gen)?;
        let n = match s.state {
            State::Fresh | State::Listening(_) | State::Free => return Err(-ENOTCONN),
            State::Over if done > 0 => return Ok(done as i64),
            State::Over if !s.opened => return Err(take_err(id, gen).unwrap_or(-ENOTCONN)),
            State::Over => return take_err(id, gen).map_or(Ok(0), Err),
            _ if s.shut_rd => return Ok(done as i64),
            _ if len == done => return Ok(done as i64),
            State::Local(_) => {
                let n = (len - done).min(s.len);
                if n > 0 {
                    let dest = user(lx, root, buf + done as u64, n as u64, true).ok_or(-EFAULT)?;
                    let s = get(id, gen)?;
                    let r = ring(s);
                    for (k, b) in dest.iter_mut().enumerate() {
                        *b = r[(s.head + k) % RING];
                    }
                    if flags & MSG_PEEK == 0 {
                        s.head = (s.head + n) % RING;
                        s.len -= n;
                        wake(s);
                        if let Some(o) = other(s) {
                            wake(o);
                        }
                    }
                    Some(n)
                } else if local_eof(s) {
                    return Ok(done as i64);
                } else {
                    None
                }
            }
            State::Net(sock) => {
                if settle(id, gen, sock) == Poll::Pending {
                    None
                } else if get(id, gen)?.state == State::Over {
                    continue;
                } else {
                    // Only what is there (at least a byte, to hear the end).
                    let unread = netdev::stack_now().and_then(|(st, _)| st.info(sock)).map_or(0, |i| i.unread);
                    let want = (len - done).min(unread.max(1));
                    let dest = user(lx, root, buf + done as u64, want as u64, true).ok_or(-EFAULT)?;
                    let (st, now) = netdev::stack_now().ok_or(-ENETUNREACH)?;
                    if flags & MSG_PEEK != 0 {
                        let n = st.peek(sock, dest);
                        if n == 0 && st.info(sock).is_some_and(|i| i.peer_done) {
                            return Ok(done as i64);
                        }
                        (n > 0).then_some(n)
                    } else {
                        match st.recv(sock, dest, now) {
                            Poll::Ready(Ok(0)) => return Ok(done as i64),
                            Poll::Ready(Ok(n)) => {
                                // A window that opened again goes out now.
                                netdev::poll();
                                Some(n)
                            }
                            Poll::Ready(Err(_)) => {
                                settle(id, gen, sock);
                                continue;
                            }
                            Poll::Pending => None,
                        }
                    }
                }
            }
        };
        match n {
            Some(n) => {
                done += n;
                if flags & MSG_WAITALL == 0 || flags & MSG_PEEK != 0 || done == len {
                    return Ok(done as i64);
                }
            }
            None if done > 0 && flags & MSG_WAITALL == 0 => return Ok(done as i64),
            None if nonblock || flags & MSG_DONTWAIT != 0 => return if done > 0 { Ok(done as i64) } else { Err(-EAGAIN) },
            None if until.is_some_and(|u| u <= sched::now_ms()) => return if done > 0 { Ok(done as i64) } else { Err(-EAGAIN) },
            None => {
                if let Err(e) = wait(id, until) {
                    return if done > 0 { Ok(done as i64) } else { Err(e) };
                }
            }
        }
    }
}

/// Sends `len` bytes at `buf` on a TCP stream.
fn tcp_send(lx: &mut Lx, root: u64, id: u8, gen: u16, nonblock: bool, buf: u64, len: u64, flags: u64) -> Result<i64, i64> {
    let len = len.min(IO_MAX) as usize;
    let nonblock = nonblock || flags & MSG_DONTWAIT != 0;
    let until = deadline(get(id, gen)?.snd_ms);
    let mut done = 0usize;
    loop {
        let s = get(id, gen)?;
        let sent = match s.state {
            State::Fresh | State::Listening(_) | State::Free => return Err(-ENOTCONN),
            State::Over => return take_err(id, gen).map_or(Err(-EPIPE), Err),
            _ if s.shut_wr => return Err(-EPIPE),
            _ if done == len => return Ok(done as i64),
            State::Local(_) => {
                let Some(o) = other(s) else { return if done > 0 { Ok(done as i64) } else { Err(-EPIPE) } };
                let n = (RING - o.len).min(len - done);
                if n > 0 {
                    let src = user(lx, root, buf + done as u64, n as u64, false).ok_or(-EFAULT)?;
                    let o = other(get(id, gen)?).ok_or(-EPIPE)?;
                    let r = ring(o);
                    for (k, b) in src.iter().enumerate() {
                        r[(o.head + o.len + k) % RING] = *b;
                    }
                    o.len += n;
                    wake(o);
                    Some(n)
                } else {
                    None
                }
            }
            State::Net(sock) => {
                if settle(id, gen, sock) == Poll::Pending {
                    None
                } else if get(id, gen)?.state == State::Over {
                    continue;
                } else {
                    let room = netdev::stack_now().and_then(|(st, _)| st.info(sock)).map_or(0, |i| i.room);
                    let src = user(lx, root, buf + done as u64, (len - done).min(room) as u64, false).ok_or(-EFAULT)?;
                    let (st, now) = netdev::stack_now().ok_or(-ENETUNREACH)?;
                    match st.send(sock, src, now) {
                        Ok(0) => None,
                        Ok(n) => {
                            netdev::poll();
                            Some(n)
                        }
                        Err(_) => {
                            settle(id, gen, sock);
                            continue;
                        }
                    }
                }
            }
        };
        match sent {
            Some(n) => done += n,
            None if nonblock => return if done > 0 { Ok(done as i64) } else { Err(-EAGAIN) },
            None if until.is_some_and(|u| u <= sched::now_ms()) => return if done > 0 { Ok(done as i64) } else { Err(-EAGAIN) },
            None => {
                if let Err(e) = wait(id, until) {
                    return if done > 0 { Ok(done as i64) } else { Err(e) };
                }
            }
        }
    }
}

/// Puts a datagram in socket `s`'s ring (dropped when it is full).
fn queue(s: &mut Inet, from: Addr, data: &[u8]) {
    if s.ring == 0 || s.len == SLOTS || data.len() > DGRAM {
        return;
    }
    let at = ((s.head + s.len) % SLOTS) * SLOT;
    let r = ring(s);
    r[at..at + 2].copy_from_slice(&(data.len() as u16).to_le_bytes());
    r[at + 2..at + 4].copy_from_slice(&from.1.to_le_bytes());
    r[at + 4..at + 20].copy_from_slice(&from.0 .0);
    r[at + 20..at + 20 + data.len()].copy_from_slice(data);
    s.len += 1;
    wake(s);
}

/// The first datagram of `s`: who sent it and its bytes.
fn first(s: &Inet) -> Option<(Addr, &'static [u8])> {
    if s.len == 0 || s.ring == 0 {
        return None;
    }
    let at = s.head * SLOT;
    let r = ring(s);
    let n = (u16::from_le_bytes([r[at], r[at + 1]]) as usize).min(DGRAM);
    let from = (Ip(r[at + 4..at + 20].try_into().unwrap()), u16::from_le_bytes([r[at + 2], r[at + 3]]));
    Some((from, &r[at + 20..at + 20 + n]))
}

/// A datagram came to `to` from `from`: for the socket connected there,
/// else one bound to that address, else one for any. One that was not
/// `asked` for is only for those the firewall lets others in to.
pub fn datagram(to: Addr, from: Addr, data: &[u8], asked: bool) {
    let fits = |s: &&mut Inet| {
        (asked || s.let_in) && s.state == State::Fresh && !s.tcp && s.local.1 == to.1 && hears(s.local.0, s.only6, to.0) && (s.peer.1 == 0 || s.peer == from)
    };
    if let Some(s) = all().iter_mut().filter(fits).max_by_key(|s| (s.peer.1 != 0, !s.local.0.unspecified())) {
        queue(s, from, data);
    }
}

/// Sends one datagram from UDP socket `id` to `to` (or where it is
/// connected).
fn udp_send(id: u8, gen: u16, nonblock: bool, to: Option<Addr>, data: &[u8]) -> Result<i64, i64> {
    let s = get(id, gen)?;
    if s.shut_wr {
        return Err(-EPIPE);
    }
    let to = match to {
        Some(t) => aim(t),
        None if s.peer.1 != 0 => s.peer,
        None => return Err(-EDESTADDRREQ),
    };
    if to.1 == 0 {
        return Err(-EINVAL);
    }
    if data.len() > DGRAM {
        return Err(-EMSGSIZE);
    }
    s.reaches(to.0)?;
    if s.local.1 == 0 {
        take_port(id as usize, s.any(), 0)?;
    }
    let own = get(id, gen)?.local;
    if is_local(to.0) {
        datagram(to, (if own.0.unspecified() { to.0 } else { own.0 }, own.1), data, true);
        return Ok(data.len() as i64);
    }
    if own.0.loopback() {
        return Err(-EINVAL);
    }
    configured(to.0)?;
    loop {
        let (st, now) = netdev::stack_now().ok_or(-ENETUNREACH)?;
        if data.len() > st.udp_max(to.0, now) {
            return Err(-EMSGSIZE);
        }
        match st.udp_send_from(own, to, data, now) {
            Ok(()) => {
                netdev::poll();
                return Ok(data.len() as i64);
            }
            Err(Error::Busy) if nonblock => return Err(-EAGAIN),
            Err(Error::Busy) => {
                // Datagrams wait for ARP: they go, or are dropped in 3 s.
                netdev::poll();
                if super::signal::interrupted() {
                    return Err(-EINTR);
                }
                sched::sleep(10);
            }
            Err(e) => return Err(errno(e)),
        }
    }
}

/// Receives one datagram of UDP socket `id` into `out`: its whole length,
/// who sent it.
fn udp_recv(id: u8, gen: u16, nonblock: bool, out: &mut [u8], flags: u64) -> Result<(usize, Addr), i64> {
    let until = deadline(get(id, gen)?.rcv_ms);
    loop {
        let s = get(id, gen)?;
        if let Some((from, data)) = first(s) {
            let n = data.len().min(out.len());
            out[..n].copy_from_slice(&data[..n]);
            let whole = data.len();
            if flags & MSG_PEEK == 0 {
                s.head = (s.head + 1) % SLOTS;
                s.len -= 1;
            }
            return Ok((whole, from));
        }
        if s.shut_rd {
            return Ok((0, ANY));
        }
        if nonblock || flags & MSG_DONTWAIT != 0 || until.is_some_and(|u| u <= sched::now_ms()) {
            return Err(-EAGAIN);
        }
        wait(id, until)?;
    }
}

pub fn read(lx: &mut Lx, root: u64, fd: i64, buf: u64, len: u64) -> Result<i64, i64> {
    recv(lx, root, fd, buf, len, 0, 0, 0).map(|(n, _)| n)
}

pub fn write(lx: &mut Lx, root: u64, fd: i64, buf: u64, len: u64) -> Result<i64, i64> {
    send(lx, root, fd, buf, len, 0, None)
}

/// Sends from one buffer; `to` only counts for UDP.
fn send(lx: &mut Lx, root: u64, fd: i64, buf: u64, len: u64, flags: u64, to: Option<Addr>) -> Result<i64, i64> {
    let (id, gen, nonblock) = of(lx, fd)?;
    if get(id, gen)?.tcp {
        return tcp_send(lx, root, id, gen, nonblock, buf, len, flags);
    }
    if len > DGRAM as u64 {
        return Err(-EMSGSIZE);
    }
    let mut d = [0u8; DGRAM];
    d[..len as usize].copy_from_slice(user(lx, root, buf, len, false).ok_or(-EFAULT)?);
    udp_send(id, gen, nonblock || flags & MSG_DONTWAIT != 0, to, &d[..len as usize])
}

/// Receives into one buffer: the bytes it gives, and who sent them (UDP;
/// TCP gives no address). With `MSG_TRUNC`, a datagram's whole length.
fn recv(lx: &mut Lx, root: u64, fd: i64, buf: u64, len: u64, flags: u64, addr: u64, alen: u64) -> Result<(i64, bool), i64> {
    let (id, gen, nonblock) = of(lx, fd)?;
    if get(id, gen)?.tcp {
        let n = tcp_recv(lx, root, id, gen, nonblock, buf, len, flags)?;
        if alen != 0 {
            user(lx, root, alen, 4, true).ok_or(-EFAULT)?.copy_from_slice(&0u32.to_le_bytes());
        }
        return Ok((n, false));
    }
    let mut d = [0u8; DGRAM];
    let (whole, from) = udp_recv(id, gen, nonblock, &mut d, flags)?;
    let n = whole.min(len as usize);
    user(lx, root, buf, n as u64, true).ok_or(-EFAULT)?.copy_from_slice(&d[..n]);
    if addr != 0 {
        put_addr(lx, root, addr, alen, from, get(id, gen)?.v6)?;
    }
    let cut = whole > n;
    Ok((if flags & MSG_TRUNC != 0 { whole as i64 } else { n as i64 }, cut))
}

/// `sendto`.
pub fn sendto(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    let (id, gen, _) = of(lx, a[0] as i64)?;
    let to = if a[4] != 0 && !get(id, gen)?.tcp { addr_in(lx, root, get(id, gen)?, a[4], a[5])? } else { None };
    if a[4] != 0 && to.is_none() && !get(id, gen)?.tcp {
        return Err(-EAFNOSUPPORT);
    }
    send(lx, root, a[0] as i64, a[1], a[2], a[3], to)
}

/// What `recv` can't be asked: there are no urgent bytes, and no queue of
/// errors (it is always empty).
pub fn unheard(flags: u64) -> Result<(), i64> {
    match flags {
        f if f & MSG_ERRQUEUE != 0 => Err(-EAGAIN),
        f if f & MSG_OOB != 0 => Err(-EINVAL),
        _ => Ok(()),
    }
}

/// `recvfrom`.
pub fn recvfrom(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    unheard(a[3])?;
    recv(lx, root, a[0] as i64, a[1], a[2], a[3], a[4], a[5]).map(|(n, _)| n)
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

/// `sendmsg`: the iovecs one after the other (for UDP, one datagram);
/// control messages are ignored.
pub fn sendmsg(lx: &mut Lx, root: u64, fd: i64, msg: u64, flags: u64) -> Result<i64, i64> {
    let (id, gen, nonblock) = of(lx, fd)?;
    let h: [u8; 56] = user(lx, root, msg, 56, false).ok_or(-EFAULT)?.try_into().unwrap();
    let (name, namelen, iov, iovlen) = (u64_at(&h, 0), u32::from_le_bytes(h[8..12].try_into().unwrap()) as u64, u64_at(&h, 16), u64_at(&h, 24));
    if iovlen > 1024 {
        return Err(-EMSGSIZE);
    }
    let tcp = get(id, gen)?.tcp;
    let to = if name != 0 && !tcp { Some(addr_in(lx, root, get(id, gen)?, name, namelen)?.ok_or(-EAFNOSUPPORT)?) } else { None };
    if tcp {
        let mut total = 0i64;
        for i in 0..iovlen {
            let v: [u8; 16] = user(lx, root, iov + i * 16, 16, false).ok_or(-EFAULT)?.try_into().unwrap();
            let (base, len) = (u64_at(&v, 0), u64_at(&v, 8));
            if len == 0 {
                continue;
            }
            let f = if total == 0 { flags } else { flags | MSG_DONTWAIT };
            match tcp_send(lx, root, id, gen, nonblock, base, len, f) {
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
        return Ok(total);
    }
    let mut d = [0u8; DGRAM];
    let n = gather(lx, root, iov, iovlen, &mut d)?;
    udp_send(id, gen, nonblock || flags & MSG_DONTWAIT != 0, to, &d[..n])
}

/// One datagram, in `d`, from all the pieces: its size.
fn gather(lx: &mut Lx, root: u64, iov: u64, iovlen: u64, d: &mut [u8; DGRAM]) -> Result<usize, i64> {
    let mut n = 0usize;
    for i in 0..iovlen {
        let v: [u8; 16] = user(lx, root, iov + i * 16, 16, false).ok_or(-EFAULT)?.try_into().unwrap();
        let (base, len) = (u64_at(&v, 0), u64_at(&v, 8));
        if len > (DGRAM - n) as u64 {
            return Err(-EMSGSIZE);
        }
        d[n..n + len as usize].copy_from_slice(user(lx, root, base, len, false).ok_or(-EFAULT)?);
        n += len as usize;
    }
    Ok(n)
}

/// `d` into the pieces: how much of it had room.
fn scatter(lx: &mut Lx, root: u64, iov: u64, iovlen: u64, d: &[u8]) -> Result<usize, i64> {
    let mut at = 0usize;
    for i in 0..iovlen {
        if at == d.len() {
            break;
        }
        let v: [u8; 16] = user(lx, root, iov + i * 16, 16, false).ok_or(-EFAULT)?.try_into().unwrap();
        let (base, len) = (u64_at(&v, 0), u64_at(&v, 8));
        let n = (len as usize).min(d.len() - at);
        user(lx, root, base, n as u64, true).ok_or(-EFAULT)?.copy_from_slice(&d[at..at + n]);
        at += n;
    }
    Ok(at)
}

/// `readv` and `writev` on a UDP socket: one datagram. None: TCP.
pub fn vector(lx: &mut Lx, root: u64, fd: i64, iov: u64, count: u64, out: bool) -> Result<Option<i64>, i64> {
    let (id, gen, nonblock) = of(lx, fd)?;
    if get(id, gen)?.tcp {
        return Ok(None);
    }
    let mut d = [0u8; DGRAM];
    if out {
        let n = gather(lx, root, iov, count, &mut d)?;
        return if n == 0 { Ok(Some(0)) } else { udp_send(id, gen, nonblock, None, &d[..n]).map(Some) };
    }
    let (whole, _) = udp_recv(id, gen, nonblock, &mut d, 0)?;
    scatter(lx, root, iov, count, &d[..whole]).map(|n| Some(n as i64))
}

/// `recvmsg`: into the iovecs (for UDP, one datagram, with who sent it).
pub fn recvmsg(lx: &mut Lx, root: u64, fd: i64, msg: u64, flags: u64) -> Result<i64, i64> {
    let (id, gen, nonblock) = of(lx, fd)?;
    let h: [u8; 56] = user(lx, root, msg, 56, false).ok_or(-EFAULT)?.try_into().unwrap();
    let (name, iov, iovlen) = (u64_at(&h, 0), u64_at(&h, 16), u64_at(&h, 24));
    if iovlen > 1024 {
        return Err(-EMSGSIZE);
    }
    let mut out_flags = 0u32;
    let total = if get(id, gen)?.tcp {
        let mut total = 0i64;
        for i in 0..iovlen {
            let v: [u8; 16] = user(lx, root, iov + i * 16, 16, false).ok_or(-EFAULT)?.try_into().unwrap();
            let (base, len) = (u64_at(&v, 0), u64_at(&v, 8));
            if len == 0 {
                continue;
            }
            let f = if total == 0 { flags } else { flags | MSG_DONTWAIT };
            match tcp_recv(lx, root, id, gen, nonblock, base, len, f) {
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
        user(lx, root, msg + 8, 4, true).ok_or(-EFAULT)?.copy_from_slice(&0u32.to_le_bytes());
        total
    } else {
        let mut d = [0u8; DGRAM];
        let (whole, from) = udp_recv(id, gen, nonblock, &mut d, flags)?;
        let at = scatter(lx, root, iov, iovlen, &d[..whole])?;
        if at < whole {
            out_flags |= MSG_TRUNC as u32;
        }
        if name != 0 {
            put_addr(lx, root, name, msg + 8, from, get(id, gen)?.v6)?;
        }
        if flags & MSG_TRUNC != 0 { whole as i64 } else { at as i64 }
    };
    let hw = user(lx, root, msg, 56, true).ok_or(-EFAULT)?;
    hw[40..48].copy_from_slice(&0u64.to_le_bytes()); // no control messages
    hw[48..52].copy_from_slice(&out_flags.to_le_bytes());
    Ok(total)
}

/// `shutdown`.
pub fn shutdown(lx: &mut Lx, fd: i64, how: u64) -> Result<i64, i64> {
    let (id, gen, _) = of(lx, fd)?;
    if how > 2 {
        return Err(-EINVAL);
    }
    let s = get(id, gen)?;
    match s.state {
        State::Net(_) | State::Local(_) => {}
        State::Fresh if !s.tcp && s.peer.1 != 0 => {}
        _ => return Err(-ENOTCONN),
    }
    if how != 1 {
        s.shut_rd = true;
    }
    if how != 0 && !s.shut_wr {
        s.shut_wr = true;
        match s.state {
            State::Net(sock) => {
                if let Some((st, _)) = netdev::stack_now() {
                    st.shutdown(sock);
                }
                netdev::poll();
            }
            State::Local(_) => {
                if let Some(o) = other(s) {
                    o.eof = true;
                    wake(o);
                }
            }
            _ => {}
        }
    }
    wake(get(id, gen)?);
    Ok(0)
}

/// `getsockname` and `getpeername`.
pub fn name(lx: &mut Lx, root: u64, fd: i64, addr: u64, alen: u64, peer: bool) -> Result<i64, i64> {
    let (id, gen, _) = of(lx, fd)?;
    let s = get(id, gen)?;
    let v6 = s.v6;
    let a = if peer {
        match s.state {
            State::Net(sock) => {
                if settle(id, gen, sock) == Poll::Pending {
                    return Err(-ENOTCONN);
                }
                let s = get(id, gen)?;
                if s.state == State::Over {
                    return Err(-ENOTCONN);
                }
                s.peer
            }
            State::Local(_) => s.peer,
            State::Fresh if !s.tcp && s.peer.1 != 0 => s.peer,
            _ => return Err(-ENOTCONN),
        }
    } else {
        s.local
    };
    if alen == 0 {
        return Err(-EFAULT);
    }
    put_addr(lx, root, addr, alen, a, v6)?;
    Ok(0)
}

/// Reads an `int` option value (at least 4 bytes).
fn int_opt(lx: &mut Lx, root: u64, at: u64, len: u64) -> Result<u32, i64> {
    if len < 4 {
        return Err(-EINVAL);
    }
    Ok(u32::from_le_bytes(user(lx, root, at, 4, false).ok_or(-EFAULT)?.try_into().unwrap()))
}

/// Reads a `timeval` option value, in ms.
pub(super) fn time_opt(lx: &mut Lx, root: u64, at: u64, len: u64) -> Result<u64, i64> {
    if len < 16 {
        return Err(-EINVAL);
    }
    let b: [u8; 16] = bytes(lx, root, at).ok_or(-EFAULT)?;
    let (sec, usec) = (i64::from_le_bytes(b[..8].try_into().unwrap()), i64::from_le_bytes(b[8..].try_into().unwrap()));
    if sec < 0 || !(0..1_000_000).contains(&usec) {
        return Err(-EDOM);
    }
    Ok((sec as u64).saturating_mul(1000).saturating_add((usec as u64).div_ceil(1000)))
}

/// Tells the stack what socket `id` wants of `SO_KEEPALIVE`.
fn keep_alive(id: u8, gen: u16) -> Result<i64, i64> {
    let s = get(id, gen)?;
    if let (State::Net(sock), Some((st, _))) = (s.state, netdev::stack_now()) {
        let [after, every, times] = s.keep;
        let after = if s.opts & OPT_KEEPALIVE != 0 { after } else { 0 };
        st.keep_alive(sock, after as u64 * 1000, every as u64 * 1000, times as u8);
    }
    Ok(0)
}

/// What Linux gives for a bad timeout.
const EDOM: i64 = 33;

/// `setsockopt`: what programs set is taken; most of it changes nothing
/// here (jinxed's TCP sends at once and has fixed buffers).
pub fn setsockopt(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    let (id, gen, _) = of(lx, a[0] as i64)?;
    let (level, opt, val, len) = (a[1], a[2], a[3], a[4]);
    let flag = |lx: &mut Lx, bit: u32| -> Result<i64, i64> {
        let on = int_opt(lx, root, val, len)? != 0;
        let s = get(id, gen)?;
        if on { s.opts |= bit } else { s.opts &= !bit }
        Ok(0)
    };
    match (level, opt) {
        (SOL_SOCKET, 2) => flag(lx, OPT_REUSEADDR),
        (SOL_SOCKET, 9) => {
            flag(lx, OPT_KEEPALIVE)?;
            keep_alive(id, gen)
        }
        (SOL_SOCKET, 6) => flag(lx, OPT_BROADCAST),
        (SOL_SOCKET, 15) => flag(lx, OPT_REUSEPORT),
        (SOL_SOCKET, 20) => {
            get(id, gen)?.rcv_ms = time_opt(lx, root, val, len)?;
            Ok(0)
        }
        (SOL_SOCKET, 21) => {
            get(id, gen)?.snd_ms = time_opt(lx, root, val, len)?;
            Ok(0)
        }
        // SO_ATTACH_FILTER, SO_ATTACH_BPF: who asks counts on them.
        (SOL_SOCKET, 26 | 50 | 51 | 52) => Err(-ENOPROTOOPT),
        // SO_SNDBUF, SO_RCVBUF, SO_PRIORITY, SO_LINGER, SO_OOBINLINE,
        // SO_TIMESTAMP...: taken.
        (SOL_SOCKET, _) => Ok(0),
        (IPPROTO_TCP, 1) => flag(lx, OPT_NODELAY),
        // TCP_FASTOPEN_CONNECT: no (musl's resolver then connects first).
        (IPPROTO_TCP, 30) => Err(-ENOPROTOOPT),
        (IPPROTO_TCP, 4..=6) if get(id, gen)?.tcp => {
            let v = int_opt(lx, root, val, len)?;
            if v == 0 || v > if opt == 6 { 127 } else { 32767 } {
                return Err(-EINVAL);
            }
            get(id, gen)?.keep[opt as usize - 4] = v;
            keep_alive(id, gen)
        }
        (IPPROTO_TCP, _) if get(id, gen)?.tcp => Ok(0),
        (IPPROTO_IP, 1) => {
            get(id, gen)?.tos = int_opt(lx, root, val, len)? & 0xff;
            Ok(0)
        }
        // IP_TTL, IP_RECVERR, IP_MTU_DISCOVER, IP_PKTINFO...: taken.
        (IPPROTO_IP, _) => Ok(0),
        (IPPROTO_UDP, _) if !get(id, gen)?.tcp => Ok(0),
        (IPPROTO_IPV6, IPV6_V6ONLY) if get(id, gen)?.v6 => {
            let on = int_opt(lx, root, val, len)? != 0;
            let s = get(id, gen)?;
            if s.local.1 != 0 {
                return Err(-EINVAL);
            }
            s.only6 = on;
            Ok(0)
        }
        // IPV6_JOIN_GROUP: jinxed gives programs no multicast.
        (IPPROTO_IPV6, 20) => Err(-ENODEV),
        // IPV6_UNICAST_HOPS, IPV6_TCLASS, IPV6_RECVPKTINFO...: taken.
        (IPPROTO_IPV6, _) if get(id, gen)?.v6 => Ok(0),
        _ => Err(-ENOPROTOOPT),
    }
}

/// `getsockopt`.
pub fn getsockopt(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    let (id, gen, _) = of(lx, a[0] as i64)?;
    if let State::Net(sock) = get(id, gen)?.state {
        settle(id, gen, sock);
    }
    let s = get(id, gen)?;
    let bit = |b: u32| (s.opts & b != 0) as u32;
    let mut v = [0u8; 16];
    let int = |v: &mut [u8; 16], x: u32| {
        v[..4].copy_from_slice(&x.to_le_bytes());
        4
    };
    let time = |v: &mut [u8; 16], ms: u64| {
        v[..8].copy_from_slice(&(ms / 1000).to_le_bytes());
        v[8..].copy_from_slice(&((ms % 1000) * 1000).to_le_bytes());
        16
    };
    user(lx, root, a[4], 4, false).ok_or(-EFAULT)?;
    let size = match (a[1], a[2]) {
        (SOL_SOCKET, 10) => 4, // SO_OOBINLINE: no
        (SOL_SOCKET, 3) => int(&mut v, if s.tcp { 1 } else { 2 }),
        (SOL_SOCKET, 4) => {
            let e = core::mem::take(&mut s.err);
            int(&mut v, (-e) as u32)
        }
        (SOL_SOCKET, 2) => int(&mut v, bit(OPT_REUSEADDR)),
        (SOL_SOCKET, 9) => int(&mut v, bit(OPT_KEEPALIVE)),
        (SOL_SOCKET, 6) => int(&mut v, bit(OPT_BROADCAST)),
        (SOL_SOCKET, 15) => int(&mut v, bit(OPT_REUSEPORT)),
        (SOL_SOCKET, 7) => int(&mut v, if s.tcp { jinxed::net::TCP_SND as u32 } else { RING as u32 }),
        (SOL_SOCKET, 8) => int(&mut v, if s.tcp { jinxed::net::TCP_RCV as u32 } else { RING as u32 }),
        (SOL_SOCKET, 13) => 8, // SO_LINGER: off
        (SOL_SOCKET, 20) => time(&mut v, s.rcv_ms),
        (SOL_SOCKET, 21) => time(&mut v, s.snd_ms),
        (SOL_SOCKET, 30) => int(&mut v, matches!(s.state, State::Listening(_)) as u32),
        (SOL_SOCKET, 38) => int(&mut v, if s.tcp { IPPROTO_TCP as u32 } else { IPPROTO_UDP as u32 }),
        (SOL_SOCKET, 39) => int(&mut v, if s.v6 { AF_INET6 } else { AF_INET } as u32),
        (IPPROTO_TCP, 1) if s.tcp => int(&mut v, bit(OPT_NODELAY)),
        (IPPROTO_TCP, 2) if s.tcp => int(&mut v, 1460),
        (IPPROTO_TCP, 4..=6) if s.tcp => int(&mut v, s.keep[a[2] as usize - 4]),
        (IPPROTO_IP, 1) => int(&mut v, s.tos),
        (IPPROTO_IP, 2) => int(&mut v, 64),
        (IPPROTO_IPV6, IPV6_V6ONLY) if s.v6 => int(&mut v, s.only6 as u32),
        (IPPROTO_IPV6, 16) if s.v6 => int(&mut v, 64),
        (SOL_SOCKET | IPPROTO_IP | IPPROTO_TCP | IPPROTO_IPV6, _) => return Err(-ENOPROTOOPT),
        _ => return Err(-EOPNOTSUPP),
    };
    let l = user(lx, root, a[4], 4, true).ok_or(-EFAULT)?;
    let want = u32::from_le_bytes(l[..4].try_into().unwrap());
    if (want as i32) < 0 {
        return Err(-EINVAL);
    }
    let have = (want as usize).min(size);
    l.copy_from_slice(&(have as u32).to_le_bytes());
    user(lx, root, a[3], have as u64, true).ok_or(-EFAULT)?.copy_from_slice(&v[..have]);
    Ok(0)
}

/// `ioctl`: bytes waiting (`FIONREAD`).
pub fn ioctl(lx: &mut Lx, root: u64, fd: i64, req: u64, arg: u64) -> Result<i64, i64> {
    let (id, gen, _) = of(lx, fd)?;
    match req {
        FIONREAD => {
            let s = get(id, gen)?;
            let n = match s.state {
                _ if !s.tcp => first(s).map_or(0, |(_, d)| d.len()),
                State::Local(_) => s.len,
                State::Net(sock) => netdev::stack_now().and_then(|(st, _)| st.info(sock)).map_or(0, |i| i.unread),
                _ => 0,
            };
            user(lx, root, arg, 4, true).ok_or(-EFAULT)?.copy_from_slice(&(n as u32).to_le_bytes());
            Ok(0)
        }
        _ => Err(-ENOTTY),
    }
}

/// `poll` events of a socket.
pub fn events(id: u8, gen: u16) -> i16 {
    let Ok(s) = get(id, gen) else { return io::POLLNVAL };
    if let State::Net(sock) = s.state {
        if settle(id, gen, sock) == Poll::Pending {
            return 0;
        }
    }
    let Ok(s) = get(id, gen) else { return io::POLLNVAL };
    let mut e = 0;
    match s.state {
        State::Free => return io::POLLNVAL,
        State::Fresh if s.tcp => e |= POLLOUT | POLLHUP,
        State::Fresh => {
            e |= POLLOUT;
            if s.len > 0 || s.shut_rd {
                e |= POLLIN;
            }
        }
        State::Listening(door) => {
            if s.nback > 0 || netdev::stack_now().is_some_and(|(st, _)| st.can_accept(door)) {
                e |= POLLIN;
            }
        }
        State::Over => {
            e |= POLLIN | POLLOUT | POLLHUP | POLLRDHUP;
            if s.err != 0 {
                e |= POLLERR;
            }
        }
        State::Local(_) => {
            let eof = local_eof(s);
            if s.len > 0 || eof || s.shut_rd {
                e |= POLLIN;
            }
            if eof || s.shut_rd {
                e |= POLLRDHUP;
            }
            match other(s) {
                Some(o) if o.len < RING && !s.shut_wr => e |= POLLOUT,
                Some(_) => {}
                None => e |= POLLHUP | POLLOUT,
            }
            if eof && s.shut_wr {
                e |= POLLHUP;
            }
        }
        State::Net(sock) => {
            let Some(i) = netdev::stack_now().and_then(|(st, _)| st.info(sock)) else { return POLLHUP };
            if i.unread > 0 || i.peer_done || s.shut_rd {
                e |= POLLIN;
            }
            if i.peer_done || s.shut_rd {
                e |= POLLRDHUP;
            }
            if i.room > 0 && !s.shut_wr {
                e |= POLLOUT;
            }
            if i.peer_done && s.shut_wr {
                e |= POLLHUP;
            }
        }
    }
    e
}

/// The running task wants to hear when socket `id` (or the other end of
/// its loopback connection) changes.
pub fn watch(id: u8) {
    let me = sched::current_slot();
    let s = &mut all()[id as usize];
    s.waiters.add(me);
    let gen = s.gen;
    all()[id as usize].last = events(id, gen);
    if let Some(o) = other(&all()[id as usize]) {
        o.waiters.add(me);
    }
}

/// The task in `slot` waits for no socket anymore.
pub fn ended(slot: usize) {
    for s in all().iter_mut() {
        s.waiters.remove(slot);
    }
}

/// After the stack ran: wakes whoever waits on a socket whose readiness
/// changed.
pub fn changed() {
    for id in 0..MAX {
        let s = &all()[id];
        if s.waiters.is_empty() || s.state == State::Free {
            continue;
        }
        let e = events(id as u8, s.gen);
        let s = &mut all()[id];
        if e != s.last {
            s.last = e;
            wake(s);
        }
    }
}

/// Marks what the sockets hold: loopback connections waiting for `accept`.
pub fn mark(seen: &mut Seen) {
    for s in all().iter().filter(|s| matches!(s.state, State::Listening(_))) {
        for &(b, bg) in &s.backlog[..s.nback] {
            if gen_of(b) == Some(bg) {
                seen.inet(b as usize);
            }
        }
    }
}

/// Frees the sockets nothing holds.
pub fn sweep(seen: &Seen) {
    for id in 0..MAX {
        if all()[id].state != State::Free && !seen.has_inet(id) {
            free(id);
        }
    }
}

/// Wakes everyone waiting on a socket (something closed).
pub fn wake_all() {
    for s in all().iter_mut().filter(|s| s.state != State::Free) {
        wake(s);
    }
}

/// Calls `f` with each socket, as `/proc/net` tells of it.
pub fn each(mut f: impl FnMut(u8, &procfs::Inet)) {
    for (i, s) in all().iter().enumerate().filter(|(_, s)| s.state != State::Free) {
        let info = match s.state {
            State::Net(sock) => netdev::stack_now().and_then(|(n, _)| n.info(sock)),
            _ => None,
        };
        // What the stack holds, or what is here.
        let (local, remote, waiting) = info.as_ref().map_or((s.local, s.peer, if s.tcp { s.len } else { 0 }), |i| (i.local, i.remote, i.unread));
        let state = match (s.state, info.map(|i| (i.state, i.peer_done))) {
            (State::Listening(_), _) => procfs::LISTEN,
            (State::Net(_), Some((Poll::Pending, _))) => procfs::SYN_SENT,
            (State::Net(_), Some((Poll::Ready(Ok(())), true))) | (State::Local(None), _) => procfs::CLOSE_WAIT,
            (State::Net(_), Some((Poll::Ready(Ok(())), _))) | (State::Local(_), _) => procfs::ESTABLISHED,
            // A UDP socket that sends to one place is "connected".
            (State::Fresh, _) if !s.tcp && s.peer.1 != 0 => procfs::ESTABLISHED,
            _ => procfs::CLOSED,
        };
        f(i as u8, &procfs::Inet { tcp: s.tcp, local, remote, state, waiting, ino: ino(i as u8), v6: s.v6 });
    }
}

/// `fstat` of a socket: its inode number.
pub fn ino(id: u8) -> u64 {
    0x5000 + id as u64
}
