//! TCP, client side (RFC 793, simplified): active open with the MSS and
//! window scale options, data past a gap kept in its place in the receive
//! ring (a few ranges of it) until the gap is filled, go-back-N retransmission after 1 s doubling to 8 s, six tries, and a
//! window that is the free space of the receive ring. A RST only counts if
//! its sequence number is exactly the next one we expect.
//!
//! The rings of a socket are not in the stack: the kernel gives each socket
//! slot its buffer (`give_buffer`) the first time it is needed, and the
//! slot keeps it. A slot with no buffer is never used.

use super::ip::Hop;
use super::wire::{self, Route, TcpHead, ACK, FIN, PSH, RST, SYN};
use super::{Error, Ip, Poll, Socket, Stack};

pub const SOCKETS: usize = 64;
pub const RCV_SIZE: usize = 256 * 1024;
pub const SND_SIZE: usize = 16 * 1024;
/// A socket's buffer: its receive ring, then its send ring.
pub const BUF: usize = RCV_SIZE + SND_SIZE;
pub type Buffer = [u8; BUF];
pub const MSS: u16 = 1460;
/// What a peer that sends no MSS option can take.
const DEFAULT_MSS: u16 = 536;
/// Our windows' shift: the least that lets 16 bits say `RCV_SIZE`.
const SHIFT: u8 = 3;
/// Ranges of data kept past a gap.
const RANGES: usize = 4;
/// ACKs sent for segments past a gap, at most, each time the stack may
/// send: the 3 equal ones a sender needs to send the missing segment at
/// once, and one that may differ from them by its window.
const DUP_ACKS: u8 = 4;
const RTO_MS: u64 = 1000;
const RTO_MAX_MS: u64 = 8000;
const TRIES: u8 = 6;
/// How long a closed connection may take to say goodbye.
const LINGER_MS: u64 = 10_000;
/// TIME-WAIT, kept short.
const TIME_WAIT_MS: u64 = 1000;
/// How long a RST for an aborted connection waits for ARP.
const RST_MS: u64 = 2000;

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Free = 0,
    SynSent,
    Open,
    /// Over (`err` says why), but the program still holds the socket.
    Dead,
}

/// One connection's state; all of it is reset by `connect`.
#[derive(Clone, Copy)]
struct Conn {
    state: State,
    err: Error,
    ip: Ip,
    lport: u16,
    rport: u16,
    iss: u32,
    /// Oldest unacknowledged, next to send, highest sent.
    snd_una: u32,
    snd_nxt: u32,
    snd_max: u32,
    /// The sequence number of the first byte in the send ring.
    buf_seq: u32,
    snd_wnd: u32,
    /// The shifts of the peer's windows and of ours; 0 if either side does
    /// not scale.
    snd_shift: u8,
    rcv_shift: u8,
    peer_mss: u16,
    rcv_nxt: u32,
    /// Sequence numbers (first, end) of data kept past a gap; two equal
    /// ones: none.
    ranges: [(u32, u32); RANGES],
    /// The window last advertised.
    adv_wnd: u32,
    /// ACKs to send.
    ack_due: u8,
    /// The program closed: send a FIN after the data, free when done.
    closed: bool,
    /// The program sends no more (`shutdown`): a FIN after the data.
    wr_shut: bool,
    fin_acked: bool,
    fin_rcvd: bool,
    rto: u64,
    /// When to retransmit; 0: no timer.
    rto_at: u64,
    tries: u8,
    free_at: u64,
    snd_head: usize,
    snd_len: usize,
    rcv_head: usize,
    rcv_len: usize,
}

pub struct Tcb {
    c: Conn,
    /// Given once by the kernel and kept (None: the slot is not used).
    buf: Option<&'static mut Buffer>,
}

