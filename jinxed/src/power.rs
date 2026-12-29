//! Turning the machine off and starting it again, by ACPI (what
//! `jinxed::acpi` found in its tables at boot), with older ways after it; and
//! the machine under its ACPI code (`jinxed::acpi::aml`), from which jinxed
//! knows the battery, the lid, the power button and the temperature.

use core::fmt::Write;
use core::ptr::addr_of_mut;

use jinxed::acpi::aml::{self, Machine};
use jinxed::acpi::devices::{self, Devices, Event, Hot, State};
use jinxed::acpi::i2c;
use jinxed::acpi::platform::{self, Platform};
use jinxed::acpi::{self, Power, Reset};
use jinxed::klog::End;
use lang::key;
use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{overlaps_ram, MemRegion, PAGE};

use crate::arch::{self, clock, wake, inb, inl, inw, irq, outb, outl, outw};
use crate::{backlight, cpus, disk, mmio, process, rtc, sched, serial, ui};

/// In the PM1 control register: the chipset is in ACPI mode; the sleep
/// type's place; sleep now.
const SCI_EN: u16 = 1;
const SLP_TYP: u32 = 10;
const SLP_EN: u16 = 1 << 13;

static mut POWER: Power = Power { pm1a: 0, pm1b: 0, off: None, smi_cmd: 0, enable: 0, reset: None };

pub struct Memory<'a>(&'a mut FrameAllocator);

impl acpi::Phys for Memory<'_> {
    fn peek<R>(&mut self, at: u64, len: u64, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
        mmio::peek(self.0, at, len, f)
    }
}

/// At boot: reads the ACPI tables from the RSDP the UEFI firmware gave
/// (0: a BIOS, where it is looked for): the interrupt controllers and timers
/// they tell of, and whether they say how to turn the machine off.
pub fn init(frames: &mut FrameAllocator, ram: &'static [MemRegion], rsdp: u64) -> (Platform, bool) {
    let mut mem = Memory(frames);
    let rsdp = if rsdp != 0 { Some(rsdp) } else { acpi::find_rsdp(&mut mem) };
    unsafe { (*addr_of_mut!(RAM), *addr_of_mut!(RSDP)) = (ram, rsdp.unwrap_or(0)) };
    let platform = rsdp.map_or(Platform::OLD, |at| platform::read(&mut mem, at));
    let Some(mut p) = rsdp.and_then(|at| acpi::read(&mut mem, at)) else { return (platform, false) };
    // Its register stays mapped: a restart may come with no memory left.
    if let Some((Reset::Memory(at), v)) = p.reset {
        p.reset = mmio::map(mem.0, at, 1).map(|virt| (Reset::Memory(virt), v));
    }
    unsafe { *addr_of_mut!(POWER) = p };
    (platform, p.pm1a != 0 && p.off.is_some())
}

/// The devices reach the memory (`platform::remap_off`). Before any of them
/// is used, once the clock runs.
pub fn devices_free(log: &mut dyn Write, p: &Platform) {
    for &at in p.remap.iter().filter(|at| **at != 0) {
        let Some(regs) = mmio::map(process::frames(), at, 4096) else { continue };
        let _ = match platform::remap_off(&crate::regs::Regs(regs)) {
            Some(false) => Ok(()),
            Some(true) => writeln!(log, "dma: the firmware kept the devices from the memory: no more"),
            None => writeln!(log, "dma: the firmware keeps the devices from the memory: disks and USB may not work"),
        };
    }
}

fn delay_ms(ms: u32) {
    clock::delay_us(ms * 1000);
}

/// The machine as its ACPI code reaches it.
struct Hardware;

/// Its RAM, where that code may not write; and the word shared with the
/// firmware that says who has the hardware (0: none).
static mut RAM: &[MemRegion] = &[];
/// Where its tables start (0: it has none).
static mut RSDP: u64 = 0;
static mut GLOBAL_LOCK: u64 = 0;
/// The firmware's table (FACS, mapped for good; 0: none), and in it: where
/// it jumps to when the machine wakes, the word above, and the newer place
/// for the first, which jinxed does not use.
static mut FACS: u64 = 0;
const FACS_LEN: u64 = 64;
const VECTOR: u64 = 12;
const LOCK: u64 = 16;
const X_VECTOR: u64 = 24;
/// The page the CPU wakes in, if the machine can suspend (0: it cannot).
static mut WAKE_PAGE: u64 = 0;
/// The sleep types of the state being entered.
static mut TYPES: (u8, u8) = (0, 0);

