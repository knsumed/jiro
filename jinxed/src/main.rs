//! jinxed bare-metal entry. arcane-boot jumps here in 64-bit mode with the
//! address of the boot info block in rdi.
#![no_std]
#![no_main]

mod air;
mod arch;
mod console;
mod cpus;
mod cputime;
mod cursor;
mod camera;
mod firewall;
mod disk;
mod block;
mod backlight;
mod intel;
mod bluetooth;
#[cfg(feature = "big-jinxed")]
mod big;
mod ahci;
mod nvme;
mod regs;
mod report;
mod scsi;
mod sdhci;
mod virtio_disk;
mod vsound;
mod fb;
mod gpu;
mod panic_screen;
mod process;
mod sched;
mod serial;
mod azalia;
mod pci;
mod pcisound;
mod sound;
mod hajime;
mod lx;
mod compositor;
mod term;
mod rtc;
mod ui;
mod mmio;
mod power;
mod suspend;
mod vga;
mod usbbus;
mod usbdisk;
mod vinput;
mod xhci;
mod hcd;
mod input;
mod i2cbus;
mod iwl;
mod ath;
mod kept;
mod media;
mod r8169;
mod mtw;
mod rtw;
mod rng;
mod e1000;
mod virtio_net;
mod netdev;
mod nics;

use core::fmt::Write;

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::paging::{PageTables, NO_EXEC, WRITABLE};
use jinxed::memory::{MemRegion, PAGE, USABLE, WINDOW};
use jinxed::bootinfo::Start;
use jinxed::screen::{Screen, HEIGHT, WIDTH};

const VGA: *mut u16 = 0xB8000 as *mut u16;
const BOOT_MAGIC: u32 = 0x4A49524F; // "ARCANE"
const MAX_REGIONS: usize = 64;
/// jinxed maps at most the first 944 MiB of physical memory; above are the
/// device registers (`mmio`, 16 MiB) and the framebuffer (`fb`, 64 MiB).
const MAP_LIMIT: u64 = mmio::MMIO_VIRT;
const MIB: u64 = 0x10_0000;

pub(crate) fn screen() -> Screen<'static> {
    // SAFETY: 0xB8000 is the VGA text buffer, identity-mapped.
    let cells = unsafe { core::slice::from_raw_parts_mut(VGA, WIDTH * HEIGHT) };
    Screen::new(cells)
}

extern "C" {
    static mut __bss_start: u8;
    static mut __bss_end: u8;
    static __stack_guard: u8;
    static __text_end: u8;
    static __rodata_end: u8;
    static __stack_top: u8;
}

// Where arcane-boot jumps. The stack it gives, if any, is not used: below 1 MiB
// the firmware of many PCs keeps pages in the middle of everything.
core::arch::global_asm!(
    ".pushsection .text.start, \"ax\"",
    ".global _start",
    "_start:",
    "  lea rsp, [rip + __stack_top]",
    "  xor ebp, ebp",
    "  call jinxed_main",
    ".popsection",
);

/// The boot log where there is no VGA text buffer (UEFI), until jyu has it.
static mut EARLY: [u16; WIDTH * HEIGHT] = [0; WIDTH * HEIGHT];

/// Both outputs at once, for the boot log.
struct Log<'a>(Screen<'a>);

/// The boot log shows on UEFI's screen as it comes, line by line: for text and
/// safe mode, where somebody may be looking for what stops the boot.
static SHOWN: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

impl Write for Log<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        self.0.write_str(s);
        serial::write_str(s);
        if s.contains('\n') && SHOWN.load(core::sync::atomic::Ordering::Relaxed) {
            // SAFETY: this log's cells, and nobody writes them now.
            panic_screen::draw_cells(unsafe { &*core::ptr::addr_of!(EARLY) }, 0);
        }
        Ok(())
    }
}

