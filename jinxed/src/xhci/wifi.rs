//! USB Wi-Fi adapters: the bytes between `jinxed::wifi::ath9k` (Atheros),
//! `jinxed::wifi::realtek` or `jinxed::wifi::mediatek`, which know what they mean, and the adapter's
//! pipes and registers; its program, from the disk; for the station (`air`)
//! on top. One adapter at a time. Everything runs from `step`, once a tick and while a
//! program waits for the network.

use core::fmt::Write;
use core::future::Future;
use core::pin::Pin;
use core::ptr::NonNull;
use core::task::{Context, Waker};

use jinxed::wifi::ath9k::{self, End, AIR, OUT_MAX, PART, PROGRAM_AT, PROGRAM_MAX, PROGRAM_START};
use jinxed::wifi::mediatek::{self, usb as mtk, Pipe as Way2};
use jinxed::wifi::realtek::{self, Model, Op, Wires};
use jinxed::wifi::station::{Peer, Radio, ASK_UP_TO, CHANNELS};

use super::*;
use crate::air::{self, trouble, Id, Trouble};
use crate::arch::clock;
use crate::disk;
use crate::rng::tsc;

/// The AR9271's program (tools/make-wifi.sh gets it).
const PROGRAM: &str = "/arcane/system/firmware/htc_9271.fw";
const _: () = assert!(realtek::AIR == AIR && realtek::OUT_MAX == OUT_MAX && realtek::CHUNK <= PART && realtek::CHUNK <= 2048);
/// Transfers waiting for frames, for answers, and frames on their way.
/// shortcut: 96 KiB of frames a tick at most (77 Mbit/s), more pages for a
/// slot when an adapter is faster than that.
const RX: usize = 6;
const TOLD: usize = 8;
/// MediaTek's have one frame or event in each transfer: a page is enough.
const PAGES: usize = RX * AIR_PAGES;
const TX: usize = 16;
const AIR_PAGES: usize = AIR / PAGE as usize;
/// The longest answer, and how long a tick waits for answers
/// (0.1 ms each).
const TOLD_MAX: usize = 64;
const SPIN_POLLS: u32 = (2_000 / crate::arch::pit::HZ) as u32;
/// Between two looks for the program on the disk, and between two times that
/// the adapter is started again after a fault.
const RETRY_MS: u64 = 3000;
const AGAIN_MS: u64 = 60_000;

/// How long a tick may do what Realtek's chips ask for (µs): while one starts
/// and later.
const START_US: u64 = 400_000 / crate::arch::pit::HZ;
const WORK_US: u64 = 200_000 / crate::arch::pit::HZ;

/// An adapter with a driver, by its maker.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Ath,
    Rtl(Model),
    Mtk(mediatek::Model),
}

pub fn driven(vendor: u16, product: u16) -> Option<Kind> {
    if ath9k::is_it(vendor, product) {
        return Some(Kind::Ath);
    }
    realtek::usb(vendor, product).map(Kind::Rtl).or_else(|| mtk::usb(vendor, product).map(Kind::Mtk))
}

/// The endpoints it works by, if its descriptor `desc` has them.
pub fn ends(kind: Kind, desc: &[u8]) -> Option<[End; 4]> {
    // Those that are not there have no number.
    const NONE: End = End { dci: 0, mps: 0, every: None };
    Some(match kind {
        Kind::Ath => ath9k::ends(desc)?,
        Kind::Rtl(_) => {
            let (into, out) = realtek::ends(desc)?;
            let out = out.map(|e| e.unwrap_or(NONE));
            [out[0], out[1], into, out[2]]
        }
        Kind::Mtk(_) => {
            let (into, out) = mtk::ends(desc)?;
            [out[0], out[1], into, out[2]]
        }
    })
}

