//! Keyboards, mice and tablets of virtual machines that are not on USB:
//! virtio-input, a virtio 1 device on PCI (what they say is in
//! `jinxed::virtio_input`). The timer reads what came, every tick.

use core::ptr::{addr_of_mut, read_volatile, write_volatile};
use core::sync::atomic::{fence, Ordering};

use jinxed::keyboard;
use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{device_memory_ok, MemRegion, PAGE};
use jinxed::nic::virtq::{self, Layout};
use jinxed::usb::hid::Out;
use jinxed::virtio_input::{bytes, event, lights, Input, EV_ABS, EV_KEY, EV_LED, EV_REL};

use crate::arch::irq;
use crate::usbbus::{page, until, Found};
use crate::{input::What, mmio, pci, sched};

const MAX: usize = 4;
/// Entries of a queue, if it may have as many.
const LEN: u16 = 64;

// The common registers.
const FEATURE_SELECT: u64 = 0x00;
const FEATURES: u64 = 0x04;
const GUEST_SELECT: u64 = 0x08;
const GUEST_FEATURES: u64 = 0x0C;
const STATUS: u64 = 0x14;
const QUEUE_SELECT: u64 = 0x16;
const QUEUE_SIZE: u64 = 0x18;
const QUEUE_ENABLE: u64 = 0x1C;
const QUEUE_NOTIFY: u64 = 0x1E;
const QUEUE_PARTS: u64 = 0x20;

const ACKNOWLEDGE: u8 = 1;
const DRIVER: u8 = 2;
const DRIVER_OK: u8 = 4;
const FEATURES_OK: u8 = 8;

/// A queue: its memory (rings and descriptors), a page of 8-byte buffers,
/// where to say there is something in it, and how far each side is.
#[derive(Clone, Copy)]
struct Queue {
    l: Layout,
    mem: u64,
    bufs: u64,
    bell: u64,
    seen: u16,
    next: u16,
}

#[derive(Clone, Copy)]
struct Device {
    input: Input,
    events: Queue,
    /// Where its lights are told, if it has some.
    status: Option<Queue>,
    lights: u8,
}

static mut DEVICES: [Option<Device>; MAX] = [None; MAX];

fn r8(a: u64) -> u8 {
    unsafe { read_volatile(a as *const u8) }
}

fn w8(a: u64, v: u8) {
    unsafe { write_volatile(a as *mut u8, v) }
}

fn r16(a: u64) -> u16 {
    unsafe { read_volatile(a as *const u16) }
}

fn w16(a: u64, v: u16) {
    unsafe { write_volatile(a as *mut u16, v) }
}

fn r32(a: u64) -> u32 {
    unsafe { read_volatile(a as *const u32) }
}

fn w32(a: u64, v: u32) {
    unsafe { write_volatile(a as *mut u32, v) }
}

