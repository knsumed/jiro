//! A Bluetooth adapter on USB: commands on endpoint 0, events and data a
//! packet a transfer. What they say is in `crate::bluetooth`.

use jinxed::bt::host::ACL_MAX;
use jinxed::usb::bt::{Found, PACKET_MAX};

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

pub struct Radio {
    pub slot: u32,
    ep0: Ring,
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
    /// The last part of the command the adapter has not taken yet.
    sent: Option<u64>,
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
            self.sent.take_if(|at| *at == t.param);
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
        let id = unsafe { read_volatile((buf + 8) as *const [u8; 4]) };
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
        if !bluetooth::plugged(id) {
            return None;
        }
        let radio = Radio {
            slot,
            ep0,
            events,
            data,
            dci_out,
            ring_out,
            tx: [0; TX],
            pages,
            out,
            command: buf,
            sent: None,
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
        bluetooth::tick(now);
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
        let Some(c) = r.sent.is_none().then(bluetooth::next_command).flatten() else { return };
        // SAFETY: a page of the device's, which it is not reading.
        unsafe { core::ptr::copy_nonoverlapping(c.as_ptr(), r.command as *mut u8, c.len()) };
        r.ep0.push(Trb::new(ring::TYPE_SETUP, setup(0x20, 0, 0, 0, c.len() as u16), 8, 1 << 6 | 2 << 16));
        r.ep0.push(Trb::new(ring::TYPE_DATA, r.command, c.len() as u32, 0));
        r.sent = Some(r.ep0.push(Trb::new(ring::TYPE_STATUS, 0, 0, 1 << 5 | 1 << 16)));
        wr(db + 4 * r.slot as u64, 1);
    }
}
