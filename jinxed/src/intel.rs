//! Intel's integrated graphics on the PCI bus (`jinxed::igpu` has what is
//! done with their registers): the screens the firmware lit are taken over,
//! so that they can have other sizes, a pointer of their own, pictures that
//! do not tear, a second screen, and light again after a sleep.
//!
//! No real PC has run this. Nothing of the display engine is written, and no
//! memory of the screen mapped in another way, until the user turns it on in
//! the settings and says that the picture is good (`jinxed::igpu::trial`).
//! Until then `report` only says what it would do.
//!
//! The picture is in the firmware's own buffer and in one more, taken from
//! the PC's memory; the display engine sees both through its table of pages
//! (the GGTT), and so does the CPU, in the window the firmware's buffer is
//! in. What changed is drawn in the hidden one, which is then shown.

use core::fmt::Write;
use core::ptr::addr_of_mut;

use jinxed::gfx::{Canvas, Rect};
use jinxed::igpu::ddc::EDID;
use jinxed::igpu::flip::Buffers;
use jinxed::igpu::head::POINTER;
use jinxed::igpu::head::Shadow;
use jinxed::igpu::screens::{Screens, HEADS};
use jinxed::igpu::trial::{self, Trial};
use jinxed::igpu::vbt::{self, u32_at, Output, OUTPUTS};
use jinxed::igpu::{family, Chip, Family};
use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{MemRegion, PAGE, USABLE};
use jinxed::virtio_gpu::{self, Monitor};

use crate::pci::Device;
use crate::regs::{until, Regs};
use crate::{block, disk, fb, gpu, mmio, pci, power, process, sched, serial};
use lang::key;

/// The registers of the display engine in BAR 0.
const FIRST: u64 = 0x4_0000;
const END: u64 = 0x17_0000;
/// The table of pages, in the same BAR: 8 bytes each.
const TABLE: u64 = 0x80_0000;
const TABLE_CHANGED: u64 = 0x10_1008;
const PRESENT: u64 = 1;

/// Pictures start at multiples of this.
const ALIGN: u64 = 0x4_0000;
const POINTER_BYTES: u64 = (POINTER * POINTER * 4) as u64;
/// Screens are looked for this often.
const LOOK_MS: u64 = 1000;
/// How often it is tried to light the first screen again.
const TRIES: u8 = 5;

struct Display {
    s: Screens<Regs>,
    name: Family,
    /// The entries of the table from the first buffer on.
    table: Regs,
    /// The first buffer: its graphics address, how long it is, the first of
    /// its entries.
    at: u32,
    len: u64,
    entry: u64,
    /// Frames for the pointer's picture and the second buffer, which is
    /// `room` bytes long (0: there is none), `ALIGN` after it.
    frames: u64,
    room: u64,
    /// Bytes from one line to the next, and the size.
    pitch: u32,
    size: (u32, u32),
    two: Buffers,
    pointer: Option<(i32, i32)>,
    monitor: Monitor,
    look: u64,
    /// The sockets with a screen, when last looked at; what is done about.
    plugged: u16,
    known: u16,
    /// The first screen did not come back: how often to try again.
    tries: u8,
    /// It was seen to light again after a sleep.
    woke: bool,
    /// How it went with the second screen.
    said: &'static str,
    /// What the firmware's screens were set to, by pipe.
    firmware: [Option<(u8, Shadow)>; HEADS],
    /// Since when it is in use.
    since: u64,
}

static mut DISPLAY: Option<Display> = None;

/// Whether it may be used, and how that went.
struct Use {
    trial: Trial,
    safe: bool,
    /// Why it was not, or is no more.
    why: &'static str,
    /// To tell the user once the desktop is there.
    notice: Option<&'static str>,
    /// The frames of the last use: not given back, as the table of pages
    /// may still name them. Where, and how many bytes.
    frames: Option<(u64, u64)>,
    /// Its registers and its table of pages, once mapped.
    regs: Option<Regs>,
    table: Option<Regs>,
}

