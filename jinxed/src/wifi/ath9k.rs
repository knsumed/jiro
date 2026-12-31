//! USB adapters with an Atheros AR9271 (802.11n, 2.4 GHz, one antenna), as far
//! as it does not depend on USB: the messages to the program that runs in
//! the adapter, and what they say to it. The program is open source
//! (qca/open-ath9k-htc-firmware); this follows it and Linux' ath9k_htc
//! (htc_hst.c, wmi.c, hif_usb.c, htc_drv_main.c, htc_drv_txrx.c):
//!
//! Copyright (c) 2010-2011 Atheros Communications Inc.
//!
//! Permission to use, copy, modify, and/or distribute this software for any
//! purpose with or without fee is hereby granted, provided that the above
//! copyright notice and this permission notice appear in all copies.
//!
//! THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
//! WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
//! MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
//! ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
//! WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
//! ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
//! OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
//!
//! The adapter has four pipes: commands out and answers in, frames out and
//! frames in. Every message names a service ("HTC"); one of them ("WMI")
//! reads and writes the chip's registers. What has to be done one after the
//! other, with answers to wait for, is an `async fn` (`run`) that the driver
//! polls each time something came or time passed; both only meet in `Bus`.

mod ar9002;
mod ar9003;
mod chip;
mod common;
mod eeprom;
mod eeprom9003;
mod mac;
pub mod pci;
mod tables;
mod tables9002;
mod tables9003;

use super::frame::{self, is_group};
use super::station::Peer;
use super::Mac;
use chip::Chip;
use core::cell::{Cell, RefCell};
use core::future::{poll_fn, Future};
use core::task::Poll;

/// Vendor and product of the adapters made with it.
const IDS: [(u16, u16); 18] = [
    (0x0CF3, 0x9271),
    (0x0CF3, 0x1006),
    (0x0846, 0x9030),
    (0x07B8, 0x9271),
    (0x07D1, 0x3A10),
    (0x13D3, 0x3327),
    (0x13D3, 0x3328),
    (0x13D3, 0x3346),
    (0x13D3, 0x3348),
    (0x13D3, 0x3349),
    (0x13D3, 0x3350),
    (0x04CA, 0x4605),
    (0x040D, 0x3801),
    (0x0CF3, 0xB003),
    (0x0CF3, 0xB002),
    (0x057C, 0x8403),
    (0x0471, 0x209E),
    (0x1EDA, 0x2315),
];

pub fn is_it(vendor: u16, product: u16) -> bool {
    IDS.contains(&(vendor, product))
}

/// The adapter's program goes to `PROGRAM_AT` in parts of `PART`, with the
/// request `LOAD` and the address over 256 as its value; then `START` with
/// where it begins.
pub const PROGRAM_AT: u32 = 0x50_1000;
pub const PROGRAM_START: u32 = 0x90_3000;
pub const PROGRAM_MAX: usize = 128 * 1024;
pub const PART: usize = 4096;
pub const LOAD: u8 = 0x30;
pub const START: u8 = 0x31;

/// One of the adapter's pipes, as a USB controller wants it: its number and
/// direction (2n, or 2n + 1 in), the size of its packets, and how often an
/// interrupt pipe is looked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct End {
    pub dci: u32,
    pub mps: u32,
    pub every: Option<u8>,
}

/// The addresses of the bulk and interrupt endpoints in configuration `desc`,
/// and what they are.
pub(super) fn endpoints(desc: &[u8]) -> impl Iterator<Item = (u8, End)> + '_ {
    let mut d = desc;
    core::iter::from_fn(move || loop {
        let &[len, kind] = d.first_chunk()?;
        let one = d.get(..len as usize).filter(|o| o.len() >= 2)?;
        d = &d[len as usize..];
        if kind != 5 || one.len() < 7 {
            continue;
        }
        let (address, mps) = (one[2], u16::from_le_bytes([one[4], one[5]]) as u32 & 0x7FF);
        let every = match one[3] & 3 {
            2 => None,
            3 => Some(one[6]),
            _ => continue,
        };
        if (8..=1024).contains(&mps) && address & 15 != 0 {
            return Some((address, End { dci: (address as u32 & 15) * 2 + (address as u32 >> 7), mps, every }));
        }
    })
}

