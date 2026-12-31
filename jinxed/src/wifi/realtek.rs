//! Realtek's Wi-Fi chips, on USB and on PCI Express, as far as it does not
//! depend on the bus: what all of them share. `n` has those of 802.11n, `ac`
//! those of 802.11ac.
//!
//! A chip is started and tuned by hundreds of registers written one after the
//! other: that is an `async fn` (`run`), which the driver polls. What it
//! wants of the hardware, a register or a part of its program's file, it asks
//! for with an `Op`; the driver does it and says `done`. Frames go past it:
//! `wrap` puts the chip's descriptor before one, `heard` takes those that
//! came out of a transfer. All of them only meet in `Bus`.

pub mod ac;
mod n;
pub mod pci;
#[cfg(test)]
mod tests;

use super::ath9k::{endpoints, End};
use super::frame::is_group;
use super::station::Peer;
use super::Mac;
use core::cell::{Cell, RefCell};
use core::fmt::Write;
use core::future::{poll_fn, Future};
use core::task::Poll;

/// The chips, by what tells their programming apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    R92c,
    R88e,
    R88f,
    R92e,
    R12a,
    R21a,
    R21c,
    R22b,
    R22c,
}

impl Model {
    /// The network card's name.
    pub fn name(self) -> &'static str {
        match self {
            Model::R92c => "rtl8192cu (wi-fi)",
            Model::R88e => "rtl8188eu (wi-fi)",
            Model::R88f => "rtl8188fu (wi-fi)",
            Model::R92e => "rtl8192eu (wi-fi)",
            Model::R12a => "rtl8812a (wi-fi)",
            Model::R21a => "rtl8821a (wi-fi)",
            Model::R21c => "rtl8821c (wi-fi)",
            Model::R22b => "rtl8822b (wi-fi)",
            Model::R22c => "rtl8822c (wi-fi)",
        }
    }

    /// Of 802.11ac, but its program is started as in those before.
    fn is_first(self) -> bool {
        matches!(self, Model::R12a | Model::R21a)
    }

    fn is_ac(self) -> bool {
        !matches!(self, Model::R92c | Model::R88e | Model::R88f | Model::R92e)
    }
}

