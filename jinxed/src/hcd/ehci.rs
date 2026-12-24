//! EHCI controllers (USB 2): high-speed devices, and through the hubs the
//! slower ones behind them. A slower device in the PC's own ports is left
//! to the controller's companions (UHCI or OHCI).

use jinxed::usb::ehci::{self, HEAD, MAX_TDS, NONE, QUEUE, TD_SIZE};
use jinxed::usb::hub;
use jinxed::usb::pipe::{End, Transfer, EARS, EVERY};

use super::*;

const COMMAND: u64 = 0;
const STATUS: u64 = 4;
const INTERRUPTS: u64 = 8;
const HIGH_ADDRESSES: u64 = 0x10;
const PERIODIC_LIST: u64 = 0x14;
const ASYNC_LIST: u64 = 0x18;
const CONFIGURED: u64 = 0x40;
const PORTS: u64 = 0x44;

const RUN: u32 = 1;
const RESET: u32 = 1 << 1;
/// In the command, that a list is to be read; 10 bits up in the status,
/// that it is.
const PERIODIC: u32 = 1 << 4;
const ASYNC: u32 = 1 << 5;
const HALTED: u32 = 1 << 12;

// A port's bits; its three change bits are cleared by writing 1.
const CONNECTED: u32 = 1;
const CHANGED: u32 = 1 << 1;
const ENABLED: u32 = 1 << 2;
const CHANGES: u32 = 1 << 1 | 1 << 3 | 1 << 5;
const PORT_RESET: u32 = 1 << 8;
const LINES: u32 = 3 << 10;
/// What the lines of a low-speed device say before a reset.
const LOW: u32 = 1 << 10;
const POWER: u32 = 1 << 12;
/// The port is a companion's.
const COMPANION: u32 = 1 << 13;

/// In the queues' page: an element that is never active, the first queue
/// of the ring, those of `Way`, the ears'.
const QUEUES: u64 = 0x80;
const QUEUE_SIZE: u64 = 0x80;
const _: () = assert!((QUEUES + QUEUE_SIZE * (4 + EARS as u64)) <= PAGE);

/// The queues of everything but interrupts: endpoint 0, a disk's data in
/// and out, so that a queue seldom has to be told of another endpoint.
const WAYS: usize = 3;

pub struct Ehci {
    regs: u64,
    ports: u32,
    queues: u64,
    tds: u64,
    total: usize,
    /// The queue of the transfer going on.
    way: usize,
    /// Its first tick with nothing asked.
    idle: bool,
}

