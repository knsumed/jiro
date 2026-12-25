//! Touchpads, touch screens and keyboards on I2C (`jinxed::i2c`), as the
//! machine's ACPI code tells of them (`jinxed::acpi::i2c`): their
//! controllers' registers, and the timer that asks for their reports.
//!
//! They say that they have a report with a pin of the chipset, and each
//! chipset has its own way with its pins. So jinxed asks: at every tick (100
//! times a second) while something happens, at every third one after a
//! second of quiet. By the count of registers read and written that is some
//! 40 to 100 of about 1 us each time: at most 1 percent of the CPU while a
//! finger moves, and a third of that at rest.
// shortcut: no interrupt, also for the few that have one of the I/O APIC's,
// when the CPU is to sleep for longer than a tick.

use core::fmt::{self, Write};
use core::ptr::addr_of_mut;

use jinxed::acpi::i2c::{Input, Place, Signal, Why, MAX};
use jinxed::i2c::designware::{self, Bus, Family, Fault, Target};
use jinxed::i2c::hid::{self, Device, Failed, Link, To, DESCRIPTION};
use jinxed::memory::{device_memory_ok, PAGE};
use jinxed::usb::pad::Id;

use crate::arch::{clock, irq, phys_bits};
use crate::input::{self, What};
use crate::regs::Regs;
use crate::{mmio, pci, power, process, sched, serial};

/// Quiet for so long, a device is asked every so many ms.
const QUIET_MS: u64 = 1000;
const REST_MS: u64 = 30;
/// Reports asked for at once: most pads send more than one a tick.
const AT_ONCE: usize = 3;
/// Reads that fail one after another, or ms one takes, before a bus is
/// started again; and how often that is tried without a report in between.
const FAILS: u8 = 8;
const LONGEST_MS: u64 = 100;
const TRIES: u8 = 4;
/// The most a report may have: USB's is no longer.
const ROOM: usize = 1027;

/// The registers for `jinxed::i2c`, which waits in between; with `task` the
/// interrupts get their turn meanwhile.
struct Hand {
    regs: Regs,
    task: bool,
}

impl designware::Regs for Hand {
    fn get(&mut self, at: u32) -> u32 {
        self.regs.r32(at as u64)
    }

    fn set(&mut self, at: u32, v: u32) {
        self.regs.w32(at as u64, v);
    }

    fn wait(&mut self, us: u32) {
        clock::delay_us(us);
        if self.task {
            irq::window();
        }
    }
}

/// A controller, and the reads under way on it.
struct Line {
    place: Place,
    node: u32,
    regs: Regs,
    family: Family,
    bus: Bus,
    /// The device being read, since when, and how many bytes.
    busy: Option<(usize, u64, usize)>,
}

/// A device found, whether it works or not.
struct One {
    input: Input,
    line: usize,
    what: What,
    state: Result<Works, Failed>,
}

#[derive(Clone, Copy)]
struct Works {
    device: Device,
    /// Its number in `input`, and bytes to read for a report.
    n: u8,
    piece: usize,
    /// The last report, and when it is asked again.
    last: u64,
    next: u64,
    fails: u8,
    tries: u8,
}

struct State {
    lines: [Option<Line>; MAX],
    ones: [Option<Result<One, Why>>; MAX],
    /// The timer may use the buses: no one else does.
    ready: bool,
    /// The device whose turn it is, and when a broken bus is seen to.
    turn: usize,
    repair: u64,
}

static mut STATE: State = State { lines: [const { None }; MAX], ones: [const { None }; MAX], ready: false, turn: 0, repair: 0 };
/// What is read, apart: all zeros, it costs nothing in the image.
static mut READ: [[u8; ROOM]; MAX] = [[0; ROOM]; MAX];

fn state() -> &'static mut State {
    // SAFETY: one CPU; the timer leaves all of it alone while `ready` is
    // off, which the task turns off before it lets interrupts in.
    unsafe { &mut *addr_of_mut!(STATE) }
}

/// One device, for `hid`. In the task only.
struct Way<'a> {
    line: &'a mut Line,
    to: Target,
}

