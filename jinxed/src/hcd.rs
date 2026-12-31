//! USB through the older controllers: EHCI (USB 2), UHCI and OHCI (USB 1),
//! each a `Controller` that does transfers. What is here is the same for
//! all: devices are given their address, asked what they are, and kept if
//! they are inputs (`input`), hubs (`usbbus`) or disks (`usbdisk`). As with
//! `xhci`, the timer looks at what came, every tick; and at the ports, as
//! nothing says that one changed, a few times a second. A Bluetooth adapter
//! (`bluetooth`) too.
//! shortcut: no network device here, when someone shares a phone's
//! connection with a PC that has no xHCI controller.

use core::ptr::addr_of_mut;

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{device_memory_ok, MemRegion, PAGE};
use jinxed::usb::hid::{self, MAX_INTERFACES};
use jinxed::usb::hub::{self, Class};
use jinxed::usb::msc::Fault;
use jinxed::usb::pipe::{self, End, Pipe, Transfer, EARS};
use jinxed::bt::firmware::{Id, OUT};
use jinxed::bt::host::ACL_MAX;
use jinxed::usb::{self, hotplug, setup};

use crate::input::{self, What};
use crate::usbbus::{self, clear, delay, delay_us, page, rd, until, wr, At, Bus, Found, Hub, Reset, State, MAX_HUBS};
use crate::usbdisk::{Bulk, Unit, UsbDisk, MAX_DISKS};
use crate::{bluetooth, mmio, pci, sched};

mod ehci;
mod ohci;
mod uhci;

/// Controllers jinxed drives: PCs have two EHCI ones and their companions.
pub const MAX_BUSES: usize = 8;
/// How often (ms) the root ports are looked at.
const LOOK_MS: u64 = 100;
/// Errors in a row past which an interrupt endpoint is given up.
const ERRORS_MAX: u8 = 8;
/// Where in a device's page a hub's status change report goes.
const HUB_REPORT: u64 = 0x800;
/// Where in the bus's page a setup packet goes, and a keyboard's lights.
const SETUP_AT: u64 = 0;
const LIGHTS_AT: u64 = 0x40;
/// USB disks that did not answer as disks should at boot, past which no
/// more are looked at.
const BAD_PROBES_MAX: u32 = 2;

/// One kind of controller. It does one transfer at a time, and listens to
/// `EARS` interrupt endpoints meanwhile.
trait Controller {
    fn name(&self) -> &'static str;
    fn ports(&self) -> u32;
    /// Whether something is on root port `n`, and whether that changed
    /// since `ack`.
    fn port(&self, n: u32) -> (bool, bool);
    fn ack(&mut self, n: u32);
    /// Resets root port `n`, which has something on it.
    fn reset(&mut self, n: u32) -> Reset;
    /// Root port `n` is off: what is on it hears nothing until a reset.
    fn disable(&mut self, n: u32);
    /// The most bytes of one transfer on `p`: whole pages.
    fn most(&self, _: &Pipe) -> u32 {
        pipe::MAX
    }
    /// Starts `t`. False if it cannot be done.
    fn start(&mut self, t: &Transfer) -> bool;
    /// How `t`, started, ended, if it did.
    fn poll(&mut self, t: &Transfer) -> Option<End>;
    /// Stops the transfer started: nothing of it is read or written after.
    fn cancel(&mut self);
    /// The same for interrupt endpoints: `t` waits for a report.
    fn listen(&mut self, ear: usize, t: &Transfer);
    fn heard(&mut self, ear: usize, t: &Transfer) -> Option<End>;
    fn deafen(&mut self, ear: usize);
    /// A tick in which nothing was asked, maybe.
    fn rest(&mut self) {}
}

/// Who an interrupt endpoint's reports are for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum For {
    /// Its number in `input`, and on the device; its endpoint 0, for its
    /// lights: none once it did not take them.
    Input(u8, u8, Option<Pipe>),
    Hub,
    /// A Bluetooth adapter's events, or its data (true): a bulk endpoint,
    /// which is asked just as often.
    /// shortcut: a packet every 8 ms at most, 16 bytes of events: late where
    /// hundreds of devices are heard, and too few for sound; to be listened
    /// to in longer transfers when either matters without xHCI.
    Radio(bool),
}

