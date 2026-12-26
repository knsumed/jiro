//! The network stack, with no hardware: Ethernet II, ARP, IPv4, IPv6 and its
//! neighbour discovery, ICMP echo, UDP (for jinxed's DHCP and DNS clients, and
//! ports programs hold) and TCP, both sides. Frames come in through
//! `Stack::receive` and go out through `Stack::transmit`, one per call, but
//! for those to this machine, which come back in; time is the caller's
//! milliseconds. Everything is fixed-size: no
//! allocator. Hostile frames are dropped quietly: every read is checked.
//!
//! Initialising in place: every field of `Stack` is an integer, a byte
//! array, a bool or a `repr(u8)` enum whose zero is a variant, so all-zero
//! memory is a valid (idle) `Stack`. The kernel keeps it in a
//! `static mut S: MaybeUninit<Stack>` and calls `Stack::init_in_place`
//! once, which zeroes the memory and then calls `init`; `init` itself may be
//! called on a stack (or on zeroed memory) to start again. `new` returns the
//! whole ~48 KB stack by value, so only use it where the stack is big. The
//! TCP rings are not in it: see `give_buffer`.

use crate::sha256::Sha256;

mod addr;
mod arp;
mod dhcp;
mod dns;
mod ip;
pub mod ntp;
mod six;
mod tcp;
pub mod mdns;
mod udp;
pub mod wall;
pub mod wire;

pub use addr::{clash, hears, Addr};
pub use tcp::{Buffer, Info, Listener, BUF as TCP_BUF, RCV_SIZE as TCP_RCV, SND_SIZE as TCP_SND};
pub use udp::{Received, MAX as UDP_MAX};

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests6;

pub type Ip = [u8; 4];
pub type Mac = [u8; 6];
/// The secret behind the stack's random numbers: 32 random bytes.
pub type Seed = [u8; 32];

/// The largest IP packet; frames are at most 1514 bytes.
pub const MTU: usize = 1500;
pub const FRAME: usize = MTU + 14;
/// A lookup or ping whose answer nobody has asked for in this long is
/// freed: the task that started it was stopped. Tasks wait 20 s at most.
const ABANDON_MS: u64 = 30_000;
/// Frames to this machine that `transmit` brings back in one call.
const OWN_FRAMES: usize = 64;

/// What DHCP gave us.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub ip: Ip,
    pub mask: Ip,
    pub gateway: Ip,
    pub dns: Ip,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    NoNetwork,
    NotFound,
    Refused,
    TimedOut,
    Closed,
    BadArgument,
    Busy,
    /// TLS: no chain of signatures from the server's certificate to a root.
    Untrusted,
    /// TLS: a certificate is not valid today.
    Expired,
    /// TLS: the certificate is for other names.
    WrongHost,
    /// TLS: the handshake or a record went wrong.
    SecureFailed,
}

impl Error {
    /// The syscall result for this error: -1 to -11.
    pub fn code(self) -> i64 {
        -(self as i64) - 1
    }