impl Ehci {
    pub fn new(frames: &mut FrameAllocator, ram: &[MemRegion], dev: &pci::Device) -> Option<Ehci> {
        let (phys, size) = dev.memory_bar_sized(0)?;
        if size < 0x100 || !device_memory_ok(ram, phys, size, crate::arch::phys_bits()) {
            return None;
        }
        dev.enable_memory_and_dma();
        let mapped = size.min(PAGE);
        let caps = mmio::map(frames, phys, mapped)?;
        let regs = caps + (rd(caps) & 0xFF) as u64;
        let (structure, capable) = (rd(caps + 4), rd(caps + 8));
        let ports = structure & 0xF;
        if ports == 0 || regs - caps + PORTS + 4 * ports as u64 > mapped {
            return None;
        }
        // Taken from the BIOS, if it says it has it: a list in the PCI
        // configuration, of a few entries at most.
        let mut at = (capable >> 8 & 0xFC) as u8;
        for _ in 0..8 {
            if at < 0x40 {
                break;
            }
            let v = dev.read(at);
            if v & 0xFF == 1 {
                if v & 1 << 16 != 0 {
                    dev.write(at, v | 1 << 24);
                    until(1000, || dev.read(at) & 1 << 16 == 0);
                }
                // Its, whatever the BIOS says; and none of its traps.
                dev.write(at, dev.read(at) & !(1 << 16) | 1 << 24);
                dev.write(at + 4, 0xE000_0000);
            }
            at = (v >> 8 & 0xFC) as u8;
        }
        wr(regs + INTERRUPTS, 0);
        wr(regs + COMMAND, rd(regs + COMMAND) & !(RUN | PERIODIC | ASYNC));
        until(20, || rd(regs + STATUS) & HALTED != 0);
        wr(regs + COMMAND, RESET);
        if !until(250, || rd(regs + COMMAND) & RESET == 0) {
            return None;
        }
        let (list, queues, tds) = (page(frames)?, page(frames)?, page(frames)?);
        let e = Ehci { regs, ports, queues, tds, total: 0, way: 0, idle: true };
        // The element that stops: not active, nothing after it.
        for (i, w) in [NONE, NONE, 0].into_iter().enumerate() {
            wr(e.stop() + 4 * i as u64, w);
        }
        for q in 0..=WAYS {
            // A ring; its first queue never has anything to do.
            e.new_queue(q, e.queue((q + 1) % (WAYS + 1)) as u32 | QUEUE, if q == 0 { HEAD } else { 0 }, 1 << 30);
        }
        wr(e.queue(0) + 24, 1 << 6);
        for ear in 0..EARS {
            let next = if ear + EVERY < EARS { e.ear(ear + EVERY) as u32 | QUEUE } else { NONE };
            e.new_queue(1 + WAYS + ear, next, 0, 1 << 30 | 1);
        }
        for f in 0..1024 {
            wr(list + 4 * f as u64, e.ear(f % EVERY) as u32 | QUEUE);
        }
        if capable & 1 != 0 {
            wr(regs + HIGH_ADDRESSES, 0);
        }
        wr(regs + PERIODIC_LIST, list as u32);
        wr(regs + ASYNC_LIST, e.queue(0) as u32);
        wr(regs + COMMAND, RUN | 8 << 16);
        if !until(20, || rd(regs + STATUS) & HALTED == 0) {
            return None;
        }
        // Every port is its own, until a device proves too slow.
        wr(regs + CONFIGURED, 1);
        delay(5);
        if structure & 1 << 4 != 0 {
            for n in 1..=ports {
                wr(e.port_at(n), rd(e.port_at(n)) & !CHANGES | POWER);
            }
        }
        e.set(PERIODIC, true);
        Some(e)
    }

    fn stop(&self) -> u64 {
        self.queues
    }

    fn queue(&self, q: usize) -> u64 {
        self.queues + QUEUES + QUEUE_SIZE * q as u64
    }

    fn ear(&self, ear: usize) -> u64 {
        self.queue(1 + WAYS + ear)
    }

    fn td(&self, i: usize) -> u64 {
        self.tds + (TD_SIZE * i) as u64
    }

    fn ear_td(&self, ear: usize) -> u64 {
        self.td(MAX_TDS + ear)
    }

    fn port_at(&self, n: u32) -> u64 {
        self.regs + PORTS + 4 * (n as u64 - 1)
    }

    fn new_queue(&self, q: usize, next: u32, what: u32, how: u32) {
        for (i, w) in [next, what, how, 0, NONE, NONE, 0].into_iter().enumerate() {
            wr(self.queue(q) + 4 * i as u64, w);
        }
    }

    /// Whether a list is read: asked, and waited for. The controller does
    /// not take a change before the last one is done.
    fn set(&self, list: u32, on: bool) {
        let is = |want: bool| until(5, || (rd(self.regs + STATUS) & list << 10 != 0) == want);
        let now = rd(self.regs + COMMAND);
        if (now & list != 0) != on {
            is(!on);
            wr(self.regs + COMMAND, now ^ list);
            is(on);
        }
    }

    /// Queue `at`, at rest, is for endpoint `(what, how)` now: `list`, which
    /// it is in, stands still if it was for another.
    fn bind(&self, at: u64, (what, how): (u32, u32), list: u32) {
        if (rd(at + 4), rd(at + 8)) != (what, how) {
            self.set(list, false);
            wr(at + 4, what);
            wr(at + 8, how);
            wr(at + 12, 0);
        }
        // Not halted any more, and nothing left of what stopped it.
        for (i, w) in [NONE, NONE, 0].into_iter().enumerate() {
            wr(at + 16 + 4 * i as u64, w);
        }
        self.set(list, true);
    }