/// A Bluetooth adapter: where it takes commands, and data.
struct Radio {
    slot: u32,
    root: u32,
    ep0: Pipe,
    out: (Pipe, bool),
    /// Its page for what is sent.
    page: u64,
    dead: bool,
}

#[derive(Clone, Copy)]
struct Ear {
    whose: For,
    slot: u32,
    pipe: Pipe,
    buf: u64,
    len: u32,
    toggle: bool,
    /// Waiting for a report.
    on: bool,
    /// Reports in a row that did not come whole.
    errors: u8,
    /// It stalled, or broke too often: not listened to again.
    dead: bool,
}

struct Old {
    c: &'static mut dyn Controller,
    /// Which one: disks say on which they are.
    index: usize,
    page: u64,
    state: State,
    ears: [Option<Ear>; EARS],
    hubs: [Option<Hub<Old>>; MAX_HUBS],
    radio: Option<Radio>,
    polls: u32,
    bad_probes: u32,
    /// The slot taken last.
    last: u32,
}

/// A disk: which controller it is on, and its endpoints.
struct Disk {
    unit: Unit,
    wires: Wires,
}

struct Wires {
    bus: usize,
    slot: u32,
    root: u32,
    ep0: Pipe,
    /// Out and in, and their next toggles.
    bulk: [(Pipe, bool); 2],
}

static mut BUSES: [Option<Old>; MAX_BUSES] = [const { None }; MAX_BUSES];
static mut DISKS: [Option<Disk>; MAX_DISKS] = [const { None }; MAX_DISKS];
/// Polls every wait on a controller took so far.
static mut POLLS: u64 = 0;

fn disk_places() -> &'static mut [Option<Disk>; MAX_DISKS] {
    // SAFETY: one CPU, kernel code is never preempted, and what is borrowed
    // here is let go of before anything else is asked.
    unsafe { &mut *addr_of_mut!(DISKS) }
}

