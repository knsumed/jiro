//! Linux programs: loading one, its memory and its system calls.
//!
//! The pure parts (ELF, start stack, memory areas, open files, Linux
//! structures) are in `jinxed::linux`, tested on the host. A Linux program
//! lives in its own address space like a `.jx` program, with its image at
//! `linux::BASE` and memory that appears when first touched. It calls jinxed
//! with `syscall` (`arch::syscall64`); jinxed answers with Linux numbers and
//! structures over arcane's files, clock and screen.

mod attrs;
pub mod bus;
mod compat;
mod copy;
pub mod drm;
mod epoll;
mod event;
mod fifo;
pub mod files;
pub mod inet;
pub mod io;
pub mod jobs;
mod locks;
mod mapped;
pub mod mem;
pub mod memfd;
pub mod misc;
mod mq;
mod netconf;
pub mod notify;
pub mod opens;
pub mod pad;
mod pipe;
mod proc;
pub mod procfs;
mod ptrace;
mod seccomp;
mod shm;
pub mod shared;
pub mod pty;
pub mod signal;
pub mod snd;
pub mod sock;
mod sysv;
mod timers;
pub mod video;
pub mod tty;

use core::fmt::Write;
use core::ptr::addr_of_mut;

use jinxed::fs::Path;
use jinxed::jsh::Program;
use jinxed::linux::abi::{self, nr};
use jinxed::linux::elf::{self, Image, PROT_EXEC, PROT_READ, PROT_WRITE};
use jinxed::linux::fds::Fds;
use jinxed::linux::locale;
use jinxed::linux::stack::*;
use jinxed::linux::view::View;
use jinxed::linux::vma::{Kind, Vmas};
use jinxed::settings::draw::Buf;
use jinxed::linux::{page_down, page_up, Layout, ADDR_NO_RANDOMIZE, INTERP32_BASE, INTERP32_END, INTERP_BASE, MMAP32_BASE, MMAP32_END, MMAP_BASE, PAGE, READ_IMPLIES_EXEC, SCRATCH32, SCRATCH32_END, STACK32_TOP, STACK_SIZE, STACK_TOP, USER_LOW};
use jinxed::tasks::MAX_TASKS;

/// The machine slept for `ms`: the programs' timers that count that ring
/// sooner.
pub fn slept(ms: u64) {
    event::slept(ms);
    timers::slept(ms);
}

use crate::arch::syscall64::Regs;
use crate::process::{self, LoadError, Space};
use crate::{arch, sched, serial};

pub use mem::page_fault;

/// What jinxed keeps for one Linux program (shared by its threads), in
/// frames of its own.
pub struct Lx {
    pub vmas: Vmas,
    pub fds: Fds,
    pub brk_start: u64,
    pub brk: u64,
    /// Memory pages it holds, and the most it ever did.
    pub pages: u64,
    /// Pages of memfds in its tables: not its own, but each takes time.
    pub shown: u64,
    pub peak: u64,
    pub exe: Path,
    /// What it sees as `/`; None: arcane's Linux tree, and `/arcane`.
    pub view: Option<&'static View>,
    /// Its folder (each thread's `Space` has a copy).
    pub cwd: Path,
    /// Tasks using it: its threads.
    pub users: u32,
    /// The slots its threads are in, or were: `sched::each_thread` looks at no
    /// others.
    slots: [u64; MAX_TASKS / 64],
    /// The task id of its main thread: its Linux process id.
    pub leader: u32,
    /// The jsh task it belongs to (its own processes share the memory cap).
    pub group: u32,
    /// Its session's terminal (`pty`: its number and generation; none:
    /// generation 0).
    pub tty: (u8, u16),
    /// System calls already reported as missing (numbers below 512).
    warned: [u64; 8],
    /// What it asked for each signal (`rt_sigaction`), shared by its threads.
    pub actions: [jinxed::linux::signal::Action; jinxed::linux::signal::NSIG as usize],
    /// Signals sent to the whole program, waiting for one of its threads.
    pub pending: jinxed::linux::pending::Pending,
    /// SIGSTOP (or another stop signal) holds it until SIGCONT.
    pub stopped: bool,
    /// When its three timers (`setitimer`; `alarm` is the first) ring, in ms
    /// (0: off), and again every so many ms after (0: once): the first by
    /// jinxed's clock, the others by the time it used the processor.
    pub itimers: [(u64, u64); 3],
    /// An i386 program: its memory stays below 4 GiB, it calls jinxed with
    /// `int 0x80` (`compat`).
    pub compat: bool,
    /// `ADDR_NO_RANDOMIZE` and `READ_IMPLIES_EXEC` (`personality`), as it has
    /// them; what it starts has the first too.
    pub persona: u32,
    /// Its loader, if it has one.
    loader: Path,
    /// Where each load of its image starts, and in the file; then the same
    /// for its loader (0: none).
    loads: [(u64, u64); 2 * elf::MAX_LOADS],
    /// Where the texts of its arguments and its environment are, one after
    /// another, each ended by a 0.
    args: (u64, u64),
    env: (u64, u64),
    /// Where its auxiliary vector is (`/proc/PID/auxv`: gdb places a program
    /// by it).
    aux: (u64, u64),
    /// Kept for who reads it back: jinxed ends the program that asks for the
    /// memory that is not there.
    oom_score_adj: i16,
}

const LX_PAGES: u64 = (core::mem::size_of::<Lx>() as u64).div_ceil(PAGE);

/// Where each `Lx` lives (0: not taken from memory yet), and whether a
/// program uses it. There is at most one per task. Up to `KEEP` unused
/// ones are kept, so starting programs rarely needs that much memory in a
/// row; the others go back (a program that forked 255 times once would
/// otherwise hold ~27 MiB for good).
const KEEP: usize = 8;

static mut POOL: [(u64, bool); MAX_TASKS] = [(0, false); MAX_TASKS];

fn pool() -> &'static mut [(u64, bool); MAX_TASKS] {
    unsafe { &mut *addr_of_mut!(POOL) }
}

/// A fresh `Lx`, used once.
fn new_lx(exe: &Path, cwd: &Path) -> Option<u64> {
    let e = pool().iter_mut().find(|e| !e.1)?;
    if e.0 == 0 {
        e.0 = process::frames().alloc_contiguous(LX_PAGES)?;
    }
    e.1 = true;
    let at = e.0;
    let p = at as *mut Lx;
    // SAFETY: frames of its own, identity-mapped, big enough for an `Lx`.
    unsafe {
        core::ptr::write_bytes(at as *mut u8, 0, (LX_PAGES * PAGE) as usize);
        // Made in place: on the kernel stack they would not fit.
        Vmas::make(addr_of_mut!((*p).vmas));
        Fds::make(addr_of_mut!((*p).fds));
        addr_of_mut!((*p).exe).write(*exe);
        addr_of_mut!((*p).cwd).write(*cwd);
        (*p).users = 1;
    }
    Some(at)
}

/// Every Linux program's state.
fn all() -> impl Iterator<Item = &'static Lx> {
    // SAFETY: entries in use hold an initialized `Lx`.
    pool().iter().filter(|e| e.1).map(|e| unsafe { &*(e.0 as *const Lx) })
}

/// Every Linux program's state, with where it is.
fn all_mut() -> impl Iterator<Item = (u64, &'static mut Lx)> {
    // SAFETY: as `all`; jinxed runs one task at a time.
    pool().iter().filter(|e| e.1).map(|e| (e.0, unsafe { &mut *(e.0 as *mut Lx) }))
}

/// Memory pages held by the Linux programs of `group` (forks of one
/// another), or by `lx` alone before it knows its group.
pub fn group_pages(lx: &Lx) -> u64 {
    if lx.group == 0 {
        return lx.pages;
    }
    all().filter(|o| o.group == lx.group).map(|o| o.pages).sum()
}

