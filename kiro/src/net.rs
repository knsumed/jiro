//! The network stack, with no hardware: Ethernet II, ARP, IPv4, ICMP echo,
//! UDP, a DHCP client, a DNS client and TCP (client side only). Frames come
//! in through `Stack::receive` and go out through `Stack::transmit`, one per
//! call; time is the caller's milliseconds. Everything is fixed-size: no
//! allocator. Hostile frames are dropped quietly: every read is checked.
//!
//! Initialising in place: every field of `Stack` is an integer, a byte
//! array, a bool or a `repr(u8)` enum whose zero is a variant, so all-zero
//! memory is a valid (idle) `Stack`. The kernel keeps it in a
//! `static mut S: MaybeUninit<Stack>` and calls `Stack::init_in_place`
//! once, which zeroes the memory and then calls `init`; `init` itself may be
//! called on a stack (or on zeroed memory) to start again. `new` returns the
//! whole ~340 KB stack by value, so only use it where the stack is big.

mod arp;
mod dhcp;
mod dns;
mod ip;
mod tcp;
pub mod wire;

#[cfg(test)]
mod tests;

pub type Ip = [u8; 4];
pub type Mac = [u8; 6];

/// The largest IP packet; frames are at most 1514 bytes.
pub const MTU: usize = 1500;
pub const FRAME: usize = MTU + 14;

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
}

impl Error {
    /// The syscall result for this error: -1 to -7.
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
    rng: u64,
    /// True once DHCP has given us `cfg`.
    bound: bool,
    cfg: Config,
    dhcp: dhcp::Client,
    arp: arp::Cache,
    /// One reply (ARP or echo) waiting to go out; 0: none.
    reply: [u8; FRAME],
    reply_len: usize,
    lookups: [dns::Lookup; dns::SLOTS],
    pings: [ip::Ping; ip::SLOTS],
    ping_id: u16,
    ping_seq: u16,
    socks: [tcp::Tcb; tcp::SOCKETS],
    rsts: [tcp::Rst; tcp::SOCKETS],
    next_port: u16,
    /// The socket that sends first next time, so that none starves.
    turn: usize,
}

impl Stack {
    /// A stack for the card with address `mac`; it starts DHCP at once.
    /// `seed` picks the DHCP transaction, the TCP sequence numbers and ports.
    pub fn new(mac: Mac, seed: u64) -> Stack {
        // SAFETY: all-zero bytes are a valid Stack (see the module comment).
        let mut s: Stack = unsafe { core::mem::zeroed() };
        s.init(mac, seed);
        s
    }

    /// Initialises the stack at `at`, whatever the memory holds.
    ///
    /// # Safety
    /// `at` must be valid for writes of a `Stack` and suitably aligned.
    pub unsafe fn init_in_place(at: *mut Stack, mac: Mac, seed: u64) {
        at.write_bytes(0, 1);
        (*at).init(mac, seed);
    }

    /// Starts again from nothing (as `new`, in place); valid on zeroed memory.
    pub fn init(&mut self, mac: Mac, seed: u64) {
        // SAFETY: all-zero bytes are a valid Stack (see the module comment).
        unsafe { (self as *mut Stack).write_bytes(0, 1) };
        self.mac = mac;
        self.rng = seed ^ 0x9e37_79b9_7f4a_7c15;
        if self.rng == 0 {
            self.rng = 1;
        }
        let xid = self.random() as u32;
        self.dhcp.start(xid);
        self.ping_id = self.random() as u16;
        self.next_port = 49152 + (self.random() % 16384) as u16;
    }

    /// The address DHCP gave us, once it has.
    pub fn config(&self) -> Option<Config> {
        self.bound.then_some(self.cfg)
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
        let n = self.next_frame(now_ms, &mut out[..])?;
        if n < 60 {
            // Ethernet's minimum frame.
            out[n..60].fill(0);
            return Some(60);
        }
        Some(n)
    }

    fn next_frame(&mut self, now: u64, out: &mut [u8]) -> Option<usize> {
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
        if let Some(n) = self.dns_out(now, out) {
            return Some(n);
        }
        if let Some(n) = self.ping_out(now, out) {
            return Some(n);
        }
        self.tcp_out(now, out)
    }

    /// Runs the timers.
    fn tick(&mut self, now: u64) {
        self.tcp_tick(now);
    }

    /// A random number (xorshift64*).
    fn random(&mut self) -> u64 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// A free local port from 49152 up, for TCP or DNS.
    fn ephemeral(&mut self) -> u16 {
        for _ in 0..16384 {
            let p = self.next_port;
            self.next_port = if (49152..65535).contains(&p) { p + 1 } else { 49152 };
            if p >= 49152 && !self.port_used(p) {
                return p;
            }
        }
        49152
    }

    fn port_used(&self, p: u16) -> bool {
        self.socks.iter().any(|t| t.uses(p)) || self.lookups.iter().any(|l| l.uses(p))
    }

    /// True if `ip` can be sent to: not zero, loopback, multicast or a
    /// broadcast address.
    fn unicast(&self, ip: Ip) -> bool {
        ip != [0; 4] && ip[0] != 127 && ip[0] < 224 && ip != self.subnet_broadcast()
    }

    fn subnet_broadcast(&self) -> Ip {
        let c = self.cfg;
        core::array::from_fn(|i| c.ip[i] | !c.mask[i])
    }
}
