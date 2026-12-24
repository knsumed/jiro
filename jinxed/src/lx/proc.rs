//! Threads and processes of Linux programs: `clone`, `fork`, `execve`,
//! `wait4`, `exit`, and `futex`, which threads wait on.
//!
//! A thread is a jinxed task sharing its program's page tables and `Lx`. A
//! forked process shares its parent's pages; each is copied when one of
//! them writes it (`memory::paging`: `share_page`, `own_page`).

use core::ptr::addr_of_mut;

use jinxed::fs::{self, Path};
use jinxed::linux::abi::{self, E2BIG, EACCES, EAGAIN, ECHILD, EFAULT, EINTR, EINVAL, ENOEXEC, ENOMEM, ENOSYS, EPERM, ESRCH, ETIMEDOUT};
use jinxed::linux::elf;
use jinxed::linux::pending::{CLD_CONTINUED, CLD_EXITED, CLD_KILLED, CLD_STOPPED, SIGCONT};
use jinxed::linux::view::View;
use jinxed::linux::{MAX_PAGES, PAGE};
use jinxed::memory::paging::PageTables;
use jinxed::tasks::{Outcome, WaitChild, MAX_TASKS};

use super::mem::{self, cstr, user};
use super::signal::GOES_ON;
use super::Lx;
use crate::arch::syscall64::Regs;
use crate::process::{self, Identity, LoadError, Space};
use crate::sched::{self, SpawnError};

/// Tasks a program kept apart may have, with its threads: it leaves some to
/// the others.
const APART_TASKS: usize = 160;
const CLONE_VM: u64 = 0x100;
const CLONE_THREAD: u64 = 0x1_0000;
const CLONE_SETTLS: u64 = 0x8_0000;
const CLONE_PARENT_SETTID: u64 = 0x10_0000;
const CLONE_CHILD_CLEARTID: u64 = 0x20_0000;
const CLONE_CHILD_SETTID: u64 = 0x100_0000;

/// A thread waiting in `futex`: the key of its word (`NO_KEY`: none), and
/// its bit set.
#[derive(Clone, Copy)]
struct Waiter {
    key: (u64, u64),
    bits: u32,
}

const NO_KEY: (u64, u64) = (0, 0);
const NOBODY: Waiter = Waiter { key: NO_KEY, bits: 0 };

/// By task slot.
static mut WAITERS: [Waiter; MAX_TASKS] = [NOBODY; MAX_TASKS];
/// Where each thread wants 0 written when it ends (`CLONE_CHILD_CLEARTID`,
/// `set_tid_address`), by slot.
static mut CLEAR_TID: [u64; MAX_TASKS] = [0; MAX_TASKS];

fn waiters() -> &'static mut [Waiter; MAX_TASKS] {
    unsafe { &mut *addr_of_mut!(WAITERS) }
}

fn clear_tid() -> &'static mut [u64; MAX_TASKS] {
    unsafe { &mut *addr_of_mut!(CLEAR_TID) }
}

/// A program that ended, until its parent waits for it: its group is there
/// as long, and it can still be moved to another one.
#[derive(Clone, Copy)]
pub struct Gone {
    id: u32,
    pub pgid: u32,
    pub sid: u32,
}

static mut GONE: [Gone; MAX_TASKS] = [Gone { id: 0, pgid: 0, sid: 0 }; MAX_TASKS];

pub fn note_gone(slot: usize, lx: &Lx) {
    // SAFETY: jinxed runs one task at a time; so in `gone`.
    unsafe { (*addr_of_mut!(GONE))[slot] = Gone { id: lx.leader, pgid: lx.pgid, sid: lx.sid } };
}

/// The one in `slot`, if there is one.
pub fn gone(slot: usize) -> Option<&'static mut Gone> {
    let g = unsafe { &mut (*addr_of_mut!(GONE))[slot] };
    (sched::ended_id(slot) == Some(g.id)).then_some(g)
}

pub fn ended(slot: usize) {
    waiters()[slot] = NOBODY;
    clear_tid()[slot] = 0;
}