/// The task in `slot` uses the program state at `at` from now on.
pub fn moves_in(at: u64, slot: usize) {
    if at != 0 {
        signal::lx_at(at).slots[slot / 64] |= 1 << (slot % 64);
    }
}

/// The slots the tasks that use the program state at `at` can be in.
pub fn slots(at: u64) -> impl Iterator<Item = usize> {
    // (A copy: it may end meanwhile.)
    let all = if at == 0 { [0; MAX_TASKS / 64] } else { signal::lx_at(at).slots };
    all.into_iter().enumerate().flat_map(|(i, bits)| {
        core::iter::successors(Some(bits), |b| Some(b & b.wrapping_sub(1))).take_while(|&b| b != 0).map(move |b| 64 * i + b.trailing_zeros() as usize)
    })
}

/// A task using the program state at `at` ended: true if it was the last.
pub fn release(at: u64) -> bool {
    // SAFETY: a live entry of the pool.
    let lx = unsafe { &mut *(at as *mut Lx) };
    lx.users = lx.users.saturating_sub(1);
    lx.users == 0
}

/// The Linux thread in `slot` ends, `last`: with its process; its memory (page
/// tables `root`) is still there.
pub fn ending(slot: usize, root: u64, last: bool, outcome: jinxed::tasks::Outcome) {
    if last {
        proc::give_back(slot, root);
    }
    ptrace::ending(slot, outcome);
    proc::leave_locks(slot, root);
    if last {
        sysv::ending(sched::id_of(slot));
    }
}

/// The task in `slot` ended or was stopped: it waits for nothing anymore.
pub fn ended(slot: usize) {
    proc::ended(slot);
    signal::ended(slot);
    io::unwatch(slot);
    locks::unwatch(slot);
    sysv::ended(slot);
}

/// Most bytes one read or write moves (a program asking more gets less).
const IO_MAX: u64 = 1 << 20;

fn result(r: Result<i64, i64>) -> i64 {
    r.unwrap_or_else(|e| e)
}

/// Where glibc looks for its locales: a folder each, or all in one file.
const LOCALES: &str = "/arcane/linux/usr/lib/locale/";
const ARCHIVE: &str = "/arcane/linux/usr/lib/locale/locale-archive";

/// Loads a Linux program in a new address space, with the arguments jsh
/// gave it.
pub fn load(program: &Program, img: &Image, cwd: &Path) -> Result<Space, LoadError> {
    let mut args: [&[u8]; jinxed::jsh::MAX_ARGS / 2 + 2] = [b""; jinxed::jsh::MAX_ARGS / 2 + 2];
    args[0] = program.name().as_bytes();
    let mut argc = 1;
    for a in program.args().split(' ').filter(|a| !a.is_empty()) {
        if argc == args.len() {
            break;
        }
        args[argc] = a.as_bytes();
        argc += 1;
    }
    let mut pwd = [0u8; 4 + jinxed::fs::MAX_PATH];
    pwd[..4].copy_from_slice(b"PWD=");
    let c = cwd.as_str().as_bytes();
    pwd[4..4 + c.len()].copy_from_slice(c);
    // The user's language: musl takes any name, glibc only a locale it has
    // (without one it would leave UTF-8). The short name still serves GLib,
    // KDE and others that read it themselves.
    let locale = lang::LANGUAGES[lang::current()].2;
    let (mut full, mut short, mut folder) = (Buf::<16>::new(), Buf::<16>::new(), Buf::<48>::new());
    let _ = write!(folder, "{}{}.utf8", LOCALES, locale);
    let english = lang::current() == 0;
    let known = !english
        && (uses_musl(program.path.as_str(), img)
            || process::files().info(folder.as_str()).is_ok()
            || locale::in_archive(&folder.as_str()[LOCALES.len()..], |at, b| process::files().read(ARCHIVE, at, b)));
    let _ = write!(full, "LANG={}.UTF-8", if known { locale } else { "C" });
    let _ = write!(short, "LANGUAGE={}", &locale[..2]);
    let env: [&[u8]; 10] = [
        b"HOME=/arcane/home",
        b"PATH=/usr/bin:/bin:/arcane/system/programs",
        b"TERM=xterm-256color",
        b"USER=arcane",
        full.as_str().as_bytes(),
        &pwd[..4 + c.len()],
        // Where the Wayland compositor answers.
        crate::compositor::RUNTIME_DIR_ENV,
        b"WAYLAND_DISPLAY=wayland-0",
        // And the desktop's message bus.
        bus::SESSION_ENV,
        short.as_str().as_bytes(),
    ];
    load_args(&program.path, img, cwd, &args[..argc], &env[..if english { 9 } else { 10 }], None, 0)
}

/// The views in use: each is a program's (and its children's) that no
/// other program's `Lx` names once they ended.
static mut VIEWS: [View; 16] = [const { View::EMPTY }; 16];

/// Loads a Linux program kept apart, as `text` says (`View::read`; then
/// `env NAME=VALUE`, `run PATH` and `arg TEXT` lines).
pub fn load_apart(text: &str) -> Result<Space, LoadError> {
    let text = proc::keep(text).ok_or(LoadError::OutOfMemory)?;
    let slot = (0..16).find(|&i| {
        // SAFETY: jinxed runs one task at a time.
        let at = unsafe { addr_of_mut!(VIEWS[i]) } as *const View;
        !all().any(|l| l.view.is_some_and(|v| core::ptr::eq(v, at)))
    });
    // SAFETY: no program names it any more, and jinxed runs one task at a time.
    let view = unsafe {
        let at = &mut *addr_of_mut!(VIEWS[slot.ok_or(LoadError::OutOfMemory)?]);
        at.read(text).ok_or(LoadError::ReadError)?;
        if at.bus != 0 {
            // Who answers for the desktop may see the screen.
            if !sched::ours() {
                return Err(LoadError::ReadError);
            }
            at.bus = sched::current_id();
        }
        let at = &*at;
        // Zen runs: both are in the same view, on the same bus, where the
        // first can be told what to open. Others may not hand over: the end
        // of one start would then be the end of all.
        let zen = jfs::name(at.root()) == jinxed::launchers::BROWSER;
        let running = all().filter(|_| zen).filter_map(|l| l.view).find(|v| v.bus != 0 && sched::slot_of(v.bus).is_some() && v.takes(at));
        if let Some(v) = running {
            crate::ui::joined(v.bus);
        }
        running.unwrap_or(at)
    };
    let mut args: [&[u8]; 256] = [b""; 256];
    let mut env: [&[u8]; 256] = [b""; 256];
    let (mut argc, mut envc) = (1, 0);
    for (what, value) in text.lines().filter_map(|l| l.split_once('\t')) {
        let (list, n) = match what {
            "run" => {
                args[0] = value.as_bytes();
                continue;
            }
            // It could not read one of Windows' own (`media::closed`).
            "arg" if crate::media::windows(value) => return Err(LoadError::ReadError),
            "arg" => (&mut args, &mut argc),
            "env" => (&mut env, &mut envc),
            _ => continue,
        };
        *list.get_mut(*n).ok_or(LoadError::OutOfMemory)? = value.as_bytes();
        *n += 1;
    }
    let cwd = view.arcane(&Path::root()).map_err(|_| LoadError::ReadError)?;
    let name = args[0];
    let mut script = proc::Script::NONE;
    let (path, img) = proc::program(Some(view), &cwd, name, &mut script).map_err(|_| LoadError::ReadError)?;
    let argc = script.args(name, &mut args, argc).map_err(|_| LoadError::OutOfMemory)?;
    load_args(&path, &img, &cwd, &args[..argc], &env[..envc], Some(view), 0)
}

