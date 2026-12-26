//! A Bluetooth adapter on USB: commands on endpoint 0, events and data a
//! packet a transfer. What they say is in `crate::bluetooth`.

use jinxed::bt::firmware::{Id, OUT};
use jinxed::bt::host::ACL_MAX;
use jinxed::bt::voice::{Packets, PACKET};
use jinxed::usb::audio::Endpoint;
use jinxed::usb::bt::{Found, Voice, MAKERS, PACKET_MAX};
use jinxed::usb::iso::IsoRing;

use super::*;
use crate::bluetooth;

/// Transfers waiting for events, and for data: no more than these come in a
/// tick, whatever the adapter does.
const RX: usize = 16;
const PAGES: usize = 2 * RX * PACKET_MAX as usize / PAGE as usize;
/// Packets on their way out, each with its half of a page.
/// Four: with an adapter that takes small pieces, sound is several a tick.
const TX: usize = 4;
const PART: u64 = PAGE / 2;
/// How long (ms) the adapter may take none of them.
const STUCK_MS: u64 = 5_000;
/// Packets of voice queued each way, a millisecond each; and how long (ms)
/// none may move.
const VOICE: usize = 32;
const SILENT_MS: u64 = 1_000;
const _: () = assert!(2 * VOICE * PACKET <= PAGE as usize);
const _: () = assert!(ACL_MAX as u64 <= PART);

/// An endpoint in, and its transfers: where each is in the ring, and for
/// those that came, how long. They come in the order they were asked for.
struct In {
    dci: u32,
    mps: u32,
    ring: Ring,
    rx: [(u64, Option<u32>); RX],
    head: usize,
}

/// The interface for voice, and what goes on there: `call`.
struct Calls {
    v: Voice,
    at: At,
    input: u64,
    /// Into the PC, and out of it: the endpoints' index, their rings, and
    /// one page for the packets of both.
    dci: [u32; 2],
    rings: [IsoRing; 2],
    page: u64,
    call: Option<Call>,
    /// The link that got nowhere: it is not tried again.
    bad: Option<u16>,
}

struct Call {
    link: u16,
    wide: bool,
    /// The setting's packet size.
    mps: u16,
    packets: Packets,
    /// Bytes of each packet that came, and packets used.
    got: [u16; VOICE],
    read: usize,
    moved: u64,
}

pub struct Radio {
    pub slot: u32,
    /// The last endpoint there is without voice.
    keys: u32,
    calls: Option<Calls>,
    /// Out while it is asked for another setting.
    ep0: Option<Ring>,
    events: In,
    data: In,
    dci_out: u32,
    ring_out: Ring,
    /// Where each packet out is in its ring (0: none).
    tx: [u64; TX],
    pages: [u64; PAGES],
    /// For the packets out, and a command.
    out: [u64; TX / 2],
    command: u64,
    /// The request the adapter has not taken yet: where its parts are, and
    /// how much it asks for.
    sent: Option<([u64; 3], usize)>,
    /// How that ended.
    done: Option<u32>,
    /// Since when it takes no packet.
    full: Option<u64>,
    started: bool,
    dead: bool,
}

impl Radio {
    /// Where transfer `i` of the events (`k` = 0) or the data (1) goes.
    fn buf(&self, k: usize, i: usize) -> u64 {
        const EACH: usize = PAGE as usize / PACKET_MAX as usize;
        let n = k * RX + i;
        self.pages[n / EACH] + (n % EACH) as u64 * PACKET_MAX as u64
    }

    fn listen(&mut self, db: u64, k: usize, i: usize) {
        let buf = self.buf(k, i);
        let e = if k == 0 { &mut self.events } else { &mut self.data };
        e.rx[i] = (e.ring.push(Trb::new(ring::TYPE_NORMAL, buf, e.mps, 1 << 5 | 1 << 2)), None);
        wr(db + 4 * self.slot as u64, e.dci);
    }

