//! OHCI controllers (most USB 1 ones that are not Intel's or VIA's): their
//! page of the frames' lists, an endpoint for each interrupt one and one
//! for everything else.

use jinxed::usb::hub;
use jinxed::usb::ohci::{self, Td, CARRY, HALTED, MAX_TDS, SKIP};
use jinxed::usb::pipe::{End, Transfer, EARS, EVERY};

use super::*;

const CONTROL: u64 = 0x04;
const COMMAND: u64 = 0x08;
const INTERRUPT_OFF: u64 = 0x14;
const HCCA: u64 = 0x18;
const CONTROL_HEAD: u64 = 0x20;
const CONTROL_NOW: u64 = 0x24;
const BULK_HEAD: u64 = 0x28;
const FRAME: u64 = 0x34;
const PERIODIC: u64 = 0x40;
const LOW_SPEED: u64 = 0x44;
const HUB_A: u64 = 0x48;
const HUB_STATUS: u64 = 0x50;
const PORTS: u64 = 0x54;

/// The periodic and control lists are read.
const LISTS: u32 = 1 << 2 | 1 << 4;
const STATE: u32 = 3 << 6;
const OPERATIONAL: u32 = 2 << 6;
/// The BIOS's interrupts: it has the controller.
const BIOS: u32 = 1 << 8;
const WAKE: u32 = 1 << 9;
const RESET: u32 = 1;
const CONTROL_FILLED: u32 = 1 << 1;
/// Asks the BIOS for it.
const HAND_OVER: u32 = 1 << 3;

// A port's bits; written, 1 to 8 do something to it, and the changes are
// cleared by writing 1.
const CONNECTED: u32 = 1;
const ENABLED: u32 = 1 << 1;
const PORT_RESET: u32 = 1 << 4;
const POWER: u32 = 1 << 8;
const LOW: u32 = 1 << 9;
const CHANGED: u32 = 1 << 16;
const RESET_DONE: u32 = 1 << 20;
const CHANGES: u32 = 0x1F << 16;

/// In the one page: the frames' lists (256 bytes), the endpoints (the
/// ears', then the one for everything), and their descriptors, each with
/// room for the one after the last.
const EDS: u64 = 0x100;
const EAR_TDS: u64 = 0x240;
const TDS: u64 = EAR_TDS + 32 * EARS as u64;
const _: () = assert!(TDS as usize + 16 * (MAX_TDS + 1) <= PAGE as usize);

pub struct Ohci {
    regs: u64,
    ports: u32,
    page: u64,
    total: usize,
}

impl Ohci {
    pub fn new(frames: &mut FrameAllocator, ram: &[MemRegion], dev: &pci::Device) -> Option<Ohci> {
        let (phys, size) = dev.memory_bar_sized(0)?;
        if size < PORTS + 4 * 15 || !device_memory_ok(ram, phys, size, crate::arch::phys_bits()) {
            return None;
        }
        dev.enable_memory_and_dma();
        let regs = mmio::map(frames, phys, size.min(PAGE))?;
        if rd(regs) & 0xFF != 0x10 {
            return None;
        }
        wr(regs + INTERRUPT_OFF, !0);
        if rd(regs + CONTROL) & BIOS != 0 {
            wr(regs + COMMAND, HAND_OVER);
            until(1000, || rd(regs + CONTROL) & BIOS == 0);
        }
        // Its frames' length may have been tuned: kept over the reset.
        let frame = rd(regs + FRAME) & 0x3FFF;
        let frame = if (0x2E00..0x3000).contains(&frame) { frame } else { 0x2EDF };
        wr(regs + CONTROL, 0);
        delay(50);
        wr(regs + COMMAND, RESET);
        if !until(10, || rd(regs + COMMAND) & RESET == 0) {
            return None;
        }
        let page = page(frames)?;
        let o = Ohci { regs, ports: (rd(regs + HUB_A) & 0xFF).min(15), page, total: 0 };
        for e in 0..=EARS {
            let next = if e + EVERY < EARS { o.ed(e + EVERY) as u32 } else { 0 };
            for (i, w) in [SKIP, 0, 0, next].into_iter().enumerate() {
                wr(o.ed(e) + 4 * i as u64, w);
            }
        }
        for f in 0..32 {
            wr(page + 4 * f as u64, o.ed(f % EVERY) as u32);
        }
        // It must be running within 2 ms of its reset.
        wr(regs + HCCA, page as u32);
        wr(regs + CONTROL_HEAD, o.ed(EARS) as u32);
        wr(regs + CONTROL_NOW, 0);
        wr(regs + BULK_HEAD, 0);
        let biggest = (frame - 210) * 6 / 7;
        wr(regs + FRAME, frame | biggest << 16 | !rd(regs + FRAME) & 1 << 31);
        wr(regs + PERIODIC, frame * 9 / 10);
        wr(regs + LOW_SPEED, 0x628);
        wr(regs + INTERRUPT_OFF, !0);
        wr(regs + CONTROL, OPERATIONAL | LISTS | rd(regs + CONTROL) & WAKE);
        // Power to every port, all at once or one by one.
        wr(regs + HUB_STATUS, 1 << 16);
        for n in 1..=o.ports {
            wr(o.port_at(n), POWER);
        }
        delay((rd(regs + HUB_A) >> 24) * 2);
        (rd(regs + CONTROL) & STATE == OPERATIONAL).then_some(o)
    }

