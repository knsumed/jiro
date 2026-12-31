//! The cards of the ath9k family inside PCs, on PCI and PCI Express: they
//! need no program. Frames go through rings of descriptors in the PC's
//! memory; what takes longer is an `async fn` (`run`) that the driver polls,
//! which looks at the rings too: the card never interrupts. After Linux'
//! ath9k (init.c, xmit.c, recv.c, mac.c, ar9002_mac.c, main.c); the names in
//! the comments are its own.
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
//! A new channel is a whole reset, which takes some 40 ms: the chip has a
//! faster way, but then calibrates less.

use core::cell::Cell;
use core::sync::atomic::{fence, Ordering::SeqCst};

use super::super::frame::{self, is_group};
use super::super::station::{Peer, ASK_UP_TO, CHANNELS};
use super::super::Mac;
use super::{ar9002, ar9003};
use super::common::{mhz, Steps, HIGH};
use super::mac::{self, End, Gen, Switch};
use super::{rest, Goal};
use crate::device::Regs;

/// By the numbers in their configuration space.
pub fn is_it(vendor: u16, device: u16) -> bool {
    vendor == 0x168C && matches!(device, 0x0029..=0x002E | 0x0030 | 0x0032..=0x0034 | 0x0036 | 0x0037)
}

/// Its registers, in bytes: those with Bluetooth have some more.
pub fn window(device: u16) -> u64 {
    match device {
        0x0034 | 0x0036 => 0x2_1000,
        0x0030.. => 0x2_0000,
        _ => 0x1_0000,
    }
}
/// Frames out: descriptors of 128 bytes, and a buffer for each.
const OUT: usize = 32;
const OUT_AT: u64 = 0x3000;
const OUT_MAX: usize = 2048;
/// Frames in: descriptors of 64 bytes, and a buffer for each, as long as a
/// descriptor can say in words.
const INTO: usize = 128;
const INTO_AT: u64 = 0x1000;
const ROOM: usize = 4092;
/// From the AR9300 on there are no descriptors there: what became of a frame
/// in comes in front of it, and in their place is a ring of what became of
/// those out, 9 words each.
pub(super) const HEAD: usize = 48;
const TOLD_AT: u64 = INTO_AT;
const TOLD: usize = 64;
/// How many addresses the card takes, for frames out, and for frames in that
/// it thinks urgent or not.
const FIFO_OUT: usize = 8;
const URGENT: usize = 16;
const IN_AT: u64 = OUT_AT + (OUT * OUT_MAX) as u64;
/// All of it, in bytes: whole pages, below 4 GiB.
pub const MEM: u64 = IN_AT + INTO as u64 * 4096;

/// How long the frames before a new channel, and one alone, may take (ms).
const DRAIN: u64 = 50;
const STUCK: u64 = 2000;

/// The rates for the access point, from the slowest: the chip's number for
/// each, and its speed in 500 kb/s.
#[derive(Clone, Copy)]
struct Rates {
    list: [(u8, u16); 20],
    n: usize,
    /// The one in use, and how many frames went well with it.
    now: usize,
    good: u8,
}

/// The chip's numbers for the rates of 802.11b and of 802.11a/g.
const CODES: [(u16, u8); 12] = [
    (2, 0x1B),
    (4, 0x1A),
    (11, 0x19),
    (22, 0x18),
    (12, 0x0B),
    (18, 0x0F),
    (24, 0x0A),
    (36, 0x0E),
    (48, 0x09),
    (72, 0x0D),
    (96, 0x08),
    (108, 0x0C),
];
const HT: u8 = 0x80;

