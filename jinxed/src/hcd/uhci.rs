//! UHCI controllers (Intel's and VIA's, USB 1): the frame list, a queue for
//! each interrupt endpoint and one for everything else.

use jinxed::usb::hub;
use jinxed::usb::pipe::{End, Transfer, EARS, EAR_PACKETS, EVERY};
use jinxed::usb::uhci::{self, Look, Td, MAX_TDS, NONE, QUEUE};

use super::*;
use crate::arch::{inw, outl, outw};

const COMMAND: u16 = 0;
const STATUS: u16 = 2;
const INTERRUPTS: u16 = 4;
const FRAME: u16 = 6;
const LIST: u16 = 8;
const PORTS: u16 = 0x10;

const RUN: u16 = 1;
const RESET: u16 = 2;
/// Configured, and packets of 64 bytes until the end of a frame.
const CONFIGURED: u16 = 0x40;
const LONG: u16 = 0x80;
const HALTED: u16 = 0x20;

// A port's bits. Its two change bits are cleared by writing 1.
const CONNECTED: u16 = 1;
const CHANGED: u16 = 2;
const ENABLED: u16 = 4;
const ENABLE_CHANGED: u16 = 8;
const LOW: u16 = 0x100;
const PORT_RESET: u16 = 0x200;

pub struct Uhci {
    io: u16,
    ports: u32,
    /// The queues (16 bytes each: next queue, element), the one for
    /// everything last; then the ears' descriptors.
    queues: u64,
    tds: [u64; MAX_TDS * 16 / PAGE as usize],
    /// The transfer going on: its descriptors, those known to be done.
    total: usize,
    from: usize,
    ears: [usize; EARS],
}

/// Where the ears' descriptors start in the queues' page.
const EAR_TDS: u64 = 0x200;
const _: () = assert!(EAR_TDS as usize + EARS * EAR_PACKETS as usize * 16 <= PAGE as usize);

fn put(at: u64, d: Td) {
    for (i, w) in d.into_iter().enumerate() {
        wr(at + 4 * i as u64, w);
    }
}

fn get(at: u64) -> Td {
    [rd(at), rd(at + 4), rd(at + 8), rd(at + 12)]
}

impl Uhci {
    pub fn new(frames: &mut FrameAllocator, dev: &pci::Device) -> Option<Uhci> {
        let io = dev.io_bar(4)?;
        dev.enable_io_and_dma();
        // The BIOS's keyboard in the PC's old ports: off, its traps too.
        dev.write(0xC0, dev.read(0xC0) & 0xFFFF_0000 | 0x8F00);
        // SAFETY: the controller's own ports, from here on.
        unsafe {
            outw(io + INTERRUPTS, 0);
            outw(io + COMMAND, 0);
            outw(io + COMMAND, RESET);
        }
        if !until(100, || unsafe { inw(io + COMMAND) } & RESET == 0) {
            return None;
        }
        // Bit 7 of a port that is there is always 1.
        let ports = (0..8).take_while(|n| {
            let v = unsafe { inw(io + PORTS + 2 * n) };
            v & 0x80 != 0 && v != 0xFFFF
        });
        let ports = ports.count() as u32;
        let list = page(frames)?;
        let queues = page(frames)?;
        let mut tds = [0; MAX_TDS * 16 / PAGE as usize];
        for p in tds.iter_mut() {
            *p = page(frames)?;
        }
        let u = Uhci { io, ports, queues, tds, total: 0, from: 0, ears: [0; EARS] };
        for e in 0..=EARS {
            // An ear, the other asked in the same frames, then the rest.
            let next = if e == EARS { NONE } else { u.queue((e + EVERY).min(EARS)) as u32 | QUEUE };
            put(u.queue(e), [next, NONE, 0, 0]);
        }
        for f in 0..1024 {
            wr(list + 4 * f as u64, u.queue(f % EVERY) as u32 | QUEUE);
        }
        unsafe {
            outw(io + FRAME, 0);
            outl(io + LIST, list as u32);
        }
        u.run().then_some(u)
    }

    fn queue(&self, e: usize) -> u64 {
        self.queues + 16 * e as u64
    }

    /// Where queue `e` is: its first descriptor not done.
    fn element(&self, e: usize) -> u64 {
        self.queue(e) + 4
    }

    fn ear_td(&self, ear: usize, i: usize) -> u64 {
        self.queues + EAR_TDS + 16 * (ear * EAR_PACKETS as usize + i) as u64
    }

    fn td(&self, i: usize) -> u64 {
        self.tds[i / 256] + 16 * (i % 256) as u64
    }

