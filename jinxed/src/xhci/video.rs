//! A webcam (`jinxed::usb::video` reads its descriptors and puts its pictures
//! together): asked for a size, it sends payloads over an isochronous or a
//! bulk endpoint, taken from the timer into memory of their own, and given on
//! to `camera`. Its endpoint is there only while it sends, so that it takes
//! nothing of the bus else.
//! shortcut: one camera a controller, the first plugged in.

use jinxed::usb::iso::IsoRing;
use jinxed::usb::video::{self, Cutter, Found, Kind, Link, Mode, Part, Pictures};

use super::*;

/// Transfers that wait, a page each: 40 ms of a fast camera.
const WAIT: usize = 320;
/// With nothing sent for this long (ms), it has stopped.
const STUCK_MS: u64 = 3000;
const SOON: u32 = 1 << 31;
/// What `Run::got` has for a transfer that went wrong.
const LOST: u16 = u16::MAX;

/// Where the pages of the transfers are, the last two for their ring: a page
/// of addresses. Taken once, and kept: no camera and no program but this one
/// has them.
static mut PAGES: u64 = 0;

fn memory(frames: &mut FrameAllocator) -> Option<&'static [u64]> {
    // SAFETY: only from the timer and calls, never both; the page is jinxed's
    // own, and set once whole.
    unsafe {
        if PAGES == 0 {
            let all = page(frames)?;
            for i in 0..WAIT + 2 {
                let Some(p) = page(frames) else {
                    (0..i).for_each(|k| frames.free(*(all as *const u64).add(k)));
                    frames.free(all);
                    return None;
                };
                *(all as *mut u64).add(i) = p;
            }
            PAGES = all;
        }
        Some(core::slice::from_raw_parts(PAGES as *const u64, WAIT + 2))
    }
}

pub struct Video {
    pub slot: u32,
    at: At,
    /// Not there if its microphone has it.
    pub(super) ep0: Option<Ring>,
    buf: u64,
    input: u64,
    /// The highest context of its other endpoints.
    pub(super) last: u32,
    f: Found,
    desc: &'static [u8],
    /// It is told from one plugged in later by this.
    gen: u32,
    run: Option<Run>,
}

struct Run {
    link: Link,
    dci: u32,
    ring: IsoRing,
    memory: &'static [u64],
    room: u32,
    got: [u16; WAIT],
    read: usize,
    pictures: Pictures,
    cutter: Cutter,
    /// When something last came.
    moved: u64,
}

impl Video {
    pub fn handle(&mut self, t: Trb, now: u64) {
        let Some(r) = self.run.as_mut().filter(|r| r.dci == t.endpoint()) else { return };
        if let Some(n) = r.ring.ends(t.param) {
            let ok = t.code() == 1 || t.code() == 13;
            r.got[n % WAIT] = if ok { r.room.saturating_sub(t.status & 0xFF_FFFF) as u16 } else { LOST };
            if ok {
                r.moved = now;
            }
        }
    }
}

/// What jinxed knows of the camera there is.
#[derive(Clone, Copy)]
pub struct Camera {
    pub desc: &'static [u8],
    pub streaming: u8,
    pub gen: u32,
}

impl Camera {
    pub fn modes(&self) -> impl Iterator<Item = Mode<'static>> + Clone {
        video::modes(self.desc, self.streaming)
    }
}

impl Xhci {
    /// The camera of the device in `slot`, whose configuration's first bytes
    /// are in `buf`, and a page with all of them.
    pub(super) fn find_video(&mut self, frames: &mut FrameAllocator, ep0: &mut Ring, slot: u32, buf: u64, speed: u32) -> Option<(Found, &'static [u8])> {
        if self.video.is_some() {
            return None;
        }
        // SAFETY: the slot's buffer.
        let (total, first) = unsafe { (read_volatile((buf + 2) as *const u16) as usize, core::slice::from_raw_parts(buf as *const u8, 255)) };
        if total <= 255 && video::find(&first[..total], speed >= hub::HIGH).is_none() {
            return None;
        }
        let whole = self.state.page_for(frames, slot)?;
        let total = total.min(PAGE as usize) as u16;
        self.net_from = self.total;
        if !self.ask(ep0, slot, setup(0x80, 6, 0x0200, 0, total), Some((whole, total))) {
            return None;
        }
        // SAFETY: a page of the slot's, filled, and not written again.
        let desc = unsafe { core::slice::from_raw_parts(whole as *const u8, total as usize) };
        Some((video::find(desc, speed >= hub::HIGH)?, desc))
    }