/// The part of configuration `desc` that is the first interface of a class
/// that `is` it, without its other settings: Bluetooth may be there too, with
/// pipes of its own.
pub(super) fn interface(desc: &[u8], is: impl Fn([u8; 3]) -> bool) -> Option<&[u8]> {
    let (mut from, mut d) = (None, desc);
    while let Some(len) = d.first().map(|n| *n as usize).filter(|n| *n >= 2 && *n <= d.len()) {
        if d[1] == 4 {
            if from.is_some() {
                break;
            }
            from = d.get(5..8).filter(|c| is([c[0], c[1], c[2]])).map(|_| desc.len() - d.len());
        }
        d = &d[len..];
    }
    Some(&desc[from?..desc.len() - d.len()])
}

/// Its pipes in configuration `desc`: answers in, commands out, frames in,
/// frames out. None if one is not there.
pub fn ends(desc: &[u8]) -> Option<[End; 4]> {
    let find = |address: u8| endpoints(desc).find(|e| e.0 == address).map(|e| e.1);
    Some([find(0x83)?, find(4)?, find(0x82)?, find(1)?])
}

/// The longest message out, and what frames come in: a transfer of `AIR`
/// bytes has several, and the last may go on in the next.
pub const OUT_MAX: usize = 2048;
pub const AIR: usize = 16384;
const MESSAGE_MAX: usize = 4096;

const TAG_OUT: u16 = 0x697E;
const TAG_IN: u16 = 0x4E00;
/// Services: commands, then the queues in the order they are asked for.
const WMI: u16 = 0x100;
const SERVICES: [u16; 9] = [WMI, 0x101, 0x102, 0x103, 0x104, 0x107, 0x108, 0x106, 0x105];
const MANAGEMENT: usize = 4;
const DATA: usize = 5;

/// Commands.
mod cmd {
    pub const VERSION: u16 = 3;
    pub const NO_INTERRUPTS: u16 = 4;
    pub const INTERRUPTS: u16 = 5;
    pub const INIT: u16 = 6;
    pub const DROP_ALL: u16 = 11;
    pub const LISTEN: u16 = 12;
    pub const DEAF: u16 = 13;
    pub const FLUSH: u16 = 14;
    pub const MODE: u16 = 15;
    pub const NODE: u16 = 16;
    pub const NO_NODE: u16 = 17;
    pub const STATION: u16 = 19;
    pub const READ: u16 = 20;
    pub const WRITE: u16 = 21;
    pub const RATES: u16 = 23;
    pub const LIMITS: u16 = 24;
    pub const MODIFY: u16 = 32;
}

/// How long an answer, and a register, may take (ms).
const PATIENCE: u64 = 1000;
const SETTLE: u64 = 100;
/// Frames on their way: after `FORGET` ms without news, one is taken for sent.
const FLYING: usize = 32;
const FORGET: u64 = 3000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Goal {
    channel: u8,
    peer: Option<Peer>,
}

struct Command {
    b: [u8; 512],
    len: usize,
    /// Not given to the driver yet.
    waits: bool,
}

struct Answer {
    b: [u8; 64],
    len: usize,
    here: bool,
}

struct Rest {
    b: [u8; MESSAGE_MAX + 4],
    len: usize,
    need: usize,
}

/// Between the driver, which moves the bytes, and `run`.
pub struct Bus {
    now: Cell<u64>,
    out: RefCell<Command>,
    answer: RefCell<Answer>,
    seq: Cell<u16>,
    rest: RefCell<Rest>,
    /// The writes gathered: how many, and whether they keep some bits.
    regs: RefCell<([u8; 496], usize, bool)>,
    /// The adapter said that its program runs.
    awake: Cell<bool>,
    /// The number of each service.
    ends: Cell<[u8; 9]>,
    flying: RefCell<[u64; FLYING]>,
    want: Cell<Option<Goal>>,
    have: Cell<Option<Goal>>,
    /// The channel it listens on: 0 while the chip is reset.
    on: Cell<u8>,
    mac: Cell<Mac>,
    fault: Cell<Option<&'static str>>,
    /// The chip asked to be reset.
    broken: Cell<bool>,
    /// For who has to find out what is wrong: the last trouble, the last
    /// command, the chip's own number, the program's version and last words.
    pub note: Cell<&'static str>,
    pub last: Cell<u16>,
    pub chip: Cell<u32>,
    pub version: Cell<(u16, u16)>,
    pub words: Cell<[u32; 3]>,
}