/// What a program may ask about its connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    /// Pending while connecting; Ready(Ok) once open; Ready(Err) when over.
    pub state: Poll<Result<(), Error>>,
    /// Bytes received and not read yet.
    pub unread: usize,
    /// Free room in the send ring (0 once the sending side is shut).
    pub room: usize,
    /// The peer sent its FIN: no more bytes will come.
    pub peer_done: bool,
    pub local: (Ip, u16),
    pub remote: (Ip, u16),
}

/// A RST for a connection that is already gone.
#[derive(Clone, Copy)]
pub struct Rst {
    live: bool,
    ip: Ip,
    h: TcpHead,
    /// Dropped after this; 0: not yet timed.
    until: u64,
}

/// Copies `data` into `ring` from `at` on, around its end.
fn to_ring(ring: &mut [u8], at: usize, data: &[u8]) {
    let at = at % ring.len();
    let (a, b) = data.split_at(data.len().min(ring.len() - at));
    ring[at..at + a.len()].copy_from_slice(a);
    ring[..b.len()].copy_from_slice(b);
}

/// Copies from `ring`, from `at` on, around its end, to fill `out`.
fn from_ring(ring: &[u8], at: usize, out: &mut [u8]) {
    let at = at % ring.len();
    let n = out.len().min(ring.len() - at);
    let (a, b) = out.split_at_mut(n);
    a.copy_from_slice(&ring[at..at + n]);
    b.copy_from_slice(&ring[..b.len()]);
}

impl Tcb {
    pub fn uses(&self, port: u16) -> bool {
        self.c.state != State::Free && self.c.lport == port
    }

    fn free(&mut self) {
        self.c.state = State::Free;
    }

    fn fail(&mut self, e: Error) {
        let c = &mut self.c;
        (c.state, c.err, c.rto_at, c.ack_due) = (State::Dead, e, 0, 0);
        if c.closed {
            self.free();
        }
    }

    /// The window field to send: the free space of the receive ring.
    fn window(&self) -> u16 {
        // A SYN's window is never scaled, and rcv_shift is still 0 then.
        ((RCV_SIZE - self.c.rcv_len) >> self.c.rcv_shift).min(u16::MAX as usize) as u16
    }

    /// Bytes past `buf_seq` already sent (may count the FIN).
    fn sent_off(&self) -> usize {
        self.c.snd_nxt.wrapping_sub(self.c.buf_seq) as usize
    }

    /// How many new data bytes may go now.
    fn sendable(&self) -> usize {
        let c = &self.c;
        let off = self.sent_off();
        if c.state != State::Open || off >= c.snd_len {
            return 0;
        }
        let in_flight = c.snd_nxt.wrapping_sub(c.snd_una) as usize;
        // With a closed window and nothing in flight, probe with one byte.
        let room = match c.snd_wnd as usize {
            0 if in_flight == 0 => 1,
            w => w.saturating_sub(in_flight),
        };
        (c.snd_len - off).min(room).min(c.peer_mss as usize)
    }

    fn fin_ready(&self) -> bool {
        self.c.state == State::Open && (self.c.closed || self.c.wr_shut) && self.sent_off() == self.c.snd_len
    }

    fn rcv(&mut self) -> &mut [u8] {
        self.buf.as_deref_mut().map_or(&mut [][..], |b| &mut b[..RCV_SIZE])
    }

    fn snd(&mut self) -> &mut [u8] {
        self.buf.as_deref_mut().map_or(&mut [][..], |b| &mut b[RCV_SIZE..])
    }

    fn wants(&self) -> bool {
        match self.c.state {
            State::SynSent => self.c.snd_nxt == self.c.iss,
            State::Open => self.c.ack_due > 0 || self.sendable() > 0 || self.fin_ready(),
            _ => false,
        }
    }