/// What knows the chip: in frames of its own.
#[derive(Clone, Copy)]
enum Chip {
    Ath(&'static ath9k::Bus),
    Rtl(&'static realtek::Bus),
    Mtk(&'static mediatek::Bus),
}

impl Chip {
    fn set_now(self, now: u64) {
        match self {
            Chip::Ath(c) => c.set_now(now),
            Chip::Rtl(c) => c.set_now(now),
            Chip::Mtk(c) => c.set_now(now),
        }
    }

    fn fault(self) -> Option<&'static str> {
        match self {
            Chip::Ath(c) => c.fault(),
            Chip::Rtl(c) => c.fault(),
            Chip::Mtk(c) => c.fault(),
        }
    }

    fn mac(self) -> Option<jinxed::wifi::Mac> {
        match self {
            Chip::Ath(c) => c.mac(),
            Chip::Rtl(c) => c.mac(),
            Chip::Mtk(c) => c.mac(),
        }
    }
}

/// A pipe's ring, for the controller.
struct Lane {
    dci: u32,
    ring: Ring,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Starts from then on; first it looks for the program.
    File(u64),
    /// So many bytes of it are in the adapter.
    Load(usize),
    Run,
    /// A fault: not used until it is plugged in again.
    Dead,
}

pub struct Wifi {
    pub slot: u32,
    id: (u16, u16),
    kind: Kind,
    /// Endpoint 0, but while it is in use.
    ep0: Option<Ring>,
    /// A page: what goes through endpoint 0, then the command, then answers.
    buf: u64,
    stage: Stage,
    /// Atheros: answers in, commands out, frames in, frames out. Realtek:
    /// three for frames out, of which there may be less, but for `IN`.
    /// MediaTek: commands, data and the program, frames and events in, and
    /// management out.
    lanes: [Lane; 4],
    /// The size of the packets of frames in.
    mps: u32,
    told: [(u64, Option<u32>); TOLD],
    told_head: usize,
    /// `slots` of it; the parts of each in the ring, and what came.
    air: u64,
    rx: [([u64; AIR_PAGES], Option<u32>); PAGES],
    rx_head: usize,
    pages: [u64; TX / 2],
    tx: [u64; TX],
    /// A transfer failed, and when: the adapter may be on its way out.
    bad: Option<u64>,
}

const TELL: usize = 0;
const ASK: usize = 1;
const IN: usize = 2;
const OUT: usize = 3;
/// Realtek's pipes out, and MediaTek's.
const OUTS: [usize; 3] = [TELL, ASK, OUT];

impl Wifi {
    fn ring(&self, db: u64, lane: usize) {
        wr(db + 4 * self.slot as u64, self.lanes[lane].dci);
    }

    fn told_buf(&self, i: usize) -> u64 {
        self.buf + 2048 + (i * TOLD_MAX) as u64
    }

    fn listen_told(&mut self, db: u64, i: usize) {
        let t = Trb::new(ring::TYPE_NORMAL, self.told_buf(i), TOLD_MAX as u32, 1 << 5 | 1 << 2);
        self.told[i] = (self.lanes[TELL].ring.push(t), None);
        self.ring(db, TELL);
    }

    /// How many transfers in there are, and the room for each.
    fn slots(&self) -> (usize, usize) {
        if let Kind::Mtk(_) = self.kind { (PAGES, PAGE as usize) } else { (RX, AIR) }
    }

    /// What came in transfer `i`.
    fn came(&self, i: usize) -> Option<&'static mut [u8]> {
        let (len, room) = (self.rx[i].1? as usize, self.slots().1);
        // SAFETY: the transfer ended: nobody writes there until `listen_air`,
        // before which each of the callers is done with it.
        Some(unsafe { core::slice::from_raw_parts_mut((self.air + (i * room) as u64) as *mut u8, len.min(room)) })
    }

    fn listen_air(&mut self, db: u64, i: usize) {
        let room = self.slots().1;
        let at = self.air + (i * room) as u64;
        let bufs: [u64; AIR_PAGES] = core::array::from_fn(|p| at + p as u64 * PAGE);
        for (at, t) in self.rx[i].0.iter_mut().zip(ring::transfer(&bufs, room as u32, self.mps)) {
            *at = self.lanes[IN].ring.push(t);
        }
        self.rx[i].1 = None;
        self.ring(db, IN);
    }

    /// Puts `len` bytes at `buf` into the pipe `lane`: where it is in the ring.
    fn push(&mut self, db: u64, lane: usize, buf: u64, len: usize) -> u64 {
        let at = self.lanes[lane].ring.push(Trb::new(ring::TYPE_NORMAL, buf, len as u32, 1 << 5));
        if (len as u32).is_multiple_of(self.mps.max(1)) && !matches!(self.kind, Kind::Mtk(_)) {
            // Only a packet that is not full tells the adapter where it ends,
            // but for MediaTek's, which read a length.
            self.lanes[lane].ring.push(Trb::new(ring::TYPE_NORMAL, buf, 0, 0));
        }
        self.ring(db, lane);
        at
    }

    /// Event `t` of its slot.
    pub fn handle(&mut self, t: &Trb) {
        if t.param == 0 {
            return;
        }
        let bad = t.code() != 1 && t.code() != 13;
        let rest = t.status & 0xFF_FFFF;
        if t.endpoint() == self.lanes[TELL].dci && self.kind == Kind::Ath {
            let Some(r) = self.told.iter_mut().find(|r| r.0 == t.param && r.1.is_none()) else { return };
            r.1 = Some((TOLD_MAX as u32).saturating_sub(rest));
        } else if t.endpoint() == self.lanes[IN].dci {
            // It ends in the part that was not filled.
            let Some((r, k)) = self.rx.iter_mut().filter(|r| r.1.is_none()).find_map(|r| Some((r.0.iter().position(|a| *a == t.param)?, r)).map(|(k, r)| (r, k))) else {
                return;
            };
            r.1 = Some(((k as u32 + 1) * ring::PART).saturating_sub(rest));
        } else {
            let Some(at) = self.tx.iter_mut().find(|at| **at == t.param) else { return };
            *at = 0;
        }
        if bad {
            self.bad.get_or_insert(sched::now_ms());
        }
    }

    fn name(&self) -> Id {
        Id(self.id)
    }
}

/// What outlives an adapter that is taken out, made for the first one.
struct Kept {
    /// In their own frames: `task` holds on to one of them.
    ath: NonNull<ath9k::Bus>,
    rtl: NonNull<realtek::Bus>,
    mtk: NonNull<mediatek::Bus>,
    /// The chip's life, polled: in its own frames, `room` bytes.
    task: Option<Pin<&'static mut dyn Future<Output = ()>>>,
    room: Option<(u64, u64)>,
    /// The program is on its way: its file's part.
    part: [u8; PART],
}

impl Kept {
    /// For an adapter that `begin` was called for.
    fn chip(&self, kind: Kind) -> Chip {
        // SAFETY: never freed, and all in it are cells; `begin` writes it
        // when `task` is gone.
        match kind {
            Kind::Ath => Chip::Ath(unsafe { self.ath.as_ref() }),
            Kind::Rtl(_) => Chip::Rtl(unsafe { self.rtl.as_ref() }),
            Kind::Mtk(_) => Chip::Mtk(unsafe { self.mtk.as_ref() }),
        }
    }
}

static mut KEPT: Option<NonNull<Kept>> = None;
/// When an adapter was started again last.
static mut AGAIN: u64 = 0;
/// The same for MediaTek's, since it was plugged in.
static mut FALLS: mediatek::Falls = mediatek::Falls::new();

fn kept() -> Option<&'static mut Kept> {
    // SAFETY: set once, to frames of its own that are never freed; borrows
    // are short and jinxed runs one thing at a time.
    unsafe { (*addr_of_mut!(KEPT)).map(|mut k| k.as_mut()) }
}

