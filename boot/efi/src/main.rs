//! arcane-boot for UEFI. Reads \ARCANE\JINXED.BIN and \ARCANE\DISK.IMG from the
//! volume it was started from (or any volume that has them, as when Ventoy
//! starts it), keeps the firmware's screen, shows kumi, the boot menu, on
//! it (src/kumi.rs), leaves the firmware, and enters
//! jinxed the way the BIOS arcane-boot does: jinxed at 64 MiB, the boot info at
//! 0x5000 (plus the blocks of jinxed/src/bootinfo.rs at 0x5800 and 0x5840), the first
//! 1 GiB identity-mapped, the stack top at 0x80000.
#![no_std]
#![no_main]

mod uefi;

use core::ffi::c_void;
use core::ptr::{null_mut, write_bytes};

use arcane_boot_efi::kumi::{self, Config, Entry, Key, Menu};
use arcane_boot_efi::*;
use uefi::*;

const MAGIC_EXTRA: u32 = 0x3258_494A; // "JIX2"

/// Text on the firmware console (which QEMU's firmware also sends to the
/// serial port).
struct Out {
    con: *mut TextOutput,
}

impl Out {
    fn str(&self, s: &str) {
        let mut buf = [0u16; 128];
        let mut n = 0;
        for c in s.chars() {
            if c == '\n' {
                buf[n] = '\r' as u16;
                n += 1;
            }
            buf[n] = if (c as u32) < 0x80 { c as u16 } else { '?' as u16 };
            n += 1;
            if n >= buf.len() - 3 {
                buf[n] = 0;
                unsafe { ((*self.con).output_string)(self.con, buf.as_ptr()) };
                n = 0;
            }
        }
        buf[n] = 0;
        unsafe { ((*self.con).output_string)(self.con, buf.as_ptr()) };
    }
}

