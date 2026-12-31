//! The driver of virtio-gpu, the display adapter of virtual machines
//! (`jinxed::virtio_gpu` has its commands). The screen is the back buffer
//! itself: the device copies what changed out of it, so nothing here copies
//! pixels. The pointer is the device's own.
//!
//! Its interrupts are not used: what it is done with is looked at whenever
//! something is asked of it, and by the desktop's `poll`. Nothing waits for
//! what is drawn; what a new screen needs is waited for, `WAIT_US` at most.
//! A device that does not answer in that time is left alone from then on,
//! and the memory it was given is never given to anyone else.
//!
//! With virgl the device also draws for programs with the host's GPU
//! (`lx::drm` has what they ask); their commands go the same way, in order
//! with the screen's.

use core::ptr::addr_of_mut;
use core::sync::atomic::{fence, Ordering};

use jinxed::desktop::draw;
use jinxed::gfx::{Canvas, Rect};
use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{MemRegion, PAGE};
use jinxed::nic::virtq::{self, Layout, NEXT, WRITE};
use jinxed::storage::virtio::{modern, ACCESS_PLATFORM, ACKNOWLEDGE, COMMON_LEN, DRIVER, DRIVER_OK, FEATURES_OK, VERSION_1};
use jinxed::virtio_gpu::{self as wire, Capset, Monitor, Refused, Request, Ring, CURSOR, REQUEST};

use crate::regs::{until, wait, Regs};
use crate::pci;

/// How long an answer that is waited for may take, in µs.
const WAIT_US: u32 = 3_000_000;
/// How long the programs' drawing may hold up a command that is waited for.
const BUSY_US: u32 = 1_000_000;
/// How often the host is asked if its window has another size.
const LOOK_MS: u64 = 250;

// The common registers.
const FEATURE_SELECT: u64 = 0x00;
const FEATURES: u64 = 0x04;
const GUEST_SELECT: u64 = 0x08;
const GUEST_FEATURES: u64 = 0x0C;
pub const STATUS: u64 = 0x14;
const QUEUE_SELECT: u64 = 0x16;
const QUEUE_SIZE: u64 = 0x18;
const QUEUE_ENABLE: u64 = 0x1C;
const QUEUE_NOTIFY: u64 = 0x1E;
const QUEUE_PARTS: u64 = 0x20;
// The device's own.
const EVENTS: u64 = 0;
const EVENTS_CLEAR: u64 = 4;
pub const READY: u8 = ACKNOWLEDGE | DRIVER | FEATURES_OK;
/// In `EVENTS`: another size, or another monitor.
const EVENT_DISPLAY: u32 = 1;

/// Commands on their way, at most; each has three descriptors.
const SLOTS: usize = 64;
/// Of those, how many programs leave for the screen.
const KEPT: usize = 8;
/// What follows the programs' commands, on its way, at most.
const RING_3D: u64 = 1 << 20;
/// A slot's page part: the command, then its answer's header.
const SLOT: u64 = 128;
const ANSWER: u64 = REQUEST as u64;

/// The resources' numbers: a screen and the next one, the pointer's
/// picture.
const SCREENS: [u32; 2] = [1, 2];
const POINTER: u32 = 3;

pub struct Queue {
    pub l: Layout,
    mem: Regs,
    bell: Regs,
    which: u16,
    /// How far each side is.
    next: u16,
    seen: u16,
}

#[derive(Clone, Copy)]
struct Slot {
    busy: bool,
    /// Where what follows it starts in the ring.
    from: Option<u64>,
    /// The number of a program's command; 0: jinxed's own.
    ticket: u64,
}

/// What the host's GPU can do, for programs: the set's number, and as the
/// host told it.
#[derive(Clone, Copy)]
struct Caps {
    set: Capset,
    page: Regs,
}