    /// Event `t` of its slot.
    pub fn handle(&mut self, t: Trb) {
        if t.param == 0 {
            return;
        }
        if t.endpoint() == 1 {
            let good = t.code() == 1 || t.code() == 13;
            // Refused, it ends at any of its parts.
            if self.sent.is_some_and(|(at, _)| at[2] == t.param || at.contains(&t.param) && !good) {
                self.done = Some(t.code());
            }
            return;
        } else if let Some((k, c)) = self.calls.as_mut().and_then(|c| Some((c.dci.iter().position(|&d| d == t.endpoint())?, c))) {
            // Voice that is lost is lost: it goes on.
            let Some(n) = c.rings[k].ends(t.param) else { return };
            let ok = t.code() == 1 || t.code() == 13;
            if let Some(call) = c.call.as_mut().filter(|_| k == 0) {
                call.got[n % VOICE] = if ok { (call.mps as u32).saturating_sub(t.status & 0xFF_FFFF) as u16 } else { 0 };
                if call.got[n % VOICE] > 0 {
                    call.moved = sched::now_ms();
                }
            }
            return;
        } else if t.endpoint() == self.dci_out {
            let Some(at) = self.tx.iter_mut().find(|at| **at == t.param) else { return };
            *at = 0;
            self.full = None;
        } else {
            let e = if t.endpoint() == self.events.dci { &mut self.events } else { &mut self.data };
            let Some(r) = e.rx.iter_mut().find(|r| r.0 == t.param && r.1.is_none()) else { return };
            r.1 = Some(e.mps.saturating_sub(t.status & 0xFF_FFFF));
        }
        self.dead |= t.code() != 1 && t.code() != 13;
    }
}

