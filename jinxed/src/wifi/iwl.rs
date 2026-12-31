//! Intel's Wi-Fi cards inside PCs: AX200, AX201, AX210, AX211 and their
//! kin, and those before them (`old`). The card runs Intel's program (`file`), which is asked by messages
//! (`ask`) and answers through the ring that brings what is heard; it goes to
//! the channels itself and does the timing. Whoever uses this calls `tick`
//! often: nothing waits longer than a few milliseconds.
//!
//! The protection of WPA stays with the station: the card is told to leave
//! the frames as they are, and has no key.
//! Those of the 7000s and 8000s hear blocks of frames, two streams with two
//! antennas (the station's `blocks` puts them in order), on 40 and 80 MHz of
//! 802.11n and 802.11ac where the access point has them.
//! shortcut: all others hear, and all send, one frame at a time (some 20
//! Mb/s), on 20 MHz of 802.11n: that when there is a card to try it on.
//!
//! Written after OpenBSD's if_iwx.c and if_iwxreg.h, whose notices are:
//!
//! Copyright (c) 2014, 2016 genua gmbh <info@genua.de>
//!   Author: Stefan Sperling <stsp@openbsd.org>
//! Copyright (c) 2014 Fixup Software Ltd.
//! Copyright (c) 2017, 2019, 2020 Stefan Sperling <stsp@openbsd.org>
//! Copyright (c) 2007-2010 Damien Bergamini <damien.bergamini@free.fr>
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
//! The parts of it from Intel's iwlwifi (dual licensed GPLv2 and BSD; here
//! under the BSD licence):
//!
//! Copyright(c) 2013 - 2014 Intel Mobile Communications GmbH
//! Copyright(c) 2016 - 2017 Intel Deutschland GmbH
//! Copyright(c) 2005 - 2014, 2018 - 2019 Intel Corporation
//! All rights reserved.
//!
//! Redistribution and use in source and binary forms, with or without
//! modification, are permitted provided that the following conditions are
//! met:
//!  * Redistributions of source code must retain the above copyright notice,
//!    this list of conditions and the following disclaimer.
//!  * Redistributions in binary form must reproduce the above copyright
//!    notice, this list of conditions and the following disclaimer in the
//!    documentation and/or other materials provided with the distribution.
//!  * Neither the name Intel Corporation nor the names of its contributors
//!    may be used to endorse or promote products derived from this software
//!    without specific prior written permission.
//!
//! THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS
//! IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO,
//! THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR
//! PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER OR
//! CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL,
//! EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO,
//! PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR
//! PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF
//! LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING
//! NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
//! SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

use core::cell::{Cell, RefCell};
use core::fmt::Arguments;
use core::future::{poll_fn, Future};
use core::pin::Pin;
use core::sync::atomic::{fence, Ordering};
use core::task::{Context, Poll, Waker};

use super::frame::{self, element, is_group, Head, ALL_RATES, LAST_2GHZ};
use super::station::{Block, Peer, Radio, LANES};
use super::Mac;
use crate::device::Regs;
use crate::memory::PAGE;

mod air;
mod boot;
mod file;
mod old;

pub use boot::{chip, name};

