//! MediaTek's older Wi-Fi sticks, as far as it does not depend on the bus:
//! the MT7601U (2.4 GHz) and the MT7612U (2.4 and 5 GHz). Both have the MAC
//! that Ralink made first, which the MT7921 (`mediatek`) has not. The first is
//! after OpenBSD's if_mtw.c and mtwreg.h, the other after Linux' mt76 (usb.c,
//! mt76x02_*.c, mt76x2/*.c), both of this licence:
//!
//! Copyright (c) 2008-2010 Damien Bergamini <damien.bergamini@free.fr>
//! Copyright (c) 2013-2014 Kevin Lo
//! Copyright (c) 2016 Felix Fietkau <nbd@nbd.name>
//! Copyright (c) 2018 Lorenzo Bianconi <lorenzo.bianconi83@gmail.com>
//! Copyright (c) 2018 Stanislaw Gruszka <stf_xl@wp.pl>
//! Copyright (c) 2021 James Hastings
//!
//! Permission to use, copy, modify, and distribute this software for any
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
//! As for the other chips, an `async fn` (`run`) starts and tunes it, and asks
//! the driver, which polls it, with an `Op`; frames go past it (`wrap`,
//! `heard`). All of them only meet in `Bus`. The MT7610U is not here: the only
//! public tables for its radio are under the GPL.

mod m7601;
mod m7612;
mod tables;
#[cfg(test)]
mod tests;

use super::ath9k::{endpoints, interface, End};
use super::frame::{is_group, LAST_2GHZ};
use super::mediatek::HIGH;
use super::realtek::{le32, rate_bits, rest, Pace, MCS0};
use super::station::{Peer, ASK_UP_TO, CHANNELS};
use super::Mac;
use core::cell::{Cell, RefCell};
use core::fmt::Write;
use core::future::Future;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    Mt7601,
    Mt7612,
}

impl Model {
    /// The network card's name.
    pub fn name(self) -> &'static str {
        match self {
            Model::Mt7601 => "mt7601u (wi-fi)",
            Model::Mt7612 => "mt7612u (wi-fi)",
        }
    }
}

/// Vendor and product of the sticks made with each, from OpenBSD's if_mtw.c
/// and Linux' mt76x2/usb.c.
pub fn usb(vendor: u16, product: u16) -> Option<Model> {
    match (vendor, product) {
        (0x0B05, 0x17D3) | (0x0E8D, 0x760A | 0x760B) | (0x13D3, 0x3431 | 0x3434) | (0x148F, 0x7601 | 0x760A..=0x760D) | (0x2001, 0x3D04) | (0x2717, 0x4106) | (0x7392, 0x7710) => Some(Model::Mt7601),
        (0x045E, 0x02E6 | 0x02FE) | (0x057C, 0x8503) | (0x0846, 0x9014 | 0x9053) | (0x0B05, 0x17EB | 0x180B | 0x1833) | (0x0E8D, 0x7612 | 0x7632) | (0x2C4E, 0x0103) | (0x7392, 0xB711) => Some(Model::Mt7612),
        _ => None,
    }
}

/// Its pipes in configuration `desc`: answers in, commands out, frames in,
/// and frames out. None if it has not all that these chips have, two in and six
/// out, in an interface of the maker's own, which is not its Bluetooth.
pub fn ends(desc: &[u8]) -> Option<[End; 4]> {
    let own = interface(desc, |c| c[0] == 0xFF && c[1..] != [1, 1])?;
    let bulk = |into: bool| endpoints(own).filter(move |(a, e)| e.every.is_none() && (a & 0x80 != 0) == into).map(|e| e.1);
    if bulk(true).count() < 2 || bulk(false).count() < 6 {
        return None;
    }
    let (mut into, mut out) = (bulk(true), bulk(false));
    let (frames, answers) = (into.next()?, into.next()?);
    Some([answers, out.next()?, frames, out.next()?])
}

