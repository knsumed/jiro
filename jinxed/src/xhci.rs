//! USB through an xHCI controller: keyboards, mice and gamepads (`input`),
//! on the root ports or behind USB 2 hubs, and USB disks and sticks
//! (`usbdisk`), up to 64 KiB at a time through pages of their own;
//! one network device (`net`), one Bluetooth adapter (`bt`), one Wi-Fi adapter
//! (`wifi`), sound cards (`audio`), and a webcam (`video`). What is plugged in after boot is taken when the
//! timer sees the port change, and let go of when unplugged (`usbbus`):
//! its slot and pages are given back.
//! The controller is set up at boot; then the timer reads its event ring
//! every tick (no interrupts). The older controllers (EHCI, UHCI, OHCI)
//! are in `hcd`.

use core::ptr::{addr_of_mut, read_volatile, write_volatile};

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{device_memory_ok, MemRegion, PAGE};
use jinxed::storage::scsi::Outcome;
use jinxed::usb::hotplug;
use jinxed::usb::hub::{self, Class};
use jinxed::usb::msc::Fault;
use jinxed::usb::{self, hid, setup, uas::Uas};
use jinxed::usb::ring::{self, Events, Ring, Trb};

use crate::input::{self, What};
use crate::usbbus::{self, clear, delay, page, rd, until, wr, At, Bus, Found, Hub, Reset, State, MAX_HUBS, WAIT_MS};
use crate::usbdisk::{Bulk, Unit, UsbDisk, DATA_PAGES, MAX_DISKS};
use crate::{mmio, pci, sched};

pub mod audio;
mod bt;
pub use bt::radio_pump;
mod inputs;
pub mod net;
mod uas;
pub mod video;
pub mod wifi;

const MAX_DEVICES: usize = input::MAX;
/// Where a hub's status change report goes in its page.
const HUB_REPORT: u64 = 0x800;
const _: () = assert!(PAGE == ring::PART as u64);
/// USB disks that did not answer as disks should at boot, past which no
/// more are looked at.
const BAD_PROBES_MAX: u32 = 2;
const TYPE_DISABLE_SLOT: u32 = 10;
/// Events the controller has room for.
const EVENT_PAGES: u64 = 4;
const EVENTS: usize = EVENT_PAGES as usize * ring::LEN;
/// A transfer the endpoint stalled.
const STALL: u32 = 6;

/// One input interface of a device.
struct Device {
    /// Its number in `input`, and on the device.
    input: u8,
    number: u8,
    slot: u32,
    /// Device context index of the interrupt IN endpoint.
    dci: u32,
    ring: Ring,
    buf: u64,
    len: u32,
    in_flight: usb::InFlight,
    /// The device's endpoint 0, for its lights: the first interface has it.
    ep0: Option<Ring>,
}

/// A hub's status change endpoint: interrupt IN, one bit a port.
struct Ear {
    dci: u32,
    ring: Ring,
    buf: u64,
    len: u32,
    in_flight: usb::InFlight,
}

/// A USB disk: its bulk endpoints and their rings.
struct Disk {
    unit: Unit,
    wires: Wires,
}

struct Wires {
    slot: u32,
    /// The root port it is on, or behind.
    root: u32,
    ep0: Ring,
    dci_in: u32,
    dci_out: u32,
    ring_in: Ring,
    ring_out: Ring,
    /// Packet sizes of the two endpoints.
    mps_in: u32,
    mps_out: u32,
    /// What it has besides, if it speaks UAS.
    uas: Option<uas::Wire>,
}

/// A bulk endpoint, for the controller: `start` is its ring, or what lists
/// its streams.
struct Pipe {
    dci: u32,
    mps: u32,
    burst: u32,
    start: u64,
    streams: bool,
    /// An interrupt endpoint, and its interval (`interval`).
    every: Option<u32>,
}

impl Pipe {
    fn plain(dci: u32, mps: u32, ring: &Ring) -> Pipe {
        Pipe { dci, mps, burst: 0, start: ring.phys() | 1, streams: false, every: None }
    }
}

/// An endpoint's context index and packet size.
type Pair = (u32, u32);

struct Xhci {
    /// Its place in `XHCI`.
    index: usize,
    op: u64,
    db: u64,
    ir: u64,
    ctx: u64,
    /// It has streams (USB 3 disks that speak UAS want them).
    streams: bool,
    commands: Ring,
    events: Events,
    dcbaa: u64,
    devices: [Option<Device>; MAX_DEVICES],
    disks: [Option<Disk>; MAX_DISKS],
    hubs: [Option<Hub<Xhci>>; MAX_HUBS],
    net: Option<net::Net>,
    radio: Option<bt::Radio>,
    wifi: Option<wifi::Wifi>,
    /// A Wi-Fi adapter without a driver: its slot, numbers and maker.
    stranger: Option<(u32, (u16, u16), &'static str)>,
    /// Sound cards, the last one plugged in first.
    audio: [Option<audio::Audio>; audio::MAX],
    video: Option<video::Video>,
    /// The device that is set up is asked nothing once `total` is past this.
    net_until: u64,
    /// The last of Realtek's network adapters that did not start by its own
    /// protocol, or carried nothing: it is not tried again.
    realtek_failed: Option<(u16, u16)>,
    /// How many polls the last `wait` took, and all of them.
    polls: u32,
    total: u64,
    /// USB disks that were looked at at boot and not kept.
    bad_probes: u32,
    ports: u32,
    state: State,
}

/// Most PCs have one or two: the chipset's, and the CPU's or a card's.
const MAX_CONTROLLERS: usize = 4;
static mut XHCI: [Option<Xhci>; MAX_CONTROLLERS] = [const { None }; MAX_CONTROLLERS];

fn all() -> impl Iterator<Item = &'static mut Xhci> {
    // SAFETY: jinxed runs one thing at a time with interrupts off, and the
    // timer's tick does not run in the middle of this.
    unsafe { (*addr_of_mut!(XHCI)).iter_mut().flatten() }
}