/// What the card's driver needs of the PC, with the card's registers.
pub trait Host: Regs {
    /// `n` pages of zeros in a row below 4 GiB, for good.
    fn pages(&self, n: u64) -> Option<u64>;
    /// Whether the card may reach the memory.
    fn master(&self, on: bool);
    /// Whether the firmware lets the card say how long it can wait (LTR).
    fn ltr(&self) -> bool;
    /// Bytes of a file of Intel's from `at` on: how many came. None: it is
    /// not there.
    fn file(&self, name: &str, at: u32, to: &mut [u8]) -> Option<usize>;
    /// A line for the log.
    fn say(&self, line: Arguments);
    fn strong(&self) -> bool;
    fn random(&self, to: &mut [u8]);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Starting,
    Works,
    /// Nobody wants it now.
    Off,
    /// A switch of the PC, or a key, keeps it silent.
    Switch,
    NoFile(&'static str),
    Unknown,
    Broken(&'static str),
}

/// Why the card's life ended.
#[derive(Clone, Copy, Debug)]
enum Stop {
    Off,
    Switch,
    NoFile(&'static str),
    Unknown,
    Fault(&'static str),
}

type Did<T = ()> = Result<T, Stop>;

/// Which of the two ways to talk to the card, and what its files are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chip {
    /// AX210 and later.
    third: bool,
    /// Before Wi-Fi 6: 7, 8 or 9 thousand; else 0.
    old: u8,
    /// The first two of the old ones.
    first: bool,
    program: &'static str,
    /// The data the makers of PCs have for the radio, "" without.
    pnvm: &'static str,
    soc: boot::Soc,
    /// One antenna of two at a time.
    turns: bool,
    rev: u32,
    rf: u32,
}

/// The channel and the access point asked for.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Goal {
    channel: u8,
    peer: Option<Peer>,
}

/// The access point the card knows, and how much of it.
#[derive(Clone, Copy)]
struct Joined {
    channel: u8,
    peer: Peer,
    /// The card chooses the speed.
    settled: bool,
}

/// A lane of blocks of frames: what the station wants, what the card has, and
/// the number of the last wish and of the last one told.
#[derive(Clone, Copy)]
struct Blocks {
    want: Option<Block>,
    have: Option<Block>,
    asked: u32,
    told: u32,
}

/// What the station asks for on the channel: the card asks itself.
struct Asked {
    names: [(u8, [u8; super::MAX_NAME]); ASK_MAX],
    n: usize,
    /// The rest of a request, after its name.
    more: [u8; 128],
    len: usize,
}

const ASK_MAX: usize = 8;

/// The channels the card's own memory has flags for, in its order.
const CHANNELS: [u8; 51] = {
    let mut c = [0; 51];
    let mut i = 0;
    while i < 51 {
        c[i] = if i < 14 { i as u8 + 1 } else if i < 42 { 36 + 4 * (i as u8 - 14) } else { 149 + 4 * (i as u8 - 42) };
        i += 1;
    }
    c
};

// The memory the card and jinxed share, in pages from its start on.
const RX: usize = 512;
const RX_FREE: u64 = RX as u64;
const RX_USED: u64 = RX_FREE + 2;
const RX_STATUS: u64 = RX_USED + 4;
const COMMANDS: u64 = RX_STATUS + 1;
const COMMAND: u64 = COMMANDS + 16;
const QUEUE: u64 = COMMAND + 1;
const LENGTHS: u64 = QUEUE + 16;
const CONTEXT: u64 = LENGTHS + 1;
const SCRATCH: u64 = CONTEXT + 1;
const INFO: u64 = SCRATCH + 1;
const LOADER: u64 = INFO + 1;
const FRAMES: u64 = LOADER + LOADER_PAGES;
const LOADER_PAGES: u64 = 8;
const PAGES: u64 = FRAMES + (SLOTS * SLOT) as u64 / PAGE;

/// Frames on their way: half of the slots, so that none is written while the
/// card still reads it.
const SLOTS: usize = 64;
const SLOT: usize = 2048;
const FLYING: u16 = 32;
/// Descriptors of a ring, 256 bytes each.
const RING: u16 = 256;
const RX_SIZE: usize = 4096;

// Registers.
const IF_CONFIG: u64 = 0x000;
const COALESCING: u64 = 0x004;
const INT: u64 = 0x008;
const INT_MASK: u64 = 0x00C;
const FH_INT: u64 = 0x010;
const RESET: u64 = 0x020;
const GP: u64 = 0x024;
const HW_REV: u64 = 0x028;
const RF_ID: u64 = 0x09C;
const WRITE_AT: u64 = 0x460;
const RX_WRITE_AT: u64 = 0x1C80;

const INT_ALIVE: u32 = 1;
/// A part of an old one's program was copied.
const INT_COPIED: u32 = 1 << 27;
const INT_ERROR: u32 = 1 << 25 | 1 << 29;
const GP_AWAKE: u32 = 1;
const GP_ACCESS: u32 = 1 << 3;
const GP_ASLEEP: u32 = 1 << 4;
/// Set while the switch lets the radio on.
const GP_SWITCH: u32 = 1 << 27;

/// A message's group and number.
const fn id(group: u16, cmd: u16) -> u16 {
    group << 8 | cmd
}

const ALIVE: u16 = 0x01;
const ERROR: u16 = 0x02;
const INIT_DONE: u16 = 0x04;
const PHY: u16 = 0x08;
const SCAN_CONFIG: u16 = 0x0C;
const SCAN: u16 = 0x0D;
const SCAN_DONE: u16 = 0x0F;
const STATION: u16 = 0x18;
const NO_STATION: u16 = 0x19;
const SEND: u16 = 0x1C;
const FLUSH: u16 = 0x1E;
const MAC: u16 = 0x28;
const BINDING: u16 = 0x2B;
const PHY_CONFIG: u16 = 0x6A;
const POWER: u16 = 0x77;
const ANTENNAS: u16 = 0x98;
const BLUETOOTH: u16 = 0x9B;
const MAC_POWER: u16 = 0xA9;
const HEARD: u16 = 0xC1;
const COUNTRY: u16 = 0xC8;
const GROUPS: u16 = 0xD0;
const BUFFERS: u16 = 0xD1;
const BEACONS: u16 = 0xD2;
const LTR: u16 = 0xEE;
const SOC: u16 = id(2, 1);
const INIT: u16 = id(2, 3);
const GUARD: u16 = id(3, 5);
const GUARDED: u16 = id(3, 0xFB);
const HEAT: u16 = id(4, 4);
const TOO_HOT: u16 = id(4, 0xFE);
const CHAINS: u16 = id(5, 8);
const RATES: u16 = id(5, 0x0F);
const QUEUES: u16 = id(5, 0x17);
const NVM_DONE: u16 = id(12, 0);
const NVM: u16 = id(12, 2);
const PNVM_DONE: u16 = id(12, 0xFE);

// What came, in `Card::came`.
const C_ALIVE: u32 = 1;
const C_INIT: u32 = 2;
const C_PNVM: u32 = 4;
const C_SCAN: u32 = 8;
const C_LEARNT: u32 = 16;
const C_COPIED: u32 = 32;

/// How long an answer may take (ms).
const PATIENCE: u64 = 2000;
/// How often the card starts again after a fault, until it is left alone.
const TRIES: u32 = 5;

pub struct Card<H> {
    pub h: H,
    id: u16,
    now: Cell<u64>,
    wanted: Cell<bool>,
    state: Cell<State>,
    /// How often its program started.
    lives: Cell<u32>,
    chip: Cell<Option<Chip>>,
    /// Its program runs, or is on its way.
    awake: Cell<bool>,
    mem: Cell<u64>,
    /// Where its program lies, the data for its radio, and the unpacked
    /// file: pages.
    room: [Cell<(u64, u64)>; 3],
    /// The file unpacked there: its name and length.
    unpacked: Cell<(&'static str, u32)>,
    mac: Cell<Mac>,
    fault: Cell<Option<&'static str>>,
    came: Cell<u32>,
    alive: RefCell<[u8; 144]>,
    /// The commands sent, and the last one.
    commands: Cell<u16>,
    last: Cell<u16>,
    answered: Cell<bool>,
    answer: RefCell<([u8; 2056], usize)>,
    rx: Cell<usize>,
    /// The queue for frames: its number, 0 for none; the next descriptor, and
    /// the first one still on its way; since when it does not move.
    queue: Cell<u8>,
    head: Cell<u16>,
    tail: Cell<u16>,
    since: Cell<u64>,
    /// Bits of antennas to send and hear with.
    antennas: Cell<(u8, u8)>,
    /// Of `CHANNELS`: which there are, and where one may ask.
    channels: Cell<(u64, u64)>,
    /// And where there are 40 MHz, and 80.
    wide: Cell<(u64, u64)>,
    goal: Cell<Option<Goal>>,
    have: Cell<Option<Goal>>,
    left: Cell<bool>,
    joined: Cell<Option<Joined>>,
    /// The card stays on the channel, for an answer.
    guarded: Cell<bool>,
    asked: RefCell<Asked>,
    blocks: [Cell<Blocks>; LANES],
    /// It failed with an access point of 802.11n: from now on without blocks
    /// of frames and second stream, in case it was them.
    plain: Cell<bool>,
    /// The same with a wide channel, which is tried without first; and the
    /// last access point of which nothing came on one.
    narrow: Cell<bool>,
    deaf: Cell<Option<Mac>>,
    /// Since when the channel is wide, the frames with text that went out,
    /// and whether one came for this PC alone.
    quiet: Cell<(u64, u32, bool)>,
    /// It has one stream, whatever its antennas are.
    lone: Cell<bool>,
    /// The access point's last beacon: its clock, the card's, and the beacons
    /// until and between the ones that announce frames for all.
    beacon: Cell<(u64, u32, u8, u8)>,
    /// The last frame's number and kind, against copies.
    copy: Cell<(u16, u8)>,
    // Of the old ones: whether it follows a country's rules, and has 5 GHz.
    lawful: Cell<bool>,
    five: Cell<bool>,
    /// 802.11ac.
    ac: Cell<bool>,
    /// The number of its stay on the access point's channel.
    event: Cell<u32>,
    /// The signal, channel and time of the frame that comes next.
    last_heard: Cell<(i8, u8, u32)>,
    /// And its speed.
    last_speed: Cell<u32>,
    /// Where in the list of speeds it starts, the frames that went well since
    /// and those it takes for a step up; and what the card knows of it.
    pace: Cell<(u8, u8, u8)>,
    paced: Cell<u8>,
    /// For the report.
    tally: Cell<Tally>,
}

/// What the card did, counted: no names and no addresses.
#[derive(Clone, Copy)]
struct Tally {
    listened: u32,
    heard: u32,
    best: i8,
    damaged: u32,
    sent: u32,
    lost: u32,
    /// Of the last one lost.
    status: u8,
    /// The widest and fastest that came for this PC: width (0: 20 MHz, 1: 40,
    /// 2: 80), streams, speed.
    fast: (u8, u8, u8),
}

impl Tally {
    const NONE: Tally = Tally { listened: 0, heard: 0, best: -128, damaged: 0, sent: 0, lost: 0, status: 0, fast: (0, 0, 0) };
}

/// A message's text.
struct Body {
    b: [u8; 160],
    len: usize,
}

impl Body {
    fn new() -> Body {
        Body { b: [0; 160], len: 0 }
    }

    fn put(&mut self, b: &[u8]) -> &mut Body {
        self.b[self.len..self.len + b.len()].copy_from_slice(b);
        self.len += b.len();
        self
    }

    fn words(&mut self, w: &[u32]) -> &mut Body {
        for w in w {
            self.put(&w.to_le_bytes());
        }
        self
    }

    fn half(&mut self, w: &[u16]) -> &mut Body {
        for w in w {
            self.put(&w.to_le_bytes());
        }
        self
    }

    fn zeros(&mut self, n: usize) -> &mut Body {
        self.len += n;
        self
    }

    fn get(&self) -> &[u8] {
        &self.b[..self.len]
    }
}

/// Until the next `tick`.
async fn rest() {
    let mut done = false;
    poll_fn(|_| if core::mem::replace(&mut done, true) { Poll::Ready(()) } else { Poll::Pending }).await
}

fn le16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(*b.get(at..)?.first_chunk()?))
}

fn le32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*b.get(at..)?.first_chunk()?))
}