struct Gpu {
    common: Regs,
    config: Regs,
    control: Queue,
    cursors: Queue,
    slots: [Slot; SLOTS],
    /// As many of them as the queue has room for.
    n: usize,
    page: Regs,
    /// The commands of the pointer, one for each entry of its queue.
    cursor_page: Regs,
    /// Its picture.
    cursor: Option<Regs>,
    /// The long answers, one at a time.
    long: Regs,
    /// What follows the commands.
    ring: Ring,
    data: Regs,
    features: u64,
    /// None: it does not draw for programs.
    caps: [Option<Caps>; 2],
    /// Programs' commands so far.
    tickets: u64,
    /// Where it is on the PCI bus.
    slot: (u8, u8, u8),
    /// It did not answer, or not as it should.
    dead: bool,
    /// What did not go to the screen yet, and its resource (0: none) and
    /// size.
    behind: Rect,
    screen: u32,
    width: usize,
    height: usize,
    /// Whether the screen should show nothing, and whether the device was
    /// last told to show the picture.
    dark: bool,
    lit: bool,
    /// The pointer: where it should be (None: hidden), and as last told.
    pointer: Option<(i32, i32)>,
    told: Option<(i32, i32)>,
    /// The size the host last said it wants.
    wants: (u32, u32),
    monitor: Monitor,
    look: u64,
}

/// The pointer's picture, `CURSOR` wide and high, for a device that draws it.
pub fn draw_pointer(px: &mut [u32]) {
    // Drawn on a colour it does not have, which is where one sees through.
    const NONE: u32 = 0x123456;
    px.fill(NONE);
    draw::pointer(&mut Canvas::new(px, CURSOR, CURSOR), 0, 0);
    px.iter_mut().for_each(|p| *p = if *p == NONE { 0 } else { *p | 0xFF00_0000 });
}

static mut GPU: Option<Gpu> = None;

fn gpu() -> Option<&'static mut Gpu> {
    // SAFETY: jinxed code is never interrupted by another task, and no one
    // keeps it across a switch.
    unsafe { (*addr_of_mut!(GPU)).as_mut().filter(|g| !g.dead) }
}

impl Queue {
    /// `bells`: where the device is told of its queues, the step from one to
    /// the next, and the bytes there are.
    pub fn new(common: Regs, bells: (Regs, u64, u64), which: u16, most: u16, frames: &mut FrameAllocator) -> Option<Queue> {
        common.w16(QUEUE_SELECT, which);
        let l = Layout::new(common.r16(QUEUE_SIZE).min(most)).filter(|l| l.size >= 16)?;
        common.w16(QUEUE_SIZE, l.size);
        let mem = Regs::frames(frames, l.bytes.div_ceil(PAGE))?;
        let bell = common.r16(QUEUE_NOTIFY) as u64 * bells.1;
        let q = (bell + 2 <= bells.2).then_some(Queue { l, mem, bell: Regs(bells.0 .0 + bell), which, next: 0, seen: 0 })?;
        q.enable(common);
        Some(q)
    }

    /// The device uses it from now on; it is the one selected.
    fn enable(&self, common: Regs) {
        let (l, mem) = (&self.l, self.mem);
        for (i, at) in [0, l.avail, l.used].into_iter().enumerate() {
            let at = mem.0 + at;
            common.put(QUEUE_PARTS + 8 * i as u64, &[at as u32, (at >> 32) as u32]);
        }
        // No interrupts.
        mem.w16(l.avail, 1);
        common.w16(QUEUE_ENABLE, 1);
    }

    /// The same one, empty, on a device that was started again. False if it
    /// does not take it.
    fn again(&mut self, common: Regs) -> bool {
        common.w16(QUEUE_SELECT, self.which);
        if common.r16(QUEUE_SIZE) < self.l.size {
            return false;
        }
        common.w16(QUEUE_SIZE, self.l.size);
        self.mem.zero(0, self.l.bytes);
        (self.next, self.seen) = (0, 0);
        self.enable(common);
        true
    }

    pub fn describe(&self, i: u16, at: u64, len: u32, flags: u16) {
        self.mem.put(self.l.desc(i), &[at as u32, (at >> 32) as u32, len, flags as u32 | (i as u32 + 1) << 16]);
    }

