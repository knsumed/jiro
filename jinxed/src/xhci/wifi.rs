//! Atheros' USB Wi-Fi adapters: the bytes between `jinxed::wifi::ath9k`,
//! which knows what they mean, and the adapter's four pipes; its program,
//! from the disk; and the station (`jinxed::wifi::station`) on top. One
//! adapter at a time. Everything runs from `step`, once a tick and while a
//! program waits for the network.

use core::fmt::Write;
use core::future::Future;
use core::pin::Pin;
use core::ptr::NonNull;
use core::task::{Context, Waker};

use jinxed::crypto::wipe;
use jinxed::settings::draw::Buf;
use jinxed::settings::wifi::{Air, NOT_NEAR, SHOWN};
use lang::key;
use jinxed::net::Mac;
use jinxed::wifi::ath9k::{self, Bus as Chip, End, AIR, OUT_MAX, PART, PROGRAM_AT, PROGRAM_MAX, PROGRAM_START};
use jinxed::wifi::known::{self, Known, Network};
use jinxed::wifi::station::{Near, Peer, Radio, State as Doing, Station, Why};
use jinxed::wifi::{unknown, Name, Security};

use super::*;
use crate::disk;
use crate::serial::Echo;
use crate::usbbus::next_gen;

/// The adapter's program (tools/make-wifi.sh gets it).
pub const PROGRAM: &str = "/arcane/system/firmware/htc_9271.fw";
/// Transfers waiting for frames, for answers, and frames on their way.
/// shortcut: 96 KiB of frames a tick at most (77 Mbit/s), more pages for a
/// slot when an adapter is faster than that.
const RX: usize = 6;
const TOLD: usize = 8;
const TX: usize = 16;
const AIR_PAGES: usize = AIR / PAGE as usize;
/// The longest answer, and how long a tick waits for answers
/// (0.1 ms each).
const TOLD_MAX: usize = 64;
const SPIN_POLLS: u32 = 20;
/// Between two looks for the program on the disk, and between two times that
/// the adapter is started again after a fault.
const RETRY_MS: u64 = 3000;
const AGAIN_MS: u64 = 60_000;

/// A pipe's ring, for the controller.
struct Lane {
    dci: u32,
    ring: Ring,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Looks for the program, from then on.
    File(u64),
    /// So many bytes of it are in the adapter.
    Load(usize),
    Run,
    /// A fault: not used until it is plugged in again.
    Dead,
}

pub struct Wifi {
    pub slot: u32,
    gen: u32,
    id: (u16, u16),
    /// Endpoint 0, but while it is in use.
    ep0: Option<Ring>,
    /// A page: what goes through endpoint 0, then the command, then answers.
    buf: u64,
    stage: Stage,
    /// Answers in, commands out, frames in, frames out.
    lanes: [Lane; 4],
    told: [(u64, Option<u32>); TOLD],
    told_head: usize,
    /// 16 KiB in one piece for each; its parts in the ring, and what came.
    air: u64,
    rx: [([u64; AIR_PAGES], Option<u32>); RX],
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

    fn listen_air(&mut self, db: u64, i: usize) {
        let at = self.air + (i * AIR) as u64;
        let bufs: [u64; AIR_PAGES] = core::array::from_fn(|p| at + p as u64 * PAGE);
        for (at, t) in self.rx[i].0.iter_mut().zip(ring::transfer(&bufs, AIR as u32, 512)) {
            *at = self.lanes[IN].ring.push(t);
        }
        self.rx[i].1 = None;
        self.ring(db, IN);
    }

