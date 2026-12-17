//! USB through an xHCI controller: keyboards and mice in the boot protocol,
//! on the root ports (no hubs yet). The controller is set up at boot; then
//! the timer reads its event ring every tick (no interrupts) and the reports
//! become PS/2 scancodes and mouse packets in the usual queues
//! (`kiro::usb::hid`), so jyu, jsh and the desktop need no change.

use core::ptr::{addr_of_mut, read_volatile, write_volatile};

use kiro::memory::frames::FrameAllocator;
use kiro::memory::{device_memory_ok, MemRegion, PAGE};
use kiro::usb::{self, hid};
use kiro::usb::ring::{self, Events, Ring, Trb};

use crate::arch::{irq, outb};
use crate::{mmio, pci, sched};

const MAX_DEVICES: usize = 8;
/// Key repeat, as a PS/2 keyboard does it.
const REPEAT_AFTER: u64 = 500;
const REPEAT_EVERY: u64 = 33;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Keyboard,
    Mouse,
}

struct Device {
    kind: Kind,
    slot: u32,
    /// Device context index of the interrupt IN endpoint.
    dci: u32,
    ring: Ring,
    buf: u64,
    len: u32,
    prev: [u8; 8],
    /// The key held down, and when it next repeats.
    held: Option<(u8, u64)>,
    in_flight: usb::InFlight,
}

struct Xhci {
    op: u64,
    db: u64,
    ir: u64,
    ctx: u64,
    commands: Ring,
    events: Events,
    dcbaa: u64,
    devices: [Option<Device>; MAX_DEVICES],
}

static mut XHCI: Option<Xhci> = None;

fn rd(a: u64) -> u32 {
    unsafe { read_volatile(a as *const u32) }
}

fn wr(a: u64, v: u32) {
    unsafe { write_volatile(a as *mut u32, v) }
}

fn wr64(a: u64, v: u64) {
    wr(a, v as u32);
    wr(a + 4, (v >> 32) as u32);
}

/// About `ms` milliseconds, without the timer (interrupts are off at boot).
fn delay(ms: u32) {
    for _ in 0..ms * 1000 {
        unsafe { outb(0x80, 0) };
    }
}

/// Waits until `f` holds, for up to about `ms`.
fn until(ms: u32, mut f: impl FnMut() -> bool) -> bool {
    for _ in 0..ms * 10 {
        if f() {
            return true;
        }
        for _ in 0..100 {
            unsafe { outb(0x80, 0) };
        }
    }
    f()
}

fn page(frames: &mut FrameAllocator) -> Option<u64> {
    let p = frames.alloc()?;
    unsafe { core::ptr::write_bytes(p as *mut u8, 0, PAGE as usize) };
    Some(p)
}

/// What was found, for the boot log.
pub struct Found {
    pub ports: u32,
    pub keyboards: u32,
    pub mice: u32,
}

