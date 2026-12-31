//! The hardware report: what jinxed found in this PC, what it drives and what
//! not, and its messages, of this start and of one that ended badly. A text
//! file, on the USB stick arcane started from or another one, for whoever
//! works on arcane; so in English, and with nothing that is somebody's (no
//! network address, serial number, file name or account: `jinxed::klog::scrub`
//! goes over the messages, and what else is written has none).

use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering::Relaxed};

use lang::{key, sayln};

use jinxed::acpi::platform;
use jinxed::bootinfo::{self, Extra};
use jinxed::fat::Change;
use jinxed::fs::{self, MEDIA};
use jinxed::klog::End;
use jinxed::memory::PAGE;
use jinxed::settings::{Lacking, Name};
use jinxed::smbios;
use jinxed::wifi::unknown;

use crate::arch::{self, clock, intr};
use crate::process::frames;
use crate::{air, block, disk, fb, i2cbus, kept, media, netdev, pci, power, sched, sound, ui, usbbus};

/// The file's name on a stick, and where it goes on a disk with arcane.
pub const FILE: &str = "ARCANE-REPORT.TXT";
const ON_DISK: &str = "/arcane/system/logs/report.txt";
/// Its most bytes: both halves of `kept`, and as much again.
const ROOM: usize = 192 << 10;

/// How arcane was started, and where the firmware's tables on the PC are.
static UEFI: AtomicBool = AtomicBool::new(false);
static SMBIOS: AtomicU64 = AtomicU64::new(0);

pub fn started(extra: &Extra) {
    UEFI.store(extra.flags & bootinfo::UEFI != 0, Relaxed);
    SMBIOS.store(extra.smbios, Relaxed);
}

struct Text {
    at: &'static mut [u8],
    n: usize,
}

impl Write for Text {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let k = s.len().min(self.at.len() - self.n);
        self.at[self.n..self.n + k].copy_from_slice(&s.as_bytes()[..k]);
        self.n += k;
        if k < s.len() { Err(fmt::Error) } else { Ok(()) }
    }
}

/// Printable text of a device or the firmware, whatever bytes it has.
struct Plain<'a>(&'a [u8]);

impl fmt::Display for Plain<'_> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for &b in self.0.trim_ascii().iter().take(64) {
            f.write_char(if (b' '..=b'~').contains(&b) { b as char } else { '?' })?;
        }
        Ok(())
    }
}

/// `f` with the report's text. None without the memory for it.
fn with<R>(f: impl FnOnce(&[u8]) -> R) -> Option<R> {
    let pages = (ROOM as u64).div_ceil(PAGE);
    let at = frames().alloc_contiguous(pages)?;
    // SAFETY: fresh, identity-mapped frames, given back below.
    let mut t = Text { at: unsafe { core::slice::from_raw_parts_mut(at as *mut u8, ROOM) }, n: 0 };
    let _ = write(&mut t);
    let n = t.n;
    let r = f(&t.at[..n]);
    frames().free_contiguous(at, pages);
    Some(r)
}