fn be16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Lets the driver go on, once.
async fn rest() {
    let mut done = false;
    poll_fn(|_| if core::mem::replace(&mut done, true) { Poll::Ready(()) } else { Poll::Pending }).await
}

/// Two bytes after a header of 26 keep the rest on multiples of four: they
/// go. None: it is no frame.
fn unpad(m: &mut [u8]) -> Option<&mut [u8]> {
    if m.len() < 2 || m[0] & 0x8C != 0x88 {
        return Some(m);
    }
    let head = 26 + if m[1] & 0x80 != 0 { 4 } else { 0 };
    if m.len() < head + 2 {
        return None;
    }
    m.copy_within(..head, 2);
    Some(&mut m[2..])
}

/// How loud a frame was, in dBm: the chips say how far over the noise.
fn loud(rssi: i8) -> i8 {
    if rssi == -128 { -95 } else { (rssi as i32 - 95).clamp(-100, -1) as i8 }
}

impl Bus {
    pub const fn new() -> Bus {
        Bus {
            now: Cell::new(0),
            out: RefCell::new(Command { b: [0; 512], len: 0, waits: false }),
            answer: RefCell::new(Answer { b: [0; 64], len: 0, here: false }),
            seq: Cell::new(0),
            rest: RefCell::new(Rest { b: [0; MESSAGE_MAX + 4], len: 0, need: 0 }),
            regs: RefCell::new(([0; 496], 0, false)),
            awake: Cell::new(false),
            ends: Cell::new([0; 9]),
            flying: RefCell::new([0; FLYING]),
            want: Cell::new(None),
            have: Cell::new(None),
            on: Cell::new(0),
            mac: Cell::new([0; 6]),
            fault: Cell::new(None),
            broken: Cell::new(false),
            note: Cell::new(""),
            last: Cell::new(0),
            chip: Cell::new(0),
            version: Cell::new((0, 0)),
            words: Cell::new([0; 3]),
        }
    }

    // What the driver calls.

    pub fn set_now(&self, now: u64) {
        self.now.set(now);
    }

