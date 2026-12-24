//! USB through an xHCI controller: keyboards and mice in the boot protocol,
//! on the root ports or behind USB 2 hubs, and USB disks and sticks (mass
//! storage, `jinxed::usb::msc`), up to 64 KiB at a time through pages of
//! their own; one network device (`net`), and sound cards (`audio`).
//! Keyboards, mice and hubs plugged in after boot, into the PC's own ports
//! or a hub's, are taken when the timer sees the port change (a hub says so
//! on its status change endpoint), and let go of when unplugged (their slot
//! and pages given back); so are USB disks (each with its own number, never
//! taken for one plugged in before in its place).
//! The controller is set up at boot; then the timer reads its event ring
//! every tick (no interrupts) and the reports become PS/2 scancodes and mouse
//! packets in the usual queues (`jinxed::usb::hid`), so jyu, jsh and the
//! desktop need no change.

use core::fmt::Write;
use core::ptr::{addr_of_mut, read_volatile, write_volatile};

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{device_memory_ok, MemRegion, PAGE};
use jinxed::storage::scsi::{self, Outcome};
use jinxed::usb::hotplug::{self, Action, Slots};
use jinxed::usb::hub::{self, Class};
use jinxed::usb::{self, hid, msc, uas::Uas};
use jinxed::usb::ring::{self, Events, Ring, Trb};

use crate::arch::{irq, outb};
use crate::{mmio, pci, sched};

pub mod audio;
pub mod net;
mod uas;

const MAX_DEVICES: usize = 8;
/// Hubs whose ports are watched after boot.
const MAX_HUBS: usize = 4;
/// Where a hub's status change report goes in its page.
const HUB_REPORT: u64 = 0x800;
/// Looks at a hub's ports, or the hub, in a row that found nothing to do:
/// past this, the hub is no longer watched.
const NOISE_MAX: u32 = 16;
/// Ports a hub can have, and one: port numbers index its tables.
const HUB_PORTS: usize = hub::MAX_PORTS as usize + 1;
/// USB disks jinxed keeps.
pub const MAX_DISKS: usize = 4;
/// Where in a disk's page the command goes, and the status comes.
const CBW_AT: u64 = 0;
const CSW_AT: u64 = 0x100;
/// Most bytes one command moves, and the pages they go through.
pub const MANY: usize = 65536;
const DATA_PAGES: usize = MANY / PAGE as usize;
const _: () = assert!(PAGE == ring::PART as u64);
/// A transfer that takes more polls than this (about 100 ms) is slow; a
/// disk slow this many times before it is kept is given up, as is probing
/// USB disks after this many did not answer as disks should.
const SLOW_POLLS: u32 = 1000;
const SLOW_MAX: u32 = 8;
const BAD_PROBES_MAX: u32 = 2;
const TYPE_DISABLE_SLOT: u32 = 10;
/// Events the controller has room for.
const EVENT_PAGES: u64 = 4;
const EVENTS: usize = EVENT_PAGES as usize * ring::LEN;
/// Root ports whose failures are counted (others get no back-off).
const MAX_PORTS: usize = 64;
/// How long jinxed waits for the controller or a device, at boot and for
/// a disk; and for what is plugged in later, from the timer, where every
/// wait stops everything else.
const WAIT_MS: u32 = 500;
const WAIT_HOT_MS: u32 = 100;
/// The same for a disk in use: sticks stop to erase, hard disks to spin
/// up, and to write out what they hold.
const WAIT_KEPT_MS: u32 = 10_000;
const WAIT_SYNC_MS: u32 = 30_000;
/// How often, in ms, and how many times a disk that was plugged in and is
/// still starting is asked again.
const START_EVERY: u64 = 1000;
const START_TRIES: u32 = 30;
/// Pages kept because the controller did not say it was done with a
/// slot: past this, nothing more is plugged in until reboot.
const LEAK_MAX: u32 = 64;
/// A transfer the endpoint stalled.
const STALL: u32 = 6;
/// Key repeat, as a PS/2 keyboard does it.
const REPEAT_AFTER: u64 = 500;
const REPEAT_EVERY: u64 = 33;

struct Device {
    kind: Class,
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

/// A hub watched after boot: where it is, its endpoint 0, and its status
/// change endpoint (interrupt IN, one bit a port).
struct Hub {
    slot: u32,
    at: At,
    ports: u8,
    /// Out while the timer talks to the hub: its status change endpoint
    /// stays where `handle` finds it.
    ep0: Option<Ring>,
    buf: u64,
    dci: u32,
    ring: Ring,
    len: u32,
    in_flight: usb::InFlight,
    /// Ports it said changed, not yet looked at; and the hub itself.
    changed: u16,
    itself: bool,
    /// It did not answer: its ports are no longer looked at.
    dead: bool,
    /// Attaches in a row on each port that took nothing, and until when
    /// the port is left alone (but for what is taken out of it).
    fails: [u32; HUB_PORTS],
    quiet_until: [u64; HUB_PORTS],
    /// Looks in a row that found nothing to do.
    noise: u32,
}

/// What looking at a hub's port came to.
#[derive(Default)]
struct Look {
    attached: bool,
    dead: bool,
    /// An attach was tried: whether it took something `light`.
    tried: Option<bool>,
    /// Nothing to do: no change the hub could clear, nothing unplugged.
    noise: bool,
}

/// A USB disk: its bulk endpoints and their rings, its pages, and the tag
/// of its last command.
struct Disk {
    /// Which disk this is, of all plugged in since boot.
    gen: u32,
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
    page: u64,
    data: [u64; DATA_PAGES],
    tag: u32,
    is: scsi::Disk,
    /// It speaks UAS, not the bulk-only transport.
    uas: Option<uas::Wire>,
    /// Transfers that were slow, while it was not kept.
    slow: u32,
    /// Files on it are in use: it may take its time.
    kept: bool,
    /// It is starting, and no disk yet: how many more times it is asked,
    /// and when next.
    starting: Option<(u32, u64)>,
    /// A transfer did not end, or the disk was too slow: it is not used
    /// again.
    failed: bool,
}

/// A bulk endpoint, for the controller: `start` is its ring, or what lists
/// its streams.
struct Pipe {
    dci: u32,
    mps: u32,
    burst: u32,
    start: u64,
    streams: bool,
}

impl Pipe {
    fn plain(dci: u32, mps: u32, ring: &Ring) -> Pipe {
        Pipe { dci, mps, burst: 0, start: ring.phys() | 1, streams: false }
    }
}

impl Disk {
    /// The last transfer took `polls`. A slow one counts against a disk that
    /// is not kept.
    fn took(&mut self, polls: u32) {
        if polls > SLOW_POLLS && !self.kept {
            self.slow += 1;
            if self.slow >= SLOW_MAX {
                self.failed = true;
            }
        }
    }
}

struct Xhci {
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
    hubs: [Option<Hub>; MAX_HUBS],
    net: Option<net::Net>,
    /// Sound cards, the last one plugged in first.
    audio: [Option<audio::Audio>; audio::MAX],
    /// `total` when the network device was first asked something.
    net_from: u64,
    /// A hub said some of its ports changed.
    hub_event: bool,
    /// Set once boot is done: events for keyboards and mice that come
    /// while a disk is read are handled as the timer would.
    running: bool,
    /// How many polls the last `wait` took, and all of them.
    polls: u32,
    total: u64,
    /// USB disks that were looked at at boot and not kept.
    bad_probes: u32,
    /// The number the next disk gets: a disk plugged in where another was
    /// is never taken for it.
    next_gen: u32,
    ports: u32,
    /// The root port and pages of each slot in use.
    slots: Slots,
    /// A root port changed: the timer looks at them.
    port_event: bool,
    /// Something is being plugged in from the timer: shorter waits.
    hot: bool,
    /// Attaches in a row that failed on each root port, and until when
    /// the port is left alone.
    fails: [u32; MAX_PORTS],
    quiet_until: [u64; MAX_PORTS],
    leaked: u32,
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
    pub hubs: u32,
    pub disks: u32,
    pub sounds: u32,
}

/// What a root port change came to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Plugged {
    Nothing,
    Attached,
    /// The port waits after failures; looked at again later.
    Later,
}