impl Rates {
    fn new(high: bool, peer: Option<Peer>) -> Rates {
        let mut r = Rates { list: [(0, 0); 20], n: 0, now: 0, good: 0 };
        let mut add = |code: u8, speed: u16| {
            r.list[r.n] = (code, speed);
            r.n += 1;
        };
        for (speed, code) in CODES {
            let old = code & 0x10 != 0;
            let has = |p: Peer| p.rates.r[..(p.rates.len as usize).min(12)].iter().any(|&v| (v & 0x7F) as u16 == speed);
            if !(high && old) && peer.is_some_and(has) {
                add(code | if old && speed != 2 && peer.is_some_and(|p| p.short_preamble) { 4 } else { 0 }, speed);
            }
        }
        if peer.is_some_and(|p| p.ht) {
            // shortcut: one stream only, up to 65 Mb/s, more when somebody
            // can measure what the second antenna gives.
            [13, 26, 39, 52, 78, 104, 117, 130].into_iter().enumerate().for_each(|(i, s)| add(HT | i as u8, s));
        }
        if r.n == 0 {
            r.list[0] = if high { (0x0B, 12) } else { (0x1B, 2) };
            r.n = 1;
        }
        r.list[..r.n].sort_unstable_by_key(|x| x.1);
        // It starts in the middle and finds its way from there.
        r.now = r.n / 2;
        r
    }

    /// Four in turn for a frame: the one in use, two slower ones, the
    /// slowest.
    fn series(&self, data: bool) -> [(u8, u16); 4] {
        if data { [0, 1, 3, 99].map(|d| self.list[self.now.saturating_sub(d)]) } else { [self.list[0]; 4] }
    }

    /// shortcut: a rate up after 10 frames that went well at once, one down
    /// after one that did not. ath9k's Minstrel measures all of them: when
    /// this turns out too slow in a noisy place.
    fn learn(&mut self, well: bool, first: bool) {
        if well && first {
            self.good += 1;
            if self.good >= 10 {
                (self.good, self.now) = (0, (self.now + 1).min(self.n - 1));
            }
        } else {
            (self.good, self.now) = (0, self.now.saturating_sub(1));
        }
    }
}

/// How long `len` bytes take, with the pause before them (computetxtime,
/// ath_pkt_duration), in µs.
fn airtime((code, speed): (u8, u16), len: usize) -> u32 {
    let (bits, speed) = (len as u32 * 8, speed as u32);
    if code & HT != 0 {
        // 4 µs for a symbol: twice the speed in 500 kb/s is its bits.
        36 + 4 * (bits + 22).div_ceil(speed * 2)
    } else if code & 0x10 != 0 {
        10 + if code & 4 != 0 { 96 } else { 192 } + (bits * 2).div_ceil(speed)
    } else {
        16 + 20 + 4 * (bits + 22).div_ceil(speed * 2)
    }
}

pub struct Card<R> {
    regs: R,
    mem: u64,
    id: u16,
    now: Cell<u64>,
    want: Cell<Option<Goal>>,
    have: Cell<Option<Goal>>,
    /// The channel it hears: 0 while the chip is reset.
    on: Cell<u8>,
    mac: Cell<Mac>,
    high: Cell<bool>,
    /// Whether 802.11n is allowed, on 2.4 and on 5 GHz.
    n: Cell<[bool; 2]>,
    streams: Cell<usize>,
    /// The antennas to send with, a bit each.
    tx: Cell<u8>,
    fault: Cell<Option<&'static str>>,
    pub(super) gen: Cell<Gen>,
    /// What the part on the PC's bus has to be told, from the AR9300 on.
    pub(super) bridge: Cell<u32>,
    /// It may use the PC's memory: not before its first reset, as it may
    /// still have the rings of who was here before.
    pub master: Cell<bool>,
    /// The laptop's switch keeps the radio off.
    pub dark: Cell<bool>,
    /// `run` has something to do before the next tick.
    pub busy: Cell<bool>,
    spent: Cell<u32>,
    /// Descriptors of frames out: the next one, the oldest one that the card
    /// has, whether it knows where they are, and since when nothing went.
    out: Cell<usize>,
    done: Cell<usize>,
    known: Cell<bool>,
    since: Cell<u64>,
    /// How many came since the reset, and whether the next one, of each of the
    /// two queues that newer cards have, belongs to one that was dropped.
    into: Cell<usize>,
    urgent: Cell<usize>,
    told: Cell<usize>,
    more: [Cell<bool>; 2],
    rates: Cell<Rates>,
    /// For who has to find out what is wrong: the last trouble, the chip's
    /// own number, and how often it was reset for not working.
    pub note: Cell<&'static str>,
    pub chip: Cell<u32>,
    pub falls: Cell<u32>,
}