    /// Why it stopped for good.
    pub fn fault(&self) -> Option<&'static str> {
        self.fault.get()
    }

    /// Its address, once the radio works.
    pub fn mac(&self) -> Option<Mac> {
        (self.mac.get() != [0; 6]).then(|| self.mac.get())
    }

    pub fn tune(&self, channel: u8, peer: Option<Peer>) {
        self.want.set(Some(Goal { channel, peer }));
    }

    pub fn ready(&self) -> bool {
        self.want.get().is_some() && self.want.get() == self.have.get()
    }

    /// Whether `run` waits for an answer, that should come at once.
    pub fn waits(&self) -> bool {
        self.last.get() != 0 && !self.answer.borrow().here && self.fault().is_none()
    }

    /// The command to give the adapter now.
    pub fn take(&self, to: &mut [u8]) -> Option<usize> {
        let mut c = self.out.borrow_mut();
        if !core::mem::take(&mut c.waits) {
            return None;
        }
        to.get_mut(..c.len)?.copy_from_slice(&c.b[..c.len]);
        Some(c.len)
    }

    /// Something from the pipe of the answers.
    pub fn told(&self, m: &[u8]) {
        let Some((head, body)) = m.split_at_checked(8) else { return };
        if head[0] == 0x99 {
            self.words.set(core::array::from_fn(|i| be32(m, 4 * i).unwrap_or(0)));
            return self.fail("its program stopped");
        }
        let cut = if head[1] & 2 != 0 { head[4] as usize } else { 0 };
        let Some(len) = body.len().checked_sub(cut) else { return };
        if head[0] == 0 {
            // A pattern of the watchdog may come first.
            let at = if head[..4] == [0, 0xC6, 0, 0] { 4 } else { 0 };
            return self.told_first(body.get(at..).unwrap_or(&[]));
        }
        let Some((id, seq)) = be16(body, 0).zip(be16(body, 2)) else { return };
        if head[0] != self.ends.get()[0] || len < 4 {
            return;
        }
        match id {
            0x1003 => self.broken.set(true),
            0x1007 => {
                let n = (body.get(4).copied().unwrap_or(0) as usize).min(12);
                let mut flying = self.flying.borrow_mut();
                for s in body[5.min(len)..len].chunks_exact(3).take(n) {
                    if let Some(f) = flying.get_mut(s[0] as usize) {
                        *f = 0;
                    }
                }
            }
            _ if id < 0x1000 && seq == self.seq.get() => self.answered(&body[4..len]),
            _ => {}
        }
    }

    /// From the adapter's "service 0", which knows the others.
    fn told_first(&self, m: &[u8]) {
        match be16(m, 0) {
            Some(1) => self.awake.set(true),
            Some(3) if m.len() >= 8 => {
                let mut ends = self.ends.get();
                if let Some(i) = SERVICES.iter().position(|&s| Some(s) == be16(m, 2)) {
                    ends[i] = if m[4] == 0 { m[5] } else { 0 };
                    self.ends.set(ends);
                    self.answered(&[]);
                }
            }
            Some(6) => self.answered(&[]),
            _ => {}
        }
    }

    fn answered(&self, m: &[u8]) {
        let mut a = self.answer.borrow_mut();
        a.len = m.len().min(a.b.len());
        let n = a.len;
        a.b[..n].copy_from_slice(&m[..n]);
        a.here = true;
    }

    /// Bytes from the pipe of the frames: `f` gets each frame, without its
    /// checksum, how loud it was in dBm, and the channel.
    pub fn heard(&self, mut b: &[u8], mut f: impl FnMut(&mut [u8], i8, u8)) {
        let full = b.len() == AIR;
        let mut r = self.rest.borrow_mut();
        let r = &mut *r;
        while !b.is_empty() {
            if r.need == 0 {
                let Some((h, more)) = b.split_at_checked(4) else { return };
                let len = u16::from_le_bytes([h[0], h[1]]) as usize;
                if u16::from_le_bytes([h[2], h[3]]) != TAG_IN || len > MESSAGE_MAX {
                    return;
                }
                (r.len, r.need) = (0, len.next_multiple_of(4));
                b = more;
            }
            let n = b.len().min(r.need - r.len);
            r.b[r.len..r.len + n].copy_from_slice(&b[..n]);
            r.len += n;
            b = &b[n..];
            if r.len < r.need {
                break;
            }
            let n = core::mem::take(&mut r.need);
            self.one(&mut r.b[..n], &mut f);
        }
        if !full {
            r.need = 0;
        }
    }

    fn one(&self, m: &mut [u8], f: &mut impl FnMut(&mut [u8], i8, u8)) {
        let on = self.on.get();
        if m.len() < 8 || on == 0 {
            return;
        }
        let (len, cut) = (u16::from_be_bytes([m[2], m[3]]) as usize, if m[1] & 2 != 0 { m[4] as usize } else { 0 });
        let Some(m) = len.checked_sub(cut).and_then(|n| m.get_mut(8..8 + n)) else { return };
        // What the chip says of the frame, then the frame and its checksum.
        if m.len() < 40 + 28 || u16::from_be_bytes([m[8], m[9]]) as usize != m.len() - 40 {
            return;
        }
        let (bad, rssi) = (m[10] & 7 != 0, m[12] as i8);
        let end = m.len() - 4;
        if let Some(m) = unpad(&mut m[40..end]).filter(|_| !bad) {
            f(m, loud(rssi), on);
        }
    }

    /// Where a frame can go: the chip listens there, with that access point,
    /// though it may not know yet that this one took us.
    fn there(&self) -> Option<Goal> {
        let place = |g: Goal| (g.channel, g.peer.map(|p| p.bssid));
        self.want.get().filter(|&g| self.have.get().map(place) == Some(place(g)))
    }

    pub fn has_room(&self) -> bool {
        self.there().is_some() && self.flying.borrow().iter().any(|&t| t == 0 || self.now.get() > t + FORGET)
    }

    /// What to send to the pipe of the frames for `f`. None: no room.
    pub fn wrap(&self, f: &[u8], data: bool, to: &mut [u8]) -> Option<usize> {
        let goal = self.there()?;
        let now = self.now.get();
        let mut flying = self.flying.borrow_mut();
        let slot = flying.iter().position(|&t| t == 0 || now > t + FORGET)?;
        let qos = *f.first()? == frame::QOS_DATA;
        let head = if qos { 26 } else { 24 };
        let (head, body) = f.split_at_checked(head)?;
        // Service, then who sends to whom; no key: the frame is sealed.
        let node = goal.peer.is_some_and(|p| f[4..10] == p.bssid && !is_group(&p.bssid)) as u8;
        let tid = if qos { head[24] & 7 } else { 0 };
        let (end, info): (u8, &[u8]) = if data {
            (self.ends.get()[DATA], &[2, node, 0, tid, 0, 0, 0, 0, 0, 0xFF, slot as u8, 0])
        } else {
            (self.ends.get()[MANAGEMENT], &[node, 0, 0, 0, 0, 0xFF, slot as u8, 0])
        };
        let pad = head.len().next_multiple_of(4) - head.len();
        let inner = info.len() + head.len() + pad + body.len();
        let len = 8 + inner;
        let whole = 4 + len.next_multiple_of(4);
        let to = to.get_mut(..whole).filter(|_| whole <= OUT_MAX)?;
        to.fill(0);
        to[..2].copy_from_slice(&(len as u16).to_le_bytes());
        to[2..4].copy_from_slice(&TAG_OUT.to_le_bytes());
        to[4] = end;
        to[6..8].copy_from_slice(&(inner as u16).to_be_bytes());
        let mut at = 12;
        for part in [info, head, &[0; 2][..pad], body] {
            to[at..at + part.len()].copy_from_slice(part);
            at += part.len();
        }
        flying[slot] = now.max(1);
        Some(whole)
    }

    // What `run` calls. After a fault nothing is sent any more, and reads
    // give 0: only `good` has to be looked at, before what was read counts.

    fn now(&self) -> u64 {
        self.now.get()
    }

    fn good(&self) -> bool {
        self.fault.get().is_none()
    }

    fn fail(&self, why: &'static str) {
        if self.good() {
            self.fault.set(Some(why));
        }
    }

    /// Sends a message to a service of the adapter's and waits for its answer.
    async fn ask(&self, end: u8, id: u16, body: &[u8]) {
        if !self.good() {
            return;
        }
        {
            let mut c = self.out.borrow_mut();
            let wmi = end != 0;
            let seq = self.seq.get().wrapping_add(wmi as u16);
            self.seq.set(seq);
            let len = body.len() + if wmi { 4 } else { 2 };
            c.b[..8].copy_from_slice(&[end, 0, (len >> 8) as u8, len as u8, 0, 0, 0, 0]);
            c.b[8..10].copy_from_slice(&id.to_be_bytes());
            c.b[10..12].copy_from_slice(&seq.to_be_bytes());
            c.b[8 + len - body.len()..8 + len].copy_from_slice(body);
            (c.len, c.waits) = (8 + len, true);
        }
        let mut a = self.answer.borrow_mut();
        (a.len, a.here) = (0, false);
        drop(a);
        self.last.set(id);
        let until = self.now() + PATIENCE;
        while !self.answer.borrow().here {
            if !self.good() {
                return;
            }
            if self.now() > until {
                return self.fail("it does not answer");
            }
            rest().await;
        }
    }

    async fn command(&self, id: u16, body: &[u8]) {
        self.flush().await;
        self.ask(self.ends.get()[0], id, body).await;
    }

    async fn flush(&self) {
        let (mut b, n, some) = {
            let mut r = self.regs.borrow_mut();
            (r.0, core::mem::take(&mut r.1), r.2)
        };
        if n > 0 {
            self.ask(self.ends.get()[0], if some { cmd::MODIFY } else { cmd::WRITE }, &mut b[..n]).await;
        }
    }

    async fn put(&self, parts: &[u32]) {
        let some = parts.len() == 3;
        let (n, before) = {
            let r = self.regs.borrow();
            (r.1, r.2)
        };
        // The adapter takes 62 whole registers at once, or 15 in part.
        if n > 0 && (before != some || n + 4 * parts.len() > if some { 180 } else { 496 }) {
            self.flush().await;
        }
        let mut r = self.regs.borrow_mut();
        r.2 = some;
        for p in parts {
            let at = r.1;
            r.0[at..at + 4].copy_from_slice(&p.to_be_bytes());
            r.1 += 4;
        }
    }

    async fn write(&self, reg: u32, v: u32) {
        self.put(&[reg, v]).await
    }

    async fn modify(&self, reg: u32, set: u32, clear: u32) {
        self.put(&[reg, set, clear]).await
    }

    async fn set(&self, reg: u32, bits: u32) {
        self.modify(reg, bits, 0).await
    }

    async fn clear(&self, reg: u32, bits: u32) {
        self.modify(reg, 0, bits).await
    }

    /// Puts `v` where the bits of `mask` are.
    async fn field(&self, reg: u32, mask: u32, v: u32) {
        self.modify(reg, v << mask.trailing_zeros() & mask, mask).await
    }

    /// Up to 8 registers.
    async fn read_all(&self, regs: &[u32]) -> [u32; 8] {
        let mut b = [0; 32];
        let n = regs.len().min(8);
        for (b, r) in b.chunks_mut(4).zip(regs) {
            b.copy_from_slice(&r.to_be_bytes());
        }
        self.command(cmd::READ, &b[..4 * n]).await;
        if !self.good() {
            return [0; 8];
        }
        let a = self.answer.borrow();
        if a.len < 4 * n {
            self.fail("its answers are too short");
        }
        core::array::from_fn(|i| be32(&a.b[..a.len], 4 * i).unwrap_or(0))
    }

    async fn read(&self, reg: u32) -> u32 {
        self.read_all(&[reg]).await[0]
    }

    /// Whether the bits of `mask` become `v` soon.
    async fn until(&self, reg: u32, mask: u32, v: u32) -> bool {
        let end = self.now() + SETTLE;
        loop {
            if self.read(reg).await & mask == v && self.good() {
                return true;
            }
            if self.now() > end || !self.good() {
                return false;
            }
            rest().await;
        }
    }

    /// Two ticks: one at least passes.
    async fn pause(&self) {
        let start = self.now();
        while self.now() < start + 2 {
            rest().await;
        }
    }
}