static mut USE: Use = Use { trial: Trial::Off, safe: true, why: "", notice: None, frames: None, regs: None, table: None };

fn state() -> &'static mut Use {
    // SAFETY: as in `display`.
    unsafe { &mut *addr_of_mut!(USE) }
}

fn display() -> Option<&'static mut Display> {
    // SAFETY: jinxed runs one thing at a time.
    unsafe { (*addr_of_mut!(DISPLAY)).as_mut() }
}

/// Its registers, at their offsets from the start of the BAR.
pub fn regs(d: &Device, frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<Regs> {
    // What is lower draws, which arcane leaves to the CPU.
    let kept = &mut state().regs;
    if kept.is_none() {
        *kept = Regs::map(d, 0, FIRST, END - FIRST, frames, ram).map(|r| Regs(r.0 - FIRST));
    }
    *kept
}

/// The outputs, from the table of the PC's maker: in the memory the
/// graphics device's register 0xFC names, or where that says.
fn outputs(d: &Device, frames: &mut FrameAllocator, ram: &[MemRegion], family: Family, old_bridge: bool) -> [Option<Output>; OUTPUTS] {
    const LEN: u64 = 0x2000;
    const INSIDE: usize = 0x400;
    const LONGEST: u32 = 0x1_0000;
    let none = [None; OUTPUTS];
    // Memory the firmware kept for itself.
    let kept = |at: u64, len: u64| at != 0 && !ram.iter().any(|r| r.kind == USABLE && at < r.base.saturating_add(r.len) && r.base < at + len);
    let at = d.read(0xFC) as u64;
    if at == u32::MAX as u64 || !kept(at, LEN) {
        return none;
    }
    let found = mmio::peek(frames, at, LEN, |b| {
        if b[..16] != *b"IntelGraphicsMem" {
            return (none, None);
        }
        // Too long for its place, it is somewhere else, from version 2 on:
        // first by address, then by how far.
        let far = u32_at(b, 0x3BA).unwrap_or(0) as u64 | (u32_at(b, 0x3BE).unwrap_or(0) as u64) << 32;
        let len = u32_at(b, 0x3C2).unwrap_or(0);
        let (minor, major) = (b[22], b[23]);
        if major >= 2 && far != 0 && (1..=LONGEST).contains(&len) {
            let far = if (major, minor) == (2, 0) { Some(far) } else { at.checked_add(far) };
            return (none, far.filter(|f| *f < 1 << 40).map(|f| (f, len as u64)));
        }
        (vbt::outputs(&b[INSIDE..], family, old_bridge), None)
    });
    match found {
        Some((_, Some((at, len)))) if kept(at, len) => mmio::peek(frames, at, len, |b| vbt::outputs(b, family, old_bridge)).unwrap_or(none),
        Some((o, _)) => o,
        None => none,
    }
}

/// Intel's graphics, if they are of a kind whose screens can be taken.
fn device() -> Option<(Device, Family)> {
    let d = pci::devices().find(|d| d.class().0 == 3 && d.vendor_device().0 == 0x8086)?;
    let name = family(d.vendor_device().1).filter(|f| !matches!(f, Family::Broadwell | Family::Broxton))?;
    Some((d, name))
}

/// The choice goes to the disk, all the way: what comes next may stop the
/// PC.
fn mark(t: Trial) -> bool {
    state().trial = t;
    let kept = disk::files().write(trial::PATH, t.text().as_bytes()).is_ok() && disk::files().sync().is_ok();
    block::disks().for_each(|d| _ = d.flush());
    kept
}

/// Late at boot: takes the screens the firmware lit, if the user has seen
/// that this works. Whether it did.
pub fn start(log: &mut dyn Write, safe: bool) -> bool {
    let u = state();
    u.safe = safe;
    if device().is_none() {
        return false;
    }
    let mut text = [0; 16];
    let n = disk::files().read(trial::PATH, 0, &mut text).unwrap_or(0);
    u.trial = Trial::read(&text[..n.min(text.len())]);
    if safe {
        return false;
    }
    let Some(next) = u.trial.next() else {
        let _ = writeln!(log, "screen: the firmware's; arcane's own driver is off (settings > display)");
        return false;
    };
    if next == Trial::Off {
        fail("the last start with it did not end well");
        let _ = writeln!(log, "screen: arcane's own driver is off again: {}", u.why);
        return false;
    }
    if !mark(next) {
        // Without the mark it would be used again after a start that hangs.
        fail("the disk does not keep that it is tried");
        return false;
    }
    match take() {
        Ok(()) => {
            let d = display().map(|d| (d.name, d.s.lit().count()));
            let _ = writeln!(log, "screen: {d:?}, by arcane's own driver");
            true
        }
        Err(why) => {
            fail(why);
            let _ = writeln!(log, "screen: left as the firmware set it: {why}");
            false
        }
    }
}

/// It is off again, by itself.
fn fail(why: &'static str) {
    mark(Trial::Off);
    let u = state();
    u.why = why;
    u.notice = Some(key!("the display driver is off again: the last start with it did not end well"));
}

/// For the settings: whether it is on. None: this PC has no use for it.
pub fn choice() -> Option<bool> {
    device().map(|_| has_screen() || state().trial == Trial::On)
}

pub fn has_screen() -> bool {
    display().is_some()
}

/// Tries it, until `keep` or `give_back`. An error is for the user.
pub fn turn_on() -> Result<(), &'static str> {
    if state().safe {
        return Err(key!("not in safe mode"));
    }
    if !mark(Trial::Trying) {
        mark(Trial::Off);
        return Err(key!("not saved: the disk said no"));
    }
    state().why = "";
    take().map_err(|why| {
        mark(Trial::Off);
        state().why = why;
        let _ = writeln!(serial::Serial, "screen: left as the firmware set it: {why}");
        key!("the driver does not take this screen: the hardware report says why")
    })
}

