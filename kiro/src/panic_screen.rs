//! The panic screen: white on red, same text on the serial port.

use core::fmt::{self, Write};

use crate::arch::{self, idt::{ExceptionFrame, NAMES}};
use crate::{cursor, screen, serial::Serial};

const PANIC_COLOR: u8 = 0x4F;

/// Writes to the screen and the serial port at once.
struct Both<'a>(kiro::screen::Screen<'a>);

impl Write for Both<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0.write_str(s);
        Serial.write_str(s)
    }
}

fn show(body: impl FnOnce(&mut Both) -> fmt::Result) -> ! {
    let mut s = screen();
    s.set_color(PANIC_COLOR);
    s.clear();
    let mut out = Both(s);
    let _ = out.write_str("kiro panic\n\n");
    let _ = body(&mut out);
    let _ = out.write_str("\nThe system is halted.\n");
    let (row, col) = out.0.position();
    cursor::move_to(row, col);
    arch::halt()
}

#[no_mangle]
extern "C" fn kiro_exception(frame: &ExceptionFrame) -> ! {
    let name = NAMES.get(frame.vector as usize).copied().unwrap_or("unknown");
    if frame.cs & 3 == 3 {
        // A program faulted: end it, keep jiro running.
        crate::process::crashed(name, frame.rip, arch::cr2());
    }
    show(|o| {
        writeln!(o, "exception: {}", name)?;
        writeln!(o, "vector:    {}", frame.vector)?;
        writeln!(o, "error:     {:#x}", frame.error)?;
        writeln!(o, "rip:       {:#x}", frame.rip)?;
        writeln!(o, "rsp:       {:#x}", frame.rsp)?;
        writeln!(o, "cr2:       {:#x}", arch::cr2())
    })
}

pub fn panic_message(info: &core::panic::PanicInfo) -> ! {
    show(|o| {
        writeln!(o, "{}", info.message())?;
        if let Some(loc) = info.location() {
            writeln!(o, "at {}:{}", loc.file(), loc.line())?;
        }
        Ok(())
    })
}