    /// Puts `len` bytes at `buf` into the pipe `lane`: where it is in the ring.
    fn push(&mut self, db: u64, lane: usize, buf: u64, len: usize) -> u64 {
        let at = self.lanes[lane].ring.push(Trb::new(ring::TYPE_NORMAL, buf, len as u32, 1 << 5));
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
        if t.endpoint() == self.lanes[TELL].dci {
            let Some(r) = self.told.iter_mut().find(|r| r.0 == t.param && r.1.is_none()) else { return };
            r.1 = Some((TOLD_MAX as u32).saturating_sub(rest));
        } else if t.endpoint() == self.lanes[IN].dci {
            // It ends in the part that was not filled.
            let Some((r, k)) = self.rx.iter_mut().filter(|r| r.1.is_none()).find_map(|r| Some((r.0.iter().position(|a| *a == t.param)?, r)).map(|(k, r)| (r, k))) else {
                return;
            };
            r.1 = Some(((k as u32 + 1) * ring::PART).saturating_sub(rest));
        } else if t.endpoint() == self.lanes[OUT].dci {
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

/// An adapter's numbers, as lists of them have them.
pub struct Id(pub (u16, u16));

impl core::fmt::Display for Id {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "{:04x}:{:04x}", self.0 .0, self.0 .1)
    }
}

/// What outlives an adapter that is taken out, made for the first one.
struct Kept {
    /// In its own frames: `task` holds on to it.
    chip: NonNull<Chip>,
    /// The chip's life, polled: in its own frames, `room` bytes.
    task: Option<Pin<&'static mut dyn Future<Output = ()>>>,
    room: Option<(u64, u64)>,
    station: Option<Station>,
    /// The program is on its way: its file's part.
    part: [u8; PART],
    /// The last name joined, and how often that changed.
    joined: Option<Name>,
    gen: u32,
}

impl Kept {
    fn chip(&self) -> &'static Chip {
        // SAFETY: never freed, and all in it are cells; `begin` writes it
        // when `task` is gone.
        unsafe { self.chip.as_ref() }
    }
}

static mut KEPT: Option<NonNull<Kept>> = None;
static mut KNOWN: Option<Known> = None;
/// Why there is no Wi-Fi though there is an adapter, for the settings.
static mut TROUBLE: Trouble = Trouble::None;
/// When an adapter was started again last.
static mut AGAIN: u64 = 0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    None,
    /// `PROGRAM` is not on the disk.
    NoProgram,
    Broken(&'static str),
}

fn kept() -> Option<&'static mut Kept> {
    // SAFETY: set once, to frames of its own that are never freed; borrows
    // are short and jinxed runs one thing at a time.
    unsafe { (*addr_of_mut!(KEPT)).map(|mut k| k.as_mut()) }
}

fn trouble(t: Trouble) {
    unsafe { *addr_of_mut!(TROUBLE) = t };
}

/// The networks known, from their file the first time.
pub fn known() -> &'static mut Known {
    let k = unsafe { &mut *addr_of_mut!(KNOWN) };
    k.get_or_insert_with(|| {
        let mut text = [0u8; known::FILE_MAX];
        let n = disk::files().read(known::PATH, 0, &mut text).unwrap_or(0);
        let k = Known::parse(&text[..n.min(text.len())]);
        wipe(&mut text);
        k
    })
}

/// Writes them back. The buffer is on the stack: it holds passwords, and is
/// wiped.
pub fn save() {
    let mut text = Buf::<{ known::FILE_MAX }>::new();
    let _ = known().write(&mut text);
    if disk::files().write(known::PATH, text.as_str().as_bytes()).is_err() {
        let _ = writeln!(crate::serial::Serial, "wifi: the disk did not take the networks");
    }
    text.wipe();
}

/// The station's way to the adapter.
struct Way<'a> {
    chip: &'a Chip,
    w: &'a mut Wifi,
    db: u64,
}

impl Radio for Way<'_> {
    fn tune(&mut self, channel: u8, peer: Option<Peer>) {
        self.chip.tune(channel, peer);
    }

    fn ready(&self) -> bool {
        self.chip.ready()
    }

    fn send(&mut self, frame: &[u8], data: bool) -> bool {
        let Some(i) = self.w.tx.iter().position(|&at| at == 0) else { return false };
        let buf = self.w.pages[i / 2] + (i % 2 * OUT_MAX) as u64;
        // SAFETY: half a page of the adapter's own; nothing of it is on its way.
        let Some(len) = self.chip.wrap(frame, data, unsafe { &mut *(buf as *mut [u8; OUT_MAX]) }) else { return false };
        self.w.tx[i] = self.w.push(self.db, OUT, buf, len);
        true
    }

    fn has_room(&self) -> bool {
        self.chip.has_room() && self.w.tx.contains(&0)
    }

    fn strong(&self) -> bool {
        crate::rng::strong()
    }

    fn random(&mut self, out: &mut [u8]) {
        crate::rng::bytes(out);
    }
}