/// Writes to memory shared with the card.
fn put(at: u64, b: &[u8]) {
    // SAFETY: the callers stay in frames of the card's that are never freed.
    unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), at as *mut u8, b.len()) }
}

fn clear(at: u64, len: usize) {
    // SAFETY: as above.
    unsafe { core::ptr::write_bytes(at as *mut u8, 0, len) }
}

impl<H: Host> Card<H> {
    pub const fn new(h: H, id: u16) -> Card<H> {
        Card {
            h,
            id,
            now: Cell::new(0),
            wanted: Cell::new(false),
            state: Cell::new(State::Starting),
            lives: Cell::new(0),
            chip: Cell::new(None),
            awake: Cell::new(false),
            mem: Cell::new(0),
            room: [const { Cell::new((0, 0)) }; 3],
            unpacked: Cell::new(("", 0)),
            mac: Cell::new([0; 6]),
            fault: Cell::new(None),
            came: Cell::new(0),
            alive: RefCell::new([0; 144]),
            commands: Cell::new(0),
            last: Cell::new(0),
            answered: Cell::new(true),
            answer: RefCell::new(([0; 2056], 0)),
            rx: Cell::new(0),
            queue: Cell::new(0),
            head: Cell::new(0),
            tail: Cell::new(0),
            since: Cell::new(0),
            antennas: Cell::new((1, 1)),
            channels: Cell::new((0, 0)),
            wide: Cell::new((0, 0)),
            goal: Cell::new(None),
            have: Cell::new(None),
            left: Cell::new(false),
            joined: Cell::new(None),
            guarded: Cell::new(false),
            asked: RefCell::new(Asked { names: [(0, [0; 32]); ASK_MAX], n: 0, more: [0; 128], len: 0 }),
            blocks: [const { Cell::new(Blocks { want: None, have: None, asked: 0, told: 0 }) }; LANES],
            plain: Cell::new(false),
            narrow: Cell::new(false),
            deaf: Cell::new(None),
            quiet: Cell::new((0, 0, false)),
            lone: Cell::new(false),
            beacon: Cell::new((0, 0, 0, 0)),
            copy: Cell::new((0, 0)),
            lawful: Cell::new(false),
            five: Cell::new(false),
            ac: Cell::new(false),
            event: Cell::new(0),
            last_heard: Cell::new((-100, 0, 0)),
            last_speed: Cell::new(0),
            pace: Cell::new((0, 0, 0)),
            paced: Cell::new(0),
            tally: Cell::new(Tally::NONE),
        }
    }