    pub fn message(self) -> &'static str {
        match self {
            Error::NoNetwork => "no network",
            Error::NotFound => "name not found",
            Error::Refused => "refused",
            Error::TimedOut => "timed out",
            Error::Closed => "closed",
            Error::BadArgument => "bad argument",
            Error::Busy => "busy",
            Error::Untrusted => "certificate not trusted",
            Error::Expired => "certificate expired",
            Error::WrongHost => "certificate is for another name",
            Error::SecureFailed => "secure connection failed",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Poll<T> {
    Pending,
    Ready(T),
}

/// A TCP connection: an index into the stack's sockets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Socket(pub u8);

pub struct Stack {
    mac: Mac,
    /// Random numbers are SHA-256 of `key` and `counter`, so that seeing
    /// some of them tells nothing of the next ones.
    key: Seed,
    counter: u64,
    /// True once DHCP has given us `cfg`.
    bound: bool,
    /// The firewall is off: whoever calls is let in (`wall`).
    open: bool,
    /// The card takes nothing: only what is for this machine moves.
    shut: bool,
    cfg: Config,
    dhcp: dhcp::Client,
    arp: arp::Cache,
    six: six::Six,
    /// One reply (ARP or echo) waiting to go out; 0: none.
    reply: [u8; FRAME],
    reply_len: usize,
    lookups: [dns::Lookup; dns::SLOTS],
    pings: [ip::Ping; ip::SLOTS],
    ping_id: u16,
    ping_seq: u16,
    socks: [tcp::Tcb; tcp::SOCKETS],
    rsts: [tcp::Rst; tcp::SOCKETS],
    listeners: [tcp::Listening; tcp::LISTENERS],
    /// The socket that sends first next time, so that none starves.
    turn: usize,
    /// UDP ports programs hold (0: free), and datagrams in and out.
    mdns: mdns::Mdns,
    udp_ports: [u16; udp::PORTS],
    /// Whether others may send to them unasked, and whom they sent to.
    udp_let_in: [bool; udp::PORTS],
    talks: [udp::Talk; udp::TALKS],
    inbox: [udp::Datagram; udp::INBOX],
    outbox: [udp::Datagram; udp::OUTBOX],
    /// Counts datagrams, to keep them in order.
    udp_seq: u64,
}

impl Stack {
    /// A stack for the card with address `mac`; it starts DHCP at once.
    /// `seed` picks the DHCP transaction, the TCP sequence numbers and ports.
    pub fn new(mac: Mac, seed: Seed) -> Stack {
        // SAFETY: all-zero bytes are a valid Stack (see the module comment).
        let mut s: Stack = unsafe { core::mem::zeroed() };
        s.init(mac, seed);
        s
    }

    /// Initialises the stack at `at`, whatever the memory holds.
    ///
    /// # Safety
    /// `at` must be valid for writes of a `Stack` and suitably aligned.
    pub unsafe fn init_in_place(at: *mut Stack, mac: Mac, seed: Seed) {
        at.write_bytes(0, 1);
        (*at).init(mac, seed);
    }

    /// Starts again from nothing (as `new`, in place); valid on zeroed memory.
    /// The TCP buffers given before are forgotten.
    pub fn init(&mut self, mac: Mac, seed: Seed) {
        // SAFETY: all-zero bytes are a valid Stack (see the module comment).
        unsafe { (self as *mut Stack).write_bytes(0, 1) };
        self.mac = mac;
        self.key = seed;
        let xid = self.random() as u32;
        self.dhcp.start(xid);
        self.ping_id = self.random() as u16;
    }

    /// Another card, with address `mac`: DHCP starts again on it, and the
    /// connections on the last one end.
    pub fn new_card(&mut self, mac: Mac) {
        self.tcp_lost();
        self.mac = mac;
        self.reply_len = 0;
        self.six.forget();
        self.dhcp_again();
    }

    /// The cable was pulled, or put back: DHCP starts again. Connections go
    /// on if the address is still the same, and end if it is another. The
    /// IPv6 addresses are looked at again too, and routers asked.
    pub fn new_link(&mut self, now: u64) {
        self.reply_len = 0;
        self.dhcp_again();
        self.six.cable_in(now);
    }

    /// Turns the firewall off, or on: it is on from the start.
    pub fn set_wall(&mut self, on: bool) {
        self.open = !on;
    }

    /// The address DHCP gave us, once it has.
    pub fn config(&self) -> Option<Config> {
        self.bound.then_some(self.cfg)
    }

    /// There is a way out, of either kind.
    pub fn online(&self, now: u64) -> bool {
        self.bound || self.online6(now)
    }

    /// There is a way out, and no better one is about to come: with IPv6
    /// alone, DHCP had its time (a name may have only an IPv4 address).
    pub fn ready(&self, now: u64) -> bool {
        self.bound || self.online6(now) && self.dhcp.late(now)
    }

    /// Parses a dotted address such as `10.0.2.2`.
    pub fn parse_ip(s: &str) -> Option<Ip> {
        let mut ip = [0u8; 4];
        let mut parts = s.split('.');
        for b in ip.iter_mut() {
            let p = parts.next()?;
            if p.is_empty() || p.len() > 3 || !p.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let v = p.bytes().fold(0u16, |v, c| v * 10 + (c - b'0') as u16);
            *b = u8::try_from(v).ok()?;
        }
        parts.next().is_none().then_some(ip)
    }

    /// The next frame to send, if any, in `out`; call until None.
    pub fn transmit(&mut self, now_ms: u64, out: &mut [u8; FRAME]) -> Option<usize> {
        self.tick(now_ms);
        // Two ends on this machine may keep each other busy: the rest goes
        // at the next call.
        for _ in 0..OWN_FRAMES {
            let n = self.next_frame(now_ms, &mut out[..])?;
            if out[..6] == self.mac {
                self.take(&out[..n], now_ms, true);
                continue;
            }
            if n < 60 {
                // Ethernet's minimum frame.
                out[n..60].fill(0);
                return Some(60);
            }
            return Some(n);
        }
        None
    }

    /// Moves only what this machine sends itself: for when the card takes
    /// no frame (with no cable, its ring fills up and stays so).
    pub fn deliver_own(&mut self, now: u64, out: &mut [u8; FRAME]) {
        self.shut = true;
        for _ in 0..OWN_FRAMES {
            let Some(n) = self.next_frame(now, &mut out[..]) else { break };
            self.take(&out[..n], now, true);
        }
        self.shut = false;
    }

    fn next_frame(&mut self, now: u64, out: &mut [u8]) -> Option<usize> {
        if self.shut {
            // Only these three have frames for this machine.
            return self.rst_out(now, out).or_else(|| self.udp_out(now, out)).or_else(|| self.tcp_out(now, out));
        }
        if self.reply_len != 0 {
            let n = self.reply_len.min(FRAME);
            wire::put(out, 0, &self.reply[..n]);
            self.reply_len = 0;
            return Some(n);
        }
        if let Some(n) = self.rst_out(now, out) {
            return Some(n);
        }
        if let Some(n) = self.dhcp_out(now, out) {
            return Some(n);
        }
        if let Some(n) = self.six_out(now, out) {
            return Some(n);
        }
        if let Some(n) = self.dns_out(now, out) {
            return Some(n);
        }
        if let Some(n) = self.mdns_out(now, out) {
            return Some(n);
        }
        if let Some(n) = self.udp_out(now, out) {
            return Some(n);
        }
        if let Some(n) = self.ping_out(now, out) {
            return Some(n);
        }
        self.tcp_out(now, out)
    }

    /// Runs the timers. `transmit` does too; this is for when the card
    /// takes no frame.
    pub fn tick(&mut self, now: u64) {
        self.six_tick(now);
        self.tcp_tick(now);
        self.dns_sweep(now);
        self.ping_sweep(now);
        self.udp_sweep(now);
    }

    /// A random number nobody on the network can guess: the DHCP
    /// transaction, TCP sequence numbers, DNS ids and ports come from here.
    fn random(&mut self) -> u64 {
        let mut h = Sha256::new();
        h.update(&self.key);
        h.update(&self.counter.to_le_bytes());
        self.counter = self.counter.wrapping_add(1);
        let d = h.finish();
        u64::from_le_bytes([d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]])
    }

    /// A free local port picked at random from 49152 up, for TCP, UDP or
    /// DNS. At most 100 sockets and lookups hold one of the 16384, so a
    /// free one turns up fast.
    fn ephemeral(&mut self) -> u16 {
        loop {
            let p = 49152 + (self.random() % 16384) as u16;
            if !self.port_used(p) {
                return p;
            }
        }
    }

    fn port_used(&self, p: u16) -> bool {
        self.socks.iter().any(|t| t.uses(p)) || self.listeners.iter().any(|l| l.port == p) || self.lookups.iter().any(|l| l.uses(p)) || self.udp_uses(p) || self.mdns_uses(p)
    }

    /// True if `a` can be one machine's: not zero, multicast or a broadcast
    /// address.
    fn unicast(&self, a: Addr) -> bool {
        let v4 = |ip: Ip| ip[0] < 224 && !(self.bound && ip == self.subnet_broadcast());
        !a.unspecified() && !a.multicast() && a.as_v4().is_none_or(v4)
    }

    fn subnet_broadcast(&self) -> Ip {
        let c = self.cfg;
        core::array::from_fn(|i| c.ip[i] | !c.mask[i])
    }
}