impl Xhci {
    /// The maker's and the product's numbers of a device that is of no kind
    /// USB knows, as Wi-Fi adapters are. `desc` is its configuration.
    pub(super) fn maker(&mut self, ep0: &mut Ring, slot: u32, buf: u64, desc: &[u8]) -> Option<(u16, u16)> {
        let at = buf + 2048;
        clear(at, 18);
        if desc.get(14) != Some(&0xFF) || !self.control(ep0, slot, setup(0x80, 6, 0x0100, 0, 18), Some((at, 18))) {
            return None;
        }
        let d = unsafe { read_volatile(at as *const [u8; 18]) };
        Some((u16::from_le_bytes([d[8], d[9]]), u16::from_le_bytes([d[10], d[11]])))
    }

    /// The adapter in `slot`: its pipes, for `step` to start it later, as its
    /// program is on a disk.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn wifi(&mut self, frames: &mut FrameAllocator, at: At, slot: u32, id: (u16, u16), input: u64, mut ep0: Ring, buf: u64, desc: &[u8]) -> Option<()> {
        let ends = ath9k::ends(desc)?;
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
        let pipes: [Pipe; 4] = core::array::from_fn(|i| Pipe { every: ends[i].every.map(|e| interval(at.speed, e)), ..Pipe::plain(ends[i].dci, ends[i].mps, &lanes[i].ring) });
        self.bulk_pipes(at, slot, input, 0, &pipes)?;
        self.wifi = Some(Wifi {
            slot,
            gen: next_gen(),
            id,
            ep0: Some(ep0),
            buf,
            stage: Stage::File(0),
            lanes,
            told: [(0, None); TOLD],
            told_head: 0,
            air,
            rx: [([0; AIR_PAGES], None); RX],
            rx_head: 0,
            pages,
            tx: [0; TX],
            bad: None,
        });
        trouble(Trouble::None);
        Some(())
    }

    /// Endpoint 0, for the adapter's program.
    fn vendor(&mut self, w: &mut Wifi, request: u8, value: u16, len: usize) -> bool {
        let Some(mut ep0) = w.ep0.take() else { return false };
        let data = (len > 0).then_some((w.buf, len as u16));
        // Its program may say that it runs before the request has ended.
        let done = self.control_and(&mut ep0, w.slot, setup(0x40, request, value, 0, len as u16), data, |t| {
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
        let last = unsafe { &mut *addr_of_mut!(AGAIN) };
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

/// The adapter at work: its driver's time, once a tick at least. `deliver`
/// gets the Ethernet frames that came.
pub fn step(mut deliver: impl FnMut(&[u8])) {
    // The disk may be on this controller too, whose events for the adapter
    // are only kept while it is in its place: read before, written after.
    let none = all().all(|x| x.wifi.is_none());
    crate::iwl::step(none, &mut deliver);
    if none {
        return;
    }
    known();
    let Some((x, mut w)) = parts() else { return };
    let now = sched::now_ms();
    let mut changed = false;
    match w.stage {
        Stage::File(at) if now >= at => load(x, &mut w, 0, now),
        Stage::Load(n) => load(x, &mut w, n, now),
        Stage::Run => changed = work(x, &mut w, now, &mut deliver),
        _ => {}
    }
    x.wifi = Some(w);
    if changed {
        save();
    }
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
            if unsafe { *addr_of_mut!(TROUBLE) } != Trouble::NoProgram {
                let _ = writeln!(log, "wifi: {} needs {}, which is not on the disk (tools/make-wifi.sh gets it)", w.name(), PROGRAM);
            }
            trouble(Trouble::NoProgram);
            w.stage = Stage::File(now + RETRY_MS);
            return;
        }
    };
    let done = if got > 0 {
        // SAFETY: the adapter's own page; nothing of it is on its way.
        unsafe { core::ptr::copy_nonoverlapping(k.part.as_ptr(), w.buf as *mut u8, got) };
        w.stage = Stage::Load(n + got);
        x.vendor(w, ath9k::LOAD, ((PROGRAM_AT + n as u32) >> 8) as u16, got)
    } else {
        for i in 0..TOLD {
            w.listen_told(x.db, i);
        }
        for i in 0..RX {
            w.listen_air(x.db, i);
        }
        begin(k, now);
        w.stage = Stage::Run;
        x.vendor(w, ath9k::START, (PROGRAM_START >> 8) as u16, 0)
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

/// The frames for what is kept.
fn make(frames: &mut FrameAllocator) -> Option<&'static mut Kept> {
    let chip = NonNull::new(frames.alloc_contiguous((size_of::<Chip>() as u64).div_ceil(PAGE))? as *mut Chip)?;
    let at = frames.alloc_contiguous((size_of::<Kept>() as u64).div_ceil(PAGE))? as *mut Kept;
    let new = Kept { chip, task: None, room: None, station: None, part: [0; PART], joined: None, gen: 0 };
    // SAFETY: frames of its own, identity-mapped, kept for good.
    unsafe {
        at.write(new);
        *addr_of_mut!(KEPT) = NonNull::new(at);
    }
    kept()
}

/// The chip's life begins again.
fn begin(k: &mut Kept, now: u64) {
    k.task = None;
    k.station = None;
    k.joined = None;
    // SAFETY: its own frames, and nobody borrows it now.
    unsafe { k.chip.write(Chip::new()) };
    k.chip().set_now(now);
    let life = ath9k::run(k.chip());
    let need = (size_of_val(&life) as u64).div_ceil(PAGE);
    k.room = k.room.filter(|r| r.1 >= need).or_else(|| Some((crate::process::frames().alloc_contiguous(need)?, need)));
    k.task = k.room.map(|(at, _)| {
        let at = put(at, life);
        // SAFETY: it stays there until it is dropped.
        unsafe { Pin::new_unchecked(at) }
    });
}

pub fn put<F: Future<Output = ()> + 'static>(at: u64, f: F) -> &'static mut dyn Future<Output = ()> {
    let at = at as *mut F;
    // SAFETY: the caller's frames, big enough, and nothing else is in them.
    unsafe {
        at.write(f);
        &mut *at
    }
}

/// True if the known networks changed.
fn work(x: &mut Xhci, w: &mut Wifi, now: u64, deliver: &mut dyn FnMut(&[u8])) -> bool {
    let Some(k) = kept() else { return false };
    let (db, chip) = (x.db, k.chip());
    chip.set_now(now);
    x.hear(w, 0);
    if let Some(at) = w.bad {
        if now > at + 1000 {
            broken(x, w, k, now);
        }
        return false;
    }
    let mut spent = 0;
    loop {
        tells(w, db, chip);
        let over = k.task.as_mut().is_none_or(|t| t.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_ready());
        if over || chip.fault().is_some() {
            broken(x, w, k, now);
            return false;
        }
        let to = w.buf + 1024;
        // SAFETY: the adapter's own page; the command before was answered.
        if let Some(n) = chip.take(unsafe { &mut *(to as *mut [u8; 512]) }) {
            w.push(db, ASK, to, n);
        }
        if !chip.waits() {
            break;
        }
        // What was asked is answered in much less than a tick: the next
        // question goes at once then.
        if w.told[w.told_head].1.is_none() {
            if spent >= SPIN_POLLS {
                break;
            }
            x.hear(w, 1);
            spent += x.polls.max(1);
        }
    }
    let Some(mac) = chip.mac() else { return false };
    let st = k.station.get_or_insert_with(|| {
        let _ = writeln!(crate::serial::Serial, "wifi: {} works, {}", w.name(), Hex(mac));
        Station::new(mac)
    });
    let before = (st.state(known()), st.error);
    // What came through the air.
    for _ in 0..RX {
        let i = w.rx_head;
        let Some(len) = w.rx[i].1 else { break };
        // SAFETY: the transfer ended: nobody writes there.
        let b = unsafe { core::slice::from_raw_parts((w.air + (i * AIR) as u64) as *const u8, (len as usize).min(AIR)) };
        let mut air = Way { chip, w, db };
        chip.heard(b, |f, signal, channel| {
            crate::rng::stir(signal as u64 ^ (f.len() as u64) << 8, true);
            st.receive(f, channel, signal, now, &mut air, deliver)
        });
        w.listen_air(db, i);
        w.rx_head = (i + 1) % RX;
    }
    let changed = st.step(known(), now, &mut Way { chip, w, db });
    said(st, before);
    if let Some((name, ..)) = st.with().filter(|_| st.online() && k.joined != st.with().map(|n| n.0)) {
        k.joined = Some(name);
        k.gen = next_gen();
    }
    changed
}

/// The adapter's answers, in their order.
fn tells(w: &mut Wifi, db: u64, chip: &Chip) {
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
    let c = k.chip();
    let why = c.fault().unwrap_or("a transfer failed");
    let (v, words) = (c.version.get(), c.words.get());
    let _ = writeln!(crate::serial::Serial, "wifi: {} stopped: {} (chip {:08x}, program {}.{}, command {}, note \"{}\", {:08x} {:08x} {:08x}). To have it corrected, send this line to arcane's makers.", w.name(), why, c.chip.get(), v.0, v.1, c.last.get(), c.note.get(), words[0], words[1], words[2]);
    trouble(Trouble::Broken(why));
    k.station = None;
    w.stage = Stage::Dead;
    x.again(w, now);
}

/// What changed since `before`, for the log; the networks' names are not
/// kept there, for a report.
pub fn said(st: &Station, before: (Doing, Option<(Name, Why)>)) {
    let mut log = crate::serial::Serial;
    if let Some((name, why)) = st.error.filter(|_| st.error != before.1) {
        let _ = write!(log, "wifi: ");
        let _ = write!(Echo, "{}", name);
        let _ = match why {
            Why::Refused(n) => writeln!(log, " refused, reason {}", n),
            _ => writeln!(log, ": {}", why.text()),
        };
    }
    if let Some((name, bssid, _)) = st.with().filter(|_| st.online() && before.0 != Doing::Online) {
        let _ = write!(log, "wifi: on ");
        let _ = write!(Echo, "{}", name);
        let _ = writeln!(log, " ({}, {})", Hex(bssid), st.protection());
    }
}

pub struct Hex(pub Mac);

impl core::fmt::Display for Hex {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        let [a, b, c, d, e, g] = self.0;
        write!(f, "{a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{g:02x}")
    }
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
            ms > 0 && t.endpoint() == w.lanes[TELL].dci
        });
    }
}

