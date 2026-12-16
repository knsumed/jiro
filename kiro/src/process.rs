//! Running programs: load a `.jx` into user pages, run it in ring 3, serve
//! its syscalls, and clean up when it exits or crashes.
//!
//! A program's memory: its image at `jx::BASE`, its stack below
//! `jx::STACK_TOP`, and a heap from `HEAP` that `alloc` grows (bump only,
//! freed all at once when the program ends).

use core::fmt::Write;
use core::ptr::addr_of_mut;

use kiro::fs::{self, Path};
use kiro::jsh::Program;
use kiro::memory::frames::FrameAllocator;
use kiro::memory::paging::{PageTables, PhysMem, USER, WRITABLE};
use kiro::memory::PAGE;

use crate::arch::{self, user};

pub const SYS_PRINT: u64 = 1;
pub const SYS_EXIT: u64 = 2;
pub const SYS_PRINT_INT: u64 = 3;
pub const SYS_ALLOC: u64 = 4;
pub const SYS_FILE_SIZE: u64 = 5;
pub const SYS_READ_FILE: u64 = 6;
pub const SYS_WRITE_FILE: u64 = 7;
pub const SYS_ARGS: u64 = 8;
const MAX_PRINT: u64 = 64 << 10;
const HEAP: u64 = 0x4200_0000;
const HEAP_MAX: u64 = 32 << 20;
const FAIL: u64 = u64::MAX; // -1