impl<R: Regs> Card<R> {
    /// `mem`: `MEM` bytes of its own, at the address the card sees.
    pub fn new(regs: R, mem: u64, id: u16) -> Card<R> {
        Card {
            regs,
            mem,
            id,
            now: Cell::new(0),
            want: Cell::new(None),
            have: Cell::new(None),
            on: Cell::new(0),
            mac: Cell::new([0; 6]),
            high: Cell::new(false),
            n: Cell::new([false; 2]),
            streams: Cell::new(1),
            tx: Cell::new(1),
            fault: Cell::new(None),
            gen: Cell::new(Gen::Rings),
            bridge: Cell::new(0),
            master: Cell::new(false),
            dark: Cell::new(false),
            busy: Cell::new(false),
            spent: Cell::new(0),
            out: Cell::new(0),
            done: Cell::new(0),
            known: Cell::new(false),
            since: Cell::new(0),
            into: Cell::new(0),
            urgent: Cell::new(0),
            told: Cell::new(0),
            more: [const { Cell::new(false) }; 2],
            rates: Cell::new(Rates::new(false, None)),
            note: Cell::new(""),
            chip: Cell::new(0),
            falls: Cell::new(0),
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

    pub fn leave(&self) {
        if let Some(g) = self.want.get() {
            self.tune(g.channel, None);
        }
    }

    pub fn n(&self, channel: u8) -> bool {
        self.n.get()[(channel > 14) as usize]
    }

    pub fn streams(&self) -> usize {
        self.streams.get()
    }

    pub fn after(&self, channel: u8) -> Option<u8> {
        if channel < CHANNELS {
            return Some(channel + 1);
        }
        HIGH.into_iter().find(|&c| c > channel).filter(|_| self.high.get())
    }

    /// On 5 GHz only access points speak first: a radar may be there.
    pub fn asks(&self, channel: u8) -> bool {
        channel <= ASK_UP_TO
    }

    /// Where a frame can go: the chip listens there, with that access point,
    /// though it may not know yet that this one took us.
    fn there(&self) -> Option<Goal> {
        let place = |g: Goal| (g.channel, g.peer.map(|p| p.bssid));
        self.want.get().filter(|&g| self.on.get() != 0 && self.have.get().map(place) == Some(place(g)))
    }

    fn flying(&self) -> usize {
        (self.out.get() + OUT - self.done.get()) % OUT
    }

    pub fn has_room(&self) -> bool {
        // shortcut: as many as the card takes, a frame each. Lists of frames
        // for each address when that turns out too slow.
        // The older ones may still read the last one they sent.
        let most = if self.gen.get() == Gen::Rings { OUT - 2 } else { FIFO_OUT };
        self.there().is_some() && self.flying() < most
    }

    // Registers.

    pub(super) fn now(&self) -> u64 {
        self.now.get()
    }

    pub(super) fn fail(&self, why: &'static str) {
        if self.fault.get().is_none() {
            self.fault.set(Some(why));
        }
    }

    pub(super) fn read(&self, r: u32) -> u32 {
        self.regs.r32(r as u64)
    }

    pub(super) fn write(&self, r: u32, v: u32) {
        self.regs.w32(r as u64, v);
    }

    /// The bits of `mask` become `v`.
    pub(super) fn modify(&self, r: u32, v: u32, mask: u32) {
        self.write(r, self.read(r) & !mask | v);
    }

    pub(super) fn set(&self, r: u32, bits: u32) {
        self.modify(r, bits, 0);
    }

    pub(super) fn clear(&self, r: u32, bits: u32) {
        self.modify(r, 0, bits);
    }

    /// Puts `v` where the bits of `mask` are.
    pub(super) fn field(&self, r: u32, mask: u32, v: u32) {
        self.modify(r, v << mask.trailing_zeros() & mask, mask);
    }

    /// Waits; the rest of jinxed has its turn after half a millisecond.
    pub(super) async fn pause(&self, us: u32) {
        self.regs.delay(us);
        self.spent.set(self.spent.get() + us);
        if self.spent.get() >= 500 {
            self.spent.set(0);
            self.busy.set(true);
            rest().await;
        }
    }

    /// Waits until the bits of `mask` are `v`, 100 ms at most (ath9k_hw_wait).
    pub(super) async fn until(&self, r: u32, mask: u32, v: u32) -> bool {
        for _ in 0..10_000 {
            if self.read(r) & mask == v {
                return true;
            }
            self.pause(10).await;
        }
        false
    }

    /// Writes a register; those of the radio's analog half take their time.
    pub(super) async fn put(&self, r: u32, v: u32) {
        self.write(r, v);
        if r & 0xFF00 == 0x7800 {
            self.pause(100).await;
        }
    }

    /// Does what `s` says, `off` further.
    pub(super) async fn apply(&self, s: &Steps, off: u32) {
        for &(r, v, mask) in s.list() {
            let old = if mask == !0 { 0 } else { self.read(r + off) };
            self.put(r + off, old & !mask | v).await;
        }
    }

    // The rings.

    fn poke(&self, at: u64, b: &[u32]) {
        for (i, v) in b.iter().enumerate() {
            // SAFETY: the callers' places are inside `MEM`.
            unsafe { ((self.mem + at) as *mut u32).add(i).write_volatile(*v) }
        }
    }

    fn peek(&self, at: u64) -> u32 {
        // SAFETY: as in `poke`.
        unsafe { ((self.mem + at) as *const u32).read_volatile() }
    }

    fn address(&self, at: u64) -> u32 {
        (self.mem + at) as u32
    }

    /// It neither hears nor sends, and does not use the rings.
    async fn deaf(&self) {
        self.on.set(0);
        mac::halt(self).await;
        // The radio itself; from the AR9300 on it has another place.
        self.write(if self.gen.get() == Gen::Rings { 0x981C } else { 0xA20C }, 0);
        self.done.set(self.out.get());
    }

    /// Both rings from their start: only while the card uses neither.
    fn rings(&self) {
        for c in [&self.out, &self.done, &self.into, &self.urgent, &self.told] {
            c.set(0);
        }
        self.known.set(false);
        self.more.iter().for_each(|m| m.set(false));
        if self.gen.get() != Gen::Rings {
            self.poke(TOLD_AT, &[0; 9 * TOLD]);
            self.write(0x830, self.address(TOLD_AT));
            self.write(0x834, self.address(TOLD_AT + 36 * TOLD as u64));
            self.write(8, 0);
            return (0..INTO).for_each(|i| self.lay(i));
        }
        for i in 0..INTO {
            self.give(i, i + 1 < INTO);
        }
        fence(SeqCst);
        self.write(0xC, self.address(INTO_AT));
        self.write(8, 4);
    }

    /// Descriptor `i` for a frame in, that the next one follows or none.
    fn give(&self, i: usize, more: bool) {
        let at = |i: usize| INTO_AT + 64 * i as u64;
        let mut d = [0; 13];
        d[0] = if more { self.address(at(i + 1)) } else { 0 };
        d[1] = self.address(IN_AT + 4096 * i as u64);
        d[3] = ROOM as u32;
        self.poke(at(i), &d);
    }

    /// Gives the card buffer `i` for a frame in, from the AR9300 on.
    fn lay(&self, i: usize) {
        let at = IN_AT + 4096 * i as u64;
        self.poke(at, &[0; HEAD / 4]);
        fence(SeqCst);
        self.write(if i < URGENT { 0x74 } else { 0x78 }, self.address(at));
    }

    /// `heard`, from the AR9300 on.
    fn heard_new(&self, on: u8, f: &mut impl FnMut(&mut [u8], i8, u8)) {
        for (next, more, first, n) in [(&self.urgent, &self.more[0], 0, URGENT), (&self.into, &self.more[1], URGENT, INTO - URGENT)] {
            for _ in 0..n {
                let i = first + next.get();
                let at = IN_AT + 4096 * i as u64;
                let status = |n: u64| self.peek(at + 4 * n);
                let end = status(11);
                if end & 1 == 0 {
                    break;
                }
                fence(SeqCst);
                let (info, rate, size, rssi) = (status(0), status(1) >> 24, status(2), (status(5) >> 24) as i8);
                let len = (size & 0xFFF) as usize;
                let own = info >> 14 == 0x168C << 2;
                // The longest frames have two buffers, and the second may
                // only be there with the next tick. What is not from the card
                // spoils the next one too.
                let part = !own || size & 0x1000 != 0;
                let before = more.replace(part);
                if !part && !before && end & 0x16 == 2 && rate < 0x90 && (14..=4096 - HEAD).contains(&len) {
                    // SAFETY: the card is done with this buffer until it is
                    // given back below.
                    let b = unsafe { core::slice::from_raw_parts_mut((self.mem + at + HEAD as u64) as *mut u8, len - 4) };
                    if let Some(b) = super::unpad(b) {
                        f(b, super::loud(rssi), on);
                    }
                }
                self.lay(i);
                next.set((next.get() + 1) % n);
            }
        }
    }

    /// `f` gets each frame that came, without its checksum, how loud it was
    /// in dBm, and the channel.
    pub fn heard(&self, mut f: impl FnMut(&mut [u8], i8, u8)) {
        let on = self.on.get();
        if on == 0 {
            return;
        }
        if self.gen.get() != Gen::Rings {
            return self.heard_new(on, &mut f);
        }
        let at = |i: usize| INTO_AT + 64 * (i % INTO) as u64;
        let done = |i: usize| self.peek(at(i) + 48) & 1 != 0;
        // Once around at most: the rest has the next tick.
        for _ in 0..INTO {
            let i = self.into.get() % INTO;
            // It forgets to say so sometimes: then the next one is done.
            let lost = !done(i);
            if lost && !done(i + 1) {
                break;
            }
            fence(SeqCst);
            let status = |n: u64| self.peek(at(i) + 16 + 4 * n);
            let (rate, size, rssi, end) = (status(0) >> 24, status(1), (status(4) >> 24) as i8, status(8));
            let len = (size & 0xFFF) as usize;
            let part = lost || size & 0x1000 != 0;
            let before = self.more[0].replace(part);
            let whole = !part && !before;
            // No checksum error, none of the radio's, a rate there is.
            if whole && end & 0x16 == 2 && rate < 0x90 && (14..=ROOM).contains(&len) {
                // SAFETY: the card is done with this buffer until it is
                // given back, which is one frame later.
                let b = unsafe { core::slice::from_raw_parts_mut((self.mem + IN_AT + 4096 * i as u64) as *mut u8, len - 4) };
                if let Some(b) = super::unpad(b) {
                    f(b, super::loud(rssi), on);
                }
            }
            // The card reads the link of the one it ended with once more, so
            // the one before goes back, behind all others.
            if self.into.get() > 0 {
                let back = (i + INTO - 1) % INTO;
                self.give(back, false);
                fence(SeqCst);
                self.poke(at(back + INTO - 1), &[self.address(at(back))]);
                fence(SeqCst);
                self.write(8, 4);
            }
            self.into.set(self.into.get() + 1);
        }
    }

    /// Sends `frame`. False: no room, or it is none.
    pub fn send(&self, frame: &[u8], data: bool) -> bool {
        let Some(goal) = self.there().filter(|_| self.has_room()) else { return false };
        let head = if frame.first() == Some(&frame::QOS_DATA) { 26 } else { 24 };
        if frame.len() < head || frame.len() + 2 > OUT_MAX {
            return false;
        }
        let (rates, len) = (self.rates.get(), frame.len() + 4);
        let to: Mac = frame[4..10].try_into().unwrap_or([0xFF; 6]);
        let group = is_group(&to);
        let own = goal.peer.is_some_and(|p| p.bssid == to);
        let series = rates.series(data && own);

        let i = self.out.get();
        let (at, buf) = (128 * i as u64, OUT_AT + (OUT_MAX * i) as u64);
        // SAFETY: the card is done with this buffer: it is beyond `done`.
        let b = unsafe { core::slice::from_raw_parts_mut((self.mem + buf) as *mut u8, OUT_MAX) };
        // The rest starts at a multiple of four.
        let pad = head % 4;
        b[..head].copy_from_slice(&frame[..head]);
        b[head..head + pad].fill(0);
        b[head + pad..][..frame.len() - head].copy_from_slice(&frame[head..]);
        // How long the air is taken after it: for its answer, which comes at
        // a basic rate that is not faster.
        let slow = rates.list[..rates.n].iter().rev().find(|r| r.0 & HT == 0 && r.1 <= series[0].1.min(48) && r.0 & 0x10 == series[0].0 & 0x10);
        let answer = if group { 0 } else { airtime(*slow.unwrap_or(&series[3]), 14) };
        b[2..4].copy_from_slice(&(answer as u16).to_le_bytes());

        let kind = if frame[0] == 0x50 { 4 } else { 0 };
        let tries = if group { [1, 0, 0, 0] } else { [3, 3, 3, 4] };
        let took = series.map(|r| airtime(r, len) & 0x7FFF);
        let mut d = [0u32; 24];
        d[1] = self.address(buf);
        d[2] = len as u32 | 63 << 16 | 1 << 24;
        d[3] = (frame.len() + pad) as u32 | kind << 20 | (group as u32) << 24;
        d[4] = 1 << 15 | tries[0] << 16 | tries[1] << 20 | tries[2] << 24 | tries[3] << 28;
        d[5] = u32::from_le_bytes(series.map(|r| r.0));
        d[6] = took[0] | took[1] << 16;
        d[7] = took[2] | took[3] << 16;
        let tx = self.tx.get() as u32;
        d[9] = tx << 2 | tx << 7 | tx << 12 | tx << 17 | (rates.list[0].0 as u32) << 20;
        d[11..14].fill(63 << 24);
        if self.gen.get() != Gen::Rings {
            // The same words in another order, and a sum of the first ten.
            let words = if self.id == 0x0034 || self.id == 0x0036 { 0x18 } else { 0x17 };
            let mut n = [0u32; 24];
            n[0] = 0x168C_C000 | words;
            n[2] = d[1];
            n[3] = (d[3] & 0xFFF) << 16;
            let sum = n[..10].iter().fold(0u32, |s, &v| s.wrapping_add(v));
            n[10] = (sum & 0xFFFF) + (sum >> 16) & 0xFFFF;
            n[11] = d[2];
            n[12] = d[3] & !0xFFF;
            n[13..17].copy_from_slice(&d[4..8]);
            n[18] = d[9];
            n[19] = 1 << 29;
            n[20..23].copy_from_slice(&d[11..14]);
            d = n;
        }
        self.poke(at, &d);
        fence(SeqCst);
        if self.gen.get() != Gen::Rings {
            self.write(0x800, self.address(at));
            self.sent(i);
            return true;
        }
        if self.known.replace(true) {
            self.poke(128 * ((i + OUT - 1) % OUT) as u64, &[self.address(at)]);
            fence(SeqCst);
        } else {
            self.write(0x800, self.address(at));
        }
        self.write(0x840, 1);
        self.sent(i);
        true
    }

    fn sent(&self, i: usize) {
        if self.flying() == 0 {
            self.since.set(self.now());
        }
        self.out.set((i + 1) % OUT);
    }

    /// Looks at what was sent.
    fn reap(&self) {
        let new = self.gen.get() != Gen::Rings;
        // Once around at most: a card that never stops telling must not stop
        // jinxed here.
        for _ in 0..TOLD {
            if self.flying() == 0 {
                return;
            }
            let at = 128 * self.done.get() as u64;
            // What became of it, and where its kind and its rates are.
            let told = TOLD_AT + 36 * self.told.get() as u64;
            let (last, how, kind, first) = if new { (told + 32, told + 12, 12, 14) } else { (at + 23 * 4, at + 15 * 4, 3, 5) };
            let end = self.peek(last);
            if end & 1 == 0 {
                return;
            }
            fence(SeqCst);
            let sent = self.peek(how);
            if new {
                let info = self.peek(told);
                self.poke(told, &[0; 9]);
                self.told.set((self.told.get() + 1) % TOLD);
                // If it was one of ours, the card stands still soon.
                if info >> 16 != 0x168C || info & 0x8000 == 0 {
                    continue;
                }
            }
            // Only what went at the rate in use says something of it.
            let mut rates = self.rates.get();
            if self.peek(at + first * 4) & 0xFF == rates.list[rates.now].0 as u32 && self.peek(at + kind * 4) & 1 << 24 == 0 {
                rates.learn(sent & 1 != 0, end >> 21 & 3 == 0 && sent >> 8 & 0xF == 0);
                self.rates.set(rates);
            }
            self.done.set((self.done.get() + 1) % OUT);
            self.since.set(self.now());
        }
    }
}

/// What the rest has to know of a chip.
pub(super) struct Facts {
    pub mac: Mac,
    /// 2.4 and 5 GHz, and where 802.11n is allowed.
    pub bands: [bool; 2],
    pub n: [bool; 2],
    pub streams: usize,
}

/// The two families.
enum Chip {
    Old(ar9002::Chip),
    New(ar9003::Chip),
}
use Chip::*;

impl Chip {
    /// None: told to `c`.
    async fn new<R: Regs>(c: &Card<R>, number: u32) -> Result<Option<Chip>, &'static str> {
        // The chips since the AR5416 say it in the upper bits.
        let (version, revision) = (number >> 12 & 0xFFFC0, number >> 8 & 0xF);
        if number & 0xFF != 0xFF {
            return Err("its chip is not known");
        }
        // The numbers of both kinds must agree: how it is started, and how many
        // registers it has, came from the other one.
        let old = match (version, revision, c.id) {
            (0x80, 1.., 0x0029 | 0x002A) => ar9002::Kind::Ar9280,
            (0xC0, 1.., 0x002B | 0x002C) => ar9002::Kind::Ar9285,
            (0x180, 1.., 0x002D | 0x002E) => ar9002::Kind::Ar9287,
            _ => {
                let kind = match (version, revision, c.id) {
                    (0x1C0, 2 | 3, 0x0030 | 0x0033) => ar9003::Kind::Ar9300,
                    (0x1C0, 4.., 0x0030 | 0x0033) => ar9003::Kind::Ar9580,
                    (0x240, 1.., 0x0032 | 0x0037) => ar9003::Kind::Ar9485,
                    (0x280, 2.., 0x0034) => ar9003::Kind::Ar9462,
                    (0x2C0, _, 0x0036) => ar9003::Kind::Ar9565,
                    _ => return Err("its chip is not known"),
                };
                return Ok(ar9003::Chip::new(c, kind, revision).await.map(New));
            }
        };
        // On PCI, not PCI Express, there is no such half.
        if !matches!(c.id, 0x0029 | 0x002D) {
            ar9002::bus(c, old).await;
        }
        Ok(ar9002::Chip::new(c, old, revision, c.id).await.map(Old))
    }

    async fn reset<R: Regs>(&mut self, c: &Card<R>, mhz: u32, own: &Mac, short_slot: bool) -> End {
        match self {
            Old(x) => x.reset(c, mhz, own, short_slot).await,
            New(x) => x.reset(c, mhz, own, short_slot).await,
        }
    }

    fn times<R: Regs>(&self, c: &Card<R>, high: bool, short_slot: bool) {
        match self {
            Old(x) => x.times(c, high, short_slot),
            New(x) => x.times(c, high, short_slot),
        }
    }

    async fn care<R: Regs>(&mut self, c: &Card<R>, high: bool) {
        match self {
            Old(x) => x.care(c, high).await,
            New(x) => x.care(c, high).await,
        }
    }

    fn facts(&self) -> Facts {
        match self {
            Old(x) => x.facts(),
            New(x) => x.facts(),
        }
    }

    fn switch(&self) -> Option<&Switch> {
        match self {
            Old(x) => x.switch.as_ref(),
            New(x) => x.switch.as_ref(),
        }
    }

    /// The antennas to send with, a bit each.
    fn sends(&self, high: bool) -> u8 {
        match self {
            Old(x) => x.tx,
            New(x) => x.sends(high),
        }
    }
}

/// The card's life. It ends with `fault`.
pub async fn run<R: Regs>(c: &Card<R>) {
    if let Err(why) = work(c).await {
        c.fail(why);
    }
}

/// What has to be known before the first register is written.
fn start<R: Regs>(c: &Card<R>) {
    if c.id >= 0x0030 {
        c.gen.set(if matches!(c.id, 0x0030 | 0x0033) { Gen::Halts } else { Gen::Edma });
        let more = if c.id == 0x0036 { 1 << 22 } else { 0 };
        c.bridge.set(c.read(0x4004) | 0x2_4000 | more);
    }
}

async fn work<R: Regs>(c: &Card<R>) -> Result<(), &'static str> {
    start(c);
    if !mac::power_on(c).await || !mac::awake(c).await {
        return Err("it does not wake up");
    }
    let number = c.read(0x4020);
    c.chip.set(number);
    let Some(mut chip) = Chip::new(c, number).await? else { return Ok(()) };
    let what = chip.facts();
    let own = what.mac;
    if is_group(&own) || own == [0; 6] {
        return Err("its EEPROM has no address");
    }
    c.high.set(what.bands[1]);
    // An AR2427 is an AR9285 sold without 802.11n.
    c.n.set(if c.id == 0x002C { [false; 2] } else { what.n });
    c.streams.set(what.streams);
    c.mac.set(own);