/// The adapter's life, from its program's start on: it ends with a fault.
pub fn run(b: &Bus) -> impl Future<Output = ()> + '_ {
    async move {
        if let Some(chip) = start(b).await {
            work(b, chip).await;
        }
    }
}

async fn start(b: &Bus) -> Option<Chip> {
    let until = b.now() + PATIENCE;
    while !b.awake.get() {
        if b.now() > until {
            b.fail("its program does not start");
            return None;
        }
        rest().await;
    }
    for (i, s) in SERVICES.into_iter().enumerate() {
        // Pipes of the adapter's, for what it hears and what it says.
        let (to, from) = if s == WMI { (4, 3) } else { (1, 2) };
        b.ask(0, 2, &[(s >> 8) as u8, s as u8, 0, 0, from, to, 0, 0]).await;
        if b.good() && b.ends.get()[i] == 0 {
            b.fail("it refuses a service");
        }
    }
    b.ask(0, 5, &[1, 33]).await;
    // This one has no answer: the first command shows whether it came.
    let mut c = b.out.borrow_mut();
    c.b[..10].copy_from_slice(&[0, 0, 0, 2, 0, 0, 0, 0, 0, 4]);
    (c.len, c.waits) = (10, b.good());
    drop(c);
    while b.good() && b.out.borrow().waits {
        rest().await;
    }
    b.command(cmd::VERSION, &[]).await;
    let v = {
        let a = b.answer.borrow();
        (be16(&a.b, 0).unwrap_or(0), be16(&a.b, 2).unwrap_or(0))
    };
    b.version.set(v);
    if b.good() && (v.0 != 1 || v.1 < 4) {
        b.fail("its program is too old (1.4 is needed)");
    }
    let mut chip = Chip::new(b).await?;
    let mac = chip.eeprom.mac();
    if is_group(&mac) || mac == [0; 6] {
        b.fail("its address is not one");
        return None;
    }
    b.command(cmd::FLUSH, &[]).await;
    if !chip.reset(b, 1, &mac, true).await {
        b.fail(if b.note.get().is_empty() { "the chip cannot be reset" } else { b.note.get() });
        return None;
    }
    b.command(cmd::MODE, &[0, 1]).await;
    b.command(cmd::INIT, &[]).await;
    b.command(cmd::LISTEN, &[]).await;
    chip.listen(b, true).await;
    b.command(cmd::LIMITS, &[0, 0, 0xFF, 0xFF, 0xFF, 0, chip.eeprom.chains().1, 0]).await;
    // A station, and itself as the first node.
    let mut s = [0; 12];
    s[1] = 1;
    s[2..8].copy_from_slice(&mac);
    s[9..11].copy_from_slice(&2304u16.to_be_bytes());
    b.command(cmd::STATION, &s).await;
    b.command(cmd::NODE, &node(&mac, &[0; 6], 0)).await;
    b.flush().await;
    b.good().then(|| {
        b.mac.set(mac);
        chip
    })
}