/// Before a sleep: the adapter is to start from nothing after it, however
/// short ago it did; one that keeps its power would still run its program.
pub(super) fn sleeps(x: &mut Xhci) {
    unsafe { *addr_of_mut!(AGAIN) = 0 };
    let Some(mut w) = x.wifi.take() else { return };
    if w.stage == Stage::Run {
        x.again(&mut w, sched::now_ms());
        // It goes without an answer.
        x.wait(20, None, |_| false);
    }
    unsafe { *addr_of_mut!(AGAIN) = 0 };
    x.wifi = Some(w);
}

/// The adapter and its station, for what the user asks.
fn with<R>(f: impl FnOnce(&mut Station, &mut dyn Radio) -> R) -> Option<R> {
    let Some((x, mut w)) = parts() else { return crate::iwl::with(f) };
    let r = kept().filter(|_| w.stage == Stage::Run).and_then(|k| {
        let chip = k.chip();
        Some(f(k.station.as_mut()?, &mut Way { chip, w: &mut w, db: x.db }))
    });
    x.wifi = Some(w);
    r
}

/// The card, for `netdev`: which one, and on which network, of all since
/// boot, and its address.
pub fn card() -> Option<(u32, Mac)> {
    let Some(w) = all().find_map(|x| x.wifi.as_ref()) else { return crate::iwl::card() };
    if w.stage != Stage::Run {
        return None;
    }
    let k = kept()?;
    Some((k.gen.max(w.gen), k.station.as_ref()?.mac))
}

