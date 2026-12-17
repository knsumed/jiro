//! Linux programs: loading one, its memory and its system calls.
//!
//! The pure parts (ELF, start stack, memory areas, open files, Linux
//! structures) are in `kiro::linux`, tested on the host. A Linux program
//! lives in its own address space like a `.jx` program, with its image at
//! `linux::BASE` and memory that appears when first touched. It calls kiro
//! with `syscall` (`arch::syscall64`); kiro answers with Linux numbers and
//! structures over jiro's files, clock and screen.

mod files;
mod mem;
mod misc;
pub mod tty;

use core::fmt::Write;
use core::ptr::addr_of_mut;

use kiro::fs::Path;
use kiro::jsh::Program;
use kiro::linux::abi::{self, nr};
use kiro::linux::elf::{Image, PROT_READ, PROT_WRITE};
use kiro::linux::fds::Fds;
use kiro::linux::stack::*;
use kiro::linux::vma::{Kind, Vmas};
use kiro::linux::{page_down, page_up, PAGE, STACK_SIZE, STACK_TOP};
use kiro::tasks::Outcome;

use crate::arch::syscall64::Regs;
use crate::process::{self, LoadError, Space};
use crate::{arch, sched, serial};

pub use mem::page_fault;

/// What kiro keeps for one Linux program, in frames of its own.
pub struct Lx {
    pub vmas: Vmas,
    pub fds: Fds,
    pub brk_start: u64,
    pub brk: u64,
    /// Memory pages it holds.
    pub pages: u64,
    pub exe: Path,
    /// System calls already reported as missing (numbers below 512).
    warned: [u64; 8],
}

const LX_PAGES: u64 = (core::mem::size_of::<Lx>() as u64).div_ceil(PAGE);

/// Most bytes one read or write moves (a program asking more gets less).
const IO_MAX: u64 = 1 << 20;

fn result(r: Result<i64, i64>) -> i64 {
    r.unwrap_or_else(|e| e)
}

/// Loads a Linux program in a new address space.
pub fn load(program: &Program, img: &Image, cwd: &Path) -> Result<Space, LoadError> {
    let at = process::frames().alloc_contiguous(LX_PAGES).ok_or(LoadError::OutOfMemory)?;
    let p = at as *mut Lx;
    // SAFETY: fresh identity-mapped frames, big enough for an `Lx`.
    unsafe {
        core::ptr::write_bytes(at as *mut u8, 0, (LX_PAGES * PAGE) as usize);
        addr_of_mut!((*p).vmas).write(Vmas::new());
        addr_of_mut!((*p).fds).write(Fds::new());
        addr_of_mut!((*p).exe).write(program.path);
    }
    let lx = unsafe { &mut *p };
    let Some(root) = process::new_root() else {
        destroy(at);
        return Err(LoadError::OutOfMemory);
    };
    let saved = arch::cr3();
    unsafe { arch::load_cr3(root) };
    let filled = fill(lx, root, program, img, cwd);
    unsafe { arch::load_cr3(saved) };
    match filled {
        Ok(rsp) => Ok(process::linux_space(root, img.entry, rsp, at, cwd)),
        Err(e) => {
            process::destroy(&process::linux_space(root, 0, 0, at, cwd));
            Err(e)
        }
    }
}

/// Gives back what `load` took for the program's state.
pub fn destroy(at: u64) {
    process::frames().free_contiguous(at, LX_PAGES);
}