/// The station itself (0), or its access point (1).
fn node(mac: &Mac, bssid: &Mac, index: u8) -> [u8; 22] {
    let mut n = [0; 22];
    n[..6].copy_from_slice(mac);
    n[6..12].copy_from_slice(bssid);
    n[12] = index;
    n[14] = (index == 0) as u8;
    n[19..21].copy_from_slice(&[0xFF, 0xFF]);
    n
}

async fn work(b: &Bus, mut chip: Chip) {
    let mac = b.mac.get();
    let mut failures = 0;
    while b.good() {
        let have = b.have.get();
        let broken = b.broken.take();
        let Some(goal) = b.want.get() else {
            rest().await;
            continue;
        };
        if have == Some(goal) && !broken {
            if goal.peer.is_some() {
                chip.care(b).await;
                b.flush().await;
            }
            rest().await;
            continue;
        }
        let known = have.and_then(|h| h.peer);
        let new = goal.peer.filter(|p| broken || known.map(|k| (k.bssid, k.short_slot)) != Some((p.bssid, p.short_slot)));
        let slot = goal.peer.is_none_or(|p| p.short_slot);
        if new.is_some() || broken || have.map(|h| h.channel) != Some(goal.channel) {
            b.have.set(None);
            b.on.set(0);
            b.command(cmd::NO_INTERRUPTS, &[]).await;
            b.command(cmd::DROP_ALL, &[]).await;
            b.command(cmd::DEAF, &[]).await;
            b.flying.borrow_mut().fill(0);
            // Quickly to look around, with everything calibrated to stay.
            let fast = new.is_none() && !broken && have.is_some();
            if !(fast && chip.change(b, goal.channel).await) && !chip.reset(b, goal.channel, &mac, slot).await {
                failures += 1;
                if failures == 3 {
                    b.fail(if b.note.get().is_empty() { "the chip cannot be reset" } else { b.note.get() });
                }
                b.broken.set(true);
                continue;
            }
            failures = 0;
            b.command(cmd::LISTEN, &[]).await;
            chip.listen(b, goal.peer.is_none()).await;
            b.command(cmd::MODE, &[0, 1]).await;
            b.command(cmd::INTERRUPTS, &[]).await;
            b.on.set(goal.channel);
        }
        if let Some(p) = goal.peer {
            let i = p.bssid;
            b.write(0x8008, u32::from_le_bytes([i[0], i[1], i[2], i[3]])).await;
            b.write(0x800C, u16::from_le_bytes([i[4], i[5]]) as u32 | (p.aid as u32 & 0x3FFF) << 16).await;
            if known.map(|k| k.bssid) != Some(p.bssid) {
                if known.is_some() {
                    b.command(cmd::NO_NODE, &[1]).await;
                }
                b.command(cmd::NODE, &node(&p.bssid, &p.bssid, 1)).await;
            }
            b.command(cmd::RATES, &rates(&p)).await;
        } else if known.is_some() {
            b.command(cmd::NO_NODE, &[1]).await;
        }
        b.flush().await;
        if b.good() {
            b.have.set(Some(goal));
        }
    }
}

/// The rates the adapter may choose from: without 802.11n, and with it (MCS
/// 0 to 7).
fn rates(p: &Peer) -> [u8; 72] {
    let mut r = [0; 72];
    r[..2].copy_from_slice(&[1, 1]);
    let n = p.rates.len as usize;
    r[8] = p.rates.len;
    r[9..9 + n].iter_mut().zip(&p.rates.r).for_each(|(to, r)| *to = r & 0x7F);
    r[9..9 + n].sort_unstable();
    if p.ht {
        r[7] = 8;
        r[39] = 8;
        for i in 0..8 {
            r[40 + i] = i as u8;
        }
    }
    r
}

#[cfg(test)]
mod tests;
