//! What the drivers of the USB controllers share (`xhci`, and `hcd` for the
//! older ones): what is plugged into the PC's own ports or a hub's, at boot
//! or after, is taken, and let go of when unplugged. After boot that is the
//! timer's work: one thing plugged in, or one port of a hub, a tick.

use core::fmt::Write;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicU32, Ordering};

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::PAGE;
use jinxed::usb::hotplug::{self, Action, Slots};
use jinxed::usb::hub::{self, HubInfo};
use jinxed::usb::setup;

use crate::arch::clock::until_us;
use crate::input::What;

/// Hubs of a controller whose ports are watched after boot.
pub const MAX_HUBS: usize = 4;
/// Looks at a hub's ports, or the hub, in a row that found nothing to do:
/// past this, the hub is no longer watched.
const NOISE_MAX: u32 = 16;
/// Ports a hub can have, and one: port numbers index its tables.
const HUB_PORTS: usize = hub::MAX_PORTS as usize + 1;
/// Root ports whose failures are counted (others get no back-off).
const MAX_PORTS: usize = 64;
/// How long jinxed waits for the controller or a device, at boot and for
/// a disk; and for what is plugged in later, from the timer, where every
/// wait stops everything else.
pub const WAIT_MS: u32 = 500;
const WAIT_HOT_MS: u32 = 100;
/// Pages kept because the controller did not say it was done with a
/// slot: past this, nothing more is plugged in until reboot.
const LEAK_MAX: u32 = 64;

pub fn rd(a: u64) -> u32 {
    unsafe { read_volatile(a as *const u32) }
}

pub fn wr(a: u64, v: u32) {
    unsafe { write_volatile(a as *mut u32, v) }
}

pub use crate::arch::clock::delay_us;

pub fn delay(ms: u32) {
    delay_us(ms * 1000);
}

/// Waits until `f` holds, for up to about `ms`.
pub fn until(ms: u32, mut f: impl FnMut() -> bool) -> bool {
    until_us(ms as u64 * 1000, || f() || {
        delay_us(100);
        false
    })
}

pub fn page(frames: &mut FrameAllocator) -> Option<u64> {
    let p = frames.alloc()?;
    unsafe { core::ptr::write_bytes(p as *mut u8, 0, PAGE as usize) };
    Some(p)
}

/// Clears the first `n` bytes of `buf`, so that a device that sends fewer
/// than asked leaves zeros, not what an earlier read left.
pub fn clear(buf: u64, n: usize) {
    unsafe { core::ptr::write_bytes(buf as *mut u8, 0, n) };
}

/// The number the next disk or network device gets, never 0: one plugged in
/// where another was is never taken for it.
pub fn next_gen() -> u32 {
    static LAST: AtomicU32 = AtomicU32::new(0);
    LAST.fetch_add(1, Ordering::Relaxed).wrapping_add(1).max(1)
}

/// What was found, for the log.
#[derive(Clone, Copy, Default)]
pub struct Found {
    pub ports: u32,
    pub keyboards: u32,
    pub mice: u32,
    pub hubs: u32,
    pub disks: u32,
    pub pads: u32,
    pub sounds: u32,
    pub radios: u32,
    /// One of the inputs was `State::tired` of: no success for the back-off.
    pub slow: bool,
}

impl Found {
    /// One more device, with these inputs.
    pub fn input(&mut self, w: What) {
        self.keyboards += w.keys as u32;
        self.mice += w.pointer as u32;
        self.pads += w.pad as u32;
    }

    /// What another controller found, too.
    pub fn add(&mut self, f: Found) {
        self.ports += f.ports;
        self.keyboards += f.keyboards;
        self.mice += f.mice;
        self.hubs += f.hubs;
        self.disks += f.disks;
        self.pads += f.pads;
        self.sounds += f.sounds;
        self.radios += f.radios;
    }

    /// Something that costs nothing to plug in again and again.
    fn any_input(&self) -> bool {
        self.keyboards + self.mice + self.pads + self.sounds + self.radios > 0 && !self.slow
    }
}

