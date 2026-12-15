//! kiro bare-metal entry. jiro-boot jumps here in 64-bit mode with the
//! address of the boot info block in rdi.
#![no_std]
#![no_main]

mod arch;
mod cursor;
mod panic_screen;
mod serial;
mod term;

use core::fmt::Write;

use kiro::memory::frames::FrameAllocator;
use kiro::memory::paging::{PageTables, PhysMem, WRITABLE};
use kiro::memory::{MemRegion, PAGE, USABLE};
use kiro::screen::{Screen, HEIGHT, WIDTH};

const VGA: *mut u16 = 0xB8000 as *mut u16;
const BOOT_MAGIC: u32 = 0x4A49524F; // "JIRO"
const MAX_REGIONS: usize = 64;
/// Frames below 1 MiB hold kiro, its stack, the boot tables and VGA.
const FRAME_FLOOR: u64 = 0x10_0000;
/// M1 maps at most the first 1 GiB of physical memory.
const MAP_LIMIT: u64 = 0x4000_0000;
const MIB: u64 = 0x10_0000;

pub(crate) fn screen() -> Screen<'static> {
    // SAFETY: 0xB8000 is the VGA text buffer, identity-mapped.
    let cells = unsafe { core::slice::from_raw_parts_mut(VGA, WIDTH * HEIGHT) };
    Screen::new(cells)
}

/// Physical memory seen through the identity map.
struct Identity;

impl PhysMem for Identity {
    fn table(&mut self, frame: u64) -> &mut [u64; 512] {
        // SAFETY: frames come from the allocator and lie inside the identity map.
        unsafe { &mut *(frame as *mut [u64; 512]) }
    }
}

extern "C" {
    static mut __bss_start: u8;
    static mut __bss_end: u8;
}

/// Both outputs at once, for the boot log.
struct Log<'a>(Screen<'a>);

impl Write for Log<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        self.0.write_str(s);
        serial::write_str(s);
        Ok(())
    }
}

#[no_mangle]
#[link_section = ".text.start"]
pub extern "C" fn _start(boot_info: u64) -> ! {
    unsafe {
        let start = core::ptr::addr_of_mut!(__bss_start);
        let end = core::ptr::addr_of_mut!(__bss_end);
        core::ptr::write_bytes(start, 0, end as usize - start as usize);
    }
    serial::init();
    arch::idt::load();

    let mut log = Log(screen());
    log.0.clear();
    let _ = write!(log, "jiro\njiro 0.1 - kiro\n");
    let _ = writeln!(log, "idt: on");

    let regions = memory_map(boot_info);
    let usable: u64 = regions.iter().filter(|r| r.kind == USABLE).map(|r| r.len).sum();
    let mut frames = FrameAllocator::new(regions, FRAME_FLOOR, MAP_LIMIT);

    let mut mem = Identity;
    let mut tables = PageTables::new(&mut mem, &mut frames).expect("no frame for page tables");
    let limit = ((frames.max_phys() + PAGE - 1) & !(PAGE - 1)).min(MAP_LIMIT);
    // Page 0 stays unmapped so that null pointer accesses fault.
    let mut page = PAGE;
    while page < limit {
        tables
            .map(&mut mem, &mut frames, page, page, WRITABLE)
            .expect("cannot map memory");
        page += PAGE;
    }
    unsafe { arch::load_cr3(tables.root()) };

    let _ = writeln!(log, "memory: {} MiB usable, {} free frames", usable / MIB, frames.free_count());
    let _ = writeln!(log, "paging: on (4 KiB pages, {} MiB mapped)", limit / MIB);
    arch::pic::init();
    arch::idt::set_handler(arch::pic::IRQ_BASE + arch::pic::KEYBOARD_IRQ, arch::irq::keyboard_stub());
    let _ = writeln!(log, "keyboard: on (US QWERTY)");

    #[cfg(feature = "panic-test")]
    unsafe {
        let _ = writeln!(log, "panic-test: reading address 0");
        core::arch::asm!("mov rax, qword ptr [0]", out("rax") _, options(nostack));
    }

    let _ = writeln!(log, "jyu: ready - type help\n");
    let mut jyu = term::Jyu::new(log.0);
    jyu.prompt();
    let mut keys = kiro::keyboard::Decoder::new();
    loop {
        while let Some(scancode) = arch::irq::next_scancode() {
            if let Some(key) = keys.feed(scancode) {
                jyu.on_key(key);
            }
        }
        arch::irq::wait();
    }
}

fn memory_map(boot_info: u64) -> &'static [MemRegion] {
    // SAFETY: jiro-boot wrote the block at `boot_info` and it is identity-mapped.
    unsafe {
        let magic = *(boot_info as *const u32);
        if magic != BOOT_MAGIC {
            panic!("bad boot info at {:#x}", boot_info);
        }
        let count = *((boot_info + 4) as *const u32) as usize;
        if count == 0 {
            panic!("jiro-boot found no memory map");
        }
        core::slice::from_raw_parts((boot_info + 8) as *const MemRegion, count.min(MAX_REGIONS))
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    panic_screen::panic_message(info)
}
