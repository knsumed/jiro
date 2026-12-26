//! The panic screen: white on red, same text on the serial port. On the
//! desktop, the same 80x25 text is drawn in the middle of a red screen.

use core::fmt::{self, Write};
use core::ptr::addr_of_mut;

use jinxed::desktop::draw::Assets;
use jinxed::desktop::{h, w};
use jinxed::gfx::{Rect, CELL_H, CELL_W};
use jinxed::klog::End;
use jinxed::screen::{Screen, HEIGHT, WIDTH};

use crate::arch::{self, idt::{ExceptionFrame, NAMES}};
use crate::{cursor, kept, screen, serial::{self, Serial}};

const PANIC_COLOR: u8 = 0x4F;
const RED: u32 = 0xaa2020;
/// The panic text when the screen is graphical.
static mut CELLS: [u16; WIDTH * HEIGHT] = [0; WIDTH * HEIGHT];

/// Writes to the screen and the serial port at once.
struct Both<'a>(jinxed::screen::Screen<'a>);

impl Write for Both<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0.write_str(s);
        Serial.write_str(s)
    }
}

fn show(body: impl FnOnce(&mut Both) -> fmt::Result) -> ! {
    crate::cpus::stop_others();
    let graphics = crate::fb::active();
    // SAFETY: the panic stops everything else; CELLS is used only here.
    let mut s = if graphics { Screen::new(unsafe { &mut *addr_of_mut!(CELLS) }) } else { screen() };
    s.set_color(PANIC_COLOR);
    s.clear();
    // Room for the panic's text, whatever a slow port still had to send.
    serial::flush();
    let mut out = Both(s);
    let _ = out.write_str("jinxed panic\n\n");
    let _ = body(&mut out);
    let _ = out.write_str("\nThe system is halted. It restarts in 30 seconds.\n");
    serial::flush();
    crate::kept::end(End::Panic);
    last_messages(&mut out.0);
    if graphics {
        draw_cells(unsafe { &*addr_of_mut!(CELLS) }, RED);
    } else {
        let (row, col) = out.0.position();
        cursor::move_to(row, col);
    }
    crate::power::restart_after(30)
}

/// What jinxed said before, in the room left: a photo of the screen may be
/// all there is.
fn last_messages(s: &mut Screen) {
    let mut all = 0;
    kept::lines(false, |_| all += 1);
    // The panic's own lines are the last ones: as many as the screen has.
    let (row, _) = s.position();
    let (to, room) = (all - row.min(all), HEIGHT.saturating_sub(row + 2));
    let mut i = 0;
    kept::lines(false, |l| {
        if i < to && i + room >= to {
            s.write_str(if i + room == to || i == 0 { "\n" } else { "" });
            s.write_str(&l[..l.len().min(WIDTH - 1)]);
            s.write_str("\n");
        }
        i += 1;
    });
}

#[no_mangle]
extern "C" fn jinxed_exception(frame: &mut ExceptionFrame) {
    let name = NAMES.get(frame.vector as usize).copied().unwrap_or("unknown");
    if frame.vector == 2 {
        return arch::mce::nmi(frame.rip);
    }
    // A fault in jinxed itself ends in the panic screen, whoever has the lock.
    let _kernel = (frame.cs & 3 == 3 && frame.vector != 18).then(crate::cpus::enter);
    // A Linux program touching memory it may use, for the first time.
    if frame.cs & 3 == 3 && frame.vector == 14 && crate::lx::page_fault(arch::cr2(), frame.error) {
        return;
    }
    // QEMU before 9.1, without KVM, reads the stack of a program's own `iretq`
    // (Wine's) as jinxed would, and SMAP stops it, whatever AC is. No CPU does.
    if frame.cs & 3 == 3 && frame.vector == 14 && frame.error & 0x1d == 1 && arch::without_smap() {
        crate::serial::write_str("cpu: this QEMU has SMAP stop a program's iretq: SMAP is off\n");
        return;
    }
    if frame.cs & 3 == 3 && frame.vector == 13 && frame.error == 0 && crate::lx::signal::umip(frame) {
        return;
    }
    // A machine check is no program's fault.
    if frame.cs & 3 == 3 && frame.vector != 18 {
        // A Linux program that catches the fault's signal goes on in its
        // handler.
        if crate::lx::signal::fault(frame) {
            return;
        }
        // A program faulted: end it, keep arcane running.
        let name = if frame.vector == 14 && frame.error & 17 == 17 { lang::key!("jump to memory that is not code") } else { name };
        log_crash(name, frame);
        crate::sched::crashed(name, frame.rip, arch::cr2());
    }
    show(|o| {
        writeln!(o, "exception: {}, CPU {}", name, crate::cpus::me())?;
        writeln!(o, "vector:    {}", frame.vector)?;
        writeln!(o, "error:     {:#x}", frame.error)?;
        writeln!(o, "rip:       {:#x}", frame.rip)?;
        writeln!(o, "rsp:       {:#x}", frame.rsp)?;
        writeln!(o, "cr2:       {:#x}", arch::cr2())?;
        if frame.vector == 14 {
            writeln!(o, "cause:     {}", jinxed::memory::paging::why(frame.error, arch::cr2()))?;
        }
        arch::mce::say(o)
    })
}