/// Finds the controllers, sets them up and what is on their ports: `each`
/// is told the number and name of each, and what was found. EHCI ones first: they leave
/// the devices too slow for them to the others.
pub fn init(frames: &mut FrameAllocator, ram: &[MemRegion], mut each: impl FnMut(usize, &'static str, Found)) {
    // SAFETY: at boot, before the timer.
    let buses = unsafe { &mut *addr_of_mut!(BUSES) };
    let mut n = 0;
    for kind in [0x20, 0x10, 0x00] {
        for dev in pci::devices().filter(|d| d.class() == (0x0C, 0x03, kind)) {
            if n == MAX_BUSES {
                break;
            }
            let c = match kind {
                0x20 => ehci::Ehci::new(frames, ram, &dev).and_then(|c| keep(frames, c)),
                0x10 => ohci::Ohci::new(frames, ram, &dev).and_then(|c| keep(frames, c)),
                _ => uhci::Uhci::new(frames, &dev).and_then(|c| keep(frames, c)),
            };
            let (Some(c), Some(page)) = (c, page(frames)) else { continue };
            buses[n] = Some(Old {
                c,
                index: n,
                page,
                state: State::new(0x100 + n),
                ears: [None; EARS],
                hubs: [const { None }; MAX_HUBS],
                radio: None,
                polls: 0,
                bad_probes: 0,
                last: 0,
            });
            n += 1;
        }
    }
    if n == 0 {
        return;
    }
    // Devices show up some time after their port gets power.
    delay(100);
    let mut handed = false;
    for b in buses.iter_mut().flatten() {
        if core::mem::take(&mut handed) && b.c.name() != "EHCI" {
            delay(100);
        }
        // What is plugged in comes and goes: its pages are not the bus's.
        let kept = frames.keep(false);
        let found = b.first_look(frames);
        frames.keep(kept);
        handed |= b.c.name() == "EHCI";
        each(b.index, b.c.name(), found);
    }
}

/// Before a sleep: lets go of all that is plugged in. `init` starts the
/// controllers again; until then PCI keeps them from the memory.
pub fn stop(frames: &mut FrameAllocator) {
    // SAFETY: jsh's task, while the timer leaves the devices alone.
    for bus in unsafe { (*addr_of_mut!(BUSES)).iter_mut() } {
        let Some(b) = bus else { continue };
        for n in 1..=b.c.ports() {
            while let Some(slot) = b.state.slots.on_root(n) {
                b.drop_slot(frames, slot);
            }
        }
        *bus = None;
    }
}

/// `c`, in a page of its own for ever.
fn keep<C: Controller + 'static>(frames: &mut FrameAllocator, c: C) -> Option<&'static mut dyn Controller> {
    const { assert!(size_of::<C>() <= PAGE as usize) };
    let p = page(frames)? as *mut C;
    // SAFETY: a page of its own, aligned for anything.
    unsafe {
        p.write(c);
        Some(&mut *p)
    }
}

impl Old {
    /// Does `t`, for up to about `ms`, or until root port `port` is empty.
    fn transfer(&mut self, t: &Transfer, ms: u32, port: Option<u32>) -> End {
        if !self.c.start(t) {
            return End::Broken;
        }
        let (mut end, mut polls, mut any) = (None, 0, false);
        until(ms, || {
            polls += 1;
            end = self.c.poll(t);
            if self.state.running {
                any |= self.hear(sched::now_ms());
            }
            end.is_some() || port.is_some_and(|n| self.gone(n))
        });
        if end.is_none_or(|e| e == End::Broken) {
            self.c.cancel();
        }
        if any {
            sched::wake_key();
        }
        self.polls = polls;
        self.state.spent = self.state.spent.saturating_add(polls);
        // SAFETY: as in `disk_places`.
        unsafe { POLLS = POLLS.wrapping_add(polls as u64) };
        let end = end.unwrap_or(End::Broken);
        if end == End::Broken && t.pipe.split() && !port.is_some_and(|n| self.gone(n)) {
            let mut hub = Pipe { addr: t.pipe.tt.0, endpoint: 0, into: false, speed: hub::HIGH, mps: 64, tt: (0, 0) };
            for packet in t.pipe.forget() {
                self.control(&mut hub, 0, packet, None);
            }
        }
        end
    }

    /// What the interrupt endpoints said: true if an input did.
    fn hear(&mut self, now: u64) -> bool {
        let mut any = false;
        for i in 0..EARS {
            let Some(mut e) = self.ears[i].filter(|e| e.on) else { continue };
            let Some(end) = self.c.heard(i, &e.transfer(&[e.buf])) else { continue };
            e.on = false;
            match (end, e.whose) {
                (End::Done(got, toggle), whose) => {
                    (e.toggle, e.errors) = (toggle, 0);
                    // SAFETY: its own part of the device's page, `len`
                    // bytes, `got` being no more.
                    let report = unsafe { core::slice::from_raw_parts(e.buf as *const u8, got.min(e.len) as usize) };
                    if let For::Input(n, ..) = whose {
                        input::report(n, report, now);
                        any = true;
                    } else if let For::Radio(data) = whose {
                        bluetooth::said(data, report);
                    } else if let Some(h) = self.hubs.iter_mut().flatten().find(|h| h.slot == e.slot) {
                        self.state.hub_event |= h.said(report);
                    }
                    self.listen(i, &mut e);
                }
                // Noise on the wire, maybe: a device that is gone says no
                // more the next times either.
                (End::Broken, _) if e.errors < ERRORS_MAX => {
                    e.errors += 1;
                    self.listen(i, &mut e);
                }
                (_, For::Input(n, ..)) => {
                    // Stalled, unplugged or broken: let go of the keys.
                    input::release(n, now);
                    e.dead = true;
                    any = true;
                }
                (_, For::Radio(_)) => {
                    e.dead = true;
                    bluetooth::broken();
                }
                (_, For::Hub) => {
                    // Stalled or gone: its ports are not looked at again.
                    e.dead = true;
                    if let Some(h) = self.hubs.iter_mut().flatten().find(|h| h.slot == e.slot) {
                        h.dead = true;
                    }
                    self.state.hub_event = true;
                }
            }
            self.ears[i] = Some(e);
        }
        any
    }

    fn listen(&mut self, i: usize, e: &mut Ear) {
        self.c.listen(i, &e.transfer(&[e.buf]));
        e.on = true;
    }

    /// The interfaces `all` of the device in `slot`, just configured.
    #[allow(clippy::too_many_arguments)]
    fn inputs(&mut self, mut ep0: Pipe, slot: u32, buf: u64, all: &[Option<hid::Interface>; MAX_INTERFACES], found: &mut Found) -> Option<()> {
        // Its page is read to the last byte before the first report.
        const PART: u64 = PAGE / MAX_INTERFACES as u64;
        self.state.spent = 0;
        let who = input::who(buf, &mut |packet, data| self.ask(&mut ep0, slot, packet, data));
        let mut what: Option<What> = None;
        for (k, i) in all.iter().flatten().enumerate() {
            let (endpoint, mps, _) = i.endpoint;
            if !sound(ep0.speed, mps) {
                continue;
            }
            let Some(free) = self.ears.iter().position(|e| e.is_none()) else { break };
            let Some((n, w)) = input::describe(i, who, buf, &mut |packet, data| self.ask(&mut ep0, slot, packet, data)) else { continue };
            let so_far = what.unwrap_or_default();
            what = Some(so_far.or(w));
            self.ears[free] = Some(Ear {
                whose: For::Input(n, i.number, Some(ep0)),
                slot,
                pipe: Pipe { endpoint, into: true, mps, ..ep0 },
                buf: buf + k as u64 * PART,
                len: input::room(n, mps, (PART as u32).min(pipe::EAR_PACKETS * mps)),
                toggle: false,
                on: false,
                errors: 0,
                dead: false,
            });
        }
        found.slow |= self.state.tired();
        found.input(what?);
        Some(())
    }

    /// A USB disk in `slot`, configured. Kept if it is a disk jinxed can use.
    fn disk(&mut self, frames: &mut FrameAllocator, ep0: Pipe, slot: u32, root: u32, iface: hub::Interface, found: &mut Found) -> Option<()> {
        let free = (0..MAX_DISKS).find(|&i| disk_places()[i].is_none() && !crate::xhci::has_disk(i))?;
        let ((n_in, mps_in), (n_out, mps_out)) = (iface.bulk_in?, iface.bulk_out?);
        // Pages are made of whole packets.
        if ![mps_in, mps_out].iter().all(|&m| sound(ep0.speed, m) && m.is_power_of_two() && m >= 8) {
            return None;
        }
        let pipe = |endpoint, into, mps| (Pipe { endpoint, into, mps, ..ep0 }, false);
        let mut wires = Wires { bus: self.index, slot, root, ep0, bulk: [pipe(n_out, false, mps_out), pipe(n_in, true, mps_in)] };
        let mut pages = [0; crate::usbdisk::DATA_PAGES + 1];
        for p in pages.iter_mut() {
            *p = self.state.page_for(frames, slot)?;
        }
        let mut pages = pages.into_iter();
        let mut unit = Unit::new(false, || pages.next())?;
        found.disks += unit.identify(&mut Open(self, &mut wires))? as u32;
        disk_places()[free] = Some(Disk { unit, wires });
        Some(())
    }

    fn attach_slot(&mut self, frames: &mut FrameAllocator, at: At, slot: u32, found: &mut Found) -> Option<()> {
        let buf = self.state.page_for(frames, slot)?;
        let mps = if at.speed == hub::HIGH { 64 } else { 8 };
        let mut ep0 = Pipe { addr: 0, endpoint: 0, into: false, speed: at.speed, mps, tt: at.tt };
        // How big its packets are is in the first 8 bytes, which come
        // whatever that is. Some devices miss the first request.
        clear(buf, 8);
        if !(0..3).any(|_| self.control(&mut ep0, slot, setup(0x80, 6, 0x0100, 0, 8), Some((buf, 8)))) {
            return None;
        }
        // SAFETY: the device's page.
        let desc = unsafe { core::slice::from_raw_parts(buf as *const u8, 255) };
        let told = desc[7] as u32;
        if at.speed == hub::FULL && matches!(told, 16 | 32 | 64) {
            ep0.mps = told;
        }
        if !self.control(&mut ep0, slot, setup(0, 5, slot as u16, 0, 0), None) {
            return None;
        }
        ep0.addr = slot as u8;
        delay(10);
        usbbus::meet(self, &mut ep0, at, slot, buf);
        // The configuration descriptor, with its interfaces and endpoints.
        clear(buf, 255);
        if !self.control(&mut ep0, slot, setup(0x80, 6, 0x0200, 0, 255), Some((buf, 255))) {
            return None;
        }
        usbbus::met(&self.state, at, Some(desc));
        if let Some(f) = usb::bt::find(desc, at.speed == hub::HIGH) {
            self.radio(frames, at, slot, ep0, buf, f)?;
            found.radios += 1;
            return Some(());
        }
        let known = hub::interface(desc).map(|(_, i)| i).filter(|i| matches!(i.class, Class::Hub | Class::Storage));
        let inputs = hid::interfaces(desc);
        if known.is_none() && inputs[0].is_none() || !self.control(&mut ep0, slot, setup(0, 9, desc[5] as u16, 0, 0), None) {
            return None;
        }
        match known {
            None => self.inputs(ep0, slot, buf, &inputs, found),
            Some(i) if i.class == Class::Hub => self.hub(frames, at, slot, ep0, buf, found, |x, _, info| {
                let ear = i.endpoint.filter(|e| sound(at.speed, e.1)).and_then(|(endpoint, mps, _)| {
                    let free = x.ears.iter().position(|e| e.is_none())?;
                    let len = Hub::<Old>::report_len(info, mps);
                    let pipe = Pipe { endpoint, into: true, mps, ..ep0 };
                    x.ears[free] = Some(Ear { whose: For::Hub, slot, pipe, buf: buf + HUB_REPORT, len, toggle: false, on: false, errors: 0, dead: false });
                    Some(())
                });
                Some(ear)
            }),
            // Devices that are not disks as they say cost time at boot:
            // after a few, no more are looked at. After boot, the port's
            // back-off does that.
            Some(_) if self.bad_probes >= BAD_PROBES_MAX && !self.state.running => None,
            Some(i) => {
                let kept = self.disk(frames, ep0, slot, at.root, i, found);
                self.bad_probes += (kept.is_none() && !self.state.running) as u32;
                kept
            }
        }
    }

    /// Bluetooth adapter `f` in `slot`: configured, and listened to.
    /// shortcut: no microphone of headsets here, until these controllers
    /// have isochronous transfers.
    fn radio(&mut self, frames: &mut FrameAllocator, at: At, slot: u32, mut ep0: Pipe, buf: u64, f: usb::bt::Found) -> Option<()> {
        // Each packet in goes to its own half of the page.
        const PART: u64 = PAGE / 2;
        let ends = [f.events, f.data_in, f.data_out];
        let mut free = (0..EARS).filter(|&i| self.ears[i].is_none());
        let (events, data) = (free.next()?, free.next()?);
        if bluetooth::there() || !ends.iter().all(|e| sound(at.speed, e.1)) {
            return None;
        }
        let page = self.state.page_for(frames, slot)?;
        clear(page, 18);
        if !self.control(&mut ep0, slot, setup(0x80, 6, 0x0100, 0, 18), Some((page, 18))) || !self.control(&mut ep0, slot, setup(0, 9, f.config as u16, 0, 0), None) {
            return None;
        }
        // SAFETY: the device's page.
        let id = Id::of(unsafe { &(page as *const [u8; 18]).read_volatile() });
        if f.own && !usb::bt::MAKERS.contains(&id.vendor) || !bluetooth::plugged(id, (false, false)) {
            return None;
        }
        let pipe = |(endpoint, mps, _): usb::bt::Endpoint, into| Pipe { endpoint, into, mps, ..ep0 };
        for (i, e, k) in [(events, f.events, 0), (data, f.data_in, 1)] {
            self.ears[i] = Some(Ear { whose: For::Radio(k == 1), slot, pipe: pipe(e, true), buf: buf + k * PART, len: e.1, toggle: false, on: false, errors: 0, dead: false });
        }
        self.radio = Some(Radio { slot, root: at.root, ep0, out: (pipe(f.data_out, false), false), page, dead: false });
        Some(())
    }

    /// From the timer: what the Bluetooth adapter is to be told, a command
    /// and three packets at most: what sound needs with small ones.
    /// shortcut: the tick waits until it took them, and gives up one that
    /// needs more than 100 ms, until these controllers have a transfer that
    /// is started in one tick and looked at in another.
    fn radio_tick(&mut self, now: u64) {
        match &self.radio {
            None => return,
            // Also when the user turns it on again.
            Some(r) if r.dead => return bluetooth::broken(),
            Some(_) => {}
        }
        bluetooth::tick(now);
        // Taken out: a wait may hear of the ears meanwhile.
        let Some(mut r) = self.radio.take() else { return };
        self.state.hot = true;
        // SAFETY: the device's page, here and below; it does not use it now.
        if let Some(packet) = bluetooth::next_request(unsafe { &mut *(r.page as *mut [u8; OUT]) }) {
            let (into, len) = (packet & 0x80 != 0, ((packet >> 48) as usize).min(OUT));
            if into {
                clear(r.page, OUT);
            }
            let good = self.control(&mut r.ep0, r.slot, packet, (len > 0).then_some((r.page, len as u16)));
            r.dead = !bluetooth::ended(good.then(|| unsafe { core::slice::from_raw_parts(r.page as *const u8, if into { len } else { 0 }) }));
        }
        // SAFETY: as above; nothing is being sent from it.
        for _ in 0..3 {
            let Some(n) = bluetooth::next_data(unsafe { &mut *(r.page as *mut [u8; ACL_MAX]) }).filter(|_| !r.dead) else { break };
            let t = Transfer { pipe: r.out.0, setup: None, bufs: &[r.page], len: n as u32, toggle: r.out.1 };
            match self.transfer(&t, self.state.patience(), Some(r.root)) {
                End::Done(_, toggle) => r.out.1 = toggle,
                _ => r.dead = true,
            }
        }
        self.state.hot = false;
        self.radio = Some(r);
    }

    /// Asks a disk that was starting whether it is ready, one a tick.
    fn start_disks(&mut self, frames: &mut FrameAllocator, now: u64) {
        let due = |d: &Option<Disk>| d.as_ref().is_some_and(|d| d.wires.bus == self.index && d.unit.is_due(now));
        let Some((i, Some(mut d))) = disk_places().iter_mut().enumerate().find(|(_, d)| due(d)).map(|(i, d)| (i, d.take())) else { return };
        self.state.hot = true;
        let there = d.unit.start(&mut Open(self, &mut d.wires), i, now);
        self.state.hot = false;
        let slot = d.wires.slot;
        disk_places()[i] = Some(d);
        if !there {
            self.drop_slot(frames, slot);
        }
    }

    /// Tells each keyboard which of its lights are on, if that changed. One
    /// that does not take it is not told again.
    fn show_lights(&mut self) {
        for i in 0..EARS {
            let Some(Ear { whose: For::Input(n, number, Some(mut ep0)), slot, .. }) = self.ears[i].filter(|e| !e.dead) else { continue };
            let Some((id, bytes, len)) = input::lights(n) else { continue };
            let buf = self.page + LIGHTS_AT;
            unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), buf as *mut u8, len) };
            self.state.hot = true;
            let ok = self.control(&mut ep0, slot, setup(0x21, 9, 2 << 8 | id as u16, number as u16, len as u16), Some((buf, len as u16)));
            self.state.hot = false;
            for e in self.ears.iter_mut().flatten().filter(|e| !ok && e.slot == slot) {
                if let For::Input(_, _, ep0) = &mut e.whose {
                    *ep0 = None;
                }
            }
        }
    }
}

