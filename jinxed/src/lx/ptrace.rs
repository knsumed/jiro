//! `ptrace`: one Linux program (strace, gdb) stops another at its calls and
//! signals, and reads and writes its registers and memory; and
//! `process_vm_readv`, `process_vm_writev`, `kcmp`.
//!
//! A traced thread stops on its way back to user mode (or before a call), on
//! its own kernel stack: its registers are there for the tracer. Who may
//! trace whom: a Linux program those jsh started with it (it may end them,
//! too), never across the walls of a program kept apart, and never an arcane
//! program.

use core::ptr::addr_of_mut;

use jinxed::linux::abi::*;
use jinxed::linux::fds::Fd;
use jinxed::linux::pending::{self as pend, Info};
use jinxed::linux::ptrace::*;
use jinxed::linux::signal::{self as sig, SIGKILL, SIGSTOP};
use jinxed::tasks::{Outcome, MAX_TASKS};

use super::mem::{self, user};
use super::{jobs, proc, signal, Lx};
use crate::arch::syscall64::Regs;
use crate::sched;

/// The flag that makes the CPU stop after an instruction.
const TF: u64 = 0x100;
const CLD_TRAPPED: i32 = 4;
const TRAP_BRKPT: i32 = 1;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Run {
    Free,
    /// To the next call, or the end of the one it is in.
    ToCall,
    Step,
}

/// What is kept of a thread for who traces it, by task slot.
#[derive(Clone, Copy)]
struct Tracee {
    /// Its tracer: the id of that program's main thread (0: nobody).
    by: u32,
    seized: bool,
    options: u32,
    run: Run,
    /// The `wait4` status it stopped with (0: it runs), and whether its
    /// tracer has it.
    stop: u32,
    told: bool,
    info: Info,
    /// Its registers, on its kernel stack, while it is stopped.
    regs: *mut Regs,
    /// The call it is in (`orig_rax`), what kind of stop at one this is
    /// (`syscall_info`), and the number that comes with an event.
    call: u64,
    op: u8,
    msg: u64,
    /// The signal it goes on with.
    signal: u32,
    /// An event to tell at the end of the call (0: none).
    event: u32,
    /// It should stop as soon as it can (PTRACE_INTERRUPT, or a new child).
    wanted: bool,
    /// Its program is stopped by a signal: it was told; it waits for the end
    /// of that (PTRACE_LISTEN).
    group_told: bool,
    listening: bool,
    /// jinxed set TF in its flags.
    stepping: bool,
}

const NONE: Tracee = Tracee {
    by: 0, seized: false, options: 0, run: Run::Free, stop: 0, told: false,
    info: Info { sig: 0, code: 0, pid: 0, uid: 0, status: 0, errno: 0 },
    regs: core::ptr::null_mut(), call: 0, op: 0, msg: 0, signal: 0, event: 0, wanted: false, group_told: false, listening: false, stepping: false,
};

static mut ALL: [Tracee; MAX_TASKS] = [NONE; MAX_TASKS];

/// A traced thread that ended, for a tracer that is not its parent.
#[derive(Clone, Copy)]
struct Over {
    by: u32,
    id: u32,
    pgid: u32,
    status: u32,
}

static mut OVER: [Over; MAX_TASKS] = [Over { by: 0, id: 0, pgid: 0, status: 0 }; MAX_TASKS];

fn of(slot: usize) -> &'static mut Tracee {
    // SAFETY: jinxed runs one task at a time, interrupts off in the kernel.
    unsafe { &mut (*addr_of_mut!(ALL))[slot] }
}

fn over() -> &'static mut [Over; MAX_TASKS] {
    // SAFETY: as above.
    unsafe { &mut *addr_of_mut!(OVER) }
}

fn me() -> &'static mut Tracee {
    of(sched::current_slot())
}

pub fn traced(slot: usize) -> bool {
    of(slot).by != 0
}

/// Is it stopped with its program, and its tracer not told yet?
pub fn unheard(slot: usize) -> bool {
    of(slot).by != 0 && !of(slot).group_told && !signal::killed(slot)
}

/// Who traces the task in `slot` (0: nobody).
pub fn tracer(slot: usize) -> u32 {
    of(slot).by
}