fn wr64(a: u64, v: u64) {
    wr(a, v as u32);
    wr(a + 4, (v >> 32) as u32);
}

/// Finds the xHCI controllers, sets them up and what is on their ports. None
/// if there is none or none answers.
pub fn init(frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<Found> {
    let mut all: Option<Found> = None;
    let mut index = 0;
    for dev in pci::devices().filter(|d| d.class() == (0x0C, 0x03, 0x30)) {
        if index == MAX_CONTROLLERS {
            break;
        }
        if let Some((x, found)) = Xhci::new(dev, index, frames, ram) {
            // SAFETY: as in `all`.
            unsafe { (*addr_of_mut!(XHCI))[index] = Some(x) };
            all.get_or_insert_default().add(found);
            index += 1;
        }
    }
    all
}

/// Before a sleep: lets go of all that is plugged in, and stops the
/// controllers. `init` starts them again.
pub fn stop(frames: &mut FrameAllocator) {
    for x in all() {
        wifi::sleeps(x);
        for n in 1..=x.ports {
            while let Some(slot) = x.state.slots.on_root(n) {
                x.drop_slot(frames, slot);
            }
        }
        wr(x.op, rd(x.op) & !1);
        until(100, || rd(x.op + 4) & 1 != 0);
    }
    // SAFETY: as in `all`.
    unsafe { *addr_of_mut!(XHCI) = [const { None }; MAX_CONTROLLERS] };
}

impl Xhci {
    fn new(dev: pci::Device, index: usize, frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<(Xhci, Found)> {
        let (phys, size) = dev.memory_bar_sized(0)?;
        // The registers jinxed uses are in the first 64 KiB; a BAR that is not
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
        let slots = (hcs1 & 0xFF).min(hotplug::MAX_SLOTS as u32);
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
                if !until(1000, || rd(cap + ext) & 1 << 16 == 0) {
                    // Firmware that never answers: it is told that it did.
                    wr(cap + ext, rd(cap + ext) & !(1 << 16) | 1 << 24);
                }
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
        // Some hang if they are read at once.
        delay(1);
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

        // 128 ms of a high-speed sound card's microphone. A segment is in one
        // 64 KiB: pages for twice as much less one have it.
        let ev = frames.alloc_contiguous(2 * EVENT_PAGES - 1)?.next_multiple_of(EVENT_PAGES * PAGE);
        unsafe { core::ptr::write_bytes(ev as *mut u8, 0, (EVENT_PAGES * PAGE) as usize) };
        let erst = page(frames)?;
        unsafe {
            write_volatile(erst as *mut u64, ev);
            write_volatile((erst + 8) as *mut u32, EVENTS as u32);
        }
        let events = unsafe { Events::new(ev as *const Trb, ev, EVENTS) };
        wr(ir + 8, 1);
        wr64(ir + 0x18, events.dequeue());
        wr64(ir + 0x10, erst);
        wr(ir, 0); // no interrupts: the timer reads the ring

        wr(op, rd(op) | 1);
        if !until(100, || rd(op + 4) & 1 == 0) {
            return None;
        }
        // Ports whose power is off, then time for what is plugged in to show: up
        // to 0.4 s, and 0.1 s since the last one did.
        let port = |n: u32| op + 0x400 + 0x10 * (n as u64 - 1);
        for n in 1..=ports {
            if rd(port(n)) & 1 << 9 == 0 {
                wr(port(n), 1 << 9);
            }
        }
        let (mut last, mut quiet) = (0, 0);
        for _ in 0..40 {
            delay(10);
            let there = (1..=ports).filter(|&n| rd(port(n)) & 1 != 0).count();
            quiet = if there == last { quiet + 1 } else { 0 };
            last = there;
            if quiet >= 10 && there > 0 {
                break;
            }
        }

        let mut x = Xhci {
            index,
            op,
            db,
            ir,
            ctx,
            streams: hcc1 >> 12 & 0xF != 0,
            commands,
            events,
            dcbaa,
            devices: [const { None }; MAX_DEVICES],
            disks: [const { None }; MAX_DISKS],
            hubs: [const { None }; MAX_HUBS],
            net: None,
            radio: None,
            wifi: None,
            stranger: None,
            audio: [const { None }; audio::MAX],
            video: None,
            net_until: 0,
            realtek_failed: None,
            polls: 0,
            total: 0,
            bad_probes: 0,
            ports,
            state: State::new(),
        };
        // What is plugged in comes and goes: its pages are not the controller's.
        let kept = frames.keep(false);
        let found = x.first_look(frames);
        frames.keep(kept);
        if let Some(n) = x.net.as_mut() {
            n.start(x.db);
        }
        Some((x, found))
    }

    /// Whether the disk place `i` is free, of all the USB controllers.
    fn free_place(&self, i: usize) -> bool {
        self.disks[i].is_none()
            && !all_but(self.index).any(|x| x.disks[i].is_some())
            && !crate::hcd::has_disk(i)
    }
}

/// The controllers other than `index`, which the caller holds.
fn all_but(index: usize) -> impl Iterator<Item = &'static mut Xhci> {
    let first = addr_of_mut!(XHCI) as *mut Option<Xhci>;
    // SAFETY: as in `all`; each is in `XHCI`, and `index` is left alone.
    (0..MAX_CONTROLLERS).filter(move |&i| i != index).filter_map(move |i| unsafe { (*first.add(i)).as_mut() })
}

fn queue_report(db: &u64, d: &mut Device) {
    let at = d.ring.push(Trb::new(ring::TYPE_NORMAL, d.buf, d.len, 1 << 5 | 1 << 2));
    d.in_flight.queued(at);
    wr(db + 4 * d.slot as u64, d.dci);
}

fn queue_hub(db: &u64, slot: u32, e: &mut Ear) {
    let at = e.ring.push(Trb::new(ring::TYPE_NORMAL, e.buf, e.len, 1 << 5 | 1 << 2));
    e.in_flight.queued(at);
    wr(db + 4 * slot as u64, e.dci);
}

/// xHCI's interval for an interrupt endpoint (2^n x 125 us) from the
/// descriptor's: full and low speed give frames.
fn interval(speed: u32, interval: u8) -> u32 {
    match speed {
        hub::HIGH.. => (interval.clamp(1, 16) - 1) as u32,
        _ => (31 - ((interval.max(1) as u32) * 8).leading_zeros()).clamp(3, 10),
    }
}

impl Xhci {
    fn port(&self, n: u32) -> u64 {
        self.op + 0x400 + 0x10 * (n as u64 - 1)
    }

    /// The next event that `want` accepts, for up to about `ms` (or until
    /// root port `port` is empty: what was on it may never answer); others
    /// go to the keyboards and mice once boot is done.
    fn wait(&mut self, ms: u32, port: Option<u32>, mut want: impl FnMut(&Trb) -> bool) -> Option<Trb> {
        let mut got = None;
        let mut any = false;
        let mut polls = 0;
        let port = port.map(|n| self.port(n));
        until(ms, || {
            polls += 1;
            while let Some(t) = self.events.next() {
                if want(&t) {
                    got = Some(t);
                    break;
                }
                if self.state.running {
                    any |= self.handle(t, sched::now_ms());
                }
            }
            got.is_some() || port.is_some_and(|p| rd(p) & hotplug::CONNECTED == 0)
        });
        if any {
            sched::wake_key();
        }
        self.polls = polls;
        self.total = self.total.wrapping_add(polls as u64);
        self.state.spent = self.state.spent.saturating_add(polls);
        wr64(self.ir + 0x18, self.events.dequeue());
        got
    }

    /// As `control`; `other` gets the events that are not its own.
    fn control_and(&mut self, ep0: &mut Ring, slot: u32, packet: u64, data: Option<(u64, u16)>, mut other: impl FnMut(&Trb)) -> bool {
        let into = packet & 0x80 != 0;
        let trt = match data {
            None => 0,
            Some(_) if into => 3,
            Some(_) => 2,
        };
        // Refused, it ends at any of its TRBs.
        let mut early = [ep0.push(Trb::new(ring::TYPE_SETUP, packet, 8, 1 << 6 | trt << 16)); 2];
        if let Some((buf, len)) = data {
            early[1] = ep0.push(Trb::new(ring::TYPE_DATA, buf, len as u32, (into as u32) << 16));
        }
        let status_in = data.is_none() || !into;
        let at = ep0.push(Trb::new(ring::TYPE_STATUS, 0, 0, 1 << 5 | (status_in as u32) << 16));
        wr(self.db + 4 * slot as u64, 1);
        let end = self.wait(self.state.patience(), None, |t| {
            let good = t.code() == 1 || t.code() == 13;
            let own = t.kind() == ring::TYPE_TRANSFER_EVENT && (t.param == at || early.contains(&t.param) && !good);
            if !own {
                other(t);
            }
            own
        });
        if end.is_some_and(|t| t.code() == STALL) {
            self.go_on(slot, ep0.next());
        }
        end.is_some_and(|t| t.code() == 1 || t.code() == 13)
    }

    /// A request to `slot` was refused: the device takes the next one, the
    /// controller once told to go on after this one, at `next`.
    fn go_on(&mut self, slot: u32, next: u64) {
        let target = slot << 24 | 1 << 16;
        let _ = self.command(Trb::new(ring::TYPE_RESET_ENDPOINT, 0, 0, target)).is_some()
            && self.command(Trb::new(ring::TYPE_SET_TR_DEQUEUE, next, 0, target)).is_some();
    }

    fn command(&mut self, trb: Trb) -> Option<Trb> {
        let at = self.commands.push(trb);
        wr(self.db, 0);
        match self.wait(self.state.patience(), None, |t| t.kind() == ring::TYPE_COMMAND_DONE && t.param == at) {
            Some(t) => (t.code() == 1).then_some(t),
            None => {
                self.abort();
                None
            }
        }
    }

    /// Stops a command that did not end (Command Abort), so that it does
    /// not end later, out of turn, and the next ones are not stuck behind
    /// it. Its events are dropped by later waits.
    fn abort(&mut self) {
        let crcr = self.op + 0x18;
        wr(crcr, 1 << 2);
        until(WAIT_MS, || rd(crcr) & 1 << 3 == 0);
    }

    /// Tells the controller of the bulk endpoints of the device at `at` in
    /// `slot`, in place of those in `gone` (a bit for each index).
    fn bulk_pipes(&mut self, at: At, slot: u32, input: u64, gone: u32, pipes: &[Pipe]) -> Option<()> {
        let c = self.ctx;
        unsafe {
            core::ptr::write_bytes(input as *mut u8, 0, PAGE as usize);
            let w = |o: u64, v: u32| write_volatile((input + o) as *mut u32, v);
            w(0, gone);
            w(4, pipes.iter().fold(1, |bits, p| bits | 1 << p.dci));
            w(c, at.route | at.speed << 20 | pipes.iter().map(|p| p.dci).max()? << 27);
            w(c + 4, at.root << 16);
            w(c + 8, at.tt.0 as u32 | (at.tt.1 as u32) << 8);
            // Bulk IN is type 6, bulk OUT type 2; interrupt 7 and 3.
            for p in pipes {
                let e = c * (p.dci as u64 + 1);
                let kind = if p.dci & 1 == 1 { 6 } else { 2 } + p.every.is_some() as u32;
                // Streams: a plain list of 4.
                w(e, if p.streams { 1 << 15 | 1 << 10 } else { p.every.unwrap_or(0) << 16 });
                w(e + 4, 3 << 1 | kind << 3 | p.burst << 8 | p.mps << 16);
                w(e + 8, p.start as u32);
                w(e + 12, (p.start >> 32) as u32);
                w(e + 16, if p.every.is_some() { p.mps | p.mps << 16 } else { 512 });
            }
        }
        self.command(Trb::new(ring::TYPE_CONFIGURE_ENDPOINT, input, 0, slot << 24)).map(|_| ())
    }

    /// A USB disk in `slot`, configured: its bulk endpoints, then SCSI asks
    /// what it is and how big. Kept if it is a disk jinxed can use; if not,
    /// `ep0` is given back. `fast`: it speaks UAS there; `gone`: the
    /// endpoints an earlier try left.
    #[allow(clippy::too_many_arguments)]
    fn disk(&mut self, frames: &mut FrameAllocator, at: At, slot: u32, pipes: (Pair, Pair), fast: Option<Uas>, input: u64, gone: u32, ep0: &mut Option<Ring>, found: &mut Found) -> Option<()> {
        let free = (0..MAX_DISKS).find(|&i| self.free_place(i))?;
        let ((dci_in, mps_in), (dci_out, mps_out)) = pipes;
        let mut ring = |x: &mut Xhci| x.state.page_for(frames, slot).map(|m| unsafe { Ring::new(m as *mut Trb, m) });
        let (ring_in, ring_out) = (ring(self)?, ring(self)?);
        let wire = match fast {
            Some(u) => Some(uas::Wire::new(u, ring(self)?, ring(self)?)),
            None => None,
        };
        let mut unit = Unit::new(wire.is_some(), || self.state.page_for(frames, slot))?;
        match &wire {
            Some(w) => self.bulk_pipes(at, slot, input, gone, &w.pipes(unit.page, &ring_in, &ring_out))?,
            None => self.bulk_pipes(at, slot, input, gone, &[Pipe::plain(dci_in, mps_in, &ring_in), Pipe::plain(dci_out, mps_out, &ring_out)])?,
        }
        let mut wires = Wires { slot, root: at.root, ep0: ep0.take()?, dci_in, dci_out, ring_in, ring_out, mps_in, mps_out, uas: wire };
        let Some(ready) = unit.identify(&mut Open(self, &mut wires)) else {
            // Realtek's Wi-Fi sticks are first a CD with their drivers for
            // Windows; thrown out, they come back as what they are.
            let buf = unit.spare();
            if self.numbers(&mut wires.ep0, slot, buf) == Some((0x0BDA, 0x1A2B)) {
                unit.eject(&mut Open(self, &mut wires));
            }
            *ep0 = Some(wires.ep0);
            return None;
        };
        self.disks[free] = Some(Disk { unit, wires });
        found.disks += ready as u32;
        Some(())
    }

    /// Asks a disk that was starting whether it is ready, one a tick.
    fn start_disks(&mut self, frames: &mut FrameAllocator, now: u64) {
        let due = |d: &Option<Disk>| d.as_ref().is_some_and(|d| d.unit.is_due(now));
        let Some((i, Some(mut d))) = self.disks.iter_mut().enumerate().find(|(_, d)| due(d)).map(|(i, d)| (i, d.take())) else { return };
        self.state.hot = true;
        let there = d.unit.start(&mut Open(self, &mut d.wires), i, now);
        self.state.hot = false;
        let slot = d.wires.slot;
        self.disks[i] = Some(d);
        if !there {
            self.drop_slot(frames, slot);
        }
    }

    /// One bulk transfer on disk `d`, as `Bulk::bulk`: the bytes moved, or
    /// the completion code (0: it did not end).
    fn bulk(&mut self, d: &mut Wires, into: bool, bufs: &[u64], len: u32, ms: u32) -> Result<u32, u32> {
        let (dci, mps, ring) = if into { (d.dci_in, d.mps_in, &mut d.ring_in) } else { (d.dci_out, d.mps_out, &mut d.ring_out) };
        let mut at = [0; DATA_PAGES];
        for (at, t) in at.iter_mut().zip(ring::transfer(bufs, len, mps)) {
            *at = ring.push(t);
        }
        wr(self.db + 4 * d.slot as u64, dci);
        // A stall, or fewer bytes than asked, can end it at any of its TRBs.
        let mut part = 0;
        let t = self.wait(ms, Some(d.root), |t| {
            let k = at.iter().position(|&a| a != 0 && a == t.param);
            part = k.unwrap_or(0) as u32;
            t.kind() == ring::TYPE_TRANSFER_EVENT && k.is_some()
        });
        match t {
            Some(t) if t.code() == 1 || t.code() == 13 => {
                Ok((len.min((part + 1) * ring::PART)).saturating_sub(t.status & 0xFF_FFFF))
            }
            Some(t) => Err(t.code()),
            None => Err(0),
        }
    }

    /// After a stall on a bulk endpoint of `d`: the controller resets the
    /// endpoint and starts again at the ring's next TRB, and the device
    /// is told to clear its halt. False if any of it failed.
    fn unstall(&mut self, d: &mut Wires, into: bool) -> bool {
        let (dci, next, addr) = if into {
            (d.dci_in, d.ring_in.next(), 0x80 | ((d.dci_in - 1) / 2))
        } else {
            (d.dci_out, d.ring_out.next(), d.dci_out / 2)
        };
        let target = d.slot << 24 | dci << 16;
        self.command(Trb::new(ring::TYPE_RESET_ENDPOINT, 0, 0, target)).is_some()
            && self.command(Trb::new(ring::TYPE_SET_TR_DEQUEUE, next, 0, target)).is_some()
            && self.control(&mut d.ep0, d.slot, setup(0x02, 1, 0, addr as u16, 0), None)
    }

    fn attach_slot(&mut self, frames: &mut FrameAllocator, at: At, slot: u32, found: &mut Found) -> Option<()> {
        let speed = at.speed;
        let out = self.state.page_for(frames, slot)?;
        unsafe { write_volatile((self.dcbaa + 8 * slot as u64) as *mut u64, out) };
        let input = self.state.page_for(frames, slot)?;
        let ep0_mem = self.state.page_for(frames, slot)?;
        let mut ep0 = unsafe { Ring::new(ep0_mem as *mut Trb, ep0_mem) };
        let c = self.ctx;
        let mut mps0: u32 = match speed {
            hub::SUPER.. => 512,
            hub::HIGH => 64,
            _ => 8,
        };
        // The slot context's first three words, with `entries` contexts.
        let slot_ctx = |entries: u32| {
            [at.route | speed << 20 | entries << 27, at.root << 16, at.tt.0 as u32 | (at.tt.1 as u32) << 8]
        };
        unsafe {
            let w = |o: u64, v: u32| write_volatile((input + o) as *mut u32, v);
            w(4, 0b11); // add the slot and endpoint 0
            for (i, v) in slot_ctx(1).into_iter().enumerate() {
                w(c + 4 * i as u64, v);
            }
            let ep = 2 * c;
            w(ep + 4, 3 << 1 | 4 << 3 | mps0 << 16);
            w(ep + 8, ep0.phys() as u32 | 1);
            w(ep + 12, (ep0.phys() >> 32) as u32);
            w(ep + 16, 8);
        }
        self.command(Trb::new(ring::TYPE_ADDRESS_DEVICE, input, 0, slot << 24))?;
        delay(10);

        let buf = self.state.page_for(frames, slot)?;
        // A full-speed device says how big its endpoint 0 packets are in
        // the first 8 bytes of its device descriptor.
        clear(buf, 8);
        if speed == hub::FULL && self.control(&mut ep0, slot, setup(0x80, 6, 0x0100, 0, 8), Some((buf, 8))) {
            let got = unsafe { read_volatile((buf + 7) as *const u8) } as u32;
            if got != mps0 && matches!(got, 16 | 32 | 64) {
                mps0 = got;
                unsafe {
                    core::ptr::write_bytes(input as *mut u8, 0, PAGE as usize);
                    let w = |o: u64, v: u32| write_volatile((input + o) as *mut u32, v);
                    w(4, 0b10);
                    w(2 * c + 4, 3 << 1 | 4 << 3 | mps0 << 16);
                }
                self.command(Trb::new(ring::TYPE_EVALUATE_CONTEXT, input, 0, slot << 24))?;
            }
        }

        usbbus::meet(self, &mut ep0, at, slot, buf);
        // The configuration descriptor, with its interfaces and endpoints.
        clear(buf, 255);
        if !self.control(&mut ep0, slot, setup(0x80, 6, 0x0200, 0, 255), Some((buf, 255))) {
            return None;
        }
        let desc = unsafe { core::slice::from_raw_parts(buf as *const u8, 255) };
        usbbus::met(&self.state, at, Some(desc));
        let one = self.wifi.is_none() && !all_but(self.index).any(|x| x.wifi.is_some());
        if let Some(f) = usb::bt::find(desc, speed == hub::HIGH) {
            // MediaTek's sticks have both, and are bought for Wi-Fi; the
            // cards in PCs may have the same number, for Bluetooth alone.
            let id = self.numbers(&mut ep0, slot, buf + 2048);
            let both = id.and_then(|id| Some((id, wifi::driven(id.0, id.1)?))).filter(|_| one);
            if let Some((id, kind)) = both {
                // Too much for one byte's length.
                clear(buf, 1024);
                if self.control(&mut ep0, slot, setup(0x80, 6, 0x0200, 0, 1024), Some((buf, 1024))) {
                    let desc = unsafe { core::slice::from_raw_parts(buf as *const u8, 1024) };
                    if wifi::ends(kind, desc).is_some() {
                        return self.wifi(frames, at, slot, id, kind, input, ep0, buf, desc);
                    }
                }
            }
            self.radio(frames, at, slot, f, input, ep0, buf)?;
            found.radios += 1;
            return Some(());
        }
        let id = self.maker(&mut ep0, slot, buf, desc);
        let mut chip = self.chip(id, buf);
        if let Some(id) = id {
            if let Some(maker) = jinxed::wifi::unknown::usb(id.0, id.1) {
                let _ = core::fmt::Write::write_fmt(
                    &mut crate::serial::Serial,
                    format_args!("wifi: {maker} {:04x}:{:04x} is not supported yet\n", id.0, id.1),
                );
                // Its slot is kept, so that the settings can name it.
                self.stranger = Some((slot, id, maker));
                return Some(());
            }
            if let Some(kind) = wifi::driven(id.0, id.1).filter(|_| one) {
                return self.wifi(frames, at, slot, id, kind, input, ep0, buf, desc);
            }
        }
        let mut lan = usb::net::find(desc);
        let fast = usb::uas::find(desc, speed, self.streams);
        let known = hub::interface(desc).or(fast.map(|_| (desc[5], hub::Interface::DISK)));
        let inputs = hid::interfaces(desc);
        // A stick or a hub is that; anything else may have inputs.
        let has_inputs = inputs[0].is_some() && !known.is_some_and(|(_, i)| matches!(i.class, Class::Hub | Class::Storage));
        let config = desc[5];
        let own = usb::adapter::pipes(desc).filter(|_| lan.is_none() && known.is_none() && !has_inputs);
        let mut ready = None;
        if own.is_some() && chip.is_none() {
            if let Some((c, a)) = self.realtek(id, speed, &mut ep0, slot, config, buf) {
                (chip, ready) = (Some(c), Some(a));
            }
        }
        if lan.is_none() && chip.is_none() {
            let camera = self.find_video(frames, &mut ep0, slot, buf, speed);
            let sound = self.find_audio(&mut ep0, slot, buf, speed);
            if let Some(config) = sound.map(|f| f.config).or(camera.map(|c| c.0.config)) {
                if !self.control(&mut ep0, slot, setup(0, 9, config as u16, 0, 0), None) {
                    return None;
                }
                // The keys of a headset or a camera, or a keyboard with a
                // sound card in it: both, each with its own buffer.
                let keys = has_inputs.then(|| self.state.page_for(frames, slot)).flatten();
                let keys = keys.and_then(|buf| self.inputs(frames, at, slot, input, &mut ep0, buf, &inputs, found));
                if let Some(c) = camera {
                    self.video(at, slot, c, input, buf);
                }
                // A webcam's microphone is a sound card like others: what is
                // asked of either goes by one of them.
                let last = keys.unwrap_or(1);
                let sound = sound.and_then(|f| self.audio(frames, at, slot, f, last, input, &mut ep0, buf));
                found.sounds += sound.is_some() as u32;
                let video = self.video.as_mut().filter(|_| camera.is_some());
                let has_video = video.is_some();
                let mut ep0 = Some(ep0);
                if let Some(v) = video {
                    v.last = sound.unwrap_or(last);
                    v.ep0 = if sound.is_none() { ep0.take() } else { None };
                }
                if sound.is_some() {
                    self.audio[0].as_mut()?.ep0 = ep0;
                }
                return (has_video || sound.is_some() || keys.is_some()).then_some(());
            }
        }
        if lan.is_none() && known.is_none() && !has_inputs {
            let own = chip.zip(own).map(|(chip, (bulk_in, bulk_out))| {
                usb::net::Found { kind: chip.kind(), config, control: 0, data: 0, setting: 0, mac: 0, bulk_in, bulk_out }
            });
            // CDC is preferred, but for the Realtek chips that are known.
            if ready.is_none() {
                lan = self.find_net(&mut ep0, slot, buf);
                // One that has no such way may try its maker's again.
                self.realtek_failed.take_if(|r| lan.is_none() && Some(*r) == id);
            }
            if let (None, Some(f)) = (lan, own) {
                return self.net(frames, at, slot, f, chip, ready, id, input, ep0, buf);
            }
        }
        // One that is also something else is that if there is a network
        // device already.
        if let Some(f) = lan.filter(|_| known.is_none() && !has_inputs || self.net_free()) {
            return self.net(frames, at, slot, f, None, None, id, input, ep0, buf);
        }
        if known.is_none() && !has_inputs || !self.control(&mut ep0, slot, setup(0, 9, config as u16, 0, 0), None) {
            return None;
        }
        if has_inputs {
            self.inputs(frames, at, slot, input, &mut ep0, buf, &inputs, found)?;
            self.devices.iter_mut().flatten().find(|d| d.slot == slot)?.ep0 = Some(ep0);
            return Some(());
        }
        let (_, iface) = known?;
        // A USB 3 hub's ports say other things: its USB 2 half is used.
        if iface.class == Class::Hub && speed < hub::SUPER {
            return self.hub(frames, at, slot, ep0, buf, found, |x, frames, info| x.open_hub(frames, at, slot, input, buf, iface.endpoint, info));
        }
        if iface.class == Class::Storage {
            // Devices that are not disks as they say cost time at boot:
            // after a few, no more are looked at. After boot, the port's
            // back-off does that.
            if self.bad_probes >= BAD_PROBES_MAX && !self.state.running {
                return None;
            }
            let mut ep0 = Some(ep0);
            let mut kept = None;
            let mut gone = 0;
            if let Some(u) = fast {
                // The setting with the old pipes is the one it starts in.
                let other = u.setting != 0;
                if !other || self.control(ep0.as_mut()?, slot, setup(1, 11, u.setting as u16, u.interface as u16, 0), None) {
                    let pipes = ((u.data_in.dci, u.data_in.mps), (u.data_out.dci, u.data_out.mps));
                    kept = self.disk(frames, at, slot, pipes, Some(u), input, 0, &mut ep0, found);
                }
                // Many disks say they speak UAS and do not do it well: the
                // old way then.
                if kept.is_none() && other {
                    self.control(ep0.as_mut()?, slot, setup(1, 11, 0, u.interface as u16, 0), None);
                    gone = [u.command, u.status, u.data_in, u.data_out].iter().fold(0, |bits, p| bits | 1 << p.dci);
                }
            }
            if let (None, Some((n_in, mps_in)), Some((n_out, mps_out))) = (kept, iface.bulk_in, iface.bulk_out) {
                let pipes = ((n_in as u32 * 2 + 1, mps_in), (n_out as u32 * 2, mps_out));
                kept = self.disk(frames, at, slot, pipes, None, input, gone, &mut ep0, found);
            }
            if kept.is_none() && !self.state.running {
                self.bad_probes += 1;
            }
            return kept;
        }
        None
    }

    /// Tells the controller that the device in `slot` is a hub, and of its
    /// status change endpoint, if it has one and a page is left.
    #[allow(clippy::too_many_arguments)]
    fn open_hub(&mut self, frames: &mut FrameAllocator, at: At, slot: u32, input: u64, buf: u64, endpoint: Option<(u8, u32, u8)>, info: &hub::HubInfo) -> Option<Option<Ear>> {
        let ep = match endpoint {
            Some(e) if e.0 < 16 => self.state.page_for(frames, slot).map(|m| (e, m)),
            _ => None,
        };
        let dci = ep.map_or(1, |((num, _, _), _)| num as u32 * 2 + 1);
        let c = self.ctx;
        unsafe {
            core::ptr::write_bytes(input as *mut u8, 0, PAGE as usize);
            let w = |o: u64, v: u32| write_volatile((input + o) as *mut u32, v);
            w(4, 1 | if ep.is_some() { 1 << dci } else { 0 });
            w(c, at.route | at.speed << 20 | 1 << 26 | dci << 27);
            w(c + 4, at.root << 16 | (info.ports as u32) << 24);
            let think = if at.speed == hub::HIGH { info.think << 16 } else { 0 };
            w(c + 8, at.tt.0 as u32 | (at.tt.1 as u32) << 8 | think);
            if let Some(((_, mps, iv), mem)) = ep {
                let e = c * (dci as u64 + 1);
                w(e, interval(at.speed, iv) << 16);
                w(e + 4, 3 << 1 | 7 << 3 | mps << 16);
                w(e + 8, mem as u32 | 1);
                w(e + 12, (mem >> 32) as u32);
                w(e + 16, mps | mps << 16);
            }
        }
        self.command(Trb::new(ring::TYPE_CONFIGURE_ENDPOINT, input, 0, slot << 24))?;
        Some(ep.map(|((_, mps, _), mem)| Ear {
            dci,
            ring: unsafe { Ring::new(mem as *mut Trb, mem) },
            buf: buf + HUB_REPORT,
            len: Hub::<Xhci>::report_len(info, mps),
            in_flight: usb::InFlight::default(),
        }))
    }
}

impl Bus for Xhci {
    type Ep0 = Ring;
    type Ear = Ear;

    fn label(&self) -> &'static str {
        ""
    }

    fn state(&mut self) -> &mut State {
        &mut self.state
    }

    fn hubs(&mut self) -> &mut [Option<Hub<Xhci>>; MAX_HUBS] {
        &mut self.hubs
    }

    fn root_ports(&self) -> u32 {
        self.ports
    }

    fn root(&self, n: u32) -> u32 {
        rd(self.port(n))
    }

    fn ack(&mut self, n: u32, v: u32) {
        wr(self.port(n), hotplug::ack(v));
    }

    fn reset_root(&mut self, n: u32) -> Reset {
        let p = self.port(n);
        // A USB 3 link that gave up (inactive, compliance) shows nothing until
        // it gets a warm reset.
        if matches!(rd(p) >> 5 & 0xF, 6 | 10) {
            wr(p, 1 << 9 | 1 << 31);
            until(200, || rd(p) & 1 << 19 != 0);
            wr(p, 1 << 9 | 1 << 19 | 1 << 21);
            until(100, || rd(p) & 1 != 0);
        }
        if rd(p) & 1 == 0 {
            return Reset::Nothing;
        }
        // USB 2 ports need a reset to enable the device; USB 3 ones come
        // up enabled.
        if rd(p) & 2 == 0 {
            wr(p, 1 << 9 | 1 << 4);
            if !until(200, || rd(p) & 1 << 21 != 0) {
                return Reset::Nothing;
            }
            wr(p, 1 << 9 | 1 << 21);
            delay(20);
            if rd(p) & 2 == 0 {
                return Reset::Nothing;
            }
        }
        Reset::Speed((rd(p) >> 10) & 0xF)
    }

    fn control(&mut self, ep0: &mut Ring, slot: u32, packet: u64, data: Option<(u64, u16)>) -> bool {
        self.control_and(ep0, slot, packet, data, |_| {})
    }

    fn attach(&mut self, frames: &mut FrameAllocator, at: At, found: &mut Found) -> Option<()> {
        let slot = self.command(Trb::new(ring::TYPE_ENABLE_SLOT, 0, 0, 0))?.slot();
        if !self.state.slots.take(slot, at.root, at.route, at.depth) {
            // Not a slot jinxed can keep: given back as it is.
            self.command(Trb::new(TYPE_DISABLE_SLOT, 0, 0, slot << 24));
            return None;
        }
        let kept = self.attach_slot(frames, at, slot, found);
        match kept {
            // Of no driver, but named in the settings.
            Some(()) if self.stranger.is_some_and(|s| s.0 == slot) => {}
            Some(()) => usbbus::met(&self.state, at, None),
            None => self.drop_slot(frames, slot),
        }
        kept
    }

    fn drop_slot(&mut self, frames: &mut FrameAllocator, slot: u32) {
        for d in self.devices.iter_mut() {
            if d.as_ref().is_some_and(|d| d.slot == slot) {
                if let Some(d) = d.take() {
                    input::detach(d.input, sched::now_ms());
                }
            }
        }
        for d in self.disks.iter_mut() {
            if d.as_ref().is_some_and(|d| d.wires.slot == slot) {
                *d = None;
            }
        }
        for h in self.hubs.iter_mut() {
            if h.as_ref().is_some_and(|h| h.slot == slot) {
                *h = None;
            }
        }
        if self.net.as_ref().is_some_and(|n| n.slot == slot) {
            self.net = None;
        }
        if self.radio.take_if(|r| r.slot == slot).is_some() {
            crate::bluetooth::unplugged();
        }
        if self.wifi.take_if(|w| w.slot == slot).is_some() {
            // It may have been starting; no card inside does meanwhile.
            crate::air::packed();
        }
        self.stranger.take_if(|s| s.0 == slot);
        for a in self.audio.iter_mut() {
            if a.as_ref().is_some_and(|a| a.slot == slot) {
                *a = None;
            }
        }
        self.video.take_if(|v| v.slot == slot);
        let done = self.command(Trb::new(TYPE_DISABLE_SLOT, 0, 0, slot << 24)).is_some();
        // A slot the controller still has keeps its context where it was.
        if done {
            unsafe { write_volatile((self.dcbaa + 8 * slot as u64) as *mut u64, 0) };
        }
        let mut kept = 0;
        self.state.slots.release(slot, |p| {
            if done {
                frames.free(p);
            } else {
                kept += 1;
            }
        });
        self.state.leaked += kept;
    }

    fn start_new(&mut self) {
        for d in self.devices.iter_mut().flatten().filter(|d| d.in_flight.none()) {
            queue_report(&self.db, d);
        }
        for h in self.hubs.iter_mut().flatten().filter(|h| h.ear.in_flight.none() && !h.dead) {
            queue_hub(&self.db, h.slot, &mut h.ear);
        }
    }
}