/// The station's way to the adapter.
struct Way<'a> {
    chip: Chip,
    w: &'a mut Wifi,
    db: u64,
}

impl Radio for Way<'_> {
    fn tune(&mut self, channel: u8, peer: Option<Peer>) {
        match self.chip {
            Chip::Ath(c) => c.tune(channel, peer),
            Chip::Rtl(c) => c.tune(channel, peer),
            Chip::Mtk(c) => c.tune(channel, peer),
        }
    }

    fn ready(&self) -> bool {
        match self.chip {
            Chip::Ath(c) => c.ready(),
            Chip::Rtl(c) => c.ready(),
            Chip::Mtk(c) => c.ready(),
        }
    }

    fn send(&mut self, frame: &[u8], data: bool) -> bool {
        let Some(i) = self.w.tx.iter().position(|&at| at == 0) else { return false };
        let buf = self.w.pages[i / 2] + (i % 2 * OUT_MAX) as u64;
        // SAFETY: half a page of the adapter's own; nothing of it is on its way.
        let to = unsafe { &mut *(buf as *mut [u8; OUT_MAX]) };
        let ready = match self.chip {
            Chip::Ath(c) => c.wrap(frame, data, to).map(|len| (OUT, len)),
            Chip::Rtl(c) => c.wrap(frame, data, to).map(|(pipe, len)| (OUTS[pipe], len)),
            Chip::Mtk(c) => c.describe(frame, data).and_then(|d| Some((OUTS[mtk::lane(&d)], mtk::pack(Some(&d), frame, to)?))),
        };
        let Some((lane, len)) = ready else { return false };
        self.w.tx[i] = self.w.push(self.db, lane, buf, len);
        true
    }

    fn has_room(&self) -> bool {
        let room = match self.chip {
            Chip::Ath(c) => c.has_room(),
            Chip::Rtl(c) => c.has_room(),
            Chip::Mtk(c) => c.has_room(),
        };
        room && self.w.tx.contains(&0)
    }

    fn strong(&self) -> bool {
        crate::rng::strong()
    }

    fn random(&mut self, out: &mut [u8]) {
        crate::rng::bytes(out);
    }

    fn after(&self, channel: u8) -> Option<u8> {
        if let Chip::Mtk(c) = self.chip { c.after(channel) } else { (channel < CHANNELS).then_some(channel + 1) }
    }

    fn asks(&self, channel: u8) -> bool {
        if let Chip::Mtk(c) = self.chip { c.asks(channel) } else { channel <= ASK_UP_TO }
    }

    fn leave(&mut self) {
        if let Chip::Mtk(c) = self.chip {
            c.leave()
        }
    }
}

impl Xhci {
    /// The maker's and the product's numbers of a device that is of no kind
    /// USB knows, as Wi-Fi adapters are. `desc` is its configuration.
    pub(super) fn maker(&mut self, ep0: &mut Ring, slot: u32, buf: u64, desc: &[u8]) -> Option<(u16, u16)> {
        if desc.get(14) != Some(&0xFF) {
            return None;
        }
        self.numbers(ep0, slot, buf + 2048)
    }