/// Shows `path` too to what the running program runs apart, and answers for.
pub fn show(path: &Path) -> bool {
    let me = sched::current_id();
    let Some(v) = all().find_map(|l| l.view.filter(|v| v.bus == me)) else { return false };
    let folder = process::files().info(path.as_str()).is_ok_and(|i| i.kind == jfs::Kind::Folder);
    // It could not open one of those: said now.
    !crate::media::windows(path.as_str()) && v.show(path, folder)
}

/// Is anything left of what task `id` runs apart?
pub fn answers(id: u32) -> bool {
    all().any(|l| l.view.is_some_and(|v| v.bus == id))
}

/// Does something kept apart use `folder`, or a thing in it?
pub fn in_use(folder: &str) -> bool {
    all().any(|l| l.view.is_some_and(|v| v.uses(folder)))
}

/// The arcane program that answers for the desktop to the program in `slot`,
/// if that one is kept apart; else 0.
pub fn answered_by(slot: usize) -> u32 {
    let at = sched::linux_of(slot);
    if at == 0 { 0 } else { signal::lx_at(at).view.map_or(0, |v| v.bus) }
}

/// The name of the folder that the program in `slot` sees as `/`, if it is
/// kept apart: the application's.
pub fn app_in(slot: usize) -> Option<&'static str> {
    let at = sched::linux_of(slot);
    if at == 0 { None } else { signal::lx_at(at).view.map(|v| jfs::name(v.root())) }
}

/// Loads the program at `path` (its headers in `img`) in a new address
/// space, with `args` and `env` on its stack. `persona`: of who starts it.
pub fn load_args(path: &Path, img: &Image, cwd: &Path, args: &[&[u8]], env: &[&[u8]], view: Option<&'static View>, persona: u32) -> Result<Space, LoadError> {
    let at = new_lx(path, cwd).ok_or(LoadError::OutOfMemory)?;
    // SAFETY: just made.
    let lx = unsafe { &mut *(at as *mut Lx) };
    lx.view = view;
    lx.persona = persona & ADDR_NO_RANDOMIZE | if img.exec_all { READ_IMPLIES_EXEC } else { 0 };
    let Some(root) = process::new_root() else {
        destroy(at);
        return Err(LoadError::OutOfMemory);
    };
    let saved = arch::cr3();
    unsafe { arch::load_cr3(root) };
    let filled = arch::with_user(|| fill(lx, root, path, img, cwd, args, env));
    unsafe { arch::load_cr3(saved) };
    match filled {
        Ok((entry, rsp)) => Ok(process::linux_space(root, entry, rsp, at, cwd, img.bits32)),
        Err(e) => {
            process::destroy(&process::linux_space(root, 0, 0, at, cwd, img.bits32));
            Err(e)
        }
    }
}

/// Gives back what `new_lx` took for the program's state (and the pipes,
/// sockets and memfds only it held).
pub fn destroy(at: u64) {
    let view = signal::lx_at(at).view;
    let kept = pool().iter().filter(|e| e.0 != 0 && !e.1).count();
    if let Some(e) = pool().iter_mut().find(|e| e.0 == at) {
        e.1 = false;
        if kept >= KEEP {
            process::frames().free_contiguous(e.0, LX_PAGES);
            e.0 = 0;
        }
    }
    if let Some(v) = view.filter(|v| !all().any(|l| l.view.is_some_and(|o| core::ptr::eq(o, *v)))) {
        shm::forget(v);
        sysv::forget(v);
        mq::forget(v);
    }
    io::collect();
}

/// Maps the loads of `img` (from the file at `path`; `lib`: the loader)
/// and records them.
fn map_image(lx: &mut Lx, root: u64, path: &str, img: &Image, lib: bool) -> Result<(), LoadError> {
    let oom = |_| LoadError::OutOfMemory;
    let mut prev_end = 0;
    for (i, l) in img.loads().iter().enumerate() {
        let start = page_down(l.vaddr);
        lx.loads[i + if lib { elf::MAX_LOADS } else { 0 }] = (start, l.offset.saturating_sub(l.vaddr - start));
        let end = page_up(l.vaddr + l.memsz).ok_or(LoadError::ReadError)?;
        // Where only zeros follow: they appear when touched.
        let full = page_up(l.vaddr + l.filesz).map_or(end, |f| f.min(end));
        let mut page = start;
        while page < full {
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
        // A page two loads share gets the second's rights, as on Linux:
        // both could make it written and run.
        let prot = mem::with_exec(lx, l.prot);
        let mut from = start;
        if from < prev_end {
            lx.vmas.protect(from, PAGE, prot).map_err(|_| LoadError::ReadError)?;
            from = prev_end;
        }
        for (from, to, kind) in [(from, full, Kind::Image), (from.max(full), end, Kind::Anon)] {
            if from < to {
                lx.vmas.add(from, to - from, prot, kind).map_err(|_| LoadError::ReadError)?;
            }
        }
        prev_end = end;
    }
    Ok(())
}

/// The name of the loader a dynamically linked program asks for.
fn loader_name<'n>(path: &str, img: &Image, name: &'n mut [u8; elf::INTERP_MAX as usize]) -> Option<&'n [u8]> {
    let (off, len) = img.interp?;
    let name = &mut name[..len as usize];
    if process::files().read(path, off as u32, name) != Some(name.len()) {
        return None;
    }
    name.split(|&b| b == 0).next()
}

fn uses_musl(path: &str, img: &Image) -> bool {
    loader_name(path, img, &mut [0; elf::INTERP_MAX as usize]).is_some_and(|n| n.starts_with(b"/lib/ld-musl"))
}

/// The loader a dynamically linked program names, read and checked.
pub fn loader(path: &str, img: &Image, cwd: &Path, view: Option<&View>) -> Option<(Path, Image)> {
    let mut name = [0u8; elf::INTERP_MAX as usize];
    let name = loader_name(path, img, &mut name)?;
    let abi::Target::Arcane(p) = files::linux_path(view, cwd, name, true).ok()? else { return None };
    if jinxed::fs::is_private(p.as_str()) {
        return None;
    }
    let size = process::files().size(p.as_str())?;
    let mut head = [0u8; 1024];
    let n = process::files().read(p.as_str(), 0, &mut head)?;
    let base = if img.bits32 { INTERP32_BASE } else { INTERP_BASE };
    let lib = elf::parse_at(&head[..n], size as u64, base).ok()?;
    // The same kind as the program, one that can be moved, and (i386) below
    // its stack.
    let fits = lib.moves && lib.bits32 == img.bits32 && (!img.bits32 || lib.end <= INTERP32_END);
    (lib.interp.is_none() && fits).then_some((p, lib))
}