/// Whether an endpoint of a device of `speed` may have packets of `mps`.
fn sound(speed: u32, mps: u32) -> bool {
    let most = match speed {
        hub::LOW => 8,
        hub::FULL => 64,
        _ => 1024,
    };
    (1..=most).contains(&mps)
}

impl Ear {
    fn transfer<'a>(&self, buf: &'a [u64; 1]) -> Transfer<'a> {
        Transfer { pipe: self.pipe, setup: None, bufs: buf, len: self.len, toggle: self.toggle }
    }
}

impl Bus for Old {
    type Ep0 = Pipe;
    /// It is in `ears`.
    type Ear = ();

    fn label(&self) -> &'static str {
        match self.c.name() {
            "EHCI" => "EHCI ",
            "OHCI" => "OHCI ",
            _ => "UHCI ",
        }
    }

    fn state(&mut self) -> &mut State {
        &mut self.state
    }

    fn hubs(&mut self) -> &mut [Option<Hub<Old>>; MAX_HUBS] {
        &mut self.hubs
    }

    fn root_ports(&self) -> u32 {
        self.c.ports()
    }

    fn root(&self, n: u32) -> u32 {
        let (connected, changed) = self.c.port(n);
        connected as u32 * hotplug::CONNECTED | changed as u32 * hotplug::CONNECT_CHANGE
    }

    fn ack(&mut self, n: u32, v: u32) {
        if v & hotplug::CONNECT_CHANGE != 0 {
            self.c.ack(n);
        }
    }

    fn reset_root(&mut self, n: u32) -> Reset {
        if self.gone(n) { Reset::Nothing } else { self.c.reset(n) }
    }

    fn refuse_root(&mut self, n: u32) {
        self.c.disable(n);
    }

    fn control(&mut self, ep0: &mut Pipe, _: u32, packet: u64, data: Option<(u64, u16)>) -> bool {
        let at = self.page + SETUP_AT;
        unsafe { (at as *mut u64).write_volatile(packet) };
        let (buf, len) = data.unwrap_or((0, 0));
        let bufs = [buf];
        let t = Transfer { pipe: *ep0, setup: Some((packet, at)), bufs: if len > 0 { &bufs } else { &[] }, len: len as u32, toggle: false };
        matches!(self.transfer(&t, self.state.patience(), None), End::Done(..))
    }

    fn attach(&mut self, frames: &mut FrameAllocator, at: At, found: &mut Found) -> Option<()> {
        // Its slot is its address too: that of a device that just went is
        // the last to be given again.
        const MAX: u32 = hotplug::MAX_SLOTS as u32;
        let slot = (0..MAX).map(|i| (self.last + i) % MAX + 1).find(|&s| self.state.slots.take(s, at.root, at.route, at.depth))?;
        self.last = slot;
        let kept = self.attach_slot(frames, at, slot, found);
        match kept {
            Some(()) => usbbus::met(&self.state, at, None),
            None => self.drop_slot(frames, slot),
        }
        kept
    }

    fn drop_slot(&mut self, frames: &mut FrameAllocator, slot: u32) {
        for i in 0..EARS {
            if let Some(e) = self.ears[i].take_if(|e| e.slot == slot) {
                if e.on {
                    self.c.deafen(i);
                }
                match e.whose {
                    For::Input(n, ..) => input::detach(n, sched::now_ms()),
                    For::Radio(false) => {
                        self.radio = None;
                        bluetooth::unplugged();
                    }
                    _ => {}
                }
            }
        }
        for d in disk_places() {
            d.take_if(|d| d.wires.bus == self.index && d.wires.slot == slot);
        }
        for h in self.hubs.iter_mut() {
            h.take_if(|h| h.slot == slot);
        }
        self.state.slots.release(slot, |p| frames.free(p));
    }

    fn start_new(&mut self) {
        for i in 0..EARS {
            if let Some(mut e) = self.ears[i].filter(|e| !e.on && !e.dead) {
                self.listen(i, &mut e);
                self.ears[i] = Some(e);
            }
        }
    }
}