    /// The same of any device; its descriptor goes to `at`.
    pub(super) fn numbers(&mut self, ep0: &mut Ring, slot: u32, at: u64) -> Option<(u16, u16)> {
        clear(at, 18);
        if !self.control(ep0, slot, setup(0x80, 6, 0x0100, 0, 18), Some((at, 18))) {
            return None;
        }
        let d = unsafe { read_volatile(at as *const [u8; 18]) };
        Some((u16::from_le_bytes([d[8], d[9]]), u16::from_le_bytes([d[10], d[11]])))
    }

    /// The adapter in `slot`: its pipes, for `step` to start it later, as its
    /// program is on a disk.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn wifi(&mut self, frames: &mut FrameAllocator, at: At, slot: u32, id: (u16, u16), kind: Kind, input: u64, mut ep0: Ring, buf: u64, desc: &[u8]) -> Option<()> {
        let ends = ends(kind, desc)?;
        let mut lane = |x: &mut Xhci, e: &End| {
            let m = x.state.page_for(frames, slot)?;
            Some(Lane { dci: e.dci, ring: unsafe { Ring::new(m as *mut Trb, m) } })
        };
        let lanes = [lane(self, &ends[0])?, lane(self, &ends[1])?, lane(self, &ends[2])?, lane(self, &ends[3])?];
        let mut pages = [0; TX / 2];
        for p in pages.iter_mut() {
            *p = self.state.page_for(frames, slot)?;
        }
        let whole = (RX * AIR_PAGES) as u64;
        let air = frames.alloc_contiguous(whole)?;
        for p in (0..whole).map(|i| air + i * PAGE) {
            if !self.state.slots.page(slot, p) {
                frames.free(p);
                return None;
            }
        }
        if !self.control(&mut ep0, slot, setup(0, 9, desc[5] as u16, 0, 0), None) {
            return None;
        }
        // The pipe that may be missing is the last, or the second and the last.
        let own = if ends[ASK].dci == 0 { [0, 2, 1, 3] } else { [0, 1, 2, 3] };
        let pipes = own.map(|i| Pipe { every: ends[i].every.map(|e| interval(at.speed, e)), ..Pipe::plain(ends[i].dci, ends[i].mps, &lanes[i].ring) });
        self.bulk_pipes(at, slot, input, 0, &pipes[..ends.iter().filter(|e| e.dci != 0).count()])?;
        unsafe { *addr_of_mut!(FALLS) = mediatek::Falls::new() };
        self.wifi = Some(Wifi {
            slot,
            id,
            kind,
            ep0: Some(ep0),
            buf,
            stage: Stage::File(0),
            lanes,
            mps: ends[IN].mps,
            told: [(0, None); TOLD],
            told_head: 0,
            air,
            rx: [([0; AIR_PAGES], None); PAGES],
            rx_head: 0,
            pages,
            tx: [0; TX],
            bad: None,
        });
        trouble(Trouble::None);
        Some(())
    }

    /// Endpoint 0, for the adapter's program and registers: 0x40 writes what
    /// is in `buf`, 0xC0 reads into it.
    fn vendor(&mut self, w: &mut Wifi, (way, request, value, index): (u8, u8, u16, u16), len: usize) -> bool {
        let Some(mut ep0) = w.ep0.take() else { return false };
        let data = (len > 0).then_some((w.buf, len as u16));
        // Its program may say that it runs before the request has ended.
        let done = self.control_and(&mut ep0, w.slot, setup(way, request, value, index, len as u16), data, |t| {
            if t.kind() == ring::TYPE_TRANSFER_EVENT && t.slot() == w.slot {
                w.handle(t);
            }
        });
        w.ep0 = Some(ep0);
        done
    }

    /// The adapter starts from nothing, and is found again by its port: when
    /// its program is stuck, or still runs from before this start.
    fn again(&mut self, w: &mut Wifi, now: u64) {
        if let (Kind::Mtk(_), None) = (w.kind, w.bad) {
            // SAFETY: jinxed runs one thing at a time.
            match unsafe { &mut *addr_of_mut!(FALLS) }.again(now) {
                Some(at) => w.stage = Stage::File(at),
                None => {
                    let _ = writeln!(crate::serial::Serial, "wifi: {} stopped too often, it stays off until it is plugged in again", w.name());
                }
            }
            return;
        }
        let last = unsafe { &mut *addr_of_mut!(AGAIN) };
        if w.kind != Kind::Ath {
            // `run` turns the chip off first. A pipe that is stuck stays so.
            if w.bad.is_none() {
                w.stage = Stage::File(now + if *last != 0 && now < *last + AGAIN_MS { AGAIN_MS } else { RETRY_MS });
                *last = now;
            }
            return;
        }
        if *last != 0 && now < *last + AGAIN_MS {
            return;
        }
        *last = now;
        unsafe { write_volatile(w.buf as *mut u32, !0) };
        w.push(self.db, ASK, w.buf, 4);
    }
}