fn write(o: &mut Text) -> fmt::Result {
    writeln!(o, "arcane 0.1 - hardware report\n")?;
    writeln!(o, "What this PC is made of, for whoever works on arcane. It has no network")?;
    writeln!(o, "address, serial number, file name or account: read it before you send it.")?;

    writeln!(o, "\n== PC ==")?;
    power::firmware(|mem| {
        let at = match SMBIOS.load(Relaxed) {
            0 if !UEFI.load(Relaxed) => smbios::find(mem),
            at => Some(at),
        };
        smbios::read(mem, at.unwrap_or(0), |what, s| {
            let _ = writeln!(o, "{what}: {}", Plain(s));
        });
    });
    writeln!(o, "started by: {}", if UEFI.load(Relaxed) { "UEFI" } else { "BIOS" })?;

    writeln!(o, "\n== CPU ==")?;
    cpu(o)?;
    writeln!(o, "time stamp counter: {} kHz", clock::khz())?;
    writeln!(o, "timer: {}", intr::source())?;
    writeln!(o, "keyboard controller: {}", if arch::ps2mouse::there() { "yes" } else { "none" })?;
    o.write_str("PS/2 mouse or touchpad: ")?;
    crate::ui::ps2_pointer(o)?;
    writeln!(o)?;
    writeln!(o, "serial port: {}", if crate::serial::there() { "yes" } else { "none" })?;

    writeln!(o, "\n== Memory ==")?;
    for r in power::ram() {
        let kind = match r.kind {
            jinxed::memory::USABLE => "usable",
            jinxed::memory::ACPI => "ACPI",
            jinxed::memory::NVS => "firmware",
            jinxed::memory::IMAGE => "arcane's files",
            _ => "reserved",
        };
        writeln!(o, "{:#014x} - {:#014x}  {}", r.base, r.base.saturating_add(r.len), kind)?;
    }
    writeln!(o, "free: {} pages", frames().free_count())?;

    writeln!(o, "\n== Screen ==")?;
    let (w, h) = jinxed::desktop::size();
    match fb::given() {
        Some(f) => writeln!(o, "{}x{}, {} pixels a line, {} first; arcane draws {w}x{h}", f.w, f.h, f.stride, if f.rgb { "red" } else { "blue" })?,
        None if fb::active() => writeln!(o, "{w}x{h}, an emulator's")?,
        None => writeln!(o, "text")?,
    }
    crate::backlight::report(o)?;
    crate::intel::report(o)?;

    writeln!(o, "\n== ACPI tables ==")?;
    power::firmware(|mem| {
        platform::names(mem, power::rsdp(), |name, rev, len, maker| {
            let _ = writeln!(o, "{} revision {rev}, {len} bytes, {} {}", Plain(name), Plain(&maker[..6]), Plain(&maker[6..]));
        });
    });

    writeln!(o, "\n== PCI devices ==")?;
    writeln!(o, "place    ids        class   what; addresses")?;
    for d in pci::devices() {
        pci_line(o, &d)?;
    }

    writeln!(o, "\n== USB devices seen since the start ==")?;
    usbbus::seen(|d| {
        let _ = writeln!(o, "{d}");
    });

    writeln!(o, "\n== Keyboards, touchpads and touch screens on I2C ==")?;
    i2cbus::seen(|d| {
        let _ = writeln!(o, "{d}");
    });

    writeln!(o, "\n== Disks ==")?;
    for d in block::disks() {
        writeln!(o, "{}: {}, {}, {} MiB in blocks of {}", d.name(), d.driver(), Plain(d.model().as_bytes()), d.sectors() / 2048, 512u32 << d.shift())?;
    }

    writeln!(o, "\n== Network and sound ==")?;
    writeln!(o, "network: {}", if netdev::present() { netdev::driver() } else { "no card arcane drives" })?;
    writeln!(o, "sound: {}", sound::name().unwrap_or("no card arcane drives"))?;

    writeln!(o, "\n== Not driven ==")?;
    let mut all = true;
    for d in pci::devices().filter(missed) {
        all = false;
        pci_line(o, &d)?;
    }
    usbbus::seen(|d| {
        if !d.kept {
            all = false;
            let _ = writeln!(o, "{d}");
        }
    });
    let more = i2cbus::missed();
    if more > 0 {
        all = false;
        writeln!(o, "{more} keyboards, touchpads or touch screens on I2C: why is said above")?;
    }
    if all {
        writeln!(o, "nothing: arcane has a driver for all it saw")?;
    }

    if let Some(how) = kept::last() {
        writeln!(o, "\n== Messages of the start before ({}) ==", match how {
            End::Panic => "it ended by a panic",
            End::None => "it ended without a word",
            End::Clean => "it ended well, or it was told before",
        })?;
        kept::lines(true, |l| {
            let _ = writeln!(o, "{l}");
        });
    }
    writeln!(o, "\n== Messages ==")?;
    kept::lines(false, |l| {
        let _ = writeln!(o, "{l}");
    });
    Ok(())
}

fn cpu(o: &mut Text) -> fmt::Result {
    use core::arch::x86_64::{__cpuid, __cpuid_count};
    let (zero, one) = (__cpuid(0), __cpuid(1));
    let mut maker = [0u8; 12];
    for (at, v) in [zero.ebx, zero.edx, zero.ecx].into_iter().enumerate() {
        maker[4 * at..4 * at + 4].copy_from_slice(&v.to_le_bytes());
    }
    let mut brand = [0; 48];
    writeln!(o, "{} ({})", arch::cpu_brand(&mut brand), Plain(&maker))?;
    // The family, model and stepping are in EAX, as every CPU list has them.
    writeln!(o, "signature {:#x}, {} logical CPUs in it, of which arcane uses {}", one.eax, (one.ebx >> 16 & 0xFF).max(1), crate::cpus::count())?;
    let (b, c) = if zero.eax >= 7 { (__cpuid_count(7, 0).ebx, __cpuid_count(7, 0).ecx) } else { (0, 0) };
    write!(o, "has:")?;
    for (has, name) in [
        (one.ecx & 1 << 21, "x2apic"),
        (one.ecx & 1 << 24, "tsc-deadline"),
        (one.ecx & 1 << 26, "xsave"),
        (one.ecx & 1 << 28, "avx"),
        (one.ecx & 1 << 30, "rdrand"),
        (one.ecx & 1 << 31, "hypervisor"),
        (one.edx & 1 << 7, "mce"),
        (one.edx & 1 << 16, "pat"),
        (b & 1 << 5, "avx2"),
        (b & 1 << 7, "smep"),
        (b & 1 << 16, "avx512"),
        (b & 1 << 20, "smap"),
        (c & 1 << 2, "umip"),
        (c & 1 << 16, "la57"),
    ] {
        if has != 0 {
            write!(o, " {name}")?;
        }
    }
    writeln!(o)
}