/// What `run` asks the driver for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    /// A request on endpoint 0: how (0x80: it reads), which, its value and
    /// its index; so many bytes go with it.
    Ask((u8, u8, u16, u16), usize),
    /// How long this file is, once unpacked (4 bytes; none if it is not
    /// there), and `CHUNK` bytes of it at most, from there on.
    Length(&'static str),
    File(&'static str, u32),
    /// The bytes given to the pipe of commands; done when they are out.
    Bulk(usize),
    /// So many microseconds, 1000 at most.
    Wait(u32),
}

/// The most that goes with an `Op`.
pub const CHUNK: usize = 2048;
/// The most of a program in one transfer.
const PIECE: usize = CHUNK - 8;
/// A frame out, with what is around it.
pub const OUT_MAX: usize = 2048;
const FRAME_MAX: usize = 4096;
/// Before a frame out: its length on the way, and what the chip has to know.
const HEAD: usize = 4 + 20;
/// The access point's place in the chip's list of stations.
const ENTRY: u8 = 1;

/// Registers of the adapter and not of the chip, and its EEPROM, have
/// requests of their own.
const CFG: u32 = 1 << 30;
const ROM: u32 = 1 << 31;

/// What a program's memory is written with.
const WINDOW: u32 = 0x230;
const LENGTH: u32 = 0x234;
const WRITTEN: u32 = 0x9A8;

const MAC_VERSION: u32 = 0x1000;
const MAC_CONTROL: u32 = 0x1004;
const SENDS: u32 = 1 << 2;
const HEARS: u32 = 1 << 3;
const DMA: u32 = 0x208;
const DMA_BUSY: u32 = 1 << 1 | 1 << 3;
const STATUS: u32 = 0x1200;
const SENT: u32 = 0x170C;
const SLOT: u32 = 0x1104;
const ANSWERS: u32 = 0x1404;
const BEACONS: u32 = 0x1114;
const ENTRIES: u32 = 0x1800;
const ATTRIBUTES: u32 = 0xA800;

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
    now: Cell<u64>,
    io: RefCell<Io>,
    /// The number of the last command with an answer, and the last answer:
    /// to which command, and of what kind.
    seq: Cell<u8>,
    answer: Cell<Option<(u8, u8)>>,
    want: Cell<Option<Goal>>,
    have: Cell<Option<Goal>>,
    /// The channel it listens on: 0 while it changes.
    on: Cell<u8>,
    /// It has 5 GHz too.
    high: Cell<bool>,
    mac: Cell<Mac>,
    fault: Cell<Option<&'static str>>,
    lacks: Cell<Option<&'static str>>,
    /// For who has to find out what is wrong, as with Realtek's.
    step: Cell<&'static str>,
    chip: Cell<u32>,
    last: Cell<(u32, u32)>,
    pace: RefCell<Pace>,
    /// What is to be added to the signal of each antenna for dBm.
    gain: Cell<[i8; 2]>,
    /// How loud the access point is, in dBm.
    loud: Cell<Option<i32>>,
}