/// The adapter, its controller, and what is kept.
fn parts() -> Option<(&'static mut Xhci, Wifi)> {
    all().find_map(|x| x.wifi.take().map(|w| (x, w)))
}

pub fn there() -> bool {
    all().any(|x| x.wifi.is_some())
}

/// Whether an adapter's program runs.
pub fn runs() -> bool {
    all().any(|x| x.wifi.as_ref().is_some_and(|w| w.stage == Stage::Run))
}

/// An adapter without a driver: who made it, and its numbers.
pub fn stranger() -> Option<(&'static str, (u16, u16))> {
    all().find_map(|x| x.stranger).map(|(_, id, maker)| (maker, id))
}

/// `air::step`, for an adapter that is there. True if the known networks
/// changed.
pub fn step(deliver: &mut dyn FnMut(&[u8])) -> bool {
    let Some((x, mut w)) = parts() else { return false };
    let now = sched::now_ms();
    let mut changed = false;
    match w.stage {
        Stage::File(at) if now >= at => match w.kind {
            Kind::Ath => load(x, &mut w, 0, now),
            Kind::Rtl(_) => start(&mut w, now),
            Kind::Mtk(_) => {
                start(&mut w, now);
                // Its answers come there too.
                listen(&mut w, x.db);
            }
        },
        Stage::Load(n) => load(x, &mut w, n, now),
        Stage::Run => changed = work(x, &mut w, now, deliver),
        _ => {}
    }
    x.wifi = Some(w);
    changed
}

/// `f` with the way to the adapter, if there is one that runs.
pub fn with(f: &mut dyn FnMut(&mut dyn Radio)) {
    let Some((x, mut w)) = parts() else { return };
    if let Some(k) = kept().filter(|_| w.stage == Stage::Run) {
        f(&mut Way { chip: k.chip(w.kind), w: &mut w, db: x.db });
    }
    x.wifi = Some(w);
}

/// A part of the program to the adapter, from byte `n` on.
fn load(x: &mut Xhci, w: &mut Wifi, n: usize, now: u64) {
    let mut log = crate::serial::Serial;
    let Some(k) = kept().or_else(|| make(crate::process::frames())) else {
        w.stage = Stage::Dead;
        trouble(Trouble::Broken("no memory"));
        return;
    };
    // Nothing of the adapter's is on its way, should the disk be on this
    // controller too.
    let got = disk::files().read(PROGRAM, n as u32, &mut k.part);
    let got = match got {
        Ok(got) if got.min(PART) + n > 0 && n + got.min(PART) <= PROGRAM_MAX => got.min(PART),
        _ => {
            return missing(w, PROGRAM, now);
        }
    };
    let done = if got > 0 {
        // SAFETY: the adapter's own page; nothing of it is on its way.
        unsafe { core::ptr::copy_nonoverlapping(k.part.as_ptr(), w.buf as *mut u8, got) };
        w.stage = Stage::Load(n + got);
        x.vendor(w, (0x40, ath9k::LOAD, ((PROGRAM_AT + n as u32) >> 8) as u16, 0), got)
    } else {
        for i in 0..TOLD {
            w.listen_told(x.db, i);
        }
        for i in 0..RX {
            w.listen_air(x.db, i);
        }
        begin(k, w, now);
        w.stage = Stage::Run;
        x.vendor(w, (0x40, ath9k::START, (PROGRAM_START >> 8) as u16, 0), 0)
    };
    if !done {
        let _ = writeln!(log, "wifi: {} did not take its program at byte {}: started again, or unplug it", w.name(), n);
        w.stage = Stage::Dead;
        trouble(Trouble::Broken("it did not take its program"));
        x.again(w, now);
    } else if w.stage == Stage::Run {
        trouble(Trouble::None);
        let _ = writeln!(log, "wifi: {} starts, {} bytes of {}", w.name(), n, PROGRAM);
    }
}

/// The program is not on the disk: that is said once, and it is looked for
/// again.
fn missing(w: &mut Wifi, file: &'static str, now: u64) {
    if air::troubled() != Trouble::NoProgram(file) {
        let _ = writeln!(crate::serial::Serial, "wifi: {} needs {}, which is not on the disk (tools/make-wifi{}.sh gets it)", w.name(), file, if let Kind::Mtk(_) = w.kind { "-mediatek" } else { "" });
    }
    trouble(Trouble::NoProgram(file));
    w.stage = Stage::File(now + RETRY_MS);
}

/// Realtek's and MediaTek's start: the chip asks for its program itself.
fn start(w: &mut Wifi, now: u64) {
    let Some(k) = kept().or_else(|| make(crate::process::frames())) else {
        w.stage = Stage::Dead;
        return trouble(Trouble::Broken("no memory"));
    };
    begin(k, w, now);
    w.stage = Stage::Run;
}