/// Vendor and product of the USB adapters made with each, from OpenBSD's
/// if_urtwn.c and Linux' rtw88.
const IDS: &[(Model, &[(u16, u16)])] = &[
    // RTL8188CUS, RTL8188RU, RTL8191CU, RTL8192CU.
    (Model::R92c, &[
        (0x04BB, 0x094C), (0x04BB, 0x0950), (0x04F2, 0xAFF7), (0x04F2, 0xAFF8), (0x04F2, 0xAFF9), (0x04F2, 0xAFFA), (0x04F2, 0xAFFB), (0x04F2, 0xAFFC),
        (0x050D, 0x1004), (0x050D, 0x1102), (0x050D, 0x11F2), (0x050D, 0x2102), (0x050D, 0x2103), (0x050D, 0x21F2), (0x0586, 0x341F), (0x06F8, 0xE033),
        (0x06F8, 0xE035), (0x07AA, 0x0056), (0x07B8, 0x8178), (0x07B8, 0x8188), (0x07B8, 0x8189), (0x0846, 0x9021), (0x0846, 0x9041), (0x0846, 0x9043),
        (0x0846, 0xF001), (0x0B05, 0x17AB), (0x0B05, 0x17BA), (0x0B05, 0x17C0), (0x0BDA, 0x018A), (0x0BDA, 0x317F), (0x0BDA, 0x5088), (0x0BDA, 0x8170),
        (0x0BDA, 0x8176), (0x0BDA, 0x8177), (0x0BDA, 0x8178), (0x0BDA, 0x817A), (0x0BDA, 0x817B), (0x0BDA, 0x817C), (0x0BDA, 0x817D), (0x0BDA, 0x817E),
        (0x0BDA, 0x817F), (0x0BDA, 0x8186), (0x0BDA, 0x818A), (0x0BDA, 0x8191), (0x0BDA, 0x819A), (0x0BDA, 0x8754), (0x0DF6, 0x0052), (0x0DF6, 0x005C),
        (0x0DF6, 0x0061), (0x0DF6, 0x0070), (0x0DF6, 0x0077), (0x0E66, 0x0019), (0x0E66, 0x0020), (0x0EB0, 0x9071), (0x103C, 0x1629), (0x13D3, 0x3357),
        (0x13D3, 0x3358), (0x13D3, 0x3359), (0x2001, 0x3307), (0x2001, 0x3308), (0x2001, 0x3309), (0x2001, 0x330A), (0x2001, 0x330B), (0x2001, 0x330D),
        (0x2019, 0x1201), (0x2019, 0x4902), (0x2019, 0xAB2A), (0x2019, 0xAB2B), (0x2019, 0xAB2E), (0x2019, 0xED17), (0x20F4, 0x624D), (0x20F4, 0x648B),
        (0x2357, 0x0100), (0x4855, 0x0090), (0x4855, 0x0091), (0x4856, 0x0091), (0x7392, 0x7811), (0x7392, 0x7822), (0x9846, 0x9041), (0xCDAB, 0x8010),
    ]),
    // RTL8188EUS, RTL8188ETV.
    (Model::R88e, &[
        (0x056E, 0x4008), (0x07B8, 0x8179), (0x0B05, 0x18F0), (0x0BDA, 0x0179), (0x0BDA, 0x8179), (0x2001, 0x330F), (0x2001, 0x3310), (0x2001, 0x331B),
        (0x2357, 0x010C), (0x2C4E, 0x0102), (0x7392, 0xB811),
    ]),
    // RTL8188FTV.
    (Model::R88f, &[
        (0x0BDA, 0xF179),
    ]),
    // RTL8192EU.
    (Model::R92e, &[
        (0x0BDA, 0x818B), (0x0BDA, 0x818C), (0x2001, 0x3319), (0x2357, 0x0107), (0x2357, 0x0108), (0x2357, 0x0109),
    ]),
    // RTL8812AU.
    (Model::R12a, &[
        (0x0409, 0x0408), (0x0411, 0x025D), (0x04BB, 0x0952), (0x050D, 0x1106), (0x050D, 0x1109), (0x0586, 0x3426), (0x0789, 0x016E), (0x07B8, 0x8812),
        (0x0846, 0x9051), (0x0B05, 0x17D2), (0x0BDA, 0x8812), (0x0BDA, 0x881A), (0x0BDA, 0x881B), (0x0BDA, 0x881C), (0x0DF6, 0x0074), (0x0E66, 0x0022),
        (0x1058, 0x0632), (0x13B1, 0x003F), (0x148F, 0x9097), (0x1740, 0x0100), (0x2001, 0x330E), (0x2001, 0x3313), (0x2001, 0x3315), (0x2001, 0x3316),
        (0x2019, 0xAB30), (0x20F4, 0x805B), (0x2357, 0x0101), (0x2357, 0x0103), (0x2357, 0x010D), (0x2357, 0x010E), (0x2357, 0x010F), (0x2357, 0x0122),
        (0x2604, 0x0012), (0x7392, 0xA822),
    ]),
    // RTL8811AU, RTL8821AU.
    (Model::R21a, &[
        (0x0411, 0x0242), (0x0411, 0x029B), (0x04BB, 0x0953), (0x056E, 0x4007), (0x056E, 0x400E), (0x056E, 0x400F), (0x0846, 0x9052), (0x0BDA, 0x0811),
        (0x0BDA, 0x0820), (0x0BDA, 0x0821), (0x0BDA, 0x0823), (0x0BDA, 0x8822), (0x0BDA, 0xA811), (0x0E66, 0x0023), (0x2001, 0x3314), (0x2001, 0x3318),
        (0x2019, 0xAB32), (0x20F4, 0x804B), (0x2357, 0x011E), (0x2357, 0x011F), (0x2357, 0x0120), (0x3823, 0x6249), (0x7392, 0xA811), (0x7392, 0xA812),
        (0x7392, 0xA813), (0x7392, 0xB611),
    ]),
    // RTL8811CU, RTL8821CU.
    (Model::R21c, &[
        (0x0BDA, 0x2006), (0x0BDA, 0x8731), (0x0BDA, 0x8811), (0x0BDA, 0xB820), (0x0BDA, 0xB82B), (0x0BDA, 0xC80C), (0x0BDA, 0xC811), (0x0BDA, 0xC820),
        (0x0BDA, 0xC821), (0x0BDA, 0xC82A), (0x0BDA, 0xC82B), (0x2001, 0x331D), (0x2C4E, 0x0105), (0x7392, 0xC811), (0x7392, 0xD811),
    ]),
    // RTL8812BU, RTL8822BU.
    (Model::R22b, &[
        (0x0411, 0x03D0), (0x0411, 0x03D1), (0x04CA, 0x8602), (0x056E, 0x4011), (0x0846, 0x9055), (0x0B05, 0x1841), (0x0B05, 0x184C), (0x0B05, 0x1870),
        (0x0B05, 0x1874), (0x0B05, 0x19AA), (0x0BDA, 0x2102), (0x0BDA, 0xB812), (0x0BDA, 0xB81A), (0x0BDA, 0xB82C), (0x0E66, 0x0025), (0x13B1, 0x0043),
        (0x13B1, 0x0045), (0x2001, 0x331C), (0x2001, 0x331E), (0x2001, 0x331F), (0x2001, 0x3322), (0x20F4, 0x805A), (0x20F4, 0x808A), (0x2357, 0x0115),
        (0x2357, 0x0116), (0x2357, 0x0117), (0x2357, 0x012D), (0x2357, 0x012E), (0x2357, 0x0138), (0x2C4E, 0x0107), (0x2C4E, 0x010A), (0x7392, 0xB822),
        (0x7392, 0xC822), (0x7392, 0xD822), (0x7392, 0xE822), (0x7392, 0xF822),
    ]),
    // RTL8812CU, RTL8822CU.
    (Model::R22c, &[
        (0x0BDA, 0xC812), (0x0BDA, 0xC82C), (0x0BDA, 0xC82E), (0x0BDA, 0xD820), (0x0BDA, 0xD82B), (0x2001, 0x3329),
    ]),
];

