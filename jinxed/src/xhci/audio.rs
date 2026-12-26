//! Sound cards, headsets and microphones on USB (`jinxed::usb::audio` reads
//! their descriptors). The last one plugged in that can play does, all the
//! time, as the PC's own card does, and the others wait for it to leave; one
//! records, only while a program listens. Its packets are queued from the
//! timer, 40 ms ahead; one that says how fast it plays (feedback) is
//! followed.

use jinxed::usb::audio::{self, Endpoint, Found, Pace, Resample, Stream, Unit, RATE};
use jinxed::usb::iso::{self, IsoRing};

use super::*;

/// How far ahead packets are queued, and how often the controller says how
/// far it is, in microseconds.
const AHEAD_US: usize = 40_000;
const SAY_US: usize = 2_000;
/// Pages for the packets of each way.
const DATA: usize = 8;
/// Transfers waiting for what the device says of its speed, and the bytes
/// each has.
const HEAR: usize = 4;
const HEAR_ROOM: u64 = 16;
/// Frames taken from the mixer at once: 10 ms.
const BLOCK: usize = 480;
/// Changes of the volume are sent this often (ms) at most: a slider moves
/// at each tick.
const VOLUME_MS: u64 = 50;
/// With nothing played for this long (ms), it is started again, this many
/// times in a row.
const STUCK_MS: u64 = 500;
const RESTARTS: u32 = 3;
/// Sound cards at once: with a webcam's microphone, a screen's speakers and a
/// headset, one more.
pub const MAX: usize = 4;
/// "As soon as possible", in the TRB of a packet.
pub(super) const SOON: u32 = 1 << 31;

/// The sound mixed and not yet in a packet, at the device's rate.
static mut MIXED: Fifo = Fifo { all: [[0; 2]; FIFO], from: 0, n: 0 };
/// The most one packet takes, and 10 ms at the highest rate.
const FIFO: usize = 512 + 10 * audio::RATE_MAX as usize / 1000;

struct Fifo {
    all: [[i16; 2]; FIFO],
    from: usize,
    n: usize,
}

impl Fifo {
    fn push(&mut self, x: [i16; 2]) {
        if self.n < FIFO {
            self.all[(self.from + self.n) % FIFO] = x;
            self.n += 1;
        }
    }

    fn pop(&mut self) -> [i16; 2] {
        let x = self.all[self.from];
        self.from = (self.from + 1) % FIFO;
        self.n = self.n.saturating_sub(1);
        x
    }
}

fn mixed() -> &'static mut Fifo {
    // SAFETY: only the timer uses it (`play`), one call at a time.
    unsafe { &mut *addr_of_mut!(MIXED) }
}

/// One way of the sound: its endpoint, and its packets in memory.
struct Way {
    s: Stream,
    dci: u32,
    ring: IsoRing,
    pages: [u64; DATA],
    /// Bytes each packet has room for, how many packets there are, and in
    /// each page.
    room: u32,
    packets: usize,
    each: usize,
    /// Packets between two words of the controller.
    say: usize,
    /// Its setting is chosen and its packets go.
    on: bool,
    /// When a packet last went well, and how often it was started since.
    moved: u64,
    starts: u32,
    resample: Resample,
}

impl Way {
    fn buf(&self, n: usize) -> u64 {
        let i = n % self.packets;
        self.pages[i / self.each] + (i % self.each) as u64 * self.room as u64
    }
}

/// Where the device says how fast it plays.
struct Ear {
    dci: u32,
    ring: Ring,
    buf: u64,
    /// The transfers that wait, by where they are in the ring.
    at: [u64; HEAR],
}

struct Out {
    way: Way,
    pace: Pace,
    ear: Option<Ear>,
    /// The volume the device has (percent), what is left for jinxed to do,
    /// and when it was sent.
    set: Option<u8>,
    rest: u8,
    sent: u64,
}

struct In {
    way: Way,
    /// Bytes that came in each packet.
    got: [u16; iso::ROOM],
    /// Packets given to who listens.
    read: usize,
}