    /// The next segment, in `out`; returns the frame length.
    fn segment(&mut self, r: &Route, now: u64, out: &mut [u8]) -> usize {
        let window = self.window();
        let c = &self.c;
        let mut h =
            TcpHead { sport: c.lport, dport: c.rport, seq: c.snd_nxt, ack: c.rcv_nxt, flags: ACK, window, mss: 0, scale: 0 };
        let mut len = 0;
        let mut used = 0;
        if c.state == State::SynSent {
            (h.flags, h.ack, h.mss, h.scale, used) = (SYN, 0, MSS, SHIFT + 1, 1);
        } else {
            len = self.sendable();
            let start = c.snd_head + self.sent_off();
            if let Some(b) = out.get_mut(wire::TCP_DATA..wire::TCP_DATA + len) {
                from_ring(self.snd(), start, b);
            }
            if len > 0 {
                h.flags |= PSH;
            } else if self.fin_ready() {
                h.flags |= FIN;
                used = 1;
            }
            used += len;
        }
        let c = &mut self.c;
        c.snd_nxt = c.snd_nxt.wrapping_add(used as u32);
        if wire::after(c.snd_nxt, c.snd_max) {
            c.snd_max = c.snd_nxt;
        }
        if used > 0 && c.rto_at == 0 {
            c.rto_at = now.saturating_add(c.rto);
        }
        // Only an empty ACK counts as a duplicate; any segment is an ACK.
        c.ack_due = if used > 0 { 0 } else { c.ack_due.saturating_sub(1) };
        c.adv_wnd = (window as u32) << c.rcv_shift;
        wire::put_tcp(out, r, &h, len)
    }

    fn syn_sent_in(&mut self, s: &wire::Tcp) {
        let acks_syn = s.h.flags & ACK != 0 && s.h.ack == self.c.iss.wrapping_add(1);
        if s.h.flags & RST != 0 {
            if acks_syn {
                self.fail(Error::Refused);
            }
            return;
        }
        if s.h.flags & SYN == 0 || !acks_syn {
            return;
        }
        let c = &mut self.c;
        c.state = State::Open;
        c.rcv_nxt = s.h.seq.wrapping_add(1);
        (c.snd_una, c.snd_nxt, c.snd_max) = (c.buf_seq, c.buf_seq, c.buf_seq);
        c.snd_wnd = s.h.window as u32;
        if s.h.scale != 0 {
            (c.snd_shift, c.rcv_shift) = (s.h.scale - 1, SHIFT);
        }
        // A peer asking for tiny segments would make us send thousands of
        // frames for little data: no less than IPv4's 536 then.
        c.peer_mss = if s.h.mss == 0 { DEFAULT_MSS } else { s.h.mss.clamp(DEFAULT_MSS, MSS) };
        (c.ack_due, c.tries, c.rto, c.rto_at) = (1, 0, RTO_MS, 0);
    }

    fn open_in(&mut self, s: &wire::Tcp, now: u64) {
        let flags = s.h.flags;
        if flags & RST != 0 {
            if s.h.seq == self.c.rcv_nxt {
                self.fail(Error::Closed);
            }
            return;
        }
        if flags & SYN != 0 {
            // Our ACK of the SYN was lost: say it again.
            self.c.ack_due = self.c.ack_due.max(1);
            return;
        }
        if flags & ACK == 0 {
            return;
        }
        let seg_len = s.data.len() + (flags & FIN != 0) as usize;
        // How much of the segment we already have.
        let off = self.c.rcv_nxt.wrapping_sub(s.h.seq) as i32;
        if off < 0 {
            self.c.ack_due = (self.c.ack_due + 1).min(DUP_ACKS);
            let gap = off.unsigned_abs() as usize;
            // A FIN past a gap is not kept: it is sent again.
            if gap < RCV_SIZE - self.c.rcv_len && !self.c.fin_rcvd && self.ack_in(s.h.ack, s.h.window, now) {
                self.keep(gap, s.data);
            }
            return;
        }
        if off as usize > seg_len {
            self.c.ack_due = self.c.ack_due.max(1);
            return;
        }
        self.ack_in(s.h.ack, s.h.window, now);
        if self.c.state != State::Open {
            return;
        }
        let data = s.data.get(off as usize..).unwrap_or(&[]);
        let take = if self.c.fin_rcvd { 0 } else { data.len().min(RCV_SIZE - self.c.rcv_len) };
        let at = self.c.rcv_head + self.c.rcv_len;
        let rcv = self.rcv();
        if rcv.len() < RCV_SIZE {
            return;
        }
        to_ring(rcv, at, &data[..take]);
        let c = &mut self.c;
        c.rcv_len += take;
        c.rcv_nxt = c.rcv_nxt.wrapping_add(take as u32);
        if flags & FIN != 0 && take == data.len() && !c.fin_rcvd && (off as usize) < seg_len {
            c.fin_rcvd = true;
            c.rcv_nxt = c.rcv_nxt.wrapping_add(1);
        }
        if seg_len > 0 {
            c.ack_due = 1;
        }
        // What was kept past the gap this data filled.
        while !c.fin_rcvd {
            let nxt = c.rcv_nxt;
            let Some(r) = c.ranges.iter_mut().find(|r| r.0 != r.1 && !wire::after(r.0, nxt)) else { break };
            let more = if wire::after(r.1, nxt) { r.1.wrapping_sub(nxt) } else { 0 };
            *r = (0, 0);
            c.rcv_len += more as usize;
            c.rcv_nxt = nxt.wrapping_add(more);
        }
    }