/// The interrupt controllers, the timer and the keyboard are jinxed's.
fn is_ours(port: u16) -> bool {
    matches!(port, 0x20 | 0x21 | 0x40..=0x43 | 0x60 | 0x64 | 0xA0 | 0xA1)
}

impl aml::Host for Hardware {
    fn memory(&mut self, at: u64, size: usize, write: Option<u64>) -> Option<u64> {
        at.checked_add(size as u64)?;
        let Some(v) = write else {
            return mmio::peek(process::frames(), at, size as u64, |b| {
                // SAFETY: `b` is `size` bytes long. Volatile and in one
                // piece where it can be: it may be a device's register.
                unsafe {
                    match b.len() {
                        2 => (b.as_ptr() as *const u16).read_volatile() as u64,
                        4 => (b.as_ptr() as *const u32).read_volatile() as u64,
                        8 => (b.as_ptr() as *const u64).read_volatile(),
                        _ => b.as_ptr().read_volatile() as u64,
                    }
                }
            });
        };
        if overlaps_ram(unsafe { *addr_of_mut!(RAM) }, at, size as u64) {
            return None;
        }
        // SAFETY: `size` bytes mapped just now, none of them jinxed's.
        mmio::poke(process::frames(), at, size as u64, |p| unsafe {
            match size {
                2 => (p as *mut u16).write_volatile(v as u16),
                4 => (p as *mut u32).write_volatile(v as u32),
                8 => (p as *mut u64).write_volatile(v),
                _ => (p as *mut u8).write_volatile(v as u8),
            }
        })?;
        Some(0)
    }

    fn port(&mut self, at: u16, size: usize, write: Option<u32>) -> Option<u32> {
        at.checked_add(size as u16 - 1)?;
        if (at..at + size as u16).any(is_ours) {
            return Some(0);
        }
        // SAFETY: a port the machine's own code names, and not one jinxed
        // drives the CPU with.
        Some(unsafe {
            match (size, write) {
                (1, Some(v)) => outb(at, v as u8),
                (2, Some(v)) => outw(at, v as u16),
                (4, Some(v)) => outl(at, v),
                (1, None) => return Some(inb(at) as u32),
                (2, None) => return Some(inw(at) as u32),
                (4, None) => return Some(inl(at)),
                _ => return None,
            }
            0
        })
    }

    fn delay(&mut self, us: u32) {
        // Of all calls together: a wait for the controller is many short ones.
        static mut CLOSED: u32 = 0;
        for _ in 0..us {
            clock::delay_us(1);
            // SAFETY: jinxed runs one thing at a time.
            unsafe {
                CLOSED += 1;
                if CLOSED < 1000 {
                    continue;
                }
                CLOSED = 0;
            }
            irq::window();
        }
    }

    fn ticks(&mut self) -> u64 {
        // The clock goes on, in a loop that only waits for it. Not `now_ms`:
        // the first CPU counts it, and may wait for the one that is here.
        irq::window();
        clock::us_since(0) * 10
    }

    fn lock(&mut self, take: bool) -> bool {
        use core::sync::atomic::{AtomicU32, Ordering::AcqRel, Ordering::Acquire};
        const PENDING: u32 = 1;
        const OWNED: u32 = 2;
        let at = unsafe { *addr_of_mut!(GLOBAL_LOCK) };
        if at == 0 {
            return true;
        }
        // SAFETY: the FACS, 4-aligned and mapped for good in `start`; the
        // firmware changes it with locked operations too.
        let word = unsafe { &*(at as *const AtomicU32) };
        if !take {
            let was = word.fetch_and(!(PENDING | OWNED), AcqRel);
            let p = unsafe { *addr_of_mut!(POWER) };
            if was & PENDING != 0 && p.pm1a != 0 {
                // The firmware waits: GBL_RLS tells it.
                unsafe { outw(p.pm1a, inw(p.pm1a) | 1 << 2) };
            }
            return true;
        }
        // 100 ms, then the firmware keeps it.
        for _ in 0..10_000 {
            // Both bits in one go, as ACPI asks: the firmware may take it
            // between two. Owned already: jinxed waits for it.
            let next = |was| Some(if was & OWNED == 0 { was & !PENDING | OWNED } else { was | PENDING });
            if word.fetch_update(AcqRel, Acquire, next).is_ok_and(|was| was & OWNED == 0) {
                return true;
            }
            self.delay(10);
        }
        false
    }
}