/// Where a device is: the root port it is under, its route string and
/// tier (0 on a root port), its speed, and the TT it talks through.
#[derive(Clone, Copy)]
struct At {
    root: u32,
    route: u32,
    depth: u32,
    speed: u32,
    tt: (u8, u8),
}

/// Finds the first xHCI controller, sets it up and the keyboards and mice
/// on its ports. None if there is none or it does not answer.
pub fn init(frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<Found> {
    let dev = pci::devices().find(|d| d.class() == (0x0C, 0x03, 0x30))?;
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
    delay(50);

    let mut x = Xhci {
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
        audio: [const { None }; audio::MAX],
        net_from: 0,
        hub_event: false,
        running: false,
        polls: 0,
        total: 0,
        bad_probes: 0,
        next_gen: 1,
        ports,
        slots: Slots::new(),
        port_event: false,
        hot: false,
        fails: [0; MAX_PORTS],
        quiet_until: [0; MAX_PORTS],
        leaked: 0,
    };
    let mut found = Found { ports, keyboards: 0, mice: 0, hubs: 0, disks: 0, sounds: 0 };
    for port in 1..=ports {
        if let Some(speed) = x.reset_root(port) {
            x.attach(frames, At { root: port, route: 0, depth: 0, speed, tt: (0, 0) }, &mut found);
        }
    }
    for d in x.devices.iter_mut().flatten() {
        queue_report(&x.db, d);
    }
    for h in x.hubs.iter_mut().flatten() {
        queue_hub(&x.db, h);
    }
    if let Some(n) = x.net.as_mut() {
        n.start(x.db);
    }
    // What boot saw is done with: later changes are new. A port with
    // something on it that jinxed has no slot for (plugged in while boot
    // looked at the others, or not taken) keeps its connect change, so the
    // timer looks at it once.
    for n in 1..=ports {
        let p = x.port(n);
        let v = rd(p);
        if v & hotplug::CONNECTED != 0 && x.slots.on_root(n).is_none() {
            wr(p, hotplug::ack(v) & !hotplug::CONNECT_CHANGE);
            x.port_event = true;
        } else {
            wr(p, hotplug::ack(v));
        }
    }
    x.running = true;
    unsafe { *addr_of_mut!(XHCI) = Some(x) };
    Some(found)
}

fn queue_report(db: &u64, d: &mut Device) {
    let at = d.ring.push(Trb::new(ring::TYPE_NORMAL, d.buf, d.len, 1 << 5 | 1 << 2));
    d.in_flight.queued(at);
    wr(db + 4 * d.slot as u64, d.dci);
}

fn queue_hub(db: &u64, h: &mut Hub) {
    let at = h.ring.push(Trb::new(ring::TYPE_NORMAL, h.buf + HUB_REPORT, h.len, 1 << 5 | 1 << 2));
    h.in_flight.queued(at);
    wr(db + 4 * h.slot as u64, h.dci);
}

/// xHCI's interval for an interrupt endpoint (2^n x 125 us) from the
/// descriptor's: full and low speed give frames.
fn interval(speed: u32, interval: u8) -> u32 {
    match speed {
        hub::HIGH.. => (interval.clamp(1, 16) - 1) as u32,
        _ => (31 - ((interval.max(1) as u32) * 8).leading_zeros()).clamp(3, 10),
    }
}

/// Where a device is, for the log: its root port, then the hub ports on
/// its way ("5.2.4").
struct Place(u32, u32, u32);

impl core::fmt::Display for Place {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "{}", self.0)?;
        for t in 0..self.2.min(hub::MAX_DEPTH) {
            write!(f, ".{}", self.1 >> (4 * t) & 0xF)?;
        }
        Ok(())
    }
}

/// ", n disks" for the log, when there are some.
struct Disks(u32);

impl core::fmt::Display for Disks {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        if self.0 > 0 {
            write!(f, ", {} disks", self.0)?;
        }
        Ok(())
    }
}

/// Clears the first `n` bytes of `buf`, so that a device that sends fewer
/// than asked leaves zeros, not what an earlier read left.
fn clear(buf: u64, n: usize) {
    unsafe { core::ptr::write_bytes(buf as *mut u8, 0, n) };
}

/// A setup packet: request type, request, value, index, length.
fn setup(kind: u8, request: u8, value: u16, index: u16, len: u16) -> u64 {
    kind as u64 | (request as u64) << 8 | (value as u64) << 16 | (index as u64) << 32 | (len as u64) << 48
}

/// An endpoint's context index and packet size.
type Pair = (u32, u32);

/// A disk being looked at: what `scsi::identify` asks goes to it.
struct Probe<'a> {
    x: &'a mut Xhci,
    d: &'a mut Disk,
}

impl scsi::Unit for Probe<'_> {
    fn ask(&mut self, cdb: &[u8], out: &mut [u8]) -> Result<(), Outcome> {
        let data = (!out.is_empty()).then_some((true, out.len() as u32));
        if self.d.uas.is_some() {
            let n = (self.x.uas(self.d, cdb, data)? as usize).min(out.len());
            out[n..].fill(0);
            // SAFETY: as below.
            unsafe { core::ptr::copy_nonoverlapping(self.d.data[0] as *const u8, out.as_mut_ptr(), n) };
            return Ok(());
        }
        let r = self.x.scsi(self.d, cdb, data);
        // SAFETY: the disk's first data page; answers are far shorter.
        unsafe { core::ptr::copy_nonoverlapping(self.d.data[0] as *const u8, out.as_mut_ptr(), out.len()) };
        r.map_err(|_| Outcome::Failed)
    }

    fn pause(&mut self, starting: bool) -> bool {
        // From the timer, `start_disks` asks again later.
        if starting && self.x.hot {
            return false;
        }
        delay(100);
        !self.d.failed
    }
}