    /// Keeps `data`, which starts `gap` bytes past what came in order: in
    /// its place in the free part of the receive ring (`gap` is less than
    /// that), as much as fits.
    fn keep(&mut self, gap: usize, data: &[u8]) {
        let room = RCV_SIZE - self.c.rcv_len - gap;
        let data = &data[..data.len().min(room)];
        let at = self.c.rcv_head + self.c.rcv_len + gap;
        if data.is_empty() || self.rcv().len() < RCV_SIZE {
            return;
        }
        let c = &mut self.c;
        let start = c.rcv_nxt.wrapping_add(gap as u32);
        let (mut a, mut b) = (start, start.wrapping_add(data.len() as u32));
        // One range with those it touches; with no place left for one more,
        // the data is dropped and will be sent again.
        let mut ranges = c.ranges;
        for r in ranges.iter_mut().filter(|r| r.0 != r.1) {
            if !wire::after(r.0, b) && !wire::after(a, r.1) {
                (a, b) = (if wire::after(a, r.0) { r.0 } else { a }, if wire::after(r.1, b) { r.1 } else { b });
                *r = (0, 0);
            }
        }
        let Some(r) = ranges.iter_mut().find(|r| r.0 == r.1) else { return };
        *r = (a, b);
        c.ranges = ranges;
        to_ring(self.rcv(), at, data);
    }

    /// Takes in the ACK and window of a segment; false if it acknowledges
    /// something never sent.
    fn ack_in(&mut self, ack: u32, window: u16, now: u64) -> bool {
        let c = &mut self.c;
        let acked = ack.wrapping_sub(c.snd_una);
        if acked > c.snd_max.wrapping_sub(c.snd_una) {
            c.ack_due = c.ack_due.max(1);
            return false;
        }
        (c.snd_wnd, c.tries) = ((window as u32) << c.snd_shift, 0);
        if acked == 0 {
            return true;
        }
        let through = ack.wrapping_sub(c.buf_seq) as usize;
        let data = through.min(c.snd_len);
        c.snd_head = (c.snd_head + data) % SND_SIZE;
        c.snd_len -= data;
        c.buf_seq = c.buf_seq.wrapping_add(data as u32);
        if through > data {
            c.fin_acked = true;
        }
        if acked > c.snd_nxt.wrapping_sub(c.snd_una) {
            c.snd_nxt = ack;
        }
        c.snd_una = ack;
        c.rto = RTO_MS;
        c.rto_at = if ack == c.snd_max { 0 } else { now.saturating_add(RTO_MS) };
        true
    }