/// Fills the space: image, loader, stack. Returns where the program
/// starts and its stack pointer.
fn fill(lx: &mut Lx, root: u64, path: &Path, img: &Image, cwd: &Path, args: &[&[u8]], env: &[&[u8]]) -> Result<(u64, u64), LoadError> {
    lx.compat = img.bits32;
    let mut random = [0u8; 40];
    crate::rng::bytes(&mut random);
    let far = if lx.persona & ADDR_NO_RANDOMIZE != 0 { Layout::default() } else { Layout::new(random[16..].try_into().unwrap(), lx.compat) };
    let img = &if img.moves { img.moved(far.image) } else { *img };
    // An i386 program's memory: all below 4 GiB.
    let (stack_top, word) = if lx.compat {
        lx.vmas.set_window(MMAP32_BASE, MMAP32_END);
        lx.vmas.look_from(MMAP32_BASE + far.mmap);
        lx.vmas.add(SCRATCH32, SCRATCH32_END - SCRATCH32, PROT_READ | PROT_WRITE, Kind::Anon).map_err(|_| LoadError::OutOfMemory)?;
        (STACK32_TOP - far.stack, 4)
    } else {
        lx.vmas.look_from(MMAP_BASE + far.mmap);
        (STACK_TOP - far.stack, 8)
    };
    map_image(lx, root, path.as_str(), img, false)?;
    let (entry, base) = if img.interp.is_some() {
        let (lp, lib) = loader(path.as_str(), img, cwd, lx.view).ok_or(LoadError::ReadError)?;
        let lib = lib.moved(far.interp);
        map_image(lx, root, lp.as_str(), &lib, true)?;
        lx.loader = lp;
        (lib.entry, far.interp + if lx.compat { INTERP32_BASE } else { INTERP_BASE })
    } else {
        (img.entry, 0)
    };
    for v in lx.vmas.all() {
        let mut page = v.start;
        while page < v.end {
            mem::set_flags(root, page, mem::flags(v.prot));
            page += PAGE;
        }
    }
    // `brk` has little room in the window: programs there have it above.
    lx.brk_start = page_up(img.end).ok_or(LoadError::ReadError)?.max(USER_LOW) + if lx.compat { 0 } else { far.brk };
    lx.brk = lx.brk_start;

    // The stack: its top pages now, for the start stack; the rest when used.
    let oom = |_| LoadError::OutOfMemory;
    let bottom = stack_top - STACK_SIZE;
    let prot = mem::with_exec(lx, PROT_READ | PROT_WRITE | if img.exec_stack { PROT_EXEC } else { 0 });
    lx.vmas.add(bottom, STACK_SIZE, prot, Kind::Stack).map_err(|_| LoadError::OutOfMemory)?;
    let start = page_up(jinxed::linux::stack::size(args, env) + far.start).filter(|s| *s <= STACK_SIZE / 4).ok_or(LoadError::OutOfMemory)?.max(16 * PAGE);
    let mut page = stack_top - start;
    while page < stack_top {
        mem::map_page(lx, root, page, mem::flags(prot)).map_err(oom)?;
        page += PAGE;
    }
    // SAFETY: just mapped, writable, in the loaded space.
    let out = unsafe { core::slice::from_raw_parts_mut((stack_top - start) as *mut u8, start as usize) };
    let hwcap = core::arch::x86_64::__cpuid(1).edx as u64;
    let uid = abi::UID as u64;
    let aux = [
        (AT_PHDR, img.phdr),
        (AT_PHENT, if lx.compat { 32 } else { 56 }),
        (AT_PHNUM, img.phnum),
        (AT_PAGESZ, PAGE),
        (AT_BASE, base),
        (AT_FLAGS, 0),
        (AT_ENTRY, img.entry),
        (AT_UID, uid),
        (AT_EUID, uid),
        (AT_GID, uid),
        (AT_EGID, uid),
        (AT_SECURE, 0),
        (AT_HWCAP, hwcap),
        (AT_CLKTCK, 100),
        // Of its features, only that FS and GS can be set without a call: not here.
        (AT_HWCAP2, 0),
        (AT_MINSIGSTKSZ, jinxed::linux::signal::frame_max(jinxed::xstate::frame_size(arch::fpu::size()) as u64)),
    ];
    let used = start as usize - far.start as usize;
    let rsp = build_sized(stack_top - far.start, args, env, &aux, random[..16].try_into().unwrap(), &mut out[..used], word).ok_or(LoadError::OutOfMemory)?;
    // The first word is how many arguments there are, the next where the
    // first one is.
    if !args.is_empty() {
        let at = (rsp + word - (stack_top - start)) as usize;
        let mut first = [0u8; 8];
        first[..word as usize].copy_from_slice(&out[at..at + word as usize]);
        let first = u64::from_le_bytes(first);
        let len = |list: &[&[u8]]| list.iter().map(|s| s.len() as u64 + 1).sum::<u64>();
        lx.args = (first, first + len(args));
        lx.env = (lx.args.1, lx.args.1 + len(env));
        // Behind the count and the two lists, each ended by a 0; with the
        // three pairs `build_sized` adds.
        let at = rsp + word * (args.len() + env.len() + 3) as u64;
        lx.aux = (at, at + word * 2 * (aux.len() as u64 + 3));
    }
    Ok((entry, rsp))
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
extern "C" fn jinxed_linux_syscall(r: &mut Regs) {
    let _kernel = crate::cpus::enter();
    let Some((s, lx)) = current() else {
        sched::crashed(lang::key!("Linux system call from an arcane program"), r.rip, 0);
    };
    let _jinxed = crate::cputime::enter();
    first_call(lx);
    let (n, a) = match before(lx, r, r.rax) {
        Ok(call) => call,
        Err((n, a, v)) => {
            r.rax = v as u64;
            return finish(r, n, n, a);
        }
    };
    #[cfg(feature = "lx-trace")]
    trace_call(s, lx, n, a);
    // Every register comes from the signal frame.
    if n == nr::RT_SIGRETURN {
        signal::sigreturn(s, lx, r);
        // Its mask may let a waiting signal through now.
        signal::deliver(r, None);
        return;
    }
    r.rax = syscall(s, lx, r, n, a) as u64;
    finish(r, n, n, a);
}

type Args = [u64; 6];

/// The running thread is about to make call `n` (its own number, an i386
/// program's too): its tracer sees it, and its seccomp filters say if it may.
/// Err: it is not made, and what it answers.
fn before(lx: &mut Lx, r: &mut Regs, n: u64) -> Result<(u64, Args), (u64, Args, i64)> {
    let made = ptrace::enter(r, n);
    let a = ptrace::args(r, lx.compat);
    let Some(n) = made else { return Err((n, a, r.rax as i64)) };
    seccomp::ask(lx, r, n, &a).map(|_| (n, a)).map_err(|v| (n, a, v))
}

/// A thread or a process just started, on its way to user mode for the first
/// time (from `arch::switch`).
#[no_mangle]
extern "C" fn jinxed_linux_born(r: &mut Regs) {
    if ptrace::traced(sched::current_slot()) {
        signal::deliver(r, None);
    }
}

impl Lx {
    /// Its process group and its session, by the process that started each
    /// (0: it has not called jinxed yet).
    pub fn pgid(&self) -> u32 {
        self.job().map_or(0, |j| j.pgid)
    }

    pub fn sid(&self) -> u32 {
        self.job().map_or(0, |j| j.sid)
    }

    fn job(&self) -> Option<&'static mut jinxed::linux::jobs::Job> {
        sched::any_slot(self.leader).filter(|_| self.leader != 0).map(jobs::at)
    }
}

/// The first call of a program tells jinxed who it is.
fn first_call(lx: &mut Lx) {
    if lx.leader == 0 {
        lx.leader = sched::current_id();
        lx.group = sched::current_group();
        // What jsh starts is a session, with jyu for its terminal.
        lx.tty = (pty::JYU, pty::jyu().and_then(|_| pty::gen_of(pty::JYU)).unwrap_or(0));
    }
}

