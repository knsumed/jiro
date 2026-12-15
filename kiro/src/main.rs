//! kiro bare-metal entry. jiro-boot jumps here in 64-bit mode.
#![no_std]
#![no_main]

mod serial;

use kiro::screen::{Screen, HEIGHT, WIDTH};

const VGA: *mut u16 = 0xB8000 as *mut u16;

const BANNER: &str = "jiro\njiro 0.1 - kiro scaffold\njyu: not yet\n";

fn screen() -> Screen<'static> {
    // SAFETY: 0xB8000 is the VGA text buffer, identity-mapped by jiro-boot.
    let cells = unsafe { core::slice::from_raw_parts_mut(VGA, WIDTH * HEIGHT) };
    Screen::new(cells)
}

fn halt() -> ! {
    loop {
        unsafe { core::arch::asm!("cli; hlt", options(nomem, nostack)) };
    }
}

#[no_mangle]
#[link_section = ".text.start"]
pub extern "C" fn _start() -> ! {
    serial::init();
    let mut s = screen();
    s.clear();
    s.write_str(BANNER);
    serial::write_str(BANNER);
    halt()
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    let mut s = screen();
    s.write_str("\nkiro panic\n");
    serial::write_str("\nkiro panic\n");
    halt()
}