/// "n keyboards, n mice, n hubs", then the disks and the gamepads when
/// there are some.
impl core::fmt::Display for Found {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "{} keyboards, {} mice, {} hubs", self.keyboards, self.mice, self.hubs)?;
        for (n, what) in [(self.disks, "disks"), (self.pads, "gamepads"), (self.radios, "bluetooth")] {
            if n > 0 {
                write!(f, ", {} {}", n, what)?;
            }
        }
        Ok(())
    }
}

/// Where a device is: the root port it is under, its route string and
/// tier (0 on a root port), its speed, and the TT it talks through.
#[derive(Clone, Copy)]
pub struct At {
    pub root: u32,
    pub route: u32,
    pub depth: u32,
    pub speed: u32,
    pub tt: (u8, u8),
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

/// A device that was plugged in, for the hardware report.
#[derive(Clone, Copy)]
pub struct Seen {
    /// Which controller, and where on it.
    bus: usize,
    at: At,
    pub vendor: u16,
    pub product: u16,
    /// The device's class, subclass and protocol, and its first interface's.
    class: [u8; 3],
    first: [u8; 3],
    /// jinxed has a driver for it.
    pub kept: bool,
    /// It is what is in its place now.
    pub here: bool,
}

impl core::fmt::Display for Seen {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        let speed = match self.at.speed {
            hub::FULL => "12 Mbit/s",
            hub::LOW => "1.5 Mbit/s",
            hub::HIGH => "480 Mbit/s",
            _ => "5 Gbit/s or more",
        };
        let ([a, b, c], [d, e, g]) = (self.class, self.first);
        write!(f, "port {} {:04x}:{:04x}  class {a:02x}{b:02x}{c:02x}, first interface {d:02x}{e:02x}{g:02x}, {speed}", Place(self.at.root, self.at.route, self.at.depth), self.vendor, self.product)?;
        f.write_str(if self.kept { ", on" } else { "" })
    }
}

const SEEN: usize = 32;
/// The last ones, and how many there were.
static mut SEEN_LAST: ([Option<Seen>; SEEN], usize) = ([None; SEEN], 0);

fn seen_last() -> &'static mut ([Option<Seen>; SEEN], usize) {
    // SAFETY: one CPU, and the timer does not interrupt kernel code.
    unsafe { &mut *core::ptr::addr_of_mut!(SEEN_LAST) }
}

pub fn seen(f: impl FnMut(&Seen)) {
    seen_last().0.iter().flatten().for_each(f);
}

/// What was plugged in at `at`, or behind it, is not there any more.
fn gone(bus: &State, Place(root, route, depth): Place) {
    let mask = (1u32 << (4 * depth)) - 1;
    let under = |s: &&mut Seen| s.bus == bus.bus && s.at.root == root && s.at.depth >= depth && s.at.route & mask == route;
    seen_last().0.iter_mut().flatten().filter(under).for_each(|s| s.here = false);
}

/// The PC sleeps: what is there when it wakes is met again.
pub fn all_gone() {
    seen_last().0.iter_mut().flatten().for_each(|s| s.here = false);
}

/// Asks the device at `at`, which has its address, what it is: 18 bytes in
/// `buf`.
pub fn meet<B: Bus>(b: &mut B, ep0: &mut B::Ep0, at: At, slot: u32, buf: u64) {
    clear(buf, 18);
    if !b.ask(ep0, slot, setup(0x80, 6, 0x0100, 0, 18), Some((buf, 18))) {
        return;
    }
    // SAFETY: the device's page.
    let d = unsafe { core::ptr::read_volatile(buf as *const [u8; 18]) };
    let half = |i: usize| u16::from_le_bytes([d[i], d[i + 1]]);
    let new = Seen {
        bus: b.state().bus,
        at,
        vendor: half(8),
        product: half(10),
        class: [d[4], d[5], d[6]],
        first: [0; 3],
        kept: false,
        here: true,
    };
    let (list, n) = seen_last();
    // The same thing again in the same port takes its own place.
    let same = |s: &Seen| s.place() == new.place() && (s.vendor, s.product) == (new.vendor, new.product);
    let i = list.iter().position(|s| s.as_ref().is_some_and(same)).unwrap_or_else(|| {
        *n += 1;
        (*n - 1) % SEEN
    });
    list.iter_mut().flatten().filter(|s| s.place() == new.place()).for_each(|s| s.here = false);
    list[i] = Some(new);
}