/// The x86_64 call `n` with arguments `a`, for the running program (its
/// registers `r`, for calls that start or replace threads).
fn syscall(s: &mut Space, lx: &mut Lx, r: &mut Regs, n: u64, a: [u64; 6]) -> i64 {
    match n {
        nr::CLONE => result(proc::clone(s, lx, r, a, a[2])),
        nr::CLONE3 => result(proc::clone3(s, lx, r, a)),
        nr::FORK => result(proc::fork(s, lx, r, 0, 0, None, 0)),
        nr::VFORK => result(proc::clone(s, lx, r, [proc::VFORK, 0, 0, 0, 0, 0], 0)),
        // On success, `s` and `lx` are gone and `r` starts the new program.
        nr::EXECVE => result(proc::execve(s, lx, r, abi::AT_FDCWD, [a[0], a[1], a[2], 0, 0, 0])),
        nr::EXECVEAT => result(proc::execve(s, lx, r, a[0] as i32 as i64, [a[1], a[2], a[3], a[4], 0, 0])),
        nr::EXIT | nr::EXIT_GROUP => {
            let code = a[0] & 0xff;
            ptrace::exiting(r, (code as u32) << 8);
            proc::exit(s, lx, code as i64, n == nr::EXIT_GROUP)
        }
        nr::SIGALTSTACK => signal::altstack(lx, s.root, r.rsp, a) as i64,
        nr::RT_SIGACTION => signal::action(lx, s.root, a),
        nr::RT_SIGPROCMASK => signal::procmask(lx, s.root, a),
        nr::RT_SIGSUSPEND => signal::suspend(lx, s.root, a),
        nr::RT_SIGPENDING => signal::pending(lx, s.root, a),
        nr::RT_SIGTIMEDWAIT => signal::timed_wait(lx, s.root, a),
        nr::KILL | nr::TKILL | nr::TGKILL => signal::kill(lx, n, a),
        nr::RT_SIGQUEUEINFO | nr::RT_TGSIGQUEUEINFO => result(signal::queue(lx, s.root, n, a)),
        nr::SETITIMER => signal::itimer(lx, s.root, a[0], a[1], a[2]),
        nr::GETITIMER => signal::itimer(lx, s.root, a[0], 0, a[1]),
        nr::ALARM => signal::alarm(lx, a[0]),
        _ => {
            let v = call(s, lx, n, a);
            lx.cwd = s.cwd;
            v
        }
    }
}

/// (Not inlined: the signal delivery's buffers would sit on the kernel
/// stack under every call.)
///
/// The call (x86_64 number `n`) returned in `r.rax`: SIGPIPE for a broken
/// pipe, then the signals waiting for the thread. `again`: what rax takes
/// for the call to be made again (SA_RESTART).
#[inline(never)]
fn finish(r: &mut Regs, again: u64, n: u64, a: [u64; 6]) {
    #[cfg(feature = "lx-trace")]
    let _ = writeln!(Serial, "[{}] {} = {}", sched::current_id(), n, r.rax as i64);
    if r.rax as i64 == -abi::EPIPE && broken_pipe_signals(n, a) {
        signal::raise(jinxed::linux::pending::SIGPIPE);
    }
    ptrace::leave(r);
    signal::deliver(r, Some((again, n)));
}

/// Does EPIPE from call `n` also send SIGPIPE (not for a socket call
/// with MSG_NOSIGNAL)?
fn broken_pipe_signals(n: u64, a: [u64; 6]) -> bool {
    const MSG_NOSIGNAL: u64 = 0x4000;
    match n {
        nr::WRITE | nr::WRITEV | nr::PWRITE64 | nr::PWRITEV | nr::PWRITEV2 | nr::SENDFILE | nr::SPLICE | nr::TEE | nr::VMSPLICE => true,
        nr::SENDTO => a[3] & MSG_NOSIGNAL == 0,
        nr::SENDMSG => a[2] & MSG_NOSIGNAL == 0,
        nr::SENDMMSG => a[3] & MSG_NOSIGNAL == 0,
        _ => false,
    }
}

/// The call and its arguments (and the path it names, if any).
#[cfg(feature = "lx-trace")]
fn trace_call(s: &mut Space, lx: &mut Lx, n: u64, a: [u64; 6]) {
    let path = match n {
        nr::OPEN | nr::STAT | nr::LSTAT | nr::ACCESS | nr::READLINK | nr::EXECVE | nr::MKDIR | nr::UNLINK | nr::CHDIR | nr::STATFS => Some(a[0]),
        nr::OPENAT | nr::NEWFSTATAT | nr::FACCESSAT | nr::FACCESSAT2 | nr::READLINKAT | nr::MKDIRAT | nr::UNLINKAT | nr::STATX => Some(a[1]),
        _ => None,
    };
    let mut name = [0; 200];
    let name = path.and_then(|p| mem::cstr(lx, s.root, p, &mut name).ok()).and_then(|b| core::str::from_utf8(b).ok()).unwrap_or("");
    let _ = writeln!(Serial, "[{}] {}({:#x}, {:#x}, {:#x}, {:#x}, {:#x}) {}", sched::current_id(), n, a[0], a[1], a[2], a[3], a[4], name);
    // What a program says on stdout or stderr, even through a pipe.
    if n == nr::WRITE && (a[0] == 1 || a[0] == 2) {
        if let Some(b) = mem::user(lx, s.root, a[1], a[2].min(300), false) {
            let _ = writeln!(Serial, "  says {:?}", core::str::from_utf8(b).unwrap_or("(not text)"));
        }
    }
    if n == nr::SENDMSG {
        if let Some(h) = mem::user(lx, s.root, a[1], 56, false) {
            let w = |k: usize| u64::from_le_bytes(h[k..k + 8].try_into().unwrap());
            let (iov, iovlen, ctl, ctllen) = (w(16), w(24), w(32), w(40));
            let _ = writeln!(Serial, "  msg name {:#x} iovlen {} ctllen {}", w(0), iovlen, ctllen);
            for i in 0..iovlen.min(4) {
                if let Some(v) = mem::user(lx, s.root, iov + i * 16, 16, false) {
                    let _ = writeln!(Serial, "  iov {} len {}", i, u64::from_le_bytes(v[8..16].try_into().unwrap()));
                }
            }
            if ctllen >= 16 {
                if let Some(c) = mem::user(lx, s.root, ctl, 16, false) {
                    let _ = writeln!(Serial, "  cmsg len {} level {} type {}", u64::from_le_bytes(c[0..8].try_into().unwrap()), u32::from_le_bytes(c[8..12].try_into().unwrap()), u32::from_le_bytes(c[12..16].try_into().unwrap()));
                }
            }
        }
    }
}