/// Must the call the task in `slot` waits in end, for its tracer?
pub fn wanted(slot: usize) -> bool {
    of(slot).by != 0 && of(slot).wanted
}

/// The running thread stops with `status` until its tracer lets it go on:
/// the signal it goes on with (0: none).
fn halt(r: &mut Regs, status: u32, info: Info) -> u32 {
    let slot = sched::current_slot();
    let t = of(slot);
    if core::mem::take(&mut t.stepping) {
        r.rflags &= !TF;
    }
    (t.stop, t.told, t.info, t.signal, t.regs) = (status, false, info, 0, r);
    tell(t.by, sched::current_id(), CLD_TRAPPED, status >> 8 & 0x7f);
    while of(slot).stop != 0 && !signal::killed(slot) {
        sched::block(None);
    }
    let t = of(slot);
    (t.stop, t.regs, t.op) = (0, core::ptr::null_mut(), 0);
    t.signal
}

/// SIGCHLD for the tracer `by`, and a look for its threads that wait.
fn tell(by: u32, id: u32, code: i32, status: u32) {
    if let Some(parent) = sched::slot_of(by) {
        sched::wake_parent(parent);
        signal::child_stopped(parent, Info { sig: pend::SIGCHLD, code, pid: id, uid: UID, status: status as i64, errno: 0 });
    }
}

fn trap(code: i32) -> Info {
    Info { sig: SIGTRAP, code, pid: sched::current_id(), uid: UID, ..Info::default() }
}

/// A stop at a call; a signal its tracer gives then is sent as any.
fn at_call(r: &mut Regs, op: u8) {
    let t = me();
    t.op = op;
    let n = SIGTRAP | if t.options & O_SYSGOOD != 0 { 0x80 } else { 0 };
    let sig = halt(r, stopped(n, 0), trap(n as i32));
    if sig != 0 {
        signal::raise(sig);
    }
}

/// The running thread makes call `n`: its tracer may want to see that, and
/// may have it make another one, or none (`None`).
pub fn enter(r: &mut Regs, n: u64) -> Option<u64> {
    let t = me();
    t.call = n;
    if t.by == 0 || t.run != Run::ToCall {
        return Some(n);
    }
    r.rax = -ENOSYS as u64;
    at_call(r, 1);
    // Killed while it was stopped: the call its tracer held back is not made.
    Some(me().call).filter(|n| *n as i32 != -1 && !signal::killed(sched::current_slot()))
}

/// A seccomp filter asks the tracer (`SECCOMP_RET_TRACE`): `Err`, the call
/// is not made. (Linux lets the tracer put another call in its place; here
/// it can only refuse it.)
pub fn seccomp_stop(r: &mut Regs, value: u64) -> Result<(), i64> {
    let t = me();
    if t.by == 0 || t.options & O_SECCOMP == 0 {
        return Err(-ENOSYS);
    }
    (t.op, t.msg) = (3, value);
    let n = t.call;
    r.rax = -ENOSYS as u64;
    let sig = halt(r, stopped(SIGTRAP, EVENT_SECCOMP), trap(SIGTRAP as i32));
    if sig != 0 {
        signal::raise(sig);
    }
    if me().call == n && !signal::killed(sched::current_slot()) { Ok(()) } else { Err(r.rax as i64) }
}

/// The call of the running thread is made (its answer in `r`): what it told
/// its tracer it did (a child, `execve`), and its end.
pub fn leave(r: &mut Regs) {
    let event = core::mem::take(&mut me().event);
    if me().by == 0 {
        return;
    }
    if event != 0 {
        let sig = halt(r, stopped(SIGTRAP, event), trap((event << 8 | SIGTRAP) as i32));
        if sig != 0 {
            signal::raise(sig);
        }
    }
    match me().run {
        _ if me().by == 0 => {}
        Run::ToCall => at_call(r, 2),
        Run::Step => {
            let sig = halt(r, stopped(SIGTRAP, 0), trap(TRAP_BRKPT));
            if sig != 0 {
                signal::raise(sig);
            }
        }
        Run::Free => {}
    }
}