#[no_mangle]
extern "C" fn jinxed_main(boot_info: u64) -> ! {
    unsafe {
        let start = core::ptr::addr_of_mut!(__bss_start);
        let end = core::ptr::addr_of_mut!(__bss_end);
        core::ptr::write_bytes(start, 0, end as usize - start as usize);
        // Without memory there, nothing below works.
        if !memory_map(boot_info).iter().any(|r| r.kind == USABLE && r.base.saturating_add(r.len) > &raw const __stack_top as u64) {
            let _ = screen().write_str("arcane needs 96 MiB of memory");
            loop {
                core::arch::asm!("cli", "hlt");
            }
        }
    }
    serial::init();
    arch::gdt::init(0);
    arch::syscall64::init();
    arch::user::init();
    arch::idt::load();

    kept::init(memory_map(boot_info), boot_info);
    let extra = boot_extra(boot_info);
    report::started(&extra);
    let start = boot_start(boot_info);
    // On UEFI there is no VGA text buffer: the log waits in RAM until the
    // desktop shows it.
    // SAFETY: only used here.
    let mut log = Log(if extra.fb.is_some() { Screen::new(unsafe { &mut *core::ptr::addr_of_mut!(EARLY) }) } else { screen() });
    log.0.clear();
    let _ = write!(log, "arcane\narcane 0.1 - jinxed\n");
    let _ = writeln!(log, "idt: on");
    arch::mce::init(&mut log);
    #[cfg(feature = "big-jinxed")]
    big::check(&mut log);
    if extra.flags & jinxed::bootinfo::UEFI != 0 {
        let _ = writeln!(log, "boot: UEFI");
    }
    let _ = match start {
        Start::Normal => Ok(()),
        Start::Text => writeln!(log, "kumi: text mode"),
        Start::Safe => writeln!(log, "kumi: safe mode"),
        Start::Check => writeln!(log, "kumi: check the disk"),
        Start::Report => writeln!(log, "kumi: hardware report"),
    };

    let regions = memory_map(boot_info);
    let usable: u64 = regions.iter().filter(|r| r.kind == USABLE).map(|r| r.len).sum();
    // Below the end of jinxed (linker.ld) are the boot tables, VGA and the
    // programs' `WINDOW`.
    let floor = (&raw const __stack_top as u64).next_multiple_of(PAGE);
    let mut frames = FrameAllocator::new(regions, floor, MAP_LIMIT);

    let mut mem = process::Identity;
    let mut tables = PageTables::new(&mut mem, &mut frames).expect("no frame for page tables");
    let limit = jinxed::memory::map_limit(regions, MAP_LIMIT);
    // Of jinxed only its code runs, and nothing writes it, nor the constants.
    let (code, constants) = (WINDOW.end..&raw const __text_end as u64, &raw const __text_end as u64..&raw const __rodata_end as u64);
    let rights = |page: u64| {
        if code.contains(&page) {
            0
        } else if constants.contains(&page) {
            NO_EXEC
        } else {
            WRITABLE | NO_EXEC
        }
    };
    // Page 0 stays unmapped so that null pointer accesses fault.
    let mut page = PAGE;
    while page < limit {
        if page == WINDOW.start {
            page = WINDOW.end;
        }
        if page == &raw const __stack_guard as u64 {
            page += PAGE;
        }
        tables
            .map(&mut mem, &mut frames, page, page, rights(page))
            .expect("cannot map memory");
        page += PAGE;
    }
    // Memory outside the identity map: programs' pages, which jinxed reaches
    // through 2 MiB pages at PHYS_BASE.
    const HUGE: u64 = jinxed::memory::paging::HUGE_PAGE;
    let mut high = [MemRegion { base: 0, len: 0, kind: 0, attrs: 0 }; 64];
    let mut n = 0;
    let usable_in = |w: core::ops::Range<u64>| regions.iter().filter(|r| r.kind == USABLE).map(move |r| (r, w.clone()));
    for (r, w) in usable_in(WINDOW).chain(usable_in(limit..u64::MAX)) {
        let start = r.base.max(w.start).div_ceil(HUGE) * HUGE;
        let end = r.base.saturating_add(r.len).min(w.end) / HUGE * HUGE;
        if start >= end || n == high.len() {
            continue;
        }
        let mut at = start;
        while at < end {
            if tables.map_huge(&mut mem, &mut frames, jinxed::memory::PHYS_BASE + at, at, WRITABLE | NO_EXEC).is_err() {
                break;
            }
            at += HUGE;
        }
        high[n] = MemRegion { base: start, len: at - start, kind: USABLE, attrs: 0 };
        n += 1;
    }
    for r in regions.iter().filter(|r| r.kind != USABLE) {
        if n < high.len() {
            high[n] = *r;
            n += 1;
        }
    }
    frames.set_high(FrameAllocator::new(&high[..n], 0, u64::MAX), jinxed::memory::PHYS_BASE, (WINDOW.end, limit));
    unsafe { arch::load_cr3(tables.root()) };
    // One byte per frame counts the programs sharing it (`fork`).
    let counts = frames.max_phys().div_ceil(PAGE);
    if let Some(at) = frames.alloc_contiguous(counts.div_ceil(PAGE)) {
        // SAFETY: fresh frames, identity-mapped, kept for good.
        unsafe {
            core::ptr::write_bytes(at as *mut u8, 0, counts as usize);
            frames.set_shares(core::slice::from_raw_parts_mut(at as *mut u8, counts as usize));
        }
    }

    let _ = writeln!(log, "memory: {} MiB usable, {} free frames", usable / MIB, frames.free_count());
    let _ = writeln!(log, "paging: on (4 KiB pages, {} MiB mapped)", limit / MIB);
    let (_, high_frames) = frames.high_counts();
    if high_frames > 0 {
        let _ = writeln!(log, "memory: {} MiB more for programs", high_frames * PAGE / MIB);
    }
    process::init(frames, tables);
    let (platform, turns_off) = power::init(process::frames(), regions, extra.rsdp);
    let by = arch::clock::init(process::frames(), regions, &platform);
    let _ = writeln!(log, "cpu: {} MHz, by {}{}", arch::clock::khz() / 1000, by, if arch::clock::steady() { "" } else { ", not steady: the timer tells the time" });
    power::devices_free(&mut log, &platform);
    arch::intr::init(platform);
    // A panic from here on shows on UEFI's screen too.
    let shown = extra.fb.is_some() && fb::init(process::frames(), regions, extra.fb);
    SHOWN.store(shown && matches!(start, Start::Text | Start::Safe | Start::Report), core::sync::atomic::Ordering::Relaxed);
    if !turns_off {
        let _ = writeln!(log, "power: no ACPI, it may not turn off");
    }
    pci::init();
    pci::find_behind(process::frames(), regions);
    suspend::drivers_first();
    // USB first: its disks are disks too.
    let mut usb = [None; 1 + hcd::MAX_BUSES];
    usb[0] = xhci::init(process::frames(), regions).map(|f| ("xHCI", f));
    hcd::init(process::frames(), regions, |i, name, f| usb[1 + i] = Some((name, f)));
    let virtual_inputs = vinput::init(process::frames(), regions);
    let disks = block::detect(process::frames(), regions);
    process::frames().keep(false);
    let first = disks.iter().flatten().next().copied();
    let (files, mounted, on) = disk::mount(process::frames(), extra.files, disks, regions, limit);
    let from_image = matches!(mounted, disk::Mounted::Image);
    let installed = matches!(mounted, disk::Mounted::Partition);
    let memory_only = " - files are kept in memory only";
    let _ = match mounted {
        disk::Mounted::Disk => {
            let u = files.usage();
            writeln!(log, "disk: {} MiB, {} files, on {}", u.sectors as u64 * 512 / MIB, u.files, on.map_or("?", |b| b.name()))
        }
        disk::Mounted::Partition => {
            let u = files.usage();
            let name = on.map_or("?", |b| b.name());
            writeln!(log, "disk: {} MiB, {} files (partition 2), on {}", u.sectors as u64 * 512 / MIB, u.files, name)
        }
        disk::Mounted::Image => {
            writeln!(log, "disk: in memory, {} files (changes are lost at power off)", files.usage().files)
        }
        disk::Mounted::BadImage => writeln!(log, "disk: unusable boot image{}", memory_only),
        disk::Mounted::NoDisk => writeln!(log, "disk: none{}", memory_only),
        disk::Mounted::NotJfs => writeln!(log, "disk: not jfs{}", memory_only),
        disk::Mounted::BadTable => writeln!(log, "disk: damaged file table{}", memory_only),
        disk::Mounted::Unreadable => writeln!(log, "disk: read error{}", memory_only),
        disk::Mounted::NoMemory => writeln!(log, "disk: too little memory for its file table{}", memory_only),
    };
    if start == Start::Check {
        disk::check(&mut log);
    }
    media::init();
    arch::idt::set_user_handler(0x4A, arch::user::syscall_stub());
    arch::idt::set_user_handler(0x80, arch::syscall64::int80_stub());
    let _ = writeln!(log, "programs: on (ring 3, syscalls at 0x4a; Linux programs with syscall, i386 ones with int 0x80)");
    use arch::pic::{IRQ_BASE, KEYBOARD_IRQ, TIMER_IRQ};
    arch::idt::set_handler(IRQ_BASE + TIMER_IRQ, arch::irq::timer_stub());
    arch::idt::set_handler(IRQ_BASE + KEYBOARD_IRQ, arch::irq::keyboard_stub());
    arch::idt::set_handler(IRQ_BASE + arch::pic::MOUSE_IRQ, arch::irq::mouse_stub());
    let (spurious_master, spurious_slave) = arch::irq::spurious_stubs();
    arch::idt::set_handler(IRQ_BASE + 7, spurious_master);
    arch::idt::set_handler(IRQ_BASE + 15, spurious_slave);
    arch::ps2mouse::keyboard_first();
    sched::init();
    let ticks = arch::intr::start().expect("no timer: neither the PIT nor the local APIC's ticks");
    let _ = writeln!(log, "timer: {ticks}, keyboard controller: {}", if arch::ps2mouse::there() { "yes" } else { "none" });
    let sound_card = sound::init(process::frames(), regions);
    let has_sound = sound_card.is_some();
    if let Some(name) = sound_card {
        let _ = writeln!(log, "sound: {name}, 48000 Hz");
    } else {
        let _ = writeln!(log, "sound: no sound card");
    }
    // The accent colour chosen in the settings (red if none).
    let mut look = [0u8; jinxed::appearance::FILE_MAX];
    if let Ok(n) = disk::files().read(jinxed::appearance::PATH, 0, &mut look) {
        jinxed::appearance::set_accent(jinxed::appearance::Look::parse(&look[..n]).accent);
    }
    // Language, keyboard and time zone (the installer's first step).
    let mut text = [0u8; jinxed::region::FILE_MAX];
    if let Ok(n) = disk::files().read(jinxed::region::PATH, 0, &mut text) {
        jinxed::region::apply(&jinxed::region::Region::parse(&text[..n]));
    }
    // The account, if this arcane has one: then no one gets past the login
    // without its password.
    let account = read_account(installed);
    let text = matches!(start, Start::Text | Start::Report);
    let gate = match &account {
        // In text mode jyu asks for the password, and there is no installer.
        _ if text => None,
        Some(a) => {
            let name = a.as_ref().ok().map(|a| a.name());
            Some(ui::Gate::Login(jinxed::login::Login::new(name), a.ok()))
        }
        // What the installer makes starts on UEFI only.
        None if from_image && extra.flags & jinxed::bootinfo::UEFI == 0 => {
            let _ = writeln!(log, "installer: none, this PC did not start with UEFI");
            None
        }
        // Started from the USB stick: the installer first.
        None if from_image => {
            let mut targets = [jinxed::installer::Target::new("", 0, ""); jinxed::installer::MAX_TARGETS];
            let mut n = 0;
            let disks = block::targets();
            for a in disks.iter().flatten().take(targets.len()) {
                let _ = writeln!(log, "installer: {}, {} MiB, {}", a.name(), a.sectors() / 2048, a.model());
                targets[n] = jinxed::installer::Target::new(a.name(), a.sectors(), a.model());
                targets[n].arcane = disk::has_arcane(*a);
                if targets[n].arcane {
                    let _ = writeln!(log, "installer: arcane is on {}", a.name());
                }
                n += 1;
            }
            if n == 0 {
                let _ = writeln!(log, "installer: no disk");
            }
            Some(ui::Gate::Installer(jinxed::installer::Installer::new(&targets[..n]), disks))
        }
        None => None,
    };
    let in_cells = extra.fb.is_some();
    SHOWN.store(false, core::sync::atomic::Ordering::Relaxed);
    // Text mode: VGA text, or on a framebuffer jyu's cells alone (no desktop).
    let graphics = if text && !in_cells {
        (false, "none")
    } else {
        ui::init(process::frames(), regions, extra.fb, &log.0, gate, text)
    };
    if graphics.0 {
        log.0 = ui::screen(log.0.position());
    }
    let (w, h) = jinxed::desktop::size();
    let _ = match graphics {
        (true, _) if text => writeln!(log, "screen: text 80x25 on {}x{}", w, h),
        (true, mouse) => writeln!(log, "screen: {}x{}\nmouse: {}", w, h, mouse),
        _ if in_cells => writeln!(log, "screen: none"),
        _ => writeln!(log, "screen: text 80x25"),
    };
    let usb_mice = usb.iter().flatten().map(|(_, f)| f.mice).sum();
    if usb_mice > 0 || virtual_inputs.is_some_and(|f| f.mice > 0) {
        ui::mouse_plugged();
    }
    for (name, f) in usb.iter().flatten() {
        let _ = writeln!(log, "usb: {}, {} ports, {}", name, f.ports, f);
    }
    if usb.iter().all(|u| u.is_none()) {
        let _ = writeln!(log, "usb: none");
    }
    if let Some(f) = virtual_inputs {
        let _ = writeln!(log, "input: virtio, {} keyboards, {} mice", f.keyboards, f.mice);
    }
    let net = netdev::init(process::frames(), regions);
    firewall::init();
    camera::init();
    let _ = match net {
        Some((name, [a, b, c, d, e, f])) => {
            writeln!(log, "network: {}, {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", name, a, b, c, d, e, f)
        }
        None => writeln!(log, "network: none"),
    };
    let user = match &account {
        Some(Ok(a)) => jinxed::settings::Name::new(a.name()),
        _ => jinxed::settings::Name::EMPTY,
    };
    ui::set_hardware(ui::Hardware {
        uefi: extra.flags & jinxed::bootinfo::UEFI != 0,
        ps2_mouse: graphics.1 != "none",
        usb: usb.iter().any(|u| u.is_some()),
        usb_mice,
        disk_driver: on.or(first).map_or("", |b| b.driver()),
        sound: has_sound,
        disk: match mounted {
            disk::Mounted::Disk => on.map_or("?", |b| b.name()),
            disk::Mounted::Partition => on.map_or("?", |b| b.part_name()),
            _ => "in memory",
        },
        user,
    });
    let _ = writeln!(log, "tasks: on ({} at once, 4 ms turns)", sched::most() - 1);
    let layout = jinxed::keymap::current();
    let label = jinxed::keymap::LAYOUTS.iter().find(|l| l.0 == layout).map_or("?", |l| l.2);
    let _ = writeln!(log, "keyboard: on ({})", label);
    let _ = writeln!(log, "time zone: {}", jinxed::region::ZONES[jinxed::region::zone()].0);

    #[cfg(feature = "iwl-files")]
    iwl::check(&mut log);
    #[cfg(feature = "panic-test")]
    unsafe {
        let _ = writeln!(log, "panic-test: reading address 0");
        core::arch::asm!("mov rax, qword ptr [0]", out("rax") _, options(nostack));
    }

    let gone = lx::empty_tmp();
    if gone > 0 {
        let _ = writeln!(log, "linux: emptied /tmp ({} files)", gone);
    }
    // Safe mode runs none of the machine's own code.
    let safe = matches!(start, Start::Safe | Start::Report);
    if !safe {
        power::start(&mut log);
        i2cbus::start(&mut log);
        backlight::start(&mut log);
    }
    if intel::start(&mut log, safe) {
        ui::driven();
    }
    // Safe mode: one CPU, as the others may be what stops the boot.
    if !safe {
        let (all, on) = cpus::begin();
        let _ = writeln!(log, "cpu: {on} of {all} run");
    }
    suspend::read_settings();
    input::read_taste();
    hajime::boot(&mut log, safe);
    report::begin(&mut log, start == Start::Report);
    let _ = writeln!(log, "terminal: ready - type help\n");
    console::init(log.0);
    let mut jyu = term::Jyu::new();
    match account {
        // In text mode jyu asks for the password itself.
        Some(a) if !graphics.0 || text => jyu.lock(a.ok()),
        _ => jyu.prompt(),
    }
    // Task 0: jsh. It sleeps while it waits for keys, and programs run.
    loop {
        ui::poll();
        jyu.poll();
        hajime::poll();
        disk::poll();
        report::poll();
        sched::wait_input(ui::next_due(disk::next_due(report::next_due(hajime::next_due()))));
    }
}