fn call(s: &mut Space, lx: &mut Lx, n: u64, a: [u64; 6]) -> i64 {
    let root = s.root;
    if files::only_path(lx, n, a) {
        return -abi::EBADF;
    }
    match n {
        nr::READ => result(files::read(s, lx, a[0] as i64, a[1], a[2], None)),
        nr::WRITE => result(files::write(lx, root, a[0] as i64, a[1], a[2], None)),
        nr::PREAD64 | nr::PWRITE64 if (a[3] as i64) < 0 => -abi::EINVAL,
        nr::PREAD64 => result(files::read(s, lx, a[0] as i64, a[1], a[2], Some(a[3]))),
        nr::PWRITE64 => result(files::write(lx, root, a[0] as i64, a[1], a[2], Some(a[3]))),
        nr::READV => result(files::vector(s, lx, a[0] as i64, a[1], a[2], false, None, false)),
        nr::WRITEV => result(files::vector(s, lx, a[0] as i64, a[1], a[2], true, None, false)),
        nr::PREADV | nr::PWRITEV => result(files::vector(s, lx, a[0] as i64, a[1], a[2], n == nr::PWRITEV, Some(a[3]), false)),
        nr::PREADV2 | nr::PWRITEV2 => result(files::vector2(s, lx, a, n == nr::PWRITEV2)),
        nr::SENDFILE => result(copy::sendfile(s, lx, a[0] as i32 as i64, a[1] as i32 as i64, a[2], a[3])),
        nr::COPY_FILE_RANGE => result(copy::copy_file_range(s, lx, a)),
        nr::SPLICE => result(copy::splice(s, lx, a)),
        nr::TEE => result(copy::tee(s, lx, a[0] as i32 as i64, a[1] as i32 as i64, a[2], a[3])),
        nr::VMSPLICE => result(copy::vmsplice(s, lx, a[0] as i32 as i64, a[1], a[2], a[3])),
        nr::SYNC_FILE_RANGE | nr::READAHEAD | nr::FADVISE64 => result(copy::hint(lx, n, a)),
        nr::OPEN => result(files::open(s, lx, abi::AT_FDCWD, a[0], a[1] as u32, a[2])),
        nr::OPENAT => result(files::open(s, lx, a[0] as i32 as i64, a[1], a[2] as u32, a[3])),
        nr::OPENAT2 => result(files::openat2(s, lx, a)),
        nr::CREAT => result(files::open(s, lx, abi::AT_FDCWD, a[0], abi::O_CREAT | abi::O_WRONLY | abi::O_TRUNC, a[1])),
        nr::MKNOD => result(files::mknod(s, lx, abi::AT_FDCWD, a[0], a[1])),
        nr::MKNODAT => result(files::mknod(s, lx, a[0] as i32 as i64, a[1], a[2])),
        nr::CLOSE => {
            let there = lx.fds.get(a[0] as i64).is_some();
            if files::let_go(lx, a[0] as i64) {
                io::collect();
            }
            if there { 0 } else { -abi::EBADF }
        }
        nr::CLOSE_RANGE => result(close_range(lx, a[0], a[1], a[2])),
        nr::PIPE => result(pipe::create(lx, root, a[0], 0)),
        nr::PIPE2 => result(pipe::create(lx, root, a[0], a[1])),
        nr::STAT => result(files::stat(s, lx, abi::AT_FDCWD, a[0], a[1], 0, None)),
        nr::LSTAT => result(files::stat(s, lx, abi::AT_FDCWD, a[0], a[1], abi::AT_SYMLINK_NOFOLLOW, None)),
        nr::FSTAT => result(files::stat(s, lx, a[0] as i32 as i64, 0, a[1], abi::AT_EMPTY_PATH, None)),
        nr::NEWFSTATAT => result(files::stat(s, lx, a[0] as i32 as i64, a[1], a[2], a[3], None)),
        nr::STATX => result(files::stat(s, lx, a[0] as i32 as i64, a[1], a[4], a[2], Some(a[3]))),
        nr::LSEEK => result(files::lseek(lx, a[0] as i64, a[1] as i64, a[2])),
        nr::ACCESS => result(files::access(s, lx, abi::AT_FDCWD, a[0], a[1])),
        nr::FACCESSAT | nr::FACCESSAT2 => result(files::access(s, lx, a[0] as i32 as i64, a[1], a[2])),
        nr::GETDENTS64 => result(files::getdents(lx, root, a[0] as i64, a[1], a[2])),
        nr::GETCWD => result(files::getcwd(s, lx, a[0], a[1])),
        nr::CHDIR => result(files::chdir(s, lx, a[0])),
        nr::FCHDIR => result(files::fchdir(s, lx, a[0] as i64)),
        nr::MKDIR => result(files::mkdir(s, lx, abi::AT_FDCWD, a[0], a[1])),
        nr::MKDIRAT => result(files::mkdir(s, lx, a[0] as i32 as i64, a[1], a[2])),
        nr::UNLINK => result(files::unlink(s, lx, abi::AT_FDCWD, a[0], 0)),
        nr::RMDIR => result(files::unlink(s, lx, abi::AT_FDCWD, a[0], abi::AT_REMOVEDIR)),
        nr::UNLINKAT => result(files::unlink(s, lx, a[0] as i32 as i64, a[1], a[2])),
        nr::RENAME => result(files::rename(s, lx, abi::AT_FDCWD, a[0], abi::AT_FDCWD, a[1], 0)),
        nr::RENAMEAT => result(files::rename(s, lx, a[0] as i32 as i64, a[1], a[2] as i32 as i64, a[3], 0)),
        nr::RENAMEAT2 => result(files::rename(s, lx, a[0] as i32 as i64, a[1], a[2] as i32 as i64, a[3], a[4] as u32)),
        nr::READLINK => result(files::readlink(s, lx, abi::AT_FDCWD, a[0], a[1], a[2])),
        nr::READLINKAT => result(files::readlink(s, lx, a[0] as i32 as i64, a[1], a[2], a[3])),
        nr::TRUNCATE => result(files::truncate_path(s, lx, a[0], a[1])),
        nr::FTRUNCATE => result(files::ftruncate(lx, a[0] as i64, a[1])),
        nr::FALLOCATE => result(files::fallocate(lx, a[0] as i64, a[1], a[2], a[3])),
        nr::MEMFD_CREATE => result(memfd::create(lx, root, a[0], a[1])),

        // IPv4 and IPv6 sockets.
        nr::SOCKET if matches!(a[0], inet::AF_INET | inet::AF_INET6) && lx.view.is_some_and(|v| !v.net) => -abi::EACCES,
        nr::SOCKET if matches!(a[0], inet::AF_INET | inet::AF_INET6) => result(inet::socket(lx, a[0], a[1], a[2])),
        nr::BIND if inet::is(lx, a[0]) => result(inet::bind(lx, root, a[0] as i64, a[1], a[2])),
        nr::LISTEN if inet::is(lx, a[0]) => result(inet::listen(lx, a[0] as i64)),
        nr::CONNECT if inet::is(lx, a[0]) => result(inet::connect(lx, root, a[0] as i64, a[1], a[2])),
        nr::ACCEPT if inet::is(lx, a[0]) => result(inet::accept(lx, root, a[0] as i64, a[1], a[2], 0)),
        nr::ACCEPT4 if inet::is(lx, a[0]) => result(inet::accept(lx, root, a[0] as i64, a[1], a[2], a[3])),
        nr::SENDTO if inet::is(lx, a[0]) => result(inet::sendto(lx, root, a)),
        nr::RECVFROM if inet::is(lx, a[0]) => result(inet::recvfrom(lx, root, a)),
        nr::SENDMSG if inet::is(lx, a[0]) => result(inet::sendmsg(lx, root, a[0] as i64, a[1], a[2])),
        nr::RECVMSG if inet::is(lx, a[0]) => result(inet::recvmsg(lx, root, a[0] as i64, a[1], a[2])),
        nr::SHUTDOWN if inet::is(lx, a[0]) => result(inet::shutdown(lx, a[0] as i64, a[1])),
        nr::GETSOCKNAME if inet::is(lx, a[0]) => result(inet::name(lx, root, a[0] as i64, a[1], a[2], false)),
        nr::GETPEERNAME if inet::is(lx, a[0]) => result(inet::name(lx, root, a[0] as i64, a[1], a[2], true)),
        nr::GETSOCKOPT if inet::is(lx, a[0]) => result(inet::getsockopt(lx, root, a)),
        nr::SETSOCKOPT if inet::is(lx, a[0]) => result(inet::setsockopt(lx, root, a)),

        // Unix sockets (and the families jinxed does not have).
        nr::SOCKET => result(sock::socket(lx, a[0], a[1], a[2])),
        nr::SOCKETPAIR => result(sock::socketpair(lx, root, a[0], a[1], a[2], a[3])),
        nr::BIND => result(sock::bind(lx, root, &s.cwd, a[0] as i64, a[1], a[2])),
        nr::LISTEN => result(sock::listen(lx, a[0] as i64)),
        nr::CONNECT => result(sock::connect(lx, root, &s.cwd, a[0] as i64, a[1], a[2])),
        nr::ACCEPT => result(sock::accept(lx, root, a[0] as i64, a[1], a[2], 0)),
        nr::ACCEPT4 => result(sock::accept(lx, root, a[0] as i64, a[1], a[2], a[3])),
        nr::SENDTO => result(sock::sendto(lx, root, &s.cwd, a)),
        nr::RECVFROM => result(sock::recvfrom(lx, root, a)),
        nr::SENDMSG => result(sock::sendmsg(lx, root, &s.cwd, a[0] as i64, a[1], a[2])),
        nr::RECVMSG => {
            let r = result(sock::recvmsg(lx, root, a[0] as i64, a[1], a[2]));
            io::collect_if_needed();
            r
        }
        nr::SENDMMSG | nr::RECVMMSG => result(many(s, lx, n, a)),
        nr::SHUTDOWN => result(sock::shutdown(lx, a[0] as i64, a[1])),
        nr::GETSOCKNAME => result(sock::name(lx, root, a[0] as i64, a[1], a[2], false)),
        nr::GETPEERNAME => result(sock::name(lx, root, a[0] as i64, a[1], a[2], true)),
        nr::GETSOCKOPT => result(sock::getsockopt(lx, root, a)),
        nr::SETSOCKOPT => result(sock::setsockopt(lx, root, a)),

        nr::EPOLL_CREATE => if a[0] as i32 <= 0 { -abi::EINVAL } else { result(epoll::create(lx, 0)) },
        nr::EPOLL_CREATE1 => result(epoll::create(lx, a[0])),
        nr::EPOLL_CTL => result(epoll::ctl(lx, root, a[0] as i64, a[1], a[2] as i32 as i64, a[3])),
        nr::EPOLL_WAIT | nr::EPOLL_PWAIT => {
            let t = (a[3] as i32 >= 0).then_some(a[3] as i32 as u64);
            // (Old programs leave anything in the arguments `epoll_wait` lacks.)
            let mask = if n == nr::EPOLL_PWAIT { a[4] } else { 0 };
            result(signal::masked(lx, root, mask, a[5], |lx| epoll::wait(lx, root, a[0] as i64, a[1], a[2] as i32 as u64, t)))
        }
        nr::EPOLL_PWAIT2 => {
            let t = if a[3] == 0 {
                None
            } else {
                match mem::user(lx, root, a[3], 16, false).map(|b| abi::read_timespec(&<[u8; 16]>::try_from(&b[..]).unwrap())) {
                    Some(Some(ns)) => Some(ns.div_ceil(1_000_000)),
                    Some(None) => return -abi::EINVAL,
                    None => return -abi::EFAULT,
                }
            };
            result(signal::masked(lx, root, a[4], a[5], |lx| epoll::wait(lx, root, a[0] as i64, a[1], a[2] as i32 as u64, t)))
        }
        nr::EVENTFD => result(event::eventfd(lx, a[0], 0)),
        nr::EVENTFD2 => result(event::eventfd(lx, a[0], a[1])),
        nr::SIGNALFD => result(notify::signalfd(lx, root, a[0] as i64, a[1], a[2], 0)),
        nr::SIGNALFD4 => result(notify::signalfd(lx, root, a[0] as i64, a[1], a[2], a[3])),
        nr::INOTIFY_INIT => result(notify::init(lx, 0)),
        nr::INOTIFY_INIT1 => result(notify::init(lx, a[0])),
        nr::INOTIFY_ADD_WATCH => result(notify::add(s, lx, a)),
        nr::INOTIFY_RM_WATCH => result(notify::remove(lx, a[0] as i64, a[1] as i32)),
        nr::TIMERFD_CREATE => result(event::timerfd(lx, a[0], a[1])),
        nr::TIMERFD_SETTIME => result(event::settime(lx, root, a[0] as i64, a[1], a[2], a[3])),
        nr::TIMERFD_GETTIME => result(event::gettime(lx, root, a[0] as i64, a[1])),
        nr::FSYNC | nr::FDATASYNC | nr::SYNCFS => result(files::sync(lx, Some(a[0] as i32 as i64))),
        nr::CHMOD => result(attrs::chmod(s, lx, abi::AT_FDCWD, a[0], a[1], 0)),
        nr::FCHMOD => result(attrs::chmod(s, lx, a[0] as i32 as i64, 0, a[1], 0)),
        nr::FCHMODAT => result(attrs::chmod(s, lx, a[0] as i32 as i64, a[1], a[2], 0)),
        nr::FCHMODAT2 => result(attrs::chmod(s, lx, a[0] as i32 as i64, a[1], a[2], a[3])),
        nr::CHOWN => result(attrs::chown(s, lx, abi::AT_FDCWD, a[0], [a[1], a[2]], 0)),
        nr::LCHOWN => result(attrs::chown(s, lx, abi::AT_FDCWD, a[0], [a[1], a[2]], abi::AT_SYMLINK_NOFOLLOW)),
        nr::FCHOWN => result(attrs::chown(s, lx, a[0] as i32 as i64, 0, [a[1], a[2]], 0)),
        nr::FCHOWNAT => result(attrs::chown(s, lx, a[0] as i32 as i64, a[1], [a[2], a[3]], a[4])),
        nr::UTIMENSAT => result(attrs::utimens(s, lx, a[0] as i32 as i64, a[1], a[2], a[3])),
        nr::UTIME => result(attrs::utime(s, lx, abi::AT_FDCWD, a[0], a[1], false)),
        nr::UTIMES => result(attrs::utime(s, lx, abi::AT_FDCWD, a[0], a[1], true)),
        nr::FUTIMESAT => result(attrs::utime(s, lx, a[0] as i32 as i64, a[1], a[2], true)),
        nr::FLOCK => result(locks::flock(lx, a[0] as i64, a[1])),
        nr::SYMLINK => result(files::symlink(s, lx, a[0], abi::AT_FDCWD, a[1])),
        nr::SYMLINKAT => result(files::symlink(s, lx, a[0], a[1] as i32 as i64, a[2])),
        nr::LINK => result(files::link(s, lx, abi::AT_FDCWD, a[0], abi::AT_FDCWD, a[1], 0)),
        nr::LINKAT => result(files::link(s, lx, a[0] as i32 as i64, a[1], a[2] as i32 as i64, a[3], a[4])),
        nr::STATFS => result(files::statfs(s, lx, Some(a[0]), 0, a[1])),
        nr::FSTATFS => result(files::statfs(s, lx, None, a[0] as i64, a[1])),
        nr::DUP => lx.fds.dup(a[0] as i64, None, false).ok_or(if lx.fds.get(a[0] as i64).is_some() { -abi::EMFILE } else { -abi::EBADF }).unwrap_or_else(|e| e),
        nr::DUP2 => result(files::dup2(lx, a[0] as i64, a[1] as i64, 0, true)),
        nr::DUP3 if a[0] as i32 == a[1] as i32 || a[2] & !0o2000000 != 0 => -abi::EINVAL,
        nr::DUP3 => result(files::dup2(lx, a[0] as i64, a[1] as i64, a[2], false)),
        nr::FCNTL => result(files::fcntl(lx, root, a[0] as i64, a[1], a[2])),
        // musl gives the number as an int: its top is not Linux's to read.
        nr::IOCTL => result(files::ioctl(lx, root, a[0] as i64, a[1] as u32 as u64, a[2])),
        nr::POLL => result(files::poll(lx, root, a[0], a[1], (a[2] as i32 >= 0).then_some(a[2] as i32 as u64))),
        nr::PPOLL => result(files::ppoll(lx, root, a)),
        nr::SELECT => result(files::select(lx, root, a, false)),
        nr::PSELECT6 => result(files::select(lx, root, a, true)),
        nr::TIMER_CREATE..=nr::TIMER_DELETE => result(timers::call(lx, root, n, a)),
        nr::UMASK => attrs::umask(lx, a[0]),

        nr::BRK => mem::brk(lx, root, a[0]) as i64,
        nr::MMAP => result(mem::mmap(lx, root, a)),
        nr::MUNMAP => result(mem::munmap(lx, root, a[0], a[1])),
        nr::MPROTECT => result(mem::mprotect(lx, root, a[0], a[1], a[2])),
        nr::MADVISE => result(mem::madvise(lx, root, a[0], a[1], a[2])),
        nr::MINCORE => result(mem::mincore(lx, root, a[0], a[1], a[2])),
        nr::MREMAP => result(mem::mremap(lx, root, a)),

        nr::FUTEX => result(proc::futex(s, lx, a)),
        nr::PAUSE => {
            while signal::block(None).is_ok() {}
            -abi::EINTR
        }
        nr::SET_TID_ADDRESS => proc::set_tid_address(a[0]),
        nr::PTRACE => result(ptrace::call(lx, root, a)),
        nr::PROCESS_VM_READV | nr::PROCESS_VM_WRITEV => result(ptrace::copy(s, lx, n == nr::PROCESS_VM_WRITEV, a)),
        nr::SHMGET => result(sysv::shmget(lx, a)),
        nr::SHMAT => result(sysv::shmat(lx, root, a)),
        nr::SHMDT => result(sysv::shmdt(lx, root, a[0])),
        nr::SHMCTL => result(sysv::shmctl(lx, root, a)),
        nr::SEMGET => result(sysv::semget(lx, a)),
        nr::SEMOP => result(sysv::semop(lx, root, a, 0)),
        nr::SEMTIMEDOP => result(sysv::semop(lx, root, a, a[3])),
        nr::SEMCTL => result(sysv::semctl(lx, root, a)),
        nr::MSGGET => result(sysv::msgget(lx, a)),
        nr::MSGSND => result(sysv::msgsnd(lx, root, a)),
        nr::MSGRCV => result(sysv::msgrcv(lx, root, a)),
        nr::MSGCTL => result(sysv::msgctl(lx, root, a)),
        nr::MQ_OPEN => result(mq::open(lx, root, a)),
        nr::MQ_UNLINK => result(mq::unlink(lx, root, a[0])),
        nr::MQ_TIMEDSEND => result(mq::send(lx, root, a)),
        nr::MQ_TIMEDRECEIVE => result(mq::receive(lx, root, a)),
        nr::MQ_NOTIFY => result(mq::notify(lx, root, a)),
        nr::MQ_GETSETATTR => result(mq::attr(lx, root, a)),
        nr::UNSHARE => result(proc::unshare(lx, a[0])),
        nr::KCMP => result(ptrace::kcmp(lx, a)),
        nr::SECCOMP => result(seccomp::call(lx, root, a)),
        nr::GETPID => lx.leader as i64,
        nr::GETTID => sched::current_id() as i64,
        nr::GETPPID => proc::getppid(lx),
        _ => jobs::call(s, lx, n, a).unwrap_or_else(|| missing(lx, n)),
    }
}