/// Tells the serial line where a program faulted: background programs
/// (a browser's helpers) have no other place to say it.
fn log_crash(name: &str, frame: &ExceptionFrame) {
    let mut out = crate::serial::Serial;
    let _ = write!(out, "[{}] crash: {} at {:#x} rsp {:#x} cr2 {:#x}", crate::sched::current_id(), name, frame.rip, frame.rsp, arch::cr2());
    // The rest names the program's files: it is not kept.
    let mut rest = crate::serial::Echo;
    // An invalid opcode was fetched, so its page is mapped, unless another
    // thread took it away since: the bytes from 48 before it (in the same
    // page) to 4 after (to the page end).
    if frame.vector == 6 && frame.rip < 0x0000_8000_0000_0000 && crate::lx::mem::mapped(arch::cr3(), frame.rip & !4095) {
        let from = frame.rip - (frame.rip & 4095).min(if cfg!(feature = "lx-sample") { 4095 } else { 48 });
        let to = frame.rip + (4096 - (frame.rip & 4095)).min(4);
        let _ = write!(rest, " bytes from {:#x}:", from);
        arch::open_user();
        for a in from..to {
            // SAFETY: the faulting program's tables are still loaded and the
            // instruction's page is mapped.
            let b = unsafe { core::ptr::read_volatile(a as *const u8) };
            let _ = write!(rest, " {:02x}", b);
        }
    }
    // Registers, r15 first.
    let _ = rest.write_str("\n  regs");
    for r in frame.regs {
        let _ = write!(rest, " {:x}", r);
    }
    match crate::lx::mem::area_at(frame.rip) {
        Some((v, Some(path))) => {
            let base = match v.kind {
                jinxed::linux::vma::Kind::File { base, .. } => base,
                _ => 0,
            };
            let _ = write!(rest, " in {} +{:#x}", path.as_str(), frame.rip.wrapping_sub(base));
        }
        Some((v, None)) => {
            let _ = write!(rest, " in {:?} {:#x}-{:#x} prot {}", v.kind, v.start, v.end, v.prot);
        }
        None => {}
    }
    // The words at the top of the stack (return addresses among them), to
    // the end of its page, if the program has that page (rsp may be
    // anything: read only through `peek`).
    let n = ((4096 - (frame.rsp & 4095)) / 8).min(24) as usize;
    let mut words = [0u8; 24 * 8];
    if crate::lx::mem::peek(frame.rsp, &mut words[..n * 8]) {
        let _ = rest.write_str("\n  stack");
        for i in 0..n {
            let w = u64::from_le_bytes(words[i * 8..i * 8 + 8].try_into().unwrap());
            let _ = write!(rest, " {:x}", w);
            if let Some((jinxed::linux::vma::Vma { kind: jinxed::linux::vma::Kind::File { base, .. }, .. }, Some(path))) = crate::lx::mem::area_at(w) {
                let name = path.as_str().rsplit('/').next().unwrap_or("");
                let _ = write!(rest, "={}+{:x}", name, w.wrapping_sub(base));
            }
        }
    }
    let _ = out.write_str("\n");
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

/// Draws `cells`, white on `paper`, on the graphics screen.
pub fn draw_cells(cells: &[u16; WIDTH * HEIGHT], paper: u32) {
    let font = Assets::load().font;
    let mut c = crate::fb::back();
    c.fill(Rect::new(0, 0, w(), h()), paper);
    let (x0, y0) = ((w() - WIDTH as i32 * CELL_W) / 2, (h() - HEIGHT as i32 * CELL_H) / 2);
    for (i, &v) in cells.iter().enumerate() {
        let ch = v as u8;
        if ch > b' ' {
            let (row, col) = ((i / WIDTH) as i32, (i % WIDTH) as i32);
            let mut buf = [0u8; 4];
            c.text(x0 + col * CELL_W, y0 + row * CELL_H, jinxed::latin::letter(ch).encode_utf8(&mut buf), 0xffffff, &font);
        }
    }
    crate::fb::present(Rect::new(0, 0, w(), h()));
    crate::gpu::finish();
    crate::intel::finish();
}