    /// Queue `at` forgets what it was doing.
    fn drop_all(&self, at: u64, list: u32) {
        self.set(list, false);
        for (i, w) in [NONE, NONE, 0].into_iter().enumerate() {
            wr(at + 16 + 4 * i as u64, w);
        }
        self.set(list, true);
    }

    /// The controller writes an element, then its queue: that is done with
    /// it once it has no more to do.
    fn settle(&self, at: u64) {
        for _ in 0..50 {
            if rd(at + 24) & 1 << 7 == 0 {
                break;
            }
            delay_us(1);
        }
    }
}

fn put(at: u64, d: ehci::Td) {
    for (i, w) in d.into_iter().enumerate() {
        wr(at + 4 * i as u64, w);
    }
}

impl Controller for Ehci {
    fn name(&self) -> &'static str {
        "EHCI"
    }

    fn ports(&self) -> u32 {
        self.ports
    }

    fn port(&self, n: u32) -> (bool, bool) {
        let v = rd(self.port_at(n));
        (v & CONNECTED != 0 && v != !0, v & CHANGED != 0 && v != !0)
    }

    fn ack(&mut self, n: u32) {
        let p = self.port_at(n);
        wr(p, rd(p) | CHANGES);
    }

    fn reset(&mut self, n: u32) -> Reset {
        let p = self.port_at(n);
        let v = rd(p);
        let keep = |v: u32| v & !CHANGES;
        let slow = |v: u32| wr(p, keep(v) | COMPANION);
        if v & (LINES | ENABLED) == LOW {
            slow(v);
            return Reset::Handed;
        }
        wr(p, keep(v) & !ENABLED | PORT_RESET);
        delay(50);
        wr(p, keep(rd(p)) & !PORT_RESET);
        until(5, || rd(p) & PORT_RESET == 0);
        delay(5);
        let v = rd(p);
        if v & CONNECTED == 0 || v == !0 {
            return Reset::Nothing;
        }
        if v & ENABLED == 0 {
            // Full speed.
            slow(v);
            return Reset::Handed;
        }
        delay(10);
        Reset::Speed(hub::HIGH)
    }

    fn disable(&mut self, n: u32) {
        let p = self.port_at(n);
        wr(p, rd(p) & !(CHANGES | ENABLED));
    }

    fn start(&mut self, t: &Transfer) -> bool {
        self.way = 1 + if t.setup.is_some() { 0 } else { 1 + !t.pipe.into as usize };
        self.idle = false;
        let q = self.queue(self.way);
        self.bind(q, ehci::queue(&t.pipe, false), ASYNC);
        self.total = ehci::build(t, self.stop(), |i| self.td(i), |i, d| put(self.td(i), d));
        wr(q + 16, self.td(0) as u32);
        true
    }

    fn poll(&mut self, t: &Transfer) -> Option<End> {
        let end = ehci::look(t, self.total, |i| rd(self.td(i) + 8));
        if end.is_some() {
            self.settle(self.queue(self.way));
            return end;
        }
        (rd(self.regs + STATUS) & HALTED != 0).then_some(End::Broken)
    }

    fn cancel(&mut self) {
        self.drop_all(self.queue(self.way), ASYNC);
    }

    fn listen(&mut self, ear: usize, t: &Transfer) {
        let q = self.ear(ear);
        self.bind(q, ehci::queue(&t.pipe, true), PERIODIC);
        // A report is one element.
        ehci::build(t, self.stop(), |_| self.ear_td(ear), |_, d| put(self.ear_td(ear), d));
        wr(q + 16, self.ear_td(ear) as u32);
    }

    fn heard(&mut self, ear: usize, t: &Transfer) -> Option<End> {
        let end = ehci::look(t, 1, |_| rd(self.ear_td(ear) + 8))?;
        self.settle(self.ear(ear));
        Some(end)
    }

    fn deafen(&mut self, ear: usize) {
        self.drop_all(self.ear(ear), PERIODIC);
    }

    /// With nothing asked for a tick, the ring is not read: that keeps the
    /// memory, and the CPU, awake.
    fn rest(&mut self) {
        if core::mem::replace(&mut self.idle, true) {
            self.set(ASYNC, false);
        }
    }
}