impl Bus {
    pub const fn new(model: Model) -> Bus {
        Bus {
            model,
            now: Cell::new(0),
            io: RefCell::new(Io { op: Op::Wait(0), turn: Turn::Idle, b: [0; CHUNK], len: 0 }),
            seq: Cell::new(0),
            answer: Cell::new(None),
            want: Cell::new(None),
            have: Cell::new(None),
            on: Cell::new(0),
            high: Cell::new(false),
            mac: Cell::new([0; 6]),
            fault: Cell::new(None),
            lacks: Cell::new(None),
            step: Cell::new(""),
            chip: Cell::new(0),
            last: Cell::new((0, 0)),
            pace: RefCell::new(Pace::NEW),
            gain: Cell::new([0; 2]),
            loud: Cell::new(None),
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

    /// Its address, once the radio works.
    pub fn mac(&self) -> Option<Mac> {
        (self.mac.get() != [0; 6]).then(|| self.mac.get())
    }

    pub fn tune(&self, channel: u8, peer: Option<Peer>) {
        self.want.set(Some(Goal { channel, peer }));
    }

    /// The access point was told goodbye: the chip is to forget it too.
    pub fn leave(&self) {
        self.want.set(self.want.get().map(|g| Goal { peer: None, ..g }));
    }

    pub fn ready(&self) -> bool {
        self.want.get().is_some() && self.want.get() == self.have.get()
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

    /// Whether it may use 802.11n.
    /// shortcut: not with the MT7601U, whose reference has 802.11g only;
    /// when somebody has the tables of its faster rates.
    pub fn n(&self) -> bool {
        self.model == Model::Mt7612
    }

    pub fn streams(&self) -> usize {
        if self.model == Model::Mt7612 { 2 } else { 1 }
    }

    /// What to do now; what there is to write is in `to` then. `done` says
    /// that it is.
    pub fn take(&self, to: &mut [u8]) -> Option<Op> {
        let mut io = self.io.borrow_mut();
        if io.turn != Turn::Asked {
            return None;
        }
        if let Op::Ask((0..=0x7F, ..), n) | Op::Bulk(n) = io.op {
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

    /// Bytes from the pipe of answers.
    pub fn told(&self, b: &[u8]) {
        if b.len() >= 4 {
            self.answer.set(Some((b[2] & 15, b[2] >> 4)));
        }
    }

    /// Whether `run` waits for an answer, which mostly comes at once.
    pub fn waits(&self) -> bool {
        self.seq.get() & 0x80 != 0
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

    /// What to send for `f`. None: it cannot go now.
    pub fn wrap(&self, f: &[u8], data: bool, to: &mut [u8]) -> Option<usize> {
        let goal = self.there()?;
        let whom: &Mac = f.get(4..10)?.try_into().ok()?;
        let group = is_group(whom);
        // Behind a head that is not of whole words the chip wants two bytes.
        // A guess for the MT7601U: OpenBSD never sends it such a head.
        let head = head_len(f).filter(|n| *n <= f.len())?;
        let pad = head % 4;
        let inside = (20 + f.len() + pad).next_multiple_of(4);
        let len = 4 + inside + 4;
        let to = to.get_mut(..len).filter(|_| len <= OUT_MAX)?;
        to.fill(0);
        // From the station, for the air, by the rules of its own queue, and
        // nothing of it is to be sealed by the chip.
        to[..4].copy_from_slice(&(inside as u32 | 1 << 19 | 1 << 24 | 2 << 25).to_le_bytes());
        let data = data && goal.peer.is_some_and(|p| *whom == p.bssid);
        let slowest = if goal.channel <= LAST_2GHZ { 0 } else { 4 };
        let rate = if data { self.pace.borrow().rate() } else { slowest };
        let short = goal.peer.is_some_and(|p| p.short_preamble);
        let (kind, index) = match rate {
            0 => (0, 0),
            1..=3 => (0, rate as u16 | if short { 8 } else { 0 }),
            4..=11 => (1, rate as u16 - 4),
            _ => (2, (rate - MCS0) as u16),
        };
        let w = &mut to[4..HEAD];
        let shift = if self.model == Model::Mt7601 { 14 } else { 13 };
        w[2..4].copy_from_slice(&(kind << shift | index).to_le_bytes());
        w[4] = !group as u8;
        w[5] = if data { ENTRY } else { 0xFF };
        w[6..8].copy_from_slice(&(f.len() as u16).to_le_bytes());
        if self.model == Model::Mt7601 {
            // It waits for its turn.
            w[1] = 3;
        } else {
            w[17] = match self.chip.get() & 0xFFFF {
                0x33.. => 0x13,
                0x22.. if kind < 2 => 0x93,
                _ => 0,
            };
        }
        to[HEAD..HEAD + head].copy_from_slice(&f[..head]);
        to[HEAD + head + pad..HEAD + pad + f.len()].copy_from_slice(&f[head..]);
        // How long the answer keeps the air busy; with 802.11n the chip knows.
        if !group && kind < 2 {
            to[HEAD + 2..HEAD + 4].copy_from_slice(&answer_time(rate, short).to_le_bytes());
        }
        Some(len)
    }

    /// Bytes from the pipe of the frames: `f` gets each frame, without its
    /// checksum, how loud it was in dBm, and the channel.
    pub fn heard(&self, mut b: &mut [u8], mut f: impl FnMut(&mut [u8], i8, u8)) {
        let on = self.on.get();
        let about = if self.model == Model::Mt7601 { 28 } else { 32 };
        while b.len() >= 4 + about + 4 {
            let n = (le32(b, 0) & 0x3FFF) as usize;
            if n < about || n % 4 != 0 || 4 + n + 4 > b.len() {
                return;
            }
            let (one, rest) = core::mem::take(&mut b).split_at_mut(4 + n + 4);
            b = rest;
            let (w, m) = one[4..4 + n].split_at_mut(about);
            let what = le32(w, 0);
            let len = if self.model == Model::Mt7601 { le32(w, 1) >> 16 & 0xFFF } else { le32(w, 1) >> 16 & 0x3FFF } as usize;
            // Broken, or opened with a key that the chip was never given.
            if on == 0 || what & (7 << 8 | 1 << 16) != 0 || !(10..=FRAME_MAX).contains(&len) {
                continue;
            }
            let mut from = 0;
            if what & 1 << 14 != 0 {
                let Some(head) = head_len(m).filter(|n| *n <= len) else { continue };
                if len + 2 > m.len() {
                    continue;
                }
                m.copy_within(..head, 2);
                from = 2;
            }
            let Some(m) = m.get_mut(from..from + len) else { continue };
            let gain = self.gain.get();
            let dbm = if self.model == Model::Mt7601 {
                -12 - gain[0] as i32 - w[12] as i32
            } else {
                (0..2).map(|i| w[12 + i] as i8 as i32 + gain[i] as i32).max().unwrap_or(-95)
            };
            let dbm = dbm.clamp(-100, -1);
            if self.have.get().and_then(|g| g.peer).is_some_and(|p| m.get(10..16) == Some(&p.bssid[..])) {
                self.loud.set(Some(self.loud.get().map_or(dbm, |l| (l * 7 + dbm) / 8)));
            }
            f(m, dbm as i8, on);
        }
    }

    /// For the log, when it stopped.
    pub fn report(&self, out: &mut dyn Write) {
        let (reg, v) = self.last.get();
        let _ = write!(out, "at \"{}\", chip {:08x}, register {:08x} was {:x}", self.step.get(), self.chip.get(), reg, v);
    }

    // What `run` calls. After a fault nothing is sent any more, and reads
    // give 0: only `good` has to be looked at, before what was read counts.

    fn good(&self) -> bool {
        self.fault.get().is_none()
    }

    fn fail(&self, why: &'static str) {
        if self.good() {
            self.fault.set(Some(why));
        }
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
        let which = if reg & CFG != 0 {
            0x47
        } else if reg & ROM != 0 {
            9
        } else {
            7
        };
        if !self.ask(Op::Ask((0xC0, which, (reg >> 16) as u16 & 0x3FFF, reg as u16), 4)).await {
            return 0;
        }
        let v = le32(&self.io.borrow().b, 0);
        self.last.set((reg, v));
        v
    }

    /// A register written in halves, each the request's value.
    async fn halves(&self, which: u8, reg: u32, v: u32) {
        self.ask(Op::Ask((0x40, which, v as u16, reg as u16), 0)).await;
        self.ask(Op::Ask((0x40, which, (v >> 16) as u16, reg as u16 + 2), 0)).await;
    }

    /// Up to 64 bytes, whole words, from this register on.
    async fn put(&self, reg: u32, b: &[u8]) {
        let which = if reg & CFG != 0 { 0x46 } else { 6 };
        self.io.borrow_mut().b[..b.len()].copy_from_slice(b);
        self.ask(Op::Ask((0x40, which, (reg >> 16) as u16 & 0x3FFF, reg as u16), b.len())).await;
    }

    async fn w(&self, reg: u32, v: u32) {
        if self.model == Model::Mt7601 && reg & CFG == 0 {
            return self.halves(2, reg, v).await;
        }
        self.put(reg, &v.to_le_bytes()).await
    }

    /// `v` in so many registers.
    async fn fill(&self, reg: u32, count: u32, v: u32) {
        if self.model == Model::Mt7601 {
            for i in 0..count {
                self.w(reg + 4 * i, v).await;
            }
            return;
        }
        let one = v.to_le_bytes();
        for i in (0..count).step_by(16) {
            let b: [u8; 64] = core::array::from_fn(|k| one[k % 4]);
            self.put(reg + 4 * i, &b[..4 * 16.min(count - i) as usize]).await;
        }
    }

    /// Clears the bits `off`, sets the bits `on`.
    async fn m(&self, reg: u32, off: u32, on: u32) {
        let v = self.r(reg).await;
        self.w(reg, v & !off | on).await
    }

    /// Puts `v` where the bits of `mask` are.
    async fn field(&self, reg: u32, mask: u32, v: u32) {
        self.m(reg, mask, v << mask.trailing_zeros() & mask).await
    }

    /// Whether `ok` is true of the register within `ms`.
    async fn until(&self, reg: u32, ms: u64, ok: impl Fn(u32) -> bool) -> bool {
        let end = self.now.get() + ms;
        loop {
            let v = self.r(reg).await;
            if !self.good() {
                return false;
            }
            if ok(v) {
                return true;
            }
            if self.now.get() > end {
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
        let until = self.now.get() + us as u64 / 1000 + 1;
        while self.now.get() < until && self.good() {
            rest().await;
        }
    }

    /// How long the file is. None: it is not there or damaged, and that is
    /// the fault.
    async fn finds(&self, name: &'static str) -> Option<usize> {
        if !self.ask(Op::Length(name)).await {
            return None;
        }
        let (got, len) = {
            let io = self.io.borrow();
            (io.len, le32(&io.b, 0) as usize)
        };
        if got < 4 {
            self.lacks.set(Some(name));
            self.fail("its program is not on the disk");
        } else if len == 0 {
            self.fail("its program's file is damaged");
        }
        self.good().then_some(len)
    }

    /// A part of a file; false if that is not all there.
    async fn file(&self, name: &'static str, at: usize, to: &mut [u8]) -> bool {
        if !self.ask(Op::File(name, at as u32)).await {
            return false;
        }
        let io = self.io.borrow();
        if io.len < to.len() {
            self.fail("its program's file is damaged");
            return false;
        }
        to.copy_from_slice(&io.b[..to.len()]);
        true
    }

    /// Bytes `at` on of the file, `len` of them, to the chip's memory from
    /// `to` on.
    async fn load(&self, name: &'static str, at: usize, len: usize, to: u32) -> bool {
        for i in (0..len).step_by(PIECE) {
            let n = PIECE.min(len - i);
            let whole = n.next_multiple_of(4);
            let mut b = [0; CHUNK];
            if !self.file(name, at + i, &mut b[4..4 + n]).await {
                return false;
            }
            let (addr, size) = (to + i as u32, (whole as u32) << 16);
            if self.model == Model::Mt7601 {
                b[..4].copy_from_slice(&(whole as u32 | 2 << 27).to_le_bytes());
                self.w(CFG | WINDOW, addr).await;
                self.w(CFG | LENGTH, size).await;
            } else {
                b[..4].copy_from_slice(&(n as u32 | 2 << 27 | 1 << 30).to_le_bytes());
                self.halves(0x42, WINDOW, addr).await;
                self.halves(0x42, LENGTH, size).await;
            }
            self.bulk(&b[..4 + whole + 4]).await;
            let v = self.r(WRITTEN).await;
            if self.model == Model::Mt7601 {
                self.w(WRITTEN, v).await;
            } else {
                self.w(WRITTEN, v.wrapping_add(1)).await;
                self.wait(5000).await;
            }
        }
        self.good()
    }

    async fn bulk(&self, b: &[u8]) {
        self.io.borrow_mut().b[..b.len()].copy_from_slice(b);
        self.ask(Op::Bulk(b.len())).await;
    }

    /// A command to the chip's program; with `answer`, whether it said that
    /// it is done.
    async fn command(&self, which: u8, words: &[u32], answer: bool) -> bool {
        let seq = if answer { self.seq.get() % 15 + 1 } else { 0 };
        let mut b = [0; 4 + 16 + 4];
        let len = 4 * words.len();
        b[..4].copy_from_slice(&(len as u32 | (seq as u32) << 16 | (which as u32) << 20 | 2 << 27 | 1 << 30).to_le_bytes());
        b[4..].chunks_exact_mut(4).zip(words).for_each(|(b, w)| b.copy_from_slice(&w.to_le_bytes()));
        self.answer.set(None);
        self.bulk(&b[..4 + len + 4]).await;
        if !answer {
            return self.good();
        }
        self.seq.set(seq | 0x80);
        let end = self.now.get() + 1500;
        let mut done = false;
        while !done && self.good() && self.now.get() <= end {
            rest().await;
            done = self.answer.take() == Some((seq, 0));
        }
        self.seq.set(seq);
        done
    }

    /// A calibration, by its number.
    async fn calibrate(&self, which: u32, how: u32) -> bool {
        self.command(31, &[which, how], self.model == Model::Mt7612).await
    }

    /// Both need this before the first command: their pipes for the program.
    async fn opens(&self) {
        self.w(0x800, 1).await;
        self.w(0x9A0, 0x40_0230).await;
        self.w(0x9A4, 1).await;
    }

    async fn address(&self, reg: u32, a: &Mac, more: u32) {
        self.w(reg, le32(a, 0)).await;
        self.w(reg + 4, a[4] as u32 | (a[5] as u32) << 8 | more).await;
    }

    /// How the frames got through since the last time, for their speed.
    async fn counted(&self) {
        let lost = self.r(SENT).await & 0xFFFF;
        let v = self.r(SENT + 4).await;
        self.r(SENT + 8).await;
        let again = (v >> 16) + lost;
        self.pace.borrow_mut().count(again + (v & 0xFFFF), again);
    }
}

/// How long the head of frame `f` is.
fn head_len(f: &[u8]) -> Option<usize> {
    let (kind, flags) = (*f.first()?, *f.get(1)?);
    Some(match kind >> 2 & 3 {
        2 => 24 + if flags & 3 == 3 { 6 } else { 0 } + if kind & 0x80 != 0 { 2 + if flags & 0x80 != 0 { 4 } else { 0 } } else { 0 },
        // Those of control are never padded.
        1 => return None,
        _ => 24 + if flags & 0x80 != 0 { 4 } else { 0 },
    })
}

/// The pause and the answer to a frame at this rate, in µs.
fn answer_time(rate: u8, short: bool) -> u16 {
    match rate {
        0 => 314,
        1 => if short { 162 } else { 258 },
        2 => if short { 127 } else { 223 },
        3 => if short { 117 } else { 213 },
        4 | 5 => 60,
        6 | 7 => 48,
        _ => 44,
    }
}

enum Chip {
    A(m7601::Chip),
    B(m7612::Chip),
}

/// The chip's life, from the power on: it ends with a fault.
pub fn run(b: &Bus) -> impl Future<Output = ()> + '_ {
    async move {
        let (mut chip, mac) = match b.model {
            Model::Mt7601 => {
                let Some(c) = m7601::Chip::start(b).await else { return };
                let mac = c.mac;
                (Chip::A(c), mac)
            }
            Model::Mt7612 => {
                let Some(c) = m7612::Chip::start(b).await else { return };
                let mac = c.mac();
                (Chip::B(c), mac)
            }
        };
        if b.good() {
            b.at("the radio");
            b.mac.set(mac);
        }
        work(b, &mut chip).await;
    }
}

/// Whether a chip may have this address; if not, that is the fault.
fn proper(b: &Bus, mac: &Mac) -> bool {
    if is_group(mac) || *mac == [0; 6] {
        b.fail("its address is not one");
    }
    b.good()
}

/// Between two looks at how the frames get through (ms).
const CARE: u64 = 1000;

async fn work(b: &Bus, chip: &mut Chip) {
    let mut cared = b.now.get();
    while b.good() {
        let have = b.have.get();
        let Some(goal) = b.want.get() else {
            rest().await;
            continue;
        };
        if have == Some(goal) {
            if goal.peer.is_some() && b.now.get() > cared + CARE {
                cared = b.now.get();
                b.counted().await;
                if let Chip::B(c) = chip {
                    c.care(b).await;
                }
            }
            rest().await;
            continue;
        }
        let known = have.and_then(|h| h.peer);
        // The MT7612 measures itself only where it is to stay.
        let whole = goal.peer.is_none() || if let Chip::B(c) = chip { c.whole } else { true };
        if have.map(|h| h.channel) != Some(goal.channel) || !whole {
            b.have.set(None);
            b.on.set(0);
            match chip {
                Chip::A(c) => c.tune(b, goal.channel).await,
                Chip::B(c) => c.tune(b, goal.channel, goal.peer.is_none()).await,
            }
            b.on.set(goal.channel);
        }
        if known.map(|p| p.bssid) != goal.peer.map(|p| p.bssid) {
            b.loud.set(None);
        }
        match (goal.peer, &mut *chip) {
            (Some(p), Chip::A(c)) => c.join(b, &p).await,
            (Some(p), Chip::B(c)) => c.join(b, &p).await,
            (None, Chip::A(c)) if known.is_some() => c.leave(b).await,
            (None, Chip::B(c)) if known.is_some() => c.leave(b).await,
            _ => {}
        }
        if let Some(p) = goal.peer.filter(|p| known.map(|k| (k.bssid, k.ht, k.rates)) != Some((p.bssid, p.ht, p.rates))) {
            let bits = rate_bits(&p);
            // 5 GHz begins with 6 Mbit/s.
            let bits = if goal.channel <= LAST_2GHZ { bits } else { bits & !0xF | 1 << 4 };
            b.pace.borrow_mut().start(bits);
        }
        if b.good() {
            b.have.set(Some(goal));
        }
    }
}