/// A device that no driver of jinxed has and that somebody may miss: not a
/// bridge, the screen (the firmware's framebuffer does), nor what is only
/// there for the chipset (memory, system parts, signal processing), nor the
/// IDE whose disk is asked for at the old ports.
fn missed(d: &pci::Device) -> bool {
    let ide = d.class().0 == 1 && d.class().1 == 1 && block::disks().any(|b| b.driver() == "ATA");
    !ide && !d.driven() && !air::knows(d.vendor_device()) && d.kind() == 0 && !d.is_bridge() && !matches!(d.class().0, 0x03 | 0x05 | 0x08 | 0x0B | 0x11)
}

/// The same devices for the settings, those on USB too.
pub fn lacking(mut f: impl FnMut(Lacking)) {
    for d in pci::devices().filter(missed) {
        let (vendor, device) = d.vendor_device();
        let kind = match d.class() {
            (0x01, ..) => key!("disk"),
            (0x02, 0x80, _) | (0x0D, ..) => key!("wi-fi"),
            (0x02, ..) => key!("network"),
            (0x04, ..) => key!("sound"),
            (0x0C, 0x03, _) => key!("usb"),
            _ => key!("other device"),
        };
        f((kind, unknown::maker(vendor).unwrap_or(""), vendor, device));
    }
    usbbus::seen(|d| {
        if d.here && !d.kept {
            f((key!("usb"), unknown::maker(d.vendor).unwrap_or(""), d.vendor, d.product));
        }
    });
}

/// What the class of a device says, for those people know.
fn what(class: (u8, u8, u8)) -> &'static str {
    match class {
        (0x01, 0x01, _) => "IDE",
        (0x01, 0x04, _) => "RAID or Intel RST: its SATA disks are not seen",
        (0x01, 0x06, _) => "SATA",
        (0x01, 0x08, _) => "NVMe",
        (0x01, ..) => "disks",
        (0x02, 0x80, _) => "network, often Wi-Fi",
        (0x02, ..) => "network",
        (0x03, ..) => "screen",
        (0x04, ..) => "sound or video",
        (0x05, ..) => "memory",
        (0x06, ..) => "bridge",
        (0x07, ..) => "communication",
        (0x08, 0x05, _) => "SD cards",
        (0x08, ..) => "system",
        (0x0C, 0x03, 0x30) => "USB 3",
        (0x0C, 0x03, _) => "USB",
        (0x0C, 0x05, _) => "SMBus",
        (0x0C, 0x80, _) => "serial buses (I2C, SPI)",
        (0x0D, ..) => "wireless",
        (0x10, ..) => "encryption",
        (0x11, ..) => "signal processing",
        _ => "",
    }
}

fn pci_line(o: &mut Text, d: &pci::Device) -> fmt::Result {
    let ((bus, slot, func), (vendor, device), class) = (d.place(), d.vendor_device(), d.class());
    let what = if d.is_vmd() { "Intel VMD, a bus of its own for disks" } else { what(class) };
    write!(o, "{bus:02x}:{slot:02x}.{func} {vendor:04x}:{device:04x}  {:02x}{:02x}{:02x}  {what}{};", class.0, class.1, class.2, if d.driven() { ", on" } else { "" })?;
    // A bridge has two addresses, then other things.
    let n = if d.kind() == 0 { 6 } else { 2 };
    let mut i = 0;
    while i < n {
        let v = d.read(0x10 + 4 * i);
        let wide = v & 0b111 == 0b100 && i + 1 < n;
        match v {
            _ if v & 1 != 0 => write!(o, " port {:#x}", v & !3)?,
            _ if wide => write!(o, " {:#x}", (d.read(0x14 + 4 * i) as u64) << 32 | (v & !0xF) as u64)?,
            0 => {}
            _ => write!(o, " {:#x}", v & !0xF)?,
        }
        i += 1 + wide as u8;
    }
    writeln!(o)
}

// ---- where it goes ----

