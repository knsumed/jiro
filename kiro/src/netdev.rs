//! The network: the card (`e1000.rs`) and the protocol stack (`kiro::net`).
//!
//! The timer moves frames between them every tick; the network syscalls
//! start an operation, then sleep a tick at a time until it is done. Both
//! run in kiro with interrupts off, never in the middle of each other (the
//! timer only fires in ring 3 or while kiro is idle), as for sound.

use core::fmt::Write;
use core::mem::MaybeUninit;
use core::ptr::addr_of_mut;

use kiro::memory::frames::FrameAllocator;
use kiro::memory::MemRegion;
use kiro::net::{Config, Error, Ip, Poll, Socket, Stack};

use crate::e1000::E1000;
use crate::sched;

/// Sockets a stack has (kiro::net): who owns each.
const SOCKETS: usize = 4;
/// How long a program waits for a connection or a reply, at most.
const WAIT_MS: u64 = 20_000;

static mut CARD: Option<E1000> = None;
static mut STACK: MaybeUninit<Stack> = MaybeUninit::uninit();
static mut OWNERS: [u32; SOCKETS] = [0; SOCKETS];
static mut SAID: bool = false;

fn card() -> Option<&'static mut E1000> {
    unsafe { (*addr_of_mut!(CARD)).as_mut() }
}

/// The stack, once a card was found.
fn stack() -> Option<&'static mut Stack> {
    card()?;
    // SAFETY: written by `init` before CARD is set.
    Some(unsafe { (*addr_of_mut!(STACK)).assume_init_mut() })
}

fn owners() -> &'static mut [u32; SOCKETS] {
    unsafe { &mut *addr_of_mut!(OWNERS) }
}

/// Looks for a network card; its MAC address if there is one, ready.
pub fn init(frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<[u8; 6]> {
    let e = E1000::init(frames, ram)?;
    let mac = e.mac();
    let mut seed = [0u8; 32];
    crate::rng::bytes(&mut seed);
    unsafe {
        Stack::init_in_place((*addr_of_mut!(STACK)).as_mut_ptr(), mac, seed);
        *addr_of_mut!(CARD) = Some(e);
    }
    Some(mac)
}

pub fn present() -> bool {
    card().is_some()
}

pub fn config() -> Option<Config> {
    stack()?.config()
}

/// The most frames one timer tick sends.
const FRAMES_PER_TICK: usize = 64;

/// Every timer tick, and while a syscall waits: frames in, frames out.
pub fn poll() {
    let (Some(card), Some(stack)) = (card(), stack()) else { return };
    let now = sched::now_ms();
    card.receive(|f| stack.receive(f, now));
    let mut out = [0u8; 1514];
    // This runs with interrupts off: whatever the stack wants, a bounded
    // number of frames per tick; the rest goes at the next one.
    for _ in 0..FRAMES_PER_TICK {
        let Some(n) = stack.transmit(now, &mut out) else { break };
        if !card.send(&out[..n]) {
            break;
        }
    }
    let said = unsafe { &mut *addr_of_mut!(SAID) };
    if let (false, Some(c)) = (*said, stack.config()) {
        *said = true;
        let mut log = crate::serial::Serial;
        let _ = writeln!(log, "network: {}, gateway {}, dns {}", IpText(c.ip), IpText(c.gateway), IpText(c.dns));
    }
}

/// An address as 10.0.2.15.
pub struct IpText(pub Ip);

impl core::fmt::Display for IpText {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let [a, b, c, d] = self.0;
        write!(f, "{}.{}.{}.{}", a, b, c, d)
    }
}

/// Runs `step` every tick until it is ready or `ms` passed.
fn wait<T>(ms: u64, mut step: impl FnMut(&mut Stack, u64) -> Poll<T>, timeout: T) -> T {
    let until = sched::now_ms() + ms;
    loop {
        poll();
        let Some(stack) = stack() else { return timeout };
        if let Poll::Ready(v) = step(stack, sched::now_ms()) {
            return v;
        }
        if sched::now_ms() >= until {
            return timeout;
        }
        sched::sleep(10);
    }
}

