//! Threads and processes of Linux programs: `clone`, `fork`, `execve`,
//! `exit`, and `futex`, which threads wait on.
//!
//! A thread is a jinxed task sharing its program's page tables and `Lx`. A
//! forked process shares its parent's pages; each is copied when one of
//! them writes it (`memory::paging`: `share_page`, `own_page`).

use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicU32, Ordering::SeqCst};

use jinxed::fs::{self, Path};
use jinxed::linux::abi::{self, E2BIG, EACCES, EAGAIN, EFAULT, EINTR, EINVAL, EDEADLK, EMFILE, ENOEXEC, ENOMEM, ENOSYS, EPERM, ESRCH, ETIMEDOUT};
use jinxed::linux::elf;
use jinxed::linux::fds::Fd;
use jinxed::linux::jobs::RLIMIT_NPROC;
use jinxed::linux::view::View;
use jinxed::linux::{page_down, MAX_PAGES, PAGE};
use jinxed::memory::paging::PageTables;
use jinxed::tasks::{Outcome, MAX_TASKS};

use super::mem::{self, bytes, cstr, user};
use super::Lx;
use crate::arch::syscall64::Regs;
use crate::process::{self, Identity, LoadError, Space};
use crate::sched::{self, SpawnError};

/// Tasks a program kept apart may have, with its threads: it leaves some to
/// the others. A browser has 300 with a few pages.
fn apart_tasks() -> usize {
    sched::most() * 5 / 8
}
const CLONE_VM: u64 = 0x100;
const CLONE_FS: u64 = 0x200;
const CLONE_SIGHAND: u64 = 0x800;
const CLONE_PIDFD: u64 = 0x1000;
const CLONE_VFORK: u64 = 0x4000;
/// What `vfork` is as a `clone`, with SIGCHLD at the end.
pub const VFORK: u64 = CLONE_VM | CLONE_VFORK | 17;
const CLONE_PARENT: u64 = 0x8000;
const CLONE_NEWNS: u64 = 0x2_0000;
const CLONE_THREAD: u64 = 0x1_0000;
const CLONE_SETTLS: u64 = 0x8_0000;
const CLONE_PARENT_SETTID: u64 = 0x10_0000;
const CLONE_CHILD_CLEARTID: u64 = 0x20_0000;
const CLONE_CHILD_SETTID: u64 = 0x100_0000;
/// CLONE_NEWNS, NEWCGROUP, NEWUTS, NEWIPC, NEWUSER, NEWPID, NEWNET: worlds of
/// its own. There are none, and a sandbox must hear so: arcane keeps programs
/// apart itself (`View`, seccomp).
const CLONE_NEW: u64 = 0x7e02_0000;

/// A thread waiting in `futex`: the key of its word (`NO_KEY`: none), and
/// its bit set.
#[derive(Clone, Copy)]
struct Waiter {
    key: (u64, u64),
    bits: u32,
    /// It waits to have the lock at `key` (FUTEX_LOCK_PI): who gives it up
    /// hands it over.
    lock: bool,
}

const NO_KEY: (u64, u64) = (0, 0);
const NOBODY: Waiter = Waiter { key: NO_KEY, bits: 0, lock: false };

/// By task slot.
static mut WAITERS: [Waiter; MAX_TASKS] = [NOBODY; MAX_TASKS];
/// Where each thread wants 0 written when it ends (`CLONE_CHILD_CLEARTID`,
/// `set_tid_address`), by slot.
static mut CLEAR_TID: [u64; MAX_TASKS] = [0; MAX_TASKS];
/// Where each thread keeps the list of the locks it has that others must get
/// when it dies (`set_robust_list`), by slot.
static mut ROBUST: [u64; MAX_TASKS] = [0; MAX_TASKS];
/// Most locks looked at in one list (as Linux: it may be a ring).
const ROBUST_MAX: usize = 2048;

/// In the word of such a lock, and of one with FUTEX_LOCK_PI: someone waits;
/// its owner died; and the owner's id.
const WAITERS_BIT: u32 = 1 << 31;
const OWNER_DIED: u32 = 1 << 30;
const TID: u32 = OWNER_DIED - 1;

fn robust() -> &'static mut [u64; MAX_TASKS] {
    // SAFETY: jinxed runs one task at a time.
    unsafe { &mut *addr_of_mut!(ROBUST) }
}