pub fn set_tid_address(at: u64) -> i64 {
    clear_tid()[sched::current_slot()] = at;
    sched::current_id() as i64
}

fn put_u32(lx: &mut Lx, root: u64, at: u64, v: u32) -> Result<(), i64> {
    user(lx, root, at, 4, true).ok_or(-EFAULT)?.copy_from_slice(&v.to_le_bytes());
    Ok(())
}

/// The key of the word at `addr`: its page tables and address, or its place
/// in the shared memory it is in (unless `private`: threads of one program).
fn key(lx: &Lx, root: u64, addr: u64, private: bool) -> (u64, u64) {
    match lx.vmas.find(addr) {
        Some(v) if !private => v.kind.futex_key(root, addr),
        _ => (root, addr),
    }
}

/// Wakes up to `n` threads waiting on the word of `key`.
fn wake(key: (u64, u64), n: u32, bits: u32) -> i64 {
    let mut woken = 0;
    for (slot, w) in waiters().iter_mut().enumerate() {
        if woken >= n {
            break;
        }
        if w.key == key && w.bits & bits != 0 {
            *w = NOBODY;
            sched::wake_slot(slot);
            woken += 1;
        }
    }
    woken as i64
}

pub fn futex(s: &mut Space, lx: &mut Lx, a: [u64; 6]) -> Result<i64, i64> {
    let root = s.root;
    let (addr, op, val) = (a[0], a[1] & 0x7f, a[2] as u32);
    let private = a[1] & 128 != 0;
    if addr % 4 != 0 {
        return Err(-EINVAL);
    }
    let word = |lx: &mut Lx| -> Result<u32, i64> {
        let b = user(lx, root, addr, 4, false).ok_or(-EFAULT)?;
        Ok(u32::from_le_bytes(b.try_into().unwrap()))
    };
    match op {
        // WAIT, WAIT_BITSET
        0 | 9 => {
            let bits = if op == 9 { a[5] as u32 } else { !0 };
            if bits == 0 {
                return Err(-EINVAL);
            }
            let until = if a[3] != 0 {
                let b: [u8; 16] = user(lx, root, a[3], 16, false).ok_or(-EFAULT)?.try_into().unwrap();
                let ns = abi::read_timespec(&b).ok_or(-EINVAL)?;
                let now = sched::now_ms();
                // WAIT counts from now; WAIT_BITSET gives a clock time.
                let wait_ns = if op == 0 {
                    ns
                } else if a[1] & 256 != 0 {
                    ns.saturating_sub(super::misc::real_ns())
                } else {
                    ns.saturating_sub(now * 1_000_000)
                };
                Some(now.saturating_add(wait_ns.div_ceil(1_000_000)))
            } else {
                None
            };
            if word(lx)? != val {
                return Err(-EAGAIN);
            }
            let me = sched::current_slot();
            waiters()[me] = Waiter { key: key(lx, root, addr, private), bits };
            sched::block(until);
            if waiters()[me].key != NO_KEY {
                waiters()[me] = NOBODY;
                return Err(if until.is_some_and(|u| u <= sched::now_ms()) { -ETIMEDOUT } else { -EINTR });
            }
            Ok(0)
        }
        // WAKE, WAKE_BITSET
        1 | 10 => {
            let bits = if op == 10 { a[5] as u32 } else { !0 };
            Ok(wake(key(lx, root, addr, private), val, bits))
        }
        // REQUEUE, CMP_REQUEUE: wake `val`, move up to a[3] to the word at a[4].
        3 | 4 => {
            if op == 4 && word(lx)? != a[5] as u32 {
                return Err(-EAGAIN);
            }
            let (from, to) = (key(lx, root, addr, private), key(lx, root, a[4], private));
            let woken = wake(from, val, !0);
            let mut moved = 0;
            for w in waiters().iter_mut() {
                if moved >= a[3] as u32 {
                    break;
                }
                if w.key == from {
                    w.key = to;
                    moved += 1;
                }
            }
            Ok(woken + if op == 4 { moved as i64 } else { 0 })
        }
        _ => Err(-ENOSYS),
    }
}

