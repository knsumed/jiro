//! Running programs: load a `.jx` into user pages, run it in ring 3, serve
//! its syscalls, and clean up when it exits or crashes.

use core::fmt::Write;
use core::ptr::addr_of_mut;

use kiro::memory::frames::FrameAllocator;
use kiro::memory::paging::{PageTables, PhysMem, USER, WRITABLE};
use kiro::memory::PAGE;

use crate::arch::{self, user};

pub const SYS_PRINT: u64 = 1;
pub const SYS_EXIT: u64 = 2;
pub const SYS_PRINT_INT: u64 = 3;
const MAX_PRINT: u64 = 4096;

pub enum Outcome {
    Exited(i64),
    Crashed { name: &'static str, rip: u64, cr2: u64 },
    OutOfMemory,
    /// The program file could not be read.
    ReadError,
}

struct Kernel {
    frames: FrameAllocator,
    tables: PageTables,
}

/// Physical memory through the identity map.
pub struct Identity;

impl PhysMem for Identity {
    fn table(&mut self, frame: u64) -> &mut [u64; 512] {
        // SAFETY: frames come from the allocator and lie inside the identity map.
        unsafe { &mut *(frame as *mut [u64; 512]) }
    }
}

static mut KERNEL: Option<Kernel> = None;

/// The running program: where its pages are, and where its output goes.
struct Running {
    image_end: u64,
    stack_bottom: u64,
    out: *mut dyn Write,
    crash: Option<(&'static str, u64, u64)>,
}

static mut RUNNING: Option<Running> = None;

/// Hands kiro's memory to the program loader. Call once, after paging is on.
pub fn init(frames: FrameAllocator, tables: PageTables) {
    unsafe { *addr_of_mut!(KERNEL) = Some(Kernel { frames, tables }) };
}

fn kernel() -> &'static mut Kernel {
    unsafe { (*addr_of_mut!(KERNEL)).as_mut().expect("process::init not called") }
}

fn flush_tlb() {
    unsafe { arch::load_cr3(kernel().tables.root()) };
}

fn pages(bytes: u64) -> u64 {
    bytes.div_ceil(PAGE)
}

/// Loads a program and runs it. `read(offset, buf)` fills `buf` with the
/// image bytes at `offset` (counted after the header) and returns false on
/// a read error. The program's output goes to `out`.
pub fn run(header: jx::Header, read: &mut dyn FnMut(u32, &mut [u8]) -> bool, out: &mut dyn Write) -> Outcome {
    let body_len = header.image_size as u64;
    let image_pages = pages(header.image_size as u64 + header.zero_size as u64).max(1);
    let stack_pages = pages(header.stack_size as u64);
    let stack_bottom = jx::STACK_TOP - stack_pages * PAGE;

    let k = kernel();
    let mut mapped_image = 0;
    let mut mapped_stack = 0;
    let mut ok = true;
    let mut read_failed = false;
    for i in 0..image_pages {
        let Some(frame) = k.frames.alloc() else { ok = false; break };
        // SAFETY: a fresh frame, identity-mapped, not used by anything else.
        let page = unsafe { core::slice::from_raw_parts_mut(frame as *mut u8, PAGE as usize) };
        page.fill(0);
        let from = i * PAGE;
        if from < body_len {
            let n = (body_len - from).min(PAGE) as usize;
            if !read(from as u32, &mut page[..n]) {
                read_failed = true;
            }
        }
        if k.tables.map(&mut Identity, &mut k.frames, jx::BASE + i * PAGE, frame, USER | WRITABLE).is_err() {
            k.frames.free(frame);
            ok = false;
            break;
        }
        mapped_image += 1;
        if read_failed {
            ok = false;
            break;
        }
    }
    for j in 0..stack_pages {
        if !ok {
            break;
        }
        let Some(frame) = k.frames.alloc() else { ok = false; break };
        unsafe { core::ptr::write_bytes(frame as *mut u8, 0, PAGE as usize) };
        if k.tables.map(&mut Identity, &mut k.frames, stack_bottom + j * PAGE, frame, USER | WRITABLE).is_err() {
            k.frames.free(frame);
            ok = false;
            break;
        }
        mapped_stack += 1;
    }

    let outcome = if ok {
        flush_tlb();
        // SAFETY: `out` outlives the run; RUNNING is cleared before returning.
        let out: *mut (dyn Write + '_) = out;
        let out: *mut (dyn Write + 'static) = unsafe { core::mem::transmute(out) };
        unsafe {
            *addr_of_mut!(RUNNING) = Some(Running {
                image_end: jx::BASE + image_pages * PAGE,
                stack_bottom,
                out,
                crash: None,
            });
        }
        let code = user::enter(jx::BASE + header.entry as u64, jx::STACK_TOP);
        let running = unsafe { (*addr_of_mut!(RUNNING)).take() };
        match running.and_then(|r| r.crash) {
            Some((name, rip, cr2)) => Outcome::Crashed { name, rip, cr2 },
            None => Outcome::Exited(code as i64),
        }
    } else if read_failed {
        Outcome::ReadError
    } else {
        Outcome::OutOfMemory
    };

    for i in 0..mapped_image {
        if let Some(f) = k.tables.unmap(&mut Identity, jx::BASE + i * PAGE) {
            k.frames.free(f);
        }
    }
    for j in 0..mapped_stack {
        if let Some(f) = k.tables.unmap(&mut Identity, stack_bottom + j * PAGE) {
            k.frames.free(f);
        }
    }
    flush_tlb();
    outcome
}

/// Called by the exception handler when a program faults: ends the program.
pub fn crashed(name: &'static str, rip: u64, cr2: u64) -> ! {
    unsafe {
        if let Some(r) = (*addr_of_mut!(RUNNING)).as_mut() {
            r.crash = Some((name, rip, cr2));
        }
    }
    user::leave(u64::MAX)
}

/// True when `[addr, addr + len)` lies inside the running program's pages.
fn in_program(addr: u64, len: u64) -> bool {
    let Some(r) = (unsafe { (*addr_of_mut!(RUNNING)).as_ref() }) else { return false };
    let Some(end) = addr.checked_add(len) else { return false };
    (addr >= jx::BASE && end <= r.image_end) || (addr >= r.stack_bottom && end <= jx::STACK_TOP)
}

fn output() -> Option<&'static mut dyn Write> {
    unsafe { (*addr_of_mut!(RUNNING)).as_mut().map(|r| &mut *r.out) }
}

#[no_mangle]
extern "C" fn kiro_syscall(number: u64, a1: u64, a2: u64) -> u64 {
    match number {
        SYS_PRINT => {
            if a2 > MAX_PRINT || !in_program(a1, a2) {
                return u64::MAX;
            }
            // SAFETY: checked to lie in the program's mapped pages.
            let bytes = unsafe { core::slice::from_raw_parts(a1 as *const u8, a2 as usize) };
            if let Some(out) = output() {
                let mut buf = [0u8; 128];
                for chunk in bytes.chunks(buf.len()) {
                    for (d, &b) in buf.iter_mut().zip(chunk) {
                        *d = if b == b'\n' || b == b'\t' || (0x20..0x7F).contains(&b) { b } else { b'?' };
                    }
                    let _ = out.write_str(core::str::from_utf8(&buf[..chunk.len()]).unwrap_or(""));
                }
            }
            0
        }
        SYS_PRINT_INT => {
            if let Some(out) = output() {
                let _ = write!(out, "{}", a1 as i64);
            }
            0
        }
        SYS_EXIT => user::leave(a1),
        _ => u64::MAX,
    }
}