impl Seen {
    fn place(&self) -> (usize, u32, u32) {
        (self.bus, self.at.root, self.at.route)
    }
}

/// More on the device last met at `at`: its configuration `desc`, or that it
/// was kept.
pub fn met(bus: &State, at: At, desc: Option<&[u8]>) {
    let place = (bus.bus, at.root, at.route);
    let Some(s) = seen_last().0.iter_mut().flatten().find(|s| s.here && s.place() == place) else { return };
    match desc {
        Some(d) if d.len() > 16 && d[9 + 1] == 4 => s.first = [d[9 + 5], d[9 + 6], d[9 + 7]],
        Some(_) => {}
        None => s.kept = true,
    }
}

/// What a controller's ports and slots are up to.
pub struct State {
    /// Which controller it is, the same one after a sleep too.
    bus: usize,
    /// Set once boot is done: reports that come while something else is
    /// waited for are handled as the timer would.
    pub running: bool,
    /// Something is being plugged in from the timer: shorter waits.
    pub hot: bool,
    /// A root port changed: the timer looks at them.
    pub port_event: bool,
    /// A hub said some of its ports changed.
    pub hub_event: bool,
    /// Where each slot in use is, and its pages.
    pub slots: Slots,
    pub leaked: u32,
    /// Polls (0.1 ms each) waited for a controller since this was last 0.
    pub spent: u32,
    /// Attaches in a row that failed on each root port, and until when
    /// the port is left alone.
    fails: [u32; MAX_PORTS],
    quiet_until: [u64; MAX_PORTS],
}

impl State {
    pub const fn new(bus: usize) -> State {
        State {
            bus,
            running: false,
            hot: false,
            port_event: false,
            hub_event: false,
            slots: Slots::new(),
            leaked: 0,
            spent: 0,
            fails: [0; MAX_PORTS],
            quiet_until: [0; MAX_PORTS],
        }
    }

    /// How long a command or a device jinxed does not know well may take.
    pub fn patience(&self) -> u32 {
        if self.hot { WAIT_HOT_MS } else { WAIT_MS }
    }

    /// Whether what was waited for since `spent` was 0 is more than an input
    /// being set up is worth: two requests that nothing answered.
    pub fn tired(&self) -> bool {
        self.spent >= 2 * 10 * self.patience()
    }

    /// A page for slot `slot`, given back with it.
    pub fn page_for(&mut self, frames: &mut FrameAllocator, slot: u32) -> Option<u64> {
        let p = page(frames)?;
        if self.slots.page(slot, p) {
            Some(p)
        } else {
            frames.free(p);
            None
        }
    }
}

/// A hub watched after boot: where it is, its endpoint 0, and its status
/// change endpoint (one bit a port).
pub struct Hub<B: Bus> {
    pub slot: u32,
    at: At,
    pub ports: u8,
    /// Out while the timer talks to the hub: its status change endpoint
    /// stays where it is found.
    ep0: Option<B::Ep0>,
    buf: u64,
    pub ear: B::Ear,
    /// Ports it said changed, not yet looked at; and the hub itself.
    changed: u16,
    itself: bool,
    /// It did not answer: its ports are no longer looked at.
    pub dead: bool,
    /// Attaches in a row on each port that took nothing, and until when
    /// the port is left alone (but for what is taken out of it).
    fails: [u32; HUB_PORTS],
    quiet_until: [u64; HUB_PORTS],
    /// Looks in a row that found nothing to do.
    noise: u32,
}