/// From the timer, every tick: the reports that came, and what was plugged
/// in or out.
pub fn tick(now: u64) {
    static mut LOOKED: u64 = 0;
    // SAFETY: one CPU, and the timer does not interrupt kernel code.
    let (buses, looked) = unsafe { (&mut *addr_of_mut!(BUSES), &mut *addr_of_mut!(LOOKED)) };
    let look = now.wrapping_sub(*looked) >= LOOK_MS;
    if look {
        *looked = now;
    }
    for b in buses.iter_mut().flatten() {
        let any = b.hear(now);
        b.state.port_event |= look;
        b.look(crate::process::frames(), now);
        b.start_disks(crate::process::frames(), now);
        b.show_lights();
        b.radio_tick(now);
        b.c.rest();
        if any {
            sched::wake_key();
        }
    }
}

/// Goes on with the Bluetooth adapter, between two ticks.
pub fn radio_pump(now: u64) {
    // SAFETY: as in `tick`.
    for b in unsafe { &mut *addr_of_mut!(BUSES) }.iter_mut().flatten().filter(|b| b.radio.is_some()) {
        if b.hear(now) {
            sched::wake_key();
        }
        b.radio_tick(now);
        b.c.rest();
    }
}

/// Polls (about 0.1 ms each) every wait took so far.
pub fn polls() -> u64 {
    // SAFETY: as in `disk_places`.
    unsafe { POLLS }
}