    /// Runs the timers; returns a RST to send if the slot was given up.
    fn tick(&mut self, now: u64) -> Option<Rst> {
        let c = self.c;
        if c.state == State::Free {
            return None;
        }
        let done = c.fin_acked && c.fin_rcvd;
        if c.closed && done {
            self.c.free_at = c.free_at.min(now.saturating_add(TIME_WAIT_MS));
        }
        if c.closed && (c.state == State::Dead || now >= self.c.free_at) {
            let rst = (c.state != State::Dead && !done).then(|| self.rst());
            self.free();
            return rst;
        }
        if c.rto_at == 0 || now < c.rto_at || c.state == State::Dead {
            return None;
        }
        if c.state == State::Open && c.snd_una == c.snd_max {
            self.c.rto_at = 0;
            return None;
        }
        if c.tries + 1 >= TRIES {
            let rst = (c.state == State::Open).then(|| self.rst());
            self.fail(Error::TimedOut);
            return rst;
        }
        let c = &mut self.c;
        c.tries += 1;
        c.rto = (c.rto * 2).min(RTO_MAX_MS);
        c.rto_at = now.saturating_add(c.rto);
        c.snd_nxt = c.snd_una;
        None
    }

    /// A RST that ends this connection.
    fn rst(&self) -> Rst {
        let c = &self.c;
        let flags = if c.state == State::Open { RST | ACK } else { RST };
        let h = TcpHead { sport: c.lport, dport: c.rport, seq: c.snd_max, ack: c.rcv_nxt, flags, window: 0, mss: 0, scale: 0 };
        Rst { live: true, ip: c.ip, h, until: 0 }
    }
}

impl Stack {
    /// Opens a connection to `ip`:`port`; `connected` says when it is up.
    pub fn connect(&mut self, ip: Ip, port: u16, now_ms: u64) -> Result<Socket, Error> {
        self.tick(now_ms);
        if !self.bound {
            return Err(Error::NoNetwork);
        }
        if port == 0 || !self.unicast(ip) || ip == self.cfg.ip {
            return Err(Error::BadArgument);
        }
        let i = self.socks.iter().position(|t| t.c.state == State::Free && t.buf.is_some()).ok_or(Error::Busy)?;
        let lport = self.ephemeral();
        let iss = self.random() as u32;
        let buf_seq = iss.wrapping_add(1);
        self.socks[i].c = Conn {
            state: State::SynSent,
            err: Error::Closed,
            ip,
            lport,
            rport: port,
            iss,
            snd_una: iss,
            snd_nxt: iss,
            snd_max: iss,
            buf_seq,
            snd_wnd: 0,
            snd_shift: 0,
            rcv_shift: 0,
            peer_mss: DEFAULT_MSS,
            rcv_nxt: 0,
            ranges: [(0, 0); RANGES],
            adv_wnd: 0,
            ack_due: 0,
            closed: false,
            wr_shut: false,
            fin_acked: false,
            fin_rcvd: false,
            rto: RTO_MS,
            // The timer runs from now, even while ARP holds the SYN back.
            rto_at: now_ms.saturating_add(RTO_MS),
            tries: 0,
            free_at: u64::MAX,
            snd_head: 0,
            snd_len: 0,
            rcv_head: 0,
            rcv_len: 0,
        };
        Ok(Socket(i as u8))
    }

    /// The open socket `s`, if it is one the program holds.
    fn sock(&mut self, s: Socket) -> Result<&mut Tcb, Error> {
        match self.socks.get_mut(s.0 as usize) {
            Some(t) if t.c.state != State::Free && !t.c.closed => Ok(t),
            _ => Err(Error::BadArgument),
        }
    }

    /// Whether the connection is up yet.
    pub fn connected(&mut self, s: Socket, now_ms: u64) -> Poll<Result<(), Error>> {
        self.tick(now_ms);
        match self.sock(s) {
            Err(e) => Poll::Ready(Err(e)),
            Ok(t) => match t.c.state {
                State::SynSent => Poll::Pending,
                State::Dead => Poll::Ready(Err(t.c.err)),
                _ => Poll::Ready(Ok(())),
            },
        }
    }