/// Ends the calling thread (`exit`) or its whole program (`exit_group`,
/// or `exit` from its main thread).
pub fn exit(s: &mut Space, lx: &mut Lx, code: i64, group: bool) -> ! {
    let me = sched::current_slot();
    let at = core::mem::take(&mut clear_tid()[me]);
    if at != 0 && put_u32(lx, s.root, at, 0).is_ok() {
        wake(key(lx, s.root, at, false), 1, !0);
    }
    if group || sched::current_id() == lx.leader {
        sched::stop_siblings(s.linux, Outcome::Exited(code));
    }
    sched::end_current(Outcome::Exited(code))
}

fn spawn_error(e: SpawnError) -> i64 {
    match e {
        SpawnError::TooMany => -EAGAIN,
        _ => -ENOMEM,
    }
}

pub fn clone(s: &mut Space, lx: &mut Lx, r: &Regs, a: [u64; 6]) -> Result<i64, i64> {
    let (flags, stack, ptid, ctid, tls) = (a[0], a[1], a[2], a[3], a[4]);
    // FS must hold a user address: jinxed loads it at every switch.
    if flags & CLONE_SETTLS != 0 && tls >= 0x8000_0000_0000 {
        return Err(-EINVAL);
    }
    if flags & CLONE_PARENT_SETTID != 0 {
        user(lx, s.root, ptid, 4, true).ok_or(-EFAULT)?;
    }
    if lx.view.is_some() && sched::group_size(sched::current_group()) >= APART_TASKS {
        return Err(-EAGAIN);
    }
    if flags & CLONE_THREAD == 0 {
        // A new process, even with CLONE_VM (vfork, posix_spawn): a copy.
        let tls = (flags & CLONE_SETTLS != 0).then_some(tls);
        let id = fork(s, lx, r, stack, if flags & CLONE_CHILD_CLEARTID != 0 { ctid } else { 0 }, tls)?;
        if flags & CLONE_PARENT_SETTID != 0 {
            put_u32(lx, s.root, ptid, id as u32)?;
        }
        return Ok(id);
    }
    if flags & CLONE_VM == 0 {
        return Err(-EINVAL);
    }
    // Check the addresses before the thread exists.
    for (flag, at) in [(CLONE_PARENT_SETTID, ptid), (CLONE_CHILD_SETTID, ctid), (CLONE_CHILD_CLEARTID, ctid)] {
        if flags & flag != 0 {
            user(lx, s.root, at, 4, true).ok_or(-EFAULT)?;
        }
    }
    let leader = sched::slot_of(lx.leader).ok_or(-EAGAIN)?;
    let mut regs = *r;
    regs.rax = 0;
    if stack != 0 {
        regs.rsp = stack;
    }
    let fs = if flags & CLONE_SETTLS != 0 { tls } else { sched::fs_base() };
    lx.users += 1;
    let (slot, id) = match sched::clone_task(&regs, *s, leader, true, fs) {
        Ok(t) => t,
        Err(e) => {
            lx.users -= 1;
            return Err(spawn_error(e));
        }
    };
    for flag in [CLONE_PARENT_SETTID, CLONE_CHILD_SETTID] {
        if flags & flag != 0 {
            put_u32(lx, s.root, if flag == CLONE_PARENT_SETTID { ptid } else { ctid }, id)?;
        }
    }
    if flags & CLONE_CHILD_CLEARTID != 0 {
        clear_tid()[slot] = ctid;
    }
    super::signal::started(slot, sched::current_slot(), true);
    Ok(id as i64)
}