/// Finds the devices and starts them; how many there are of each kind.
pub fn init(frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<Found> {
    let mut found = Found::default();
    // SAFETY: at boot, before the timer, or after a sleep, without it.
    let places = unsafe { &mut *addr_of_mut!(DEVICES) };
    *places = [None; MAX];
    let all = pci::devices().filter(|d| d.vendor_device() == (0x1AF4, 0x1052));
    for d in all.filter_map(|d| start(frames, ram, &d)).zip(places.iter_mut()).map(|((d, what), place)| {
        *place = Some(d);
        what
    }) {
        found.input(d);
    }
    (found.keyboards + found.mice > 0).then_some(found)
}

/// Where `len` bytes of its registers of kind `kind` are, and the word after
/// that capability (PCI configuration, virtio 4.1.4).
fn part(frames: &mut FrameAllocator, ram: &[MemRegion], dev: &pci::Device, kind: u8, len: u64) -> Option<(u64, u32)> {
    let mut at = dev.read(0x34) as u8 & 0xFC;
    // As many as the configuration can hold: a list that goes round ends.
    for _ in 0..48 {
        if at < 0x40 {
            return None;
        }
        let head = dev.read(at);
        if head as u8 == 9 && (head >> 24) as u8 == kind && at <= 0xEC {
            let bar = dev.read(at + 4) as u8;
            let (offset, size) = (dev.read(at + 8) as u64, dev.read(at + 12) as u64);
            let (base, whole) = (bar < 6).then(|| dev.memory_bar_sized(bar))??;
            if size < len || offset + size > whole || !device_memory_ok(ram, base, whole, crate::arch::phys_bits()) {
                return None;
            }
            return Some((mmio::map(frames, base + offset, size.min(PAGE))?, dev.read(at + 16)));
        }
        at = (head >> 8) as u8 & 0xFC;
    }
    None
}

fn start(frames: &mut FrameAllocator, ram: &[MemRegion], dev: &pci::Device) -> Option<(Device, What)> {
    dev.enable_memory_and_dma();
    let (common, _) = part(frames, ram, dev, 1, 0x38)?;
    let (bells, step) = part(frames, ram, dev, 2, 4)?;
    let (config, _) = part(frames, ram, dev, 4, 0x88)?;
    w8(common + STATUS, 0);
    if !until(100, || r8(common + STATUS) == 0) {
        return None;
    }
    let mut said = 0;
    let mut say = |bit: u8| {
        said |= bit;
        w8(common + STATUS, said);
    };
    say(ACKNOWLEDGE);
    say(DRIVER);
    // Virtio 1, and nothing else.
    w32(common + FEATURE_SELECT, 1);
    if r32(common + FEATURES) & 1 == 0 {
        return None;
    }
    for (select, bits) in [(0, 0), (1, 1)] {
        w32(common + GUEST_SELECT, select);
        w32(common + GUEST_FEATURES, bits);
    }
    say(FEATURES_OK);
    if r8(common + STATUS) & FEATURES_OK == 0 {
        return None;
    }

    // What it has: the size of a set of bits, 0 if it has none of that kind.
    let ask = |what: u8, of: u16| {
        w8(config, what);
        w8(config + 1, of as u8);
        r8(config + 2) as u64
    };
    let has = |kind: u16, code: u64| ask(0x11, kind) > code / 8 && r8(config + 8 + code / 8) & 1 << (code % 8) != 0;
    // Enter; X, moved or where it is.
    let keys = has(EV_KEY, 28);
    let place = has(EV_ABS, 0) && has(EV_ABS, 1);
    let what = What { keys, pointer: place || has(EV_REL, 0), pad: false, touchpad: false };
    if !what.keys && !what.pointer {
        return None;
    }
    let mut input = Input::EMPTY;
    for (axis, range) in input.range.iter_mut().enumerate().filter(|_| place) {
        if ask(0x12, axis as u16) >= 8 {
            *range = (r32(config + 8) as i32, r32(config + 12) as i32);
        }
    }
    let mut queue = |n: u16| {
        w16(common + QUEUE_SELECT, n);
        let l = Layout::new(r16(common + QUEUE_SIZE).min(LEN)).filter(|l| l.size >= 4)?;
        w16(common + QUEUE_SIZE, l.size);
        let mem = frames.alloc_contiguous(l.bytes.div_ceil(PAGE))?;
        // SAFETY: frames just taken.
        unsafe { core::ptr::write_bytes(mem as *mut u8, 0, l.bytes as usize) };
        let bufs = page(frames)?;
        for (i, at) in [mem, mem + l.avail, mem + l.used].into_iter().enumerate() {
            w32(common + QUEUE_PARTS + 8 * i as u64, at as u32);
            w32(common + QUEUE_PARTS + 8 * i as u64 + 4, (at >> 32) as u32);
        }
        let bell = r16(common + QUEUE_NOTIFY) as u64 * step as u64;
        w16(common + QUEUE_ENABLE, 1);
        // Its page of bells is mapped, no more.
        (bell + 2 <= PAGE).then_some(Queue { l, mem, bufs, bell: bells + bell, seen: 0, next: 0 })
    };
    let mut events = queue(0)?;
    let status = if keys && has(EV_LED, 1) { queue(1) } else { None };
    say(DRIVER_OK);
    for i in 0..events.l.size {
        events.offer(i, virtq::WRITE);
    }
    w16(events.bell, 0);
    Some((Device { input, events, status, lights: 0 }, what))
}

impl Queue {
    fn buf(&self, i: u16) -> u64 {
        self.bufs + 8 * (i % self.l.size) as u64
    }

    /// Hands buffer `i` to the device.
    fn offer(&mut self, i: u16, flags: u16) {
        let d = self.mem + self.l.desc(i);
        w32(d, self.buf(i) as u32);
        w32(d + 4, (self.buf(i) >> 32) as u32);
        w32(d + 8, 8);
        w32(d + 12, flags as u32);
        w16(self.mem + self.l.avail_entry(self.next), i);
        self.next = self.next.wrapping_add(1);
        fence(Ordering::SeqCst);
        w16(self.mem + self.l.avail_idx(), self.next);
    }

    /// How many buffers the device is done with.
    fn done(&self) -> u16 {
        let n = virtq::new_used(self.seen, r16(self.mem + self.l.used_idx()), self.l.size);
        fence(Ordering::Acquire);
        n
    }
}

/// From the timer, every tick.
pub fn tick() {
    let mut any = false;
    // SAFETY: one CPU, and the timer does not interrupt kernel code.
    for d in unsafe { (*addr_of_mut!(DEVICES)).iter_mut() }.flatten() {
        let q = &mut d.events;
        let done = q.done();
        for _ in 0..done {
            let i = r32(q.mem + q.l.used_entry(q.seen));
            q.seen = q.seen.wrapping_add(1);
            // One jinxed did not hand out is not given back.
            if i >= q.l.size as u32 {
                continue;
            }
            // SAFETY: its own buffer.
            let b = unsafe { read_volatile(q.buf(i as u16) as *const [u8; 8]) };
            d.input.feed(event(&b), &mut |o| match o {
                Out::Key(b) => irq::push_scancode(b),
                Out::Pointer(p) => irq::push_packet(p),
            });
            q.offer(i as u16, virtq::WRITE);
        }
        if done > 0 {
            w16(q.bell, 0);
            any = true;
        }
        let on = keyboard::lights();
        // Told once it is done with what it was told before.
        if let Some(q) = d.status.as_mut().filter(|q| on != d.lights && r16(q.mem + q.l.used_idx()) == q.next) {
            for (i, e) in lights(on).into_iter().enumerate() {
                // SAFETY: its own buffer.
                unsafe { write_volatile(q.buf(i as u16) as *mut [u8; 8], bytes(e)) };
                q.offer(i as u16, 0);
            }
            w16(q.bell, 1);
            d.lights = on;
        }
    }
    if any {
        sched::wake_key();
    }
}