pub fn online() -> bool {
    with(|s, _| s.online()).unwrap_or(false)
}

pub fn has_room() -> bool {
    with(|s, air| s.has_room(air)).unwrap_or(false)
}

pub fn send(frame: &[u8]) -> bool {
    with(|s, air| s.send(frame, sched::now_ms(), air)).unwrap_or(false)
}

/// Whether it is on, and the network it is on. None without an adapter that
/// works.
pub fn brief() -> Option<(bool, Option<Name>)> {
    let on = known().on;
    with(|s, _| (on, s.with().filter(|_| s.online()).map(|w| w.0)))
}

/// What the settings and `wifi` show. Asking keeps the list fresh.
pub fn with_air<R>(f: impl FnOnce(&Air) -> R) -> R {
    const NONE: Near = Near { name: Name::EMPTY, signal: NOT_NEAR, channel: 0, security: Security::Open, known: false, used: false };
    let k = known();
    let now = sched::now_ms();
    let mut near = [NONE; SHOWN + known::MAX];
    let mut n = 0;
    let got = with(|s, _| {
        s.watch(now);
        n = if k.on { s.list(k, now, &mut near[..SHOWN]) } else { 0 };
        (s.state(k), s.with().map(|w| (w.0, w.2)), s.protection(), s.error)
    });
    let Some((state, with, protection, error)) = got else {
        let mut what = Buf::new();
        return f(&Air { lack: Some((lack(&mut what), what.as_str())), on: k.on, ..Air::NONE });
    };
    // The known ones that are not near, so that they can be forgotten.
    for net in k.iter() {
        if !near[..n].iter().any(|o| o.known && o.name == net.name) {
            let security = if net.secret.get().is_empty() { Security::Open } else { Security::Wpa2 };
            near[n] = Near { name: net.name, security, known: true, ..NONE };
            n += 1;
        }
    }
    f(&Air { lack: None, on: k.on, state, with, protection, error, near: &near[..n] })
}