    /// Queues `data` to send; returns how many bytes fit (0: the buffer is full).
    pub fn send(&mut self, s: Socket, data: &[u8], now_ms: u64) -> Result<usize, Error> {
        self.tick(now_ms);
        let t = self.sock(s)?;
        if t.c.state == State::Dead {
            return Err(t.c.err);
        }
        if t.c.wr_shut {
            return Err(Error::Closed);
        }
        let n = data.len().min(SND_SIZE - t.c.snd_len);
        let end = t.c.snd_head + t.c.snd_len;
        let snd = t.snd();
        if snd.len() < SND_SIZE {
            return Err(Error::BadArgument);
        }
        to_ring(snd, end, &data[..n]);
        t.c.snd_len += n;
        Ok(n)
    }

    /// Takes received bytes; `Ready(Ok(0))` is the end of the stream.
    pub fn recv(&mut self, s: Socket, out: &mut [u8], now_ms: u64) -> Poll<Result<usize, Error>> {
        self.tick(now_ms);
        let t = match self.sock(s) {
            Ok(_) if out.is_empty() => return Poll::Ready(Err(Error::BadArgument)),
            Ok(t) => t,
            Err(e) => return Poll::Ready(Err(e)),
        };
        let n = out.len().min(t.c.rcv_len);
        if n > 0 {
            let head = t.c.rcv_head;
            from_ring(t.rcv(), head, &mut out[..n]);
            t.c.rcv_head = (t.c.rcv_head + n) % RCV_SIZE;
            t.c.rcv_len -= n;
            // Tell a peer we had stopped, or may soon, that there is room.
            let (room, old) = (2 * MSS as u32, t.c.adv_wnd);
            let new = (t.window() as u32) << t.c.rcv_shift;
            if (old < room && new >= room) || new >= old.saturating_add(RCV_SIZE as u32 / 4) {
                t.c.ack_due = t.c.ack_due.max(1);
            }
            return Poll::Ready(Ok(n));
        }
        match t.c.state {
            _ if t.c.fin_rcvd => Poll::Ready(Ok(0)),
            State::Dead => Poll::Ready(Err(t.c.err)),
            _ => Poll::Pending,
        }
    }

    /// Copies received bytes to `out` without taking them; returns how many.
    pub fn peek(&mut self, s: Socket, out: &mut [u8]) -> usize {
        let Ok(t) = self.sock(s) else { return 0 };
        let (n, head) = (out.len().min(t.c.rcv_len), t.c.rcv_head);
        from_ring(t.rcv(), head, &mut out[..n]);
        n
    }

    /// `s` sends no more: a FIN goes after the data still to send; bytes
    /// still come in.
    pub fn shutdown(&mut self, s: Socket) {
        if let Ok(t) = self.sock(s) {
            t.c.wr_shut = true;
        }
    }

    /// Where socket `s` stands.
    pub fn info(&mut self, s: Socket) -> Option<Info> {
        let ip = self.cfg.ip;
        let t = self.sock(s).ok()?;
        let c = &t.c;
        let state = match c.state {
            State::SynSent => Poll::Pending,
            State::Dead => Poll::Ready(Err(c.err)),
            _ => Poll::Ready(Ok(())),
        };
        let room = if c.state == State::Open && !c.wr_shut { SND_SIZE - c.snd_len } else { 0 };
        Some(Info { state, unread: c.rcv_len, room, peer_done: c.fin_rcvd, local: (ip, c.lport), remote: (c.ip, c.rport) })
    }

    /// Is there a free socket slot with no buffer yet, and none with one?
    /// Then `connect` needs `give_buffer` first.
    pub fn needs_buffer(&self) -> bool {
        let free = |t: &&Tcb| t.c.state == State::Free;
        !self.socks.iter().filter(free).any(|t| t.buf.is_some()) && self.socks.iter().any(|t| t.buf.is_none())
    }