/// In .bss: `start` fills it and says so.
static mut DEVICES: core::mem::MaybeUninit<Devices<'static>> = core::mem::MaybeUninit::uninit();
static mut STARTED: bool = false;

fn devices() -> Option<&'static mut Devices<'static>> {
    // SAFETY: written once by `start`; jinxed runs one thing at a time.
    unsafe { STARTED.then(|| (*addr_of_mut!(DEVICES)).assume_init_mut()) }
}

/// Late at boot: loads the machine's ACPI code, and finds the devices it
/// knows.
pub fn start(log: &mut dyn Write) {
    let (ram, rsdp) = unsafe { (*addr_of_mut!(RAM), *addr_of_mut!(RSDP)) };
    if rsdp == 0 {
        return;
    }
    let mut mem = Memory(process::frames());
    let mut tables = [0; acpi::CODE_TABLES];
    let Some((n, events)) = acpi::find_code(&mut mem, rsdp, &mut tables) else { return };
    let len = |mem: &mut Memory, at| acpi::code_table(mem, at, |t| t.len()).unwrap_or(0);
    let code: usize = tables[..n].iter().map(|&at| len(&mut mem, at)).sum();
    if code == 0 || code > aml::CODE_MAX {
        return;
    }
    let pages = (aml::arena_words(code) as u64 * 8).div_ceil(PAGE);
    let Some(at) = mem.0.alloc_contiguous(pages) else {
        let _ = writeln!(log, "power: too little memory for its ACPI code");
        return;
    };
    // SAFETY: fresh frames, identity-mapped, kept for good.
    let arena = unsafe { core::slice::from_raw_parts_mut(at as *mut u64, (pages * PAGE / 8) as usize) };
    let Some(mut m) = Machine::new(arena, code) else { return };
    for &at in &tables[..n] {
        acpi::code_table(&mut mem, at, |t| m.add(t));
    }
    if events.facs != 0 && events.facs % 4 == 0 && acpi::Phys::peek(&mut mem, events.facs, 4, |b| b == b"FACS") == Some(true) {
        if let Some(at) = mmio::map(mem.0, events.facs, FACS_LEN) {
            unsafe { (FACS, GLOBAL_LOCK) = (at, at + LOCK) };
        }
    }
    // Before any of its code: the firmware then leaves the hardware to it.
    enable();
    m.load(&mut Hardware);
    let (names, wrong) = (m.names(), m.skipped);
    // SAFETY: the one place that writes it, before STARTED.
    let d = unsafe {
        let d = (*addr_of_mut!(DEVICES)).write(Devices::new(m, events));
        d.init(&mut Hardware);
        STARTED = true;
        if FACS != 0 && (*addr_of_mut!(POWER)).pm1a != 0 && d.sleep_types(devices::SUSPEND, &mut Hardware).is_some() {
            WAKE_PAGE = wake::page(ram).unwrap_or(0);
        }
        d
    };
    let _ = write!(log, "power: ACPI, {n} tables, {names} names");
    if wrong > 0 {
        let _ = write!(log, ", {wrong} wrong");
    }
    let _ = writeln!(log, "{}{}", if d.machine.ec.is_some() { ", an embedded controller" } else { "" }, if can_suspend() { "" } else { ", no suspend" });
}

/// Whether the machine has suspend to RAM, and jinxed can wake from it.
pub fn can_suspend() -> bool {
    unsafe { WAKE_PAGE != 0 }
}

/// `f` with a way to read what the firmware left in memory.
pub fn firmware(f: impl FnOnce(&mut Memory)) {
    f(&mut Memory(process::frames()));
}

/// Where its ACPI tables start (0: it has none).
pub fn rsdp() -> u64 {
    unsafe { RSDP }
}

/// Its memory, as the firmware gave it.
pub fn ram() -> &'static [MemRegion] {
    unsafe { *addr_of_mut!(RAM) }
}

pub fn state() -> State {
    devices().map_or(State::default(), |d| *d.state())
}