/// The running thread is about to end with the `wait4` status `status`, by
/// its own call or a signal (not when another thread, or SIGKILL, ends it).
pub fn exiting(r: &mut Regs, status: u32) {
    let t = me();
    if t.by != 0 && t.options & O_EXIT != 0 {
        t.msg = status as u64;
        halt(r, stopped(SIGTRAP, EVENT_EXIT), trap((EVENT_EXIT << 8 | SIGTRAP) as i32));
    }
}

/// Signal `info` reaches the running thread: its tracer first, who may take
/// it away or give another.
pub fn signal(r: &mut Regs, info: Info) -> Option<Info> {
    let t = me();
    if t.by == 0 || info.sig == SIGKILL {
        return Some(info);
    }
    let by = t.by;
    match halt(r, stopped(info.sig, 0), info) {
        0 => None,
        // As its tracer wrote it (but for the number, which must be one), or
        // as it was if that one let go of it.
        s if s == info.sig => Some(Info { sig: s, ..if me().by != 0 { me().info } else { info } }),
        s => Some(Info { sig: s, code: pend::SI_USER, pid: by, uid: UID, ..Info::default() }),
    }
}

/// The running thread goes back to user mode: the stops its tracer asked
/// for, and that of its whole program (SIGSTOP). True if it stopped, and
/// more may wait for it now.
pub fn pause(r: &mut Regs, lx: &Lx) -> bool {
    let t = me();
    if t.by == 0 || signal::killed(sched::current_slot()) {
        return false;
    }
    if !lx.stopped {
        let was = core::mem::take(&mut t.group_told);
        t.wanted |= core::mem::take(&mut t.listening) && was;
        if !core::mem::take(&mut t.wanted) {
            return false;
        }
        halt(r, stopped(SIGTRAP, EVENT_STOP), trap((EVENT_STOP << 8 | SIGTRAP) as i32));
        return true;
    }
    t.wanted = false;
    if t.group_told {
        // Let go on by its tracer though its program is stopped, as on Linux
        // (or it listens: then it waits as the others do).
        if t.listening {
            signal::park(lx, || of(sched::current_slot()).listening);
            return true;
        }
        return false;
    }
    t.group_told = true;
    let event = if t.seized { EVENT_STOP } else { 0 };
    halt(r, stopped(SIGSTOP, event), Info { sig: SIGSTOP, code: (event << 8 | SIGTRAP) as i32, ..trap(0) });
    true
}

/// The running thread goes back to user mode now: one instruction, if its
/// tracer wants that.
pub fn arm(r: &mut Regs) {
    let t = me();
    if t.by != 0 && t.run == Run::Step {
        r.rflags |= TF;
        t.stepping = true;
    }
}

/// The running thread started the one in `slot` (`thread`: of its program):
/// its tracer may want that one, too.
pub fn born(slot: usize, thread: bool, flags: u64) {
    const CLONE_UNTRACED: u64 = 0x80_0000;
    let t = me();
    let (options, event) = if thread { (O_CLONE, EVENT_CLONE) } else { (O_FORK | O_VFORK, EVENT_FORK) };
    if t.by == 0 || t.options & options == 0 || flags & CLONE_UNTRACED != 0 {
        return;
    }
    (t.event, t.msg) = (event, sched::id_of(slot) as u64);
    let (by, seized, options) = (t.by, t.seized, t.options);
    *of(slot) = Tracee { by, seized, options, wanted: seized, ..NONE };
    if !seized {
        signal::send(sched::linux_of(slot), Some(slot), Info { sig: SIGSTOP, ..trap(0) }, false);
    }
}

/// The running program became another one (`execve`).
pub fn execed() {
    let t = me();
    if t.options & O_EXEC != 0 {
        (t.event, t.msg) = (EVENT_EXEC, sched::current_id() as u64);
    } else if t.by != 0 && !t.seized {
        signal::raise(SIGTRAP);
    }
}