pub enum Outcome {
    Exited(i64),
    Crashed { name: &'static str, rip: u64, cr2: u64 },
    OutOfMemory,
    /// The program file could not be read.
    ReadError,
}

/// What programs may do with files. Paths are normalized and absolute.
pub trait Files {
    /// Size of a file; `None` if it is missing or a folder.
    fn size(&mut self, path: &str) -> Option<u32>;
    /// Reads from `offset`; `None` on an error.
    fn read(&mut self, path: &str, offset: u32, buf: &mut [u8]) -> Option<usize>;
    /// Creates or replaces a file.
    fn write(&mut self, path: &str, data: &[u8]) -> bool;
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

/// The running program: its memory, where its output goes, its files.
struct Running {
    image_end: u64,
    stack_bottom: u64,
    /// Next free heap byte, and the end of the mapped heap pages.
    heap_next: u64,
    heap_end: u64,
    args: u64,
    cwd: Path,
    out: *mut dyn Write,
    files: *mut dyn Files,
    crash: Option<(&'static str, u64, u64)>,
    out_of_memory: bool,
}

static mut RUNNING: Option<Running> = None;

/// Hands kiro's memory to the program loader. Call once, after paging is on.
pub fn init(frames: FrameAllocator, tables: PageTables) {
    unsafe { *addr_of_mut!(KERNEL) = Some(Kernel { frames, tables }) };
}

fn kernel() -> &'static mut Kernel {
    unsafe { (*addr_of_mut!(KERNEL)).as_mut().expect("process::init not called") }
}

fn running() -> Option<&'static mut Running> {
    unsafe { (*addr_of_mut!(RUNNING)).as_mut() }
}

fn flush_tlb() {
    unsafe { arch::load_cr3(kernel().tables.root()) };
}

fn pages(bytes: u64) -> u64 {
    bytes.div_ceil(PAGE)
}

/// Maps one fresh zeroed user page at `virt`.
fn map_zeroed(virt: u64) -> bool {
    let k = kernel();
    let Some(frame) = k.frames.alloc() else { return false };
    unsafe { core::ptr::write_bytes(frame as *mut u8, 0, PAGE as usize) };
    if k.tables.map(&mut Identity, &mut k.frames, virt, frame, USER | WRITABLE).is_err() {
        k.frames.free(frame);
        return false;
    }
    true
}

fn unmap_range(from: u64, to: u64) {
    let k = kernel();
    let mut v = from;
    while v < to {
        if let Some(f) = k.tables.unmap(&mut Identity, v) {
            k.frames.free(f);
        }
        v += PAGE;
    }
}

/// Bump allocation on the heap: `[len][n zeroed bytes]`, 8-aligned.
fn heap_alloc(r: &mut Running, n: u64) -> Option<u64> {
    let size = n.checked_add(8 + 7)? & !7;
    let end = r.heap_next.checked_add(size)?;
    if end > HEAP + HEAP_MAX {
        return None;
    }
    while r.heap_end < end {
        if !map_zeroed(r.heap_end) {
            return None;
        }
        r.heap_end += PAGE;
    }
    let at = r.heap_next;
    r.heap_next = end;
    // SAFETY: just mapped, inside the program's heap.
    unsafe { *(at as *mut u64) = n };
    Some(at)
}

/// Loads `program` from `files` and runs it with `cwd` as its folder. Its
/// output goes to `out`.
pub fn run(program: &Program, cwd: &Path, files: &mut dyn Files, out: &mut dyn Write) -> Outcome {
    let header = program.header;
    let path = program.path.as_str();
    let body_len = header.image_size as u64;
    let image_pages = pages(header.image_size as u64 + header.zero_size as u64).max(1);
    let stack_pages = pages(header.stack_size as u64);
    let stack_bottom = jx::STACK_TOP - stack_pages * PAGE;

    let mut mapped_image = 0;
    let mut mapped_stack = 0;
    let mut ok = true;
    let mut read_failed = false;
    for i in 0..image_pages {
        let virt = jx::BASE + i * PAGE;
        if !map_zeroed(virt) {
            ok = false;
            break;
        }
        mapped_image += 1;
        let from = i * PAGE;
        if from < body_len {
            let n = (body_len - from).min(PAGE) as usize;
            let frame = kernel().tables.translate(&mut Identity, virt).unwrap_or(0);
            // SAFETY: the frame just mapped for this page, identity-mapped.
            let page = unsafe { core::slice::from_raw_parts_mut(frame as *mut u8, n) };
            if files.read(path, jx::HEADER_SIZE as u32 + from as u32, page) != Some(n) {
                read_failed = true;
                ok = false;
                break;
            }
        }
    }
    for j in 0..stack_pages {
        if !ok {
            break;
        }
        if !map_zeroed(stack_bottom + j * PAGE) {
            ok = false;
            break;
        }
        mapped_stack += 1;
    }

    // SAFETY: `out` and `files` outlive the run; RUNNING is cleared before returning.
    let out: *mut (dyn Write + '_) = out;
    let out: *mut (dyn Write + 'static) = unsafe { core::mem::transmute(out) };
    let files: *mut (dyn Files + '_) = files;
    let files: *mut (dyn Files + 'static) = unsafe { core::mem::transmute(files) };
    unsafe {
        *addr_of_mut!(RUNNING) = Some(Running {
            image_end: jx::BASE + image_pages * PAGE,
            stack_bottom,
            heap_next: HEAP,
            heap_end: HEAP,
            args: 0,
            cwd: *cwd,
            out,
            files,
            crash: None,
            out_of_memory: false,
        });
    }
    flush_tlb();

    let outcome = if !ok {
        if read_failed { Outcome::ReadError } else { Outcome::OutOfMemory }
    } else {
        let r = running().expect("just set");
        let args = program.args();
        match heap_alloc(r, args.len() as u64) {
            None => Outcome::OutOfMemory,
            Some(at) => {
                // SAFETY: fresh heap block of args.len() bytes after its length.
                unsafe { core::ptr::copy_nonoverlapping(args.as_ptr(), (at + 8) as *mut u8, args.len()) };
                r.args = at;
                let code = user::enter(jx::BASE + header.entry as u64, jx::STACK_TOP);
                let r = running().expect("still set");
                match (r.crash, r.out_of_memory) {
                    (Some((name, rip, cr2)), _) => Outcome::Crashed { name, rip, cr2 },
                    (None, true) => Outcome::OutOfMemory,
                    (None, false) => Outcome::Exited(code as i64),
                }
            }
        }
    };

    let heap_end = running().map_or(HEAP, |r| r.heap_end);
    unsafe { *addr_of_mut!(RUNNING) = None };
    unmap_range(jx::BASE, jx::BASE + mapped_image * PAGE);
    unmap_range(stack_bottom, stack_bottom + mapped_stack * PAGE);
    unmap_range(HEAP, heap_end);
    flush_tlb();
    outcome
}

/// Called by the exception handler when a program faults: ends the program.
pub fn crashed(name: &'static str, rip: u64, cr2: u64) -> ! {
    if let Some(r) = running() {
        r.crash = Some((name, rip, cr2));
    }
    user::leave(u64::MAX)
}

/// True when `[addr, addr + len)` lies inside the running program's memory.
fn in_program(addr: u64, len: u64) -> bool {
    let Some(r) = running() else { return false };
    let Some(end) = addr.checked_add(len) else { return false };
    (addr >= jx::BASE && end <= r.image_end)
        || (addr >= r.stack_bottom && end <= jx::STACK_TOP)
        || (addr >= HEAP && end <= r.heap_end)
}

/// The bytes of a text or bytes value (`[len][bytes]`) in program memory.
fn user_bytes(addr: u64) -> Option<&'static mut [u8]> {
    if !in_program(addr, 8) {
        return None;
    }
    // SAFETY: checked to lie in program memory.
    let len = unsafe { *(addr as *const u64) };
    if !in_program(addr + 8, len) {
        return None;
    }
    Some(unsafe { core::slice::from_raw_parts_mut((addr + 8) as *mut u8, len as usize) })
}

/// A path given by the program (text), resolved against its folder.
fn user_path(addr: u64) -> Option<Path> {
    let text = core::str::from_utf8(user_bytes(addr)?).ok()?;
    if text.is_empty() {
        return None;
    }
    fs::resolve(&running()?.cwd, text).ok()
}

fn output() -> Option<&'static mut dyn Write> {
    running().map(|r| unsafe { &mut *r.out })
}

fn files() -> Option<&'static mut dyn Files> {
    running().map(|r| unsafe { &mut *r.files })
}

#[no_mangle]
extern "C" fn kiro_syscall(number: u64, a1: u64, a2: u64, a3: u64) -> u64 {
    match number {
        SYS_PRINT => {
            if a2 > MAX_PRINT || !in_program(a1, a2) {
                return FAIL;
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
        SYS_ALLOC => {
            let Some(r) = running() else { return FAIL };
            match heap_alloc(r, a1) {
                Some(at) => at,
                None => {
                    r.out_of_memory = true;
                    user::leave(FAIL)
                }
            }
        }
        SYS_FILE_SIZE => match (user_path(a1), files()) {
            (Some(p), Some(f)) => f.size(p.as_str()).map_or(FAIL, |n| n as u64),
            _ => FAIL,
        },
        SYS_READ_FILE => match (user_path(a1), user_bytes(a2), files()) {
            (Some(p), Some(buf), Some(f)) => f.read(p.as_str(), 0, buf).map_or(FAIL, |n| n as u64),
            _ => FAIL,
        },
        SYS_WRITE_FILE => match (user_path(a1), user_bytes(a2), files()) {
            (Some(p), Some(buf), Some(f)) if a3 <= buf.len() as u64 => {
                if f.write(p.as_str(), &buf[..a3 as usize]) { 0 } else { FAIL }
            }
            _ => FAIL,
        },
        SYS_ARGS => running().map_or(FAIL, |r| r.args),
        _ => FAIL,
    }
}