/// A feature unit whose volume can change, and between what.
#[derive(Clone, Copy)]
struct Level {
    unit: Unit,
    low: i16,
    high: i16,
}

pub struct Audio {
    pub slot: u32,
    /// Out while the device is asked something: its packets still end.
    pub(super) ep0: Option<Ring>,
    buf: u64,
    control: u8,
    out: Option<Out>,
    input: Option<In>,
    level: Option<Level>,
}

/// The bits set in `v`, from the lowest.
fn bits(v: u16) -> impl Iterator<Item = u16> {
    (0..16).filter(move |b| v & 1 << b != 0)
}

impl Audio {
    fn way(&mut self, out: bool) -> Option<&mut Way> {
        if out { self.out.as_mut().map(|o| &mut o.way) } else { self.input.as_mut().map(|i| &mut i.way) }
    }

    /// Is the endpoint of context `dci` one of its own?
    pub(super) fn has(&self, dci: u32) -> bool {
        let ear = self.out.as_ref().and_then(|o| o.ear.as_ref());
        self.out.as_ref().is_some_and(|o| o.way.dci == dci) || self.input.as_ref().is_some_and(|i| i.way.dci == dci) || ear.is_some_and(|e| e.dci == dci)
    }

    /// Event `t` of its slot.
    pub fn handle(&mut self, db: u64, t: Trb, now: u64) {
        let ok = t.code() == 1 || t.code() == 13;
        let left = t.status & 0xFF_FFFF;
        if let Some(o) = self.out.as_mut() {
            if t.endpoint() == o.way.dci {
                // Nothing to do when the ring ran out: its last packet said so.
                if o.way.ring.ends(t.param).is_some() && ok {
                    (o.way.moved, o.way.starts) = (now, 0);
                }
                return;
            }
            if let Some(e) = o.ear.as_mut().filter(|e| e.dci == t.endpoint()) {
                let Some(i) = e.at.iter().position(|&a| a != 0 && a == t.param) else { return };
                e.at[i] = 0;
                let mps = o.way.s.feedback.map_or(0, |f| f.mps.min(HEAR_ROOM as u32));
                let n = mps.saturating_sub(left).min(4) as usize;
                if ok {
                    let mut b = [0; 4];
                    // SAFETY: its own buffer; the transfer ended.
                    unsafe { core::ptr::copy_nonoverlapping((e.buf + i as u64 * HEAR_ROOM) as *const u8, b.as_mut_ptr(), n) };
                    o.pace.heard(&b[..n], o.way.s.endpoint.every);
                }
                // While it waits for another card to leave, no one asks.
                if o.way.on {
                    e.listen(db, self.slot, i, mps);
                }
                return;
            }
        }
        if let Some(i) = self.input.as_mut().filter(|i| i.way.dci == t.endpoint()) {
            if let Some(n) = i.way.ring.ends(t.param) {
                if ok {
                    (i.way.moved, i.way.starts) = (now, 0);
                }
                i.got[n % i.way.packets] = if ok { i.way.room.saturating_sub(left) as u16 } else { 0 };
            }
        }
    }
}

impl Ear {
    fn listen(&mut self, db: u64, slot: u32, i: usize, mps: u32) {
        self.at[i] = self.ring.push(Trb::new(ring::TYPE_ISOCH, self.buf + i as u64 * HEAR_ROOM, mps, SOON | 1 << 5 | 1 << 2));
        wr(db + 4 * slot as u64, self.dci);
    }
}

impl Xhci {
    /// Room for a sound card: a free place, or that of one that stopped for
    /// good.
    fn audio_place(&self) -> Option<usize> {
        self.audio.iter().position(|a| a.as_ref().is_none_or(|a| a.out.is_none() && a.input.is_none()))
    }