    fn ed(&self, e: usize) -> u64 {
        self.page + EDS + 16 * e as u64
    }

    fn td(&self, i: usize) -> u64 {
        self.page + TDS + 16 * i as u64
    }

    fn ear_td(&self, ear: usize, i: usize) -> u64 {
        self.page + EAR_TDS + 16 * (2 * ear + i) as u64
    }

    fn port_at(&self, n: u32) -> u64 {
        self.regs + PORTS + 4 * (n as u64 - 1)
    }

    /// Endpoint `e`, at rest, does the descriptors from `first` to `tail`.
    fn run(&self, e: usize, t: &Transfer, first: u64, tail: u64) {
        let ed = self.ed(e);
        wr(ed, SKIP);
        wr(ed + 4, tail as u32);
        wr(ed + 8, first as u32 | if t.toggle { CARRY } else { 0 });
        wr(ed, ohci::ed(&t.pipe));
    }

    /// Endpoint `e` is left alone: once the frame is over, nothing of it is
    /// read or written.
    fn stop(&self, e: usize) {
        let ed = self.ed(e);
        wr(ed, rd(ed) | SKIP);
        delay(2);
    }

    /// The head of endpoint `e` once it stopped: after the last descriptor,
    /// the controller writes the endpoint.
    fn settle(&self, e: usize) -> u32 {
        let ed = self.ed(e);
        let mut head = rd(ed + 8);
        for _ in 0..50 {
            if head & HALTED != 0 || head & !0xF == rd(ed + 4) {
                break;
            }
            delay_us(1);
            head = rd(ed + 8);
        }
        head
    }
}

fn put(at: u64, d: Td) {
    for (i, w) in d.into_iter().enumerate() {
        wr(at + 4 * i as u64, w);
    }
}

fn get(at: u64) -> Td {
    [rd(at), rd(at + 4), rd(at + 8), rd(at + 12)]
}

impl Controller for Ohci {
    fn name(&self) -> &'static str {
        "OHCI"
    }

    fn ports(&self) -> u32 {
        self.ports
    }

    fn port(&self, n: u32) -> (bool, bool) {
        let v = rd(self.port_at(n));
        (v & CONNECTED != 0 && v != !0, v & CHANGED != 0 && v != !0)
    }

    fn ack(&mut self, n: u32) {
        wr(self.port_at(n), CHANGES);
    }

    fn reset(&mut self, n: u32) -> Reset {
        let p = self.port_at(n);
        // The controller resets for 10 ms; devices want 50.
        for _ in 0..5 {
            wr(p, PORT_RESET);
            if !until(50, || rd(p) & RESET_DONE != 0) {
                return Reset::Nothing;
            }
            wr(p, RESET_DONE);
        }
        delay(10);
        let v = rd(p);
        wr(p, CHANGES);
        if v == !0 || v & CONNECTED == 0 || v & ENABLED == 0 {
            return Reset::Nothing;
        }
        Reset::Speed(if v & LOW != 0 { hub::LOW } else { hub::FULL })
    }

    fn disable(&mut self, n: u32) {
        // Written, the bit that says something is there does that.
        wr(self.port_at(n), CONNECTED);
    }

    fn start(&mut self, t: &Transfer) -> bool {
        self.total = ohci::build(t, |i| self.td(i), |i, d| put(self.td(i), d));
        self.run(EARS, t, self.td(0), self.td(self.total));
        wr(self.regs + COMMAND, CONTROL_FILLED);
        true
    }

    fn poll(&mut self, t: &Transfer) -> Option<End> {
        ohci::look(t, self.total, || self.settle(EARS), |i| get(self.td(i)))
    }

    fn cancel(&mut self) {
        self.stop(EARS);
    }

    fn listen(&mut self, ear: usize, t: &Transfer) {
        // A report is a page at most: one descriptor.
        let n = ohci::build(t, |i| self.ear_td(ear, i), |i, d| put(self.ear_td(ear, i.min(1)), d));
        if n == 1 {
            self.run(ear, t, self.ear_td(ear, 0), self.ear_td(ear, 1));
        }
    }

    fn heard(&mut self, ear: usize, t: &Transfer) -> Option<End> {
        ohci::look(t, 1, || self.settle(ear), |i| get(self.ear_td(ear, i)))
    }

    fn deafen(&mut self, ear: usize) {
        self.stop(ear);
    }
}