/// The input devices on I2C the ACPI code tells of, and why it is no use.
pub fn i2c_inputs() -> [Option<Result<i2c::Input, i2c::Why>>; i2c::MAX] {
    devices().map_or([None; i2c::MAX], |d| d.i2c_inputs(&mut Hardware))
}

/// Whether the ACPI code can set how bright the panel is.
pub fn has_panel() -> bool {
    panel_levels() != 0
}

pub fn panel_levels() -> usize {
    devices().map_or(0, |d| d.levels().as_slice().len())
}

/// The percent it says the panel is at.
pub fn panel_level() -> Option<u8> {
    devices()?.level()
}

/// Sets the panel to about `percent`, soon (`backlight::dimmed` then).
pub fn dim(percent: u8) {
    if let Some(d) = devices() {
        d.dim(percent, sched::now_ms());
    }
}

/// Gives the device that is `node` in the ACPI code its power.
pub fn power_up(node: u32) {
    if let Some(d) = devices() {
        i2c::power(&mut d.machine, node, &mut Hardware);
    }
}

pub fn next_due(other: Option<u64>) -> Option<u64> {
    let Some(next) = devices().map(|d| d.next()) else { return other };
    Some(other.map_or(next, |o| o.min(next)))
}

/// Looks at the events, and goes on with what is being read.
pub fn poll() {
    let Some(d) = devices() else { return };
    let now = sched::now_ms();
    if now < d.next() {
        return;
    }
    let before = *d.state();
    let event = d.poll(now, &mut Hardware);
    let state = *d.state();
    if state != before {
        let shown = jinxed::battery::of(&state);
        let new = shown != jinxed::battery::shown();
        if new {
            jinxed::battery::show(shown);
        }
        ui::power_changed(new);
    }
    match event {
        Some(Event::PowerButton) => {
            serial::write_str("power: the button\n");
            ui::power_button();
        }
        Some(Event::Lid { open }) => {
            serial::write_str(if open { "power: lid open\n" } else { "power: lid closed\n" });
            if !open {
                ui::lid_closed();
            }
        }
        Some(Event::Low(percent)) => {
            serial::write_str("power: battery low\n");
            ui::battery_low(percent);
        }
        Some(Event::Hot(key)) => {
            use jinxed::keyboard::Key;
            let _ = writeln!(serial::Serial, "power: a key by ACPI: {key:?}");
            match key {
                Hot::Louder => _ = ui::shortcut(Key::VolumeUp),
                Hot::Quieter => _ = ui::shortcut(Key::VolumeDown),
                Hot::Mute => _ = ui::shortcut(Key::Mute),
                Hot::Microphone => ui::notes::own(key!("the microphone"), if crate::sound::microphone_key() { key!("off") } else { key!("on") }, ""),
                Hot::Wireless => {
                    let on = !crate::air::with_air(|a| a.on);
                    crate::air::turn(on);
                    ui::notes::own(key!("wi-fi"), if on { key!("on") } else { key!("off") }, "");
                }
            }
        }
        Some(Event::Levels) => backlight::has_levels(),
        Some(Event::Dimmed) => backlight::dimmed(),
        Some(Event::Brighter(up)) => {
            // As a key: it turns a dark screen on again.
            ui::idle::touched();
            backlight::key(up, true);
        }
        None => {}
    }
}

/// Puts the chipset in ACPI mode, if it is not: its events and its power
/// are then the system's, not the firmware's.
fn enable() {
    let p = unsafe { *addr_of_mut!(POWER) };
    // SAFETY: the ports the machine's own tables name for this.
    unsafe {
        if p.pm1a != 0 && inw(p.pm1a) & SCI_EN == 0 && p.smi_cmd != 0 && p.enable != 0 {
            outb(p.smi_cmd, p.enable);
            for _ in 0..3000 {
                if inw(p.pm1a) & SCI_EN != 0 {
                    break;
                }
                delay_ms(1);
            }
        }
    }
}

/// What programs wrote is on the disk, not in its cache, before the power
/// goes.
fn flush() {
    crate::lx::shared::write_all();
    let _ = disk::files().sync();
}