pub fn set_robust_list(at: u64) -> i64 {
    robust()[sched::current_slot()] = at;
    0
}

/// `get_robust_list(id, *head, *len)`: of its own threads.
pub fn robust_list(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    let slot = if a[0] as i32 == 0 { sched::current_slot() } else { sched::slot_of(a[0] as u32).ok_or(-ESRCH)? };
    if sched::linux_of(slot) != sched::linux_of(sched::current_slot()) {
        return Err(-EPERM);
    }
    for (at, v) in [(a[1], robust()[slot]), (a[2], 24)] {
        user(lx, root, at, 8, true).ok_or(-EFAULT)?.copy_from_slice(&v.to_le_bytes());
    }
    Ok(0)
}

/// The thread in `slot` ends (its memory is still there, but maybe not the
/// one the CPU has now): the locks in its list are marked, and who waits for
/// one is woken.
pub fn leave_locks(slot: usize, root: u64) {
    let head = core::mem::take(&mut robust()[slot]);
    if head == 0 {
        return;
    }
    let lx = super::signal::lx_at(sched::linux_of(slot));
    // Only what is in memory now: a lock it has, it wrote.
    let copy = |lx: &mut Lx, at: u64, b: &mut [u8], write: bool| {
        let last = at.checked_add(b.len() as u64 - 1);
        last.is_some_and(|l| super::mem::mapped(root, page_down(at)) && super::mem::mapped(root, page_down(l))) && super::mem::other(lx, root, at, b, write, false) == b.len()
    };
    let word = |lx: &mut Lx, at: u64| {
        let mut b = [0; 8];
        copy(lx, at, &mut b, false).then(|| u64::from_le_bytes(b))
    };
    let (Some(first), Some(offset), Some(pending)) = (word(lx, head), word(lx, head.wrapping_add(8)), word(lx, head.wrapping_add(16))) else { return };
    let id = sched::id_of(slot);
    let leave = |lx: &mut Lx, entry: u64, waiting: bool| {
        // (Bit 0 of an entry: a lock of FUTEX_LOCK_PI.)
        let at = (entry & !1).wrapping_add(offset);
        let mut b = [0; 4];
        if at % 4 != 0 || !copy(lx, at, &mut b, false) {
            return;
        }
        let v = u32::from_le_bytes(b);
        let key = key(lx, root, at, false);
        if v & TID != id {
            // It died between giving it up and waking the next.
            if waiting && v == 0 && entry & 1 == 0 {
                wake(key, 1, !0);
            }
            return;
        }
        let new = if entry & 1 != 0 { next_owner(key, OWNER_DIED) } else { v & WAITERS_BIT | OWNER_DIED };
        copy(lx, at, &mut new.to_le_bytes(), true);
        if entry & 1 == 0 && v & WAITERS_BIT != 0 {
            wake(key, 1, !0);
        }
    };
    let mut entry = first;
    for _ in 0..ROBUST_MAX {
        if entry & !1 == head || entry & !1 == 0 {
            break;
        }
        // Read before: who is woken may take it out.
        let next = word(lx, entry & !1);
        if entry & !1 != pending & !1 {
            leave(lx, entry, false);
        }
        let Some(next) = next else { break };
        entry = next;
    }
    if pending & !1 != 0 {
        leave(lx, pending, true);
    }
}

/// The lock at `key` goes to the first who waits for it, if one does: the
/// word it has then.
fn next_owner(key: (u64, u64), marks: u32) -> u32 {
    let mut all = waiters().iter_mut().enumerate().filter(|(_, w)| w.key == key && w.lock);
    let Some((slot, w)) = all.next() else { return marks };
    let more = all.next().is_some();
    *w = NOBODY;
    sched::wake_slot(slot);
    sched::id_of(slot) | marks | if more { WAITERS_BIT } else { 0 }
}

fn waiters() -> &'static mut [Waiter; MAX_TASKS] {
    unsafe { &mut *addr_of_mut!(WAITERS) }
}

fn clear_tid() -> &'static mut [u64; MAX_TASKS] {
    unsafe { &mut *addr_of_mut!(CLEAR_TID) }
}

pub fn ended(slot: usize) {
    waiters()[slot] = NOBODY;
    clear_tid()[slot] = 0;
    robust()[slot] = 0;
}

pub fn set_tid_address(at: u64) -> i64 {
    clear_tid()[sched::current_slot()] = at;
    sched::current_id() as i64
}

