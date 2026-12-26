//! Intel's integrated graphics on the PCI bus (`jinxed::igpu` has what is
//! done with their registers): the screens the firmware lit are taken over,
//! so that they can have other sizes, a pointer of their own, pictures that
//! do not tear, a second screen, and light again after a sleep.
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
use jinxed::igpu::screens::Screens;
use jinxed::igpu::vbt::{self, u32_at, Output, OUTPUTS};
use jinxed::igpu::{family, Chip, Family};
use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{MemRegion, PAGE, USABLE};
use jinxed::virtio_gpu::{self, Monitor};

use crate::pci::Device;
use crate::regs::{until, Regs};
use crate::{fb, gpu, mmio, pci, power, process, sched, serial};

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
}

static mut DISPLAY: Option<Display> = None;

fn display() -> Option<&'static mut Display> {
    // SAFETY: jinxed runs one thing at a time.
    unsafe { (*addr_of_mut!(DISPLAY)).as_mut() }
}

/// Its registers, at their offsets from the start of the BAR.
pub fn regs(d: &Device, frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<Regs> {
    // What is lower draws, which arcane leaves to the CPU.
    Regs::map(d, 0, FIRST, END - FIRST, frames, ram).map(|r| Regs(r.0 - FIRST))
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

/// Late at boot, not in safe mode: takes the screens the firmware lit. An
/// error leaves them as they are. Whether it did.
pub fn start(log: &mut dyn Write) -> bool {
    let Some(d) = pci::devices().find(|d| d.class().0 == 3 && d.vendor_device().0 == 0x8086) else { return false };
    match take(&d) {
        Ok(d) => {
            let _ = writeln!(log, "screen: {:?}, {} lit, {}x{} at most", d.name, d.s.lit().count(), d.s.heads[0].map_or(0, |h| h.native().0), d.s.heads[0].map_or(0, |h| h.native().1));
            // SAFETY: as in `display`.
            unsafe { *addr_of_mut!(DISPLAY) = Some(d) };
            fb::taken();
            true
        }
        Err(why) => {
            let _ = writeln!(log, "screen: left as the firmware set it: {why}");
            false
        }
    }
}

fn take(d: &Device) -> Result<Display, &'static str> {
    let (frames, ram) = (process::frames(), power::ram());
    let id = d.vendor_device().1;
    let name = family(id).ok_or("not a chip that is known")?;
    let bridge = Device::at((0, 0x1F, 0)).vendor_device().1;
    // Rocket Lake also goes with the bridges of before, whose pins are
    // others.
    if name == Family::RocketLake && bridge >> 8 != 0x43 {
        return Err("a bridge that is not known with it");
    }
    let (phys, size, pitch) = fb::plain().ok_or("no framebuffer of its own")?;
    let r = regs(d, frames, ram).ok_or("its registers are not to be reached")?;
    let chip = Chip::new(r, id).ok_or("arcane only sets the brightness of this one")?;
    let (window, wide) = d.memory_bar_sized(2).ok_or("no window to its memory")?;
    let at = phys.checked_sub(window).filter(|at| at % PAGE == 0 && *at < wide).ok_or("the framebuffer is not in its window")?;
    let old = matches!(bridge & 0xFF80, 0xA100 | 0x9D00 | 0xA280);
    let s = Screens::read(chip, size, pitch, at as u32, outputs(d, frames, ram, name, old))?;

    let len = pitch as u64 * size.1 as u64;
    let after = len.next_multiple_of(ALIGN);
    // As much of a second one as the windows, and the memory, have room for.
    let most = wide.min(1 << 32).saturating_sub(at).min(fb::SPAN);
    let room = len.next_multiple_of(PAGE).min(most.saturating_sub(after + ALIGN)) / PAGE * PAGE;
    let room = if room >= 1024 * 768 * 4 && room / PAGE < frames.free_count() / 4 { room } else { 0 };
    if after + ALIGN > most {
        return Err("no room for a pointer in its window");
    }
    let pages = (after + ALIGN + room) / PAGE;
    let table = Regs::map(d, 0, TABLE + at / PAGE * 8, pages * 8, frames, ram).ok_or("its table of pages is not to be reached")?;
    let entry = |i: u64| table.r32(8 * i) as u64 | (table.r32(8 * i + 4) as u64) << 32;
    let first = entry(0);
    if first & PRESENT == 0 || (0..len.div_ceil(PAGE)).any(|i| entry(i) != first + i * PAGE) {
        return Err("the framebuffer is in pieces");
    }
    let own = frames.alloc_contiguous((POINTER_BYTES + room) / PAGE).ok_or("not enough memory")?;
    // What fails from here on keeps the frames: the engine may read them.
    // SAFETY: frames just taken; what the caches hold of them is written
    // out, for the window goes past them.
    unsafe {
        core::ptr::write_bytes(own as *mut u8, 0, (POINTER_BYTES + room) as usize);
        core::arch::asm!("wbinvd", options(nostack));
    }
    if !fb::window(frames, after + ALIGN + room) {
        return Err("no room for its window");
    }
    let mut d = Display {
        name,
        table,
        at: at as u32,
        len,
        entry: first,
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
        s,
    };
    d.enter();
    d.draw_pointer()?;

    // The firmware's picture, by arcane's rules. It must be there a moment
    // later, else it goes back.
    let was = d.s.heads.map(|h| h.map(|h| (h.pipe, chip.plane(h.pipe))));
    d.s.show(size, pitch, d.at, d.pointer_at());
    let runs = until(200_000, || d.s.flipped()) && d.s.lit().all(|h| chip.next_picture(h.pipe));
    if !runs {
        was.iter().flatten().for_each(|(pipe, regs)| chip.replace(*pipe, regs));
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
    Ok(d)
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
    let Some(d) = display() else { return Ok(()) };
    writeln!(o, "Intel {:?}, {} kHz, {}", d.name, d.s.chip.cdclk(), if d.room > 0 { "two buffers" } else { "one buffer" })?;
    for h in d.s.lit() {
        let (m, port) = (h.mode(), (b'A' + h.port) as char);
        writeln!(o, "  lit: pipe {}, port {port}, {}x{} at {} Hz, {:?} at {} kHz{}", h.pipe, m.size().0, m.size().1, m.hz(), h.link, h.rate, if h.whole { "" } else { "; cannot be lit again" })?;
    }
    for p in d.s.outputs.iter().flatten() {
        let there = d.plugged & 1 << p.port != 0;
        writeln!(o, "  output {}:{}{}{}{}", (b'A' + p.port) as char, if p.panel { " panel" } else { "" }, if p.dp { " DP" } else { "" }, if p.hdmi { " HDMI" } else { "" }, if there { ", something is plugged in" } else { "" })?;
    }
    if !d.said.is_empty() {
        writeln!(o, "  {}", d.said)?;
    }
    Ok(())
}