/// The task in `slot` ends: its tracer hears it, and those it traces go on
/// alone (or end, if it wanted that).
pub fn ending(slot: usize, outcome: Outcome) {
    let (id, t) = (sched::id_of(slot), *of(slot));
    let parent = sched::parent_slot(slot);
    *of(slot) = NONE;
    if t.by != 0 && (sched::is_thread(slot) || sched::id_of(parent) != t.by) {
        // (No room: more ended than tasks there are, and nobody asked.)
        if let Some(o) = over().iter_mut().find(|o| o.by == 0) {
            let pgid = jobs::at(sched::any_slot(signal::lx_at(sched::linux_of(slot)).leader).unwrap_or(slot)).pgid;
            *o = Over { by: t.by, id, pgid, status: proc::status(outcome) };
        }
        tell(t.by, id, pend::CLD_EXITED, 0);
    }
    if sched::is_thread(slot) {
        return;
    }
    for o in over().iter_mut().filter(|o| o.by == id) {
        o.by = 0;
    }
    for s in (1..MAX_TASKS).filter(|&s| of(s).by == id) {
        let kill = of(s).options & O_EXITKILL != 0;
        free(s, 0);
        if kill {
            signal::send_to(s, Info::kernel(SIGKILL));
        }
    }
}

/// The thread in `slot` is nobody's any more, and goes on with `signal`.
fn free(slot: usize, signal: u32) {
    let t = of(slot);
    let (regs, stepping, call, halted) = (t.regs, t.stepping, t.call, t.stop != 0);
    *t = Tracee { signal, regs, stepping, call, ..NONE };
    if halted { sched::wake_slot(slot) } else { signal::look(slot) }
}

/// For `wait4` of the program `by`: one of those it traces that `is` (by id
/// and group) and stopped, or ended (its id and status; `keep`: it can be
/// waited for again).
pub fn waited(by: u32, keep: bool, is: impl Fn(u32, u32) -> bool) -> Option<(u32, u32)> {
    if let Some(o) = over().iter_mut().find(|o| o.by == by && is(o.id, o.pgid)) {
        if !keep {
            o.by = 0;
        }
        return Some((o.id, o.status));
    }
    let s = theirs(by, &is).find(|&s| of(s).stop != 0 && !of(s).told)?;
    of(s).told = !keep;
    Some((sched::id_of(s), of(s).stop))
}

/// The slots of those `by` traces that `is`.
fn theirs<'a>(by: u32, is: &'a impl Fn(u32, u32) -> bool) -> impl Iterator<Item = usize> + 'a {
    let group = |s: usize| signal::lx_at(sched::linux_of(s)).pgid();
    (1..MAX_TASKS).filter(move |&s| by != 0 && of(s).by == by && sched::linux_of(s) != 0 && is(sched::id_of(s), group(s)))
}

/// Does the program `by` trace one that `is`?
pub fn traces(by: u32, is: impl Fn(u32, u32) -> bool) -> bool {
    theirs(by, &is).next().is_some()
}

/// The slot of thread `id`, if the running program may look into it.
fn reach(lx: &Lx, id: u64) -> Result<usize, i64> {
    let slot = Some(id as i32).filter(|i| *i > 0).ok_or(-ESRCH).and_then(|_| jobs::process(lx, id))?;
    let its = match sched::linux_of(slot) {
        0 => return Err(if sched::has_ended(id as u32) { -ESRCH } else { -EPERM }),
        at => signal::lx_at(at),
    };
    let same = match (lx.view, its.view) {
        (None, None) => true,
        (Some(a), Some(b)) => core::ptr::eq(a, b),
        _ => false,
    };
    if same { Ok(slot) } else { Err(-EPERM) }
}

fn attach(lx: &Lx, id: u64, seized: bool, options: u32) -> Result<i64, i64> {
    let slot = reach(lx, id)?;
    let at = sched::linux_of(slot);
    if traced(slot) || at == sched::linux_of(sched::current_slot()) {
        return Err(-EPERM);
    }
    *of(slot) = Tracee { by: lx.leader, seized, options, call: of(slot).call, ..NONE };
    if !seized {
        signal::send(at, Some(slot), Info { sig: SIGSTOP, ..trap(0) }, false);
    }
    // If it is stopped already, it says so.
    signal::look(slot);
    Ok(0)
}

fn put(lx: &mut Lx, root: u64, at: u64, b: &[u8]) -> Result<i64, i64> {
    user(lx, root, at, b.len() as u64, true).ok_or(-EFAULT)?.copy_from_slice(b);
    Ok(0)
}