pub fn usb(vendor: u16, product: u16) -> Option<Model> {
    IDS.iter().find(|(_, ids)| ids.contains(&(vendor, product))).map(|i| i.0)
}

/// A USB adapter's pipes in configuration `desc`: frames in, then frames out,
/// by the importance the chip gives them. None if one kind is not there.
pub fn ends(desc: &[u8]) -> Option<(End, [Option<End>; 3])> {
    let (mut into, mut out, mut n) = (None, [None; 3], 0);
    for (address, e) in endpoints(desc).filter(|(_, e)| e.every.is_none()) {
        if address & 0x80 != 0 {
            into = into.or(Some(e));
        } else if n < 3 {
            out[n] = Some(e);
            n += 1;
        }
    }
    into.filter(|_| n > 0).map(|i| (i, out))
}

/// How the chip is plugged in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wires {
    /// With so many pipes for frames out, whose packets have so many bytes.
    Usb { outs: u8, mps: u16 },
    Pci,
}

/// What `run` asks the driver for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    /// So many bytes (1, 2 or 4) of a register.
    Read(u16, u8),
    /// The bytes given to these registers.
    Write(u16, usize),
    /// `CHUNK` bytes at most from there on in this file; none at its
    /// end.
    File(&'static str, u32),
    /// The bytes given to the first pipe, or on PCI Express to the queue of
    /// beacons; done when they are out.
    Bulk(usize),
    /// So many microseconds, 1000 at most.
    Wait(u32),
    /// Only on PCI Express: the chip forgot where its rings are, or never
    /// knew; tell it, and begin at their start.
    Rings,
}

/// The most that goes with an `Op`, and that one register write has.
pub const CHUNK: usize = 2048;
pub const WRITE_MAX: usize = 254;
/// A frame out, with what is before it, and a transfer in.
pub const OUT_MAX: usize = 2048;
pub const AIR: usize = 16384;
const FRAME_MAX: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Turn {
    Idle,
    /// Not given to the driver yet, given, done, or refused.
    Asked,
    Given,
    Done,
    Failed,
}