/// The user saw the picture: also at the next starts.
pub fn keep() -> bool {
    has_screen() && mark(Trial::On)
}

/// Not at the next starts.
pub fn turn_off() -> bool {
    mark(Trial::Off)
}

/// The firmware's screen again, which must have its size already.
pub fn give_back() {
    let Some(d) = display() else { return };
    d.s.give_back(&d.firmware);
    // SAFETY: as in `display`; what `d` was is not used any more.
    unsafe { *addr_of_mut!(DISPLAY) = None };
    fb::released();
    serial::write_str("screen: the firmware's again\n");
}

/// Whether a start with it went well; `open`: no password is asked, `used`:
/// when the keys or the mouse last were. What to tell the user.
pub fn settle(open: bool, used: u64) -> Option<&'static str> {
    let u = state();
    if u.trial == Trial::Trying && display().is_some_and(|d| trial::good(d.since, open, used)) {
        mark(Trial::On);
        serial::write_str("screen: this start went well\n");
    }
    if open { u.notice.take() } else { None }
}

/// What was read of the screens, with nothing written.
struct Found {
    name: Family,
    s: Screens<Regs>,
    table: Regs,
    at: u64,
    len: u64,
    /// The first entry of the table, and the room for a second buffer.
    entry: u64,
    room: u64,
}