/// The arguments of the call a thread with registers `r` makes.
pub fn args(r: &Regs, compat: bool) -> [u64; 6] {
    if compat {
        [r.rbx, r.rcx, r.rdx, r.rsi, r.rdi, r.rbp].map(|v| v & 0xffff_ffff)
    } else {
        [r.rdi, r.rsi, r.rdx, r.r10, r.r8, r.r9]
    }
}

pub fn call(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    let (request, id, addr, data) = (a[0], a[1], a[2], a[3]);
    match request {
        TRACEME => {
            let slot = sched::current_slot();
            let parent = sched::parent_slot(if sched::is_thread(slot) { sched::parent_slot(slot) } else { slot });
            let by = sched::linux_of(parent);
            let same = by != 0 && signal::lx_at(by).view.map(|v| v as *const _) == lx.view.map(|v| v as *const _);
            if traced(slot) || !same {
                return Err(-EPERM);
            }
            *me() = Tracee { by: signal::lx_at(by).leader, call: me().call, ..NONE };
            return Ok(0);
        }
        ATTACH => return attach(lx, id, false, 0),
        SEIZE if addr != 0 || data & !(OPTIONS as u64) != 0 => return Err(-EIO),
        SEIZE => return attach(lx, id, true, data as u32),
        _ => {}
    }
    // The rest is for one it traces, that is stopped.
    let slot = sched::slot_of(id as u32).filter(|&s| id != 0 && of(s).by == lx.leader).ok_or(-ESRCH)?;
    let t = of(slot);
    let its = signal::lx_at(sched::linux_of(slot));
    if request == KILL {
        signal::send(sched::linux_of(slot), None, Info::kernel(SIGKILL), true);
        return Ok(0);
    }
    if request == INTERRUPT {
        if !t.seized {
            return Err(-EIO);
        }
        t.wanted = true;
        if core::mem::take(&mut t.listening) {
            // It says again that its program is stopped.
            t.group_told = false;
        }
        if t.stop == 0 {
            sched::wake_slot(slot);
        }
        return Ok(0);
    }
    if t.stop == 0 || t.regs.is_null() {
        return Err(-ESRCH);
    }
    // SAFETY: the registers of a thread that is stopped in `halt`, whose
    // frame is there until it runs again, which it does not before the end
    // of this call (nothing here waits, but for a page of the tracer's own
    // memory, which takes no turn).
    let r = unsafe { &mut *t.regs };
    let ctx = signal::from_regs(r);
    let compat = its.compat;
    match request {
        PEEKTEXT | PEEKDATA => {
            let mut w = [0; 8];
            let its_root = sched::root_of(sched::linux_of(slot)).ok_or(-ESRCH)?;
            if mem::other(its, its_root, addr, &mut w, false, true) != 8 {
                return Err(-EIO);
            }
            put(lx, root, data, &w)
        }
        POKETEXT | POKEDATA => {
            let its_root = sched::root_of(sched::linux_of(slot)).ok_or(-ESRCH)?;
            if mem::other(its, its_root, addr, &mut data.to_le_bytes(), true, true) == 8 { Ok(0) } else { Err(-EIO) }
        }
        PEEKUSER => {
            if addr % 8 != 0 || addr >= USER_AREA {
                return Err(-EIO);
            }
            // Past the registers it is what a core file has (sizes, places),
            // and the debug registers, which nobody uses: zeros.
            let b = regs(&ctx, t.call, sched::bases(slot), compat);
            let w = b.get(addr as usize..addr as usize + 8).map_or([0; 8], |w| w.try_into().unwrap());
            put(lx, root, data, &w)
        }
        POKEUSER => {
            if addr % 8 != 0 || addr as usize >= REGS {
                // shortcut: no breakpoints in the CPU, so gdb's `watch` needs
                // `set can-use-hw-watchpoints 0` first, else it waits for
                // good; keep the debug registers by task to have them.
                return Err(-EIO);
            }
            let mut b = regs(&ctx, t.call, sched::bases(slot), compat);
            b[addr as usize..addr as usize + 8].copy_from_slice(&data.to_le_bytes());
            give_regs(slot, r, &b, compat)
        }
        GETREGS => put(lx, root, data, &regs(&ctx, t.call, sched::bases(slot), compat)),
        SETREGS => {
            let b: [u8; REGS] = user(lx, root, data, REGS as u64, false).ok_or(-EFAULT)?.try_into().unwrap();
            give_regs(slot, r, &b, compat)
        }
        GETFPREGS => {
            let fx = *sched::fpu(slot);
            put(lx, root, data, &fx)
        }
        SETFPREGS => {
            let fx: [u8; 512] = user(lx, root, data, 512, false).ok_or(-EFAULT)?.try_into().unwrap();
            give_fpu(slot, fx);
            Ok(0)
        }
        GETREGSET | SETREGSET => {
            let iov = user(lx, root, data, 16, true).ok_or(-EFAULT)?;
            let (at, len) = (u64::from_le_bytes(iov[..8].try_into().unwrap()), u64::from_le_bytes(iov[8..].try_into().unwrap()));
            let gprs = regs(&ctx, t.call, sched::bases(slot), compat);
            // NT_PRSTATUS, NT_PRFPREG
            let mut all = [0u8; 512];
            let whole = match addr {
                1 => REGS,
                2 => 512,
                _ => return Err(-EINVAL),
            };
            if addr == 1 { all[..REGS].copy_from_slice(&gprs) } else { all = *sched::fpu(slot) }
            let n = len.min(whole as u64) as usize;
            if request == GETREGSET {
                put(lx, root, at, &all[..n])?;
                return put(lx, root, data + 8, &(n as u64).to_le_bytes());
            }
            all[..n].copy_from_slice(user(lx, root, at, n as u64, false).ok_or(-EFAULT)?);
            if addr == 1 {
                return give_regs(slot, r, all[..REGS].try_into().unwrap(), compat);
            }
            give_fpu(slot, all);
            Ok(0)
        }
        GET_SYSCALL_INFO => {
            let (b, n) = syscall_info(t.op, &ctx, t.call, &args(r, compat), t.msg as u32, compat);
            put(lx, root, data, &b[..n.min(usize::try_from(addr).unwrap_or(n))])?;
            Ok(n as i64)
        }
        SETOPTIONS => {
            if data & !(OPTIONS as u64) != 0 {
                return Err(-EINVAL);
            }
            t.options = data as u32;
            Ok(0)
        }
        GETEVENTMSG => put(lx, root, data, &t.msg.to_le_bytes()),
        // (A stop of the whole program has none.)
        GETSIGINFO if t.stop >> 16 == EVENT_STOP || t.group_told && its.stopped => Err(-EINVAL),
        GETSIGINFO => put(lx, root, data, &t.info.to_bytes()),
        SETSIGINFO => {
            t.info = signal::read_info(lx, root, data)?;
            Ok(0)
        }
        GETSIGMASK | SETSIGMASK if addr != 8 => Err(-EINVAL),
        GETSIGMASK => put(lx, root, data, &signal::of(slot).1.to_le_bytes()),
        SETSIGMASK => {
            let b = user(lx, root, data, 8, false).ok_or(-EFAULT)?;
            signal::set_mask(slot, u64::from_le_bytes(b.try_into().unwrap()));
            Ok(0)
        }
        LISTEN if t.seized && t.stop >> 16 == EVENT_STOP => {
            t.listening = its.stopped;
            go(slot, Run::Free, 0)
        }
        LISTEN => Err(-EIO),
        CONT | SYSCALL | SINGLESTEP | DETACH if data > sig::NSIG as u64 => Err(-EIO),
        CONT => go(slot, Run::Free, data as u32),
        SYSCALL => go(slot, Run::ToCall, data as u32),
        SINGLESTEP => go(slot, Run::Step, data as u32),
        DETACH => {
            free(slot, data as u32);
            Ok(0)
        }
        _ => Err(-EIO),
    }
}