    /// Gives a slot that has none its buffer, kept for good. False if
    /// every slot has one already.
    pub fn give_buffer(&mut self, b: &'static mut Buffer) -> bool {
        match self.socks.iter_mut().find(|t| t.buf.is_none()) {
            Some(t) => {
                t.buf = Some(b);
                true
            }
            None => false,
        }
    }

    /// Closes `s`: a FIN goes after the data still to send, and the slot is
    /// freed once both sides are done (or after 10 s).
    pub fn close(&mut self, s: Socket, now_ms: u64) {
        let Ok(t) = self.sock(s) else { return };
        match t.c.state {
            State::Open => {
                t.c.closed = true;
                t.c.free_at = now_ms.saturating_add(LINGER_MS);
            }
            State::Dead => t.free(),
            _ => self.abort(s),
        }
    }

    /// Ends `s` at once with a RST; the slot is free when this returns.
    pub fn abort(&mut self, s: Socket) {
        let Some(t) = self.socks.get_mut(s.0 as usize) else { return };
        let rst = match t.c.state {
            State::Free | State::Dead => None,
            State::SynSent if t.c.snd_max == t.c.iss => None,
            _ => Some(t.rst()),
        };
        t.free();
        if let Some(r) = rst {
            self.queue_rst(r);
        }
    }

    fn queue_rst(&mut self, r: Rst) {
        if let Some(slot) = self.rsts.iter_mut().find(|x| !x.live) {
            *slot = r;
        }
    }

    /// The network is gone: every connection ends at once, and whoever
    /// holds one is told.
    pub(super) fn tcp_lost(&mut self) {
        for t in self.socks.iter_mut().filter(|t| !matches!(t.c.state, State::Free | State::Dead)) {
            t.fail(Error::Closed);
        }
    }

    pub(super) fn tcp_tick(&mut self, now: u64) {
        for i in 0..SOCKETS {
            if let Some(r) = self.socks[i].tick(now) {
                self.queue_rst(r);
            }
        }
        for r in self.rsts.iter_mut().filter(|r| r.live) {
            if r.until == 0 {
                r.until = now.saturating_add(RST_MS);
            } else if now >= r.until {
                r.live = false;
            }
        }
    }

    pub(super) fn tcp_in(&mut self, src: Ip, s: &wire::Tcp, now: u64) {
        let h = &s.h;
        let hit = self.socks.iter_mut().find(|t| {
            matches!(t.c.state, State::SynSent | State::Open)
                && t.c.ip == src
                && t.c.rport == h.sport
                && t.c.lport == h.dport
        });
        match hit {
            Some(t) if t.c.state == State::SynSent => t.syn_sent_in(s),
            Some(t) => t.open_in(s, now),
            None => {}
        }
    }

    pub(super) fn tcp_out(&mut self, now: u64, out: &mut [u8]) -> Option<usize> {
        for k in 0..SOCKETS {
            let i = (self.turn + k) % SOCKETS;
            if !self.socks[i].wants() {
                continue;
            }
            let ip = self.socks[i].c.ip;
            let mac = match self.hop(ip, now, out) {
                Hop::Mac(m) => m,
                Hop::Sent(n) => return Some(n),
                Hop::Wait => continue,
            };
            let r = self.route(mac, ip);
            self.turn = (i + 1) % SOCKETS;
            return Some(self.socks[i].segment(&r, now, out));
        }
        None
    }

    pub(super) fn rst_out(&mut self, now: u64, out: &mut [u8]) -> Option<usize> {
        for i in 0..self.rsts.len() {
            let r = self.rsts[i];
            if !r.live {
                continue;
            }
            let mac = match self.hop(r.ip, now, out) {
                Hop::Mac(m) => m,
                Hop::Sent(n) => return Some(n),
                Hop::Wait => continue,
            };
            self.rsts[i].live = false;
            return Some(wire::put_tcp(out, &self.route(mac, r.ip), &r.h, 0));
        }
        None
    }
}