/// `clone3(args, size)`, as glibc starts threads: `clone` with the
/// arguments in a `struct clone_args` (the stack given by its base and
/// size). Nothing past `tls` is taken (no pidfd, set_tid or cgroup).
pub fn clone3(s: &mut Space, lx: &mut Lx, r: &Regs, a: [u64; 6]) -> Result<i64, i64> {
    const CLONE_PIDFD: u64 = 0x1000;
    if a[1] < 64 || a[1] > 4096 {
        return Err(-EINVAL);
    }
    let b = user(lx, s.root, a[0], a[1], false).ok_or(-EFAULT)?;
    let w = |k: usize| u64::from_le_bytes(b[k * 8..k * 8 + 8].try_into().unwrap());
    // `pidfd` (field 1) only counts with CLONE_PIDFD; glibc fills it anyway.
    let (flags, child_tid, parent_tid, exit_signal, stack, stack_size, tls) = (w(0), w(2), w(3), w(4), w(5), w(6), w(7));
    // What it asks past what jinxed keeps must be zero.
    if b[64..].iter().any(|&x| x != 0) || flags & CLONE_PIDFD != 0 || exit_signal > 64 || flags & 0xff != 0 {
        return Err(-EINVAL);
    }
    if (stack == 0) != (stack_size == 0) {
        return Err(-EINVAL);
    }
    let top = if stack == 0 { 0 } else { stack.checked_add(stack_size).ok_or(-EINVAL)? };
    clone(s, lx, r, [flags | exit_signal, top, parent_tid, child_tid, tls, 0])
}

/// A new process: a copy of the calling one.
/// The copy goes on with stack `stack` (0: the caller's).
pub fn fork(s: &mut Space, lx: &mut Lx, r: &Regs, stack: u64, ctid: u64, tls: Option<u64>) -> Result<i64, i64> {
    let leader = sched::slot_of(lx.leader).ok_or(-EAGAIN)?;
    let at = super::new_lx(&lx.exe, &lx.cwd).ok_or(-EAGAIN)?;
    // SAFETY: a fresh `Lx` of the pool; `lx` is another one.
    let child = unsafe { &mut *(at as *mut Lx) };
    unsafe { core::ptr::copy_nonoverlapping(lx as *const Lx, child as *mut Lx, 1) };
    child.users = 1;
    child.leader = 0;
    child.pages = 0;
    // Nothing waits for the child yet, and timers are not inherited.
    child.pending = jinxed::linux::pending::Pending::NONE;
    (child.stopped, child.told) = (false, 0);
    (child.alarm_at, child.alarm_every) = (0, 0);
    super::ptimer::none(child);
    let Some(root) = process::new_root() else {
        super::destroy(at);
        return Err(-ENOMEM);
    };
    let space = process::linux_space(root, s.entry, s.start_rsp, at, &s.cwd, s.compat);
    let copied = copy_pages(lx, s.root, child, root);
    let mut regs = *r;
    regs.rax = 0;
    if stack != 0 {
        regs.rsp = stack;
    }
    let started = copied.and_then(|_| {
        sched::clone_task(&regs, space, leader, false, tls.unwrap_or_else(sched::fs_base)).map_err(spawn_error)
    });
    match started {
        Ok((slot, id)) => {
            child.leader = id;
            clear_tid()[slot] = ctid;
            super::signal::started(slot, sched::current_slot(), false);
            Ok(id as i64)
        }
        Err(e) => {
            process::destroy(&space);
            Err(e)
        }
    }
}

/// Gives `to` (at `to_root`) every mapped page of the program `from`
/// (loaded, at `from_root`).
fn copy_pages(from: &mut Lx, from_root: u64, to: &mut Lx, to_root: u64) -> Result<(), i64> {
    // shortcut: a shared page counts for each program holding it, so one
    // over 1 GiB can't fork; count shared pages once if one needs to.
    if super::group_pages(from) + from.pages > MAX_PAGES {
        return Err(-ENOMEM);
    }
    let t = PageTables::from_root(from_root);
    let mut done = Ok(());
    'all: for v in from.vmas.all() {
        let mut at = v.start;
        while let Some(page) = t.next_mapped(&mut Identity, at, v.end) {
            if mem::copy_page(to, from_root, to_root, page, v.prot).is_err() {
                done = Err(-ENOMEM);
                break 'all;
            }
            at = page + PAGE;
        }
    }
    // Pages the parent could write are read-only now.
    mem::flush();
    done
}