    if let Some(s) = chip.switch() {
        s.connect(c);
    }

    // Resets in a row that failed, and channels where it did not calibrate.
    let (mut fails, mut noisy) = (0, 0);
    loop {
        c.reap();
        let (want, have) = (c.want.get(), c.have.get());
        let stuck = c.flying() != 0 && c.now() > c.since.get() + STUCK;
        let gone = c.read(0x4020) != number;
        if !gone && chip.switch().is_some_and(|s| s.is_off(c)) {
            if !c.dark.replace(true) {
                c.deaf().await;
                c.have.set(None);
            }
            c.busy.set(false);
            rest().await;
            continue;
        }
        c.dark.set(false);
        if gone || stuck {
            c.note.set(if gone { "it lost its registers" } else { "frames did not go out" });
            c.falls.set(c.falls.get() + 1);
        } else if want == have || want.is_none() {
            if c.on.get() != 0 && have.is_some_and(|g| g.peer.is_some()) {
                chip.care(c, c.on.get() > 14).await;
            }
            c.busy.set(false);
            rest().await;
            continue;
        }
        let Some(goal) = want else { return Err("it lost its registers") };
        let (freq, slot) = (mhz(goal.channel), goal.peer.is_some_and(|p| p.short_slot));
        if gone || stuck || c.on.get() != goal.channel {
            // What goes out still may: a goodbye to the last access point.
            let from = c.now();
            while !gone && !stuck && c.flying() != 0 && c.now() < from + DRAIN {
                c.busy.set(false);
                rest().await;
                c.reap();
            }
            c.deaf().await;
            c.have.set(None);
            if what.bands[(freq > 4800) as usize] {
                let end = chip.reset(c, freq, &own, slot).await;
                fails = if end == End::Works { 0 } else { fails + 1 };
                match end {
                    End::Works => noisy = 0,
                    _ if fails < 3 => continue,
                    // Not on this channel, but maybe on another.
                    End::Noisy if noisy < CHANNELS => (fails, noisy) = (0, noisy + 1),
                    _ => return Err("it does not start"),
                }
            }
            if !what.bands[(freq > 4800) as usize] || noisy != 0 {
                // It hears nothing there; whoever looks for networks goes on.
                c.deaf().await;
                c.have.set(want);
                continue;
            }
            // Before it is told where the rings are.
            if !c.master.replace(true) {
                c.busy.set(true);
                rest().await;
            }
            c.rings();
        }
        chip.times(c, freq > 4800, slot);
        c.tx.set(chip.sends(freq > 4800));
        let (bssid, aid) = goal.peer.map_or(([0; 6], 0), |p| (p.bssid, p.aid));
        mac::associate(c, &bssid, aid);
        mac::listen(c, goal.peer.is_none());
        let place = |g: Goal| (g.channel, g.peer.map(|p| (p.bssid, p.rates, p.ht)));
        if have.map(place) != Some(place(goal)) {
            c.rates.set(Rates::new(freq > 4800, goal.peer));
        }
        c.on.set(goal.channel);
        c.have.set(want);
    }
}

#[cfg(test)]
mod tests;