impl Xhci {
    /// One event for the inputs: true if something came of it.
    fn handle(&mut self, t: Trb, now: u64) -> bool {
        if t.kind() == ring::TYPE_PORT_CHANGE {
            self.state.port_event = true;
            // A device came or went: no key stays held down.
            for d in self.devices.iter_mut().flatten() {
                input::release(d.input, now);
            }
            return true;
        }
        if t.kind() != ring::TYPE_TRANSFER_EVENT {
            return false;
        }
        if let Some(h) = self.hubs.iter_mut().flatten().find(|h| h.slot == t.slot() && h.ear.dci == t.endpoint()) {
            if !h.ear.in_flight.ends(t.param) || h.dead {
                return false;
            }
            if t.code() == 1 || t.code() == 13 {
                let got = h.ear.len.saturating_sub(t.status & 0xFF_FFFF).min(2) as usize;
                self.state.hub_event |= h.said(unsafe { core::slice::from_raw_parts(h.ear.buf as *const u8, got) });
                queue_hub(&self.db, h.slot, &mut h.ear);
            } else {
                // Stalled or gone: its ports are not looked at again.
                h.dead = true;
                self.state.hub_event = true;
            }
            return false;
        }
        if let Some(n) = self.net.as_mut().filter(|n| n.slot == t.slot()) {
            n.handle(t, now);
            return false;
        }
        if let Some(r) = self.radio.as_mut().filter(|r| r.slot == t.slot()) {
            r.handle(t);
            return false;
        }
        if let Some(w) = self.wifi.as_mut().filter(|w| w.slot == t.slot()) {
            w.handle(&t);
            return false;
        }
        let Some(d) = self.devices.iter_mut().flatten().find(|d| d.slot == t.slot() && d.dci == t.endpoint()) else {
            if let Some(a) = self.audio.iter_mut().flatten().find(|a| a.slot == t.slot()) {
                a.handle(self.db, t, now);
            }
            if let Some(v) = self.video.as_mut().filter(|v| v.slot == t.slot()) {
                v.handle(t, now);
            }
            return false;
        };
        if !d.in_flight.ends(t.param) {
            return false;
        }
        if t.code() != 1 && t.code() != 13 {
            // Stalled, unplugged or broken: let go of the keys.
            input::release(d.input, now);
        } else {
            let got = d.len.saturating_sub(t.status & 0xFF_FFFF) as usize;
            // SAFETY: its own part of the device's page, `len` bytes.
            input::report(d.input, unsafe { core::slice::from_raw_parts(d.buf as *const u8, got) }, now);
        }
        queue_report(&self.db, d);
        true
    }
}