    pub fn state(&self) -> State {
        self.state.get()
    }

    /// Its address, and how often it started, once it did.
    pub fn who(&self) -> Option<(Mac, u32)> {
        (self.mac.get() != [0; 6]).then(|| (self.mac.get(), self.lives.get()))
    }

    /// Whether it is needed: it uses no power else.
    pub fn want(&self, on: bool) {
        self.wanted.set(on);
    }

    /// The card's time, once a tick at least; `life` is `run`'s, of this
    /// card. `heard` gets the frames, their signal and channel.
    pub fn tick(&self, now: u64, mut life: Pin<&mut dyn Future<Output = ()>>, heard: &mut dyn FnMut(&mut [u8], i8, u8)) {
        self.now.set(now);
        // An answer takes much less than a tick: the next question goes at
        // once then.
        for _ in 0..16 {
            self.hear(heard);
            if life.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_ready() || self.answered.get() {
                return;
            }
            if !self.h.until(200, || self.heard_to() != self.rx.get()) {
                return;
            }
        }
    }

    /// At once: before a sleep of the PC. Its life starts anew then.
    pub fn stop(&self) {
        self.state.set(State::Starting);
        if self.awake.get() {
            self.halt();
        }
    }

    fn count(&self, f: impl FnOnce(&mut Tally)) {
        let mut t = self.tally.get();
        f(&mut t);
        self.tally.set(t);
    }

