//! MediaTek's Wi-Fi chips MT7921, MT7922 and MT7920, on PCI Express and on
//! USB, as far as it does not depend on the bus. AMD sells them as RZ608 and
//! RZ616. After Linux' mt76 (mt7921/mcu.c, main.c and mac.c, mt76_connac_mcu.c,
//! mt76_connac_mac.c, mt792x_*.c) and OpenBSD's if_mwx.c, both of this licence:
//!
//! Copyright (c) 2022 Claudio Jeker <claudio@openbsd.org>
//! Copyright (c) 2020-2023 MediaTek Inc.
//! Copyright (c) 2018-2021 Lorenzo Bianconi <lorenzo.bianconi83@gmail.com>
//! Copyright (c) 2017 Stefan Sperling <stsp@openbsd.org>
//! Copyright (c) 2016 Felix Fietkau <nbd@nbd.name>
//! Copyright (c) 2007-2010 Damien Bergamini <damien.bergamini@free.fr>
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
//! A program runs in the chip, which takes commands and answers them with
//! events; it moves the radio, asks for networks and chooses the speeds. As
//! for Realtek's chips, an `async fn` (`run`) does what has to be done one
//! after the other, and asks the driver, which polls it, for registers and
//! transfers with an `Op`. Frames go past it: `describe` says what the chip
//! has to know of one, `heard` takes what came, events too. All of them only
//! meet in `Bus`.

mod load;
pub mod pci;
#[cfg(test)]
mod tests;
pub mod usb;

use super::frame::{self, is_group, Rates, LAST_2GHZ};
use super::station::{Peer, ASK_UP_TO, CHANNELS};
use super::Mac;
use core::cell::{Cell, RefCell};
use core::fmt::Write;
use core::future::poll_fn;
use core::task::Poll;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    Mt7920,
    Mt7921,
    Mt7922,
}

impl Model {
    /// The network card's name.
    pub fn name(self) -> &'static str {
        match self {
            Model::Mt7920 => "mt7920 (wi-fi)",
            Model::Mt7921 => "mt7921 (wi-fi)",
            Model::Mt7922 => "mt7922 (wi-fi)",
        }
    }
}

/// How the chip is plugged in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wires {
    Usb,
    Pci,
}

/// Where the bytes of a `Send` go: a command, or a piece of the program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pipe {
    Command,
    Program,
}