fn put_u32(lx: &mut Lx, root: u64, at: u64, v: u32) -> Result<(), i64> {
    user(lx, root, at, 4, true).ok_or(-EFAULT)?.copy_from_slice(&v.to_le_bytes());
    Ok(())
}

/// The same if it is still `was`: the other CPUs' threads take and give up
/// a lock without a call.
fn swap_u32(lx: &mut Lx, root: u64, at: u64, was: u32, new: u32) -> Result<bool, i64> {
    let word = user(lx, root, at, 4, true).ok_or(-EFAULT)?.as_mut_ptr() as *mut u32;
    // SAFETY: just checked; the caller saw that it is aligned.
    let word = unsafe { AtomicU32::from_ptr(word) };
    Ok(word.compare_exchange(was, new, SeqCst, SeqCst).is_ok())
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
        if w.key == key && w.bits & bits != 0 && !w.lock {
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
        let at = user(lx, root, addr, 4, false).ok_or(-EFAULT)?.as_ptr() as *const u32;
        // SAFETY: just checked, and aligned. In one go: others write it.
        Ok(unsafe { at.read_volatile() })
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
            waiters()[me] = Waiter { key: key(lx, root, addr, private), bits, lock: false };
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
            if (val as i32) < 0 || (a[3] as i32) < 0 {
                return Err(-EINVAL);
            }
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
                if w.key == from && !w.lock {
                    w.key = to;
                    moved += 1;
                }
            }
            Ok(woken + if op == 4 { moved as i64 } else { 0 })
        }
        // LOCK_PI (until a clock time), TRYLOCK_PI, LOCK_PI2 (until a time of
        // the one that always goes on). Nobody has a priority here: the lock
        // goes to who waits in turn.
        6 | 8 | 13 => {
            let until = match a[3] {
                at if at != 0 && op != 8 => {
                    let b: [u8; 16] = user(lx, root, at, 16, false).ok_or(-EFAULT)?.try_into().unwrap();
                    let clock = if op == 6 || a[1] & 256 != 0 { super::misc::real_ns() } else { sched::now_ms() * 1_000_000 };
                    let ns = abi::read_timespec(&b).ok_or(-EINVAL)?.saturating_sub(clock);
                    Some(sched::now_ms().saturating_add(ns.div_ceil(1_000_000)))
                }
                _ => None,
            };
            let id = sched::current_id();
            let key = key(lx, root, addr, private);
            // Again if its word changed meanwhile (jinxed's other work gets its
            // turn: a program can go on changing it).
            loop {
                let was = word(lx)?;
                if was & TID == 0 {
                    let more = waiters().iter().any(|w| w.key == key && w.lock);
                    if swap_u32(lx, root, addr, was, id | was & OWNER_DIED | if more { WAITERS_BIT } else { 0 })? {
                        return Ok(0);
                    }
                } else if was & TID == id {
                    return Err(-EDEADLK);
                } else if op == 8 {
                    return Err(-EAGAIN);
                } else if sched::slot_of(was & TID).is_none() {
                    // It may have given it up and ended just now.
                    if word(lx)? == was {
                        return Err(-ESRCH);
                    }
                } else if swap_u32(lx, root, addr, was, was | WAITERS_BIT)? {
                    break;
                }
                if super::signal::killed(sched::current_slot()) {
                    return Err(-EINTR);
                }
                sched::yield_now();
            }
            let me = sched::current_slot();
            waiters()[me] = Waiter { key, bits: 0, lock: true };
            sched::block(until);
            if waiters()[me].key != NO_KEY {
                waiters()[me] = NOBODY;
                // (EINTR: the C library asks again.)
                return Err(if until.is_some_and(|u| u <= sched::now_ms()) { -ETIMEDOUT } else { -EINTR });
            }
            Ok(0)
        }
        // UNLOCK_PI
        7 => {
            if word(lx)? & TID != sched::current_id() {
                return Err(-EPERM);
            }
            user(lx, root, addr, 4, true).ok_or(-EFAULT)?;
            let new = next_owner(key(lx, root, addr, private), 0);
            put_u32(lx, root, addr, new)?;
            Ok(0)
        }
        // shortcut: no FUTEX_WAIT_REQUEUE_PI, which glibc's conditions
        // stopped using; add it for a program that calls it itself.
        _ => Err(-ENOSYS),
    }
}