/// The stick for it, of those whose files all systems show: one with arcane's
/// files on it, or any that can be written.
fn stick(started_from: bool) -> Option<Name> {
    let m = fs::mounted()?;
    // Looks at what is plugged in now.
    let _ = (m.list)(MEDIA, &mut |_, _| {});
    let mut best: Option<(Name, bool)> = None;
    media::mounted(|name, kind| {
        if !matches!(kind, "vfat" | "exfat") {
            return;
        }
        let mut p = Path::new();
        let _ = write!(p, "{MEDIA}/{name}/ARCANE/JINXED.BIN");
        let ours = (m.info)(p.as_str()).is_some_and(|r| r.is_ok());
        if ours || (!started_from && best.is_none_or(|(_, o)| !o)) {
            best = Some((Name::new(name), ours));
        }
    });
    best.map(|b| b.0)
}

type Path = jinxed::settings::draw::Buf<96>;

/// Writes the report on a stick; where it is.
fn to_stick(started_from: bool) -> Result<Path, &'static str> {
    let name = stick(started_from);
    let mut path = Path::new();
    let _ = match &name {
        Some(name) => write!(path, "{MEDIA}/{}/{FILE}", name.as_str()),
        None => path.write_str(FILE),
    };
    let done = with(|text| match name {
        Some(_) => fs::media_change(Change::Write(path.as_str(), text)),
        None => media::write_on_start_stick(FILE, text),
    });
    match done {
        Some(None) => Err(key!("report: no USB stick with a FAT file system: plug one in")),
        Some(Some(Ok(()))) => {
            let _ = writeln!(crate::serial::Serial, "report: written to a USB stick");
            Ok(path)
        }
        Some(Some(Err(_))) => Err(key!("report: the USB stick cannot be written, or is full")),
        None => Err(key!("report: not enough memory")),
    }
}

/// `report` in jsh. Whether it was written.
pub fn command(out: &mut dyn Write) -> bool {
    match to_stick(false) {
        Ok(path) => {
            let _ = sayln!(out, "written: {} - you may now take the stick out", path.as_str());
            true
        }
        Err(why) => {
            let _ = writeln!(out, "{}", lang::tr(why));
            false
        }
    }
}

// ---- without being asked ----

const NOTHING: u8 = 0;
/// kumi's "hardware report": as soon as there is a stick.
const ASKED: u8 = 1;
/// The last start ended badly.
const CRASHED: u8 = 2;
static WANTED: AtomicU8 = AtomicU8::new(NOTHING);
/// When to try next.
static DUE: AtomicU64 = AtomicU64::new(0);
const AGAIN_MS: u64 = 2000;

/// At the end of the boot.
pub fn begin(log: &mut dyn Write, asked: bool) {
    if asked {
        WANTED.store(ASKED, Relaxed);
        let _ = sayln!(log, "report: it goes on the USB stick arcane started from, or the first one you plug in");
    }
    let said = match kept::last() {
        Some(End::Panic) => "log: the last start ended by a panic",
        Some(End::None) => "log: the last start ended without a word",
        _ => return,
    };
    let _ = writeln!(log, "{said}");
    if !asked {
        WANTED.store(CRASHED, Relaxed);
    }
}

pub fn next_due(other: Option<u64>) -> Option<u64> {
    let ours = (WANTED.load(Relaxed) != NOTHING).then(|| DUE.load(Relaxed));
    [ours, other].into_iter().flatten().min()
}

/// From jsh's task.
pub fn poll() {
    let (wanted, now) = (WANTED.load(Relaxed), sched::now_ms());
    if wanted == NOTHING || now < DUE.load(Relaxed) {
        return;
    }
    let done = match wanted {
        ASKED => to_stick(false).ok(),
        // Not on any stick that happens to be there, without being asked.
        _ if disk::arcane_disk().is_some() => with(|text| disk::files().write(ON_DISK, text).is_ok()).filter(|ok| *ok).map(|_| {
            disk::changed();
            let mut p = Path::new();
            let _ = p.write_str(ON_DISK);
            p
        }),
        _ => to_stick(true).ok(),
    };
    if done.is_none() && wanted == ASKED {
        DUE.store(now + AGAIN_MS, Relaxed);
        return;
    }
    WANTED.store(NOTHING, Relaxed);
    kept::told();
    let title = if wanted == ASKED { key!("the hardware report is written") } else { key!("arcane did not end well last time") };
    let text = match done {
        Some(_) if wanted == ASKED => key!("you may now take the stick out"),
        Some(_) => key!("what happened is in a report"),
        None => key!("to keep what happened: report, in jsh, with a USB stick plugged in"),
    };
    let path = done.as_ref().map_or("", |p| p.as_str());
    if ui::desktop() {
        ui::notes::own(title, text, if path.starts_with('/') { path } else { "" });
        return;
    }
    let mut o = crate::console::ProgramOut;
    let _ = writeln!(o, "{}: {}", lang::tr(title), lang::tr(text));
    if !path.is_empty() {
        let _ = writeln!(o, "{path}");
    }
}