/// From the timer, every tick: the reports that came.
pub fn tick(now: u64) {
    let mut any = false;
    for x in all() {
        while let Some(t) = x.events.next() {
            any |= x.handle(t, now);
        }
        wr64(x.ir + 0x18, x.events.dequeue());
        x.look(crate::process::frames(), now);
        x.start_disks(crate::process::frames(), now);
        x.show_lights();
        x.radio_tick(now);
    }
    if any {
        sched::wake_key();
    }
}

/// Polls (about 0.1 ms each) every wait on the controllers took so far.
pub fn polls() -> u64 {
    all().map(|x| x.total).sum()
}

/// The disk at place `i`, if there is one.
pub fn disk_at(i: usize) -> Option<UsbDisk> {
    all().find_map(|x| UsbDisk::new(i, &x.disks.get(i)?.as_ref()?.unit))
}

/// Whether place `i` for a disk is taken.
pub fn has_disk(i: usize) -> bool {
    all().any(|x| x.disks[i].is_some())
}

/// Runs `f` with disk `gen` at place `i`, taken out while it runs. None if
/// it is not there: taken out, or another plugged in in its place.
pub fn with_disk<R>(i: usize, gen: u32, f: impl FnOnce(&mut Unit, &mut dyn Bulk) -> R) -> Option<R> {
    let (x, mut d) = all().find_map(|x| x.disks.get_mut(i)?.take_if(|d| d.unit.gen == gen).map(|d| (x, d)))?;
    let r = f(&mut d.unit, &mut Open(x, &mut d.wires));
    x.disks[i] = Some(d);
    wr64(x.ir + 0x18, x.events.dequeue());
    Some(r)
}

/// A disk in use, with its controller.
struct Open<'a>(&'a mut Xhci, &'a mut Wires);

impl Bulk for Open<'_> {
    fn bulk(&mut self, into: bool, bufs: &[u64], len: u32, ms: u32) -> Result<u32, Fault> {
        let r = self.0.bulk(self.1, into, bufs, len, ms);
        r.map_err(|code| if code == STALL { Fault::Stall } else { Fault::Lost })
    }

    fn unstall(&mut self, into: bool) -> bool {
        self.0.unstall(self.1, into)
    }

    fn polls(&self) -> u32 {
        self.0.polls
    }

    fn patience(&self) -> u32 {
        self.0.state.patience()
    }

    fn hot(&self) -> bool {
        self.0.state.hot
    }

    fn uas(&mut self, page: u64, bufs: &[u64; DATA_PAGES], cdb: &[u8], data: Option<(bool, u32)>, ms: u32) -> Option<(Outcome, u32)> {
        self.0.uas(self.1, page, bufs, cdb, data, ms)
    }
}