impl Xhci {
    /// Adapter `f` in `slot`: configured. The timer starts to listen.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn radio(&mut self, frames: &mut FrameAllocator, at: At, slot: u32, f: Found, input: u64, mut ep0: Ring, buf: u64) -> Option<()> {
        if bluetooth::there() {
            return None;
        }
        clear(buf, 18);
        if !self.control(&mut ep0, slot, setup(0x80, 6, 0x0100, 0, 18), Some((buf, 18))) {
            return None;
        }
        // SAFETY: the device's page.
        let id = Id::of(unsafe { &read_volatile(buf as *const [u8; 18]) });
        if f.own && !MAKERS.contains(&id.vendor) {
            return None;
        }
        let mut ring = || self.state.page_for(frames, slot).map(|m| unsafe { Ring::new(m as *mut Trb, m) });
        let (ring_event, ring_in, ring_out) = (ring()?, ring()?, ring()?);
        let mut pages = [0; PAGES];
        for p in pages.iter_mut() {
            *p = self.state.page_for(frames, slot)?;
        }
        let out = [self.state.page_for(frames, slot)?, self.state.page_for(frames, slot)?];
        let into = |n: u8, mps, ring| In { dci: n as u32 * 2 + 1, mps, ring, rx: [(0, None); RX], head: 0 };
        let (events, data) = (into(f.events.0, f.events.1, ring_event), into(f.data_in.0, f.data_in.1, ring_in));
        let dci_out = f.data_out.0 as u32 * 2;
        let pipes = [
            Pipe { every: Some(interval(at.speed, f.events.2)), ..Pipe::plain(events.dci, events.mps, &events.ring) },
            Pipe::plain(data.dci, data.mps, &data.ring),
            Pipe::plain(dci_out, f.data_out.1, &ring_out),
        ];
        self.bulk_pipes(at, slot, input, 0, &pipes)?;
        if !self.control(&mut ep0, slot, setup(0, 9, f.config as u16, 0, 0), None) {
            return None;
        }
        let keys = pipes.iter().map(|p| p.dci).fold(1, u32::max);
        let calls = f.voice.and_then(|v| {
            let mut page = || self.state.page_for(frames, slot);
            let rings = [[page()?, page()?], [page()?, page()?]];
            Some(Calls {
                v,
                at,
                input,
                dci: [v.into as u32 * 2 + 1, v.out as u32 * 2],
                // SAFETY: pages just taken, zeroed, of this slot.
                rings: rings.map(|r| unsafe { IsoRing::new(r) }),
                page: page()?,
                call: None,
                bad: None,
            })
        });
        let can = |wide| calls.as_ref().is_some_and(|c| c.v.road(wide).is_some());
        if !bluetooth::plugged(id, (can(false), can(true))) {
            return None;
        }
        let radio = Radio {
            slot,
            keys,
            calls,
            ep0: Some(ep0),
            events,
            data,
            dci_out,
            ring_out,
            tx: [0; TX],
            pages,
            out,
            command: buf,
            sent: None,
            done: None,
            full: None,
            started: false,
            dead: false,
        };
        self.radio = Some(radio);
        Some(())
    }

    /// From the timer: what came, and what is to be sent.
    pub(super) fn radio_tick(&mut self, now: u64) {
        let db = self.db;
        let Some(r) = self.radio.as_mut().filter(|r| !r.dead) else {
            // Also when the user turns it on again.
            if self.radio.is_some() {
                bluetooth::broken();
            }
            return;
        };
        if !r.started {
            r.started = true;
            (0..2 * RX).for_each(|n| r.listen(db, n / RX, n % RX));
        }
        for k in 0..2 {
            for _ in 0..RX {
                let e = if k == 0 { &mut r.events } else { &mut r.data };
                let i = e.head;
                let Some(n) = e.rx[i].1 else { break };
                e.head = (i + 1) % RX;
                // SAFETY: its own part of a page of the device's, `mps`
                // bytes at most, which it does not write now.
                bluetooth::said(k == 1, unsafe { core::slice::from_raw_parts(r.buf(k, i) as *const u8, n as usize) });
                r.listen(db, k, i);
            }
        }
        self.asked();
        bluetooth::tick(now);
        self.voice(now);
        let Some(r) = self.radio.as_mut() else { return };
        for i in 0..TX {
            if r.tx[i] != 0 {
                continue;
            }
            let at = r.out[i / 2] + (i % 2) as u64 * PART;
            // SAFETY: its own part of the page, which the adapter is not
            // reading.
            let Some(n) = bluetooth::next_data(unsafe { &mut *(at as *mut [u8; ACL_MAX]) }) else { break };
            r.tx[i] = r.ring_out.push(Trb::new(ring::TYPE_NORMAL, at, n as u32, 1 << 5));
            wr(db + 4 * r.slot as u64, r.dci_out);
        }
        if r.tx.iter().all(|&t| t == 0) {
            r.full = None;
        } else if now.saturating_sub(*r.full.get_or_insert(now)) > STUCK_MS {
            r.dead = true;
        }
        // Nothing waits for it here: `handle` hears that it was taken.
        // SAFETY: a page of the device's, which it does not use now.
        let page = unsafe { &mut *(r.command as *mut [u8; OUT]) };
        let Some(ep0) = r.ep0.as_mut() else { return };
        let Some(packet) = r.sent.is_none().then(|| bluetooth::next_request(page)).flatten() else { return };
        let (into, len) = (packet & 0x80 != 0, (packet >> 48) as usize);
        if into {
            // Less than it was asked for may come.
            clear(r.command, OUT);
        }
        let first = ep0.push(Trb::new(ring::TYPE_SETUP, packet, 8, 1 << 6 | if len == 0 { 0 } else { 2 + into as u32 } << 16));
        let data = if len == 0 { first } else { ep0.push(Trb::new(ring::TYPE_DATA, r.command, len.min(OUT) as u32, (into as u32) << 16)) };
        let last = ep0.push(Trb::new(ring::TYPE_STATUS, 0, 0, 1 << 5 | ((len == 0 || !into) as u32) << 16));
        r.sent = Some(([first, data, last], if into { len.min(OUT) } else { 0 }));
        wr(db + 4 * r.slot as u64, 1);
    }

    /// Chooses setting `n` of the interface for voice, and tells the
    /// controller of its endpoints, or that they are gone (`mps` = 0).
    fn voice_setting(&mut self, n: u8, mps: u16) -> bool {
        let Some(r) = self.radio.as_mut() else { return false };
        let (slot, keys) = (r.slot, r.keys);
        let Some(c) = r.calls.as_mut() else { return false };
        let (at, input, dci) = (c.at, c.input, c.dci);
        c.rings.iter_mut().for_each(|r| r.drop_all());
        let next = [c.rings[0].next(), c.rings[1].next()];
        self.net_from = self.total;
        if mps == 0 {
            for d in dci {
                let _ = self.command(Trb::new(ring::TYPE_STOP_ENDPOINT, 0, 0, slot << 24 | d << 16));
            }
            let _ = self.isochronous(at, slot, keys, 1 << dci[0] | 1 << dci[1], input, &[]);
        } else {
            let one = |k: usize| {
                let every = if at.speed >= hub::HIGH { 3 } else { 0 };
                Some((dci[k], Endpoint { number: (dci[k] / 2) as u8, mps: mps as u32, every }, next[k]))
            };
            if self.isochronous(at, slot, keys, 0, input, &[one(0), one(1)]).is_none() {
                return false;
            }
        }
        let Some(mut ep0) = self.radio.as_mut().and_then(|r| r.ep0.take()) else { return false };
        let good = self.ask(&mut ep0, slot, setup(1, 11, n as u16, 1, 0), None);
        if let Some(r) = self.radio.as_mut() {
            r.ep0 = Some(ep0);
        }
        good
    }

    /// From the timer: voice both ways while there is a link for it. The
    /// setting is changed between two requests.
    fn voice(&mut self, now: u64) {
        let link = bluetooth::voice();
        let Some(r) = self.radio.as_mut() else { return };
        let idle = r.sent.is_none();
        let Some(c) = r.calls.as_mut() else { return };
        c.bad = c.bad.filter(|b| link.is_some_and(|l| l.0 == *b));
        let same = |a: &Call| link == Some((a.link, a.wide));
        if let Some(call) = c.call.as_ref().filter(|a| !same(a) || now.saturating_sub(a.moved) > SILENT_MS) {
            if idle {
                if same(call) {
                    crate::serial::write_str("bluetooth: the adapter gives no voice\n");
                    c.bad = link.map(|l| l.0);
                }
                c.call = None;
                self.voice_setting(0, 0);
            }
            return;
        }
        if c.call.is_none() {
            let Some(((link, wide), road)) = link.filter(|l| idle && c.bad != Some(l.0)).and_then(|l| Some((l, c.v.road(l.1)?))) else { return };
            let mps = road.mps;
            if !self.voice_setting(road.setting, mps) {
                crate::serial::write_str("bluetooth: the adapter does not open its way for voice\n");
                if let Some(c) = self.radio.as_mut().and_then(|r| r.calls.as_mut()) {
                    c.bad = Some(link);
                }
                return;
            }
            let Some(c) = self.radio.as_mut().and_then(|r| r.calls.as_mut()) else { return };
            c.call = Some(Call { link, wide, mps, packets: Packets::new(link, wide, mps as usize, road.payload), got: [0; VOICE], read: c.rings[0].queued(), moved: now });
        }
        let (Some(r), db) = (self.radio.as_mut(), self.db) else { return };
        let slot = r.slot;
        let Some(c) = r.calls.as_mut() else { return };
        let (Some(call), [into, out]) = (c.call.as_mut(), &mut c.rings) else { return };
        let buf = |k: usize, n: usize| c.page + ((k * VOICE + n % VOICE) * PACKET) as u64;
        while call.read < into.done() {
            let n = (call.got[call.read % VOICE] as usize).min(PACKET);
            // SAFETY: a packet's own memory; the controller is done with it.
            let b = unsafe { core::slice::from_raw_parts(buf(0, call.read) as *const u8, n) };
            call.packets.came(b, bluetooth::heard_voice);
            call.read += 1;
        }
        while into.waiting() < VOICE {
            let n = into.queued();
            call.got[n % VOICE] = 0;
            into.push(Trb::new(ring::TYPE_ISOCH, buf(0, n), call.mps as u32, audio::SOON | 1 << 5 | 1 << 2));
        }
        while out.waiting() < VOICE {
            let at = buf(1, out.queued());
            // SAFETY: as above.
            let n = call.packets.next(unsafe { &mut (&mut *(at as *mut [u8; PACKET]))[..call.mps as usize] }, bluetooth::next_voice);
            out.push(Trb::new(ring::TYPE_ISOCH, at, n as u32, audio::SOON | 1 << 5));
        }
        c.dci.iter().for_each(|&d| wr(db + 4 * slot as u64, d));
    }

    /// Tells how the last request ended, if it did.
    fn asked(&mut self) {
        let Some(r) = self.radio.as_mut() else { return };
        let Some(code) = r.done.take() else { return };
        let Some((_, len)) = r.sent.take() else { return };
        let good = code == 1 || code == 13;
        // SAFETY: a page of the device's, which it does not write now.
        r.dead |= !bluetooth::ended(good.then(|| unsafe { core::slice::from_raw_parts(r.command as *const u8, len) }));
        let (slot, next) = (r.slot, r.ep0.as_ref().map_or(0, |e| e.next()));
        if code == STALL {
            self.go_on(slot, next);
        } else if !good {
            r.dead = true;
        }
    }

    /// From the task that hands an adapter its firmware, between two ticks.
    fn radio_now(&mut self, now: u64) {
        if self.radio.is_none() {
            return;
        }
        while let Some(t) = self.events.next() {
            if self.handle(t, now) {
                sched::wake_key();
            }
        }
        wr64(self.ir + 0x18, self.events.dequeue());
        self.radio_tick(now);
    }
}

/// Goes on with the Bluetooth adapter, between two ticks.
pub fn radio_pump(now: u64) {
    all().for_each(|x| x.radio_now(now));
}