/// `unshare`: a program's tables of files and its folder are its threads'
/// only, never another program's.
pub fn unshare(lx: &Lx, flags: u64) -> Result<i64, i64> {
    const FS: u64 = 0x200;
    const FILES: u64 = 0x400;
    const SYSVSEM: u64 = 0x4_0000;
    match flags {
        f if f & CLONE_NEW != 0 => Err(-EPERM),
        f if f & !(FS | FILES | SYSVSEM) != 0 || f != 0 && lx.users > 1 => Err(-EINVAL),
        _ => Ok(0),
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

/// Are there as many Linux threads (all one user's) as the program's
/// RLIMIT_NPROC lets it have?
fn crowded(lx: &Lx) -> bool {
    let most = super::jobs::of(lx).limits[RLIMIT_NPROC][0];
    most < MAX_TASKS as u64 && (1..MAX_TASKS).filter(|&s| sched::linux_of(s) != 0).count() as u64 >= most
}

/// `clone`; with CLONE_PIDFD, a file for the new process goes to `pidfd`.
pub fn clone(s: &mut Space, lx: &mut Lx, r: &Regs, a: [u64; 6], pidfd: u64) -> Result<i64, i64> {
    let (flags, stack, ptid, ctid, tls) = (a[0], a[1], a[2], a[3], a[4]);
    if flags & CLONE_SIGHAND != 0 && flags & CLONE_VM == 0 || flags & CLONE_THREAD != 0 && flags & CLONE_SIGHAND == 0 || flags & (CLONE_FS | CLONE_NEWNS) == CLONE_FS | CLONE_NEWNS {
        return Err(-EINVAL);
    }
    if flags & CLONE_NEW != 0 {
        return Err(-EPERM);
    }
    // FS must hold a user address: jinxed loads it at every switch.
    if flags & CLONE_SETTLS != 0 && tls >= 0x8000_0000_0000 {
        return Err(-EINVAL);
    }
    if flags & CLONE_PARENT_SETTID != 0 {
        user(lx, s.root, ptid, 4, true).ok_or(-EFAULT)?;
    }
    if lx.view.is_some() && sched::group_size(sched::current_group()) >= apart_tasks() {
        return Err(-EAGAIN);
    }
    if flags & CLONE_PIDFD != 0 {
        user(lx, s.root, pidfd, 4, true).ok_or(-EFAULT)?;
        if flags & CLONE_THREAD != 0 || (flags & CLONE_PARENT_SETTID != 0 && pidfd == ptid) {
            return Err(-EINVAL);
        }
        // Room for it, looked for before there is a child.
        let n = lx.fds.open(Fd::Null, true).ok_or(-EMFILE)?;
        lx.fds.close(n);
    }
    if flags & CLONE_THREAD == 0 {
        // A new process, even with CLONE_VM (vfork, posix_spawn): a copy.
        let tls = (flags & CLONE_SETTLS != 0).then_some(tls);
        let id = fork(s, lx, r, stack, if flags & CLONE_CHILD_CLEARTID != 0 { ctid } else { 0 }, tls, flags)?;
        // Its id in its own memory (that of the parent, with CLONE_VM). It
        // did not run yet; what can't be written is left, as on Linux.
        let child = sched::slot_of(id as u32).map(sched::linux_of).unwrap_or(0);
        if let Some(root) = sched::root_of(child) {
            for (flag, at) in [(CLONE_CHILD_SETTID, ctid), (CLONE_PARENT_SETTID | CLONE_VM, ptid)] {
                if flags & flag == flag {
                    super::mem::other(super::signal::lx_at(child), root, at, &mut (id as u32).to_le_bytes(), true, false);
                }
            }
        }
        if flags & CLONE_PARENT_SETTID != 0 {
            put_u32(lx, s.root, ptid, id as u32)?;
        }
        if flags & CLONE_PIDFD != 0 {
            let n = lx.fds.open(Fd::Pid { id: id as u32, nonblock: false }, true).ok_or(-EMFILE)?;
            put_u32(lx, s.root, pidfd, n as u32)?;
        }
        if flags & CLONE_VFORK != 0 {
            lend(id as u32, flags & CLONE_VM != 0 && lx.users == 1);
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
    if crowded(lx) {
        return Err(-EAGAIN);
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
    super::jobs::started(slot, sched::current_slot());
    super::ptrace::born(slot, true, flags);
    Ok(id as i64)
}

/// By slot: who waits (`vfork`) till the program there becomes another one or
/// ends, and whether it then gets back the memory it lent.
static mut LENT: [(u32, bool); MAX_TASKS] = [(0, false); MAX_TASKS];

fn lent() -> &'static mut [(u32, bool); MAX_TASKS] {
    // SAFETY: jinxed runs one task at a time.
    unsafe { &mut *addr_of_mut!(LENT) }
}

/// The running thread waits for its new child as `vfork` does. The child has
/// a copy of its memory: what it writes there comes back (`give_back`), as
/// `posix_spawn` counts on to say why a program did not start.
/// shortcut: not to a program with more threads, which wrote meanwhile;
/// share the page tables if one must see it.
fn lend(child: u32, shared: bool) {
    let me = sched::current_slot();
    // Its tracer hears of the child only once this call ends.
    if super::ptrace::traced(me) {
        return;
    }
    let Some(slot) = sched::slot_of(child) else { return };
    let id = sched::current_id();
    lent()[slot] = (id, shared);
    while lent()[slot].0 == id && !super::signal::killed(me) {
        sched::block(None);
    }
}

/// The program in `slot` (memory still there, at `root`) ends or becomes
/// another one: who waits for that goes on, with what it wrote.
pub fn give_back(slot: usize, root: u64) {
    let (parent, shared) = core::mem::take(&mut lent()[slot]);
    let Some(to) = sched::slot_of(parent).filter(|_| parent != 0) else { return };
    if let Some(space) = sched::space_of(to).filter(|_| shared) {
        mem::written(super::signal::lx_at(sched::linux_of(slot)), root, super::signal::lx_at(space.linux), space.root);
    }
    sched::wake_slot(to);
}

/// `clone3(args, size)`, as glibc starts threads: `clone` with the
/// arguments in a `struct clone_args` (the stack given by its base and
/// size). Nothing past `tls` is taken (no set_tid or cgroup).
pub fn clone3(s: &mut Space, lx: &mut Lx, r: &Regs, a: [u64; 6]) -> Result<i64, i64> {
    if a[1] < 64 || a[1] > 4096 {
        return Err(-EINVAL);
    }
    let more = user(lx, s.root, a[0], a[1], false).ok_or(-EFAULT)?[64..].iter().any(|&x| x != 0);
    let b: [u8; 64] = bytes(lx, s.root, a[0]).ok_or(-EFAULT)?;
    let w = |k: usize| u64::from_le_bytes(b[k * 8..k * 8 + 8].try_into().unwrap());
    let (flags, child_tid, parent_tid, exit_signal, stack, stack_size, tls) = (w(0), w(2), w(3), w(4), w(5), w(6), w(7));
    // What it asks past what jinxed keeps must be zero.
    let pidfd = w(1);
    if more || exit_signal > 64 || flags & 0xff != 0 {
        return Err(-EINVAL);
    }
    if (stack == 0) != (stack_size == 0) {
        return Err(-EINVAL);
    }
    let top = if stack == 0 { 0 } else { stack.checked_add(stack_size).ok_or(-EINVAL)? };
    clone(s, lx, r, [flags | exit_signal, top, parent_tid, child_tid, tls, 0], pidfd)
}

/// A new process: a copy of the calling one.
/// The copy goes on with stack `stack` (0: the caller's). `flags`: `clone`'s.
pub fn fork(s: &mut Space, lx: &mut Lx, r: &Regs, stack: u64, ctid: u64, tls: Option<u64>, flags: u64) -> Result<i64, i64> {
    if crowded(lx) {
        return Err(-EAGAIN);
    }
    let mut leader = sched::slot_of(lx.leader).ok_or(-EAGAIN)?;
    if flags & CLONE_PARENT != 0 {
        // Its brother then. (Only among Linux programs: others wait for none.)
        leader = sched::parent_slot(leader);
        if sched::linux_of(leader) == 0 {
            return Err(-EINVAL);
        }
    }
    let at = super::new_lx(&lx.exe, &lx.cwd).ok_or(-EAGAIN)?;
    // SAFETY: a fresh `Lx` of the pool; `lx` is another one.
    let child = unsafe { &mut *(at as *mut Lx) };
    unsafe { core::ptr::copy_nonoverlapping(lx as *const Lx, child as *mut Lx, 1) };
    child.users = 1;
    child.leader = 0;
    (child.pages, child.shown) = (0, 0);
    // Nothing waits for the child yet, and timers are not inherited.
    child.pending = jinxed::linux::pending::Pending::NONE;
    child.stopped = false;
    child.itimers = [(0, 0); 3];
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
            super::jobs::started(slot, sched::slot_of(lx.leader).unwrap_or(leader));
            super::ptrace::born(slot, false, flags);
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
    crate::cpus::flush(from_root);
    done
}

const ARGC_MAX: usize = jinxed::linux::stack::MAX_STRINGS;

/// What a program kept apart starts with (`keep`). jinxed runs one call at a
/// time and none of this waits, so one buffer is enough.
static mut ARGS: [u8; 32 << 10] = [0; 32 << 10];

/// Arguments of `execve` while the old program goes, in frames of their own.
struct Room<'a> {
    argv: [(usize, usize); ARGC_MAX],
    envp: [(usize, usize); ARGC_MAX],
    args: [&'a [u8]; ARGC_MAX],
    env: [&'a [u8]; ARGC_MAX],
    /// The arguments and the environment.
    text: [u8; 256 << 10],
}

struct Taken(u64);

impl Taken {
    const FRAMES: u64 = (size_of::<Room<'static>>() as u64).div_ceil(PAGE);

    fn new() -> Option<Taken> {
        process::frames().alloc_big(Self::FRAMES).map(Taken)
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        process::frames().free_contiguous(self.0, Self::FRAMES);
    }
}
static mut HEAD: [u8; 1024] = [0; 1024];

/// Copies the strings of the list at `list` (ends with a null pointer)
/// into `buf` from `used`; returns where each is.
fn strings(lx: &mut Lx, root: u64, list: u64, buf: &mut [u8], used: &mut usize, out: &mut [(usize, usize)]) -> Result<usize, i64> {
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
        let n = cstr(lx, root, p, &mut buf[*used..]).map_err(|e| if e == -EFAULT { e } else { -E2BIG })?.len();
        *slot = (*used, n);
        *used += n;
    }
    Err(-E2BIG)
}

/// `text`, kept where a new program can be filled from it: the next call
/// of this writes over it.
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
    let path = match super::files::linux_path(view, cwd, p, true)? {
        abi::Target::Arcane(p) => p,
        // Named by a file it has open (`fexecve`).
        abi::Target::Made(p) if jinxed::linux::procfs::is_fd(p.as_str()) => match super::procfs::fd(p.as_str())? {
            Fd::File { open } => super::opens::get(open).path,
            _ => return Err(-EACCES),
        },
        _ => return Err(-EACCES),
    };
    let ps = path.as_str();
    if fs::is_private(ps) {
        return Err(-EACCES);
    }
    let info = process::files().info(ps).map_err(super::files::errno)?;
    if info.kind == jfs::Kind::Folder {
        return Err(-EACCES);
    }
    super::attrs::may(&path, 1)?;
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

pub fn execve(s: &mut Space, lx: &mut Lx, r: &mut Regs, dirfd: i64, a: [u64; 6]) -> Result<i64, i64> {
    // From another thread it would have to take the main thread's place.
    if sched::current_id() != lx.leader {
        return Err(-EAGAIN);
    }
    if a[3] & !(abi::AT_EMPTY_PATH | abi::AT_SYMLINK_NOFOLLOW) != 0 {
        return Err(-EINVAL);
    }
    let root = s.root;
    let mut called = [0u8; fs::MAX_PATH + 1];
    let mut p = cstr(lx, root, a[0], &mut called)?;
    let (mut from, open) = (s.cwd, if a[3] & abi::AT_EMPTY_PATH != 0 && p.is_empty() { lx.fds.get(dirfd).copied() } else { None });
    let its = if let Some(Fd::File { open }) = open { Some(jinxed::linux::view::shown(lx.view, super::opens::get(open).path.as_str())) } else { None };
    if let Some(its) = &its {
        // The file `dirfd` is.
        p = its.as_str().as_bytes();
    } else {
        from = super::files::base(s, lx, dirfd, p)?;
    }
    if a[3] & abi::AT_SYMLINK_NOFOLLOW != 0 {
        if let abi::Target::Arcane(l) = super::files::linux_path(lx.view, &from, p, false)? {
            if process::files().info(l.as_str()).is_ok_and(|i| i.kind == jfs::Kind::Link) {
                return Err(-abi::ELOOP);
            }
        }
    }
    let mut script = Script::NONE;
    let (path, img) = program(lx.view, &from, p, &mut script)?;
    let ps = path.as_str();
    let taken = Taken::new().ok_or(-ENOMEM)?;
    // SAFETY: frames of its own till `taken` goes, at the end of this; every
    // value of its fields but the slices is one, and those are written here
    // before they are used.
    let room = unsafe {
        let room = process::frame_ptr(taken.0) as *mut Room;
        addr_of_mut!((*room).argv).write_bytes(0, 1);
        addr_of_mut!((*room).envp).write_bytes(0, 1);
        addr_of_mut!((*room).text).write_bytes(0, 1);
        for i in 0..ARGC_MAX {
            addr_of_mut!((*room).args[i]).write(b"");
            addr_of_mut!((*room).env[i]).write(b"");
        }
        &mut *room
    };
    let mut used = 0;
    let mut argc = strings(lx, root, a[1], &mut room.text, &mut used, &mut room.argv)?;
    let envc = strings(lx, root, a[2], &mut room.text, &mut used, &mut room.envp)?;
    if argc == 0 {
        // As Linux: an empty name, for the many that count on one.
        argc = 1;
    }
    let (args, env, buf) = (&mut room.args, &mut room.env, &room.text);
    for (list, spans) in [(&mut args[..argc], &room.argv), (&mut env[..envc], &room.envp)] {
        for (s, &(at, len)) in list.iter_mut().zip(spans) {
            *s = &buf[at..at + len];
        }
    }
    let argc = script.args(p, args, argc)?;
    let new = super::load_args(&path, &img, &s.cwd, &args[..argc], &env[..envc], lx.view, lx.persona).map_err(|e| match e {
        LoadError::OutOfMemory => -ENOMEM,
        LoadError::ReadError => -ENOEXEC,
    })?;
    // No way back from here: the old program goes.
    // SAFETY: made by `load_args`.
    let nlx = unsafe { &mut *(new.linux as *mut Lx) };
    // SAFETY: two distinct `Lx`; copied in place (too big for the stack).
    unsafe { core::ptr::copy_nonoverlapping(core::ptr::addr_of!(lx.fds), core::ptr::addr_of_mut!(nlx.fds), 1) };
    super::locks::exec(lx);
    give_back(sched::current_slot(), root);
    nlx.fds.close_on_exec();
    super::signal::exec(lx, nlx);
    super::io::collect();
    nlx.leader = lx.leader;
    nlx.group = lx.group;
    nlx.oom_score_adj = lx.oom_score_adj;
    super::jobs::exec(nlx);
    super::timers::exec(nlx.leader);
    clear_tid()[sched::current_slot()] = 0;
    sched::stop_siblings(s.linux, Outcome::Stopped);
    let name = ps.rsplit('/').next().unwrap_or(ps);
    let old = sched::replace_space(new, name);
    if super::release(old.linux) {
        process::destroy(&old);
    }
    // An i386 program runs in compatibility mode, any other in 64-bit mode.
    let cs = if new.compat { crate::arch::gdt::USER_CODE32 } else { crate::arch::gdt::USER_CODE } as u64;
    super::ptrace::execed();
    *r = Regs { rip: new.entry, cs, rflags: 0x202, rsp: new.start_rsp, ss: crate::arch::gdt::USER_DATA as u64, ..ZERO };
    Ok(0)
}

const ZERO: Regs = Regs {
    r15: 0, r14: 0, r13: 0, r12: 0, r11: 0, r10: 0, r9: 0, r8: 0, rbp: 0, rdi: 0, rsi: 0, rdx: 0, rcx: 0,
    rbx: 0, rax: 0, rip: 0, cs: 0, rflags: 0, rsp: 0, ss: 0,
};

/// The `wait4` status of a child that ended with `o`.
pub fn status(o: Outcome) -> u32 {
    match o {
        Outcome::Exited(c) => ((c & 0xff) as u32) << 8,
        Outcome::Crashed { name: "invalid opcode", .. } => 4,
        Outcome::Crashed { name: "divide error", .. } => 8,
        Outcome::Crashed { .. } => 11,
        Outcome::OutOfMemory | Outcome::Stopped => 9,
        Outcome::Killed(sig) => sig & 0x7f,
    }
}

pub fn getppid(lx: &Lx) -> i64 {
    sched::slot_of(lx.leader).map_or(1, sched::parent_id) as i64
}