impl Link for Way<'_> {
    fn transfer(&mut self, out: &[u8], into: &mut [u8]) -> Result<(), Fault> {
        self.line.bus.transfer(&mut Hand { regs: self.line.regs, task: true }, self.to, out, into)
    }

    fn wait(&mut self, ms: u32) {
        for _ in 0..ms {
            clock::delay_us(1000);
            irq::window();
        }
    }
}

fn to(i: &Input) -> Target {
    (i.address, i.fast)
}

/// Late at boot, once the ACPI code runs: finds the devices and starts them.
pub fn start(log: &mut dyn Write) {
    let s = state();
    for (k, found) in power::i2c_inputs().into_iter().enumerate() {
        let Some(found) = found else { continue };
        s.ones[k] = Some(found.map(|input| one(s, input)).map_err(|why| {
            let _ = writeln!(log, "i2c: an input device: {}", why.text());
            why
        }));
        if let Some(Ok(o)) = &s.ones[k] {
            let _ = writeln!(log, "i2c: {o}");
        }
    }
    s.ready = true;
}

fn one(s: &mut State, input: Input) -> One {
    let mut o = One { input, line: 0, what: What::default(), state: Err(Failed::Bus(Fault::Absent)) };
    let c = &input.controller;
    let known = s.lines.iter().position(|l| l.as_ref().is_some_and(|l| l.place == c.place));
    let Some(line) = known.or_else(|| {
        power::power_up(c.node);
        let (regs, family) = registers(&input)?;
        let free = s.lines.iter().position(|l| l.is_none())?;
        let mut l = Line { place: c.place, node: c.node, regs, family, bus: Bus::new(family, c.timing), busy: None };
        let on = l.bus.start(&mut Hand { regs, task: true });
        s.lines[free] = Some(l);
        o.line = free;
        on.map_err(|f| o.state = Err(Failed::Bus(f))).is_ok().then_some(free)
    }) else {
        return o;
    };
    o.line = line;
    let Some(l) = &mut s.lines[line] else { return o };
    power::power_up(input.node);
    let Some(page) = process::frames().alloc_contiguous(DESCRIPTION as u64 / PAGE) else { return o };
    // SAFETY: fresh, identity-mapped frames, given back below.
    let buf = unsafe { &mut *(page as *mut [u8; DESCRIPTION]) };
    let way = &mut Way { line: l, to: to(&input) };
    o.state = match hid::start(way, input.register, buf) {
        Ok((device, len)) => {
            let id = Id { vendor: device.vendor, product: device.product, version: device.version };
            let got = input::wired(&buf[..len], id);
            got.ok_or(Failed::Descriptor).map(|(n, what)| {
                o.what = what;
                modes(way, &device, n);
                // Whole reports, but not the rest a device may have room for.
                let piece = (input::longest(n) + 2).min(device.longest as usize).min(ROOM);
                Works { device, n, piece, last: sched::now_ms(), next: 0, fails: 0, tries: 0 }
            })
        }
        Err(f) => Err(f),
    };
    process::frames().free_contiguous(page, DESCRIPTION as u64 / PAGE);
    o
}

/// The controller's registers, if they are where no memory is.
fn registers(i: &Input) -> Option<(Regs, Family)> {
    let (frames, ram) = (process::frames(), power::ram());
    match i.controller.place {
        Place::Memory(at) => {
            let fits = device_memory_ok(ram, at, designware::LEN, phys_bits());
            Some((Regs(fits.then(|| mmio::map(frames, at, designware::LEN))??), i.controller.family?))
        }
        Place::Pci(of) => {
            let dev = pci::Device::at(((of >> 16) as u8, (of >> 11) as u8 & 31, (of >> 8) as u8 & 7));
            let (vendor, device) = dev.vendor_device();
            let family = Family::of(vendor, device)?;
            // It has no memory of jinxed's to reach: no DMA is asked of it.
            dev.enable_memory_and_dma();
            Some((Regs::map(&dev, 0, 0, designware::LEN, frames, ram)?, family))
        }
    }
}

/// Tells a touchpad to say where its fingers are.
fn modes(way: &mut Way, d: &Device, n: u8) {
    for (id, b, len) in (0..input::MODES).map_while(|k| input::modes(n, k)) {
        let _ = way.transfer(d.report(To::Feature, id, &b[..len]).bytes(), &mut []);
    }
}