/// Bytes of `struct user`.
const USER_AREA: u64 = 928;

fn go(slot: usize, run: Run, signal: u32) -> Result<i64, i64> {
    let t = of(slot);
    (t.run, t.signal, t.stop) = (run, signal, 0);
    sched::wake_slot(slot);
    Ok(0)
}

fn give_regs(slot: usize, r: &mut Regs, b: &[u8; REGS], compat: bool) -> Result<i64, i64> {
    let (c, call, bases) = set_regs(b, &signal::from_regs(r), compat).ok_or(-EIO)?;
    signal::to_regs(&c, r);
    of(slot).call = call;
    sched::set_bases(slot, bases);
    Ok(0)
}

fn give_fpu(slot: usize, mut fx: [u8; 512]) {
    // What the CPU refuses would fault in jinxed when it is loaded.
    sig::clean_fx(&mut fx, signal::mxcsr_mask());
    *sched::fpu(slot) = fx;
}

/// `process_vm_readv` and `process_vm_writev(pid, local, n, remote, n, 0)`.
pub fn copy(s: &crate::process::Space, lx: &mut Lx, write: bool, a: [u64; 6]) -> Result<i64, i64> {
    const VECTORS: u64 = 1024;
    if a[5] != 0 || a[2] > VECTORS || a[4] > VECTORS {
        return Err(-EINVAL);
    }
    let slot = reach(lx, a[0])?;
    let at = sched::linux_of(slot);
    let its_root = sched::root_of(at).ok_or(-ESRCH)?;
    let vector = |lx: &mut Lx, list: u64, i: u64| -> Result<(u64, u64), i64> {
        let b = user(lx, s.root, list.checked_add(i * 16).ok_or(-EFAULT)?, 16, false).ok_or(-EFAULT)?;
        Ok((u64::from_le_bytes(b[..8].try_into().unwrap()), u64::from_le_bytes(b[8..].try_into().unwrap())))
    };
    let (mut done, mut i, mut j) = (0u64, 0, 0);
    let (mut here, mut there) = ((0, 0), (0, 0));
    let mut buf = [0u8; 1024];
    // (As a read: at most `IO_MAX` in one call.)
    while done < super::IO_MAX {
        while here.1 == 0 && i < a[2] {
            here = vector(lx, a[1], i)?;
            i += 1;
        }
        while there.1 == 0 && j < a[4] {
            there = vector(lx, a[3], j)?;
            j += 1;
        }
        let n = here.1.min(there.1).min(buf.len() as u64).min(super::IO_MAX - done);
        if n == 0 {
            break;
        }
        let part = &mut buf[..n as usize];
        if write {
            match user(lx, s.root, here.0, n, false) {
                Some(b) => part.copy_from_slice(b),
                None if done > 0 => break,
                None => return Err(-EFAULT),
            }
        }
        // Its own memory may be asked for, too: it is `lx` then.
        let its = if at == s.linux { &mut *lx } else { signal::lx_at(at) };
        let got = mem::other(its, its_root, there.0, part, write, false) as u64;
        if got > 0 && !write {
            user(lx, s.root, here.0, got, true).ok_or(-EFAULT)?.copy_from_slice(&part[..got as usize]);
        }
        done += got;
        if got < n {
            break;
        }
        here = (here.0 + n, here.1 - n);
        there = (there.0 + n, there.1 - n);
    }
    if done == 0 && here.1 != 0 && there.1 != 0 { Err(-EFAULT) } else { Ok(done as i64) }
}

/// `kcmp(pid1, pid2, type, i1, i2)`: do two programs share a thing? 0: yes;
/// 1 or 2: no (which comes first).
pub fn kcmp(lx: &Lx, a: [u64; 6]) -> Result<i64, i64> {
    let (one, two) = (reach(lx, a[0])?, reach(lx, a[1])?);
    let (p, q) = (sched::linux_of(one), sched::linux_of(two));
    let order = |x: u64, y: u64| match x.cmp(&y) {
        core::cmp::Ordering::Equal => 0,
        core::cmp::Ordering::Less => 1,
        core::cmp::Ordering::Greater => 2,
    };
    match a[2] {
        // KCMP_FILE
        0 => {
            let file = |at: u64, n: u64| -> Result<Fd, i64> { signal::lx_at(at).fds.at(n as u32 as usize).ok_or(-EBADF) };
            let (f, g) = (file(p, a[3])?, file(q, a[4])?);
            if f.same(&g) { Ok(0) } else { Ok(if (p, a[3]) < (q, a[4]) { 1 } else { 2 }) }
        }
        // VM, FILES, FS, SIGHAND, IO, SYSVSEM: a program's threads share all.
        1..=6 => Ok(order(p, q)),
        _ => Err(-EINVAL),
    }
}