/// Most bytes of arguments and environment `execve` takes.
const ARGS_MAX: usize = 32 << 10;
const ARGC_MAX: usize = jinxed::linux::stack::MAX_STRINGS;

/// Arguments of `execve` while the old program goes. jinxed runs one call
/// at a time and none of this waits, so one buffer is enough.
static mut ARGS: [u8; ARGS_MAX] = [0; ARGS_MAX];
static mut HEAD: [u8; 1024] = [0; 1024];

/// Copies the strings of the list at `list` (ends with a null pointer)
/// into `buf` from `used`; returns where each is.
fn strings(lx: &mut Lx, root: u64, list: u64, buf: &mut [u8], used: &mut usize, out: &mut [(usize, usize); ARGC_MAX]) -> Result<usize, i64> {
    if list == 0 {
        return Ok(0);
    }
    // An i386 program's pointers are 4 bytes.
    let word = if lx.compat { 4 } else { 8 };
    for (i, slot) in out.iter_mut().enumerate() {
        let p = user(lx, root, list + word * i as u64, word, false).ok_or(-EFAULT)?;
        let mut w = [0u8; 8];
        w[..word as usize].copy_from_slice(p);
        let p = u64::from_le_bytes(w);
        if p == 0 {
            return Ok(i);
        }
        let s = cstr(lx, root, p, (ARGS_MAX - *used) as u64).map_err(|_| -E2BIG)?;
        if *used + s.len() > buf.len() {
            return Err(-E2BIG);
        }
        buf[*used..*used + s.len()].copy_from_slice(s);
        *slot = (*used, s.len());
        *used += s.len();
    }
    Err(-E2BIG)
}

/// `text`, kept where a new program can be filled from it: the next call
/// of this or of `execve` writes over it.
pub fn keep(text: &str) -> Option<&'static str> {
    // SAFETY: see ARGS.
    let buf = unsafe { (*addr_of_mut!(ARGS)).get_mut(..text.len()) }?;
    buf.copy_from_slice(text.as_bytes());
    core::str::from_utf8(buf).ok()
}

/// The first line of a script: the program that runs it, and the one
/// argument it may give.
pub struct Script {
    line: [u8; fs::MAX_PATH],
    /// Where the program's name ends, and the line (0: not a script).
    name: usize,
    len: usize,
}

impl Script {
    pub const NONE: Script = Script { line: [0; fs::MAX_PATH], name: 0, len: 0 };

    /// The arguments of the script `p` as its program gets them: its own
    /// name, the line's argument, the script's, then the rest.
    pub fn args<'a>(&'a self, p: &'a [u8], args: &mut [&'a [u8]], argc: usize) -> Result<usize, i64> {
        if self.len == 0 {
            return Ok(argc);
        }
        let given = self.line[self.name..self.len].trim_ascii();
        let first: &[&[u8]] = if given.is_empty() { &[&self.line[..self.name], p] } else { &[&self.line[..self.name], given, p] };
        let kept = argc.max(1) - 1;
        let n = first.len() + kept;
        if n > args.len() {
            return Err(-E2BIG);
        }
        args.copy_within(1..1 + kept, first.len());
        args[..first.len()].copy_from_slice(first);
        Ok(n)
    }
}