fn fill(lx: &mut Lx, root: u64, program: &Program, img: &Image, cwd: &Path) -> Result<u64, LoadError> {
    let path = program.path.as_str();
    let oom = |_| LoadError::OutOfMemory;
    let (mut prev_end, mut prev_prot) = (0, 0);
    for l in img.loads() {
        let start = page_down(l.vaddr);
        let end = page_up(l.vaddr + l.memsz).ok_or(LoadError::ReadError)?;
        let mut page = start;
        while page < end {
            if !mem::mapped(root, page) {
                mem::map_page(lx, root, page, mem::flags(PROT_READ | PROT_WRITE)).map_err(oom)?;
            }
            let lo = page.max(l.vaddr);
            let hi = (page + PAGE).min(l.vaddr + l.filesz);
            if lo < hi {
                let off = u32::try_from(l.offset + (lo - l.vaddr)).map_err(|_| LoadError::ReadError)?;
                // SAFETY: the page is mapped (writable) in the loaded space.
                let dest = unsafe { core::slice::from_raw_parts_mut(lo as *mut u8, (hi - lo) as usize) };
                if process::files().read(path, off, dest) != Some(dest.len()) {
                    return Err(LoadError::ReadError);
                }
            }
            page += PAGE;
        }
        // A page two loads share gets both rights.
        let mut from = start;
        if from < prev_end {
            lx.vmas.protect(from, PAGE, prev_prot | l.prot).map_err(|_| LoadError::ReadError)?;
            from = prev_end;
        }
        if from < end {
            lx.vmas.add(from, end - from, l.prot, Kind::Image).map_err(|_| LoadError::ReadError)?;
        }
        (prev_end, prev_prot) = (end, l.prot);
    }
    for v in lx.vmas.all() {
        let mut page = v.start;
        while page < v.end {
            mem::set_flags(root, page, mem::flags(v.prot));
            page += PAGE;
        }
    }
    lx.brk_start = page_up(img.end).ok_or(LoadError::ReadError)?;
    lx.brk = lx.brk_start;

    // The stack: its top pages now, for the start stack; the rest when used.
    let bottom = STACK_TOP - STACK_SIZE;
    lx.vmas.add(bottom, STACK_SIZE, PROT_READ | PROT_WRITE, Kind::Stack).map_err(|_| LoadError::OutOfMemory)?;
    const START: u64 = 4 * PAGE;
    let mut page = STACK_TOP - START;
    while page < STACK_TOP {
        mem::map_page(lx, root, page, mem::flags(PROT_READ | PROT_WRITE)).map_err(oom)?;
        page += PAGE;
    }
    // SAFETY: just mapped, writable, in the loaded space.
    let out = unsafe { core::slice::from_raw_parts_mut((STACK_TOP - START) as *mut u8, START as usize) };

    let mut args: [&[u8]; 64] = [b""; 64];
    args[0] = program.name().as_bytes();
    let mut argc = 1;
    for a in program.args().split(' ').filter(|a| !a.is_empty()) {
        if argc == args.len() {
            break;
        }
        args[argc] = a.as_bytes();
        argc += 1;
    }
    let mut pwd = [0u8; 4 + kiro::fs::MAX_PATH];
    pwd[..4].copy_from_slice(b"PWD=");
    let cwd = cwd.as_str().as_bytes();
    pwd[4..4 + cwd.len()].copy_from_slice(cwd);
    let env: [&[u8]; 6] = [
        b"HOME=/jiro/home",
        b"PATH=/jiro/system/programs",
        b"TERM=linux",
        b"USER=jiro",
        b"LANG=C.UTF-8",
        &pwd[..4 + cwd.len()],
    ];
    let hwcap = core::arch::x86_64::__cpuid(1).edx as u64;
    let uid = abi::UID as u64;
    let aux = [
        (AT_PHDR, img.phdr),
        (AT_PHENT, 56),
        (AT_PHNUM, img.phnum),
        (AT_PAGESZ, PAGE),
        (AT_BASE, 0),
        (AT_FLAGS, 0),
        (AT_ENTRY, img.entry),
        (AT_UID, uid),
        (AT_EUID, uid),
        (AT_GID, uid),
        (AT_EGID, uid),
        (AT_SECURE, 0),
        (AT_HWCAP, hwcap),
        (AT_CLKTCK, 100),
    ];
    let mut random = [0u8; 16];
    crate::rng::bytes(&mut random);
    build(STACK_TOP, &args[..argc], &env, &aux, &random, out).ok_or(LoadError::OutOfMemory)
}

/// The running Linux program and its state.
fn current() -> Option<(&'static mut Space, &'static mut Lx)> {
    let s = sched::current_space()?;
    if s.linux == 0 {
        return None;
    }
    // SAFETY: set by `load`, freed only when the program ends.
    let lx = unsafe { &mut *(s.linux as *mut Lx) };
    Some((s, lx))
}

#[no_mangle]
extern "C" fn kiro_linux_syscall(r: &mut Regs) {
    let Some((s, lx)) = current() else {
        sched::crashed("Linux system call from a jiro program", r.rip, 0);
    };
    let a = [r.rdi, r.rsi, r.rdx, r.r10, r.r8, r.r9];
    r.rax = call(s, lx, r.rax, a) as u64;
}