/// Why no network can be joined, and what that is about.
fn lack(what: &mut Buf<64>) -> &'static str {
    if all().any(|x| x.wifi.is_some()) {
        return match unsafe { *addr_of_mut!(TROUBLE) } {
            Trouble::None => key!("the Wi-Fi adapter is starting"),
            Trouble::NoProgram => {
                let _ = write!(what, " {}", PROGRAM);
                key!("a file for the adapter is missing:")
            }
            Trouble::Broken(why) => {
                let _ = write!(what, " {}", why);
                key!("the Wi-Fi adapter stopped working:")
            }
        };
    }
    if let Some(why) = crate::iwl::lack(what) {
        return why;
    }
    let card = || {
        pci::devices().find_map(|d| {
            let (class, sub, _) = d.class();
            Some((unknown::pci(class, sub, d.vendor_device().0)?, d.vendor_device()))
        })
    };
    let Some((maker, id)) = all().find_map(|x| x.stranger).map(|(_, id, maker)| (maker, id)).or_else(card) else {
        return key!("no Wi-Fi card found");
    };
    let _ = write!(what, " {} {}", maker, Id(id));
    key!("this Wi-Fi card is not supported yet:")
}

/// Joins `net`; it is known from then on if that works. Without a password,
/// the one known is used. False if there is no adapter for it.
pub fn connect(mut net: Network) -> bool {
    if let Some(k) = known().find(&net.name).filter(|_| net.secret.get().is_empty()) {
        net = *k;
    }
    if !known().on {
        turn(true);
    }
    with(|s, air| s.connect(net, air)).is_some()
}

pub fn disconnect() {
    with(|s, air| s.disconnect(air));
}

/// Whether it was known.
pub fn forget(name: &Name) -> bool {
    let was = known().forget(name);
    if was {
        save();
    }
    with(|s, air| s.forgotten(name, air));
    was
}

/// Wi-Fi on or off.
pub fn turn(on: bool) {
    known().on = on;
    save();
}