/// The program at `p`, checked: its file and headers. For a script they are
/// those of the program that runs it, and `script` says how.
pub fn program(view: Option<&View>, cwd: &Path, p: &[u8], script: &mut Script) -> Result<(Path, elf::Image), i64> {
    let abi::Target::Arcane(path) = super::files::linux_path(view, cwd, p, true)? else { return Err(-EACCES) };
    let ps = path.as_str();
    if fs::is_private(ps) {
        return Err(-EACCES);
    }
    let info = process::files().info(ps).map_err(super::files::errno)?;
    if info.kind == jfs::Kind::Folder {
        return Err(-EACCES);
    }
    // SAFETY: see ARGS.
    let head = unsafe { &mut *addr_of_mut!(HEAD) };
    let n = process::files().read(ps, 0, head).ok_or(-ENOEXEC)?;
    // A script run by a script is refused, or it could go on for ever.
    if let (Some(line), 0) = (head[..n].strip_prefix(b"#!"), script.len) {
        let line = line.split(|b| *b == b'\n').next().unwrap_or(b"").trim_ascii();
        script.line.get_mut(..line.len()).ok_or(-ENOEXEC)?.copy_from_slice(line);
        script.len = line.len();
        script.name = line.iter().position(u8::is_ascii_whitespace).unwrap_or(line.len());
        if script.name == 0 {
            return Err(-ENOEXEC);
        }
        let (name, at) = (script.line, script.name);
        return program(view, cwd, &name[..at], script);
    }
    let img = elf::parse(&head[..n], info.size as u64).map_err(|_| -ENOEXEC)?;
    if img.interp.is_some() && super::loader(ps, &img, cwd, view).is_none() {
        return Err(-ENOEXEC);
    }
    Ok((path, img))
}

pub fn execve(s: &mut Space, lx: &mut Lx, r: &mut Regs, a: [u64; 6]) -> Result<i64, i64> {
    // From another thread it would have to take the main thread's place.
    if sched::current_id() != lx.leader {
        return Err(-EAGAIN);
    }
    let root = s.root;
    let p = cstr(lx, root, a[0], fs::MAX_PATH as u64 + 1)?;
    // Its memory is not there any more when the new program is filled.
    let mut called = [0u8; fs::MAX_PATH + 1];
    let called = &mut called[..p.len()];
    called.copy_from_slice(p);
    let p: &[u8] = called;
    let mut script = Script::NONE;
    let (path, img) = program(lx.view, &s.cwd, p, &mut script)?;
    let ps = path.as_str();
    // SAFETY: see ARGS.
    let buf = unsafe { &mut *addr_of_mut!(ARGS) };
    let mut used = 0;
    let mut argv = [(0, 0); ARGC_MAX];
    let mut envp = [(0, 0); ARGC_MAX];
    let argc = strings(lx, root, a[1], buf, &mut used, &mut argv)?;
    let envc = strings(lx, root, a[2], buf, &mut used, &mut envp)?;
    let buf: &[u8] = buf;
    let mut args: [&[u8]; ARGC_MAX] = [b""; ARGC_MAX];
    let mut env: [&[u8]; ARGC_MAX] = [b""; ARGC_MAX];
    for i in 0..argc {
        args[i] = &buf[argv[i].0..argv[i].0 + argv[i].1];
    }
    for i in 0..envc {
        env[i] = &buf[envp[i].0..envp[i].0 + envp[i].1];
    }
    let argc = script.args(p, &mut args, argc)?;
    let new = super::load_args(&path, &img, &s.cwd, &args[..argc], &env[..envc], lx.view).map_err(|e| match e {
        LoadError::OutOfMemory => -ENOMEM,
        LoadError::ReadError => -ENOEXEC,
    })?;
    // No way back from here: the old program goes.
    // SAFETY: made by `load_args`.
    let nlx = unsafe { &mut *(new.linux as *mut Lx) };
    // SAFETY: two distinct `Lx`; copied in place (too big for the stack).
    unsafe { core::ptr::copy_nonoverlapping(core::ptr::addr_of!(lx.fds), core::ptr::addr_of_mut!(nlx.fds), 1) };
    nlx.fds.close_on_exec();
    super::signal::exec(lx, nlx);
    super::io::collect();
    nlx.leader = lx.leader;
    nlx.group = lx.group;
    clear_tid()[sched::current_slot()] = 0;
    sched::stop_siblings(s.linux, Outcome::Stopped);
    let name = ps.rsplit('/').next().unwrap_or(ps);
    let old = sched::replace_space(new, name);
    if super::release(old.linux) {
        process::destroy(&old);
    }
    // An i386 program runs in compatibility mode, any other in 64-bit mode.
    let cs = if new.compat { crate::arch::gdt::USER_CODE32 } else { crate::arch::gdt::USER_CODE } as u64;
    *r = Regs { rip: new.entry, cs, rflags: 0x202, rsp: new.start_rsp, ss: crate::arch::gdt::USER_DATA as u64, ..ZERO };
    Ok(0)
}