/// From the timer: takes what came, and asks for more.
pub fn tick(now: u64) {
    let s = state();
    if !s.ready {
        return;
    }
    let mut any = false;
    for k in 0..MAX {
        let State { lines, ones, turn, .. } = &mut *s;
        let Some(l) = &mut lines[k] else { continue };
        // SAFETY: the timer's only, as `state`.
        let buf = unsafe { &mut (*addr_of_mut!(READ))[k] };
        any |= goes_on(l, ones, buf, now);
        if l.busy.is_some() {
            continue;
        }
        // Whose turn it is, of those on this bus.
        let next = (1..=MAX).map(|i| (*turn + i) % MAX).find(|&i| works(&mut ones[i]).is_some_and(|(line, w)| line == k && w.fails < FAILS && now >= w.next));
        let Some(i) = next else { continue };
        *turn = i;
        let Some(Ok(o)) = &mut ones[i] else { continue };
        let Ok(w) = &mut o.state else { continue };
        let quiet = now.saturating_sub(w.last) >= QUIET_MS;
        w.next = if quiet { now + REST_MS } else { now };
        let count = if quiet { 1 } else { (l.bus.room() / w.piece).min(ROOM / w.piece).clamp(1, AT_ONCE) };
        let hand = &mut Hand { regs: l.regs, task: false };
        let asked = l.bus.begin(hand, to(&o.input)).and_then(|_| l.bus.step(hand, &[], &mut buf[..count * w.piece], w.piece));
        match asked {
            Ok(_) => l.busy = Some((i, now, count * w.piece)),
            Err(_) => w.fails += 1,
        }
    }
    if any {
        sched::wake_key();
    }
}

fn works(o: &mut Option<Result<One, Why>>) -> Option<(usize, &mut Works)> {
    let Some(Ok(o)) = o else { return None };
    o.state.as_mut().ok().map(|w| (o.line, w))
}

/// The read under way on a bus, if there is one: true if a report came.
fn goes_on(l: &mut Line, ones: &mut [Option<Result<One, Why>>; MAX], buf: &mut [u8; ROOM], now: u64) -> bool {
    let Some((i, since, len)) = l.busy else { return false };
    let Some((_, w)) = works(&mut ones[i]) else { return false };
    let hand = &mut Hand { regs: l.regs, task: false };
    match l.bus.step(hand, &[], &mut buf[..len], w.piece) {
        Ok(false) if now.saturating_sub(since) < LONGEST_MS => return false,
        Ok(true) => {}
        late => {
            if late.is_ok() {
                l.bus.stop(hand);
            }
            l.busy = None;
            w.fails += 1;
            return false;
        }
    }
    (l.busy, w.fails) = (None, 0);
    let mut any = false;
    for r in buf[..len].chunks_exact(w.piece).filter_map(hid::report) {
        input::report(w.n, r, now);
        // From rest to every tick at once.
        (w.last, w.next, w.tries, any) = (now, now, 0, true);
    }
    any
}

/// Takes the buses from the timer, and waits for what is under way. The
/// caller sets `ready` again.
fn alone(s: &mut State) {
    s.ready = false;
    for l in s.lines.iter_mut().flatten() {
        if l.busy.take().is_some() {
            l.bus.stop(&mut Hand { regs: l.regs, task: true });
        }
    }
}

/// From the main loop: the lights of the keyboards, and a bus that broke.
pub fn poll() {
    let s = state();
    if !s.ready {
        return;
    }
    let now = sched::now_ms();
    for i in 0..MAX {
        let Some((line, &mut w)) = works(&mut s.ones[i]) else { continue };
        if w.fails >= FAILS {
            if now >= s.repair {
                s.repair = now + 1000;
                input::release(w.n, now);
                alone(s);
                repair(s, i);
                s.ready = true;
            }
            continue;
        }
        let Some((id, b, len)) = input::lights(w.n) else { continue };
        alone(s);
        if let (Some(l), Some(Ok(o))) = (&mut s.lines[line], &s.ones[i]) {
            let _ = Way { line: l, to: to(&o.input) }.transfer(w.device.report(To::Output, id, &b[..len]).bytes(), &mut []);
        }
        s.ready = true;
    }
}