/// The address of `host`: dotted, or looked up.
fn address(host: &str) -> Result<Ip, Error> {
    if let Some(ip) = Stack::parse_ip(host) {
        return Ok(ip);
    }
    if host.is_empty() || host.len() > 253 {
        return Err(Error::BadArgument);
    }
    let slot = stack().ok_or(Error::NoNetwork)?.lookup(host, sched::now_ms())?;
    wait(WAIT_MS, |s, now| s.lookup_poll(slot, now), Err(Error::TimedOut))
}

/// Waits for an address from DHCP (a program started right after boot).
fn configured() -> Result<(), Error> {
    if stack().is_none() {
        return Err(Error::NoNetwork);
    }
    wait(5000, |s, _| if s.config().is_some() { Poll::Ready(Ok(())) } else { Poll::Pending }, Err(Error::NoNetwork))
}

fn owned(task: u32, sock: u64) -> Option<Socket> {
    let i = usize::try_from(sock).ok().filter(|&i| i < SOCKETS)?;
    (owners()[i] == task && task != 0).then_some(Socket(i as u8))
}

/// `connect(host, port)`: a socket number, or an error.
pub fn connect(task: u32, host: &str, port: u64) -> Result<u64, Error> {
    let port = u16::try_from(port).ok().filter(|&p| p != 0).ok_or(Error::BadArgument)?;
    configured()?;
    // One task may not take every socket from the others.
    if owners().iter().filter(|&&o| o == task).count() >= SOCKETS - 1 {
        return Err(Error::Busy);
    }
    let ip = address(host)?;
    let s = stack().ok_or(Error::NoNetwork)?.connect(ip, port, sched::now_ms())?;
    owners()[s.0 as usize] = task;
    let r = wait(WAIT_MS, |st, now| st.connected(s, now), Err(Error::TimedOut));
    if let Err(e) = r {
        if let Some(st) = stack() {
            st.abort(s);
        }
        owners()[s.0 as usize] = 0;
        return Err(e);
    }
    Ok(s.0 as u64)
}

/// `connect_tls(host, port)`: a socket that speaks TLS 1.3, once the
/// server's certificate checked out for `host`.
pub fn connect_tls(_task: u32, _host: &str, _port: u64) -> Result<u64, Error> {
    Err(Error::SecureFailed)
}

/// `send(sock, data)`: waits until all of `data` is queued.
pub fn send(task: u32, sock: u64, data: &[u8]) -> Result<u64, Error> {
    let s = owned(task, sock).ok_or(Error::BadArgument)?;
    let mut done = 0;
    let r = wait(
        WAIT_MS,
        |st, now| match st.send(s, &data[done..], now) {
            Ok(n) => {
                done += n;
                if done == data.len() { Poll::Ready(Ok(())) } else { Poll::Pending }
            }
            Err(e) => Poll::Ready(Err(e)),
        },
        Err(Error::TimedOut),
    );
    poll();
    r.map(|()| done as u64)
}

/// `receive(sock, buf)`: bytes received, 0 at the end.
pub fn receive(task: u32, sock: u64, buf: &mut [u8]) -> Result<u64, Error> {
    let s = owned(task, sock).ok_or(Error::BadArgument)?;
    let r = wait(WAIT_MS, |st, now| st.recv(s, buf, now), Err(Error::TimedOut));
    poll();
    r.map(|n| n as u64)
}

/// `close(sock)`.
pub fn close(task: u32, sock: u64) {
    if let (Some(s), Some(stack)) = (owned(task, sock), stack()) {
        stack.close(s, sched::now_ms());
        owners()[s.0 as usize] = 0;
        poll();
    }
}

/// `ping(host)`: the round trip in ms.
pub fn ping(host: &str) -> Result<u64, Error> {
    configured()?;
    let ip = address(host)?;
    let slot = stack().ok_or(Error::NoNetwork)?.ping(ip, sched::now_ms())?;
    wait(WAIT_MS, |s, now| s.ping_poll(slot, now), Err(Error::TimedOut))
}

/// `net_status()`: 1 with an address, 0 still waiting, -1 no card.
pub fn status() -> i64 {
    match stack() {
        None => -1,
        Some(s) if s.config().is_some() => 1,
        Some(_) => 0,
    }
}

/// A task ended: its connections are reset.
pub fn ended(task: u32) {
    let Some(stack) = stack() else { return };
    for (i, o) in owners().iter_mut().enumerate() {
        if *o == task {
            stack.abort(Socket(i as u8));
            *o = 0;
        }
    }
}