impl Xhci {
    fn port(&self, n: u32) -> u64 {
        self.op + 0x400 + 0x10 * (n as u64 - 1)
    }

    /// How long a command or a device jinxed does not know well may take.
    fn patience(&self) -> u32 {
        if self.hot { WAIT_HOT_MS } else { WAIT_MS }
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
                if self.running {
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
        wr64(self.ir + 0x18, self.events.dequeue());
        got
    }

    fn command(&mut self, trb: Trb) -> Option<Trb> {
        let at = self.commands.push(trb);
        wr(self.db, 0);
        match self.wait(self.patience(), None, |t| t.kind() == ring::TYPE_COMMAND_DONE && t.param == at) {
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

    /// A control transfer on endpoint 0 of `slot`; `data` (address,
    /// length) is read from the device for requests with bit 7 set.
    fn control(&mut self, ep0: &mut Ring, slot: u32, packet: u64, data: Option<(u64, u16)>) -> bool {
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
        self.wait(self.patience(), None, |t| {
            let good = t.code() == 1 || t.code() == 13;
            t.kind() == ring::TYPE_TRANSFER_EVENT && (t.param == at || early.contains(&t.param) && !good)
        })
        .is_some_and(|t| t.code() == 1 || t.code() == 13)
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
            // Bulk IN is type 6, bulk OUT type 2.
            for p in pipes {
                let e = c * (p.dci as u64 + 1);
                let kind = if p.dci & 1 == 1 { 6 } else { 2 };
                // Streams: a plain list of 4.
                w(e, if p.streams { 1 << 15 | 1 << 10 } else { 0 });
                w(e + 4, 3 << 1 | kind << 3 | p.burst << 8 | p.mps << 16);
                w(e + 8, p.start as u32);
                w(e + 12, (p.start >> 32) as u32);
                w(e + 16, 512);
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
        let free = self.disks.iter().position(|d| d.is_none())?;
        let ((dci_in, mps_in), (dci_out, mps_out)) = pipes;
        let (mem_in, mem_out, page) = (self.page_for(frames, slot)?, self.page_for(frames, slot)?, self.page_for(frames, slot)?);
        let mut data = [0; DATA_PAGES];
        for p in data.iter_mut() {
            *p = self.page_for(frames, slot)?;
        }
        let ring_in = unsafe { Ring::new(mem_in as *mut Trb, mem_in) };
        let ring_out = unsafe { Ring::new(mem_out as *mut Trb, mem_out) };
        let wire = match fast {
            Some(u) => {
                let (command, status) = (self.page_for(frames, slot)?, self.page_for(frames, slot)?);
                let w = unsafe { uas::Wire::new(u, Ring::new(command as *mut Trb, command), Ring::new(status as *mut Trb, status)) };
                self.bulk_pipes(at, slot, input, gone, &w.pipes(page, &ring_in, &ring_out))?;
                Some(w)
            }
            None => {
                self.bulk_pipes(at, slot, input, gone, &[Pipe::plain(dci_in, mps_in, &ring_in), Pipe::plain(dci_out, mps_out, &ring_out)])?;
                None
            }
        };
        let mut d = Disk {
            gen: 0,
            slot,
            root: at.root,
            ep0: ep0.take()?,
            dci_in,
            dci_out,
            ring_in,
            ring_out,
            mps_in,
            mps_out,
            page,
            data,
            tag: 0,
            is: scsi::Disk::NONE,
            uas: wire,
            slow: 0,
            kept: false,
            starting: None,
            failed: false,
        };
        match scsi::identify(&mut Probe { x: self, d: &mut d }, fast.is_none()) {
            Ok(is) => {
                d.is = is;
                found.disks += 1;
            }
            Err(Outcome::NotReady) if !d.failed => d.starting = Some((START_TRIES, 0)),
            Err(_) => {
                *ep0 = Some(d.ep0);
                return None;
            }
        }
        d.gen = self.next_gen;
        self.next_gen = self.next_gen.wrapping_add(1).max(1);
        self.disks[free] = Some(d);
        Some(())
    }

    /// Asks a disk that was starting whether it is ready, one a tick.
    fn start_disks(&mut self, frames: &mut FrameAllocator, now: u64) {
        let due = |d: &Option<Disk>| d.as_ref().and_then(|d| d.starting).filter(|&(_, at)| now >= at);
        let Some((i, (left, _))) = self.disks.iter().enumerate().find_map(|(i, d)| Some((i, due(d)?))) else { return };
        let Some(mut d) = self.disks[i].take() else { return };
        let (slot, simple) = (d.slot, d.uas.is_none());
        self.hot = true;
        let r = scsi::identify(&mut Probe { x: self, d: &mut d }, simple);
        self.hot = false;
        let gone = match r {
            Ok(is) => {
                (d.is, d.starting) = (is, None);
                let _ = writeln!(crate::serial::Serial, "usb: {} has started", NAMES[i]);
                false
            }
            Err(Outcome::NotReady) if left > 0 && !d.failed => {
                d.starting = Some((left - 1, now + START_EVERY));
                false
            }
            Err(_) => true,
        };
        self.disks[i] = Some(d);
        if gone {
            self.drop_slot(frames, slot);
        }
    }

    /// Has disk `d` write out what it holds.
    fn flush(&mut self, d: &mut Disk) -> Result<(), ()> {
        if d.uas.is_some() {
            return match self.uas(d, &msc::SYNC_CACHE, None) {
                Ok(_) | Err(Outcome::Refused) => Ok(()),
                Err(_) => Err(()),
            };
        }
        for _ in 0..scsi::TRIES {
            if self.scsi(d, &msc::SYNC_CACHE, None).is_ok() {
                return Ok(());
            }
            // SAFETY: the disk's first data page; what it does not send is
            // zeros.
            unsafe { core::ptr::write_bytes(d.data[0] as *mut u8, 0, 18) };
            let _ = self.scsi(d, &msc::REQUEST_SENSE, Some((true, 18)));
            if d.failed {
                break;
            }
            match scsi::unflushed(unsafe { core::slice::from_raw_parts(d.data[0] as *const u8, 18) }) {
                Outcome::Good | Outcome::Refused => return Ok(()),
                Outcome::Again => delay(100),
                _ => break,
            }
        }
        Err(())
    }

    /// One bulk transfer of `len` bytes on disk `d`, over `bufs` (pages, but
    /// for a short one), for up to about `ms`: the bytes moved, or the
    /// completion code (0: it did not end).
    fn bulk(&mut self, d: &mut Disk, into: bool, bufs: &[u64], len: u32, ms: u32) -> Result<u32, u32> {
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
        d.took(self.polls);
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
    fn unstall(&mut self, d: &mut Disk, into: bool) -> bool {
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

    /// SCSI command `cdb` on disk `d`, with `data` (read from the disk,
    /// length) in its data pages. Err if it failed; a transfer that did not end
    /// marks the disk failed.
    fn scsi(&mut self, d: &mut Disk, cdb: &[u8], data: Option<(bool, u32)>) -> Result<(), ()> {
        if d.failed {
            return Err(());
        }
        if d.uas.is_some() {
            let n = self.uas(d, cdb, data).map_err(|_| ())?;
            return if n == data.map_or(0, |d| d.1) { Ok(()) } else { Err(()) };
        }
        d.tag = d.tag.wrapping_add(1);
        let (into, len) = data.unwrap_or((false, 0));
        let cbw = msc::cbw(d.tag, len, into, cdb);
        let ms = self.how_long(d, cdb);
        let data = d.data;
        unsafe {
            core::ptr::copy_nonoverlapping(cbw.as_ptr(), (d.page + CBW_AT) as *mut u8, cbw.len());
            core::ptr::write_bytes((d.page + CSW_AT) as *mut u8, 0, msc::CSW_LEN);
        }
        // A device may stall the data (a sector it cannot read) or the
        // status: the endpoint is cleared and the status read (again).
        let ok = 'x: {
            if self.bulk(d, false, &[d.page + CBW_AT], msc::CBW_LEN as u32, ms).is_err() {
                break 'x false;
            }
            let mut short = false;
            if len > 0 {
                match self.bulk(d, into, &data, len, ms) {
                    Ok(n) => short = n != len,
                    Err(STALL) if self.unstall(d, into) => short = true,
                    Err(_) => break 'x false,
                }
            }
            let csw = match self.bulk(d, true, &[d.page + CSW_AT], msc::CSW_LEN as u32, ms) {
                Err(STALL) if self.unstall(d, true) => self.bulk(d, true, &[d.page + CSW_AT], msc::CSW_LEN as u32, ms),
                r => r,
            };
            if csw != Ok(msc::CSW_LEN as u32) {
                break 'x false;
            }
            // Fewer bytes than asked: the command failed, whatever the
            // status says.
            if short {
                let tag = d.tag;
                return match msc::csw(unsafe { core::slice::from_raw_parts((d.page + CSW_AT) as *const u8, msc::CSW_LEN) }, tag) {
                    msc::Status::Lost => {
                        d.failed = true;
                        Err(())
                    }
                    _ => Err(()),
                };
            }
            !d.failed
        };
        let csw = unsafe { core::slice::from_raw_parts((d.page + CSW_AT) as *const u8, msc::CSW_LEN) };
        match (ok, msc::csw(csw, d.tag)) {
            (true, msc::Status::Passed) => Ok(()),
            (true, msc::Status::Failed) => Err(()),
            _ => {
                d.failed = true;
                Err(())
            }
        }
    }

    /// Resets root port `n` if something is plugged in; its speed.
    fn reset_root(&mut self, n: u32) -> Option<u32> {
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
        Some((rd(p) >> 10) & 0xF)
    }

    /// Addresses the device at `at` (its port just reset), and keeps it if
    /// it is a boot keyboard or mouse; a hub's devices are attached in turn.
    fn attach(&mut self, frames: &mut FrameAllocator, at: At, found: &mut Found) -> Option<()> {
        let slot = self.command(Trb::new(ring::TYPE_ENABLE_SLOT, 0, 0, 0))?.slot();
        if !self.slots.take(slot, at.root, at.route, at.depth) {
            // Not a slot jinxed can keep: given back as it is.
            self.command(Trb::new(TYPE_DISABLE_SLOT, 0, 0, slot << 24));
            return None;
        }
        let kept = self.attach_slot(frames, at, slot, found);
        if kept.is_none() {
            self.drop_slot(frames, slot);
        }
        kept
    }

    /// A page for slot `slot`, given back with it.
    fn page_for(&mut self, frames: &mut FrameAllocator, slot: u32) -> Option<u64> {
        let p = page(frames)?;
        if self.slots.page(slot, p) {
            Some(p)
        } else {
            frames.free(p);
            None
        }
    }

    /// Lets go of slot `slot`: what it held stops, the controller forgets
    /// it, and its pages are free again (kept if the controller did not
    /// say it is done with them).
    fn drop_slot(&mut self, frames: &mut FrameAllocator, slot: u32) {
        for d in self.devices.iter_mut() {
            if d.as_ref().is_some_and(|d| d.slot == slot) {
                if let Some(d) = d.as_mut() {
                    release(d);
                }
                *d = None;
            }
        }
        for d in self.disks.iter_mut() {
            if d.as_ref().is_some_and(|d| d.slot == slot) {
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
        for a in self.audio.iter_mut() {
            if a.as_ref().is_some_and(|a| a.slot == slot) {
                *a = None;
            }
        }
        let done = self.command(Trb::new(TYPE_DISABLE_SLOT, 0, 0, slot << 24)).is_some();
        // A slot the controller still has keeps its context where it was.
        if done {
            unsafe { write_volatile((self.dcbaa + 8 * slot as u64) as *mut u64, 0) };
        }
        let mut kept = 0;
        self.slots.release(slot, |p| {
            if done {
                frames.free(p);
            } else {
                kept += 1;
            }
        });
        self.leaked += kept;
    }

    /// Something was plugged into root port `n`, or taken out, or both:
    /// from the timer, at `now`. What came of it.
    fn port_changed(&mut self, frames: &mut FrameAllocator, n: u32, now: u64) -> Plugged {
        let p = self.port(n);
        let v = rd(p);
        if v & hotplug::CHANGES == 0 {
            return Plugged::Nothing;
        }
        let action = hotplug::action(v, self.slots.on_root(n).is_some());
        let k = n as usize - 1;
        let attach = matches!(action, Action::Attach | Action::Again);
        // A port that keeps failing waits its turn, its change kept for
        // then; and after too many pages kept, nothing more is taken.
        if attach && k < MAX_PORTS && now < self.quiet_until[k] {
            while let Some(slot) = self.slots.on_root(n) {
                self.drop_slot(frames, slot);
            }
            return Plugged::Later;
        }
        wr(p, hotplug::ack(v));
        if attach && self.leaked > LEAK_MAX {
            return Plugged::Nothing;
        }
        let mut log = crate::serial::Serial;
        if matches!(action, Action::Detach | Action::Again) {
            while let Some(slot) = self.slots.on_root(n) {
                self.drop_slot(frames, slot);
            }
            let _ = writeln!(log, "usb: port {} unplugged", n);
        }
        if matches!(action, Action::Attach | Action::Again) {
            let before: [bool; MAX_DEVICES] = core::array::from_fn(|i| self.devices[i].is_some());
            let mut found = Found { ports: 0, keyboards: 0, mice: 0, hubs: 0, disks: 0, sounds: 0 };
            self.hot = true;
            if let Some(speed) = self.reset_root(n) {
                let _ = self.attach(frames, At { root: n, route: 0, depth: 0, speed, tt: (0, 0) }, &mut found);
            }
            self.hot = false;
            if k < MAX_PORTS {
                // A hub with nothing on it is not a success: a device
                // that says it is one again and again still backs off.
                self.fails[k] = hotplug::count(self.fails[k], self.quiet_until[k], now, found.light());
                self.quiet_until[k] = now + hotplug::backoff(self.fails[k]);
            }
            self.start_new(&before);
            let _ = write!(log, "usb: port {}: {} keyboards, {} mice, {} hubs", n, found.keyboards, found.mice, found.hubs);
            let _ = writeln!(log, "{}", Disks(found.disks));
            return Plugged::Attached;
        }
        Plugged::Nothing
    }

    fn attach_slot(&mut self, frames: &mut FrameAllocator, at: At, slot: u32, found: &mut Found) -> Option<()> {
        let speed = at.speed;
        let out = self.page_for(frames, slot)?;
        unsafe { write_volatile((self.dcbaa + 8 * slot as u64) as *mut u64, out) };
        let input = self.page_for(frames, slot)?;
        let ep0_mem = self.page_for(frames, slot)?;
        let mut ep0 = unsafe { Ring::new(ep0_mem as *mut Trb, ep0_mem) };
        let c = self.ctx;
        let mut mps0: u32 = match speed {
            hub::SUPER.. => 512,
            hub::HIGH => 64,
            _ => 8,
        };
        unsafe {
            let w = |o: u64, v: u32| write_volatile((input + o) as *mut u32, v);
            w(4, 0b11); // add the slot and endpoint 0
            w(c, at.route | speed << 20 | 1 << 27);
            w(c + 4, at.root << 16);
            w(c + 8, at.tt.0 as u32 | (at.tt.1 as u32) << 8);
            let ep = 2 * c;
            w(ep + 4, 3 << 1 | 4 << 3 | mps0 << 16);
            w(ep + 8, ep0.phys() as u32 | 1);
            w(ep + 12, (ep0.phys() >> 32) as u32);
            w(ep + 16, 8);
        }
        self.command(Trb::new(ring::TYPE_ADDRESS_DEVICE, input, 0, slot << 24))?;
        delay(10);

        let buf = self.page_for(frames, slot)?;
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

        // The configuration descriptor, with its interfaces and endpoints.
        clear(buf, 255);
        if !self.control(&mut ep0, slot, setup(0x80, 6, 0x0200, 0, 255), Some((buf, 255))) {
            return None;
        }
        let desc = unsafe { core::slice::from_raw_parts(buf as *const u8, 255) };
        let mut lan = usb::net::find(desc);
        let fast = usb::uas::find(desc, speed, self.streams);
        let known = hub::interface(desc).or(fast.map(|_| (desc[5], hub::Interface::DISK)));
        if lan.is_none() {
            if let Some(f) = self.find_audio(&mut ep0, slot, buf, speed) {
                if !self.control(&mut ep0, slot, setup(0, 9, f.config as u16, 0, 0), None) {
                    return None;
                }
                // The keys of a headset, or a keyboard with a sound card in
                // it: both, each with its own buffer.
                let keys = known.filter(|k| matches!(k.1.class, Class::Keyboard | Class::Mouse)).and_then(|(_, iface)| {
                    let buf = self.page_for(frames, slot)?;
                    self.hid(frames, at, slot, iface, input, &mut ep0, buf, found)
                });
                let sound = self.audio(frames, at, slot, f, keys.unwrap_or(1), input, ep0, buf);
                found.sounds += sound.is_some() as u32;
                return sound.or(keys.map(|_| ()));
            }
            if known.is_none() {
                lan = self.find_net(&mut ep0, slot, buf);
            }
        }
        // One that is also something else is that if there is a network
        // device already.
        if let Some(f) = lan.filter(|_| known.is_none() || self.net_free()) {
            return self.net(frames, at, slot, f, input, ep0, buf);
        }
        let (config, iface) = known?;
        if !self.control(&mut ep0, slot, setup(0, 9, config as u16, 0, 0), None) {
            return None;
        }
        // A USB 3 hub's ports say other things: its USB 2 half is used.
        if iface.class == Class::Hub && speed < hub::SUPER {
            return self.hub(frames, at, slot, ep0, input, buf, iface.endpoint, found);
        }
        if iface.class == Class::Storage {
            // Devices that are not disks as they say cost time at boot:
            // after a few, no more are looked at. After boot, the port's
            // back-off does that.
            if self.bad_probes >= BAD_PROBES_MAX && !self.running {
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
            if kept.is_none() && !self.running {
                self.bad_probes += 1;
            }
            return kept;
        }
        self.hid(frames, at, slot, iface, input, &mut ep0, buf, found).map(|_| ())
    }

    /// Boot keyboard or mouse `iface` of a configured device; its reports go
    /// to `buf`. The context index of its endpoint.
    #[allow(clippy::too_many_arguments)]
    fn hid(&mut self, frames: &mut FrameAllocator, at: At, slot: u32, iface: hub::Interface, input: u64, ep0: &mut Ring, buf: u64, found: &mut Found) -> Option<u32> {
        let (speed, c) = (at.speed, self.ctx);
        let (num, mps, interval) = iface.endpoint?;
        // Boot protocol, and reports only when something changes.
        let number = iface.number as u16;
        self.control(ep0, slot, setup(0x21, 0x0B, 0, number, 0), None);
        self.control(ep0, slot, setup(0x21, 0x0A, 0, number, 0), None);

        let dci = num as u32 * 2 + 1;
        let ring_mem = self.page_for(frames, slot)?;
        let ring = unsafe { Ring::new(ring_mem as *mut Trb, ring_mem) };
        // xHCI intervals are 2^n x 125 us; full and low speed give frames.
        let xi = self::interval(speed, interval);
        unsafe {
            core::ptr::write_bytes(input as *mut u8, 0, PAGE as usize);
            let w = |o: u64, v: u32| write_volatile((input + o) as *mut u32, v);
            w(4, 1 | 1 << dci);
            w(c, at.route | speed << 20 | dci << 27);
            w(c + 4, at.root << 16);
            w(c + 8, at.tt.0 as u32 | (at.tt.1 as u32) << 8);
            let e = c * (dci as u64 + 1);
            w(e, xi << 16);
            w(e + 4, 3 << 1 | 7 << 3 | mps << 16);
            w(e + 8, ring.phys() as u32 | 1);
            w(e + 12, (ring.phys() >> 32) as u32);
            w(e + 16, mps | mps << 16);
        }
        self.command(Trb::new(ring::TYPE_CONFIGURE_ENDPOINT, input, 0, slot << 24))?;
        let len = mps.clamp(3, 64);
        let kind = iface.class;
        let d = Device { kind, slot, dci, ring, buf, len, prev: [0; 8], held: None, in_flight: usb::InFlight::default() };
        let free = self.devices.iter_mut().find(|d| d.is_none())?;
        *free = Some(d);
        match kind {
            Class::Mouse => {
                found.mice += 1;
                crate::ui::mouse_plugged();
            }
            _ => found.keyboards += 1,
        }
        Some(dci)
    }

    /// A hub in `slot`, configured: tells the controller it is one, powers
    /// its ports, attaches what is plugged into them, and watches them.
    #[allow(clippy::too_many_arguments)]
    fn hub(&mut self, frames: &mut FrameAllocator, at: At, slot: u32, mut ep0: Ring, input: u64, buf: u64, endpoint: Option<(u8, u32, u8)>, found: &mut Found) -> Option<()> {
        // A hub on the last tier has no port a route can name.
        if at.depth >= hub::MAX_DEPTH {
            return None;
        }
        clear(buf, 9);
        if !self.control(&mut ep0, slot, setup(0xA0, 6, 0x2900, 0, 9), Some((buf, 9))) {
            return None;
        }
        let d = unsafe { core::slice::from_raw_parts(buf as *const u8, 9) };
        let info = hub::hub_info(d)?;
        found.hubs += 1;
        // Its status change endpoint, if it has one and a page is left.
        let ep = match endpoint {
            Some(e) if e.0 < 16 => self.page_for(frames, slot).map(|m| (e, m)),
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

        // A request the hub does not finish leaves endpoint 0 stuck: the
        // hub is given up at the first one.
        for port in 1..=info.ports as u16 {
            if !self.control(&mut ep0, slot, setup(0x23, 3, hub::PORT_POWER, port, 0), None) {
                return None;
            }
        }
        delay(info.power_ms.clamp(20, 500) + 100);
        let mut alive = true;
        for port in 1..=info.ports {
            // From here a hub that stops answering keeps the devices it
            // has, and no more are looked for.
            if self.hub_port(frames, at, slot, &mut ep0, buf, port, found).is_err() {
                alive = false;
                break;
            }
        }
        let place = (0..MAX_HUBS).find(|&i| self.hubs[i].is_none());
        if let (true, Some(((_, mps, _), mem)), Some(i)) = (alive, ep, place) {
            let ring = unsafe { Ring::new(mem as *mut Trb, mem) };
            // One bit a port and one for the hub.
            let len = (info.ports as u32 / 8 + 1).max(mps.min(8));
            let mut h = Hub {
                slot,
                at,
                ports: info.ports,
                ep0: Some(ep0),
                buf,
                dci,
                ring,
                len,
                in_flight: usb::InFlight::default(),
                changed: 0,
                itself: false,
                dead: false,
                fails: [0; HUB_PORTS],
                quiet_until: [0; HUB_PORTS],
                noise: 0,
            };
            if self.running {
                queue_hub(&self.db, &mut h);
            }
            self.hubs[i] = Some(h);
        }
        Some(())
    }

    /// Port `port` of the hub at `at` in `slot`: its status and changes.
    fn hub_status(&mut self, ep0: &mut Ring, slot: u32, buf: u64, port: u16) -> Option<(u16, u16)> {
        clear(buf, 4);
        self.control(ep0, slot, setup(0xA3, 0, 0, port, 4), Some((buf, 4))).then(|| unsafe {
            (read_volatile(buf as *const u16), read_volatile((buf + 2) as *const u16))
        })
    }

    /// Resets port `port` of the hub at `at` in `slot`, if something is
    /// plugged into it, and attaches it. Err if the hub stopped answering.
    #[allow(clippy::too_many_arguments)]
    fn hub_port(&mut self, frames: &mut FrameAllocator, at: At, slot: u32, ep0: &mut Ring, buf: u64, port: u8, found: &mut Found) -> Result<(), ()> {
        let p = port as u16;
        let (st, _) = self.hub_status(ep0, slot, buf, p).ok_or(())?;
        if st & hub::CONNECTED == 0 {
            return Ok(());
        }
        if !self.control(ep0, slot, setup(0x23, 3, hub::PORT_RESET, p, 0), None) {
            return Err(());
        }
        // Up to 200 ms for the reset to end.
        let mut now = 0;
        for _ in 0..20 {
            delay(10);
            now = self.hub_status(ep0, slot, buf, p).ok_or(())?.0;
            if now & hub::RESETTING == 0 && now & hub::ENABLED != 0 {
                break;
            }
        }
        for change in [hub::C_PORT_RESET, hub::C_PORT_CONNECTION] {
            if !self.control(ep0, slot, setup(0x23, 1, change, p, 0), None) {
                return Err(());
            }
        }
        if now & hub::RESETTING != 0 || now & hub::ENABLED == 0 {
            return Ok(());
        }
        delay(10);
        let Some(route) = hub::route(at.route, at.depth, port) else { return Ok(()) };
        let speed = hub::port_speed(now);
        let tt = hub::tt(speed, at.speed, slot as u8, port, at.tt);
        let _ = self.attach(frames, At { root: at.root, route, depth: at.depth + 1, speed, tt }, found);
        Ok(())
    }

    /// Starts the keyboards and mice that were not there in `before`.
    fn start_new(&mut self, before: &[bool; MAX_DEVICES]) {
        for (i, d) in self.devices.iter_mut().enumerate() {
            if let (false, Some(d)) = (before[i], d.as_mut()) {
                queue_report(&self.db, d);
            }
        }
    }

    /// Hub `i`, or its port `port` (0: the hub itself), changed: from the
    /// timer, at `now`. The hub stays in `hubs`, so that what its status
    /// change endpoint says meanwhile is kept; only its endpoint 0 is out.
    fn hub_changed(&mut self, frames: &mut FrameAllocator, i: usize, port: u8, now: u64) {
        let Some(h) = self.hubs[i].as_mut() else { return };
        let Some(mut ep0) = h.ep0.take() else { return };
        let (slot, at, buf, k) = (h.slot, h.at, h.buf, port as usize);
        let quiet = now < h.quiet_until[k];
        self.hot = true;
        let look = if port == 0 {
            self.hub_itself(slot, buf, &mut ep0)
        } else {
            self.hub_port_change(frames, slot, at, buf, &mut ep0, port, quiet)
        };
        self.hot = false;
        // Only what is behind the hub can have been let go of.
        let Some(h) = self.hubs[i].as_mut().filter(|h| h.slot == slot) else { return };
        h.ep0 = Some(ep0);
        h.dead |= look.dead;
        if let Some(taken) = look.tried {
            h.fails[k] = hotplug::count(h.fails[k], h.quiet_until[k], now, taken);
            h.quiet_until[k] = now + hotplug::backoff(h.fails[k]);
        }
        h.noise = if look.noise { h.noise + 1 } else { 0 };
        h.dead |= h.noise > NOISE_MAX;
    }

    /// The hub's own changes (local power, over-current): cleared.
    fn hub_itself(&mut self, slot: u32, buf: u64, ep0: &mut Ring) -> Look {
        clear(buf, 4);
        if !self.control(ep0, slot, setup(0xA0, 0, 0, 0, 4), Some((buf, 4))) {
            return Look { dead: true, ..Look::default() };
        }
        let change = unsafe { read_volatile((buf + 2) as *const u16) };
        for f in 0..2u16 {
            if change & 1 << f != 0 && !self.control(ep0, slot, setup(0x20, 1, f, 0, 0), None) {
                return Look { dead: true, ..Look::default() };
            }
        }
        Look { noise: change & 3 == 0, ..Look::default() }
    }

    #[allow(clippy::too_many_arguments)]
    fn hub_port_change(&mut self, frames: &mut FrameAllocator, slot: u32, at: At, buf: u64, ep0: &mut Ring, port: u8, quiet: bool) -> Look {
        let dead = Look { dead: true, ..Look::default() };
        let p = port as u16;
        let Some((st, change)) = self.hub_status(ep0, slot, buf, p) else { return dead };
        for f in hotplug::hub_acks(change) {
            if !self.control(ep0, slot, setup(0x23, 1, f, p, 0), None) {
                return dead;
            }
        }
        let Some(route) = hub::route(at.route, at.depth, port) else { return Look::default() };
        let (root, depth) = (at.root, at.depth + 1);
        let place = Place(root, route, depth);
        let mut log = crate::serial::Serial;
        let mut look = Look { noise: change & 0x1F == 0, ..Look::default() };
        let plugged = change & 1 != 0;
        if (plugged || st & hub::CONNECTED == 0) && self.slots.under(root, route, depth).is_some() {
            while let Some(s) = self.slots.under(root, route, depth) {
                self.drop_slot(frames, s);
            }
            let _ = writeln!(log, "usb: port {} unplugged", place);
            look.noise = false;
        }
        // A port that keeps failing waits its turn.
        if !plugged || st & hub::CONNECTED == 0 || self.leaked > LEAK_MAX || quiet {
            return look;
        }
        let before: [bool; MAX_DEVICES] = core::array::from_fn(|i| self.devices[i].is_some());
        let mut found = Found { ports: 0, keyboards: 0, mice: 0, hubs: 0, disks: 0, sounds: 0 };
        look.dead = self.hub_port(frames, at, slot, ep0, buf, port, &mut found).is_err();
        look.tried = Some(found.light());
        look.attached = true;
        self.start_new(&before);
        let _ = write!(log, "usb: port {}: {} keyboards, {} mice, {} hubs", place, found.keyboards, found.mice, found.hubs);
        let _ = writeln!(log, "{}", Disks(found.disks));
        look
    }
}

/// Lets go of every key a keyboard had down: their breaks go to the
/// queue, and nothing repeats.
fn release(d: &mut Device) {
    if d.kind == Class::Keyboard {
        hid::keys(&d.prev, &[0; 8], &mut irq::push_scancode);
    }
    d.prev = [0; 8];
    d.held = None;
}

impl Found {
    /// Something that costs nothing to plug in again and again.
    fn light(&self) -> bool {
        self.keyboards + self.mice + self.sounds > 0
    }
}

impl Xhci {
    /// One event for the keyboards and mice: true if something came of it.
    fn handle(&mut self, t: Trb, now: u64) -> bool {
        if t.kind() == ring::TYPE_PORT_CHANGE {
            self.port_event = true;
            // A device came or went: no key stays held down.
            for d in self.devices.iter_mut().flatten() {
                release(d);
            }
            return true;
        }
        if t.kind() != ring::TYPE_TRANSFER_EVENT {
            return false;
        }
        if let Some(h) = self.hubs.iter_mut().flatten().find(|h| h.slot == t.slot() && h.dci == t.endpoint()) {
            if !h.in_flight.ends(t.param) || h.dead {
                return false;
            }
            if t.code() == 1 || t.code() == 13 {
                let got = h.len.saturating_sub(t.status & 0xFF_FFFF).min(2) as usize;
                let report = unsafe { core::slice::from_raw_parts((h.buf + HUB_REPORT) as *const u8, got) };
                h.changed |= hotplug::hub_changed(report, h.ports);
                h.itself |= report.first().is_some_and(|b| b & 1 != 0);
                self.hub_event |= h.changed != 0 || h.itself;
                queue_hub(&self.db, h);
            } else {
                // Stalled or gone: its ports are not looked at again.
                h.dead = true;
                self.hub_event = true;
            }
            return false;
        }
        if let Some(n) = self.net.as_mut().filter(|n| n.slot == t.slot()) {
            n.handle(t);
            return false;
        }
        let Some(d) = self.devices.iter_mut().flatten().find(|d| d.slot == t.slot() && d.dci == t.endpoint()) else {
            if let Some(a) = self.audio.iter_mut().flatten().find(|a| a.slot == t.slot()) {
                a.handle(self.db, t, now);
            }
            return false;
        };
        if !d.in_flight.ends(t.param) {
            return false;
        }
        let mut any = false;
        if t.code() != 1 && t.code() != 13 {
            // Stalled, unplugged or broken: let go of the keys.
            release(d);
            any = true;
        } else {
            let got = d.len.saturating_sub(t.status & 0xFF_FFFF) as usize;
            let report = unsafe { core::slice::from_raw_parts(d.buf as *const u8, got.min(8)) };
            match d.kind {
                Class::Keyboard if got >= 3 => {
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
                Class::Mouse if got >= 3 => {
                    let (bytes, n) = hid::mouse(report, crate::arch::ps2mouse::four_bytes());
                    for &b in &bytes[..n] {
                        irq::push_mouse_byte(b);
                    }
                    any = true;
                }
                _ => {}
            }
        }
        queue_report(&self.db, d);
        any
    }
}

/// From the timer, every tick: the reports that came, and key repeats.
pub fn tick(now: u64) {
    let Some(x) = (unsafe { (*addr_of_mut!(XHCI)).as_mut() }) else { return };
    let mut any = false;
    while let Some(t) = x.events.next() {
        any |= x.handle(t, now);
    }
    wr64(x.ir + 0x18, x.events.dequeue());
    let mut attached = false;
    if x.port_event {
        x.port_event = false;
        let frames = crate::process::frames();
        for n in 1..=x.ports {
            match x.port_changed(frames, n, now) {
                Plugged::Nothing => {}
                // One device plugged in a tick: the others at the next.
                Plugged::Attached => {
                    x.port_event = true;
                    attached = true;
                    break;
                }
                Plugged::Later => x.port_event = true,
            }
        }
    }
    if !attached {
        x.start_disks(crate::process::frames(), now);
    }
    if x.hub_event && !attached {
        x.hub_event = false;
        let frames = crate::process::frames();
        // One look a tick, at a hub or one of its ports: each costs
        // requests the hub may be slow to answer.
        for i in 0..MAX_HUBS {
            let Some(h) = x.hubs[i].as_mut() else { continue };
            if h.dead {
                // Its place is free for another; its slot stays.
                x.hubs[i] = None;
                continue;
            }
            let port = if h.itself {
                h.itself = false;
                Some(0)
            } else {
                // A port that waits after failures is still looked at
                // when something of it may have been taken out.
                let (root, at) = (h.at.root, h.at);
                (1..=h.ports).find(|&p| {
                    h.changed & 1 << p != 0
                        && (now >= h.quiet_until[p as usize]
                            || hub::route(at.route, at.depth, p).is_some_and(|r| x.slots.under(root, r, at.depth + 1).is_some()))
                })
            };
            if h.changed != 0 {
                x.hub_event = true;
            }
            if let Some(port) = port {
                h.changed &= !(1 << port);
                x.hub_changed(frames, i, port, now);
                x.hub_event = true;
                break;
            }
        }
    }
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

/// A USB disk, for `block`: which one, its size and its name.
#[derive(Clone, Copy)]
pub struct UsbDisk {
    index: usize,
    gen: u32,
    is: scsi::Disk,
    pub uas: bool,
}

#[derive(Debug)]
pub struct IoError;

const NAMES: [&str; MAX_DISKS] = ["usb0", "usb1", "usb2", "usb3"];

/// Polls (about 0.1 ms each) every wait on the controller took so far:
/// what reading a USB disk cost, as jinxed has no clock running then.
pub fn polls() -> u64 {
    unsafe { (*addr_of_mut!(XHCI)).as_ref() }.map_or(0, |x| x.total)
}

/// The USB disks plugged in now.
pub fn disks() -> impl Iterator<Item = UsbDisk> {
    let x = unsafe { (*addr_of_mut!(XHCI)).as_ref() };
    x.into_iter().flat_map(|x| x.disks.iter().enumerate()).filter_map(|(index, d)| {
        let d = d.as_ref().filter(|d| d.starting.is_none())?;
        Some(UsbDisk { index, gen: d.gen, is: d.is, uas: d.uas.is_some() })
    })
}

impl UsbDisk {
    pub fn name(&self) -> &'static str {
        NAMES[self.index]
    }

    pub fn index(&self) -> usize {
        self.index
    }

    /// Whether `other` is this very disk (not one plugged in in its place).
    pub fn same(&self, other: &UsbDisk) -> bool {
        self.index == other.index && self.gen == other.gen
    }

    pub fn sectors(&self) -> u32 {
        self.is.sectors
    }

    pub fn shift(&self) -> u8 {
        self.is.shift
    }

    pub fn model(&self) -> &str {
        self.is.model()
    }

    /// Runs `f` with the controller and this disk, taken out while it runs.
    fn with(&self, f: impl FnOnce(&mut Xhci, &mut Disk) -> Result<(), ()>) -> Result<(), IoError> {
        // SAFETY: jinxed runs one thing at a time with interrupts off, and the
        // timer's tick does not run in the middle of this.
        let x = unsafe { (*addr_of_mut!(XHCI)).as_mut() }.ok_or(IoError)?;
        // A disk taken out, or another plugged in in its place: not this.
        if x.disks[self.index].as_ref().is_none_or(|d| d.gen != self.gen) {
            return Err(IoError);
        }
        let mut d = x.disks[self.index].take().ok_or(IoError)?;
        let r = f(x, &mut d);
        x.disks[self.index] = Some(d);
        wr64(x.ir + 0x18, x.events.dequeue());
        r.map_err(|_| IoError)
    }

    /// The files on this disk are used from now on: it is given time to
    /// answer, and no longer given up for being slow.
    pub fn keep(&self) {
        let _ = self.with(|_, d| {
            d.kept = true;
            Ok(())
        });
    }

    /// Whether `len` bytes from sector `lba` are whole sectors of the disk.
    fn holds(&self, lba: u32, len: usize) -> Result<(), IoError> {
        let end = lba as u64 + (len / msc::SECTOR as usize) as u64;
        if !len.is_multiple_of(msc::SECTOR as usize) || lba >= self.is.sectors || end > self.is.sectors as u64 {
            return Err(IoError);
        }
        Ok(())
    }

    /// Reads the sectors from `lba` on into `buf` (whole sectors), `MANY`
    /// bytes a command.
    pub fn read(&self, mut lba: u32, buf: &mut [u8]) -> Result<(), IoError> {
        self.holds(lba, buf.len())?;
        for part in buf.chunks_mut(MANY) {
            let n = part.len() as u32 / msc::SECTOR;
            self.with(|x, d| {
                x.scsi(d, &msc::read10(lba >> self.is.shift, (n >> self.is.shift) as u16), Some((true, part.len() as u32)))?;
                for (to, &from) in part.chunks_mut(PAGE as usize).zip(&d.data) {
                    // SAFETY: one of the disk's own pages, a page at most.
                    unsafe { core::ptr::copy_nonoverlapping(from as *const u8, to.as_mut_ptr(), to.len()) };
                }
                Ok(())
            })?;
            lba += n;
        }
        Ok(())
    }

    /// Writes `buf` (whole sectors) from sector `lba` on, as `read`.
    pub fn write(&self, mut lba: u32, buf: &[u8]) -> Result<(), IoError> {
        self.holds(lba, buf.len())?;
        for part in buf.chunks(MANY) {
            let n = part.len() as u32 / msc::SECTOR;
            self.with(|x, d| {
                for (from, &to) in part.chunks(PAGE as usize).zip(&d.data) {
                    // SAFETY: as in `read`.
                    unsafe { core::ptr::copy_nonoverlapping(from.as_ptr(), to as *mut u8, from.len()) };
                }
                x.scsi(d, &msc::write10(lba >> self.is.shift, (n >> self.is.shift) as u16), Some((false, part.len() as u32)))
            })?;
            lba += n;
        }
        Ok(())
    }

    /// Most sectors one `discard` takes; 0: it frees none.
    pub fn frees(&self) -> u32 {
        self.is.unmap.min(u32::MAX >> self.is.shift) << self.is.shift
    }

    pub fn discard(&self, lba: u32, n: u32) -> Result<(), IoError> {
        let (cdb, list) = scsi::unmap(lba >> self.is.shift, n >> self.is.shift);
        self.with(|x, d| {
            // SAFETY: one of the disk's own pages.
            unsafe { core::ptr::copy_nonoverlapping(list.as_ptr(), d.data[0] as *mut u8, list.len()) };
            x.scsi(d, &cdb, Some((false, list.len() as u32)))
        })
    }

    pub fn flush(&self) -> Result<(), IoError> {
        self.with(|x, d| x.flush(d))
    }
}
