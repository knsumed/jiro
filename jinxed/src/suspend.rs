//! Suspend to RAM (ACPI S3) and the way back: everything on the disks, the
//! devices let go of, the CPU off (`arch::wake`), then each device started
//! again by its own driver, as at boot. Only jsh's task does this. A machine
//! that refuses to sleep comes back the same way.

use core::fmt::Write;
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};

use jinxed::memory::frames::Run;
use jinxed::sleep::{self, Sleep};
use lang::key;
use jinxed::memory::PAGE;

use crate::arch::{intr, irq, ps2mouse};
use crate::{backlight, block, cpus, disk, fb, hcd, i2cbus, input, lx, media, netdev, pci, power, process, rtc, sched, serial, sound, ui, vga, vinput, xhci};

/// Why the machine did not sleep.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// It has no S3: only its screen can go off.
    NoState,
    Installing,
    /// A disk did not write out what it holds.
    Disk,
    /// Its firmware did not put it to sleep.
    Refused,
}

impl Why {
    pub fn text(self) -> &'static str {
        match self {
            Why::NoState => key!("this machine has no suspend to RAM: only its screen goes off"),
            Why::Installing => key!("not while installing"),
            Why::Disk => key!("not asleep: a disk did not write what it holds"),
            Why::Refused => key!("the machine did not go to sleep"),
        }
    }
}

static mut SETTINGS: Sleep = Sleep::DEFAULT;

pub fn settings() -> Sleep {
    // SAFETY: jsh's task only.
    unsafe { SETTINGS }
}

/// At boot, once the files are there.
pub fn read_settings() {
    let mut text = [0u8; sleep::FILE_MAX];
    if let Ok(n) = disk::files().read(sleep::PATH, 0, &mut text) {
        // SAFETY: as above.
        unsafe { SETTINGS = Sleep::parse(&text[..n]) };
    }
}

/// From now on, and kept in their file. False if the disk said no.
pub fn set(s: Sleep) -> bool {
    // SAFETY: as above.
    unsafe { SETTINGS = s };
    let mut out = [0u8; sleep::FILE_MAX];
    let n = s.write(&mut out);
    disk::files().write(sleep::PATH, &out[..n]).is_ok()
}

static ASKED: AtomicBool = AtomicBool::new(false);

/// Sleeps at the next `poll`: not from the middle of what the desktop does.
pub fn ask() {
    ASKED.store(true, Relaxed);
}

/// Sleeps if it was asked to, or if nobody used the machine for as long as
/// the settings say.
pub fn poll() {
    let idle = || wise() && settings().after(power::state().mains).zip(ui::idle::since()).is_some_and(|(after, since)| since >= after);
    if !ASKED.swap(false, Relaxed) && !idle() {
        return;
    }
    if let Err(why) = now() {
        ui::warn(why.text());
    }
    // Not again at once, if it did not sleep.
    ui::idle::touched();
}

/// The devices are being let go of, or started again: the timer only counts.
static BUSY: AtomicBool = AtomicBool::new(false);

pub fn busy() -> bool {
    BUSY.load(Relaxed)
}

/// Pages for the list of the frames that drivers take.
const KEPT_PAGES: u64 = 4;

/// At boot, before the first driver: from here the frames taken are the
/// drivers', which find them again after a sleep.
pub fn drivers_first() {
    let frames = process::frames();
    if let Some(at) = frames.alloc_contiguous(KEPT_PAGES) {
        // SAFETY: fresh, identity-mapped frames, kept for good; zeros are
        // empty places.
        frames.set_kept(unsafe {
            core::ptr::write_bytes(at as *mut u8, 0, (KEPT_PAGES * PAGE) as usize);
            core::slice::from_raw_parts_mut(at as *mut Run, (KEPT_PAGES * PAGE) as usize / size_of::<Run>())
        });
    }
    frames.keep(true);
}

/// Most PCI functions put back as they were; those past it only get what the
/// firmware gives them.
const FUNCTIONS: usize = 96;
/// Their first registers: the addresses they answer at, and for bridges what
/// is behind them.
type Saved = [Option<(pci::Device, [u32; 16])>; FUNCTIONS];
static mut PCI: Saved = [None; FUNCTIONS];

fn is_bridge(d: &pci::Device) -> bool {
    d.is_bridge() || d.is_vmd()
}

/// Notes what the PCI functions are set to, then keeps the devices from the
/// memory: it must not change under the machine as it falls asleep.
fn save_pci() {
    // SAFETY: jsh's task only.
    let all = unsafe { &mut *core::ptr::addr_of_mut!(PCI) };
    *all = [None; FUNCTIONS];
    for (place, d) in all.iter_mut().zip(pci::devices()) {
        *place = Some((d, core::array::from_fn(|i| d.read(4 * i as u8))));
    }
    // All of them, more than are put back.
    for d in pci::devices().filter(|d| !is_bridge(d)) {
        d.write(4, d.read(4) & 0xFFFF & !0b100);
    }
}