impl<B: Bus> Hub<B> {
    /// Its status change endpoint said `report`. True if there is something
    /// to look at.
    pub fn said(&mut self, report: &[u8]) -> bool {
        self.changed |= hotplug::hub_changed(report, self.ports);
        self.itself |= report.first().is_some_and(|b| b & 1 != 0);
        self.changed != 0 || self.itself
    }

    /// How long that report is: a bit a port and one for the hub.
    pub fn report_len(info: &HubInfo, mps: u32) -> u32 {
        (info.ports as u32 / 8 + 1).max(mps.min(8))
    }
}

/// What looking at a hub's port came to.
#[derive(Default)]
pub struct Look {
    dead: bool,
    /// An attach was tried: whether it took a keyboard or a mouse.
    tried: Option<bool>,
    /// Nothing to do: no change the hub could clear, nothing unplugged.
    noise: bool,
}

const DEAD: Look = Look { dead: true, tried: None, noise: false };

/// What a root port change came to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Plugged {
    Nothing,
    Attached,
    /// The port waits after failures; looked at again later.
    Later,
}

/// What resetting a root port came to.
pub enum Reset {
    /// A device of that speed.
    Speed(u32),
    /// None, or it did not work.
    Nothing,
    /// Another controller has the port now.
    Handed,
}

/// A controller, as its driver gives it.
pub trait Bus: Sized {
    /// A device's endpoint 0; a hub's status change endpoint.
    type Ep0;
    type Ear;

    /// Before "port" in the log: nothing, or the controller's name.
    fn label(&self) -> &'static str;
    fn state(&mut self) -> &mut State;
    fn hubs(&mut self) -> &mut [Option<Hub<Self>>; MAX_HUBS];
    fn root_ports(&self) -> u32;
    /// Root port `n`: `hotplug::CONNECTED`, and its changes there.
    fn root(&self, n: u32) -> u32;
    /// Clears the changes of root port `n`, which read `v`.
    fn ack(&mut self, n: u32, v: u32);
    /// Resets root port `n` if something is plugged in.
    fn reset_root(&mut self, n: u32) -> Reset;
    /// A control transfer on endpoint 0 of `slot`; `data` (address,
    /// length) is read from the device for requests with bit 7 set.
    fn control(&mut self, ep0: &mut Self::Ep0, slot: u32, packet: u64, data: Option<(u64, u16)>) -> bool;
    /// `control`, for an input being set up: no more once it took too long.
    fn ask(&mut self, ep0: &mut Self::Ep0, slot: u32, packet: u64, data: Option<(u64, u16)>) -> bool {
        !self.state().tired() && self.control(ep0, slot, packet, data)
    }
    /// The device on root port `n`, just reset, was not kept: it must not
    /// answer at an address that the next one gets.
    fn refuse_root(&mut self, _: u32) {}
    /// Addresses the device at `at` (its port just reset), and keeps it if
    /// jinxed knows it; a hub's devices are attached in turn.
    fn attach(&mut self, frames: &mut FrameAllocator, at: At, found: &mut Found) -> Option<()>;
    /// Lets go of slot `slot`, with its pages.
    fn drop_slot(&mut self, frames: &mut FrameAllocator, slot: u32);
    /// Listens to the inputs and hubs that are not listened to yet.
    fn start_new(&mut self);

    /// Whether root port `n` is empty.
    fn gone(&self, n: u32) -> bool {
        self.root(n) & hotplug::CONNECTED == 0
    }

    /// Attaches what is on root port `n`, just reset.
    fn attach_root(&mut self, frames: &mut FrameAllocator, n: u32, speed: u32, found: &mut Found) {
        if self.attach(frames, At { root: n, route: 0, depth: 0, speed, tt: (0, 0) }, found).is_none() {
            self.refuse_root(n);
        }
    }