    fn fail(&self, why: &'static str) {
        if self.fault.get().is_none() {
            self.fault.set(Some(why));
        }
    }

    /// An error if the card's life is to end.
    fn check(&self) -> Did {
        if let Some(why) = self.fault.get() {
            return Err(Stop::Fault(why));
        }
        if !self.wanted.get() {
            return Err(Stop::Off);
        }
        if self.h.r32(GP) & GP_SWITCH == 0 {
            return Err(Stop::Switch);
        }
        Ok(())
    }

    /// Waits for `done`, `ms` at most: whether it came.
    async fn wait(&self, ms: u64, mut done: impl FnMut() -> bool) -> Did<bool> {
        let until = self.now.get() + ms;
        loop {
            self.check()?;
            if done() {
                return Ok(true);
            }
            if self.now.get() > until {
                return Ok(false);
            }
            rest().await;
        }
    }

    fn at(&self, page: u64) -> u64 {
        self.mem.get() + page * PAGE
    }

    /// The descriptor `i` of the ring at `ring`, for these parts.
    fn describe(&self, ring: u64, i: u16, parts: &[(u64, usize)]) {
        if self.old() != 0 {
            let at = self.at(ring) + (i % RING) as u64 * 128;
            clear(at, 128);
            put(at + 3, &[parts.len() as u8]);
            for (k, (from, len)) in parts.iter().enumerate() {
                put(at + 4 + 6 * k as u64, &(*from as u32).to_le_bytes());
                put(at + 8 + 6 * k as u64, &((*len as u16) << 4).to_le_bytes());
            }
            return;
        }
        let at = self.at(ring) + (i % RING) as u64 * 256;
        clear(at, 256);
        for (k, (from, len)) in parts.iter().enumerate() {
            put(at + 2 + 10 * k as u64, &(*len as u16).to_le_bytes());
            put(at + 4 + 10 * k as u64, &from.to_le_bytes());
        }
        put(at, &(parts.len() as u16).to_le_bytes());
    }