/// `sendmmsg` and `recvmmsg`: as many calls of the other as there are
/// messages (`struct mmsghdr`), until one fails.
fn many(s: &mut Space, lx: &mut Lx, n: u64, a: [u64; 6]) -> Result<i64, i64> {
    const HEADER: u64 = 64;
    const DONTWAIT: u64 = 0x40;
    const WAITFORONE: u64 = 0x10000;
    let root = s.root;
    let until = if n == nr::RECVMMSG && a[4] != 0 {
        let b: [u8; 16] = mem::user(lx, root, a[4], 16, false).ok_or(-abi::EFAULT)?.try_into().unwrap();
        Some(sched::now_ms().saturating_add(abi::read_timespec(&b).ok_or(-abi::EINVAL)?.div_ceil(1_000_000)))
    } else {
        None
    };
    let mut flags = a[3] & !WAITFORONE;
    let mut done = 0;
    while done < a[2].min(1024) {
        let at = a[1].checked_add(done * HEADER).ok_or(-abi::EFAULT)?;
        let r = call(s, lx, if n == nr::SENDMMSG { nr::SENDMSG } else { nr::RECVMSG }, [a[0], at, flags, 0, 0, 0]);
        if r < 0 {
            return if done > 0 { Ok(done as i64) } else { Err(r) };
        }
        mem::user(lx, root, at + 56, 4, true).ok_or(-abi::EFAULT)?.copy_from_slice(&(r as u32).to_le_bytes());
        done += 1;
        if a[3] & WAITFORONE != 0 {
            flags |= DONTWAIT;
        }
        // (As Linux: the time is looked at only after a message.)
        if until.is_some_and(|u| u <= sched::now_ms()) {
            break;
        }
    }
    Ok(done as i64)
}