    fn port_at(&self, n: u32) -> u16 {
        self.io + PORTS + 2 * (n as u16 - 1)
    }

    /// Stops queue `e`: nothing of it is read or written after. The
    /// controller stands still for that, after the packet it is at: it
    /// writes the queue too once a packet is done, and would go on with the
    /// next one.
    fn stop(&self, e: usize) {
        unsafe { outw(self.io + COMMAND, CONFIGURED | LONG) };
        until(5, || unsafe { inw(self.io + STATUS) } & HALTED != 0);
        wr(self.element(e), NONE);
        self.run();
    }

    /// True once it runs.
    fn run(&self) -> bool {
        unsafe {
            outw(self.io + STATUS, 0xFFFF);
            outw(self.io + COMMAND, RUN | CONFIGURED | LONG);
        }
        until(20, || unsafe { inw(self.io + STATUS) } & HALTED == 0)
    }

    /// The controller writes a descriptor, then the queue: a queue that was
    /// done to its end says so before it is used again.
    fn settle(&self, e: usize) {
        for _ in 0..50 {
            if rd(self.element(e)) & NONE != 0 {
                break;
            }
            delay_us(1);
        }
        wr(self.element(e), NONE);
    }
}

impl Controller for Uhci {
    fn name(&self) -> &'static str {
        "UHCI"
    }

    fn ports(&self) -> u32 {
        self.ports
    }

    fn port(&self, n: u32) -> (bool, bool) {
        let v = unsafe { inw(self.port_at(n)) };
        (v & CONNECTED != 0 && v != 0xFFFF, v & CHANGED != 0 && v != 0xFFFF)
    }

    fn ack(&mut self, n: u32) {
        let at = self.port_at(n);
        unsafe { outw(at, inw(at) & ENABLED | CHANGED | ENABLE_CHANGED) };
    }

    fn reset(&mut self, n: u32) -> Reset {
        let at = self.port_at(n);
        unsafe { outw(at, PORT_RESET) };
        delay(50);
        unsafe { outw(at, 0) };
        delay_us(10);
        // It may take a few times: enabling fails while the lines settle.
        for _ in 0..10 {
            unsafe { outw(at, ENABLED | CHANGED | ENABLE_CHANGED) };
            delay(10);
            let v = unsafe { inw(at) };
            if v & CONNECTED == 0 || v == 0xFFFF {
                break;
            }
            if v & (ENABLED | CHANGED | ENABLE_CHANGED) == ENABLED {
                return Reset::Speed(if v & LOW != 0 { hub::LOW } else { hub::FULL });
            }
        }
        self.disable(n);
        Reset::Nothing
    }

    fn disable(&mut self, n: u32) {
        // Its changes stay: 0 leaves them.
        unsafe { outw(self.port_at(n), 0) };
    }

    fn most(&self, p: &Pipe) -> u32 {
        uhci::most(p)
    }

    fn start(&mut self, t: &Transfer) -> bool {
        self.total = uhci::build(t, |i| self.td(i), |i, d| put(self.td(i), d));
        self.from = 0;
        if self.total > 0 {
            wr(self.element(EARS), self.td(0) as u32);
        }
        self.total > 0
    }

    fn poll(&mut self, t: &Transfer) -> Option<End> {
        match uhci::look(t.setup.is_some(), self.total, self.from, |i| get(self.td(i))) {
            Look::Wait(i) => {
                self.from = i;
                // SAFETY: as above.
                (unsafe { inw(self.io + STATUS) } & HALTED != 0).then_some(End::Broken)
            }
            Look::Status(i) => {
                self.from = i;
                wr(self.element(EARS), self.td(i) as u32);
                None
            }
            Look::End(e) => {
                self.settle(EARS);
                Some(e)
            }
        }
    }

    fn cancel(&mut self) {
        self.stop(EARS);
    }

    fn listen(&mut self, ear: usize, t: &Transfer) {
        self.ears[ear] = uhci::build(t, |i| self.ear_td(ear, i), |i, d| {
            if i < EAR_PACKETS as usize {
                put(self.ear_td(ear, i), d);
            }
        });
        if (1..=EAR_PACKETS as usize).contains(&self.ears[ear]) {
            wr(self.element(ear), self.ear_td(ear, 0) as u32);
        }
    }

    fn heard(&mut self, ear: usize, _: &Transfer) -> Option<End> {
        match uhci::look(false, self.ears[ear], 0, |i| get(self.ear_td(ear, i))) {
            Look::End(e) => {
                self.settle(ear);
                Some(e)
            }
            _ => None,
        }
    }

    fn deafen(&mut self, ear: usize) {
        self.stop(ear);
    }
}