fn call(s: &mut Space, lx: &mut Lx, n: u64, a: [u64; 6]) -> i64 {
    let root = s.root;
    match n {
        nr::READ => result(files::read(s, lx, a[0] as i64, a[1], a[2], None)),
        nr::WRITE => result(files::write(lx, root, a[0] as i64, a[1], a[2], None)),
        nr::PREAD64 => result(files::read(s, lx, a[0] as i64, a[1], a[2], Some(a[3]))),
        nr::PWRITE64 => result(files::write(lx, root, a[0] as i64, a[1], a[2], Some(a[3]))),
        nr::READV => result(files::vector(s, lx, a[0] as i64, a[1], a[2], false)),
        nr::WRITEV => result(files::vector(s, lx, a[0] as i64, a[1], a[2], true)),
        nr::OPEN => result(files::open(s, lx, abi::AT_FDCWD, a[0], a[1] as u32)),
        nr::OPENAT => result(files::open(s, lx, a[0] as i32 as i64, a[1], a[2] as u32)),
        nr::CLOSE => if lx.fds.close(a[0] as i64) { 0 } else { -abi::EBADF },
        nr::STAT | nr::LSTAT => result(files::stat(s, lx, abi::AT_FDCWD, a[0], a[1], 0, false)),
        nr::FSTAT => result(files::stat(s, lx, a[0] as i32 as i64, 0, a[1], abi::AT_EMPTY_PATH, false)),
        nr::NEWFSTATAT => result(files::stat(s, lx, a[0] as i32 as i64, a[1], a[2], a[3], false)),
        nr::STATX => result(files::stat(s, lx, a[0] as i32 as i64, a[1], a[4], a[2], true)),
        nr::LSEEK => result(files::lseek(lx, a[0] as i64, a[1] as i64, a[2])),
        nr::ACCESS => result(files::access(s, lx, abi::AT_FDCWD, a[0], a[1])),
        nr::FACCESSAT | nr::FACCESSAT2 => result(files::access(s, lx, a[0] as i32 as i64, a[1], a[2])),
        nr::GETDENTS64 => result(files::getdents(lx, root, a[0] as i64, a[1], a[2])),
        nr::GETCWD => result(files::getcwd(s, lx, a[0], a[1])),
        nr::CHDIR => result(files::chdir(s, lx, a[0])),
        nr::FCHDIR => result(files::fchdir(s, lx, a[0] as i64)),
        nr::MKDIR => result(files::mkdir(s, lx, abi::AT_FDCWD, a[0])),
        nr::MKDIRAT => result(files::mkdir(s, lx, a[0] as i32 as i64, a[1])),
        nr::UNLINK => result(files::unlink(s, lx, abi::AT_FDCWD, a[0], 0)),
        nr::RMDIR => result(files::unlink(s, lx, abi::AT_FDCWD, a[0], abi::AT_REMOVEDIR)),
        nr::UNLINKAT => result(files::unlink(s, lx, a[0] as i32 as i64, a[1], a[2])),
        nr::RENAME => result(files::rename(s, lx, abi::AT_FDCWD, a[0], abi::AT_FDCWD, a[1])),
        nr::RENAMEAT | nr::RENAMEAT2 => result(files::rename(s, lx, a[0] as i32 as i64, a[1], a[2] as i32 as i64, a[3])),
        nr::READLINK => result(files::readlink(s, lx, abi::AT_FDCWD, a[0], a[1], a[2])),
        nr::READLINKAT => result(files::readlink(s, lx, a[0] as i32 as i64, a[1], a[2], a[3])),
        nr::TRUNCATE => result(files::truncate_path(s, lx, a[0], a[1])),
        nr::FTRUNCATE => result(files::ftruncate(lx, a[0] as i64, a[1])),
        nr::FSYNC | nr::FDATASYNC => if lx.fds.get(a[0] as i64).is_some() { 0 } else { -abi::EBADF },
        nr::CHMOD | nr::FCHMOD | nr::FCHMODAT => 0,
        nr::DUP => lx.fds.dup(a[0] as i64, None, false).ok_or(if lx.fds.get(a[0] as i64).is_some() { -abi::EMFILE } else { -abi::EBADF }).unwrap_or_else(|e| e),
        nr::DUP2 => result(files::dup2(lx, a[0] as i64, a[1] as i64, 0, true)),
        nr::DUP3 => result(files::dup2(lx, a[0] as i64, a[1] as i64, a[2], false)),
        nr::FCNTL => result(files::fcntl(lx, a[0] as i64, a[1], a[2])),
        nr::IOCTL => result(files::ioctl(lx, root, a[0] as i64, a[1], a[2])),
        nr::POLL => result(files::poll(lx, root, a[0], a[1])),
        nr::UMASK => 0o022,

        nr::BRK => mem::brk(lx, root, a[0]) as i64,
        nr::MMAP => result(mem::mmap(lx, root, a)),
        nr::MUNMAP => result(mem::munmap(lx, root, a[0], a[1])),
        nr::MPROTECT => result(mem::mprotect(lx, root, a[0], a[1], a[2])),
        nr::MADVISE => 0,
        nr::MREMAP => -abi::ENOMEM,

        nr::EXIT | nr::EXIT_GROUP => sched::end_current(Outcome::Exited((a[0] & 0xff) as i64)),
        _ => misc::call(s, lx, n, a).unwrap_or_else(|| missing(lx, n)),
    }
}

/// A system call kiro does not have yet: `-ENOSYS`, and a line on the
/// serial port the first time (it tells what jifox still needs).
fn missing(lx: &mut Lx, n: u64) -> i64 {
    let (w, bit) = ((n / 64) as usize, n % 64);
    if w < lx.warned.len() && lx.warned[w] & (1 << bit) == 0 {
        lx.warned[w] |= 1 << bit;
        let _ = writeln!(Serial, "linux: system call {} not supported", n);
    }
    -abi::ENOSYS
}

/// Notes for whoever watches the serial line (the boot tests).
struct Serial;

impl Write for Serial {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        serial::write_str(s);
        Ok(())
    }
}