const ZERO: Regs = Regs {
    r15: 0, r14: 0, r13: 0, r12: 0, r11: 0, r10: 0, r9: 0, r8: 0, rbp: 0, rdi: 0, rsi: 0, rdx: 0, rcx: 0,
    rbx: 0, rax: 0, rip: 0, cs: 0, rflags: 0, rsp: 0, ss: 0,
};

/// The `wait4` status of a child that ended with `o`.
fn status(o: Outcome) -> (u32, bool) {
    match o {
        Outcome::Exited(c) => (((c & 0xff) as u32) << 8, true),
        Outcome::Crashed { name: "invalid opcode", .. } => (4, false),
        Outcome::Crashed { name: "divide error", .. } => (8, false),
        Outcome::Crashed { .. } => (11, false),
        Outcome::OutOfMemory | Outcome::Stopped => (9, false),
        Outcome::Killed(sig) => (sig & 0x7f, false),
    }
}

pub fn getppid(lx: &Lx) -> i64 {
    sched::slot_of(lx.leader).map_or(1, sched::parent_id) as i64
}

/// What to wait for, as `wait4` says it: children that stopped or go on
/// too, and whether to wait at all.
const WNOHANG: u64 = 1;
const WSTOPPED: u64 = 2;
const WCONTINUED: u64 = 8;

/// Which children: any, this one, or those of a group.
#[derive(Clone, Copy)]
enum Which {
    Any,
    One(u32),
    Group(u32),
}

impl Which {
    fn has(self, slot: usize, id: u32) -> bool {
        match self {
            Which::Any => true,
            Which::One(i) => i == id,
            Which::Group(g) => match sched::linux_of(slot) {
                0 => gone(slot).is_some_and(|it| it.pgid == g),
                at => super::signal::lx_at(at).pgid == g,
            },
        }
    }
}

/// What happened to the child `reap` found: its `wait4` status, and
/// SIGCHLD's code for it and what it says with it.
struct News {
    id: u32,
    status: u32,
    code: i32,
    value: i32,
}

fn reap(lx: &Lx, which: Which, options: u64) -> Result<Option<News>, i64> {
    let mut block = false;
    loop {
        match sched::wait_child(lx.leader, &|slot, id| which.has(slot, id), block) {
            WaitChild::Done(id, o) => {
                let (status, exited) = status(o);
                let (code, value) = if exited { (CLD_EXITED, status >> 8) } else { (CLD_KILLED, status) };
                return Ok(Some(News { id, status, code, value: value as i32 }));
            }
            WaitChild::NoChild => return Err(-ECHILD),
            WaitChild::Running | WaitChild::Blocked => {}
        }
        let me = sched::slot_of(lx.leader);
        for (_, c) in super::all_mut() {
            let goes_on = c.told == GOES_ON;
            if c.told == 0 || options & if goes_on { WCONTINUED } else { WSTOPPED } == 0 {
                continue;
            }
            let slot = sched::slot_of(c.leader);
            if slot.map(sched::parent_slot) != me || !slot.is_some_and(|s| which.has(s, c.leader)) {
                continue;
            }
            let sig = core::mem::take(&mut c.told) as u32;
            return Ok(Some(if goes_on {
                News { id: c.leader, status: 0xFFFF, code: CLD_CONTINUED, value: SIGCONT as i32 }
            } else {
                News { id: c.leader, status: sig << 8 | 0x7F, code: CLD_STOPPED, value: sig as i32 }
            }));
        }
        if options & WNOHANG != 0 {
            return Ok(None);
        }
        if super::signal::interrupted() {
            return Err(-EINTR);
        }
        block = true;
    }
}