/// What `run` asks the driver for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Read(u32),
    Write(u32, u32),
    /// The length of this file, unpacked, in 4 bytes: 0 if it is damaged,
    /// none if it is not there.
    Length(&'static str),
    /// `CHUNK` bytes at most from there on in this file.
    File(&'static str, u32),
    /// The bytes given. Done with one byte: 0 if there was no room.
    Send(Pipe, usize),
    /// So many microseconds, 1000 at most.
    Wait(u32),
    /// Only on PCI Express: the chip knows no rings any more; tell it where
    /// they are, and begin at their start.
    Rings,
    /// Only on USB: the chip's power, by a request of its own.
    Power,
}

/// The most that goes with an `Op`: with what USB needs around it, half a
/// page.
pub const CHUNK: usize = 2032;
/// The longest answer to a command that is kept.
const ANSWER: usize = 1024;
/// How long the program may take for an answer (ms), as in both sources.
const PATIENCE: u64 = 3000;
/// The longest frame out.
pub const FRAME_OUT: usize = 1900;
const FRAME_IN: usize = 4000;

/// Our numbers in the chip's table of stations: the access point's, and the
/// one for what goes to nobody it knows.
const ACCESS_POINT: u16 = 1;
const OWN: u16 = 19;
const STATIONS: u32 = 20;

/// The channels of 5 GHz.
pub(super) const HIGH: [u8; 25] = [36, 40, 44, 48, 52, 56, 60, 64, 100, 104, 108, 112, 116, 120, 124, 128, 132, 136, 140, 144, 149, 153, 157, 161, 165];
/// Where a radar may be.
fn shared(channel: u8) -> bool {
    (52..=144).contains(&channel)
}
/// A scan of a channel (ms): less than the station listens there.
const DWELL: u16 = 100;
/// How long after its start it is called off.
const SCAN_MAX: u64 = 400;
/// Names of hidden networks asked for at once, and the rest of the question.
const NAMES: usize = 4;
const QUESTION: usize = 100;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Turn {
    Idle,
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

/// What is asked for in the scan to come, as the station's own frames said.
struct Question {
    names: [([u8; 32], u8); NAMES],
    count: usize,
    rest: [u8; QUESTION],
    len: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Goal {
    channel: u8,
    peer: Option<Peer>,
}

struct Answer {
    /// Of the command that waits for it; 0: none does.
    seq: u8,
    /// 0: not there yet.
    len: usize,
    b: [u8; ANSWER],
}

/// The times the chip stopped, one soon after the other.
pub struct Falls {
    count: u32,
    last: u64,
}

impl Falls {
    pub const fn new() -> Falls {
        Falls { count: 0, last: 0 }
    }

    /// It stopped now: when it starts again. None: it did too often.
    pub fn again(&mut self, now: u64) -> Option<u64> {
        const SOON_MS: u64 = 300_000;
        self.count = if now < self.last + SOON_MS { self.count + 1 } else { 1 };
        self.last = now;
        match self.count {
            0 | 1 => Some(now + 3000),
            2..=5 => Some(now + 60_000),
            _ => None,
        }
    }
}

/// Between the driver, which moves the bytes, and `run`.
pub struct Bus {
    model: Cell<Model>,
    pub wires: Wires,
    now: Cell<u64>,
    io: RefCell<Io>,
    answer: RefCell<Answer>,
    seq: Cell<u8>,
    want: Cell<Option<Goal>>,
    have: Cell<Option<Goal>>,
    /// The access point it is with, and on which channel.
    home: Cell<Option<(Peer, u8)>>,
    /// The station knows that the radio is ready: what it asks is asked; and
    /// the chip was told of it.
    seen: Cell<bool>,
    asked: Cell<bool>,
    question: RefCell<Question>,
    /// The scan that runs: its number and since when.
    scan: Cell<Option<(u8, u64)>>,
    mac: Cell<Mac>,
    high: Cell<bool>,
    fault: Cell<Option<&'static str>>,
    lacks: Cell<Option<&'static str>>,
    // For who has to find out what is wrong: the step, which chip, when its
    // program was made, the last register and command, and how many events
    // and frames came.
    step: Cell<&'static str>,
    chip: Cell<u32>,
    built: Cell<[u8; 14]>,
    last: Cell<(u32, u32)>,
    command: Cell<Cmd>,
    came: Cell<(u32, u32)>,
}

/// Lets the driver go on, once.
async fn rest() {
    let mut done = false;
    poll_fn(|_| if core::mem::replace(&mut done, true) { Poll::Ready(()) } else { Poll::Pending }).await
}

fn le16(b: &[u8], at: usize) -> u16 {
    b.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

fn le32(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// A command's name: there are five families of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cmd {
    /// Of the loader.
    Plain(u8),
    Ext(u8),
    /// "CE". What only asks goes as if it set something, too.
    Set(u8),
    Uni(u8),
}

const PATCH_LOCK: Cmd = Cmd::Plain(0x10);
const PATCH_DONE: Cmd = Cmd::Plain(0x07);
const LIGHT: Cmd = Cmd::Ext(0x05);
const CHANNEL_SWITCH: Cmd = Cmd::Ext(0x08);
const FACTORY_DATA: Cmd = Cmd::Ext(0x21);
const PROTECT: Cmd = Cmd::Ext(0x3E);
const MAC_ON: Cmd = Cmd::Ext(0x46);
const RX_PATH: Cmd = Cmd::Ext(0x4E);
const SCAN: Cmd = Cmd::Set(0x03);
const FILTER: Cmd = Cmd::Set(0x0A);
const DOMAIN: Cmd = Cmd::Set(0x0F);
const SCAN_CANCEL: Cmd = Cmd::Set(0x1B);
const QUEUES: Cmd = Cmd::Set(0x1D);
const POWER: Cmd = Cmd::Set(0x5D);
const LOG: Cmd = Cmd::Set(0xC5);
const CONFIG: Cmd = Cmd::Set(0xCA);
const ABILITIES: Cmd = Cmd::Set(0x8A);
const DEVICE: Cmd = Cmd::Uni(1);
const NETWORK: Cmd = Cmd::Uni(2);
const STATION: Cmd = Cmd::Uni(3);

/// The text of a command as it is written.
struct Body<'a> {
    b: &'a mut [u8],
    n: usize,
    full: bool,
}

impl Body<'_> {
    fn put(&mut self, v: &[u8]) -> &mut Self {
        match self.b.get_mut(self.n..self.n + v.len()) {
            Some(to) => {
                to.copy_from_slice(v);
                self.n += v.len();
            }
            None => self.full = true,
        }
        self
    }

    fn w16(&mut self, v: u16) -> &mut Self {
        self.put(&v.to_le_bytes())
    }

    fn w32(&mut self, v: u32) -> &mut Self {
        self.put(&v.to_le_bytes())
    }

    fn fill(&mut self, v: u8, n: usize) -> &mut Self {
        (0..n).for_each(|_| {
            self.put(&[v]);
        });
        self
    }

    /// The head of a part with a kind and a length.
    fn part(&mut self, kind: u16, len: u16) -> &mut Self {
        self.w16(kind).w16(len)
    }
}

/// Puts before the text of `body` bytes what the chip and its program want
/// there: how long it is, and that is in `to`.
fn head(cmd: Cmd, seq: u8, body: usize, to: &mut [u8]) -> usize {
    let len = head_len(cmd);
    let to = &mut to[..len];
    to.fill(0);
    let all = (len + body) as u32;
    // A command, for the program's own queue, in the long form.
    to[..4].copy_from_slice(&(all | 2 << 23 | 0x20 << 25).to_le_bytes());
    to[4..8].copy_from_slice(&(1u32 << 31 | 1 << 16).to_le_bytes());
    to[32..34].copy_from_slice(&(all as u16 - 32).to_le_bytes());
    to[37] = 0xA0;
    match cmd {
        Cmd::Uni(c) => {
            to[34] = c;
            to[39] = seq;
            // With an answer.
            to[43] = 7;
        }
        Cmd::Plain(c) | Cmd::Ext(c) | Cmd::Set(c) => {
            to[34..36].copy_from_slice(&0x8000u16.to_le_bytes());
            to[39] = seq;
            to[36] = c;
            to[38] = 3;
            match cmd {
                Cmd::Set(_) => to[38] = 1,
                Cmd::Ext(_) => {
                    (to[36], to[38]) = (0xED, 1);
                    (to[41], to[43]) = (c, 1);
                }
                _ => {}
            }
        }
    }
    len
}

fn head_len(cmd: Cmd) -> usize {
    if let Cmd::Uni(_) = cmd { 48 } else { 64 }
}

impl Bus {
    pub const fn new(model: Model, wires: Wires) -> Bus {
        Bus {
            model: Cell::new(model),
            wires,
            now: Cell::new(0),
            io: RefCell::new(Io { op: Op::Wait(0), turn: Turn::Idle, b: [0; CHUNK], len: 0 }),
            answer: RefCell::new(Answer { seq: 0, len: 0, b: [0; ANSWER] }),
            seq: Cell::new(0),
            want: Cell::new(None),
            have: Cell::new(None),
            home: Cell::new(None),
            seen: Cell::new(false),
            asked: Cell::new(false),
            question: RefCell::new(Question { names: [([0; 32], 0); NAMES], count: 0, rest: [0; QUESTION], len: 0 }),
            scan: Cell::new(None),
            mac: Cell::new([0; 6]),
            high: Cell::new(false),
            fault: Cell::new(None),
            lacks: Cell::new(None),
            step: Cell::new(""),
            chip: Cell::new(0),
            built: Cell::new([b'-'; 14]),
            last: Cell::new((0, 0)),
            command: Cell::new(Cmd::Plain(0)),
            came: Cell::new((0, 0)),
        }
    }

    // What the driver calls.

    pub fn set_now(&self, now: u64) {
        self.now.set(now);
    }

    pub fn now(&self) -> u64 {
        self.now.get()
    }

    /// The chip as it says itself, once it was asked.
    pub fn model(&self) -> Model {
        self.model.get()
    }

    /// Why it stopped for good.
    pub fn fault(&self) -> Option<&'static str> {
        self.fault.get()
    }

    /// The driver found that it goes on no more.
    pub fn fail(&self, why: &'static str) {
        if self.good() {
            self.fault.set(Some(why));
        }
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
        let goal = Some(Goal { channel, peer });
        if self.want.get() != goal {
            self.want.set(goal);
            self.seen.set(false);
            self.asked.set(false);
            let mut q = self.question.borrow_mut();
            (q.count, q.len) = (0, 0);
        }
    }

    pub fn ready(&self) -> bool {
        let ready = self.want.get().is_some() && self.want.get() == self.have.get();
        if ready {
            self.seen.set(true);
        }
        ready
    }

    /// The station left its access point.
    pub fn leave(&self) {
        if let Some(g) = self.want.get() {
            self.tune(g.channel, None);
        }
    }

    /// The channel to listen on after this one.
    pub fn after(&self, channel: u8) -> Option<u8> {
        if channel < CHANNELS {
            return Some(channel + 1);
        }
        HIGH.iter().copied().find(|c| self.high.get() && *c > channel)
    }

    /// Whether the station may speak first there: as far as all the world
    /// lets it.
    pub fn asks(&self, channel: u8) -> bool {
        channel <= ASK_UP_TO
    }

    /// What to do now; what goes with it is in `to` then. `done` says that it
    /// is.
    pub fn take(&self, to: &mut [u8]) -> Option<Op> {
        let mut io = self.io.borrow_mut();
        if io.turn != Turn::Asked {
            return None;
        }
        if let Op::Send(_, n) = io.op {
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

    /// The radio is where its access point is, or shall be: with whom.
    fn at_home(&self) -> Option<(Peer, u8)> {
        let (have, want, (_, on)) = (self.have.get()?, self.want.get()?, self.home.get()?);
        let place = |g: Goal| (g.channel, g.peer.map(|p| p.bssid));
        (place(have) == place(want) && want.channel == on).then_some((want.peer?, on))
    }

    pub fn has_room(&self) -> bool {
        self.at_home().is_some()
    }

    /// What the chip has to know of the frame `f` that is to go out. With
    /// `data` it chooses the speed. None: it cannot go now. Whom the station
    /// asks for elsewhere than at home the chip asks for itself.
    pub fn describe(&self, f: &[u8], data: bool) -> Option<[u32; 9]> {
        if f.len() < 24 || f.len() > FRAME_OUT {
            return None;
        }
        let Some((peer, on)) = self.at_home() else {
            if f[0] == frame::PROBE_REQUEST {
                self.ask_for(&f[24..]);
            }
            return None;
        };
        let (kind, sub) = (f[0] as u32 >> 2 & 3, f[0] as u32 >> 4);
        let group = f[4] & 1 != 0;
        let to_peer = f[4..10] == peer.bssid;
        let is_data = kind == 2;
        let (long, tid) = if is_data && sub & 8 != 0 { (26, *f.get(24)? as u32 & 7) } else { (24, 0) };
        let mut d = [0; 9];
        // Our own queues (0): of the best effort, or the one past them all.
        let queue = if is_data { 1 } else { 0x10 };
        let room = if self.wires == Wires::Usb { 64 } else { 32 };
        d[0] = (f.len() as u32 + room) | queue << 25 | if self.wires == Wires::Usb { 1 << 23 } else { 0 };
        d[1] = 1 << 31 | tid << 20 | 2 << 16 | long / 2 << 11 | if to_peer { ACCESS_POINT } else { OWN } as u32;
        d[2] = kind << 4 | sub | (group as u32) << 10;
        // Tried 15 times.
        d[3] = 15 << 11;
        // Nobody asks what became of it.
        d[5] = 1;
        if !data || !is_data || group {
            // At the slowest speed: 1 Mbit/s, or 6 at 5 GHz.
            let rate = if on > LAST_2GHZ { 1 << 6 | 11 } else { 0 };
            d[2] |= 1 << 31 | 1 << 13;
            d[3] |= 1 << 28;
            d[6] = 1 << 2 | rate << 16;
        }
        if self.wires == Wires::Usb {
            d[8] = kind << 4 | sub;
        } else {
            d[7] = kind << 20 | sub << 16;
        }
        Some(d)
    }

    /// The text of a question of the station: a name, or none, then what is
    /// the same in all of them.
    fn ask_for(&self, b: &[u8]) {
        let [frame::E_SSID, len, rest @ ..] = b else { return };
        let Some((name, rest)) = rest.split_at_checked(*len as usize).filter(|(n, _)| n.len() <= 32) else { return };
        let mut q = self.question.borrow_mut();
        if rest.len() <= QUESTION {
            q.rest[..rest.len()].copy_from_slice(rest);
            q.len = rest.len();
        }
        let i = q.count;
        if !name.is_empty() && i < NAMES {
            q.names[i].0[..name.len()].copy_from_slice(name);
            q.names[i].1 = name.len() as u8;
            q.count += 1;
        }
    }

    /// What came from the chip in one piece: `f` gets it if it is a frame,
    /// how loud it was in dBm, and the channel.
    pub fn heard(&self, b: &mut [u8], f: impl FnOnce(&mut [u8], i8, u8)) {
        let w = le32(b, 0);
        let Some(b) = b.get_mut(..(w & 0xFFFF) as usize).filter(|b| b.len() >= 24) else { return };
        let (events, frames) = self.came.get();
        match (w >> 27, w >> 16 & 15) {
            (2 | 8, _) | (7, 1) => {
                if let Some((from, signal, channel)) = frame_in(b) {
                    self.came.set((events, frames.wrapping_add(1)));
                    f(&mut b[from..], signal, channel);
                }
            }
            (7, _) => {
                self.came.set((events.wrapping_add(1), frames));
                self.event(b);
            }
            _ => {}
        }
    }

    /// Something the program says: an answer, or of itself.
    fn event(&self, b: &[u8]) {
        if b.len() < 36 {
            return;
        }
        let (kind, says) = (b[28], b[30] & 4 != 0);
        // The loader says nothing of itself.
        let loader = matches!(self.command.get(), Cmd::Plain(_));
        match kind {
            _ if says => {}
            _ if loader => self.answered(b),
            0x0D => {
                if self.scan.get().is_some_and(|s| Some(&s.0) == b.get(36)) {
                    self.scan.set(None);
                }
            }
            0xF0 => self.fail("its program broke down"),
            // Of power, a frame sent, a lost beacon, the log, the loudness.
            0x07 | 0x0F | 0x13 | 0x23 | 0x27 | 0x96 => {}
            _ => self.answered(b),
        }
    }

    fn answered(&self, b: &[u8]) {
        // These answers name what they are for; another's is not waited for.
        if let Cmd::Uni(c) = self.command.get() {
            if b.get(36) != Some(&c) {
                return;
            }
        }
        let mut a = self.answer.borrow_mut();
        if b[29] != 0 && a.seq == b[29] && a.len == 0 {
            let n = b.len().min(ANSWER);
            a.b.fill(0);
            a.b[..n].copy_from_slice(&b[..n]);
            a.len = n;
        }
    }

    /// For the log.
    pub fn report(&self, out: &mut dyn Write) {
        let ((reg, v), (events, frames)) = (self.last.get(), self.came.get());
        let _ = write!(out, "at \"{}\", chip {:08x}, program ", self.step(), self.chip.get());
        self.built.get().iter().for_each(|c| {
            let _ = out.write_char(if c.is_ascii_digit() { *c as char } else { '-' });
        });
        let _ = write!(out, ", {:?}, register {:08x} was {:x}, {} events, {} frames", self.command.get(), reg, v, events, frames);
    }

    // What `run` calls. After a fault nothing is sent any more, and reads
    // give 0: only `good` has to be looked at, before what was read counts.

    fn good(&self) -> bool {
        self.fault.get().is_none()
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

    async fn r(&self, reg: u32) -> u32 {
        if !self.ask(Op::Read(reg)).await {
            return 0;
        }
        let v = le32(&self.io.borrow().b, 0);
        self.last.set((reg, v));
        v
    }

    async fn w(&self, reg: u32, v: u32) {
        self.ask(Op::Write(reg, v)).await;
    }

    /// Clears the bits `off`, sets the bits `on`.
    async fn m(&self, reg: u32, off: u32, on: u32) {
        let v = self.r(reg).await;
        self.w(reg, v & !off | on).await
    }

    /// Whether the bits of `mask` become `v` within `ms`.
    async fn until(&self, reg: u32, mask: u32, v: u32, ms: u64) -> bool {
        let end = self.now() + ms;
        loop {
            if self.r(reg).await & mask == v && self.good() {
                return true;
            }
            if self.now() > end || !self.good() {
                return false;
            }
            self.wait(50).await;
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

    /// Bytes of a file from there on: false, and a fault, if there are not so
    /// many.
    async fn file(&self, name: &'static str, at: usize, to: &mut [u8]) -> bool {
        let mut n = 0;
        while n < to.len() {
            if !self.ask(Op::File(name, (at + n) as u32)).await {
                return false;
            }
            let io = self.io.borrow();
            let got = io.len.min(to.len() - n);
            if got == 0 {
                self.fail(load::DAMAGED);
                return false;
            }
            to[n..n + got].copy_from_slice(&io.b[..got]);
            n += got;
        }
        true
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

    /// Gives what is in `io` to the chip, once there is room.
    async fn give(&self, pipe: Pipe, n: usize) -> bool {
        let end = self.now() + PATIENCE;
        // An answer of the driver is written over the first byte.
        let first = self.io.borrow().b[0];
        loop {
            if !self.ask(Op::Send(pipe, n)).await {
                return false;
            }
            {
                let mut io = self.io.borrow_mut();
                if io.b[0] != 0 {
                    return true;
                }
                io.b[0] = first;
            }
            if self.now() > end {
                self.fail("it takes nothing more");
                return false;
            }
            rest().await;
        }
    }

    /// A command that is not answered.
    async fn tell(&self, cmd: Cmd, write: impl FnOnce(&mut Body)) -> bool {
        self.command.set(cmd);
        // 1 to 15.
        let seq = self.seq.get() % 15 + 1;
        self.seq.set(seq);
        let n = {
            let b = &mut self.io.borrow_mut().b;
            let (first, b) = b.split_at_mut(head_len(cmd));
            let mut body = Body { b, n: 0, full: false };
            write(&mut body);
            let (n, full) = (body.n, body.full);
            if full {
                self.fail("a command is too long");
                return false;
            }
            head(cmd, seq, n, first) + n
        };
        self.give(Pipe::Command, n).await
    }

    /// A command, and its answer from `answer` on: false, and a fault, if
    /// there is none.
    async fn call(&self, cmd: Cmd, write: impl FnOnce(&mut Body)) -> bool {
        {
            let mut a = self.answer.borrow_mut();
            (a.seq, a.len) = (self.seq.get() % 15 + 1, 0);
        }
        if !self.tell(cmd, write).await {
            return false;
        }
        let end = self.now() + PATIENCE;
        while self.good() {
            rest().await;
            let mut a = self.answer.borrow_mut();
            if a.len > 0 {
                a.seq = 0;
                return true;
            } else if self.now() > end {
                drop(a);
                self.fail("its program does not answer");
            }
        }
        false
    }

    /// As `call`, for the family whose answers have a result.
    async fn order(&self, cmd: Cmd, write: impl FnOnce(&mut Body)) -> bool {
        self.call(cmd, write).await && {
            let result = le32(&self.answer.borrow().b, 40);
            if result != 0 {
                self.last.set((40, result));
                self.fail("its program refused a command");
            }
            result == 0
        }
    }

    /// The byte of an answer of the loader that says how it went.
    fn verdict(&self) -> u8 {
        self.answer.borrow().b[32]
    }
}

/// Where the frame begins in what came, its loudness and its channel. None:
/// it is not one for us, or it came damaged.
fn frame_in(b: &mut [u8]) -> Option<(usize, i8, u8)> {
    let d: [u32; 5] = core::array::from_fn(|i| le32(b, 4 * i));
    // Another radio's; damaged; its head made another; too long.
    if d[1] & (1 << 28 | 1 << 27) != 0 || d[2] & (1 << 23 | 1 << 13 | 1 << 24) != 0 {
        return None;
    }
    let group = |n: u32| d[1] & 1 << (10 + n) != 0;
    let mut at = 24;
    at += if group(4) { 16 } else { 0 };
    at += if group(1) { 16 } else { 0 };
    at += if group(2) { 8 } else { 0 };
    let mut loud = -95;
    if group(3) {
        // The loudness: in its second word, or in the first of group 5.
        let says = at + if group(5) { 32 } else { 4 };
        at += if group(5) { 8 + 72 } else { 8 };
        let of = |i: usize| b.get(says + i).map(|&v| (v as i32 - 220) / 2).filter(|&v| v < 0);
        loud = (0..2).filter_map(of).max().unwrap_or(-95);
    }
    at += 2 * (d[2] >> 14 & 3) as usize;
    if at + 10 > b.len() {
        return None;
    }
    if d[4] & 3 != 0 {
        // One of several in one: two bytes are between its head and its text.
        let head = if b[at] & 0x8C == 0x88 { 26 } else { 24 };
        if at + head + 2 > b.len() {
            return None;
        }
        b.copy_within(at..at + head, at + 2);
        at += 2;
    }
    let channel = (d[3] >> 8) as u8;
    let known = (1..=LAST_2GHZ).contains(&channel) || (36..=177).contains(&channel);
    (known && b.len() - at <= FRAME_IN).then_some((at, loud.clamp(-100, -1) as i8, channel))
}

/// The chip's life, from the power on: it ends with a fault.
pub async fn run(b: &Bus) {
    let up = match b.wires {
        Wires::Pci => pci::start(b).await,
        Wires::Usb => usb::start(b).await,
    };
    if !up || !load::load(b).await {
        return b.fail(b.step());
    }
    let Some(streams) = begin(b).await else { return b.fail(b.step()) };
    b.at("the radio works");
    work(b, streams).await;
}

/// The program runs: what it can, then all that is the same for every
/// network. Gives the number of antennas.
async fn begin(b: &Bus) -> Option<u8> {
    b.at("what it can");
    if !b.call(ABILITIES, |_| {}).await {
        return None;
    }
    let (mac, streams, bands) = abilities(&b.answer.borrow())?;
    b.high.set(bands & 2 != 0);
    if b.wires == Wires::Usb {
        usb::loaded(b).await;
    }
    b.tell(LOG, |w| {
        w.put(&[1, 0, 0, 0]);
    })
    .await;
    // From the chip's own memory, all of it.
    b.at("the factory's data");
    b.call(FACTORY_DATA, |w| {
        w.put(&[0, 1, 0, 0]);
    })
    .await;
    b.at("its receiver");
    registers(b).await;
    b.at("its radio");
    awake(b).await;
    b.call(MAC_ON, |w| {
        w.put(&[1, 0, 0, 0]);
    })
    .await;
    channels(b).await;
    b.call(RX_PATH, |w| channel(w, 1, streams, (1 << streams) - 1)).await;
    power(b).await;
    if b.wires == Wires::Pci {
        // The laptop's light, if it has one: it may be used, and is on.
        for what in [1, 2] {
            b.tell(LIGHT, |w| {
                w.put(&[what, 0, 0, 0]);
            })
            .await;
        }
    }
    b.at("its address");
    b.order(DEVICE, |w| {
        w.put(&[0, 0, 0, 0]).part(0, 12).put(&[1, 0]).put(&mac);
    })
    .await;
    b.order(NETWORK, |w| {
        w.put(&[0; 4]);
        network(w, None, 1, 0);
    })
    .await;
    forget(b, OWN as u32).await;
    // Only what is for us, and whole.
    b.tell(FILTER, |w| {
        w.put(&[0, 0, 0, 0, 1, 0, 0, 0]).w32(1 << 31).fill(0, 4 + 52);
    })
    .await;
    b.good().then(|| b.mac.set(mac))?;
    Some(streams)
}

/// The address, the antennas and the bands, of the program's list.
fn abilities(a: &Answer) -> Option<(Mac, u8, u8)> {
    let (mut mac, mut phy) = (None, None);
    let b = a.b.get(36..a.len)?;
    let mut rest = b.get(4..)?;
    for _ in 0..le16(b, 0) {
        let Some(b) = rest.get(8..) else { break };
        let (kind, len) = (le32(rest, 0), le32(rest, 4) as usize);
        let Some(text) = b.get(..len) else { break };
        match kind {
            7 => mac = text.first_chunk::<6>().copied(),
            8 => phy = text.get(4).copied().zip(text.get(10).copied()),
            _ => {}
        }
        rest = &b[len..];
    }
    let (streams, bands) = phy?;
    let mac = mac.filter(|m| !is_group(m) && *m != [0; 6])?;
    Some((mac, streams.clamp(1, 2), bands))
}

/// Never asleep between two frames.
/// shortcut: costs a laptop some power, let it sleep once the driver takes
/// interrupts and wakes it by them.
async fn awake(b: &Bus) {
    b.tell(CONFIG, |w| {
        w.put(&[0; 8]).put(b"KeepFullPwr 1").fill(0, 320 - 13);
    })
    .await;
}

/// The registers of the receiver, for both its halves.
async fn registers(b: &Bus) {
    // The longest frame. Unlike in the source, the chip neither takes apart
    // frames of several nor changes heads: it cannot read what is encrypted,
    // as the station has the keys.
    b.m(0x820C_D004, 0xFFF8, 1536 << 3).await;
    b.m(0x820C_D000, 1 << 15 | 1 << 19, 0).await;
    for i in 0..STATIONS {
        forget(b, i).await;
    }
    for half in [0, 0x1_0000] {
        b.m(0x820E_40F4 + half, 0x3F, 0x3F).await;
        b.m(0x820E_40F4 + half, 0, 1 << 18 | 1 << 17).await;
        b.m(0x820E_53C4 + half, 0, 1 << 30).await;
        b.m(0x820E_5380 + half, 0, 1 << 30).await;
        b.m(0x820E_D004 + half, 0, 1 << 9 | 1 << 8).await;
        b.m(0x820E_7000 + half, 0xFFF8 | 1 << 23, 1536 << 3).await;
        b.m(0x820E_9008 + half, 3 << 30 | 3 << 24, 3 << 24).await;
    }
    // Long frames are announced to the others.
    b.call(PROTECT, |w| {
        w.put(&[1, 0, 0, 0]).w32(0x92B).w32(2);
    })
    .await;
}

/// Station `i` of the chip's table: its counters.
async fn forget(b: &Bus, i: u32) {
    b.m(0x820D_4230, 0x3FF, i | 1 << 12).await;
    b.until(0x820D_4230, 1 << 31, 0, 5).await;
}

/// The channels, and where it must not speak first, or a radar may be: as
/// Linux has them for no country in particular.
async fn channels(b: &Bus) {
    let high = if b.high.get() { &HIGH[..] } else { &[] };
    b.tell(DOMAIN, |w| {
        w.put(b"00\0\0").put(&[0, 3, 3, 0, CHANNELS, high.len() as u8, 0, 0]);
        for c in (1..=CHANNELS).chain(high.iter().copied()) {
            let quiet = (c > ASK_UP_TO) as u32;
            w.w16(c as u16).w16(0).w32(quiet << 1 | (shared(c) as u32) << 3);
        }
    })
    .await;
}

/// At most 20 dBm on every channel, or what the factory set, if it is less.
async fn power(b: &Bus) {
    const HALF_DBM: u8 = 40;
    /// The middles of all widths of channels.
    const MIDDLES: [u8; 45] = [
        36, 38, 40, 42, 44, 46, 48, 50, 52, 54, 56, 58, 60, 62, 64, 100, 102, 104, 106, 108, 110, 112, 114, 116, 118, 120, 122, 124, 126, 128, 132, 134, 136, 138, 140, 142, 144, 149, 151, 153, 155, 157,
        159, 161, 165,
    ];
    const LOW: [u8; 14] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14];
    let high = if b.high.get() { &MIDDLES[..] } else { &[] };
    let bands = [(1, &LOW[..]), (2, high)];
    for (band, list) in bands.into_iter().filter(|b| !b.1.is_empty()) {
        for (i, part) in list.chunks(8).enumerate() {
            let last = i == (list.len() - 1) / 8 && (band == 2 || high.is_empty());
            b.tell(POWER, |w| {
                w.put(&[0; 4]).put(&[part.len() as u8, band, last as u8, 0]).put(b"00\0\0").fill(0, 32);
                for c in part {
                    w.put(&[*c]).fill(if band == 1 { HALF_DBM } else { 127 }, 4);
                    // 6 to 54 Mbit/s, then 802.11n.
                    w.fill(HALF_DBM, 8 + 16 + 1);
                    // 802.11ac has 10 speeds, but 12 places; then 802.11ax.
                    for _ in 0..4 {
                        w.fill(HALF_DBM, 10).fill(127, 2);
                    }
                    w.fill(HALF_DBM, 7 * 12);
                }
            })
            .await;
        }
    }
}

/// The text of `CHANNEL_SWITCH` and `RX_PATH`: 20 MHz at `c`.
fn channel(w: &mut Body, c: u8, streams: u8, into: u8) {
    let why = if shared(c) { 5 } else { 0 };
    w.put(&[c, c, 0, streams, into, why, 0, 0]).w16(0).put(&[(c > LAST_2GHZ) as u8, 0]).fill(0, 4 + 3 + 57);
}

/// The rates of `r` that the chip has, a bit each, by speed: those of 802.11b
/// first, if the channel has them. `basic`: only those all stations know.
fn rates(r: &Rates, on: u8, basic: bool) -> u16 {
    let from = if on > LAST_2GHZ { 4 } else { 0 };
    let own = &r.r[..(r.len as usize).min(r.r.len())];
    let has = |s: &u8| own.iter().any(|o| o & 0x7F == *s && (!basic || o & 0x80 != 0));
    let bits = frame::ALL_RATES[from..].iter().enumerate().filter(|(_, s)| has(s)).fold(0, |b, (i, _)| b | 1 << i);
    // The slowest always is one, should the list make no sense.
    if bits == 0 { 1 } else { bits }
}

/// What the program is told of our network: its first part.
fn network(w: &mut Body, peer: Option<&Peer>, off: u8, on: u8) {
    let of = |f: fn(&Peer) -> u16| peer.map_or(0, f);
    // 802.11b, g and n, or a and n; then the same by other numbers.
    let mode = match on {
        0 => 0,
        c if c > LAST_2GHZ => 1 | 1 << 4,
        _ => 1 << 1 | 1 << 2 | 1 << 3,
    };
    let basic = match on {
        0 => 0,
        c if c > LAST_2GHZ => 1 << 3 | 1 << 4,
        _ => 1 << 0 | 1 << 1 | 1 << 4,
    };
    w.part(0, 32).put(&[1, 0, 0, 0]).w32(1 << 16 | 1).put(&[off, 0]).put(&peer.map_or([0; 6], |p| p.bssid));
    w.w16(OWN).w16(of(|p| p.interval)).put(&[of(|_| 1) as u8, mode]).w16(OWN).w16(basic).put(&[0, 0]);
}

/// How far the access point knows us.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Bond {
    None,
    New,
    Taken,
}

/// The access point for the chip's table of stations: all that it can.
fn station(w: &mut Body, p: &Peer, on: u8, bond: Bond) {
    let gone = bond == Bond::None;
    let parts = if gone { 2 } else { 5 + p.ht as u16 };
    w.put(&[0, ACCESS_POINT as u8]).w16(parts).put(&[1, 0, 0, 0]);
    w.part(0, 20).w32(1 << 16 | 2).put(&[if gone { 0 } else { 2 }, p.ht as u8]).w16(p.aid).put(&p.bssid).w16(1 | ((bond == Bond::New) as u16) << 1);
    if !gone {
        if p.ht {
            // 20 MHz. Not the short pause: `Peer` does not say whether the
            // access point can hear it.
            w.part(9, 8).w16(0x0C).w16(0);
        }
        let high = on > LAST_2GHZ;
        let kind = if high { 1 << 3 } else { 1 | 1 << 1 } | (p.ht as u8) << 4;
        w.part(0x15, 12).w16(rates(&p.rates, on, true)).put(&[kind, 0, 0, 0xDC, 0, 0]);
        let r = rates(&p.rates, on, false);
        let r = if high { r << 6 } else { r >> 4 << 6 | r & 15 };
        w.part(1, 16).w16(r).put(&[if p.ht { 0xFF } else { 0 }]).fill(0, 9);
        w.part(7, 12).w32(0).put(&[if bond == Bond::Taken { 2 } else { 0 }, 0, 0, 0]);
    }
    // Then the same for the chip itself.
    let inner = if gone { 0 } else { 20 + 12 + 8 + 8 + if p.ht { 12 } else { 0 } };
    w.part(13, 12 + inner).put(&[ACCESS_POINT as u8, 1]).w16(if gone { 0 } else { 4 + p.ht as u16 }).put(&[0; 4]);
    if !gone {
        entry(w, &p.bssid, 0, p.ht, p.aid);
        if p.ht {
            w.part(2, 12).put(&[1, 0, 0, 0]).fill(0, 4);
        }
        w.part(13, 8).fill(0, 4);
    }
}

/// An entry of the table: frames of whom it takes, as they came.
fn entry(w: &mut Body, bssid: &Mac, own: u8, qos: bool, aid: u16) {
    w.part(0, 20).put(bssid).put(&[own, 0, 0, qos as u8, 0, 0]).w16(aid).put(&[0, 0]);
    w.part(1, 12).put(&[0, 1, 1, 1]).fill(0, 4);
    w.part(6, 8).put(&[1, 0, 1, 0]);
}

/// The pauses of the channel.
async fn timing(b: &Bus, on: u8, short: bool) {
    let high = on > LAST_2GHZ;
    let slot = if high || short { 9 } else { 20 };
    b.m(0x820E_3080, 0, 1 << 8 | 1 << 9).await;
    b.wait(1).await;
    b.w(0x820E_4090, 231 | 48 << 16).await;
    b.w(0x820E_4094, 60 | 28 << 16).await;
    b.w(0x820E_40A4, 360 | 2 << 10 | if high { 16 } else { 10 } << 16 | slot << 24).await;
    // At which speed it ends its time: 24 Mbit/s, or 11 if all must know it.
    b.m(0x820E_2084, 0x3FFF, if slot < 20 { 0x49 } else { 0x03 }).await;
    b.m(0x820E_3080, 1 << 8 | 1 << 9, 0).await;
}

async fn work(b: &Bus, streams: u8) {
    let mut scans = 0;
    while b.good() {
        let have = b.have.get();
        let Some(goal) = b.want.get() else {
            rest().await;
            continue;
        };
        let away = b.home.get().is_none_or(|h| h.1 != goal.channel);
        if have == Some(goal) {
            if away && b.seen.get() && !b.asked.replace(true) {
                scans = scans % 127 + 1;
                listen(b, goal.channel, scans).await;
            }
            rest().await;
            continue;
        }
        // Off the channel it listens on first.
        if let Some((seq, since)) = b.scan.get() {
            if b.now() <= since + SCAN_MAX {
                rest().await;
                continue;
            }
            b.scan.set(None);
            b.tell(SCAN_CANCEL, |w| {
                w.put(&[seq, 0, 0, 0]);
            })
            .await;
        }
        let home = b.home.get();
        // Without a number, the station begins again with it.
        let same = home.filter(|(old, on)| goal.peer.is_some_and(|p| p.bssid == old.bssid && (p.aid != 0 || old.aid == 0 && *on == goal.channel)));
        match (home, goal.peer) {
            (Some((old, on)), _) if same.is_none() => {
                // Its last frame may be on its way.
                b.wait(20_000).await;
                b.home.set(None);
                b.order(STATION, |w| station(w, &old, on, Bond::None)).await;
                b.order(NETWORK, |w| {
                    w.put(&[0; 4]);
                    network(w, Some(&old), 1, on);
                })
                .await;
                forget(b, ACCESS_POINT as u32).await;
                continue;
            }
            (None, Some(p)) => {
                let on = goal.channel;
                b.call(CHANNEL_SWITCH, |w| channel(w, on, streams, streams)).await;
                timing(b, on, p.short_slot).await;
                forget(b, ACCESS_POINT as u32).await;
                b.order(STATION, |w| station(w, &p, on, Bond::New)).await;
                // As long as nobody took it: `aid` is a promise only.
                b.home.set(Some((Peer { aid: 0, ..p }, on)));
                continue;
            }
            (Some((old, on)), Some(p)) if old != p => {
                if old.short_slot != p.short_slot {
                    timing(b, on, p.short_slot).await;
                }
                if p.aid != 0 {
                    joined(b, &p, on, streams).await;
                }
                b.home.set(Some((p, on)));
            }
            _ => {}
        }
        if b.good() {
            b.have.set(Some(goal));
        }
    }
}

/// The access point took us.
async fn joined(b: &Bus, p: &Peer, on: u8, streams: u8) {
    b.order(NETWORK, |w| {
        w.put(&[0; 4]);
        network(w, Some(p), 0, on);
        w.part(15, 8).put(&[p.ht as u8, 0, 0, 0]);
    })
    .await;
    b.order(NETWORK, |w| {
        w.put(&[0; 4]).part(2, 16).put(&[on, on, 0, 0, streams, (1 << streams) - 1, 1, 0, 0, (on > LAST_2GHZ) as u8, 0, 0]);
    })
    .await;
    b.order(STATION, |w| station(w, p, on, Bond::Taken)).await;
    // What it sends to all.
    b.order(STATION, |w| {
        w.put(&[0, OWN as u8]).w16(1).put(&[1, 0x0E, 0, 0]);
        w.part(13, 12 + 40).put(&[OWN as u8, 1]).w16(3).put(&[0; 4]);
        entry(w, &p.bssid, 0x0E, false, 0);
    })
    .await;
    // The waits of ordinary frames: 15 to 1023 slots, after 3.
    b.tell(QUEUES, |w| {
        for _ in 0..4 {
            w.w16(15).w16(1023).w16(0).w16(3).put(&[0, 0]);
        }
        w.put(&[0, p.ht as u8, 0, 0]);
    })
    .await;
}

/// The program listens on `on`, and asks there what the station asked, then
/// goes back home.
async fn listen(b: &Bus, on: u8, seq: u8) {
    b.scan.set(Some((seq, b.now())));
    b.tell(SCAN, |w| {
        let q = b.question.borrow();
        let ask = b.asks(on);
        let n = if ask { q.count } else { 0 };
        // All names, or these ones too; each asked for twice.
        w.put(&[seq, 0, ask as u8, if n > 0 { 1 << 2 } else { 1 }, n as u8, if ask { 2 } else { 0 }, 1 << 5, 1]);
        for (i, (name, len)) in q.names.iter().enumerate() {
            let len = if i < n { *len as usize } else { 0 };
            w.w32(len as u32).put(&name[..len]).fill(0, 32 - len);
        }
        w.w16(0).w16(DWELL).w16(DWELL);
        w.put(&[4, 1, if on > LAST_2GHZ { 2 } else { 1 }, on]).fill(0, 62);
        let len = if ask { q.len } else { 0 };
        w.w16(len as u16).put(&q.rest[..len]).fill(0, 600 - len);
        // No more channels or names than those, from anybody.
        w.put(&[0, 0]).w16(DWELL).fill(0, 64 + 6 * 36).fill(0xFF, 6).fill(0, 6 + 63 + 1);
    })
    .await;
}