    /// Sends the message `cmd` with this text; `done` waits for its answer.
    fn post(&self, cmd: u16, text: &[u8]) {
        let i = self.commands.get();
        let at = self.at(COMMAND);
        if self.old() != 0 {
            // Messages without a group have a shorter head.
            let head = if cmd >> 8 == 0 { 4 } else { 8 };
            let len = text.len().min(PAGE as usize - 8);
            if head == 4 {
                put(at, &[cmd as u8, 0, i as u8, 0]);
            } else {
                put(at, &[cmd as u8, (cmd >> 8) as u8, i as u8, 0, len as u8, (len >> 8) as u8, 0, 0]);
            }
            put(at + head, &text[..len]);
            self.describe(COMMANDS, i, &[(at, head as usize + len)]);
            self.length_old(0, i, 0);
            return self.go(cmd, i);
        }
        // The old numbers only count as of group 1 now, but for the answers.
        let group = ((cmd >> 8) as u8).max(1);
        // The one message whose text's version the card asks for.
        let version = if cmd == CHAINS { 2 } else { 0 };
        let len = text.len().min(PAGE as usize - 8);
        put(at, &[cmd as u8, group, i as u8, 0, len as u8, (len >> 8) as u8, 0, version]);
        put(at + 8, &text[..len]);
        let first = (8 + len).min(FIRST);
        self.describe(COMMANDS, i, &[(at, first), (at + FIRST as u64, 8 + len - first)][..1 + (len + 8 > FIRST) as usize]);
        self.go(cmd, i);
    }

    fn go(&self, cmd: u16, i: u16) {
        self.last.set(cmd);
        self.answered.set(false);
        self.commands.set(i.wrapping_add(1) & self.wrap());
        fence(Ordering::SeqCst);
        self.h.w32(WRITE_AT, self.commands.get() as u32);
    }

    /// Where the count of a ring's descriptors starts again.
    fn wrap(&self) -> u16 {
        if self.chip.get().is_some_and(|c| c.third) { 0xFFFF } else { RING - 1 }
    }

    async fn done(&self) -> Did {
        if !self.wait(PATIENCE, || self.answered.get()).await? {
            self.fail("a command was not answered");
        }
        self.check()
    }

    async fn ask(&self, cmd: u16, text: &[u8]) -> Did {
        self.post(cmd, text);
        self.done().await
    }

    /// `ask`, for a command that is answered with whether it was done.
    async fn must(&self, cmd: u16, text: &[u8], good: u32) -> Did {
        self.ask(cmd, text).await?;
        let got = self.word(0).unwrap_or(!0) & 0xFF;
        if got != good {
            self.fail("it refused a command");
        }
        self.check()
    }

    /// A word of the last answer.
    fn word(&self, at: usize) -> Option<u32> {
        let a = self.answer.borrow();
        le32(&a.0[..a.1], at)
    }

    /// How far the card is in the ring of what it brings.
    fn heard_to(&self) -> usize {
        // SAFETY: the card's own memory, for good.
        let n = unsafe { core::ptr::read_volatile(self.at(RX_STATUS) as *const u16) };
        n as usize % self.places()
    }

    /// The buffers of the ring of what the card brings.
    fn places(&self) -> usize {
        if matches!(self.old(), 7 | 8) { 256 } else { RX }
    }