static mut LAST_ACCOUNT: Option<jinxed::account::Account> = None;

/// The account as it was last read: a disk that fails must not keep the
/// screen from being locked.
pub(crate) fn last_account() -> Option<jinxed::account::Account> {
    let _ = read_account(false);
    // SAFETY: as in `read_account`.
    unsafe { (*core::ptr::addr_of!(LAST_ACCOUNT)).clone() }
}

/// The account file: `None` if there is none, `Some(Err)` if it cannot be
/// read or is damaged (no one gets in then).
pub(crate) fn read_account(installed: bool) -> Option<Result<jinxed::account::Account, jinxed::account::Damaged>> {
    let mut buf = [0u8; jinxed::account::FILE_MAX + 1];
    let account = match disk::files().read(jinxed::account::PATH, 0, &mut buf) {
        Err(jfs::Error::NotFound) => jinxed::account::when_missing(installed),
        Ok(n) => Some(jinxed::account::parse(&buf[..n])),
        Err(_) => Some(Err(jinxed::account::Damaged)),
    };
    if let Some(Ok(a)) = &account {
        // SAFETY: jinxed runs one thing at a time.
        unsafe { *core::ptr::addr_of_mut!(LAST_ACCOUNT) = Some(a.clone()) };
    }
    account
}

/// The block arcane-boot for UEFI adds after the memory map (none from the
/// BIOS one: its magic is zero).
fn boot_extra(boot_info: u64) -> jinxed::bootinfo::Extra {
    let mut b = [0u8; jinxed::bootinfo::SIZE];
    // SAFETY: below 1 MiB, identity-mapped, written by arcane-boot.
    unsafe {
        core::ptr::copy_nonoverlapping((boot_info + jinxed::bootinfo::OFFSET) as *const u8, b.as_mut_ptr(), b.len());
    }
    jinxed::bootinfo::parse(&b)
}

/// The entry chosen in kumi (a normal start if arcane-boot wrote none).
fn boot_start(boot_info: u64) -> Start {
    let mut b = [0u8; 8];
    // SAFETY: below 1 MiB, identity-mapped, written by arcane-boot.
    unsafe {
        core::ptr::copy_nonoverlapping((boot_info + jinxed::bootinfo::KUMI_OFFSET) as *const u8, b.as_mut_ptr(), b.len());
    }
    jinxed::bootinfo::start(&b)
}

fn memory_map(boot_info: u64) -> &'static [MemRegion] {
    // SAFETY: arcane-boot wrote the block at `boot_info` and it is identity-mapped.
    unsafe {
        let magic = *(boot_info as *const u32);
        if magic != BOOT_MAGIC {
            panic!("bad boot info at {:#x}", boot_info);
        }
        let count = *((boot_info + 4) as *const u32) as usize;
        if count == 0 {
            panic!("arcane-boot found no memory map");
        }
        core::slice::from_raw_parts((boot_info + 8) as *const MemRegion, count.min(MAX_REGIONS))
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    panic_screen::panic_message(info)
}