    /// Camera `f` in `slot`, configured: ready, and off until `start`.
    pub(super) fn video(&mut self, at: At, slot: u32, (f, desc): (Found, &'static [u8]), input: u64, buf: u64) {
        static LAST: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        let gen = LAST.fetch_add(1, core::sync::atomic::Ordering::Relaxed) + 1;
        self.video = Some(Video { slot, at, ep0: None, buf, input, last: 1, f, desc, gen, run: None });
    }

    /// Asks the camera something: on its own, or its microphone's, endpoint 0.
    fn talk_video<R>(&mut self, f: impl FnOnce(&mut Xhci, &mut Ring, u32, u64) -> R) -> Option<R> {
        let v = self.video.as_mut()?;
        let (slot, buf) = (v.slot, v.buf);
        self.net_from = self.total;
        if let Some(mut ep0) = v.ep0.take() {
            let r = f(self, &mut ep0, slot, buf);
            self.video.as_mut()?.ep0 = Some(ep0);
            return Some(r);
        }
        let i = self.audio.iter().position(|a| a.as_ref().is_some_and(|a| a.slot == slot))?;
        self.talk(i, f)
    }

    /// Tells the controller of the camera's endpoint, or (None) that it is
    /// gone.
    fn pipe(&mut self, dci: u32, link: Option<(Link, u64)>) -> Option<()> {
        let v = self.video.as_ref()?;
        let (c, at, slot, input) = (self.ctx, v.at, v.slot, v.input);
        let last = if link.is_some() { v.last.max(dci) } else { v.last };
        // SAFETY: the slot's input context, a page.
        unsafe {
            core::ptr::write_bytes(input as *mut u8, 0, PAGE as usize);
            let w = |o: u64, v: u32| write_volatile((input + o) as *mut u32, v);
            w(0, if link.is_none() { 1 << dci } else { 0 });
            w(4, 1 | if link.is_some() { 1 << dci } else { 0 });
            w(c, at.route | at.speed << 20 | last << 27);
            w(c + 4, at.root << 16);
            w(c + 8, at.tt.0 as u32 | (at.tt.1 as u32) << 8);
            if let Some((l, ring)) = link {
                let e = c * (dci as u64 + 1);
                // 2^n times 125 us.
                let every = l.every as u32 + if at.speed >= hub::HIGH { 0 } else { 3 };
                w(e, if l.bulk { 0 } else { every << 16 | l.mult << 8 });
                // Isochronous IN is type 5, bulk IN 6, sent again three times.
                w(e + 4, if l.bulk { 6 << 3 | 3 << 1 } else { 5 << 3 } | l.burst << 8 | l.mps << 16);
                w(e + 8, ring as u32);
                w(e + 12, (ring >> 32) as u32);
                w(e + 16, l.bytes | if l.bulk { 0 } else { l.bytes << 16 });
            }
        }
        self.command(Trb::new(ring::TYPE_CONFIGURE_ENDPOINT, input, 0, slot << 24)).map(|_| ())
    }

    /// Has the camera send pictures of size `m`, one each `time`.
    fn start_video(&mut self, frames: &mut FrameAllocator, m: &Mode, time: u32, now: u64) -> Option<()> {
        self.stop_video();
        let v = self.video.as_ref()?;
        let (f, desc, high) = (v.f, v.desc, v.at.speed >= hub::HIGH);
        let memory = memory(frames)?;
        let n = video::shape_len(f.version);
        let on = f.streaming as u16;
        // Tried, answered, and then meant.
        let payload = self.talk_video(|x, ep0, slot, buf| {
            if !x.tell(ep0, slot, buf, (0x21, 1, 0x0100, on), &video::shape(m, time)[..n]) {
                return None;
            }
            let mut said = [0; video::SHAPE];
            said[..n].copy_from_slice(x.told(ep0, slot, buf, (0xA1, 0x81, 0x0100, on), n as u16)?);
            let payload = video::agreed(&said, m)?;
            x.tell(ep0, slot, buf, (0x21, 1, 0x0200, on), &said[..n]).then_some(payload)
        })??;
        let link = video::link(desc, f.streaming, high, payload)?;
        let dci = link.number as u32 * 2 + 1;
        // One of the microphone's or of the keys' cannot be the camera's too.
        if self.audio.iter().flatten().any(|a| a.slot == self.video.as_ref().map_or(0, |v| v.slot) && a.has(dci)) {
            return None;
        }
        let rings = [memory[WAIT], memory[WAIT + 1]];
        // SAFETY: pages of the camera's, whose last ring is not used any more.
        let ring = unsafe {
            rings.iter().for_each(|p| core::ptr::write_bytes(*p as *mut u8, 0, PAGE as usize));
            IsoRing::new(rings)
        };
        self.pipe(dci, Some((link, ring.next())))?;
        let (cutter, room) = Cutter::new(payload, link.mps);
        let room = if link.bulk { room } else { link.bytes };
        self.video.as_mut()?.run = Some(Run { link, dci, ring, memory, room, got: [LOST; WAIT], read: 0, pictures: Pictures::new(m), cutter, moved: now });
        let set = setup(1, 11, link.setting as u16, on, 0);
        if (!link.bulk || link.setting != 0) && self.talk_video(|x, ep0, slot, _| x.ask(ep0, slot, set, None)) != Some(true) {
            self.stop_video();
            return None;
        }
        Some(())
    }

    /// The camera is off: its light too.
    fn stop_video(&mut self) {
        let Some(v) = self.video.as_mut() else { return };
        let Some(r) = v.run.take() else { return };
        let (link, dci, on) = (r.link, r.dci, v.f.streaming as u16);
        let address = link.number as u16 | 0x80;
        self.talk_video(|x, ep0, slot, _| {
            let _ = x.command(Trb::new(ring::TYPE_STOP_ENDPOINT, 0, 0, slot << 24 | dci << 16));
            // With a single setting, one learns it from its halt cleared.
            let off = if link.bulk && link.setting == 0 { setup(2, 1, 0, address, 0) } else { setup(1, 11, 0, on, 0) };
            x.ask(ep0, slot, off, None);
        });
        let _ = self.pipe(dci, None);
    }

    /// Gives on what came, and waits for more. None: it stopped by itself.
    fn take_video(&mut self, now: u64, mut give: impl FnMut(Part)) -> Option<()> {
        let db = self.db;
        let v = self.video.as_mut()?;
        let r = v.run.as_mut()?;
        if now - r.moved > STUCK_MS {
            return None;
        }
        while r.read < r.ring.done() {
            let i = r.read % WAIT;
            r.read += 1;
            if r.got[i] == LOST {
                r.pictures.lost();
                continue;
            }
            // SAFETY: a page of the camera's, which the controller is done with.
            let b = unsafe { core::slice::from_raw_parts(r.memory[i] as *const u8, (r.got[i] as usize).min(PAGE as usize)) };
            if r.link.bulk {
                r.cutter.take(&mut r.pictures, b, (b.len() as u32) < r.room, &mut give);
            } else if r.pictures.starts(b, &mut give) {
                r.pictures.ends(b[1], &mut give);
            }
        }
        let l = r.link;
        let kind = if l.bulk {
            ring::TYPE_NORMAL << 10
        } else {
            let packets = r.room.div_ceil(l.mps);
            ring::TYPE_ISOCH << 10 | SOON | ((packets - 1) % (l.burst + 1)) << 16 | (packets.div_ceil(l.burst + 1) - 1).min(3) << 7
        };
        while r.ring.waiting() < WAIT {
            let k = r.ring.queued() % WAIT;
            r.got[k] = LOST;
            r.ring.push(Trb { param: r.memory[k], status: r.room, control: kind | 1 << 5 | 1 << 2 });
        }
        wr(db + 4 * v.slot as u64, r.dci);
        Some(())
    }
}

fn the_one() -> Option<&'static mut Xhci> {
    all().find(|x| x.video.is_some())
}

pub fn camera() -> Option<Camera> {
    the_one()?.video.as_ref().map(|v| Camera { desc: v.desc, streaming: v.f.streaming, gen: v.gen })
}

/// Has it send pictures of the size numbered `format` and `frame`.
pub fn start(format: u8, frame: u8, kind: Kind, time: u32) -> bool {
    let Some(m) = camera().and_then(|c| c.modes().find(|m| (m.format, m.frame, m.kind) == (format, frame, kind))) else { return false };
    the_one().and_then(|x| x.start_video(crate::process::frames(), &m, m.near(time), sched::now_ms())).is_some()
}

pub fn stop_camera() {
    if let Some(x) = the_one() {
        x.stop_video();
    }
}

/// Every timer tick while it is on. False: it sends nothing any more.
pub fn take(give: impl FnMut(Part)) -> bool {
    the_one().and_then(|x| x.take_video(sched::now_ms(), give)).is_some()
}