fn look() -> Result<Found, &'static str> {
    let (d, name) = device().ok_or("not a chip that is known")?;
    let (frames, ram) = (process::frames(), power::ram());
    let id = d.vendor_device().1;
    let bridge = Device::at((0, 0x1F, 0)).vendor_device().1;
    // Rocket Lake also goes with the bridges of before, whose pins are
    // others.
    if name == Family::RocketLake && bridge >> 8 != 0x43 {
        return Err("a bridge that is not known with it");
    }
    let (phys, size, pitch) = fb::plain().ok_or("no framebuffer of its own")?;
    let r = regs(&d, frames, ram).ok_or("its registers are not to be reached")?;
    let chip = Chip::new(r, id).ok_or("its crystal is not known")?;
    let (window, wide) = d.memory_bar_sized(2).ok_or("no window to its memory")?;
    let at = phys.checked_sub(window).filter(|at| at % PAGE == 0 && *at < wide).ok_or("the framebuffer is not in its window")?;
    let old = matches!(bridge & 0xFF80, 0xA100 | 0x9D00 | 0xA280 | 0xA380);
    let s = Screens::read(chip, size, pitch, at as u32, outputs(&d, frames, ram, name, old))?;

    let len = pitch as u64 * size.1 as u64;
    let after = len.next_multiple_of(ALIGN);
    // As much of a second one as the windows, and the memory, have room for.
    let most = wide.min(1 << 32).saturating_sub(at).min(fb::SPAN);
    if after + ALIGN > most {
        return Err("no room for a pointer in its window");
    }
    let room = len.next_multiple_of(PAGE).min(most - after - ALIGN) / PAGE * PAGE;
    let kept = &mut state().table;
    if kept.is_none() {
        *kept = Regs::map(&d, 0, TABLE + at / PAGE * 8, (after + ALIGN + room) / PAGE * 8, frames, ram);
    }
    let table = kept.ok_or("its table of pages is not to be reached")?;
    let entry = |i: u64| table.r32(8 * i) as u64 | (table.r32(8 * i + 4) as u64) << 32;
    let first = entry(0);
    if first & PRESENT == 0 || (0..len.div_ceil(PAGE)).any(|i| entry(i) != first + i * PAGE) {
        return Err("the framebuffer is in pieces");
    }
    let room = if room >= 1024 * 768 * 4 { room } else { 0 };
    Ok(Found { name, s, table, at, len, entry: first, room })
}

fn take() -> Result<(), &'static str> {
    let Found { name, mut s, table, at, len, entry, room } = look()?;
    let (frames, chip) = (process::frames(), s.chip);
    let (size, pitch) = s.size();
    s.learn()?;
    let u = state();
    let room = if room / PAGE < frames.free_count() / 4 || u.frames.is_some() { room } else { 0 };
    if u.frames.is_none_or(|(_, bytes)| bytes != POINTER_BYTES + room) {
        let own = frames.alloc_contiguous((POINTER_BYTES + room) / PAGE).ok_or("not enough memory")?;
        u.frames = Some((own, POINTER_BYTES + room));
    }
    let own = u.frames.map_or(0, |f| f.0);
    // SAFETY: frames of its own; what the caches hold of them is written
    // out, for the window goes past them.
    unsafe {
        core::ptr::write_bytes(own as *mut u8, 0, (POINTER_BYTES + room) as usize);
        core::arch::asm!("wbinvd", options(nostack));
    }
    if !fb::window(frames, len.next_multiple_of(ALIGN) + ALIGN + room) {
        return Err("no room for its window");
    }
    let mut d = Display {
        name,
        table,
        at: at as u32,
        len,
        entry,
        frames: own,
        room,
        pitch,
        size,
        two: Buffers::new(Rect::new(0, 0, size.0 as i32, size.1 as i32)),
        pointer: None,
        monitor: Monitor::default(),
        look: 0,
        plugged: 0,
        known: 0,
        tries: 0,
        woke: false,
        said: "",
        firmware: s.planes(),
        since: sched::now_ms(),
        s,
    };
    d.enter();
    d.draw_pointer()?;

    // The firmware's picture, by arcane's rules. It must be there a moment
    // later, else it goes back.
    d.s.show(size, pitch, d.at, d.pointer_at());
    if !(until(200_000, || d.s.flipped()) && d.s.lit().all(|h| chip.next_picture(h.pipe))) {
        d.s.give_back(&d.firmware);
        return Err("its pipe did not take a picture");
    }
    chip.watch_plugs();
    let mut edid = [0; EDID];
    if d.s.edid(&mut edid).is_some() {
        d.monitor = virtio_gpu::edid(&edid).unwrap_or_default();
    }
    // Those that are lit are known.
    d.known = d.s.lit().fold(0, |all, h| all | 1 << h.port);
    d.plugged = d.known;
    // SAFETY: as in `display`.
    unsafe { *addr_of_mut!(DISPLAY) = Some(d) };
    fb::taken();
    Ok(())
}