/// The frames for what is kept.
fn make(frames: &mut FrameAllocator) -> Option<&'static mut Kept> {
    let ath = NonNull::new(frames.alloc_contiguous((size_of::<ath9k::Bus>() as u64).div_ceil(PAGE))? as *mut ath9k::Bus)?;
    let rtl = NonNull::new(frames.alloc_contiguous((size_of::<realtek::Bus>() as u64).div_ceil(PAGE))? as *mut realtek::Bus)?;
    let mtk = NonNull::new(frames.alloc_contiguous((size_of::<mediatek::Bus>() as u64).div_ceil(PAGE))? as *mut mediatek::Bus)?;
    let at = frames.alloc_contiguous((size_of::<Kept>() as u64).div_ceil(PAGE))? as *mut Kept;
    let new = Kept { ath, rtl, mtk, task: None, room: None, part: [0; PART] };
    // SAFETY: frames of its own, identity-mapped, kept for good.
    unsafe {
        at.write(new);
        *addr_of_mut!(KEPT) = NonNull::new(at);
    }
    kept()
}

/// The chip's life begins again.
fn begin(k: &mut Kept, w: &Wifi, now: u64) {
    k.task = None;
    air::off();
    // SAFETY: its own frames, and nobody borrows it now.
    match w.kind {
        Kind::Ath => unsafe { k.ath.write(ath9k::Bus::new()) },
        Kind::Rtl(model) => {
            let outs = OUTS.iter().filter(|&&i| w.lanes[i].dci != 0).count() as u8;
            unsafe { k.rtl.write(realtek::Bus::new(model, Wires::Usb { outs, mps: w.mps as u16 })) }
        }
        Kind::Mtk(model) => unsafe { k.mtk.write(mediatek::Bus::new(model, mediatek::Wires::Usb)) },
    }
    let chip = k.chip(w.kind);
    chip.set_now(now);
    match chip {
        Chip::Ath(c) => live(k, ath9k::run(c)),
        Chip::Rtl(c) => live(k, realtek::run(c)),
        Chip::Mtk(c) => live(k, mediatek::run(c)),
    }
}

fn live<F: Future<Output = ()> + 'static>(k: &mut Kept, life: F) {
    let need = (size_of_val(&life) as u64).div_ceil(PAGE);
    k.room = k.room.filter(|r| r.1 >= need).or_else(|| Some((crate::process::frames().alloc_contiguous(need)?, need)));
    k.task = k.room.map(|(at, _)| air::put(at, life));
}

/// Lets the chip's life go on; false when it is over.
fn poll(k: &mut Kept, kind: Kind) -> bool {
    let over = k.task.as_mut().is_none_or(|t| t.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_ready());
    !over && k.chip(kind).fault().is_none()
}

/// The AR9271's messages, back and forth. False: it stopped.
fn talk(x: &mut Xhci, w: &mut Wifi, k: &mut Kept, chip: &ath9k::Bus) -> bool {
    let mut spent = 0;
    loop {
        tells(w, x.db, chip);
        if !poll(k, w.kind) {
            return false;
        }
        let to = w.buf + 1024;
        // SAFETY: the adapter's own page; the command before was answered.
        if let Some(n) = chip.take(unsafe { &mut *(to as *mut [u8; 512]) }) {
            w.push(x.db, ASK, to, n);
        }
        if !chip.waits() {
            return true;
        }
        // What was asked is answered in much less than a tick: the next
        // question goes at once then.
        if w.told[w.told_head].1.is_none() {
            if spent >= SPIN_POLLS {
                return true;
            }
            x.hear(w, 1);
            spent += x.polls.max(1);
        }
    }
}