/// Writes the sleep types (`TYPES`), then "now" too, as ACPI asks.
fn enter() {
    let p = unsafe { *addr_of_mut!(POWER) };
    // SAFETY: the ports the machine's own tables name for this.
    unsafe {
        for go in [0, SLP_EN] {
            for (port, typ) in [(p.pm1a, TYPES.0), (p.pm1b, TYPES.1)] {
                if port != 0 {
                    outw(port, inw(port) & !(7 << SLP_TYP | SLP_EN) | (typ as u16) << SLP_TYP | go);
                }
            }
        }
    }
}

/// The last thing before the memory alone is powered: what the CPU's caches
/// hold is in it. Comes back if the machine does not sleep.
extern "C" fn fall_asleep() {
    // SAFETY: writes the caches out.
    unsafe { core::arch::asm!("wbinvd", options(nostack)) };
    enter();
    // One that woke at once may say so without a reset.
    for _ in 0..5000 {
        delay_ms(1);
        if devices().is_some_and(|d| d.has_woken(&mut Hardware)) {
            return;
        }
    }
}

/// Suspends to RAM: true once the machine woke, false if it did not sleep.
/// `woken` then, once the timer goes.
pub fn sleep() -> bool {
    let page = unsafe { WAKE_PAGE };
    let Some(types) = devices().filter(|_| page != 0).and_then(|d| d.prepare(devices::SUSPEND, &mut Hardware)) else { return false };
    enable();
    // SAFETY: the FACS, mapped for good in `start`.
    unsafe {
        TYPES = types;
        ((FACS + VECTOR) as *mut u32).write_volatile(page as u32);
        ((FACS + X_VECTOR) as *mut u64).write_volatile(0);
    }
    wake::halt_late(ram(), page);
    let slept = wake::sleep(page, fall_asleep);
    enable();
    // SAFETY: as above. Not used for a restart.
    unsafe { ((FACS + VECTOR) as *mut u32).write_volatile(0) };
    slept
}

/// After `sleep`: tells the machine's own code, and reads its battery and
/// the rest again.
pub fn woken() {
    if let Some(d) = devices() {
        d.woken(sched::now_ms(), &mut Hardware);
    }
}

/// Turns the machine off. Returns if it is still on.
pub fn shut_down() {
    let cpus = cpus::alone();
    flush();
    let p = unsafe { *addr_of_mut!(POWER) };
    crate::kept::end(End::Clean);
    // As its code says, after its methods for that; or as the bytes of its
    // tables do.
    let told = devices().and_then(|d| d.prepare(devices::OFF, &mut Hardware));
    if let (Some(types), true) = (told.or(p.off), p.pm1a != 0) {
        serial::write_str(if told.is_some() { "power: off, by ACPI's methods\n" } else { "power: off, by ACPI\n" });
        serial::flush();
        enable();
        unsafe { TYPES = types };
        enter();
        delay_ms(2000);
    }
    serial::write_str("power: off, by the emulators' ports\n");
    serial::flush();
    // QEMU (new and old) and Bochs.
    unsafe {
        outw(0x604, 0x2000);
        outw(0xB004, 0x2000);
    }
    delay_ms(100);
    cpus::again(cpus.unwrap_or(0));
}

/// Starts the machine again, once the files are safe.
pub fn restart() -> ! {
    flush();
    serial::write_str("power: restart\n");
    crate::kept::end(End::Clean);
    serial::flush();
    reset()
}

pub fn reset() -> ! {
    cpus::stop_others();
    // SAFETY: the reset register the tables name, then the ways of older
    // machines: the keyboard controller, the chipset's port 0xCF9, and an
    // exception no gate can take.
    unsafe {
        match (*addr_of_mut!(POWER)).reset {
            Some((Reset::Port(p), v)) => outb(p, v),
            Some((Reset::Memory(at), v)) => (at as *mut u8).write_volatile(v),
            None => {}
        }
        delay_ms(100);
        outb(0x64, 0xFE);
        delay_ms(100);
        outb(0xCF9, 0x02);
        delay_ms(1);
        outb(0xCF9, 0x06);
        delay_ms(100);
        arch::idt::triple_fault()
    }
}

/// After a panic: time to read the screen, then a restart. The CMOS clock
/// counts, as interrupts are off; without one, the machine stays halted.
pub fn restart_after(seconds: u32) -> ! {
    let mut last = rtc::utc().second;
    let mut left = seconds;
    while left > 0 {
        delay_ms(10);
        let now = rtc::utc().second;
        if now != last {
            last = now;
            left -= 1;
        }
    }
    reset()
}