impl Display {
    fn pointer_at(&self) -> u32 {
        self.at + self.len.next_multiple_of(ALIGN) as u32
    }

    /// The graphics address of a buffer.
    fn buffer(&self, n: usize) -> u32 {
        if n == 0 { self.at } else { self.pointer_at() + ALIGN as u32 }
    }

    /// The same in the CPU's window.
    fn canvas(&self, n: usize) -> Canvas<'static> {
        let (w, h, stride) = (self.size.0 as usize, self.size.1 as usize, self.pitch as usize / 4);
        // SAFETY: mapped in `take`; only this file draws there.
        let px = unsafe { core::slice::from_raw_parts_mut((fb::FB_VIRT + (self.buffer(n) - self.at) as u64) as *mut u32, stride * h) };
        Canvas::with_stride(px, w, h, stride)
    }

    /// The buffers in the engine's table of pages.
    fn enter(&self) {
        let put = |i: u64, v: u64| {
            self.table.w32(8 * i + 4, (v >> 32) as u32);
            self.table.w32(8 * i, v as u32);
        };
        // The firmware's own: only after a sleep are they not there.
        for i in 0..self.len.div_ceil(PAGE) {
            put(i, self.entry + i * PAGE);
        }
        let own = (self.pointer_at() - self.at) as u64 / PAGE;
        for i in 0..POINTER_BYTES / PAGE {
            put(own + i, self.frames + i * PAGE | PRESENT);
        }
        for i in 0..self.room / PAGE {
            put(own + ALIGN / PAGE + i, self.frames + POINTER_BYTES + i * PAGE | PRESENT);
        }
        // Written once the last is read back.
        self.table.r32(0);
        self.s.chip.r.w32(TABLE_CHANGED, 1);
        self.s.chip.r.r32(TABLE_CHANGED);
    }

    /// The pointer's picture, through the window: it must come out in the
    /// memory behind it, or the table is not what it is taken for.
    fn draw_pointer(&self) -> Result<(), &'static str> {
        const N: usize = POINTER * POINTER;
        let to = fb::FB_VIRT + (self.pointer_at() - self.at) as u64;
        // SAFETY: mapped in `take`, for it alone.
        gpu::draw_pointer(unsafe { core::slice::from_raw_parts_mut(to as *mut u32, N) });
        let to = Regs(to);
        let last = (self.room > 0).then(|| (ALIGN + self.room - 4, POINTER_BYTES + self.room - 4));
        if let Some((there, _)) = last {
            to.w32(there, 0x5A);
        }
        written();
        let own = Regs(self.frames);
        // Its first pixel is the arrow's tip.
        let same = until(1000, || own.r32(0) != 0 && (0..N as u64).all(|i| own.r32(4 * i) == to.r32(4 * i)) && last.is_none_or(|(_, at)| own.r32(at) == 0x5A));
        same.then_some(()).ok_or("its table of pages is not as expected")
    }

    /// Shows what changed: in the hidden buffer, then that one.
    fn push(&mut self) {
        if self.two.behind.is_empty() || fb::is_blank() {
            return;
        }
        let two = self.room >= self.pitch as u64 * self.size.1 as u64;
        if two && !self.s.flipped() {
            return;
        }
        if two {
            let (hidden, r) = self.two.next();
            self.canvas(hidden).copy_from(&fb::back(), r);
            written();
            self.s.flip(self.buffer(hidden));
            return;
        }
        // shortcut: 4K pictures are drawn where they are shown, as two do
        // not fit in the window at `fb::FB_VIRT`; a larger window when the
        // kernel's part of the addresses has room.
        let r = core::mem::replace(&mut self.two.behind, Rect::EMPTY);
        self.canvas(0).copy_from(&fb::back(), r);
        written();
    }

    /// Looks whether screens came or went.
    fn sockets(&mut self) {
        let now = self.s.chip.plugged();
        // Twice the same: a plug that is pushed in bounces.
        if core::mem::replace(&mut self.plugged, now) != now || now == self.known {
            return;
        }
        let (came, gone) = (now & !self.known, self.known & !now);
        self.known = now;
        let mut log = serial::Serial;
        let [first, second, _] = self.s.heads;
        if second.is_some_and(|h| gone & 1 << h.port != 0) {
            self.s.unplug();
            self.said = "the second screen is gone";
            let _ = writeln!(log, "screen: {}", self.said);
        }
        // A laptop's panel does not go; a monitor that was switched off
        // has forgotten what it was told.
        if first.is_some_and(|h| !h.panel && came & 1 << h.port != 0) {
            self.tries = if self.s.back() { 0 } else { TRIES };
            let _ = writeln!(log, "screen: the first one is back");
        }
        for port in (0..16).filter(|p| came & 1 << p != 0) {
            if first.is_some_and(|h| h.port == port) || self.s.heads[1].is_some() {
                continue;
            }
            let Some(o) = self.s.outputs.into_iter().flatten().find(|o| o.port == port) else { continue };
            match self.s.plug(&o) {
                Ok(m) => {
                    self.said = "a second screen shows the same";
                    let _ = writeln!(log, "screen: a second one, {}x{} at {} Hz", m.size().0, m.size().1, m.hz());
                }
                Err(why) => {
                    self.said = why;
                    let _ = writeln!(log, "screen: not on port {port}: {why}");
                }
            }
        }
    }
}

