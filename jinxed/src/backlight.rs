//! How bright a laptop's panel is: set by the machine's own ACPI code
//! (`power::dim`), or by the graphics chip's registers (`igpu::pwm`) where
//! that code is missing or changes nothing. Kept in `PATH`, across starts
//! and sleeps.

use core::fmt::Write;
use core::ptr::addr_of_mut;

use jinxed::acpi::devices::DARKEST;
use jinxed::igpu::{self, pwm};
use jinxed::settings::draw::Buf;

use crate::regs::Regs;
use crate::{disk, pci, power, process, sched, serial, ui};

const PATH: &str = "/arcane/system/brightness.txt";
/// After the last change of many, it goes to the disk.
const SETTLE_MS: u64 = 1500;
/// What a key adds or takes.
const STEP: u8 = 10;
/// A key may come from the keyboard and from the ACPI code too: one press.
const SAME_MS: u64 = 80;

struct Backlight {
    pwm: Option<pwm::Pwm<Regs>>,
    /// The ACPI code was seen to change nothing.
    acpi_dead: bool,
    /// The pulses' length before the ACPI code was asked, and the percent it
    /// was asked for.
    asked: Option<(u32, u8)>,
    /// In percent; 0: not known.
    level: u8,
    /// Written to the file then (0: it is there).
    save: u64,
    /// The last key: when, up or down, and whether the ACPI code told it.
    key: (u64, bool, bool),
}

static mut BACKLIGHT: Backlight = Backlight { pwm: None, acpi_dead: false, asked: None, level: 0, save: 0, key: (0, false, false) };

fn state() -> &'static mut Backlight {
    // SAFETY: jinxed runs one thing at a time.
    unsafe { &mut *addr_of_mut!(BACKLIGHT) }
}

/// Late at boot, once the files and the ACPI code are there; not in safe
/// mode.
pub fn start(log: &mut dyn Write) {
    let b = state();
    b.pwm = find();
    let mut text = [0u8; 8];
    let kept = disk::files().read(PATH, 0, &mut text).ok().and_then(|n| core::str::from_utf8(&text[..n]).ok()?.trim().parse::<u8>().ok());
    b.level = kept.filter(|l| (DARKEST..=100).contains(l)).unwrap_or(0);
    if let Some(p) = &b.pwm {
        let _ = writeln!(log, "backlight: the graphics chip's, at {}%", p.percent());
        if b.level == 0 {
            b.level = p.percent().max(DARKEST);
        } else if !power::has_panel() {
            p.set(b.level);
        }
    }
}

fn find() -> Option<pwm::Pwm<Regs>> {
    let screens = || pci::devices().filter(|d| d.class().0 == 3);
    let (frames, ram) = (process::frames(), power::ram());
    for d in screens() {
        let found = match d.vendor_device() {
            (0x8086, id) => igpu::family(id).and_then(|family| {
                let bridge = pci::Device::at((0, 0x1F, 0)).vendor_device().1;
                pwm::Pwm::intel(crate::intel::regs(&d, frames, ram)?, family, bridge)
            }),
            (0x1002, id) if pwm::is_amd(id) => {
                // Offsets are from the start of the BAR.
                let r = Regs::map(&d, 5, pwm::AMD_AT, pwm::AMD_LEN, frames, ram)?;
                pwm::Pwm::amd(Regs(r.0 - pwm::AMD_AT))
            }
            _ => None,
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

fn by_acpi() -> bool {
    !state().acpi_dead && power::has_panel()
}

/// In percent. None: nothing here sets it.
pub fn level() -> Option<u8> {
    let b = state();
    (by_acpi() || b.pwm.is_some()).then_some(if b.level == 0 { 100 } else { b.level })
}

pub fn set(percent: u8) {
    let b = state();
    let percent = percent.clamp(DARKEST, 100);
    if level().is_none() || b.level == percent {
        return;
    }
    b.level = percent;
    b.save = sched::now_ms() + SETTLE_MS;
    apply();
}

fn apply() {
    let b = state();
    if by_acpi() {
        b.asked = b.pwm.as_ref().map(|p| (p.length(), b.level));
        power::dim(b.level);
    } else if let Some(p) = &b.pwm {
        p.set(b.level);
    }
}

/// One of the brightness keys, from a keyboard or from the ACPI code.
pub fn key(up: bool, acpi: bool) {
    let (b, now) = (state(), sched::now_ms());
    let Some(level) = level() else { return };
    let (when, was, from) = core::mem::replace(&mut b.key, (now, up, acpi));
    if from != acpi && was == up && now < when + SAME_MS {
        return;
    }
    // From one step to the next: 100, 90… 10, 5.
    set(if up { level / STEP * STEP + STEP } else { level.saturating_sub(1) / STEP * STEP }.min(100));
    ui::backlight_changed();
}

/// The ACPI code said what levels there are.
pub fn has_levels() {
    let b = state();
    if b.level == 0 {
        b.level = power::panel_level().unwrap_or(0);
    }
    let _ = writeln!(serial::Serial, "backlight: {} levels by the machine's ACPI code, at {}%", power::panel_levels(), power::panel_level().unwrap_or(0));
    if b.level != 0 && !b.acpi_dead {
        apply();
    }
    ui::backlight_changed();
}

/// The ACPI code set the level, or says so.
pub fn dimmed() {
    let b = state();
    let (Some((before, percent)), Some(p)) = (b.asked.take(), &b.pwm) else { return };
    // Near enough already: nothing had to change.
    if p.length() == before && p.percent().abs_diff(percent) > 3 {
        serial::write_str("backlight: the ACPI code changes nothing: by the graphics chip from now on\n");
        b.acpi_dead = true;
        p.set(b.level);
    }
}

/// After a sleep. The ACPI code tells its levels again (`has_levels`).
pub fn woken() {
    let b = state();
    if let Some(p) = &b.pwm {
        // Else the panel is the firmware's to light, as is all of this.
        if crate::intel::has_screen() {
            p.woken();
        }
        if !by_acpi() {
            p.set(b.level);
        }
    }
}

pub fn next_due(other: Option<u64>) -> Option<u64> {
    let save = state().save;
    if save == 0 { other } else { Some(other.map_or(save, |o| o.min(save))) }
}

pub fn poll() {
    let b = state();
    if b.save != 0 && sched::now_ms() >= b.save {
        b.save = 0;
        let mut out = Buf::<8>::new();
        let _ = writeln!(out, "{}", b.level);
        let _ = disk::files().write(PATH, out.as_str().as_bytes());
    }
}

/// For the hardware report.
pub fn report(out: &mut dyn Write) -> core::fmt::Result {
    let b = state();
    let acpi = if !power::has_panel() { "none" } else if b.acpi_dead { "changes nothing" } else { "yes" };
    writeln!(out, "backlight: ACPI: {acpi} ({} levels); graphics chip: {}", power::panel_levels(), if b.pwm.is_some() { "yes" } else { "no" })?;
    if let Some(p) = &b.pwm {
        writeln!(out, "  pulses {:x?}, {}%, wanted {}%", p.registers(), p.percent(), b.level)?;
    }
    Ok(())
}