    /// What is plugged into the root ports at boot.
    fn first_look(&mut self, frames: &mut FrameAllocator) -> Found {
        let ports = self.root_ports();
        let mut found = Found { ports, ..Found::default() };
        for n in 1..=ports {
            if let Reset::Speed(speed) = self.reset_root(n) {
                self.attach_root(frames, n, speed, &mut found);
            }
        }
        self.start_new();
        // What boot saw is done with: later changes are new. A port with
        // something on it that jinxed has no slot for (plugged in while boot
        // looked at the others, or not taken) keeps its connect change, so
        // the timer looks at it once.
        for n in 1..=ports {
            let v = self.root(n);
            if v & hotplug::CONNECTED != 0 && self.state().slots.on_root(n).is_none() {
                self.ack(n, v & !hotplug::CONNECT_CHANGE);
                self.state().port_event = true;
            } else {
                self.ack(n, v);
            }
        }
        self.state().running = true;
        found
    }

    /// From the timer: what was plugged in or out, one at a time.
    fn look(&mut self, frames: &mut FrameAllocator, now: u64) {
        if core::mem::take(&mut self.state().port_event) {
            for n in 1..=self.root_ports() {
                match self.port_changed(frames, n, now) {
                    Plugged::Nothing => {}
                    // One device plugged in a tick: the others at the next.
                    Plugged::Attached => {
                        self.state().port_event = true;
                        return;
                    }
                    Plugged::Later => self.state().port_event = true,
                }
            }
        }
        if !core::mem::take(&mut self.state().hub_event) {
            return;
        }
        // One look a tick, at a hub or one of its ports: each costs
        // requests the hub may be slow to answer.
        for i in 0..MAX_HUBS {
            let Some(h) = self.hubs()[i].as_mut() else { continue };
            if h.dead {
                // Its place is free for another; its slot stays.
                self.hubs()[i] = None;
                continue;
            }
            let (at, ports, changed, quiet) = (h.at, h.ports, h.changed, h.quiet_until);
            let port = if core::mem::take(&mut h.itself) {
                Some(0)
            } else {
                // A port that waits after failures is still looked at
                // when something of it may have been taken out.
                let slots = &self.state().slots;
                (1..=ports).find(|&p| {
                    changed & 1 << p != 0
                        && (now >= quiet[p as usize]
                            || hub::route(at.route, at.depth, p).is_some_and(|r| slots.under(at.root, r, at.depth + 1).is_some()))
                })
            };
            self.state().hub_event |= changed != 0;
            if let Some(port) = port {
                if let Some(h) = self.hubs()[i].as_mut() {
                    h.changed &= !(1 << port);
                }
                self.hub_changed(frames, i, port, now);
                self.state().hub_event = true;
                break;
            }
        }
    }

    /// Something was plugged into root port `n`, or taken out, or both:
    /// from the timer, at `now`. What came of it.
    fn port_changed(&mut self, frames: &mut FrameAllocator, n: u32, now: u64) -> Plugged {
        let v = self.root(n);
        if v & hotplug::CHANGES == 0 {
            return Plugged::Nothing;
        }
        let action = hotplug::action(v, self.state().slots.on_root(n).is_some());
        let k = n as usize - 1;
        let attach = matches!(action, Action::Attach | Action::Again);
        if attach || v & hotplug::CONNECTED == 0 {
            gone(self.state(), Place(n, 0, 0));
        }
        // A port that keeps failing waits its turn, its change kept for
        // then; and after too many pages kept, nothing more is taken.
        if attach && k < MAX_PORTS && now < self.state().quiet_until[k] {
            while let Some(slot) = self.state().slots.on_root(n) {
                self.drop_slot(frames, slot);
            }
            return Plugged::Later;
        }
        self.ack(n, v);
        if attach && self.state().leaked > LEAK_MAX {
            return Plugged::Nothing;
        }
        let mut log = crate::serial::Serial;
        if matches!(action, Action::Detach | Action::Again) {
            while let Some(slot) = self.state().slots.on_root(n) {
                self.drop_slot(frames, slot);
            }
            let _ = writeln!(log, "usb: {}port {} unplugged", self.label(), n);
        }
        if !attach {
            return Plugged::Nothing;
        }
        let mut found = Found::default();
        self.state().hot = true;
        let reset = self.reset_root(n);
        if let Reset::Speed(speed) = reset {
            self.attach_root(frames, n, speed, &mut found);
        }
        let s = self.state();
        s.hot = false;
        if let Reset::Handed = reset {
            // No failure, but a device that comes and goes as fast as it
            // can does not take all the time there is.
            if k < MAX_PORTS {
                s.quiet_until[k] = now + 500;
            }
            return Plugged::Attached;
        }
        if k < MAX_PORTS {
            // A hub with nothing on it is not a success: a device
            // that says it is one again and again still backs off.
            s.fails[k] = hotplug::count(s.fails[k], s.quiet_until[k], now, found.any_input());
            s.quiet_until[k] = now + hotplug::backoff(s.fails[k]);
        }
        self.start_new();
        let _ = writeln!(log, "usb: {}port {}: {}", self.label(), n, found);
        Plugged::Attached
    }