/// What was written to the window leaves the CPU.
fn written() {
    // SAFETY: only waits.
    unsafe { core::arch::asm!("sfence", options(nostack, preserves_flags)) };
}

/// A size it can have.
pub fn can(w: usize, h: usize) -> bool {
    display().is_some_and(|d| pitch(w) as u64 * h as u64 <= d.len && d.s.can((w as u32, h as u32)))
}

/// Lines start at multiples of 64 bytes.
fn pitch(w: usize) -> u32 {
    (w as u32 * 4).next_multiple_of(64)
}

/// Shows a black picture of that size.
pub fn show(w: usize, h: usize) -> bool {
    let Some(d) = display().filter(|_| can(w, h)) else { return false };
    // No one looks at the buffers while they change.
    until(50_000, || d.s.flipped());
    (d.size, d.pitch) = ((w as u32, h as u32), pitch(w));
    let all = Rect::new(0, 0, w as i32, h as i32);
    d.canvas(0).fill(all, 0);
    written();
    d.two = Buffers::new(all);
    d.s.show(d.size, d.pitch, d.at, d.pointer_at());
    d.s.pointer(d.pointer);
    until(200_000, || d.s.flipped())
}

pub fn present(r: Rect) {
    if let Some(d) = display() {
        d.two.behind = d.two.behind.union(r);
        d.push();
    }
}

pub fn pointer(at: Option<(i32, i32)>) {
    if let Some(d) = display() {
        d.pointer = at;
        d.s.pointer(at);
    }
}

/// What was drawn is still to be shown.
pub fn behind() -> bool {
    display().is_some_and(|d| !d.two.behind.is_empty() && !fb::is_blank())
}

/// When `poll` has something to do.
pub fn next_due() -> Option<u64> {
    display().map(|d| if behind() { sched::now_ms() + 10 } else { d.look })
}

/// Shows it all: arcane stops.
pub fn finish() {
    until(100_000, || {
        if let Some(d) = display() {
            d.push();
        }
        !behind()
    });
}