    /// The chain starting at descriptor `i` is the device's.
    pub fn offer(&mut self, i: u16) {
        self.mem.w16(self.l.avail_entry(self.next), i);
        self.next = self.next.wrapping_add(1);
        fence(Ordering::SeqCst);
        self.mem.w16(self.l.avail_idx(), self.next);
        fence(Ordering::SeqCst);
        self.bell.w16(0, self.which);
    }

    /// The first descriptor of the next chain it is done with, and the bytes
    /// it says it wrote.
    pub fn done(&mut self) -> Option<(u32, u32)> {
        if virtq::new_used(self.seen, self.mem.r16(self.l.used_idx()), self.l.size) == 0 {
            return None;
        }
        fence(Ordering::Acquire);
        let at = self.l.used_entry(self.seen);
        self.seen = self.seen.wrapping_add(1);
        Some((self.mem.r32(at), self.mem.r32(at + 4)))
    }
}

/// Finds the device and starts it: the size the host wants its screen to
/// be.
pub fn init(frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<(u32, u32)> {
    let dev = pci::find(0x1AF4, 0x1050)?;
    let g = start(&dev, frames, ram)?;
    // SAFETY: at boot, before anything else here runs.
    let g = unsafe { (*addr_of_mut!(GPU)).insert(g) };
    g.ask_size();
    g.ask_monitor();
    if !g.make_pointer(frames) {
        // Of no use without; as it was before jinxed.
        g.common.w8(STATUS, 0);
        g.dead = true;
        return None;
    }
    g.start_3d(frames);
    Some(g.wants)
}

fn start(dev: &pci::Device, frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<Gpu> {
    let m = modern(|at| dev.read(at))?;
    dev.enable_memory_and_dma();
    let common = Regs::map(dev, m.common.bar, m.common.at as u64, COMMON_LEN as u64, frames, ram)?;
    let config = Regs::map(dev, m.config.bar, m.config.at as u64, 16.min(m.config.len as u64), frames, ram).filter(|_| m.config.len >= 16)?;
    let bells = m.notify.len.min(PAGE as u32) as u64;
    let bell = Regs::map(dev, m.notify.bar, m.notify.at as u64, bells, frames, ram)?;
    let features = negotiate(common, wire::EDID | wire::VIRGL)?;
    let bells = (bell, m.notify_step as u64, bells);
    let control = Queue::new(common, bells, 0, 256, frames)?;
    let cursors = Queue::new(common, bells, 1, 16, frames)?;
    let n = (control.l.size as usize / 3).min(SLOTS);
    let page = Regs::frames(frames, (n as u64 * SLOT).div_ceil(PAGE))?;
    let (cursor_page, long, data) = (Regs::frames(frames, 1)?, Regs::frames(frames, 1)?, Regs::frames(frames, 1)?);
    common.w8(STATUS, READY | DRIVER_OK);
    Some(Gpu {
        common,
        config,
        control,
        cursors,
        slots: [Slot { busy: false, from: None, ticket: 0 }; SLOTS],
        n,
        page,
        cursor_page,
        cursor: None,
        long,
        ring: Ring { size: PAGE, head: 0 },
        data,
        features,
        caps: [None; 2],
        tickets: 0,
        slot: dev.place(),
        dead: false,
        behind: Rect::EMPTY,
        screen: 0,
        width: 0,
        height: 0,
        dark: false,
        lit: false,
        pointer: None,
        told: None,
        wants: (0, 0),
        monitor: Monitor::default(),
        look: 0,
    })
}

/// Starts the device from nothing: what it can do of `want`. Its queues are
/// next, then `DRIVER_OK`.
pub fn negotiate(common: Regs, want: u64) -> Option<u64> {
    common.w8(STATUS, 0);
    if !until(1_000_000, || common.r8(STATUS) == 0) {
        return None;
    }
    common.w8(STATUS, ACKNOWLEDGE);
    common.w8(STATUS, ACKNOWLEDGE | DRIVER);
    let half = |n: u32| {
        common.w32(FEATURE_SELECT, n);
        common.r32(FEATURES) as u64
    };
    let features = (half(0) | half(1) << 32) & (VERSION_1 | ACCESS_PLATFORM | want);
    for n in 0..2 {
        common.w32(GUEST_SELECT, n);
        common.w32(GUEST_FEATURES, (features >> (32 * n)) as u32);
    }
    common.w8(STATUS, READY);
    (features & VERSION_1 != 0 && common.r8(STATUS) & FEATURES_OK != 0).then_some(features)
}

impl Gpu {
    /// Looks at what the device is done with.
    fn reap(&mut self) {
        // A device that never stops telling must not stop jinxed here.
        for _ in 0..self.control.l.size {
            let Some((i, _)) = self.control.done() else { break };
            // Only the start of a chain that is on its way.
            let slot = (i as usize / 3).min(SLOTS - 1);
            if i % 3 == 0 && self.slots[slot].busy {
                self.slots[slot].busy = false;
            }
        }
        for _ in 0..self.cursors.l.size {
            if self.cursors.done().is_none() {
                break;
            }
        }
    }

    fn free(&self) -> usize {
        self.slots[..self.n].iter().filter(|s| !s.busy).count()
    }

    /// The first place of the ring that is in use.
    fn oldest(&self) -> u64 {
        self.slots.iter().filter(|s| s.busy).filter_map(|s| s.from).min().unwrap_or(self.ring.head)
    }

    /// Asks what the host's GPU can do.
    fn start_3d(&mut self, frames: &mut FrameAllocator) {
        if self.features & wire::VIRGL == 0 {
            return;
        }
        let Some(ring) = Regs::frames(frames, RING_3D / PAGE) else { return };
        // Nothing that was in the small one is on its way: all was waited for.
        (self.data, self.ring) = (ring, Ring { size: RING_3D, head: 0 });
        let mut n = 0;
        // More than two kinds are none a program here can use.
        for i in 0..8 {
            if n == self.caps.len() || self.ask(Request::new(wire::GET_CAPSET_INFO, 0, &[i, 0]), &[], wire::HEADER + 16).is_err() {
                break;
            }
            let set = wire::capset(self.long(wire::HEADER + 16));
            let Some(set) = set.filter(|s| wire::VIRGL_SETS.contains(&s.id) && s.len as usize <= PAGE as usize - wire::HEADER) else { continue };
            let len = wire::HEADER + set.len as usize;
            if self.ask(Request::new(wire::GET_CAPSET, 0, &[set.id, set.version]), &[], len).is_err() {
                continue;
            }
            let Some(page) = Regs::frames(frames, 1) else { break };
            // The page of long answers is this one's; the next have a new one.
            self.caps[n] = Some(Caps { set, page: core::mem::replace(&mut self.long, page) });
            n += 1;
        }
        if n > 0 {
            crate::serial::write_str("virtio-gpu: the host's GPU can draw for programs\n");
        }
    }

    /// Sends a command: `len` bytes that `fill` writes follow it, and its
    /// answer goes to `long` (this many bytes) or is only its header. The
    /// slot it has, or None: no room now.
    fn send(&mut self, r: Request, len: usize, fill: impl FnOnce(&mut [u8]), long: usize) -> Option<usize> {
        self.reap();
        let i = self.slots[..self.n].iter().position(|s| !s.busy)?;
        let from = if len > 0 {
            let oldest = self.oldest();
            Some(self.ring.take(len as u64, oldest)?)
        } else {
            None
        };
        self.slots[i] = Slot { busy: true, from, ticket: 0 };
        let (at, d) = (i as u64 * SLOT, 3 * i as u16);
        self.page.put(at, r.words());
        self.page.w32(at + ANSWER, 0);
        self.control.describe(d, self.page.0 + at, 4 * r.words().len() as u32, NEXT);
        let mut last = d + 1;
        if let Some(from) = from {
            let data = self.data.0 + from % self.ring.size;
            // SAFETY: a part of the ring no command on its way has.
            fill(unsafe { core::slice::from_raw_parts_mut(data as *mut u8, len) });
            self.control.describe(d + 1, data, len as u32, NEXT);
            last += 1;
        }
        if long > 0 {
            self.long.zero(0, long as u64);
            self.control.describe(last, self.long.0, long as u32, WRITE);
        } else {
            self.control.describe(last, self.page.0 + at + ANSWER, wire::HEADER as u32, WRITE);
        }
        self.control.offer(d);
        Some(i)
    }

    /// The same, waiting for the answer.
    fn ask(&mut self, r: Request, data: &[u8], long: usize) -> Result<(), Refused> {
        if self.dead {
            return Err(Refused::Failed);
        }
        // A program's drawing can take the host any time: that is not a
        // device that does not answer.
        if !until(BUSY_US, || {
            self.reap();
            !self.slots.iter().any(|s| s.busy && s.ticket != 0)
        }) {
            return Err(Refused::Failed);
        }
        let mut slot = None;
        let sent = wait(WAIT_US, || {
            slot = slot.or_else(|| self.send(r, data.len(), |b| b.copy_from_slice(data), long));
            self.reap();
            slot.filter(|&i| !self.slots[i].busy)
        });
        let Some(i) = sent else {
            crate::serial::write_str("virtio-gpu: no answer\n");
            self.dead = true;
            return Err(Refused::Failed);
        };
        let answer = if long > 0 { self.long.r32(0) } else { self.page.r32(i as u64 * SLOT + ANSWER) };
        wire::done(answer)
    }

    fn long(&self, n: usize) -> &[u8] {
        // SAFETY: the page of long answers; the device writes there only
        // while `ask` waits.
        unsafe { core::slice::from_raw_parts(self.long.0 as *const u8, n) }
    }

    fn ask_size(&mut self) {
        if self.ask(Request::new(wire::GET_DISPLAY_INFO, 0, &[]), &[], wire::INFO_LEN).is_ok() {
            self.wants = wire::screen_size(self.long(wire::INFO_LEN)).unwrap_or(self.wants);
        }
    }

    fn ask_monitor(&mut self) {
        if self.features & wire::EDID != 0 && self.ask(Request::new(wire::GET_EDID, 0, &[0, 0]), &[], wire::EDID_LEN).is_ok() {
            self.monitor = wire::monitor(self.long(wire::EDID_LEN)).unwrap_or_default();
        }
    }

    /// Resource `id` of `w` x `h`, its pixels at `at`, in a row.
    fn picture(&mut self, id: u32, format: u32, at: u64, w: u32, h: u32) -> Result<(), Refused> {
        self.ask(wire::create_2d(id, format, w, h), &[], 0)?;
        let mut run = [0u8; 16];
        run[..8].copy_from_slice(&at.to_le_bytes());
        run[8..12].copy_from_slice(&(w * h * 4).to_le_bytes());
        self.ask(wire::attach_backing(id, 1), &run, 0).inspect_err(|_| {
            let _ = self.ask(wire::unref(id), &[], 0);
        })
    }

    /// Makes the pointer's picture.
    fn make_pointer(&mut self, frames: &mut FrameAllocator) -> bool {
        const N: usize = CURSOR * CURSOR;
        let Some(mem) = Regs::frames(frames, (N as u64 * 4).div_ceil(PAGE)) else { return false };
        // SAFETY: the frames just taken.
        let px = unsafe { core::slice::from_raw_parts_mut(mem.0 as *mut u32, N) };
        draw_pointer(px);
        self.cursor = Some(mem);
        self.tell_pointer()
    }

    fn tell_pointer(&mut self) -> bool {
        let Some(mem) = self.cursor else { return false };
        let all = Rect::new(0, 0, CURSOR as i32, CURSOR as i32);
        self.picture(POINTER, wire::BGRA, mem.0, CURSOR as u32, CURSOR as u32).is_ok()
            && self.ask(wire::to_host_2d(POINTER, all, CURSOR), &[], 0).is_ok()
    }

    /// Whether the screen is still to be turned on or off.
    fn turning(&self) -> bool {
        self.screen != 0 && self.lit == self.dark
    }

    /// Tells the device what changed on the screen, if there is room.
    fn push(&mut self) {
        self.reap();
        if self.turning() {
            let r = if self.dark { wire::set_scanout(0, Rect::EMPTY) } else { wire::set_scanout(self.screen, Rect::new(0, 0, self.width as i32, self.height as i32)) };
            if self.send(r, 0, |_| {}, 0).is_some() {
                self.lit = !self.dark;
            }
        }
        if !self.behind.is_empty() && self.screen != 0 && self.free() >= 2 {
            let r = core::mem::replace(&mut self.behind, Rect::EMPTY);
            self.send(wire::to_host_2d(self.screen, r, self.width), 0, |_| {}, 0);
            self.send(wire::flush(self.screen, r), 0, |_| {}, 0);
        }
        // One entry of its queue for each command, in turn.
        let q = &mut self.cursors;
        if self.told != self.pointer && q.next.wrapping_sub(q.seen) < q.l.size {
            let moved = self.told.is_some() && self.pointer.is_some();
            let kind = if moved { wire::MOVE_CURSOR } else { wire::UPDATE_CURSOR };
            let r = wire::cursor(kind, if self.pointer.is_some() { POINTER } else { 0 }, self.pointer.or(self.told).unwrap_or((0, 0)));
            let i = q.next % q.l.size;
            let at = self.cursor_page.0 + i as u64 * (PAGE / q.l.size as u64);
            Regs(at).put(0, r.words());
            q.mem.put(q.l.desc(i), &[at as u32, (at >> 32) as u32, 4 * r.words().len() as u32, 0]);
            q.offer(i);
            self.told = self.pointer;
        }
    }
}

/// Makes the picture of a new screen, `w` x `h` pixels at `at`, in a row:
/// its number, for `show` or `forget`.
pub fn screen(at: u64, w: usize, h: usize) -> Result<u32, Refused> {
    let g = gpu().ok_or(Refused::Failed)?;
    let id = if g.screen == SCREENS[0] { SCREENS[1] } else { SCREENS[0] };
    g.picture(id, wire::BGRX, at, w as u32, h as u32).map(|()| id)
}

/// Shows that picture from now on. The one before can be forgotten.
pub fn show(id: u32, w: usize, h: usize) -> Result<(), Refused> {
    let g = gpu().ok_or(Refused::Failed)?;
    g.ask(wire::set_scanout(id, Rect::new(0, 0, w as i32, h as i32)), &[], 0)?;
    (g.screen, g.width, g.height, g.behind) = (id, w, h, Rect::EMPTY);
    g.lit = true;
    Ok(())
}

/// The screen shows nothing, or its picture again.
pub fn blank(on: bool) {
    if let Some(g) = gpu() {
        g.dark = on;
        if on {
            g.pointer = None;
        }
        g.push();
    }
}

/// Before the machine sleeps: the device lets go of the memory.
pub fn stop() {
    if let Some(g) = gpu() {
        g.common.w8(STATUS, 0);
    }
}

/// After it: the device knows nothing any more. The screen's picture (its
/// pixels at `at`) and the pointer's are made again in the same memory;
/// what programs had on the host's GPU is lost (`lx::drm::slept`).
pub fn woken(at: u64) {
    // SAFETY: as in `gpu`.
    let Some(g) = (unsafe { (*addr_of_mut!(GPU)).as_mut() }).filter(|g| !g.dead) else { return };
    pci::Device::at(g.slot).enable_memory_and_dma();
    let back = negotiate(g.common, wire::EDID | wire::VIRGL) == Some(g.features) && g.control.again(g.common) && g.cursors.again(g.common);
    g.slots = [Slot { busy: false, from: None, ticket: 0 }; SLOTS];
    g.told = None;
    if back {
        g.common.w8(STATUS, READY | DRIVER_OK);
    }
    let (id, w, h) = (g.screen, g.width, g.height);
    let shown = back
        && g.tell_pointer()
        && g.picture(id, wire::BGRX, at, w as u32, h as u32).is_ok()
        && show(id, w, h).is_ok();
    if !shown {
        crate::serial::write_str("virtio-gpu: it did not come back\n");
        g.common.w8(STATUS, 0);
        g.dead = true;
    }
}

/// The picture `id` goes. True: the device does not use its memory any
/// more. (False too when programs keep it busy: then the memory is lost.)
pub fn forget(id: u32) -> bool {
    gpu().is_some_and(|g| g.ask(wire::unref(id), &[], 0).is_ok())
}

/// `r` of the screen's picture changed.
pub fn present(r: Rect) {
    if let Some(g) = gpu() {
        g.behind = g.behind.union(r);
        g.push();
    }
}

/// The pointer is at `at` from now on, or hidden.
pub fn pointer(at: Option<(i32, i32)>) {
    if let Some(g) = gpu() {
        g.pointer = at;
        g.push();
    }
}

/// All that was drawn goes out, for the panic screen: nothing runs after.
pub fn finish() {
    until(100_000, || {
        gpu().is_none_or(|g| {
            g.push();
            g.behind.is_empty()
        })
    });
}

/// Something waits for the device to take more commands.
pub fn behind() -> bool {
    gpu().is_some_and(|g| !g.behind.is_empty() || g.turning() || g.told != g.pointer)
}

/// Goes on with what waits. The size the host's window has now, if it
/// changed.
pub fn poll(now: u64) -> Option<(u32, u32)> {
    let g = gpu()?;
    g.push();
    if now < g.look {
        return None;
    }
    g.look = now + LOOK_MS;
    if g.common.r8(STATUS) & 0x40 != 0 {
        crate::serial::write_str("virtio-gpu: it wants to be started again\n");
        g.dead = true;
        return None;
    }
    let events = g.config.r32(EVENTS) & EVENT_DISPLAY;
    // Later, if a program's drawing would hold the question up.
    if events == 0 || g.slots.iter().any(|s| s.busy && s.ticket != 0) {
        return None;
    }
    g.config.w32(EVENTS_CLEAR, events);
    let before = g.wants;
    g.ask_size();
    g.ask_monitor();
    (g.wants != before).then_some(g.wants)
}

/// It answers: what it does not use any more can be given back.
pub fn alive() -> bool {
    gpu().is_some()
}

pub fn monitor() -> Monitor {
    gpu().map(|g| g.monitor).unwrap_or_default()
}

/// Can programs draw with the host's GPU?
pub fn draws() -> bool {
    gpu().is_some_and(|g| g.caps[0].is_some())
}

/// Set `id` of what the host's GPU can do (its version, and what it says).
pub fn caps(id: u32) -> Option<(u32, &'static [u8])> {
    let c = gpu()?.caps.into_iter().flatten().find(|c| c.set.id == id)?;
    // SAFETY: the page is kept for good and not written any more.
    Some((c.set.version, unsafe { core::slice::from_raw_parts((c.page.0 + wire::HEADER as u64) as *const u8, c.set.len as usize) }))
}

/// Would `submit` take `n` commands now, `len` bytes following one of them?
pub fn room(n: usize, len: usize) -> bool {
    gpu().is_some_and(|g| {
        g.reap();
        let mut ring = g.ring;
        g.free() >= KEPT + n && (len == 0 || ring.take(len as u64, g.oldest()).is_some())
    })
}

/// Sends a program's command, `fill` writing the `len` bytes that follow
/// it: its ticket, for `busy`. None: no `room` now, or no device.
pub fn submit(r: Request, len: usize, fill: impl FnOnce(&mut [u8])) -> Option<u64> {
    let g = gpu()?;
    g.reap();
    let ticket = g.tickets + 1;
    let i = g.send(r.fenced(ticket), len, fill, 0)?;
    g.slots[i].ticket = ticket;
    g.tickets = ticket;
    Some(ticket)
}

/// Is the command of this ticket not done yet? (For ever, if the device
/// does not answer any more.)
pub fn busy(ticket: u64) -> bool {
    // SAFETY: as in `gpu`.
    let Some(g) = (unsafe { (*addr_of_mut!(GPU)).as_mut() }) else { return false };
    g.reap();
    g.slots.iter().any(|s| s.busy && s.ticket == ticket)
}

/// Where the device is on the PCI bus.
pub fn slot() -> (u8, u8, u8) {
    gpu().map_or((0, 0, 0), |g| g.slot)
}