    /// What the card brought.
    fn hear(&self, heard: &mut dyn FnMut(&mut [u8], i8, u8)) {
        if !self.awake.get() || self.fault.get().is_some() {
            return;
        }
        let int = self.h.r32(INT);
        if int == !0 {
            return self.fail("it does not answer any more");
        }
        if int != 0 {
            self.h.w32(INT, int);
        }
        if int & INT_COPIED != 0 {
            self.came.set(self.came.get() | C_COPIED);
        }
        if int & INT_ERROR != 0 {
            self.tables();
            return self.fail("its program stopped");
        }
        if int & INT_ALIVE != 0 && self.old() == 0 {
            // Its program made the ring ready: it gets the buffers now.
            self.fill();
            fence(Ordering::SeqCst);
            self.h.w32(RX_WRITE_AT, 8);
        }
        let to = self.heard_to();
        fence(Ordering::SeqCst);
        if to == self.rx.get() {
            return;
        }
        while self.rx.get() != to && self.fault.get().is_none() {
            let i = self.rx.get();
            // SAFETY: the card's own page, which it does not write to before
            // it gets it back below.
            self.packets(unsafe { core::slice::from_raw_parts_mut((self.mem.get() + (i * RX_SIZE) as u64) as *mut u8, RX_SIZE) }, heard);
            self.rx.set((i + 1) % self.places());
        }
        fence(Ordering::SeqCst);
        // The card wants steps of 8.
        let all = self.places();
        self.h.w32(self.heard_at(), ((to + all - 1) % all & !7) as u32);
    }

    /// The card gets the buffers of that ring.
    fn fill(&self) {
        let third = self.chip.get().is_some_and(|c| c.third);
        for i in 0..RX as u64 {
            let page = self.mem.get() + i * PAGE;
            if third {
                put(self.at(RX_FREE) + 16 * i, &i.to_le_bytes());
                put(self.at(RX_FREE) + 16 * i + 8, &page.to_le_bytes());
            } else {
                put(self.at(RX_FREE) + 8 * i, &(page | i).to_le_bytes());
            }
        }
    }

    /// The messages in a buffer: several up to the AX200, one later.
    fn packets(&self, b: &mut [u8], heard: &mut dyn FnMut(&mut [u8], i8, u8)) {
        let third = self.chip.get().is_some_and(|c| c.third);
        let mut at = 0;
        while let Some(head) = b[at..].first_chunk::<8>() {
            let word = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
            let (cmd, group, i, queue) = (head[4], head[5], head[6], head[7]);
            let len = (word & 0x3FFF) as usize;
            if word == 0x5555_0000 || cmd | group | i | queue & 0x7F == 0 || len < 4 || at + 4 + len > b.len() {
                return;
            }
            self.message(id((group & 0x3F) as u16, cmd as u16), group & 0x40 != 0, i, queue, &mut b[at + 8..at + 4 + len], heard);
            at += (4 + len).next_multiple_of(64);
            if third || at >= b.len() {
                return;
            }
        }
    }