/// What a Realtek chip asks for, one thing after the other. False: it
/// stopped.
fn serve(x: &mut Xhci, w: &mut Wifi, k: &mut Kept, chip: &realtek::Bus) -> bool {
    let (start, buf) = (tsc(), w.buf);
    // Its registers go through the first half of the page, what goes to a pipe
    // through the other.
    let half = |i: usize| {
        // SAFETY: the adapter's own page; nothing of it is on its way, as
        // each request is waited for here.
        unsafe { &mut *((buf + i as u64 * 2048) as *mut [u8; 2048]) }
    };
    let budget = if chip.mac().is_some() { WORK_US } else { START_US };
    loop {
        if !poll(k, w.kind) {
            return false;
        }
        match chip.take(&mut k.part) {
            None => return true,
            Some(Op::Read(reg, n)) => {
                let good = x.vendor(w, (0xC0, 5, reg, 0), n as usize);
                chip.done(good.then_some(&half(0)[..n as usize]));
            }
            Some(Op::Write(reg, n)) => {
                half(0)[..n].copy_from_slice(&k.part[..n]);
                let good = x.vendor(w, (0x40, 5, reg, 0), n);
                chip.done(good.then_some(&[]));
            }
            // Its frames only come later: no event of it is lost, should the
            // disk be on this controller too.
            Some(Op::File(name, at)) => {
                let part = &mut k.part[..realtek::CHUNK];
                let got = disk::files().read(name, at, part).unwrap_or(0).min(part.len());
                chip.done(Some(&part[..got]));
            }
            Some(Op::Bulk(n)) => {
                half(1)[..n].copy_from_slice(&k.part[..n]);
                w.tx[0] = w.push(x.db, OUTS[0], buf + 2048, n);
                let from = tsc();
                while w.tx[0] != 0 && w.bad.is_none() && clock::us_since(from) < 200_000 {
                    x.hear(w, 1);
                }
                chip.done((w.tx[0] == 0 && w.bad.is_none()).then_some(&[]));
            }
            Some(Op::Wait(us)) => {
                clock::delay_us(us.min(1000));
                chip.done(Some(&[]));
            }
            // Only on PCI Express.
            Some(Op::Rings) => chip.done(Some(&[])),
        }
        if clock::us_since(start) > budget {
            return true;
        }
    }
}

/// The same for MediaTek's.
fn serve_mtk(x: &mut Xhci, w: &mut Wifi, k: &mut Kept, chip: &mediatek::Bus) -> bool {
    let (start, buf) = (tsc(), w.buf);
    let half = |i: usize| {
        // SAFETY: as in `serve`.
        unsafe { &mut *((buf + i as u64 * 2048) as *mut [u8; 2048]) }
    };
    // Once it works, `work` takes its answers together with the frames.
    let starts = chip.mac().is_none();
    let budget = if starts { START_US } else { WORK_US };
    loop {
        if starts {
            x.hear(w, 0);
            while let Some(b) = w.came(w.rx_head) {
                chip.heard(b, |_, _, _| {});
                w.listen_air(x.db, w.rx_head);
                w.rx_head = (w.rx_head + 1) % PAGES;
            }
        }
        if !poll(k, w.kind) {
            return false;
        }
        match chip.take(&mut k.part) {
            None => return true,
            Some(mediatek::Op::Read(reg)) => {
                let good = x.vendor(w, mtk::request(reg, false), 4);
                chip.done(good.then_some(&half(0)[..4]));
            }
            Some(mediatek::Op::Write(reg, v)) => {
                half(0)[..4].copy_from_slice(&v.to_le_bytes());
                let good = x.vendor(w, mtk::request(reg, true), 4);
                chip.done(good.then_some(&[]));
            }
            Some(mediatek::Op::Power) => {
                let good = x.vendor(w, mtk::POWER, 0);
                chip.done(good.then_some(&[]));
            }
            // Before the first command: no event of it is lost, should the
            // disk be on this controller too.
            Some(mediatek::Op::Length(name)) => {
                let len = air::unpack(name).map(u32::to_le_bytes);
                chip.done(Some(len.as_ref().map_or(&[], |l| &l[..])));
            }
            Some(mediatek::Op::File(name, at)) => {
                let b = air::unpacked(name, at);
                chip.done(Some(&b[..b.len().min(mediatek::CHUNK)]));
            }
            Some(mediatek::Op::Send(pipe, n)) => {
                let slot = w.tx.iter().position(|at| *at == 0);
                let Some((i, len)) = slot.zip(mtk::pack(None, &k.part[..n], half(1))) else {
                    chip.done(Some(&[0]));
                    return true;
                };
                let lane = if pipe == Way2::Command { TELL } else { ASK };
                w.tx[i] = w.push(x.db, lane, buf + 2048, len);
                let from = tsc();
                while w.tx[i] != 0 && w.bad.is_none() && clock::us_since(from) < 200_000 {
                    x.hear(w, 1);
                }
                chip.done((w.tx[i] == 0 && w.bad.is_none()).then_some(&[1]));
            }
            Some(mediatek::Op::Wait(us)) => {
                clock::delay_us(us.min(1000));
                chip.done(Some(&[]));
            }
            // Only on PCI Express.
            Some(mediatek::Op::Rings) => chip.done(Some(&[])),
        }
        if clock::us_since(start) > budget {
            return true;
        }
    }
}