    /// A hub in `slot`, configured: `open` tells the controller it is one,
    /// and of its status change endpoint; its ports get power, what is
    /// plugged into them is attached, and they are watched.
    #[allow(clippy::too_many_arguments)]
    fn hub(
        &mut self,
        frames: &mut FrameAllocator,
        at: At,
        slot: u32,
        mut ep0: Self::Ep0,
        buf: u64,
        found: &mut Found,
        open: impl FnOnce(&mut Self, &mut FrameAllocator, &HubInfo) -> Option<Option<Self::Ear>>,
    ) -> Option<()> {
        // A hub on the last tier has no port a route can name.
        if at.depth >= hub::MAX_DEPTH {
            return None;
        }
        clear(buf, 9);
        if !self.control(&mut ep0, slot, setup(0xA0, 6, 0x2900, 0, 9), Some((buf, 9))) {
            return None;
        }
        let info = hub::hub_info(unsafe { core::slice::from_raw_parts(buf as *const u8, 9) })?;
        found.hubs += 1;
        let ear = open(self, frames, &info)?;
        // A request the hub does not finish leaves endpoint 0 stuck: the
        // hub is given up at the first one.
        for port in 1..=info.ports as u16 {
            if !self.control(&mut ep0, slot, setup(0x23, 3, hub::PORT_POWER, port, 0), None) {
                return None;
            }
        }
        delay(info.power_ms.clamp(20, 500) + 100);
        for port in 1..=info.ports {
            // From here a hub that stops answering keeps the devices it
            // has, and no more are looked for.
            if self.hub_port(frames, at, slot, &mut ep0, buf, port, found).is_err() {
                return Some(());
            }
        }
        if let (Some(ear), Some(place)) = (ear, self.hubs().iter_mut().find(|h| h.is_none())) {
            *place = Some(Hub {
                slot,
                at,
                ports: info.ports,
                ep0: Some(ep0),
                buf,
                ear,
                changed: 0,
                itself: false,
                dead: false,
                fails: [0; HUB_PORTS],
                quiet_until: [0; HUB_PORTS],
                noise: 0,
            });
        }
        Some(())
    }

    /// Port `port` of the hub in `slot`: its status and changes.
    fn hub_status(&mut self, ep0: &mut Self::Ep0, slot: u32, buf: u64, port: u16) -> Option<(u16, u16)> {
        clear(buf, 4);
        self.control(ep0, slot, setup(0xA3, 0, 0, port, 4), Some((buf, 4))).then(|| unsafe {
            (read_volatile(buf as *const u16), read_volatile((buf + 2) as *const u16))
        })
    }