/// Finds the first xHCI controller, sets it up and the keyboards and mice
/// on its ports. None if there is none or it does not answer.
pub fn init(frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<Found> {
    let dev = pci::devices().find(|d| d.class() == (0x0C, 0x03, 0x30))?;
    let (phys, size) = dev.memory_bar_sized(0)?;
    // The registers kiro uses are in the first 64 KiB; a BAR that is not
    // a page at least, or that says it is over RAM, is not believed.
    if size < PAGE || !device_memory_ok(ram, phys, size, crate::arch::phys_bits()) {
        return None;
    }
    let mapped = size.min(0x10000);
    dev.enable_memory_and_dma();
    let cap = mmio::map(frames, phys, mapped)?;
    let caplen = rd(cap) & 0xFF;
    let hcs1 = rd(cap + 4);
    let hcs2 = rd(cap + 8);
    let hcc1 = rd(cap + 0x10);
    let ports = hcs1 >> 24;
    let slots = (hcs1 & 0xFF).min(MAX_DEVICES as u32 * 2);
    let scratch = (hcs2 >> 27) | ((hcs2 >> 21) & 0x1F) << 5;
    let caps = usb::Caps {
        caplen,
        doorbells: (rd(cap + 0x14) & !3) as u64,
        runtime: (rd(cap + 0x18) & !0x1F) as u64,
        slots,
        ports,
        scratchpad: scratch,
    };
    if !usb::caps_fit(caps, mapped) {
        return None;
    }
    let op = cap + caplen as u64;
    let db = cap + caps.doorbells;
    let ir = cap + caps.runtime + 0x20;
    let ctx = if hcc1 & 4 != 0 { 64 } else { 32 };

    // Take the controller from the firmware, if it says it has it.
    let mut ext = ((hcc1 >> 16) << 2) as u64;
    while ext != 0 && ext + 8 <= mapped {
        let v = rd(cap + ext);
        if v & 0xFF == 1 {
            wr(cap + ext, v | 1 << 24);
            until(1000, || rd(cap + ext) & 1 << 16 == 0);
            wr(cap + ext + 4, 0xE000_0000);
        }
        let next = (v >> 8) & 0xFF;
        if next == 0 {
            break;
        }
        ext += (next << 2) as u64;
    }

    // Stop, reset.
    wr(op, rd(op) & !1);
    if !until(100, || rd(op + 4) & 1 != 0) {
        return None;
    }
    wr(op, 2);
    if !until(1000, || rd(op) & 2 == 0 && rd(op + 4) & 1 << 11 == 0) {
        return None;
    }
    wr(op + 0x38, slots);

    // Device context array, with the scratchpad the controller wants.
    let dcbaa = page(frames)?;
    if scratch > 0 {
        let array = page(frames)?;
        for i in 0..scratch as u64 {
            unsafe { write_volatile((array + 8 * i) as *mut u64, page(frames)?) };
        }
        unsafe { write_volatile(dcbaa as *mut u64, array) };
    }
    wr64(op + 0x30, dcbaa);

    let cmd = page(frames)?;
    let commands = unsafe { Ring::new(cmd as *mut Trb, cmd) };
    wr64(op + 0x18, cmd | 1);

    let ev = page(frames)?;
    let erst = page(frames)?;
    unsafe {
        write_volatile(erst as *mut u64, ev);
        write_volatile((erst + 8) as *mut u32, ring::LEN as u32);
    }
    let events = unsafe { Events::new(ev as *const Trb, ev) };
    wr(ir + 8, 1);
    wr64(ir + 0x18, events.dequeue());
    wr64(ir + 0x10, erst);
    wr(ir, 0); // no interrupts: the timer reads the ring

    wr(op, rd(op) | 1);
    if !until(100, || rd(op + 4) & 1 == 0) {
        return None;
    }
    delay(50);

    let mut x = Xhci { op, db, ir, ctx, commands, events, dcbaa, devices: [const { None }; MAX_DEVICES] };
    let mut found = Found { ports, keyboards: 0, mice: 0 };
    for port in 1..=ports {
        if let Some(kind) = x.attach(frames, port) {
            match kind {
                Kind::Keyboard => found.keyboards += 1,
                Kind::Mouse => found.mice += 1,
            }
        }
    }
    for d in x.devices.iter_mut().flatten() {
        queue_report(&x.db, d);
    }
    unsafe { *addr_of_mut!(XHCI) = Some(x) };
    Some(found)
}

fn queue_report(db: &u64, d: &mut Device) {
    let at = d.ring.push(Trb::new(ring::TYPE_NORMAL, d.buf, d.len, 1 << 5 | 1 << 2));
    d.in_flight.queued(at);
    wr(db + 4 * d.slot as u64, d.dci);
}

/// A setup packet: request type, request, value, index, length.
fn setup(kind: u8, request: u8, value: u16, index: u16, len: u16) -> u64 {
    kind as u64 | (request as u64) << 8 | (value as u64) << 16 | (index as u64) << 32 | (len as u64) << 48
}

impl Xhci {
    fn port(&self, n: u32) -> u64 {
        self.op + 0x400 + 0x10 * (n as u64 - 1)
    }

    /// The next event that `want` accepts; others are dropped.
    fn wait(&mut self, mut want: impl FnMut(&Trb) -> bool) -> Option<Trb> {
        let mut got = None;
        until(500, || {
            while let Some(t) = self.events.next() {
                if want(&t) {
                    got = Some(t);
                    break;
                }
            }
            got.is_some()
        });
        wr64(self.ir + 0x18, self.events.dequeue());
        got
    }

    fn command(&mut self, trb: Trb) -> Option<Trb> {
        let at = self.commands.push(trb);
        wr(self.db, 0);
        let t = self.wait(|t| t.kind() == ring::TYPE_COMMAND_DONE && t.param == at)?;
        (t.code() == 1).then_some(t)
    }

    /// A control transfer on endpoint 0 of `slot`; `data` (address,
    /// length) is read from the device for requests with bit 7 set.
    fn control(&mut self, ep0: &mut Ring, slot: u32, packet: u64, data: Option<(u64, u16)>) -> bool {
        let into = packet & 0x80 != 0;
        let trt = match data {
            None => 0,
            Some(_) if into => 3,
            Some(_) => 2,
        };
        ep0.push(Trb::new(ring::TYPE_SETUP, packet, 8, 1 << 6 | trt << 16));
        if let Some((buf, len)) = data {
            ep0.push(Trb::new(ring::TYPE_DATA, buf, len as u32, (into as u32) << 16));
        }
        let status_in = data.is_none() || !into;
        let at = ep0.push(Trb::new(ring::TYPE_STATUS, 0, 0, 1 << 5 | (status_in as u32) << 16));
        wr(self.db + 4 * slot as u64, 1);
        self.wait(|t| t.kind() == ring::TYPE_TRANSFER_EVENT && t.param == at)
            .is_some_and(|t| t.code() == 1 || t.code() == 13)
    }

    /// Resets port `n` if something is plugged in, addresses it, and keeps
    /// it if it is a boot keyboard or mouse.
    fn attach(&mut self, frames: &mut FrameAllocator, n: u32) -> Option<Kind> {
        let p = self.port(n);
        if rd(p) & 1 == 0 {
            return None;
        }
        // USB 2 ports need a reset to enable the device; USB 3 ones come
        // up enabled.
        if rd(p) & 2 == 0 {
            wr(p, 1 << 9 | 1 << 4);
            if !until(200, || rd(p) & 1 << 21 != 0) {
                return None;
            }
            wr(p, 1 << 9 | 1 << 21);
            delay(20);
            if rd(p) & 2 == 0 {
                return None;
            }
        }
        let speed = (rd(p) >> 10) & 0xF;
        let slot = self.command(Trb::new(ring::TYPE_ENABLE_SLOT, 0, 0, 0))?.slot();
        if slot == 0 || slot as usize > MAX_DEVICES * 2 {
            return None;
        }

        let out = page(frames)?;
        unsafe { write_volatile((self.dcbaa + 8 * slot as u64) as *mut u64, out) };
        let input = page(frames)?;
        let ep0_mem = page(frames)?;
        let mut ep0 = unsafe { Ring::new(ep0_mem as *mut Trb, ep0_mem) };
        let c = self.ctx;
        let mps0: u32 = match speed {
            4.. => 512,
            3 => 64,
            _ => 8,
        };
        unsafe {
            let w = |at: u64, v: u32| write_volatile((input + at) as *mut u32, v);
            w(4, 0b11); // add the slot and endpoint 0
            w(c, speed << 20 | 1 << 27);
            w(c + 4, n << 16);
            let ep = 2 * c;
            w(ep + 4, 3 << 1 | 4 << 3 | mps0 << 16);
            w(ep + 8, ep0.phys() as u32 | 1);
            w(ep + 12, (ep0.phys() >> 32) as u32);
            w(ep + 16, 8);
        }
        self.command(Trb::new(ring::TYPE_ADDRESS_DEVICE, input, 0, slot << 24))?;
        delay(10);

        // The configuration descriptor, with its interfaces and endpoints.
        let buf = page(frames)?;
        if !self.control(&mut ep0, slot, setup(0x80, 6, 0x0200, 0, 255), Some((buf, 255))) {
            return None;
        }
        let desc = unsafe { core::slice::from_raw_parts(buf as *const u8, 255) };
        let total = (desc[2] as usize | (desc[3] as usize) << 8).min(255);
        let config = desc[5];
        let (mut kind, mut iface, mut ep) = (None, 0u8, None);
        let mut at = 0;
        while at + 2 <= total {
            let len = desc[at] as usize;
            if len < 2 || at + len > total {
                break;
            }
            match desc[at + 1] {
                4 if len >= 9 && kind.is_none() && desc[at + 5] == 3 && desc[at + 6] == 1 => {
                    kind = match desc[at + 7] {
                        1 => Some(Kind::Keyboard),
                        2 => Some(Kind::Mouse),
                        _ => None,
                    };
                    iface = desc[at + 2];
                }
                5 if len >= 7 && kind.is_some() && ep.is_none() && desc[at + 2] & 0x80 != 0 && desc[at + 3] & 3 == 3 => {
                    let mps = (desc[at + 4] as u32 | (desc[at + 5] as u32) << 8) & 0x7FF;
                    ep = Some((desc[at + 2] & 0xF, mps, desc[at + 6]));
                }
                _ => {}
            }
            at += len;
        }
        let kind = kind?;
        let (num, mps, interval) = ep?;
        if !self.control(&mut ep0, slot, setup(0, 9, config as u16, 0, 0), None) {
            return None;
        }
        // Boot protocol, and reports only when something changes.
        self.control(&mut ep0, slot, setup(0x21, 0x0B, 0, iface as u16, 0), None);
        self.control(&mut ep0, slot, setup(0x21, 0x0A, 0, iface as u16, 0), None);

        let dci = num as u32 * 2 + 1;
        let ring_mem = page(frames)?;
        let ring = unsafe { Ring::new(ring_mem as *mut Trb, ring_mem) };
        // xHCI intervals are 2^n x 125 us; full and low speed give frames.
        let xi = match speed {
            3.. => (interval.clamp(1, 16) - 1) as u32,
            _ => (31 - ((interval.max(1) as u32) * 8).leading_zeros()).clamp(3, 10),
        };
        unsafe {
            core::ptr::write_bytes(input as *mut u8, 0, PAGE as usize);
            let w = |at: u64, v: u32| write_volatile((input + at) as *mut u32, v);
            w(4, 1 | 1 << dci);
            w(c, speed << 20 | dci << 27);
            w(c + 4, n << 16);
            let e = c * (dci as u64 + 1);
            w(e, xi << 16);
            w(e + 4, 3 << 1 | 7 << 3 | mps << 16);
            w(e + 8, ring.phys() as u32 | 1);
            w(e + 12, (ring.phys() >> 32) as u32);
            w(e + 16, mps | mps << 16);
        }
        self.command(Trb::new(ring::TYPE_CONFIGURE_ENDPOINT, input, 0, slot << 24))?;
        let len = mps.clamp(3, 64);
        let d = Device { kind, slot, dci, ring, buf, len, prev: [0; 8], held: None, in_flight: usb::InFlight::default() };
        let free = self.devices.iter_mut().find(|d| d.is_none())?;
        *free = Some(d);
        if kind == Kind::Mouse {
            crate::ui::mouse_plugged();
        }
        Some(kind)
    }
}

/// Lets go of every key a keyboard had down: their breaks go to the
/// queue, and nothing repeats.
fn release(d: &mut Device) {
    if d.kind == Kind::Keyboard {
        hid::keys(&d.prev, &[0; 8], &mut irq::push_scancode);
    }
    d.prev = [0; 8];
    d.held = None;
}

/// From the timer, every tick: the reports that came, and key repeats.
pub fn tick(now: u64) {
    let Some(x) = (unsafe { (*addr_of_mut!(XHCI)).as_mut() }) else { return };
    let mut any = false;
    while let Some(t) = x.events.next() {
        if t.kind() == ring::TYPE_PORT_CHANGE {
            // A device came or went: no key stays held down.
            for d in x.devices.iter_mut().flatten() {
                release(d);
            }
            any = true;
            continue;
        }
        if t.kind() != ring::TYPE_TRANSFER_EVENT {
            continue;
        }
        let Some(d) = x.devices.iter_mut().flatten().find(|d| d.slot == t.slot() && d.dci == t.endpoint()) else {
            continue;
        };
        if !d.in_flight.ends(t.param) {
            continue;
        }
        if t.code() != 1 && t.code() != 13 {
            // Stalled, unplugged or broken: let go of the keys.
            release(d);
            any = true;
        } else {
            let got = d.len.saturating_sub(t.status & 0xFF_FFFF) as usize;
            let report = unsafe { core::slice::from_raw_parts(d.buf as *const u8, got.min(8)) };
            match d.kind {
                Kind::Keyboard if got >= 3 => {
                    let mut now_r = [0u8; 8];
                    now_r[..report.len()].copy_from_slice(report);
                    hid::keys(&d.prev, &now_r, &mut irq::push_scancode);
                    d.held = match hid::held(&now_r) {
                        Some(k) if d.held.map(|h| h.0) == Some(k) => d.held,
                        Some(k) => Some((k, now + REPEAT_AFTER)),
                        None => None,
                    };
                    d.prev = now_r;
                    any = true;
                }
                Kind::Mouse if got >= 3 => {
                    let (bytes, n) = hid::mouse(report, crate::arch::ps2mouse::four_bytes());
                    for &b in &bytes[..n] {
                        irq::push_mouse_byte(b);
                    }
                    any = true;
                }
                _ => {}
            }
        }
        queue_report(&x.db, d);
    }
    wr64(x.ir + 0x18, x.events.dequeue());
    for d in x.devices.iter_mut().flatten() {
        if let Some((k, at)) = d.held {
            if now >= at {
                hid::repeat(k, &mut irq::push_scancode);
                d.held = Some((k, now + REPEAT_EVERY));
                any = true;
            }
        }
    }
    if any {
        sched::wake_key();
    }
}