/// In the order found, a bridge comes before what is behind it.
fn restore_pci() {
    // SAFETY: as in `save_pci`.
    for (d, regs) in unsafe { (*core::ptr::addr_of!(PCI)).iter().flatten() } {
        // Another device there, or none: its driver will not find its own.
        if d.read(0) != regs[0] {
            continue;
        }
        let bridge = regs[3] >> 16 & 0x7F == 1;
        for i in (3..16).rev() {
            // A bridge's errors, in the upper half: written, they are cleared.
            let v = if bridge && i == 7 { regs[i] & 0xFFFF } else { regs[i] };
            if d.read(4 * i as u8) != regs[i] {
                d.write(4 * i as u8, v);
            }
        }
        // The drivers let the devices reach the memory again.
        d.write(4, regs[1] & 0xFFFF & if bridge || d.is_vmd() { !0 } else { !0b100 });
    }
}

/// Whether arcane may sleep by itself: it can, and its screen comes back.
pub fn wise() -> bool {
    power::can_suspend() && fb::comes_back()
}

/// Puts the machine to sleep. Once it is awake again: for how many seconds
/// it slept.
pub fn now() -> Result<u64, Why> {
    if ui::installing() {
        return Err(Why::Installing);
    }
    if !power::can_suspend() {
        ui::lock_now();
        serial::write_str("suspend: this machine has no S3: only the screen goes off\n");
        ui::idle::dark();
        return Err(Why::NoState);
    }
    // The state is for one CPU: the others have to be stopped, and lose theirs.
    let Some(cpus) = cpus::alone() else {
        serial::write_str("suspend: a CPU did not stop: not asleep\n");
        return Err(Why::Refused);
    };
    let slept = sleep(cpus);
    cpus::again(cpus);
    slept
}

/// `now`, on the only CPU that runs; `others` have been stopped.
fn sleep(others: u64) -> Result<u64, Why> {
    // Before the disks are looked after: what comes after must be short.
    let kept = media::flush() && {
        lx::shared::write_all();
        disk::files().sync().is_ok()
    } && block::disks().filter(|d| !d.removable()).all(|d| d.flush().is_ok());
    if !kept {
        serial::write_str("suspend: a disk did not write what it holds: not asleep\n");
        return Err(Why::Disk);
    }
    ui::lock_now();
    serial::write_str("suspend: asleep\n");
    serial::flush();
    let mark = disk::mark();
    let ram = power::ram();
    let frames = process::frames();
    i2cbus::stop();
    crate::rtw::stop();
    crate::iwl::stop();
    crate::mtw::stop();
    crate::ath::stop();
    BUSY.store(true, Relaxed);
    let keys = ps2mouse::config();
    xhci::stop(frames);
    crate::usbbus::all_gone();
    hcd::stop(frames);
    fb::save();
    let text = if fb::active() { None } else { vga::Saved::new(frames) };
    save_pci();
    let before = rtc::cmos().unix();
    let slept = power::sleep();

    if slept {
        cpus::reset(others);
        serial::init();
        // Its firmware may keep the devices from the memory again.
        power::devices_free(&mut serial::Serial, crate::arch::intr::platform());
    }
    restore_pci();
    if let Some(c) = keys {
        ps2mouse::keyboard_on(c);
    }
    irq::keys_before();
    // Before the first tick, or that one counts the sleep too.
    irq::slept();
    // Without the timer nothing would wait or end: a reset is better, with
    // everything on the disks.
    if intr::start().is_none() {
        serial::write_str("suspend: the timer did not come back\n");
        serial::flush();
        power::reset();
    }
    power::woken();
    backlight::woken();
    let seconds = (rtc::cmos().unix() - before).max(0) as u64;
    sched::slept(seconds * 1000);
    lx::misc::clock_moved();
    lx::slept(seconds * 1000);

    fb::restore();
    if let Some(t) = text {
        t.restore(frames);
    }
    // USB first: its disks are disks too.
    frames.start_again();
    frames.keep(true);
    xhci::init(frames, ram);
    hcd::init(frames, ram, |_, _, _| {});
    vinput::init(frames, ram);
    block::detect_again(frames, ram);
    frames.keep(false);
    sound::woken(frames, ram);
    netdev::woken(frames, ram);
    frames.started_again();
    input::woken();
    media::forget_all();
    ui::woken();
    BUSY.store(false, Relaxed);
    i2cbus::woken();
    if !disk::woken(mark) {
        serial::write_str("suspend: the disk of the files is not there, or not as it was: it is not written to\n");
        ui::disk_gone();
    }
    if !slept {
        serial::write_str("suspend: the machine did not go to sleep\n");
        return Err(Why::Refused);
    }
    let _ = writeln!(serial::Serial, "suspend: awake after {seconds} s");
    Ok(seconds)
}