    /// Resets port `port` of the hub at `at` in `slot`, if something is
    /// plugged into it, and attaches it. Err if the hub stopped answering.
    #[allow(clippy::too_many_arguments)]
    fn hub_port(&mut self, frames: &mut FrameAllocator, at: At, slot: u32, ep0: &mut Self::Ep0, buf: u64, port: u8, found: &mut Found) -> Result<(), ()> {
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
        if self.attach(frames, At { root: at.root, route, depth: at.depth + 1, speed, tt }, found).is_none() {
            // As in `refuse_root`. A hub that does not is found out later.
            self.control(ep0, slot, setup(0x23, 1, hub::PORT_ENABLE, p, 0), None);
        }
        Ok(())
    }

    /// Hub `i`, or its port `port` (0: the hub itself), changed: from the
    /// timer, at `now`. The hub stays in its place, so that what its status
    /// change endpoint says meanwhile is kept; only its endpoint 0 is out.
    fn hub_changed(&mut self, frames: &mut FrameAllocator, i: usize, port: u8, now: u64) {
        let Some(h) = self.hubs()[i].as_mut() else { return };
        let Some(mut ep0) = h.ep0.take() else { return };
        let (slot, at, buf, k) = (h.slot, h.at, h.buf, port as usize);
        let quiet = now < h.quiet_until[k];
        self.state().hot = true;
        let look = if port == 0 {
            self.hub_itself(slot, buf, &mut ep0)
        } else {
            self.hub_port_change(frames, slot, at, buf, &mut ep0, port, quiet)
        };
        self.state().hot = false;
        // Only what is behind the hub can have been let go of.
        let Some(h) = self.hubs()[i].as_mut().filter(|h| h.slot == slot) else { return };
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
    fn hub_itself(&mut self, slot: u32, buf: u64, ep0: &mut Self::Ep0) -> Look {
        clear(buf, 4);
        if !self.control(ep0, slot, setup(0xA0, 0, 0, 0, 4), Some((buf, 4))) {
            return DEAD;
        }
        let change = unsafe { read_volatile((buf + 2) as *const u16) };
        for f in 0..2u16 {
            if change & 1 << f != 0 && !self.control(ep0, slot, setup(0x20, 1, f, 0, 0), None) {
                return DEAD;
            }
        }
        Look { noise: change & 3 == 0, ..Look::default() }
    }

    #[allow(clippy::too_many_arguments)]
    fn hub_port_change(&mut self, frames: &mut FrameAllocator, slot: u32, at: At, buf: u64, ep0: &mut Self::Ep0, port: u8, quiet: bool) -> Look {
        let p = port as u16;
        let Some((st, change)) = self.hub_status(ep0, slot, buf, p) else { return DEAD };
        for f in hotplug::hub_acks(change) {
            if !self.control(ep0, slot, setup(0x23, 1, f, p, 0), None) {
                return DEAD;
            }
        }
        let Some(route) = hub::route(at.route, at.depth, port) else { return Look::default() };
        let (root, depth) = (at.root, at.depth + 1);
        let place = Place(root, route, depth);
        let mut log = crate::serial::Serial;
        let mut look = Look { noise: change & 0x1F == 0, ..Look::default() };
        let plugged = change & 1 != 0;
        if plugged || st & hub::CONNECTED == 0 {
            gone(self.state(), Place(root, route, depth));
        }
        if (plugged || st & hub::CONNECTED == 0) && self.state().slots.under(root, route, depth).is_some() {
            while let Some(s) = self.state().slots.under(root, route, depth) {
                self.drop_slot(frames, s);
            }
            let _ = writeln!(log, "usb: {}port {} unplugged", self.label(), place);
            look.noise = false;
        }
        // A port that keeps failing waits its turn.
        if !plugged || st & hub::CONNECTED == 0 || self.state().leaked > LEAK_MAX || quiet {
            return look;
        }
        let mut found = Found::default();
        look.dead = self.hub_port(frames, at, slot, ep0, buf, port, &mut found).is_err();
        look.tried = Some(found.any_input());
        self.start_new();
        let _ = writeln!(log, "usb: {}port {}: {}", self.label(), place, found);
        look
    }
}