/// COM1, which the firmware has set up (on a PC without one, the writes go
/// nowhere). Once kumi is on the screen, arcane-boot writes only here: the
/// firmware's console would write over it.
fn serial_num(mut v: u64) {
    let mut b = [0u8; 20];
    let mut i = b.len();
    loop {
        i -= 1;
        b[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    serial(core::str::from_utf8(&b[i..]).unwrap_or("?"));
}

fn serial(s: &str) {
    for b in s.bytes() {
        unsafe {
            for _ in 0..10000 {
                if inb(0x3FD) & 0x20 != 0 {
                    break;
                }
            }
            outb(0x3F8, b);
        }
    }
}

unsafe fn outb(port: u16, v: u8) {
    core::arch::asm!("out dx, al", in("dx") port, in("al") v, options(nostack, preserves_flags));
}

unsafe fn inb(port: u16) -> u8 {
    let v: u8;
    core::arch::asm!("in al, dx", out("al") v, in("dx") port, options(nostack, preserves_flags));
    v
}

struct Loader {
    image: Handle,
    st: *mut SystemTable,
    bs: *mut BootServices,
    out: Out,
}

/// An ASCII path as UTF-16, ending in 0.
fn wide(s: &str, buf: &mut [u16; 64]) -> *const u16 {
    for (i, b) in s.bytes().take(63).enumerate() {
        buf[i] = b as u16;
        buf[i + 1] = 0;
    }
    buf.as_ptr()
}

impl Loader {
    /// Says what went wrong, waits for a key, and gives up.
    fn fail(&self, what: &str) -> Status {
        self.out.str("arcane-boot: ");
        self.out.str(what);
        self.out.str("\npress a key\n");
        unsafe {
            let input = (*self.st).con_in;
            let mut index = 0usize;
            let mut event = (*input).wait_for_key;
            ((*self.bs).wait_for_event)(1, &mut event, &mut index);
            let mut key = [0u16; 2];
            ((*input).read_key_stroke)(input, key.as_mut_ptr() as *mut c_void);
        }
        LOAD_ERROR
    }

    fn protocol<T>(&self, handle: Handle, guid: &Guid) -> Option<*mut T> {
        let mut p: *mut c_void = null_mut();
        let s = unsafe { ((*self.bs).handle_protocol)(handle, guid, &mut p) };
        (s == SUCCESS && !p.is_null()).then_some(p as *mut T)
    }

    fn open(&self, fs: *mut FileSystem, path: &str) -> Option<*mut File> {
        let mut root: *mut File = null_mut();
        if unsafe { ((*fs).open_volume)(fs, &mut root) } != SUCCESS {
            return None;
        }
        let mut name = [0u16; 64];
        let mut file: *mut File = null_mut();
        let s = unsafe { ((*root).open)(root, &mut file, wide(path, &mut name), 1, 0) };
        unsafe { ((*root).close)(root) };
        (s == SUCCESS).then_some(file)
    }

    /// The volume with jinxed: ours, or else the first that has it.
    fn volume(&self) -> Option<*mut FileSystem> {
        let image: Option<*mut LoadedImage> = self.protocol(self.image, &LOADED_IMAGE);
        if let Some(li) = image {
            if let Some(fs) = self.protocol::<FileSystem>(unsafe { (*li).device_handle }, &SIMPLE_FILE_SYSTEM) {
                if let Some(f) = self.open(fs, JINXED_PATH) {
                    unsafe { ((*f).close)(f) };
                    return Some(fs);
                }
            }
        }
        let mut count = 0usize;
        let mut handles: *mut Handle = null_mut();
        let s = unsafe { ((*self.bs).locate_handle_buffer)(2, &SIMPLE_FILE_SYSTEM, null_mut(), &mut count, &mut handles) };
        if s != SUCCESS {
            return None;
        }
        (0..count).find_map(|i| {
            let fs = self.protocol::<FileSystem>(unsafe { *handles.add(i) }, &SIMPLE_FILE_SYSTEM)?;
            let f = self.open(fs, JINXED_PATH)?;
            unsafe { ((*f).close)(f) };
            Some(fs)
        })
    }

    /// Reads all of `path` into new pages of `kind` below `below`.
    fn read(&self, fs: *mut FileSystem, path: &str, kind: u32, below: u64) -> Result<(u64, u64), &'static str> {
        let f = self.open(fs, path).ok_or(MISSING)?;
        let mut size = 0u64;
        unsafe {
            ((*f).set_position)(f, u64::MAX);
            ((*f).get_position)(f, &mut size);
            ((*f).set_position)(f, 0);
        }
        if size == 0 || size > 1 << 30 {
            unsafe { ((*f).close)(f) };
            return Err("a file is empty or too large");
        }
        let pages = size.div_ceil(4096) as usize;
        let mut at = below - 1;
        if unsafe { ((*self.bs).allocate_pages)(1, kind, pages, &mut at) } != SUCCESS {
            unsafe { ((*f).close)(f) };
            return Err("not enough memory below 944 MiB");
        }
        let mut done = 0u64;
        while done < size {
            let mut n = (size - done) as usize;
            let s = unsafe { ((*f).read)(f, &mut n, (at + done) as *mut u8) };
            if s != SUCCESS || n == 0 {
                unsafe { ((*f).close)(f) };
                return Err("cannot read a file");
            }
            done += n as u64;
        }
        unsafe {
            write_bytes((at + size) as *mut u8, 0, pages * 4096 - size as usize);
            ((*f).close)(f);
        }
        Ok((at, size))
    }

    /// Sets the screen mode and gives the framebuffer: (address, width,
    /// height, pixels a line, jinxed's format).
    fn screen(&self) -> Option<(u64, u32, u32, u32, u32)> {
        let mut p: *mut c_void = null_mut();
        if unsafe { ((*self.bs).locate_protocol)(&GRAPHICS_OUTPUT, null_mut(), &mut p) } != SUCCESS || p.is_null() {
            return None;
        }
        let gop = p as *mut GraphicsOutput;
        let mode = unsafe { (*gop).mode };
        let max = unsafe { (*mode).max_mode as usize }.min(64);
        let mut modes = [Mode { w: 0, h: 0, format: 9 }; 64];
        for (i, m) in modes.iter_mut().enumerate().take(max) {
            let mut size = 0usize;
            let mut info: *mut ModeInfo = null_mut();
            if unsafe { ((*gop).query_mode)(gop, i as u32, &mut size, &mut info) } == SUCCESS && !info.is_null() {
                let info = unsafe { &*info };
                // UEFI: 0 = red first, 1 = blue first; jinxed: 0 = blue first.
                let format = match info.pixel_format {
                    0 => 0,
                    1 => 1,
                    _ => 9,
                };
                *m = Mode { w: info.width, h: info.height, format };
            }
        }
        let current = unsafe { (*mode).mode as usize };
        let pick = pick_mode(&modes[..max], current)?;
        if pick != current && unsafe { ((*gop).set_mode)(gop, pick as u32) } != SUCCESS {
            return None;
        }
        let info = unsafe { &*(*mode).info };
        let format = if info.pixel_format == 0 { 1 } else { 0 };
        Some(unsafe { ((*mode).frame_buffer_base, info.width, info.height, info.pixels_per_scan_line, format) })
    }

    /// \ARCANE\KUMI.TXT, if it is there.
    fn config(&self, fs: *mut FileSystem) -> Config {
        let Some(f) = self.open(fs, kumi::CONFIG_PATH) else { return Config::DEFAULT };
        let mut buf = [0u8; 512];
        let mut n = buf.len();
        let s = unsafe { ((*f).read)(f, &mut n, buf.as_mut_ptr()) };
        unsafe { ((*f).close)(f) };
        if s != SUCCESS {
            return Config::DEFAULT;
        }
        Config::parse(&buf[..n.min(buf.len())])
    }

    /// kumi: the menu on the screen until an entry is chosen (or the
    /// countdown ends). Says on COM1 what it shows and what was chosen.
    fn menu(&self, config: &Config, (fb, w, h, stride, format): (u64, u32, u32, u32, u32)) -> Entry {
        let mut menu = Menu::new(self.firmware_ui(), config);
        if config.wait == 0 {
            return menu.entries()[menu.sel];
        }
        // SAFETY: the framebuffer GOP gave, stride * h pixels.
        let px = unsafe { core::slice::from_raw_parts_mut(fb as *mut u32, stride as usize * h as usize) };
        let mut s = kumi::Screen { px, w: w as i32, h: h as i32, stride: stride as i32, rgb: format == 1 };
        let l = kumi::layout(s.w, s.h, menu.entries().len(), kumi::sig_h());
        unsafe {
            ((*self.out.con).enable_cursor)(self.out.con, false);
            let input = (*self.st).con_in;
            ((*input).reset)(input, false);
        }
        kumi::draw(&mut s, &menu, &l);
        serial("kumi: menu\n");
        let mut ms = 0;
        let chosen = loop {
            let mut key = [0u16; 2];
            let input = unsafe { (*self.st).con_in };
            if unsafe { ((*input).read_key_stroke)(input, key.as_mut_ptr() as *mut c_void) } == SUCCESS {
                let k = match key {
                    [1, _] => Key::Up,
                    [2, _] => Key::Down,
                    [0, 13] | [0, 10] => Key::Enter,
                    _ => Key::Other,
                };
                let sel = menu.sel;
                if let Some(e) = menu.key(k) {
                    break e;
                }
                if menu.sel != sel {
                    kumi::draw_list(&mut s, &menu, &l);
                }
                kumi::draw_status(&mut s, &l, menu.countdown(&mut [0; 64]));
                continue;
            }
            unsafe { ((*self.bs).stall)(10_000) };
            ms += 10;
            if ms >= 1000 {
                ms = 0;
                if let Some(e) = menu.second() {
                    break e;
                }
                if menu.left.is_some() {
                    kumi::draw_status(&mut s, &l, menu.countdown(&mut [0; 64]));
                }
            }
        };
        serial("kumi: ");
        serial(chosen.label());
        serial("\n");
        if chosen.option().is_some() {
            let mut buf = [0u8; 64];
            let mut n = 0;
            for part in ["starting ", chosen.label(), " …"] {
                buf[n..n + part.len()].copy_from_slice(part.as_bytes());
                n += part.len();
            }
            kumi::draw_status(&mut s, &l, core::str::from_utf8(&buf[..n]).unwrap_or(""));
        }
        chosen
    }

    /// Whether the firmware can start its own settings at the next boot.
    fn firmware_ui(&self) -> bool {
        let rt = unsafe { (*self.st).runtime_services };
        let mut name = [0u16; 64];
        let (mut v, mut size, mut attrs) = (0u64, 8usize, 0u32);
        let s = unsafe { ((*rt).get_variable)(wide("OsIndicationsSupported", &mut name), &GLOBAL_VARIABLE, &mut attrs, &mut size, &mut v as *mut u64 as *mut c_void) };
        s == SUCCESS && v & 1 != 0
    }

    /// The entries that do not start jinxed: the firmware's settings (asked
    /// for through OsIndications), reboot, power off.
    fn leave(&self, e: Entry) -> Status {
        let rt = unsafe { (*self.st).runtime_services };
        if e == Entry::Firmware {
            let mut name = [0u16; 64];
            let (mut v, mut size, mut attrs) = (0u64, 8usize, 0u32);
            let at = wide("OsIndications", &mut name);
            if unsafe { ((*rt).get_variable)(at, &GLOBAL_VARIABLE, &mut attrs, &mut size, &mut v as *mut u64 as *mut c_void) } != SUCCESS {
                v = 0;
            }
            v |= 1; // EFI_OS_INDICATIONS_BOOT_TO_FW_UI
            // Non-volatile, boot and runtime access.
            if unsafe { ((*rt).set_variable)(at, &GLOBAL_VARIABLE, 7, 8, &v as *const u64 as *const c_void) } != SUCCESS {
                return self.fail("the firmware refused to open its settings");
            }
        }
        let how = if e == Entry::PowerOff { 2 } else { 0 };
        unsafe { ((*rt).reset_system)(how, SUCCESS, 0, null_mut()) }
    }

    fn rsdp(&self) -> u64 {
        let st = unsafe { &*self.st };
        let tables = unsafe { core::slice::from_raw_parts(st.configuration_table, st.number_of_table_entries) };
        let find = |g: &Guid| tables.iter().find(|t| t.guid == *g).map_or(0, |t| t.table as u64);
        match find(&ACPI_20) {
            0 => find(&ACPI_10),
            a => a,
        }
    }
}

const JINXED_PATH: &str = "\\ARCANE\\JINXED.BIN";
const FILES_PATH: &str = "\\ARCANE\\DISK.IMG";
const MISSING: &str = "a file is missing";

/// Room for the memory map: descriptors of up to 64 bytes.
const MAP_BYTES: usize = 64 * 512;

#[no_mangle]
pub extern "efiapi" fn efi_main(image: Handle, st: *mut SystemTable) -> Status {
    let l = Loader { image, st, bs: unsafe { (*st).boot_services }, out: Out { con: unsafe { (*st).con_out } } };
    l.out.str("arcane-boot (UEFI)\n");
    unsafe { ((*l.bs).set_watchdog_timer)(0, 0, 0, null_mut()) };

    let Some(fs) = l.volume() else { return l.fail("cannot find \\ARCANE\\JINXED.BIN on any volume") };
    let config = l.config(fs);
    let Some(screen) = l.screen() else {
        return l.fail("no graphics screen jinxed can use (GOP, 800x600 or more)");
    };
    let chosen = l.menu(&config, screen);
    let Some(option) = chosen.option() else { return l.leave(chosen) };
    let (fb, w, h, stride, format) = screen;
    let jinxed = match l.read(fs, JINXED_PATH, 2, MAP_LIMIT) {
        Ok(k) if k.1 <= JINXED_MAX => k,
        Ok(_) => return l.fail("JINXED.BIN is larger than 16 MiB"),
        Err(e) => return l.fail(e),
    };
    // SAFETY: `read` filled these bytes.
    if !jinxed_head(unsafe { core::slice::from_raw_parts(jinxed.0 as *const u8, jinxed.1 as usize) }) {
        return l.fail("JINXED.BIN is of another version than this arcane-boot");
    }
    // No DISK.IMG: an installed arcane, whose files are on the disk itself.
    let files = match l.read(fs, FILES_PATH, ARCANE_MEMORY, MAP_LIMIT) {
        Ok(f) => f,
        Err(MISSING) => (0, 0),
        Err(e) => return l.fail(e),
    };
    if files.1 != 0 && files.0 < JINXED {
        return l.fail("not enough memory for DISK.IMG"); // jinxed sees it only past there
    }
    serial("screen ");
    serial_num(w as u64);
    serial("x");
    serial_num(h as u64);
    if files.1 == 0 {
        serial(", files: on the disk\n");
    } else {
        serial(", files ");
        serial_num(files.1 / 1024);
        serial(" KiB\n");
    }
    let rsdp = l.rsdp();

    // The map, in a buffer taken now: nothing may be allocated between
    // reading the map and leaving the firmware.
    let mut buf: *mut u8 = null_mut();
    if unsafe { ((*l.bs).allocate_pool)(2, MAP_BYTES, &mut buf) } != SUCCESS {
        return l.fail("no memory for the memory map");
    }
    let image_range = l
        .protocol::<LoadedImage>(image, &LOADED_IMAGE)
        .map_or((0, 0), |li| unsafe { ((*li).image_base as u64, (*li).image_size) });
    let rsp: u64;
    unsafe { core::arch::asm!("mov {}, rsp", out(reg) rsp) };
    let taken = [image_range, (jinxed.0, jinxed.1), files, (buf as u64, MAP_BYTES as u64), (rsp - 0x10000, 0x20000)];

    let mut key = 0usize;
    let mut desc_size = 0usize;
    let mut tries = 0;
    let map_len = loop {
        let mut size = MAP_BYTES;
        let mut version = 0u32;
        if unsafe { ((*l.bs).get_memory_map)(&mut size, buf, &mut key, &mut desc_size, &mut version) } != SUCCESS {
            return l.fail("cannot read the memory map");
        }
        if tries == 0 && !jinxed_memory_free(&descriptors(buf, size, desc_size, &mut [EMPTY; 512]), &taken, jinxed_end(jinxed.1)) {
            return l.fail("the memory jinxed needs (below 524 KiB, and from 64 MiB) is in use by the firmware");
        }
        if unsafe { ((*l.bs).exit_boot_services)(image, key) } == SUCCESS {
            break size;
        }
        tries += 1;
        if tries > 3 {
            return l.fail("cannot leave the firmware");
        }
    };

    // From here on, no firmware service; the memory is jinxed's.
    unsafe { core::arch::asm!("cli") };
    let mut list = [EMPTY; 512];
    let map = descriptors(buf, map_len, desc_size, &mut list);
    if !jinxed_memory_free(&map, &taken, jinxed_end(jinxed.1)) {
        serial("arcane-boot: jinxed's memory taken after leaving the firmware\n");
        loop {
            unsafe { core::arch::asm!("hlt") };
        }
    }
    unsafe { enter(&map, jinxed, files, (fb, w, h, stride, format), rsdp, option) }
}

const EMPTY: Descriptor = Descriptor { kind: 0, start: 0, pages: 0 };

fn descriptors<'a>(buf: *mut u8, size: usize, desc_size: usize, out: &'a mut [Descriptor; 512]) -> &'a [Descriptor] {
    let n = if desc_size == 0 { 0 } else { (size / desc_size).min(out.len()) };
    for (i, d) in out.iter_mut().enumerate().take(n) {
        let p = unsafe { buf.add(i * desc_size) };
        unsafe {
            *d = Descriptor {
                kind: (p as *const u32).read_unaligned(),
                start: (p.add(8) as *const u64).read_unaligned(),
                pages: (p.add(24) as *const u64).read_unaligned(),
            };
        }
    }
    &out[..n]
}