/// True if the known networks changed.
fn work(x: &mut Xhci, w: &mut Wifi, now: u64, deliver: &mut dyn FnMut(&[u8])) -> bool {
    let Some(k) = kept() else { return false };
    let chip = k.chip(w.kind);
    let db = x.db;
    chip.set_now(now);
    x.hear(w, 0);
    if let Some(at) = w.bad {
        if now > at + 1000 {
            broken(x, w, k, now);
        }
        return false;
    }
    let hears = chip.mac().is_some();
    let lives = match chip {
        Chip::Ath(c) => talk(x, w, k, c),
        Chip::Rtl(c) => serve(x, w, k, c),
        Chip::Mtk(c) => serve_mtk(x, w, k, c),
    };
    if !lives {
        broken(x, w, k, now);
        return false;
    }
    let Some(mac) = chip.mac() else { return false };
    if !hears && w.kind != Kind::Ath {
        trouble(Trouble::None);
        air::packed();
        listen(w, db);
    }
    // What came through the air.
    let name = match w.kind {
        Kind::Ath => "ath9k_htc (wi-fi)",
        Kind::Rtl(model) => model.name(),
        Kind::Mtk(model) => model.name(),
    };
    let slots = w.slots().0;
    air::work(w.id, name, mac, now, &mut Way { chip, w, db }, |st, air| {
        for _ in 0..slots {
            let i = air.w.rx_head;
            let Some(b) = air.w.came(i) else { break };
            let mut each = |f: &mut [u8], signal: i8, channel: u8| {
                crate::rng::stir(signal as u64 ^ (f.len() as u64) << 8, true);
                st.receive(f, channel, signal, now, air, deliver)
            };
            match chip {
                Chip::Ath(c) => c.heard(b, each),
                Chip::Rtl(c) => c.heard(b, &mut each),
                Chip::Mtk(c) => c.heard(b, each),
            }
            air.w.listen_air(db, i);
            air.w.rx_head = (i + 1) % slots;
        }
    })
}

/// All transfers in are on their way, in their order; what came before is not
/// looked at.
fn listen(w: &mut Wifi, db: u64) {
    for _ in 0..w.slots().0 {
        if w.rx[w.rx_head].1.is_none() && w.rx[w.rx_head].0[0] != 0 {
            break;
        }
        w.listen_air(db, w.rx_head);
        w.rx_head = (w.rx_head + 1) % w.slots().0;
    }
}

/// The adapter's answers, in their order.
fn tells(w: &mut Wifi, db: u64, chip: &ath9k::Bus) {
    for _ in 0..TOLD {
        let i = w.told_head;
        let Some(len) = w.told[i].1 else { return };
        // SAFETY: as for the frames.
        chip.told(unsafe { core::slice::from_raw_parts(w.told_buf(i) as *const u8, (len as usize).min(TOLD_MAX)) });
        w.listen_told(db, i);
        w.told_head = (i + 1) % TOLD;
    }
}

/// A fault: the log has what somebody needs who looks for its cause.
fn broken(x: &mut Xhci, w: &mut Wifi, k: &mut Kept, now: u64) {
    let mut log = crate::serial::Serial;
    let chip = k.chip(w.kind);
    let why = chip.fault().unwrap_or("a transfer failed");
    match chip {
        Chip::Ath(c) => {
            let (v, words) = (c.version.get(), c.words.get());
            let _ = write!(log, "wifi: {} stopped: {} (chip {:08x}, program {}.{}, command {}, note \"{}\", {:08x} {:08x} {:08x}", w.name(), why, c.chip.get(), v.0, v.1, c.last.get(), c.note.get(), words[0], words[1], words[2]);
        }
        Chip::Rtl(c) => {
            if let Some(file) = c.lacks() {
                return missing(w, file, now);
            }
            let _ = write!(log, "wifi: {} stopped: {} (", w.name(), why);
            c.report(&mut log);
        }
        Chip::Mtk(c) => {
            air::packed();
            if let Some(file) = c.lacks() {
                return missing(w, file, now);
            }
            let _ = write!(log, "wifi: {} stopped: {} (", w.name(), why);
            c.report(&mut log);
        }
    }
    let _ = writeln!(log, "). To have it corrected, send this line to arcane's makers.");
    trouble(Trouble::Broken(why));
    air::off();
    w.stage = Stage::Dead;
    x.again(w, now);
}

impl Xhci {
    /// The events there, for `w` too, which is taken out; with `ms`, those
    /// to come until `w` got an answer.
    fn hear(&mut self, w: &mut Wifi, ms: u32) {
        self.wait(ms, None, |t| {
            if t.kind() != ring::TYPE_TRANSFER_EVENT || t.slot() != w.slot {
                return false;
            }
            w.handle(t);
            ms > 0 && t.endpoint() == w.lanes[TELL].dci && w.kind == Kind::Ath
        });
    }
}

/// Before a sleep: the adapter is to start from nothing after it, however
/// short ago it did; one that keeps its power would still run its program.
pub(super) fn sleeps(x: &mut Xhci) {
    unsafe { *addr_of_mut!(AGAIN) = 0 };
    let Some(mut w) = x.wifi.take() else { return };
    if w.stage == Stage::Run && w.kind == Kind::Ath {
        x.again(&mut w, sched::now_ms());
        // It goes without an answer.
        x.wait(20, None, |_| false);
    }
    unsafe { *addr_of_mut!(AGAIN) = 0 };
    x.wifi = Some(w);
}

