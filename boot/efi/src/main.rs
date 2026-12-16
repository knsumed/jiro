//! jiro-boot for UEFI. Reads \JIRO\KIRO.BIN and \JIRO\DISK.IMG from the
//! volume it was started from (or any volume that has them, as when Ventoy
//! starts it), keeps the firmware's screen, leaves the firmware, and enters
//! kiro the way the BIOS jiro-boot does: kiro at 1 MiB, the boot info at
//! 0x5000 (plus the block of kiro/src/bootinfo.rs at 0x5800), the first
//! 1 GiB identity-mapped, the stack top at 0x80000.
#![no_std]
#![no_main]

mod uefi;

use core::ffi::c_void;
use core::ptr::{null_mut, write_bytes};

use jiro_boot_efi::*;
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

    fn num(&self, mut v: u64) {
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
        self.str(core::str::from_utf8(&b[i..]).unwrap_or("?"));
    }
}

/// COM1, which the firmware has set up (on a PC without one, the writes go
/// nowhere).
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
        self.out.str("jiro-boot: ");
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

    /// The volume with kiro: ours, or else the first that has it.
    fn volume(&self) -> Option<*mut FileSystem> {
        let image: Option<*mut LoadedImage> = self.protocol(self.image, &LOADED_IMAGE);
        if let Some(li) = image {
            if let Some(fs) = self.protocol::<FileSystem>(unsafe { (*li).device_handle }, &SIMPLE_FILE_SYSTEM) {
                if let Some(f) = self.open(fs, KIRO_PATH) {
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
            let f = self.open(fs, KIRO_PATH)?;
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
    /// height, pixels a line, kiro's format).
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
                // UEFI: 0 = red first, 1 = blue first; kiro: 0 = blue first.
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

const KIRO_PATH: &str = "\\JIRO\\KIRO.BIN";
const FILES_PATH: &str = "\\JIRO\\DISK.IMG";
const MISSING: &str = "a file is missing";

/// Room for the memory map: descriptors of up to 64 bytes.
const MAP_BYTES: usize = 64 * 512;

#[no_mangle]
pub extern "efiapi" fn efi_main(image: Handle, st: *mut SystemTable) -> Status {
    let l = Loader { image, st, bs: unsafe { (*st).boot_services }, out: Out { con: unsafe { (*st).con_out } } };
    l.out.str("jiro-boot (UEFI)\n");
    unsafe { ((*l.bs).set_watchdog_timer)(0, 0, 0, null_mut()) };

    let Some(fs) = l.volume() else { return l.fail("cannot find \\JIRO\\KIRO.BIN on any volume") };
    let kiro = match l.read(fs, KIRO_PATH, 2, MAP_LIMIT) {
        Ok(k) if k.1 <= KIRO_MAX => k,
        Ok(_) => return l.fail("KIRO.BIN is larger than 3 MiB"),
        Err(e) => return l.fail(e),
    };
    // No DISK.IMG: an installed jiro, whose files are on the disk itself.
    let files = match l.read(fs, FILES_PATH, JIRO_MEMORY, MAP_LIMIT) {
        Ok(f) => f,
        Err(MISSING) => (0, 0),
        Err(e) => return l.fail(e),
    };
    let Some((fb, w, h, stride, format)) = l.screen() else {
        return l.fail("no graphics screen kiro can use (GOP, 800x600 or more)");
    };
    l.out.str("screen ");
    l.out.num(w as u64);
    l.out.str("x");
    l.out.num(h as u64);
    if files.1 == 0 {
        l.out.str(", files: on the disk\n");
    } else {
        l.out.str(", files ");
        l.out.num(files.1 / 1024);
        l.out.str(" KiB\n");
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
    let taken = [image_range, (kiro.0, kiro.1), files, (buf as u64, MAP_BYTES as u64), (rsp - 0x10000, 0x20000)];

    let mut key = 0usize;
    let mut desc_size = 0usize;
    let mut tries = 0;
    let map_len = loop {
        let mut size = MAP_BYTES;
        let mut version = 0u32;
        if unsafe { ((*l.bs).get_memory_map)(&mut size, buf, &mut key, &mut desc_size, &mut version) } != SUCCESS {
            return l.fail("cannot read the memory map");
        }
        if tries == 0 && !kiro_memory_free(&descriptors(buf, size, desc_size, &mut [EMPTY; 512]), &taken) {
            return l.fail("the memory kiro needs (below 524 KiB, and 1 to 5 MiB) is in use by the firmware");
        }
        if unsafe { ((*l.bs).exit_boot_services)(image, key) } == SUCCESS {
            break size;
        }
        tries += 1;
        if tries > 3 {
            return l.fail("cannot leave the firmware");
        }
    };

    // From here on, no firmware service; the memory is kiro's.
    unsafe { core::arch::asm!("cli") };
    let mut list = [EMPTY; 512];
    let map = descriptors(buf, map_len, desc_size, &mut list);
    if !kiro_memory_free(&map, &taken) {
        serial("jiro-boot: kiro's memory taken after leaving the firmware\n");
        loop {
            unsafe { core::arch::asm!("hlt") };
        }
    }
    unsafe { enter(&map, kiro, files, (fb, w, h, stride, format), rsdp) }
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

/// Writes what kiro reads, copies kiro, and jumps to it.
unsafe fn enter(map: &[Descriptor], kiro: (u64, u64), files: (u64, u64), fb: (u64, u32, u32, u32, u32), rsdp: u64) -> ! {
    // The boot info.
    let mut regions = [Region::default(); MAX_REGIONS];
    let n = jiro_boot_efi::regions(map, &mut regions);
    let info = BOOT_INFO as *mut u8;
    write_bytes(info, 0, 0x800 + 64);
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
    // Page tables, GDT.
    let mut tables = [0u64; 3 * 512];
    page_tables(&mut tables);
    core::ptr::copy_nonoverlapping(tables.as_ptr(), TABLES as *mut u64, tables.len());
    core::ptr::copy_nonoverlapping(GDT_ENTRIES.as_ptr(), GDT as *mut u64, GDT_ENTRIES.len());
    // kiro.
    write_bytes(KIRO as *mut u8, 0, (KIRO_END - KIRO) as usize);
    core::ptr::copy_nonoverlapping(kiro.0 as *const u8, KIRO as *mut u8, kiro.1 as usize);
    // The trampoline, in low memory: kiro's tables map only the first GiB.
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

// Runs at TRAMPOLINE with kiro's GDT, rdi = kiro's page tables. Leaves the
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
    "mov rax, {kiro}",
    "jmp rax",
    "trampoline_end:",
    stack = const STACK_TOP,
    info = const BOOT_INFO,
    kiro = const KIRO,
);

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    serial("jiro-boot: panic\n");
    loop {
        unsafe { core::arch::asm!("hlt") };
    }
}