    /// A sound card in the first configuration, whose descriptors are read
    /// again whole if it has more than what `attach_slot` read, as a headset.
    pub(super) fn find_audio(&mut self, ep0: &mut Ring, slot: u32, buf: u64, speed: u32) -> Option<Found> {
        self.audio_place()?;
        let total = unsafe { read_volatile((buf + 2) as *const u16) }.clamp(9, PAGE as u16);
        if total > 255 {
            self.net_from = self.total;
            clear(buf, PAGE as usize);
            if !self.ask(ep0, slot, setup(0x80, 6, 0x0200, 0, total), Some((buf, total))) {
                return None;
            }
        }
        audio::find(unsafe { core::slice::from_raw_parts(buf as *const u8, total as usize) }, speed >= hub::HIGH)
    }

    /// Sound card `f` in `slot`, configured, which has endpoints up to `keys`
    /// already: its clock and its volume asked. Its own endpoints are ready,
    /// and silent until `play` and `record`. Gives the highest context there is
    /// now; `ep0` is for the caller to put in its place, the first.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn audio(&mut self, frames: &mut FrameAllocator, at: At, slot: u32, f: Found, keys: u32, input: u64, ep0: &mut Ring, buf: u64) -> Option<u32> {
        let place = self.audio_place()?;
        self.net_from = self.total;
        let high = at.speed >= hub::HIGH;
        let mut ears = None;
        let mut way = |x: &mut Xhci, s: Option<Stream>, out: bool| {
            let mut s = s?;
            if let Some(c) = s.clock {
                s.rate = x.clock(ep0, slot, buf, f.control, c)?;
            }
            // For a microphone, what a fast one sends, and a little more.
            let room = s.room(s.rate, high, if out { 1 } else { 4 })?;
            let us = (if high { 125 } else { 1000 }) << s.endpoint.every;
            let each = (PAGE as u32 / room) as usize;
            let packets = (AHEAD_US / us).min(each * DATA).min(iso::ROOM);
            let mut pages = [0; DATA];
            for p in pages.iter_mut().take(packets.div_ceil(each)) {
                *p = x.state.page_for(frames, slot)?;
            }
            let rings = [x.state.page_for(frames, slot)?, x.state.page_for(frames, slot)?];
            if let Some(e) = s.feedback {
                ears = Some((e, x.state.page_for(frames, slot)?, x.state.page_for(frames, slot)?));
            }
            Some(Way {
                s,
                dci: s.endpoint.number as u32 * 2 + !out as u32,
                // SAFETY: pages just taken, zeroed, of this slot.
                ring: unsafe { IsoRing::new(rings) },
                pages,
                room,
                packets,
                each,
                say: (SAY_US / us).max(1),
                on: false,
                moved: 0,
                starts: 0,
                resample: if out { Resample::new(RATE, s.rate) } else { Resample::new(s.rate, RATE) },
            })
        };
        let out = way(self, f.output, true);
        let mic = way(self, f.input, false);
        // The endpoints there are, their packets, and their rings.
        let ear = ears.filter(|_| out.is_some());
        let mut all = [None; 3];
        for (a, w) in all.iter_mut().zip([&out, &mic]) {
            *a = w.as_ref().map(|w| (w.dci, w.s.endpoint, w.ring.next()));
        }
        // A feedback endpoint with the number of the microphone's cannot be.
        let ear = ear.map(|(e, r, b)| (e.number as u32 * 2 + 1, e, r, b)).filter(|e| all[1].is_none_or(|m| m.0 != e.0));
        all[2] = ear.map(|(dci, e, r, _)| (dci, e, r | 1));
        if all[0].is_none() && all[1].is_none() {
            return None;
        }
        self.isochronous(at, slot, keys, 0, input, &all)?;
        let level = f.output.filter(|_| out.is_some()).and_then(|s| self.level(ep0, slot, buf, f, s.unit?));
        // What a microphone gives is not made louder than it is.
        if let Some(l) = f.input.filter(|_| mic.is_some()).and_then(|s| self.level(ep0, slot, buf, f, s.unit?)) {
            self.set_level(ep0, slot, buf, f.control, l, 100);
        }
        let out = out.map(|way| Out {
            pace: Pace::new(way.s.rate, way.s.endpoint.every, high),
            ear: ear.map(|(dci, _, r, buf)| Ear {
                dci,
                // SAFETY: as for the others.
                ring: unsafe { Ring::new(r as *mut Trb, r) },
                buf,
                at: [0; HEAR],
            }),
            way,
            set: None,
            rest: 0,
            sent: 0,
        });
        let input = mic.map(|way| In { way, got: [0; iso::ROOM], read: 0 });
        // First: before those plugged in earlier.
        self.audio[..=place].rotate_right(1);
        self.audio[0] = Some(Audio { slot, ep0: None, buf, control: f.control, out, input, level });
        Some(all.iter().flatten().fold(keys, |v, e| v.max(e.0)))
    }

    /// Tells the controller of the isochronous endpoints of the device at
    /// `at`: their context index, their packets, and where their ring is
    /// (with its cycle bit). `keys`: the last one it has already; `gone`:
    /// those it has no more, a bit each.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn isochronous(&mut self, at: At, slot: u32, keys: u32, gone: u32, input: u64, all: &[Option<(u32, Endpoint, u64)>]) -> Option<()> {
        let c = self.ctx;
        let last = all.iter().flatten().fold(keys, |v, e| v.max(e.0));
        // SAFETY: the slot's input context, a page.
        unsafe {
            core::ptr::write_bytes(input as *mut u8, 0, PAGE as usize);
            let w = |o: u64, v: u32| write_volatile((input + o) as *mut u32, v);
            w(0, gone);
            w(4, all.iter().flatten().fold(1, |v, e| v | 1 << e.0));
            w(c, at.route | at.speed << 20 | last << 27);
            w(c + 4, at.root << 16);
            w(c + 8, at.tt.0 as u32 | (at.tt.1 as u32) << 8);
            for &(dci, ep, ring) in all.iter().flatten() {
                let e = c * (dci as u64 + 1);
                // 2^n times 125 us.
                w(e, (ep.every as u32 + if at.speed >= hub::HIGH { 0 } else { 3 }) << 16);
                // Isochronous OUT is type 1, IN type 5; never sent again.
                w(e + 4, (1 | (dci & 1) << 2) << 3 | ep.mps << 16);
                w(e + 8, ring as u32);
                w(e + 12, (ring >> 32) as u32);
                w(e + 16, ep.mps | ep.mps << 16);
            }
        }
        self.command(Trb::new(ring::TYPE_CONFIGURE_ENDPOINT, input, 0, slot << 24)).map(|_| ())
    }

    /// Sends `data` with a request.
    pub(super) fn tell(&mut self, ep0: &mut Ring, slot: u32, buf: u64, packet: (u8, u8, u16, u16), data: &[u8]) -> bool {
        // SAFETY: the slot's buffer, a page.
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), buf as *mut u8, data.len()) };
        let (kind, request, value, index) = packet;
        self.ask(ep0, slot, setup(kind, request, value, index, data.len() as u16), Some((buf, data.len() as u16)))
    }

    /// The first `n` bytes the device answers to a request, zeros after
    /// what it gave.
    pub(super) fn told(&mut self, ep0: &mut Ring, slot: u32, buf: u64, packet: (u8, u8, u16, u16), n: u16) -> Option<&'static [u8]> {
        clear(buf, n as usize);
        let (kind, request, value, index) = packet;
        // SAFETY: as in `tell`; read before the next request.
        self.ask(ep0, slot, setup(kind, request, value, index, n), Some((buf, n)))
            .then(|| unsafe { core::slice::from_raw_parts(buf as *const u8, n as usize) })
    }

    /// Chooses the rate of a class 2 device's clock.
    fn clock(&mut self, ep0: &mut Ring, slot: u32, buf: u64, control: u8, c: audio::Clock) -> Option<u32> {
        let entity = |id: u8| (id as u16) << 8 | control as u16;
        if let Some((id, pin)) = c.selector {
            self.tell(ep0, slot, buf, (0x21, 1, 0x0100, entity(id)), &[pin]);
        }
        let ranges = self.told(ep0, slot, buf, (0xA1, 2, 0x0100, entity(c.source)), 2 + 12 * 32)?;
        let rate = audio::rate_two(ranges)?;
        self.tell(ep0, slot, buf, (0x21, 1, 0x0100, entity(c.source)), &rate.to_le_bytes());
        // One with a rate of its own says no: what it has is what counts.
        let now = self.told(ep0, slot, buf, (0xA1, 1, 0x0100, entity(c.source)), 4)?;
        let now = u32::from_le_bytes(now.try_into().ok()?);
        (8_000..=audio::RATE_MAX).contains(&now).then_some(now)
    }

    /// Between what the volume of unit `u` goes. All its channels are heard.
    fn level(&mut self, ep0: &mut Ring, slot: u32, buf: u64, f: Found, u: Unit) -> Option<Level> {
        let entity = (u.id as u16) << 8 | f.control as u16;
        for ch in bits(u.mute) {
            self.tell(ep0, slot, buf, (0x21, 1, 0x0100 | ch, entity), &[0]);
        }
        let word = |b: &[u8], at: usize| i16::from_le_bytes([b[at], b[at + 1]]);
        let value = 0x0200 | bits(u.volume).next()?;
        let (low, high) = if f.two {
            // The first range; a count before it.
            let r = self.told(ep0, slot, buf, (0xA1, 2, value, entity), 8).filter(|r| r[0] != 0)?;
            (word(r, 2), word(r, 4))
        } else {
            let low = self.told(ep0, slot, buf, (0xA1, 0x82, value, entity), 2).map(|b| word(b, 0))?;
            (low, self.told(ep0, slot, buf, (0xA1, 0x83, value, entity), 2).map(|b| word(b, 0))?)
        };
        let l = Level { unit: u, low, high };
        // With one volume for all, each side's own stays at its best.
        if u.volume & 1 != 0 {
            self.set_level(ep0, slot, buf, f.control, Level { unit: Unit { volume: u.volume & !1, ..u }, ..l }, 100);
        }
        Some(l)
    }

    /// The volume of `l` to `percent`; what jinxed has to do itself. None if
    /// the device says no.
    fn set_level(&mut self, ep0: &mut Ring, slot: u32, buf: u64, control: u8, l: Level, percent: u8) -> Option<u8> {
        let entity = (l.unit.id as u16) << 8 | control as u16;
        let (set, rest) = audio::volume(percent, l.low, l.high);
        let mut ok = true;
        // One for all, or each.
        let chosen = |v: u16| bits(if v & 1 != 0 { 1 } else { v });
        for ch in chosen(l.unit.volume) {
            ok &= self.tell(ep0, slot, buf, (0x21, 1, 0x0200 | ch, entity), &set.to_le_bytes());
        }
        for ch in chosen(l.unit.mute) {
            self.tell(ep0, slot, buf, (0x21, 1, 0x0100 | ch, entity), &[(percent == 0) as u8]);
        }
        ok.then_some(rest)
    }

    /// Asks sound card `i` something, its packets still going.
    pub(super) fn talk<R>(&mut self, i: usize, f: impl FnOnce(&mut Xhci, &mut Ring, u32, u64) -> R) -> Option<R> {
        let a = self.audio[i].as_mut()?;
        let (slot, buf) = (a.slot, a.buf);
        let mut ep0 = a.ep0.take()?;
        self.net_from = self.total;
        let r = f(self, &mut ep0, slot, buf);
        if let Some(a) = self.audio[i].as_mut() {
            a.ep0 = Some(ep0);
        }
        Some(r)
    }

    /// Chooses the setting of stream `s` that has sound, and its rate.
    fn open(&mut self, i: usize, s: Stream, into: bool) -> bool {
        self.talk(i, |x, ep0, slot, buf| {
            if !x.ask(ep0, slot, setup(1, 11, s.setting as u16, s.interface as u16, 0), None) {
                return false;
            }
            if s.tell_rate {
                let address = s.endpoint.number as u16 | (into as u16) << 7;
                // One with a single rate may say no.
                x.tell(ep0, slot, buf, (0x22, 1, 0x0100, address), &s.rate.to_le_bytes()[..3]);
            }
            true
        }) == Some(true)
    }

    /// Stops one way of card `i`, if it goes: its endpoint lets go of what it
    /// had queued, and the setting without sound is chosen.
    fn stop(&mut self, i: usize, out: bool) {
        let Some(w) = self.audio[i].as_mut().and_then(|a| a.way(out)).filter(|w| w.on) else { return };
        w.on = false;
        let (s, dci, next) = (w.s, w.dci, w.ring.next());
        self.talk(i, |x, ep0, slot, _| {
            let target = slot << 24 | dci << 16;
            let _ = x.command(Trb::new(ring::TYPE_STOP_ENDPOINT, 0, 0, target));
            let _ = x.command(Trb::new(ring::TYPE_SET_TR_DEQUEUE, next, 0, target));
            x.ask(ep0, slot, setup(1, 11, 0, s.interface as u16, 0), None);
        });
    }

    /// Keeps one way of card `i` going: it is started if it does not, and
    /// again if nothing went for a while, a few times in a row; after that
    /// the card has it no more. True if it goes; false: at the next tick
    /// maybe.
    fn keep(&mut self, i: usize, out: bool, now: u64) -> Option<bool> {
        let w = self.audio[i].as_mut()?.way(out)?;
        if w.on && now - w.moved > STUCK_MS {
            self.stop(i, out);
        }
        let a = self.audio[i].as_mut()?;
        let w = a.way(out)?;
        if w.on {
            return Some(true);
        }
        w.starts += 1;
        if w.starts > RESTARTS {
            if out {
                a.out = None;
            } else {
                a.input = None;
            }
            return None;
        }
        w.ring.drop_all();
        let s = w.s;
        if let Some(i) = a.input.as_mut().filter(|_| !out) {
            i.read = i.way.ring.queued();
        }
        if out {
            // What is left may be at another card's rate.
            let left = mixed();
            (left.from, left.n) = (0, 0);
        }
        let on = self.open(i, s, !out);
        let w = self.audio[i].as_mut()?.way(out)?;
        (w.on, w.moved) = (on, now);
        Some(on)
    }

    fn play(&mut self, volume: u8, now: u64, mut mix: impl FnMut(&mut [i16], u8)) -> Option<()> {
        let at = self.audio.iter().position(|a| a.as_ref().is_some_and(|a| a.out.is_some()));
        for i in (0..MAX).filter(|i| Some(*i) != at) {
            self.stop(i, true);
        }
        let i = at?;
        if !self.keep(i, true, now)? {
            return Some(());
        }
        let (a, db) = (self.audio[i].as_mut()?, self.db);
        let (slot, o) = (a.slot, a.out.as_mut()?);
        if let Some(e) = o.ear.as_mut() {
            let mps = o.way.s.feedback.map_or(0, |f| f.mps.min(HEAR_ROOM as u32));
            for i in 0..HEAR {
                if e.at[i] == 0 {
                    e.listen(db, slot, i, mps);
                }
            }
        }
        let a = self.audio[i].as_mut()?;
        let (level, control) = (a.level, a.control);
        let o = a.out.as_mut()?;
        if o.set != Some(volume) && (o.set.is_none() || now - o.sent > VOLUME_MS) {
            (o.set, o.sent) = (Some(volume), now);
            let rest = level.and_then(|l| self.talk(i, |x, ep0, slot, buf| x.set_level(ep0, slot, buf, control, l, volume)).flatten());
            self.audio[i].as_mut()?.out.as_mut()?.rest = rest.unwrap_or(volume);
        }
        let (a, db) = (self.audio[i].as_mut()?, self.db);
        let (slot, o) = (a.slot, a.out.as_mut()?);
        let w = &mut o.way;
        let (frame, bytes) = (w.s.frame() as usize, w.s.bytes as usize);
        let ready = mixed();
        while w.ring.waiting() < w.packets {
            let n = (o.pace.next() as usize).min(w.room as usize / frame);
            while ready.n < n {
                let mut block = [0i16; 2 * BLOCK];
                mix(&mut block, o.rest);
                for x in block.chunks_exact(2) {
                    w.resample.push([x[0], x[1]], |x| ready.push(x));
                }
            }
            let at = w.buf(w.ring.queued());
            // SAFETY: the packet's own memory; the controller is done with it.
            let packet = unsafe { core::slice::from_raw_parts_mut(at as *mut u8, n * frame) };
            for f in packet.chunks_exact_mut(frame) {
                audio::put(ready.pop(), f, bytes);
            }
            // The last one says so too, or no one would know it is done.
            let say = if w.ring.queued() % w.say == 0 || w.ring.waiting() + 1 == w.packets { 1 << 5 } else { 0 };
            w.ring.push(Trb::new(ring::TYPE_ISOCH, at, (n * frame) as u32, SOON | say));
        }
        wr(db + 4 * slot as u64, w.dci);
        Some(())
    }

    /// The card that records: the one that plays, as one talks in the headset
    /// one hears, else the last one plugged in.
    fn microphone(&self) -> Option<usize> {
        let has = |i: &usize| self.audio[*i].as_ref().is_some_and(|a| a.input.is_some());
        let plays = self.audio.iter().position(|a| a.as_ref().is_some_and(|a| a.out.is_some()));
        plays.filter(has).or((0..MAX).find(has))
    }

    fn record(&mut self, listen: bool, now: u64, mut hear: impl FnMut(&[i16])) -> Option<()> {
        let at = self.microphone();
        for i in (0..MAX).filter(|i| !listen || Some(*i) != at) {
            self.stop(i, false);
        }
        let k = at?;
        if !listen {
            // The next program that listens gets as many tries.
            self.audio[k].as_mut()?.input.as_mut()?.way.starts = 0;
            return Some(());
        }
        if !self.keep(k, false, now)? {
            return Some(());
        }
        let (a, db) = (self.audio[k].as_mut()?, self.db);
        let (slot, i) = (a.slot, a.input.as_mut()?);
        let w = &mut i.way;
        let (frame, bytes) = (w.s.frame() as usize, w.s.bytes as usize);
        let mut block = [0i16; 2 * BLOCK];
        let mut n = 0;
        while i.read < w.ring.done() {
            let got = (i.got[i.read % w.packets] as usize).min(w.room as usize);
            // SAFETY: a packet's own memory; the controller is done with it.
            let packet = unsafe { core::slice::from_raw_parts(w.buf(i.read) as *const u8, got) };
            for f in packet.chunks_exact(frame) {
                w.resample.push(audio::take(f, bytes), |x| {
                    block[n..n + 2].copy_from_slice(&x);
                    n += 2;
                    if n == block.len() {
                        hear(&block);
                        n = 0;
                    }
                });
            }
            i.read += 1;
        }
        hear(&block[..n]);
        while w.ring.waiting() < w.packets {
            let k = w.ring.queued();
            i.got[k % w.packets] = 0;
            w.ring.push(Trb::new(ring::TYPE_ISOCH, w.buf(k), w.room, SOON | 1 << 5 | 1 << 2));
        }
        wr(db + 4 * slot as u64, w.dci);
        Some(())
    }
}

/// Is there a microphone on USB?
pub fn hears() -> bool {
    all().any(|x| x.microphone().is_some())
}

/// Every timer tick: keeps the sound card playing what `mix` gives, 48 000
/// frames a second at the volume it is told. False if there is none.
pub fn play(volume: u8, mut mix: impl FnMut(&mut [i16], u8)) -> bool {
    let mut plays = false;
    for x in all() {
        if plays {
            (0..MAX).for_each(|i| x.stop(i, true));
        } else {
            plays = x.play(volume, sched::now_ms(), &mut mix).is_some();
        }
    }
    plays
}

/// Every timer tick: `hear` gets what the microphone heard since the last
/// one if a program listens (`listen`), and it is off if not. False if there
/// is none.
pub fn record(listen: bool, mut hear: impl FnMut(&[i16])) -> bool {
    let mut hears = false;
    for x in all() {
        hears |= x.record(listen && !hears, sched::now_ms(), &mut hear).is_some();
    }
    hears
}