pub fn poll(now: u64) {
    let Some(d) = display() else { return };
    d.push();
    if now < d.look {
        return;
    }
    d.look = now + LOOK_MS;
    if fb::is_blank() {
        return;
    }
    if d.tries > 0 {
        d.tries = if d.s.back() { 0 } else { d.tries - 1 };
        d.s.pointer(d.pointer);
    }
    d.sockets();
}

/// The screens' power goes, or comes back.
pub fn blank(on: bool) {
    let Some(d) = display() else { return };
    if on {
        d.s.dark();
    } else {
        lit_again(d, |d| d.s.light());
    }
}

fn lit_again(d: &mut Display, f: impl FnOnce(&mut Display) -> bool) {
    d.tries = 0;
    if !f(d) {
        d.tries = TRIES;
        serial::write_str("screen: it did not light again: tried once more\n");
    }
    d.s.pointer(d.pointer);
}

/// Whether arcane may let the PC sleep by itself.
// shortcut: only once a sleep that was asked for was seen to come back, as
// no real PC was there to try it; always, once some have.
pub fn comes_back() -> bool {
    display().is_some_and(|d| d.woke && d.s.comes_back())
}

/// Before a sleep.
pub fn stop() {
    if let Some(d) = display() {
        d.s.sleep();
    }
}

/// After it.
pub fn woken() {
    let Some(d) = display() else { return };
    d.enter();
    // The memory kept it, but through the window it is certain.
    let _ = d.draw_pointer();
    let mut why = "";
    lit_again(d, |d| d.s.wake().inspect_err(|w| why = w).is_ok());
    d.woke = why.is_empty();
    let _ = writeln!(serial::Serial, "screen: awake{}{why}", if why.is_empty() { "" } else { ", but " });
    d.s.chip.watch_plugs();
}

pub fn monitor() -> Option<Monitor> {
    display().map(|d| d.monitor)
}

/// The largest picture it needs.
pub fn native() -> (u32, u32) {
    display().and_then(|d| d.s.heads[0]).map_or((0, 0), |h| h.native())
}

pub fn report(o: &mut dyn Write) -> core::fmt::Result {
    if device().is_none() {
        return Ok(());
    }
    let u = state();
    writeln!(o, "arcane's own display driver: {}{}{}", u.trial.text().trim_end(), if u.why.is_empty() { "" } else { ": " }, u.why)?;
    let Some(d) = display() else {
        return match look() {
            Ok(f) => {
                writeln!(o, "  it would take these screens: Intel {:?}, {} kHz, {}", f.name, f.s.chip.cdclk(), if f.room > 0 { "two buffers" } else { "one buffer" })?;
                screens(o, &f.s, 0)
            }
            Err(why) => writeln!(o, "  it would leave them: {why}"),
        };
    };
    writeln!(o, "Intel {:?}, {} kHz, {}", d.name, d.s.chip.cdclk(), if d.room > 0 { "two buffers" } else { "one buffer" })?;
    screens(o, &d.s, d.plugged)?;
    if !d.said.is_empty() {
        writeln!(o, "  {}", d.said)?;
    }
    Ok(())
}

fn screens(o: &mut dyn Write, s: &Screens<Regs>, plugged: u16) -> core::fmt::Result {
    for h in s.lit() {
        let (m, port) = (h.mode(), (b'A' + h.port) as char);
        writeln!(o, "  lit: pipe {}, port {port}, {}x{} at {} Hz, {:?} at {} kHz{}", h.pipe, m.size().0, m.size().1, m.hz(), h.link, h.rate, if h.whole { "" } else { "; cannot be lit again" })?;
    }
    for p in s.outputs.iter().flatten() {
        let there = plugged & 1 << p.port != 0;
        writeln!(o, "  output {}:{}{}{}{}", (b'A' + p.port) as char, if p.panel { " panel" } else { "" }, if p.dp { " DP" } else { "" }, if p.hdmi { " HDMI" } else { "" }, if there { ", something is plugged in" } else { "" })?;
    }
    Ok(())
}