struct Io {
    op: Op,
    turn: Turn,
    b: [u8; CHUNK],
    len: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Goal {
    channel: u8,
    peer: Option<Peer>,
}

/// Between the driver, which moves the bytes, and `run`.
pub struct Bus {
    pub model: Model,
    wires: Wires,
    now: Cell<u64>,
    io: RefCell<Io>,
    want: Cell<Option<Goal>>,
    have: Cell<Option<Goal>>,
    /// The channel it listens on: 0 while it changes.
    on: Cell<u8>,
    mac: Cell<Mac>,
    fault: Cell<Option<&'static str>>,
    lacks: Cell<Option<&'static str>>,
    /// What it does since when, for the log; which chip it is; what it read
    /// last. For who has to find out what is wrong.
    step: Cell<&'static str>,
    pub chip: Cell<u32>,
    pub last: Cell<(u16, u32)>,
    pace: RefCell<Pace>,
    /// How loud the access point is, 0 to 100, and the gain's bits.
    loud: Cell<Option<u8>>,
    high_power: Cell<bool>,
}

/// Lets the driver go on, once.
pub(super) async fn rest() {
    let mut done = false;
    poll_fn(|_| if core::mem::replace(&mut done, true) { Poll::Ready(()) } else { Poll::Pending }).await
}

pub(super) fn le32(b: &[u8], word: usize) -> u32 {
    b.get(4 * word..4 * word + 4).map_or(0, |w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
}

/// The rates as the chips number them: 1, 2, 5.5 and 11 Mbit/s, then 6 to 54,
/// then MCS 0 to 7 of 802.11n; here in units of 500 kbit/s.
const RATES: [u8; 12] = [2, 4, 11, 22, 12, 18, 24, 36, 48, 72, 96, 108];
pub(super) const MCS0: u8 = 12;

/// Which of them the access point takes, a bit each.
pub(super) fn rate_bits(p: &Peer) -> u32 {
    let own = &p.rates.r[..(p.rates.len as usize).min(p.rates.r.len())];
    let bits = RATES.iter().enumerate().filter(|(_, r)| own.iter().any(|o| o & 0x7F == **r)).fold(0, |b, (i, _)| b | 1 << i);
    // An access point that lists none that is known takes 1 Mbit/s.
    let bits = if bits == 0 { 1 } else { bits };
    if p.ht { bits | 0xFF << MCS0 } else { bits }
}

/// The rate for data, where the chip's program does not choose it: up while
/// frames arrive at once, down when many are sent again (after "AMRR",
/// M. Lacage and others, 2004).
pub(super) struct Pace {
    ladder: [u8; 14],
    n: usize,
    at: usize,
    sent: u32,
    again: u32,
    /// Good turns in a row, and how many it takes for the next rate.
    good: u32,
    need: u32,
    /// The last change was up.
    tried: bool,
}

impl Pace {
    pub(super) const NEW: Pace = Pace { ladder: [0; 14], n: 1, at: 0, sent: 0, again: 0, good: 0, need: 1, tried: false };

    pub(super) fn start(&mut self, bits: u32) {
        *self = Pace { n: 0, ..Pace::NEW };
        // By speed: 6 and 9 Mbit/s are no better than 5.5 and 11.
        for r in [0, 1, 2, 3, 6, 7, 8, 9, 10, 11, MCS0 + 6, MCS0 + 7] {
            if bits & 1 << r != 0 {
                self.ladder[self.n] = r;
                self.n += 1;
            }
        }
        if self.n == 0 {
            (self.ladder[0], self.n) = (bits.trailing_zeros().min(11) as u8, 1);
        }
        // From the middle: 11 or 12 Mbit/s mostly.
        self.at = self.n.saturating_sub(1).min(4);
    }

    pub(super) fn rate(&self) -> u8 {
        self.ladder[self.at]
    }

    /// A frame is out: `again` if it was sent more than once.
    fn told(&mut self, again: bool) {
        self.count(1, again as u32);
    }

    /// So many were sent since, and so many of them again.
    pub(super) fn count(&mut self, sent: u32, again: u32) {
        self.sent += sent;
        self.again += again;
        if self.sent < 20 {
            return;
        }
        if self.again * 10 < self.sent {
            self.good += 1;
            if self.good >= self.need && self.at + 1 < self.n {
                (self.at, self.good, self.tried) = (self.at + 1, 0, true);
            } else {
                self.tried = false;
            }
        } else if self.again * 3 > self.sent {
            self.need = if self.tried { (self.need * 2).min(16) } else { 1 };
            (self.at, self.good, self.tried) = (self.at.saturating_sub(1), 0, false);
        }
        (self.sent, self.again) = (0, 0);
    }
}

impl Bus {
    pub const fn new(model: Model, wires: Wires) -> Bus {
        Bus {
            model,
            wires,
            now: Cell::new(0),
            io: RefCell::new(Io { op: Op::Wait(0), turn: Turn::Idle, b: [0; CHUNK], len: 0 }),
            want: Cell::new(None),
            have: Cell::new(None),
            on: Cell::new(0),
            mac: Cell::new([0; 6]),
            fault: Cell::new(None),
            lacks: Cell::new(None),
            step: Cell::new(""),
            chip: Cell::new(0),
            last: Cell::new((0, 0)),
            pace: RefCell::new(Pace::NEW),
            loud: Cell::new(None),
            high_power: Cell::new(false),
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

    /// The file it looked for and did not find.
    pub fn lacks(&self) -> Option<&'static str> {
        self.lacks.get()
    }

    /// The step it is at, or was at when it stopped.
    pub fn step(&self) -> &'static str {
        self.step.get()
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

    /// What to do now; what there is to write is in `to` then. `done` says
    /// that it is.
    pub fn take(&self, to: &mut [u8]) -> Option<Op> {
        let mut io = self.io.borrow_mut();
        if io.turn != Turn::Asked {
            return None;
        }
        if let Op::Write(_, n) | Op::Bulk(n) = io.op {
            to.get_mut(..n)?.copy_from_slice(&io.b[..n]);
        }
        io.turn = Turn::Given;
        Some(io.op)
    }

    /// What was asked for is done, with what was read; or it was refused.
    pub fn done(&self, got: Option<&[u8]>) {
        let mut io = self.io.borrow_mut();
        if io.turn != Turn::Given {
            return;
        }
        io.turn = if got.is_some() { Turn::Done } else { Turn::Failed };
        let got = got.unwrap_or(&[]);
        io.len = got.len().min(CHUNK);
        let n = io.len;
        io.b[..n].copy_from_slice(&got[..n]);
    }

    /// Where a frame can go: the chip listens there, with that access point,
    /// though it may not know yet that this one took us.
    fn there(&self) -> Option<Goal> {
        let place = |g: Goal| (g.channel, g.peer.map(|p| p.bssid));
        self.want.get().filter(|&g| self.have.get().map(place) == Some(place(g)))
    }

    pub fn has_room(&self) -> bool {
        self.there().is_some()
    }

    /// What to send for `f`, and into which of the pipes out. None: it cannot
    /// go now.
    pub fn wrap(&self, f: &[u8], data: bool, to: &mut [u8]) -> Option<(usize, usize)> {
        let goal = self.there()?;
        if f.len() < 24 {
            return None;
        }
        let to_us = goal.peer.is_some_and(|p| f[4..10] == p.bssid && !is_group(&p.bssid));
        let head = if self.model == Model::R92c || self.model == Model::R88e { 32 } else if self.model.is_ac() && !self.model.is_first() { ac::HEAD } else { 40 };
        let len = head + f.len();
        let to = to.get_mut(..len).filter(|_| len <= OUT_MAX)?;
        to[..head].fill(0);
        to[head..].copy_from_slice(f);
        let data = data && to_us;
        if self.model.is_ac() {
            ac::describe(self, &goal, f, data, &mut to[..head]);
        } else {
            n::describe(self, &goal, f, data, &mut to[..head]);
        }
        let outs = if let Wires::Usb { outs, .. } = self.wires { outs as usize } else { 2 };
        Some((if data { outs - 1 } else { 0 }, len))
    }

    /// Bytes from the pipe of the frames: `f` gets each frame, without its
    /// checksum, how loud it was in dBm, and the channel.
    pub fn heard(&self, mut b: &mut [u8], mut f: impl FnMut(&mut [u8], i8, u8)) {
        let on = self.on.get();
        // The chips made first keep frames 128 bytes apart, the others 8.
        let apart = if matches!(self.model, Model::R92c | Model::R88e) { 128 } else { 8 };
        while b.len() >= 24 {
            let (w0, w2, w3) = (le32(b, 0), le32(b, 2), le32(b, 3));
            let len = (w0 & 0x3FFF) as usize;
            let info = (w0 >> 16 & 15) as usize * 8;
            let shift = if self.model.is_ac() { (w0 >> 24 & 3) as usize } else { 0 };
            let at = 24 + info + shift;
            if len == 0 || at + len > b.len() {
                return;
            }
            let (head, rest) = b.split_at_mut(at);
            let m = &mut rest[..len];
            let says = if self.model == Model::R92c { false } else if self.model == Model::R88e { w3 >> 14 & 3 != 0 } else { w2 & 1 << 28 != 0 };
            if says {
                self.told(w3, m);
            } else if w0 & 1 << 14 == 0 && on != 0 && len <= FRAME_MAX && len >= 10 {
                let rate = (w3 & 0x7F) as u8 & if apart == 128 { 0x3F } else { 0x7F };
                let status = &head[24..24 + info];
                let dbm = if info == 0 || w0 & 1 << 26 == 0 {
                    None
                } else if self.model.is_ac() {
                    ac::loudness(self, rate, status)
                } else {
                    n::loudness(self, rate, status)
                };
                let dbm = dbm.unwrap_or(-95).clamp(-100, -1);
                self.hears(m, dbm, rate);
                f(m, dbm as i8, on);
            }
            let next = (at + len).next_multiple_of(apart).min(b.len());
            b = &mut b[next..];
        }
    }

    /// The access point's loudness, averaged, for the chip.
    fn hears(&self, m: &[u8], dbm: i32, rate: u8) {
        if !self.have.get().and_then(|g| g.peer).is_some_and(|p| m.get(10..16) == Some(&p.bssid[..])) {
            return;
        }
        let now = if self.model.is_ac() { 100 + dbm } else { n::percent(self.model, rate, dbm) }.clamp(0, 100);
        self.loud.set(Some(match self.loud.get().map(|l| l as i32) {
            None => now,
            Some(l) if l < now => (l * 19 + now) / 20 + 1,
            Some(l) => (l * 19 + now) / 20,
        } as u8));
    }

    /// Something the chip or its program says of itself.
    fn told(&self, w3: u32, m: &[u8]) {
        let again = match self.model {
            // How a frame was sent: right here, or as a message of kind 3.
            Model::R88e if w3 >> 14 & 3 == 1 => m.get(2).map(|r| r & 0x3F != 0),
            Model::R88f | Model::R92e if m.first() == Some(&3) => m.get(4).map(|r| r & 0x3F != 0),
            _ => None,
        };
        if let Some(again) = again {
            self.pace.borrow_mut().told(again);
        }
    }

    /// For the log, when it stopped.
    pub fn report(&self, out: &mut dyn Write) {
        let (reg, v) = self.last.get();
        let _ = write!(out, "at \"{}\", chip {:08x}, register {:04x} was {:x}", self.step(), self.chip.get(), reg, v);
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

    async fn ask(&self, op: Op) -> bool {
        if !self.good() {
            return false;
        }
        {
            let mut io = self.io.borrow_mut();
            (io.op, io.turn) = (op, Turn::Asked);
        }
        loop {
            rest().await;
            let turn = self.io.borrow().turn;
            match turn {
                Turn::Done => return true,
                Turn::Failed => {
                    self.fail("it does not answer");
                    return false;
                }
                _ if !self.good() => return false,
                _ => {}
            }
        }
    }

    async fn read(&self, reg: u16, n: u8) -> u32 {
        if !self.ask(Op::Read(reg, n)).await {
            return 0;
        }
        let v = {
            let io = self.io.borrow();
            io.b[..io.len.min(n as usize)].iter().rev().fold(0, |v, b| v << 8 | *b as u32)
        };
        self.last.set((reg, v));
        self.settle(reg).await;
        v
    }

    async fn r8(&self, reg: u16) -> u32 {
        self.read(reg, 1).await
    }

    async fn r16(&self, reg: u16) -> u32 {
        self.read(reg, 2).await
    }

    async fn r32(&self, reg: u16) -> u32 {
        self.read(reg, 4).await
    }

    /// On USB the chips of 802.11ac want, after a register that is always on,
    /// its first byte again elsewhere (rtw88's usb.c).
    async fn settle(&self, reg: u16) {
        if self.model.is_ac() && !self.model.is_first() && self.wires != Wires::Pci && matches!(reg, 0..=0xFF | 0x1000..=0x10FF) {
            self.ask(Op::Write(0x4E0, 1)).await;
        }
    }

    /// `b` has `WRITE_MAX` bytes at most.
    async fn put(&self, reg: u16, b: &[u8]) {
        self.io.borrow_mut().b[..b.len()].copy_from_slice(b);
        self.ask(Op::Write(reg, b.len())).await;
        self.settle(reg).await;
    }

    async fn w8(&self, reg: u16, v: u32) {
        self.put(reg, &[v as u8]).await
    }

    async fn w16(&self, reg: u16, v: u32) {
        self.put(reg, &(v as u16).to_le_bytes()).await
    }

    async fn w32(&self, reg: u16, v: u32) {
        self.put(reg, &v.to_le_bytes()).await
    }

    /// Clears the bits `off`, sets the bits `on`, in one byte, two or four.
    async fn m8(&self, reg: u16, off: u32, on: u32) {
        let v = self.r8(reg).await;
        self.w8(reg, v & !off | on).await
    }

    async fn m16(&self, reg: u16, off: u32, on: u32) {
        let v = self.r16(reg).await;
        self.w16(reg, v & !off | on).await
    }

    async fn m32(&self, reg: u16, off: u32, on: u32) {
        let v = self.r32(reg).await;
        self.w32(reg, v & !off | on).await
    }

    /// Puts `v` where the bits of `mask` are.
    async fn field(&self, reg: u16, mask: u32, v: u32) {
        self.m32(reg, mask, v << mask.trailing_zeros() & mask).await
    }

    /// Whether the bits of `mask` become `v` within `ms`.
    async fn until(&self, reg: u16, n: u8, mask: u32, v: u32, ms: u64) -> bool {
        let end = self.now() + ms;
        loop {
            if self.read(reg, n).await & mask == v && self.good() {
                return true;
            }
            if self.now() > end || !self.good() {
                return false;
            }
            self.wait(50).await;
        }
    }

    /// Sends `m` to the chip by the first pipe, or its own queue.
    async fn bulk(&self, m: &[u8]) {
        self.io.borrow_mut().b[..m.len()].copy_from_slice(m);
        self.ask(Op::Bulk(m.len())).await;
    }

    async fn rings(&self) {
        if self.wires == Wires::Pci {
            self.ask(Op::Rings).await;
        }
    }

    /// So many microseconds at least.
    async fn wait(&self, us: u32) {
        if us <= 1000 {
            self.ask(Op::Wait(us)).await;
            return;
        }
        let until = self.now() + us as u64 / 1000 + 1;
        while self.now() < until && self.good() {
            rest().await;
        }
    }

    /// A part of a file: how many of the bytes are in `to`.
    async fn file(&self, name: &'static str, at: usize, to: &mut [u8]) -> usize {
        if !self.ask(Op::File(name, at as u32)).await {
            return 0;
        }
        let io = self.io.borrow();
        let n = io.len.min(to.len());
        to[..n].copy_from_slice(&io.b[..n]);
        n
    }

    /// Whether the file is there; if not, that is the fault.
    async fn finds(&self, name: &'static str) -> bool {
        if self.file(name, 0, &mut [0]).await > 0 {
            return true;
        }
        if self.good() {
            self.lacks.set(Some(name));
            self.fail("its program is not on the disk");
        }
        false
    }

    /// What the chip is about to do.
    fn at(&self, step: &'static str) {
        if self.good() {
            self.step.set(step);
        }
    }

    /// False and a fault with the name of the step, unless `ok`.
    fn sure(&self, ok: bool) -> bool {
        if !ok {
            self.fail(self.step.get());
        }
        ok
    }

    /// A byte of the memory that the factory wrote.
    async fn fuse(&self, at: usize) -> u8 {
        self.m32(0x30, 0x8003_FF00, (at as u32 & 0x3FF) << 8).await;
        self.until(0x30, 4, 1 << 31, 1 << 31, 20).await;
        if self.last.get().1 >> 31 == 0 {
            return 0xFF;
        }
        self.last.get().1 as u8
    }

    /// All of it, laid out as its makers mean it: it is written in pieces of
    /// eight bytes, of which a later one replaces the one before. The first
    /// `size` bytes are looked at; `wide`: its headers may have two bytes.
    async fn fuses(&self, size: usize, wide: bool, map: &mut [u8]) {
        map.fill(0xFF);
        let mut at = 0;
        while at < size && self.good() {
            let h = self.fuse(at).await;
            at += 1;
            if h == 0xFF {
                return;
            }
            let (block, skip) = if wide && h & 0x1F == 0x0F {
                let more = self.fuse(at).await;
                at += 1;
                if more & 0x0F == 0x0F {
                    continue;
                }
                ((more as usize & 0xF0) >> 1 | h as usize >> 5, more)
            } else {
                (h as usize >> 4, h)
            };
            for i in (0..4).filter(|i| skip & 1 << i == 0) {
                for k in 0..2 {
                    let v = if at < size { self.fuse(at).await } else { 0xFF };
                    at += 1;
                    if let Some(b) = map.get_mut(block * 8 + i * 2 + k) {
                        *b = v;
                    }
                }
            }
        }
    }
}

enum Chip {
    N(n::Chip),
    Ac(ac::Chip),
}

/// The chip's life, from the power on: it ends with a fault.
pub fn run(b: &Bus) -> impl Future<Output = ()> + '_ {
    async move {
        let mut chip = if b.model.is_ac() {
            let Some(c) = ac::Chip::start(b).await else { return };
            Chip::Ac(c)
        } else {
            let Some(c) = n::Chip::start(b).await else { return };
            Chip::N(c)
        };
        let mac = match &chip {
            Chip::N(c) => c.mac,
            Chip::Ac(c) => c.mac,
        };
        if is_group(&mac) || mac == [0; 6] {
            return b.fail("its address is not one");
        }
        if b.good() {
            b.at("the radio");
            b.mac.set(mac);
        }
        work(b, &mut chip).await;
    }
}

/// Between two looks at the temperature and the loudness (ms).
const CARE: u64 = 2000;

async fn work(b: &Bus, chip: &mut Chip) {
    let mut cared = b.now();
    while b.good() {
        let have = b.have.get();
        let Some(goal) = b.want.get() else {
            rest().await;
            continue;
        };
        if have == Some(goal) {
            if goal.peer.is_some() && b.now() > cared + CARE {
                cared = b.now();
                match chip {
                    Chip::N(c) => c.care(b).await,
                    Chip::Ac(c) => c.care(b).await,
                }
            }
            rest().await;
            continue;
        }
        let known = have.and_then(|h| h.peer);
        if have.map(|h| h.channel) != Some(goal.channel) {
            b.have.set(None);
            b.on.set(0);
            match chip {
                Chip::N(c) => c.tune(b, goal.channel).await,
                Chip::Ac(c) => c.tune(b, goal.channel).await,
            }
            b.on.set(goal.channel);
        }
        if known.map(|p| p.bssid) != goal.peer.map(|p| p.bssid) {
            b.loud.set(None);
        }
        match (goal.peer, &mut *chip) {
            (Some(p), Chip::N(c)) => c.join(b, &p).await,
            (Some(p), Chip::Ac(c)) => c.join(b, &p).await,
            (None, Chip::N(c)) if known.is_some() || have.is_none() => c.leave(b).await,
            (None, Chip::Ac(c)) if known.is_some() || have.is_none() => c.leave(b).await,
            _ => {}
        }
        if let Some(p) = goal.peer.filter(|p| known.map(|k| (k.bssid, k.ht, k.rates)) != Some((p.bssid, p.ht, p.rates))) {
            b.pace.borrow_mut().start(rate_bits(&p));
        }
        if b.good() {
            b.have.set(Some(goal));
        }
    }
}