/// Starts the bus of device `i` again, and the device. After some tries in
/// vain it is given up.
fn repair(s: &mut State, i: usize) {
    let Some(Ok(o)) = &mut s.ones[i] else { return };
    let (Some(l), Ok(w)) = (&mut s.lines[o.line], &mut o.state) else { return };
    w.tries += 1;
    match again(l, &o.input, w) {
        Ok(()) => (w.fails, w.next) = (0, 0),
        Err(f) if w.tries >= TRIES => {
            input::detach(w.n, sched::now_ms());
            let _ = writeln!(serial::Serial, "i2c: a device is given up: {}", f.text());
            o.state = Err(Failed::Bus(f));
        }
        Err(_) => {}
    }
}

fn again(l: &mut Line, input: &Input, w: &Works) -> Result<(), Fault> {
    l.bus.start(&mut Hand { regs: l.regs, task: true })?;
    let way = &mut Way { line: l, to: to(input) };
    hid::wake(way, &w.device)?;
    modes(way, &w.device, w.n);
    Ok(())
}

/// Before a suspend: the devices sleep, the controllers do nothing.
pub fn stop() {
    let s = state();
    alone(s);
    for o in s.ones.iter().flatten().flatten() {
        if let (Some(l), Ok(w)) = (&mut s.lines[o.line], &o.state) {
            input::release(w.n, sched::now_ms());
            let _ = Way { line: l, to: to(&o.input) }.transfer(w.device.power(false).bytes(), &mut []);
        }
    }
    for l in s.lines.iter_mut().flatten() {
        l.bus.stop(&mut Hand { regs: l.regs, task: true });
    }
}

/// After it: all of them from the start. Those that do not come back at
/// once are tried again by `poll`.
pub fn woken() {
    let s = state();
    for l in s.lines.iter().flatten() {
        if let Place::Pci(of) = l.place {
            pci::Device::at(((of >> 16) as u8, (of >> 11) as u8 & 31, (of >> 8) as u8 & 7)).enable_memory_and_dma();
        }
        power::power_up(l.node);
    }
    for o in s.ones.iter_mut().flatten().flatten() {
        let (Some(l), Ok(w)) = (&mut s.lines[o.line], &mut o.state) else { continue };
        power::power_up(o.input.node);
        (w.tries, w.next) = (0, 0);
        w.fails = if again(l, &o.input, w).is_ok() { 0 } else { FAILS };
    }
    s.ready = true;
}

impl fmt::Display for One {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let i = &self.input;
        write!(f, "address {:#04x}, {} kHz, ", i.address, if i.fast { 400 } else { 100 })?;
        match i.signal {
            Signal::None => f.write_str("no interrupt, ")?,
            Signal::Pin => f.write_str("a pin for its interrupt, ")?,
            Signal::Line { gsi, low, level } => write!(f, "interrupt {gsi} ({} {}), ", if level { "level" } else { "edge" }, if low { "low" } else { "high" })?,
        }
        match i.controller.place {
            Place::Memory(at) => write!(f, "controller at {at:#x}")?,
            Place::Pci(of) => write!(f, "controller {:02x}:{:02x}.{}", of >> 16, of >> 11 & 31, of >> 8 & 7)?,
        }
        if let Some(l) = state().lines[self.line].as_ref().filter(|l| l.place == i.controller.place) {
            write!(f, " ({:?})", l.family)?;
        }
        match &self.state {
            Ok(w) => write!(
                f,
                ": {:04x}:{:04x}, {} bytes a report (keys: {}, pointer: {}, touchpad: {})",
                w.device.vendor,
                w.device.product,
                w.piece - 2,
                self.what.keys,
                self.what.pointer,
                self.what.touchpad
            ),
            Err(e) => write!(f, ": {}", e.text()),
        }
    }
}

/// For the hardware report: each device, and what came of it.
pub fn seen(mut f: impl FnMut(fmt::Arguments)) {
    let s = state();
    for o in s.ones.iter().flatten() {
        match o {
            Ok(o) => f(format_args!("{o}")),
            Err(why) => f(format_args!("not used: {}", why.text())),
        }
    }
    if s.ones.iter().all(|o| o.is_none()) {
        f(format_args!("none that the ACPI code tells of"));
    }
}

/// How many there are that do not work.
pub fn missed() -> u32 {
    power::state().i2c_inputs.saturating_sub(state().ones.iter().flatten().flatten().filter(|o| o.state.is_ok()).count() as u32)
}
