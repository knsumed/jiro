//! arcane-boot for UEFI. Reads \ARCANE\JINXED.BIN and \ARCANE\DISK.IMG from the
//! volume it was started from (or any volume that has them, as when Ventoy
//! starts it), keeps the firmware's screen, shows kumi, the boot menu, on
//! it (src/kumi.rs), leaves the firmware, and enters
//! jinxed the way the BIOS arcane-boot does: jinxed at 64 MiB, rdi = the boot info
//! (plus the blocks of jinxed/src/bootinfo.rs in the same page), the first
//! 1 GiB identity-mapped.
#![no_std]
#![no_main]

mod uefi;

use core::ffi::c_void;
use core::ptr::{null_mut, write_bytes};
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};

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
    static STUCK: AtomicBool = AtomicBool::new(false);
    for b in s.bytes() {
        // SAFETY: COM1's ports. All ones: there is none.
        unsafe {
            if STUCK.load(Relaxed) || inb(0x3FD) == 0xFF {
                return;
            }
            if !(0..10000).any(|_| inb(0x3FD) & 0x20 != 0) {
                STUCK.store(true, Relaxed);
                return;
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

    /// The screens the firmware draws on: that of its own text first (a PC
    /// with two graphics cards has two), then the others.
    fn screens(&self) -> impl Iterator<Item = *mut GraphicsOutput> + '_ {
        let own = self.protocol::<GraphicsOutput>(unsafe { (*self.st).console_out_handle }, &GRAPHICS_OUTPUT);
        let mut count = 0usize;
        let mut handles: *mut Handle = null_mut();
        let s = unsafe { ((*self.bs).locate_handle_buffer)(2, &GRAPHICS_OUTPUT, null_mut(), &mut count, &mut handles) };
        let count = if s == SUCCESS { count } else { 0 };
        own.into_iter().chain((0..count).filter_map(move |i| self.protocol(unsafe { *handles.add(i) }, &GRAPHICS_OUTPUT)))
    }

    /// Sets the screen mode and gives the framebuffer: (address, width,
    /// height, pixels a line, jinxed's format).
    fn screen(&self, most: u64) -> Option<(u64, u32, u32, u32, u32)> {
        self.screens().find_map(|gop| self.screen_on(gop, most))
    }

    fn screen_on(&self, gop: *mut GraphicsOutput, most: u64) -> Option<(u64, u32, u32, u32, u32)> {
        let mode = unsafe { (*gop).mode };
        if mode.is_null() {
            return None;
        }
        const MOST: usize = 128;
        let read = |info: *mut ModeInfo| unsafe { info.as_ref() }.map_or(Mode::NONE, |i| Mode::new(i.width, i.height, i.pixel_format, i.pixel_bitmask));
        let max = unsafe { (*mode).max_mode as usize }.min(MOST);
        let mut modes = [Mode::NONE; MOST + 1];
        for (i, m) in modes.iter_mut().enumerate().take(max) {
            let mut size = 0usize;
            let mut info: *mut ModeInfo = null_mut();
            if unsafe { ((*gop).query_mode)(gop, i as u32, &mut size, &mut info) } == SUCCESS {
                *m = read(info);
            }
        }
        // The one it is in, which may be none of the list (or past what is
        // read of it): last, and never set again.
        let current = match unsafe { (*mode).mode as usize } {
            i if i < max => i,
            _ => max,
        };
        modes[current] = read(unsafe { (*mode).info });
        let pick = pick_mode(&modes[..=max], current, most)?;
        if pick != current && unsafe { ((*gop).set_mode)(gop, pick as u32) } != SUCCESS {
            return None;
        }
        let info = unsafe { (*mode).info.as_ref() }?;
        let now = read(unsafe { (*mode).info });
        let base = unsafe { (*mode).frame_buffer_base };
        let room = unsafe { (*mode).frame_buffer_size } as u64;
        let whole = info.pixels_per_scan_line >= now.w && info.pixels_per_scan_line as u64 * now.h as u64 * 4 <= room;
        // jinxed's format is the other way round: 0 is blue first.
        (now.format <= 1 && base != 0 && whole).then_some((base, now.w, now.h, info.pixels_per_scan_line, 1 - now.format))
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
        self.table(&ACPI_20, &ACPI_10)
    }

    /// Where the firmware has the table `new`, or else `old`; 0: neither.
    fn table(&self, new: &Guid, old: &Guid) -> u64 {
        let st = unsafe { &*self.st };
        if st.configuration_table.is_null() {
            return 0;
        }
        let tables = unsafe { core::slice::from_raw_parts(st.configuration_table, st.number_of_table_entries) };
        let find = |g: &Guid| tables.iter().find(|t| t.guid == *g).map_or(0, |t| t.table as u64);
        match find(new) {
            0 => find(old),
            a => a,
        }
    }

    /// `pages` of memory of `kind` below `LOW_LIMIT`.
    fn low(&self, kind: u32, pages: usize) -> Option<u64> {
        let mut at = LOW_LIMIT - 1;
        (unsafe { ((*self.bs).allocate_pages)(1, kind, pages, &mut at) } == SUCCESS).then_some(at)
    }

    /// The memory map, in a buffer large enough for one a little longer.
    /// (Buffer, its size, the map's, the key, a descriptor's size.)
    fn map(&self) -> Option<(*mut u8, usize, usize, usize, usize)> {
        let (mut size, mut key, mut each, mut version) = (0usize, 0usize, 0usize, 0u32);
        // Too small on purpose: says how much it takes.
        unsafe { ((*self.bs).get_memory_map)(&mut size, null_mut(), &mut key, &mut each, &mut version) };
        if !(40..=256).contains(&each) || size > MAP_MOST {
            return None;
        }
        let room = size + 32 * each;
        let mut buf: *mut u8 = null_mut();
        if unsafe { ((*self.bs).allocate_pool)(2, room, &mut buf) } != SUCCESS {
            return None;
        }
        size = room;
        if unsafe { ((*self.bs).get_memory_map)(&mut size, buf, &mut key, &mut each, &mut version) } != SUCCESS {
            return None;
        }
        Some((buf, room, size, key, each))
    }
}

const JINXED_PATH: &str = "\\ARCANE\\JINXED.BIN";
const FILES_PATH: &str = "\\ARCANE\\DISK.IMG";
const MISSING: &str = "a file is missing";

/// The longest memory map read, in bytes, and in pieces: PCs have a few
/// hundred.
const MAP_MOST: usize = 256 << 10;
const PIECES: usize = 2048;
static mut MAP: [Descriptor; PIECES] = [EMPTY; PIECES];

#[no_mangle]
pub extern "efiapi" fn efi_main(image: Handle, st: *mut SystemTable) -> Status {
    let l = Loader { image, st, bs: unsafe { (*st).boot_services }, out: Out { con: unsafe { (*st).con_out } } };
    l.out.str("arcane-boot (UEFI)\n");
    unsafe { ((*l.bs).set_watchdog_timer)(0, 0, 0, null_mut()) };

    let Some(fs) = l.volume() else { return l.fail("cannot find \\ARCANE\\JINXED.BIN on any volume") };
    let config = l.config(fs);
    let memory = l.map().map_or(0, |(buf, _, size, _, each)| {
        let all = usable_memory(descriptors(buf, size, each));
        unsafe { ((*l.bs).free_pool)(buf) };
        all
    });
    let Some(screen) = l.screen(pixels_for(memory)) else {
        return l.fail("no graphics screen jinxed can use (GOP, 800x600 or more). On a PC with\ntwo graphics cards, choose the other one in the firmware's settings");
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

    let smbios = l.table(&SMBIOS_3, &SMBIOS);
    // The way to jinxed is code: some firmware runs none that is not said to be.
    let (Some(low), Some(way)) = (l.low(ARCANE_LOW, LOW_PAGES), l.low(1, 1)) else {
        return l.fail("no free memory below 4 MiB");
    };

    // The map's buffer is taken first: nothing may be allocated between
    // reading the map and leaving the firmware.
    let Some((buf, room, ..)) = l.map() else { return l.fail("cannot read the memory map") };
    let image_range = l
        .protocol::<LoadedImage>(image, &LOADED_IMAGE)
        .map_or((0, 0), |li| unsafe { ((*li).image_base as u64, (*li).image_size) });
    let rsp: u64;
    unsafe { core::arch::asm!("mov {}, rsp", out(reg) rsp) };
    let taken = [image_range, (jinxed.0, jinxed.1), files, (buf as u64, room as u64), (rsp - 0x10000, 0x20000)];

    let mut tries = 0;
    let map = loop {
        let (mut size, mut key, mut each, mut version) = (room, 0usize, 0usize, 0u32);
        if unsafe { ((*l.bs).get_memory_map)(&mut size, buf, &mut key, &mut each, &mut version) } != SUCCESS {
            return l.fail("cannot read the memory map");
        }
        let map = descriptors(buf, size, each);
        if tries == 0 && !jinxed_memory_free(map, &taken, jinxed_end(jinxed.1)) {
            return l.fail("the memory jinxed needs (from 64 MiB) is in use by the firmware");
        }
        // The firmware may do some work of its own in the first call, which
        // changes the map: then it says no, and wants the new key.
        if unsafe { ((*l.bs).exit_boot_services)(image, key) } == SUCCESS {
            break map;
        }
        tries += 1;
        if tries > 8 {
            return l.fail("cannot leave the firmware");
        }
    };

    // From here on, no firmware service; the memory is jinxed's.
    unsafe { core::arch::asm!("cli") };
    if !jinxed_memory_free(map, &taken, jinxed_end(jinxed.1)) {
        serial("arcane-boot: jinxed's memory taken after leaving the firmware\n");
        loop {
            unsafe { core::arch::asm!("hlt") };
        }
    }
    unsafe { enter(map, (low, way), jinxed, files, (fb, w, h, stride, format), (rsdp, smbios), option) }
}

const EMPTY: Descriptor = Descriptor { kind: 0, start: 0, pages: 0 };

/// The map in `buf`, in order: firmware need not sort it.
fn descriptors(buf: *mut u8, size: usize, desc_size: usize) -> &'static [Descriptor] {
    // SAFETY: arcane-boot runs one thing at a time, and is done with one map
    // before it reads the next.
    let out = unsafe { &mut *core::ptr::addr_of_mut!(MAP) };
    let n = if desc_size < 40 { 0 } else { (size / desc_size).min(out.len()) };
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
    out[..n].sort_unstable_by_key(|d| d.start);
    &out[..n]
}

/// Writes what jinxed reads in the pages at `low`, copies jinxed, and jumps to
/// it by way of the page at `way`.
unsafe fn enter(map: &[Descriptor], (low, way): (u64, u64), jinxed: (u64, u64), files: (u64, u64), fb: (u64, u32, u32, u32, u32), (rsdp, smbios): (u64, u64), option: u32) -> ! {
    // The boot info.
    let mut regions = [Region::default(); MAX_REGIONS];
    let n = arcane_boot_efi::regions(map, &mut regions);
    let info = low as *mut u8;
    write_bytes(info, 0, LOW_PAGES * 4096);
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
    (x.add(56) as *mut u64).write(smbios);
    let k = info.add(kumi::OFFSET as usize);
    (k as *mut u32).write(kumi::MAGIC);
    (k.add(4) as *mut u32).write(option);
    // Page tables.
    let tables = low + 4096;
    page_tables(&mut *(tables as *mut [u64; 3 * 512]), tables);
    // jinxed.
    write_bytes(JINXED as *mut u8, 0, (jinxed_end(jinxed.1) - JINXED) as usize);
    core::ptr::copy_nonoverlapping(jinxed.0 as *const u8, JINXED as *mut u8, jinxed.1 as usize);
    // The way there, below 4 GiB whatever the place of arcane-boot itself, and
    // its GDT and stack in the end of the same page.
    let start = core::ptr::addr_of!(trampoline_start) as *const u8;
    let end = core::ptr::addr_of!(trampoline_end) as *const u8;
    core::ptr::copy_nonoverlapping(start, way as *mut u8, end as usize - start as usize);
    let gdt = way + 0xF00;
    core::ptr::copy_nonoverlapping(GDT_ENTRIES.as_ptr(), gdt as *mut u64, GDT_ENTRIES.len());
    let gdtr: [u16; 5] = [size_of_val(&GDT_ENTRIES) as u16 - 1, gdt as u16, (gdt >> 16) as u16, 0, 0];
    core::arch::asm!(
        "lgdt [{gdtr}]",
        "jmp {way}",
        gdtr = in(reg) gdtr.as_ptr(),
        way = in(reg) way,
        in("rdi") low,
        in("rsi") tables,
        in("rdx") way,
        options(noreturn)
    )
}

extern "C" {
    static trampoline_start: u8;
    static trampoline_end: u8;
}

// Runs in the page at rdx, with jinxed's GDT, the boot info in rdi and jinxed's
// page tables at rsi (all below 4 MiB). It goes through 32-bit code without
// paging: the only way out of the firmware's page tables if they have five
// levels, as new CPUs can; and jinxed finds the CPU in one known state (cr0,
// cr4), without what new firmware turns on (SMEP, SMAP, CET, XSAVE...).
core::arch::global_asm!(
    ".global trampoline_start",
    ".global trampoline_end",
    "trampoline_start:",
    "cli",
    // CET first: it would follow the jumps.
    "mov rax, cr4",
    "and rax, ~0x800000",
    "mov cr4, rax",
    "lea rsp, [rdx + 0xE00]",
    "lea rbx, [rip + 3f]",
    "push 0x18",
    "lea rax, [rip + 2f]",
    "push rax",
    "retfq",
    ".code32",
    "2:",
    "mov eax, 0x10",
    "mov ds, ax",
    "mov es, ax",
    "mov ss, ax",
    "mov fs, ax",
    "mov gs, ax",
    "mov eax, 0x11", // protection, no paging
    "mov cr0, eax",
    "mov eax, 0x20", // PAE
    "mov cr4, eax",
    "mov cr3, esi",
    "mov ecx, 0xC0000080",
    "rdmsr",
    "or eax, 0x100", // long mode
    "wrmsr",
    "mov eax, 0x80000011",
    "mov cr0, eax",
    "push 0x08",
    "push ebx",
    "retf",
    ".code64",
    "3:",
    "xor ebp, ebp",
    "mov eax, {jinxed}",
    "jmp rax",
    "trampoline_end:",
    jinxed = const JINXED,
);

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    serial("arcane-boot: panic\n");
    loop {
        unsafe { core::arch::asm!("hlt") };
    }
}