    fn message(&self, code: u16, bad: bool, i: u8, queue: u8, b: &mut [u8], heard: &mut dyn FnMut(&mut [u8], i8, u8)) {
        let code = if code >> 8 == 1 { code & 0xFF } else { code };
        if code == ERROR {
            self.h.say(format_args!("error {:x} of command {:x}, service {:x}", le32(b, 0).unwrap_or(0), b.get(4).copied().unwrap_or(0), le32(b, 8).unwrap_or(0)));
            if !self.answered.get() {
                self.fail("it refused a command");
            }
            return;
        }
        // What it says of its own accord should have 0x80 as its queue, but
        // OpenBSD's `iwm_rx_pkt` found some that do not.
        let told = matches!(code, HEARD | ALIVE | INIT_DONE | PNVM_DONE | SCAN_DONE | GUARDED | TOO_HOT)
            || self.old() != 0 && matches!(code, old::LOOKED | old::LEARN | old::SIGNAL | old::EVENT_TOLD);
        if queue == 0 && !told {
            // The answer to a command; what else has its number is of no use.
            if !self.answered.get() && i == self.commands.get().wrapping_sub(1) as u8 {
                let mut a = self.answer.borrow_mut();
                let n = b.len().min(a.0.len());
                a.0[..n].copy_from_slice(&b[..n]);
                a.1 = n;
                self.answered.set(true);
                if self.old() != 0 && self.last.get() == old::EVENT && le32(b, 0) == Some(0) {
                    // Now: that it began may be in the same buffer.
                    self.event.set(le32(b, 8).unwrap_or(0));
                }
                if bad && self.old() != 0 && self.last.get() == old::MEMORY {
                    // A part of its memory that is not there.
                    a.1 = 0;
                } else if bad {
                    self.fail("a command failed");
                }
            }
            return;
        }
        let came = match code {
            HEARD => return self.frame(b, heard),
            SEND if queue == self.queue.get() => return self.sent(b),
            ALIVE => {
                let mut a = self.alive.borrow_mut();
                let n = b.len().min(a.len());
                a.fill(0);
                a[..n].copy_from_slice(&b[..n]);
                C_ALIVE
            }
            INIT_DONE => C_INIT,
            PNVM_DONE => C_PNVM,
            SCAN_DONE => C_SCAN,
            // Those of the old ones.
            old::LOOKED if self.old() != 0 => C_SCAN,
            old::LEARN if self.old() != 0 => return self.learnt(b),
            old::SIGNAL if self.old() != 0 => return self.signal(b),
            old::EVENT_TOLD if self.old() != 0 => {
                let action = le32(b, 16).filter(|_| le32(b, 8) == Some(self.event.get())).unwrap_or(0);
                if action & 2 != 0 {
                    self.event.set(0);
                }
                self.guarded.set(action & 2 == 0 && (action & 1 != 0 || self.guarded.get()));
                0
            }
            GUARDED => {
                self.guarded.set(le32(b, 8) == Some(1));
                0
            }
            TOO_HOT => return self.fail("it is too hot"),
            _ => 0,
        };
        self.came.set(self.came.get() | came);
    }

    async fn come(&self, what: u32, ms: u64) -> Did<bool> {
        self.wait(ms, || self.came.get() & what != 0).await
    }
}

/// The first part of a descriptor always has as much.
const FIRST: usize = 20;

/// The card's life, for good.
pub async fn run<H: Host>(c: &Card<H>) {
    let mut tries = 0;
    let mut missing = false;
    loop {
        let began = c.now.get();
        if matches!(c.state.get(), State::Off | State::Switch) {
            c.state.set(State::Starting);
        }
        c.fault.set(None);
        let why = c.life().await.err().unwrap_or(Stop::Off);
        let peer = c.goal.get().and_then(|g| g.peer).filter(|p| matches!(why, Stop::Fault(_)) && p.ht);
        if peer.is_some_and(|p| p.wide > 20 && c.deaf.get() == Some(p.bssid)) {
            // Its next stay there is on 20 MHz.
        } else if peer.is_some_and(|p| p.wide > 20) {
            c.narrow.set(true);
            c.h.say(format_args!("from now on on channels of 20 MHz"));
        } else if c.takes_blocks() && peer.is_some() {
            c.plain.set(true);
            c.h.say(format_args!("from now on without blocks of frames and second stream"));
        }
        c.halt();
        c.fault.set(None);
        let (state, wait) = match why {
            Stop::Off => (State::Off, 0),
            Stop::Switch => (State::Switch, 0),
            Stop::NoFile(f) => {
                if !core::mem::replace(&mut missing, true) {
                    c.h.say(format_args!("{} is not on the disk (tools/make-wifi-intel.sh gets it)", f));
                }
                (State::NoFile(f), 10_000)
            }
            Stop::Unknown => {
                c.state.set(State::Unknown);
                return core::future::pending().await;
            }
            Stop::Fault(f) => {
                if c.now.get() > began + 600_000 {
                    tries = 0;
                }
                tries += 1;
                c.h.say(format_args!("stopped: {}, command {:x}, {} of {}. To have it corrected, send the report to arcane's makers.", f, c.last.get(), tries, TRIES));
                c.state.set(State::Broken(f));
                if tries >= TRIES {
                    // Off and on again in the settings gives it another turn.
                    while c.wanted.get() {
                        rest().await;
                    }
                    tries = 0;
                }
                (State::Broken(f), 1000 << tries)
            }
        };
        c.state.set(state);
        let until = c.now.get() + wait;
        // It starts again when nothing is in its way any more.
        while c.now.get() < until || !c.wanted.get() || c.h.r32(GP) & GP_SWITCH == 0 {
            rest().await;
        }
    }
}

#[cfg(test)]
mod tests;