/// `setpgid(pid, pgid)`: a process, or a child of it, joins a group of its
/// session, or starts one.
pub fn setpgid(lx: &mut Lx, pid: u64, pgid: u64) -> Result<i64, i64> {
    let (pid, pgid) = (pid as i32, pgid as i32);
    if pgid < 0 {
        return Err(-EINVAL);
    }
    let pid = if pid == 0 { lx.leader } else { pid as u32 };
    let pgid = if pgid == 0 { pid } else { pgid as u32 };
    let slot = sched::slot_of(pid).or_else(|| (0..MAX_TASKS).find(|&s| sched::ended_id(s) == Some(pid))).ok_or(-ESRCH)?;
    if pid != lx.leader && Some(sched::parent_slot(slot)) != sched::slot_of(lx.leader) {
        return Err(-ESRCH);
    }
    let (sid, group) = match sched::linux_of(slot) {
        0 => gone(slot).map(|it| (it.sid, &mut it.pgid)).ok_or(-ESRCH)?,
        at => {
            let it = super::signal::lx_at(at);
            (it.sid, &mut it.pgid)
        }
    };
    if sid != lx.sid || sid == pid || pgid != pid && !super::signal::in_session(pgid, lx.sid) {
        return Err(-EPERM);
    }
    *group = pgid;
    Ok(0)
}

/// `setsid`: a session of its own, with no terminal.
pub fn setsid(lx: &mut Lx) -> Result<i64, i64> {
    if super::all().any(|l| l.pgid == lx.leader) {
        return Err(-EPERM);
    }
    (lx.sid, lx.pgid, lx.tty) = (lx.leader, lx.leader, (0, 0));
    Ok(lx.leader as i64)
}

/// `getsid` and `getpgid`, of itself or of a program jsh started with it.
pub fn group_of(lx: &Lx, pid: u64, session: bool) -> Result<i64, i64> {
    let of = |l: &Lx| if session { l.sid } else { l.pgid } as i64;
    if pid == 0 {
        return Ok(of(lx));
    }
    super::all().find(|l| l.leader == pid as u32 && l.group == lx.group).map(of).ok_or(-ESRCH)
}

pub fn wait4(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    let which = match a[0] as i32 {
        -1 => Which::Any,
        0 => Which::Group(lx.pgid),
        pid @ 1.. => Which::One(pid as u32),
        group => Which::Group(group.unsigned_abs()),
    };
    if a[1] != 0 {
        user(lx, root, a[1], 4, true).ok_or(-EFAULT)?;
    }
    if a[3] != 0 {
        user(lx, root, a[3], 144, true).ok_or(-EFAULT)?.fill(0);
    }
    let Some(news) = reap(lx, which, a[2])? else { return Ok(0) };
    if a[1] != 0 {
        put_u32(lx, root, a[1], news.status)?;
    }
    Ok(news.id as i64)
}

pub fn waitid(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    let which = match a[0] {
        0 => Which::Any,
        1 => Which::One(a[1] as u32),
        2 => Which::Group(if a[1] == 0 { lx.pgid } else { a[1] as u32 }),
        _ => return Err(-EINVAL),
    };
    if a[3] & 4 == 0 {
        // shortcut: waiting for stops alone is refused; `reap` can skip
        // those that ended if a program asks.
        return Err(-EINVAL);
    }
    if a[2] != 0 {
        user(lx, root, a[2], 128, true).ok_or(-EFAULT)?.fill(0);
    }
    let Some(news) = reap(lx, which, a[3])? else { return Ok(0) };
    if a[2] != 0 {
        let info = user(lx, root, a[2], 128, true).ok_or(-EFAULT)?;
        info[0..4].copy_from_slice(&17u32.to_le_bytes()); // SIGCHLD
        info[8..12].copy_from_slice(&news.code.to_le_bytes());
        info[16..20].copy_from_slice(&news.id.to_le_bytes());
        info[20..24].copy_from_slice(&abi::UID.to_le_bytes());
        info[24..28].copy_from_slice(&news.value.to_le_bytes());
    }
    Ok(0)
}