/// Whether place `i` for a disk is taken.
pub fn has_disk(i: usize) -> bool {
    disk_places().get(i).is_some_and(|d| d.is_some())
}

/// The disk at place `i`, if there is one.
pub fn disk_at(i: usize) -> Option<UsbDisk> {
    disk_places().get(i)?.as_ref().and_then(|d| UsbDisk::new(i, &d.unit))
}

/// Runs `f` with disk `gen` at place `i`, taken out while it runs. None if
/// it is not there: taken out, or another plugged in in its place.
pub fn with_disk<R>(i: usize, gen: u32, f: impl FnOnce(&mut Unit, &mut dyn Bulk) -> R) -> Option<R> {
    let mut d = disk_places().get_mut(i)?.take_if(|d| d.unit.gen == gen)?;
    // SAFETY: jinxed runs one thing at a time with interrupts off, and the
    // timer's tick does not run in the middle of this.
    let r = unsafe { (*addr_of_mut!(BUSES))[d.wires.bus].as_mut() }.map(|b| f(&mut d.unit, &mut Open(b, &mut d.wires)));
    disk_places()[i] = Some(d);
    r
}

/// A disk in use, with its controller.
struct Open<'a>(&'a mut Old, &'a mut Wires);

impl Bulk for Open<'_> {
    fn bulk(&mut self, into: bool, bufs: &[u64], len: u32, ms: u32) -> Result<u32, Fault> {
        let Open(b, w) = self;
        let (pipe, toggle) = &mut w.bulk[into as usize];
        let most = b.c.most(pipe);
        let (mut moved, mut polls) = (0, 0);
        for (part, len) in pipe::parts(bufs, len, most) {
            let end = b.transfer(&Transfer { pipe: *pipe, setup: None, bufs: part, len, toggle: *toggle }, ms, Some(w.root));
            polls += b.polls;
            b.polls = polls;
            match end {
                End::Done(n, next) => {
                    *toggle = next;
                    moved += n;
                    if n < len {
                        break;
                    }
                }
                End::Stall => return Err(Fault::Stall),
                End::Broken => return Err(Fault::Lost),
            }
        }
        Ok(moved)
    }

    fn unstall(&mut self, into: bool) -> bool {
        let Open(b, w) = self;
        let (pipe, toggle) = &mut w.bulk[into as usize];
        // Both start again at the first toggle.
        *toggle = false;
        let endpoint = pipe.endpoint as u16 | (into as u16) << 7;
        b.control(&mut w.ep0, w.slot, setup(0x02, 1, 0, endpoint, 0), None)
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
}