/// A system call jinxed does not have yet: `-ENOSYS`, and a line on the
/// serial port the first time (it tells what programs still need).
fn missing(lx: &mut Lx, n: u64) -> i64 {
    warn(lx, n, "");
    -abi::ENOSYS
}

/// The line for a missing call (`kind`: "" or "i386 "), once per number.
fn warn(lx: &mut Lx, n: u64, kind: &str) {
    let (w, bit) = ((n / 64) as usize, n % 64);
    if w < lx.warned.len() && lx.warned[w] & (1 << bit) == 0 {
        lx.warned[w] |= 1 << bit;
        let _ = writeln!(Serial, "linux: {}system call {} not supported", kind, n);
    }
}

/// Notes for whoever watches the serial line (the boot tests).
struct Serial;

impl Write for Serial {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        serial::write_str(s);
        Ok(())
    }
}

/// Where Linux programs keep what is not to last (Firefox's profile).
const TMP: &str = "/arcane/linux/tmp";

/// Empties the Linux tree's /tmp at start: what programs left there is gone
/// after a restart. Returns how many things went.
pub fn empty_tmp() -> usize {
    empty(TMP, 0)
}

fn empty(folder: &str, depth: u32) -> usize {
    const BATCH: usize = 32;
    let mut gone = 0;
    if depth > 24 {
        return 0;
    }
    loop {
        let mut batch = [(Path::root(), false); BATCH];
        let mut n = 0;
        {
            let mut names = [("", jfs::Kind::File); BATCH];
            let Ok(count) = crate::disk::files().names(folder, &mut names) else { return gone };
            for (name, kind) in &names[..count] {
                let mut b = [0u8; jinxed::fs::MAX_PATH];
                let len = folder.len() + 1 + name.len();
                if len > b.len() {
                    continue;
                }
                b[..folder.len()].copy_from_slice(folder.as_bytes());
                b[folder.len()] = b'/';
                b[folder.len() + 1..len].copy_from_slice(name.as_bytes());
                if let Some(p) = core::str::from_utf8(&b[..len]).ok().and_then(Path::from_str) {
                    batch[n] = (p, *kind == jfs::Kind::Folder);
                    n += 1;
                }
            }
        }
        let before = gone;
        for (p, folder) in &batch[..n] {
            if *folder {
                gone += empty(p.as_str(), depth + 1);
            }
            if crate::disk::files().delete(p.as_str()).is_ok() {
                gone += 1;
            }
        }
        if n == 0 || gone == before {
            return gone;
        }
    }
}

/// `close_range`: closes the files numbered `first` to `last`, or marks
/// them close-on-exec (`CLOSE_RANGE_CLOEXEC`). Each program has its own
/// table, so `CLOSE_RANGE_UNSHARE` changes nothing.
fn close_range(lx: &mut Lx, first: u64, last: u64, flags: u64) -> Result<i64, i64> {
    const UNSHARE: u64 = 2;
    const CLOEXEC: u64 = 4;
    if flags & !(UNSHARE | CLOEXEC) != 0 || first > last {
        return Err(-abi::EINVAL);
    }
    let end = last.min(jinxed::linux::fds::MAX_FDS as u64 - 1);
    let mut collected = false;
    for n in first..=end {
        let n = n as i64;
        if flags & CLOEXEC != 0 {
            lx.fds.set_cloexec(n, true);
        } else {
            collected |= files::let_go(lx, n);
        }
    }
    if collected {
        io::collect();
    }
    Ok(0)
}