/// Writes what jinxed reads, copies jinxed, and jumps to it.
unsafe fn enter(map: &[Descriptor], jinxed: (u64, u64), files: (u64, u64), fb: (u64, u32, u32, u32, u32), rsdp: u64, option: u32) -> ! {
    // The boot info.
    let mut regions = [Region::default(); MAX_REGIONS];
    let n = arcane_boot_efi::regions(map, &mut regions);
    let info = BOOT_INFO as *mut u8;
    write_bytes(info, 0, kumi::OFFSET as usize + 8);
    (info as *mut u32).write(BOOT_MAGIC);
    (info.add(4) as *mut u32).write(n as u32);
    core::ptr::copy_nonoverlapping(regions.as_ptr(), info.add(8) as *mut Region, n);
    let x = info.add(0x800);
    (x as *mut u32).write(MAGIC_EXTRA);
    let has_files = if files.1 != 0 { 2 } else { 0 };
    (x.add(4) as *mut u32).write(1 | has_files | 4);
    (x.add(8) as *mut u64).write(fb.0);
    (x.add(16) as *mut u32).write(fb.1);
    (x.add(20) as *mut u32).write(fb.2);
    (x.add(24) as *mut u32).write(fb.3);
    (x.add(28) as *mut u32).write(fb.4);
    (x.add(32) as *mut u64).write(files.0);
    (x.add(40) as *mut u64).write(files.1);
    (x.add(48) as *mut u64).write(rsdp);
    let k = info.add(kumi::OFFSET as usize);
    (k as *mut u32).write(kumi::MAGIC);
    (k.add(4) as *mut u32).write(option);
    // Page tables, GDT.
    let mut tables = [0u64; 3 * 512];
    page_tables(&mut tables);
    core::ptr::copy_nonoverlapping(tables.as_ptr(), TABLES as *mut u64, tables.len());
    core::ptr::copy_nonoverlapping(GDT_ENTRIES.as_ptr(), GDT as *mut u64, GDT_ENTRIES.len());
    // jinxed.
    write_bytes(JINXED as *mut u8, 0, (jinxed_end(jinxed.1) - JINXED) as usize);
    core::ptr::copy_nonoverlapping(jinxed.0 as *const u8, JINXED as *mut u8, jinxed.1 as usize);
    // The trampoline, in low memory: jinxed's tables map only the first GiB.
    let start = core::ptr::addr_of!(trampoline_start) as *const u8;
    let end = core::ptr::addr_of!(trampoline_end) as *const u8;
    core::ptr::copy_nonoverlapping(start, TRAMPOLINE as *mut u8, end as usize - start as usize);
    let gdtr: [u16; 5] = [23, GDT as u16, (GDT >> 16) as u16, 0, 0];
    core::arch::asm!(
        "lgdt [{gdtr}]",
        "push 0x08",
        "push {tramp}",
        "retfq",
        gdtr = in(reg) gdtr.as_ptr(),
        tramp = in(reg) TRAMPOLINE,
        in("rdi") TABLES,
        options(noreturn)
    )
}

extern "C" {
    static trampoline_start: u8;
    static trampoline_end: u8;
}

// Runs at TRAMPOLINE with jinxed's GDT, rdi = jinxed's page tables. Leaves the
// CPU as the BIOS stage 2 does: no write protection in ring 0, and no
// SMEP/SMAP, which some firmware turns on.
core::arch::global_asm!(
    ".global trampoline_start",
    ".global trampoline_end",
    "trampoline_start:",
    "mov ax, 0x10",
    "mov ds, ax",
    "mov es, ax",
    "mov ss, ax",
    "mov fs, ax",
    "mov gs, ax",
    "mov cr3, rdi",
    "mov rax, cr0",
    "and rax, ~0x10000",
    "mov cr0, rax",
    "mov rax, cr4",
    "and rax, ~0x300000",
    "mov cr4, rax",
    "mov rsp, {stack}",
    "mov rdi, {info}",
    "xor ebp, ebp",
    "mov rax, {jinxed}",
    "jmp rax",
    "trampoline_end:",
    stack = const STACK_TOP,
    info = const BOOT_INFO,
    jinxed = const JINXED,
);

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    serial("arcane-boot: panic\n");
    loop {
        unsafe { core::arch::asm!("hlt") };
    }
}
