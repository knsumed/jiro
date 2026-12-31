//! Signals of Linux programs. Those a thread's fault sends (an invalid
//! instruction, a page it may not touch...) run its handler at once:
//! Firefox's JavaScript engine needs this, WebAssembly traps with `ud2` and
//! goes on in its SIGILL handler. Those programs send one another (`kill`,
//! `tkill`, `tgkill`), and SIGCHLD, SIGALRM, SIGPIPE, wait for their thread
//! (or any thread of the process) and arrive when it goes back to user mode:
//! after a system call, or after the timer interrupted it. A thread waiting
//! in a call is woken, and the call returns EINTR (or starts again, for a
//! handler with SA_RESTART).
//!
//! The handler runs on a frame as Linux builds it, and `rt_sigreturn` goes
//! back to where the handler says.

use core::ptr::addr_of_mut;

use jinxed::linux::abi::{self, EAGAIN, EFAULT, EINTR, EINVAL, EPERM, ESRCH};
use jinxed::linux::pending::{self as pend, Effect, Info, Pending};
use jinxed::linux::i386;
use jinxed::linux::jobs::RLIMIT_CPU;
use jinxed::linux::umip::{self, To};
use jinxed::linux::signal::{self as sig, Action, AltStack, Context, Fault, SET_SIZE};
use jinxed::tasks::{Outcome, MAX_TASKS};
use jinxed::xstate;

use super::mem::{bytes, user};
use super::Lx;
use crate::arch::idt::ExceptionFrame;
use crate::arch::syscall64::Regs;
use crate::process::Space;
use crate::arch::fpu;
use crate::{arch, sched};

/// What each thread (task slot) has of its own: its signal mask, its
/// alternate stack, the signals sent to it alone.
#[derive(Clone, Copy)]
struct Thread {
    mask: u64,
    alt: AltStack,
    pending: Pending,
    /// The mask before `rt_sigsuspend`, back once a handler ran.
    saved: Option<u64>,
    /// The signals it waits for in `rt_sigtimedwait` (blocked, but wanted).
    waiting: u64,
    /// The signals a `signalfd` it waits on gives (`poll`, `epoll`).
    watched: u64,
    /// Held by a stop signal until SIGCONT.
    parked: bool,
}

const FRESH: Thread = Thread { mask: 0, alt: AltStack::OFF, pending: Pending::NONE, saved: None, waiting: 0, watched: 0, parked: false };

static mut THREADS: [Thread; MAX_TASKS] = [FRESH; MAX_TASKS];

fn threads() -> &'static mut [Thread; MAX_TASKS] {
    // SAFETY: jinxed runs one task at a time, interrupts off in the kernel.
    unsafe { &mut *addr_of_mut!(THREADS) }
}

/// The task in `slot` started as a copy of the one in `parent`: a thread
/// (its mask, no alternate stack) or a process (both).
pub fn started(slot: usize, parent: usize, thread: bool) {
    let p = threads()[parent];
    threads()[slot] = Thread { mask: p.mask, alt: if thread { AltStack::OFF } else { p.alt }, ..FRESH };
}

/// The signals waiting for the task in `slot`, and those it blocks.
pub fn of(slot: usize) -> (u64, u64) {
    (threads()[slot].pending.set(), threads()[slot].mask)
}

/// The task in `slot` ended: the next one there starts afresh.
pub fn ended(slot: usize) {
    threads()[slot] = FRESH;
}

/// `execve`: caught signals go back to their default (ignored ones stay
/// ignored), and the alternate stack goes; the mask stays.
pub fn exec(old: &Lx, new: &mut Lx) {
    for (n, o) in new.actions.iter_mut().zip(old.actions.iter()) {
        *n = if o.handler == sig::SIG_IGN { Action { handler: sig::SIG_IGN, ..Action::default() } } else { Action::default() };
    }
    threads()[sched::current_slot()].alt = AltStack::OFF;
    new.tty = old.tty;
    // What waited for the old program waits for the new one; so does its
    // timer.
    new.pending = old.pending;
    new.itimers = old.itimers;
}

/// `rt_sigaction(signal, act, oldact, sigsetsize)`.
pub fn action(lx: &mut Lx, root: u64, a: [u64; 6]) -> i64 {
    let n = a[0];
    if n == 0 || n > sig::NSIG as u64 || a[3] != SET_SIZE {
        return -EINVAL;
    }
    let n = n as u32;
    let new = if a[1] != 0 {
        if n == sig::SIGKILL || n == sig::SIGSTOP {
            return -EINVAL;
        }
        match user(lx, root, a[1], Action::SIZE as u64, false) {
            Some(b) => Some(Action::from_bytes(b)),
            None => return -EFAULT,
        }
    } else {
        None
    };
    let slot = (n - 1) as usize;
    if a[2] != 0 {
        let old = lx.actions[slot].to_bytes();
        match user(lx, root, a[2], Action::SIZE as u64, true) {
            Some(b) => b.copy_from_slice(&old),
            None => return -EFAULT,
        }
    }
    if let Some(act) = new {
        lx.actions[slot] = act;
        // Ignored now: what waited goes (as on Linux).
        if pend::effect(&act, n) == Effect::Ignore {
            lx.pending.remove(sig::bit(n));
            sched::each_thread(sched::linux_of(sched::current_slot()), |t| threads()[t].pending.remove(sig::bit(n)));
        }
    }
    0
}

/// `rt_sigprocmask(how, set, oldset, sigsetsize)` for the calling thread.
pub fn procmask(lx: &mut Lx, root: u64, a: [u64; 6]) -> i64 {
    if a[3] != SET_SIZE {
        return -EINVAL;
    }
    let me = &mut threads()[sched::current_slot()];
    let set = if a[1] != 0 {
        if a[0] > sig::SIG_SETMASK {
            return -EINVAL;
        }
        match user(lx, root, a[1], 8, false) {
            Some(b) => Some(u64::from_le_bytes(b[..8].try_into().unwrap())),
            None => return -EFAULT,
        }
    } else {
        None
    };
    if a[2] != 0 {
        match user(lx, root, a[2], 8, true) {
            Some(b) => b.copy_from_slice(&me.mask.to_le_bytes()),
            None => return -EFAULT,
        }
    }
    if let Some(set) = set {
        me.mask = match a[0] {
            sig::SIG_BLOCK => me.mask | set,
            sig::SIG_UNBLOCK => me.mask & !set,
            _ => set,
        } & !sig::UNBLOCKABLE;
    }
    0
}

/// `sigaltstack(ss, old_ss)` for the calling thread, at `rsp`.
pub fn altstack(lx: &mut Lx, root: u64, rsp: u64, a: [u64; 6]) -> i64 {
    let me = &mut threads()[sched::current_slot()];
    let new = if a[0] != 0 {
        let Some(b) = user(lx, root, a[0], AltStack::SIZE as u64, false) else { return -EFAULT };
        match AltStack::from_bytes(b) {
            Ok(s) => Some(s),
            Err(e) => return e,
        }
    } else {
        None
    };
    if a[1] != 0 {
        match user(lx, root, a[1], AltStack::SIZE as u64, true) {
            Some(b) => b.copy_from_slice(&me.alt.to_bytes(rsp)),
            None => return -EFAULT,
        }
    }
    if let Some(s) = new {
        // Not while a handler runs on it.
        if me.alt.holds(rsp) {
            return -EPERM;
        }
        me.alt = s;
    }
    0
}

/// The registers of a program stopped by an exception, `sigcontext` order.
fn from_frame(f: &ExceptionFrame) -> Context {
    // The frame holds r15 first, rax last.
    let r = &f.regs;
    Context {
        gregs: [r[7], r[6], r[5], r[4], r[3], r[2], r[1], r[0], r[9], r[10], r[8], r[13], r[11], r[14], r[12], f.rsp, f.rip, f.rflags],
        cs: f.cs,
        ss: f.ss,
    }
}

fn to_frame(c: &Context, f: &mut ExceptionFrame) {
    let g = &c.gregs;
    f.regs = [g[sig::R15], g[sig::R14], g[sig::R13], g[sig::R12], g[sig::R11], g[sig::R10], g[sig::R9], g[sig::R8], g[sig::RBP], g[sig::RDI], g[sig::RSI], g[sig::RDX], g[sig::RCX], g[sig::RBX], g[sig::RAX]];
    f.rsp = g[sig::RSP];
    f.rip = g[sig::RIP];
    f.rflags = g[sig::EFLAGS];
    (f.cs, f.ss) = (c.cs, c.ss);
}

pub fn from_regs(r: &Regs) -> Context {
    Context {
        gregs: [r.r8, r.r9, r.r10, r.r11, r.r12, r.r13, r.r14, r.r15, r.rdi, r.rsi, r.rbp, r.rbx, r.rdx, r.rax, r.rcx, r.rsp, r.rip, r.rflags],
        cs: r.cs,
        ss: r.ss,
    }
}

pub fn to_regs(c: &Context, r: &mut Regs) {
    let g = &c.gregs;
    (r.r8, r.r9, r.r10, r.r11, r.r12, r.r13, r.r14, r.r15) = (g[0], g[1], g[2], g[3], g[4], g[5], g[6], g[7]);
    (r.rdi, r.rsi, r.rbp, r.rbx, r.rdx, r.rax, r.rcx, r.rsp) = (g[8], g[9], g[10], g[11], g[12], g[13], g[14], g[15]);
    (r.rip, r.rflags) = (g[sig::RIP], g[sig::EFLAGS]);
    (r.cs, r.ss) = (c.cs, c.ss);
}

/// What a signal frame gives back of the running program's x87, SSE and AVX
/// registers, at `at` in its memory. False: it can't be read.
fn put_registers(lx: &mut Lx, root: u64, at: u64) -> bool {
    let Some(legacy) = user(lx, root, at, xstate::LEGACY as u64, false) else { return false };
    let len = xstate::told(legacy, fpu::size()) as u64;
    let Some(all) = user(lx, root, at, len, false) else { return false };
    fpu::put(all);
    true
}

/// Writes the frame of `f` for the running thread (registers `ctx`, mask
/// before the handler `mask`) and returns the registers its handler starts
/// with. `None`: nowhere to run it (the program must end).
fn enter_handler(lx: &mut Lx, root: u64, ctx: &Context, f: &Fault, action: &Action, mask: u64) -> Option<Context> {
    let me = threads()[sched::current_slot()];
    if !sig::user_addr(action.handler) || action.flags & sig::SA_RESTORER == 0 {
        return None;
    }
    let fx = &fpu::now().0[..fpu::size()];
    let fp_size = xstate::frame_size(fx.len()) as u64;
    let start = if lx.compat {
        // An i386 frame, below 4 GiB.
        let rt = action.flags & sig::SA_SIGINFO != 0;
        let esp = ctx.gregs[sig::RSP] & 0xffff_ffff;
        let p = i386::place(esp, sig::use_alt(action, &me.alt, esp), rt, fp_size)?;
        let out = user(lx, root, p.frame, p.len, true)?;
        let (gs, fs) = sched::selectors();
        let data = crate::arch::gdt::USER_DATA;
        i386::write_frame(out, &p, rt, ctx, f, action, mask, &me.alt, fx, fpu::features(), [gs, fs, data, data]);
        i386::enter(ctx, &p, f.sig, action, rt)?
    } else {
        let p = sig::place(ctx.gregs[sig::RSP], sig::use_alt(action, &me.alt, ctx.gregs[sig::RSP]), fp_size)?;
        // A stack it cannot write: nowhere to run the handler.
        let out = user(lx, root, p.frame, p.len, true)?;
        sig::write_frame(out, &p, ctx, f, action, mask, &me.alt, fx, fpu::features());
        sig::enter(ctx, &p, f.sig, action)?
    };
    // The handler runs in the program's own mode, whatever mode the thread
    // was in (a 64-bit program may have jumped to 32-bit code): iretq to
    // compatibility mode with an address above 4 GiB would fault in jinxed.
    use crate::arch::gdt::{USER_CODE, USER_CODE32, USER_DATA};
    let mut start = start;
    start.cs = if lx.compat { USER_CODE32 } else { USER_CODE } as u64;
    start.ss = USER_DATA as u64;
    threads()[sched::current_slot()].mask = sig::handler_mask(mask, action, f.sig);
    if action.flags & sig::SA_RESETHAND != 0 {
        lx.actions[(f.sig - 1) as usize].handler = 0;
    }
    Some(start)
}

/// A Linux program's thread faulted (`f`, from user mode): if it catches
/// the signal, `f` now starts its handler. False: the program must end.
pub fn fault(f: &mut ExceptionFrame) -> bool {
    let Some((s, lx)) = super::current() else { return false };
    let cr2 = arch::cr2();
    let area = f.vector == 14 && lx.vmas.find(cr2).is_some();
    let Some(mut fault) = sig::fault(f.vector, f.error, f.rip, cr2, area) else { return false };
    if f.vector == 14 && super::mem::past_end(lx, cr2, f.error) {
        const BUS_ADRERR: i32 = 2;
        (fault.sig, fault.code) = (sig::SIGBUS, BUS_ADRERR);
    }
    let traced = super::ptrace::traced(sched::current_slot());
    if traced {
        // Its tracer sees it first, with the registers as it can change them.
        let mut r = regs_of(f);
        let info = Info { sig: fault.sig, code: fault.code, pid: fault.addr as u32, uid: (fault.addr >> 32) as u32, status: fault.status, errno: 0 };
        let left = super::ptrace::signal(&mut r, info);
        super::ptrace::arm(&mut r);
        to_frame(&from_regs(&r), f);
        match left {
            None => return true,
            Some(i) if i.sig != fault.sig => {
                // Another signal in its place: as one sent to it.
                raise(i.sig);
                return true;
            }
            Some(_) => {}
        }
        fault.trapno = f.vector;
    }
    let me = threads()[sched::current_slot()];
    let action = lx.actions[(fault.sig - 1) as usize];
    // Blocked or not caught: Linux ends the program too.
    if !action.catches() || me.mask & sig::bit(fault.sig) != 0 {
        return false;
    }
    let Some(start) = enter_handler(lx, s.root, &from_frame(f), &fault, &action, me.mask) else { return false };
    to_frame(&start, f);
    true
}

/// The running Linux program used one of the instructions UMIP forbids: it
/// gets the answer they have (`umip`), and goes on after it. False: it is
/// another one, or it can't have it.
pub fn umip(f: &mut ExceptionFrame) -> bool {
    let Some((s, lx)) = super::current() else { return false };
    let mut code = [0u8; 15];
    // What is there of it: it may end just before a page that is not.
    let left = (4096 - (f.rip & 4095)).min(15) as usize;
    let n = if super::mem::peek(f.rip, &mut code) { 15 } else if super::mem::peek(f.rip, &mut code[..left]) { left } else { return false };
    let mut c = from_frame(f);
    let bits32 = f.cs as u16 == crate::arch::gdt::USER_CODE32;
    let Some(told) = umip::read(&code[..n], &c, bits32, sched::fs_base(), sched::gs_base()) else { return false };
    match told.to {
        To::Register(r, v) => c.gregs[r] = v,
        To::Memory(at) => match user(lx, s.root, at, told.len as u64, true) {
            Some(b) => b.copy_from_slice(&told.what[..told.len]),
            None => return false,
        },
    }
    c.gregs[sig::RIP] = f.rip + told.size;
    to_frame(&c, f);
    true
}

/// The registers in an exception's frame, as at a call.
fn regs_of(f: &ExceptionFrame) -> Regs {
    let r = &f.regs;
    Regs {
        r15: r[0], r14: r[1], r13: r[2], r12: r[3], r11: r[4], r10: r[5], r9: r[6], r8: r[7], rbp: r[8], rdi: r[9], rsi: r[10], rdx: r[11],
        rcx: r[12], rbx: r[13], rax: r[14], rip: f.rip, cs: f.cs, rflags: f.rflags, rsp: f.rsp, ss: f.ss,
    }
}

/// Signal `info` for what the running thread just did (a call its seccomp
/// filter traps), as a fault sends it: blocked or not caught, it ends the
/// program.
pub fn force(lx: &mut Lx, info: Info) {
    let slot = sched::current_slot();
    let t = &mut threads()[slot];
    let caught = lx.actions[(info.sig - 1) as usize].catches() && t.mask & sig::bit(info.sig) == 0;
    if !caught && !super::ptrace::traced(slot) {
        sched::end_process(Outcome::Killed(info.sig));
    }
    t.pending.add(info);
}

/// The task in `slot` looks again why it is parked, if it is.
pub fn look(slot: usize) {
    if threads()[slot].parked {
        sched::wake_slot(slot);
    }
}

/// Was the task in `slot` sent SIGKILL?
pub fn killed(slot: usize) -> bool {
    let kill = sig::bit(sig::SIGKILL);
    let at = sched::linux_of(slot);
    threads()[slot].pending.set() & kill != 0 || at != 0 && lx_at(at).pending.set() & kill != 0
}

/// The signals the thread in `slot` blocks are those of `mask` now.
pub fn set_mask(slot: usize, mask: u64) {
    threads()[slot].mask = mask & !sig::UNBLOCKABLE;
}

/// The Linux program at `at` (an `Lx`).
pub fn lx_at(at: u64) -> &'static mut Lx {
    // SAFETY: a live entry of the pool (the caller found it on a live task).
    unsafe { &mut *(at as *mut Lx) }
}

/// Can `slot` take `sig` now (not blocked, or waited for)?
fn wants(slot: usize, sig: u32) -> bool {
    let t = &threads()[slot];
    (t.mask & !t.waiting) & sig::bit(sig) == 0
}

/// Stop signals and SIGCONT cancel one another; SIGCONT lets a stopped
/// program go on.
fn stop_or_cont(at: u64, lx: &mut Lx, n: u32) {
    let (cancel, cont) = if n == pend::SIGCONT { (pend::STOPS, true) } else if pend::STOPS & sig::bit(n) != 0 { (sig::bit(pend::SIGCONT), false) } else { return };
    lx.pending.remove(cancel);
    sched::each_thread(at, |t| threads()[t].pending.remove(cancel));
    if cont && lx.stopped {
        lx.stopped = false;
        sched::each_thread(at, |t| {
            if threads()[t].parked {
                sched::wake_slot(t);
            }
        });
        super::jobs::told(at, 0);
    }
}

/// Stop signal `n` for the program. One from its terminal does nothing when
/// no one is left to let it go on.
fn stop(at: u64, lx: &mut Lx, n: u32) {
    if n != sig::SIGSTOP && orphaned(lx.pgid(), lx.sid()) {
        return;
    }
    if !lx.stopped {
        lx.stopped = true;
        sched::each_thread(at, sched::poke);
        super::jobs::told(at, n);
    }
}

/// Is no one left to let the processes of group `pgid` go on if a key stops
/// them: a parent in the same session and in another group (a shell)?
pub fn orphaned(pgid: u32, sid: u32) -> bool {
    !super::all().any(|l| l.pgid() == pgid && l.sid() == sid && guardian(l).is_some())
}

/// The slot of the parent of `l`, if it is one that could let it go on.
fn guardian(l: &Lx) -> Option<usize> {
    let slot = sched::parent_slot(sched::slot_of(l.leader)?);
    let at = sched::linux_of(slot);
    (at != 0 && lx_at(at).sid() == l.sid() && lx_at(at).pgid() != l.pgid()).then_some(slot)
}

/// Is there a group `pgid` in session `sid`? One of programs that ended and
/// were not waited for yet counts: a shell still fills it.
pub fn in_session(pgid: u32, sid: u32) -> bool {
    let is = |s| (sched::linux_of(s) != 0 || sched::ended_id(s).is_some()) && !sched::is_thread(s);
    pgid != 0 && (1..MAX_TASKS).any(|s| is(s) && super::jobs::at(s).pgid == pgid && super::jobs::at(s).sid == sid)
}

/// Sends `sig` to the processes of group `pgid` (from a terminal: no one
/// asks if it may); `now` as for `send`.
pub fn to_group(pgid: u32, sig: u32, now: bool) {
    let mut targets = [0u64; MAX_TASKS];
    let mut n = 0;
    for (at, _) in super::all_mut().filter(|(_, l)| pgid != 0 && l.pgid() == pgid && l.leader != 0) {
        targets[n] = at;
        n += 1;
    }
    for &at in &targets[..n] {
        send(at, None, Info::kernel(sig), now);
    }
}

/// Does the running thread ignore `sig`, or block it?
pub fn refuses(lx: &Lx, sig: u32) -> bool {
    threads()[sched::current_slot()].mask & sig::bit(sig) != 0 || pend::effect(&lx.actions[(sig - 1) as usize], sig) == Effect::Ignore
}

/// The running thread waits while its program is stopped (and `more`).
pub fn park(lx: &Lx, more: impl Fn() -> bool) {
    let slot = sched::current_slot();
    // The flag changes while others run.
    while unsafe { core::ptr::addr_of!(lx.stopped).read_volatile() } && more() && !killed(slot) {
        threads()[slot].parked = true;
        sched::block(None);
        threads()[slot].parked = false;
    }
}

/// Sends `info` to the Linux program at `at`, or only to its thread in
/// `slot`. `now`: a signal that ends the program (default action) ends it
/// here, unless it is the running one (it ends on its way back to user
/// mode, as when `now` is false).
pub fn send(at: u64, slot: Option<usize>, info: Info, now: bool) {
    let lx = lx_at(at);
    let n = info.sig;
    stop_or_cont(at, lx, n);
    let effect = pend::effect(&lx.actions[(n - 1) as usize], n);
    // Who can take it: the thread named, else one that does not block it
    // (the running one first).
    let me = sched::current_slot();
    let mut taker = slot.filter(|&t| wants(t, n));
    if slot.is_none() {
        if sched::linux_of(me) == at && wants(me, n) {
            taker = Some(me);
        } else {
            sched::each_thread(at, |t| {
                if taker.is_none() && wants(t, n) {
                    taker = Some(t);
                }
            });
        }
    }
    // Blocked by every thread's mask (`rt_sigtimedwait` may still take it):
    // it waits, whatever it would do.
    let mut blocked_everywhere = true;
    let open = |t: usize| threads()[t].mask & sig::bit(n) == 0;
    match slot {
        Some(t) => blocked_everywhere = !open(t),
        None => sched::each_thread(at, |t| blocked_everywhere &= !open(t)),
    }
    // A tracer sees all but SIGKILL before they do anything.
    let mut traced = false;
    match slot {
        Some(t) => traced = super::ptrace::traced(t),
        None => sched::each_thread(at, |t| traced |= super::ptrace::traced(t)),
    }
    match effect {
        _ if traced && n != sig::SIGKILL => {}
        // Dropped, unless a thread blocks it (it may take it later).
        Effect::Ignore | Effect::Cont if !blocked_everywhere => return,
        Effect::Term if (n == sig::SIGKILL || !blocked_everywhere) && now && sched::linux_of(me) != at => {
            sched::stop_siblings(at, Outcome::Killed(n));
            return;
        }
        Effect::Stop if n == sig::SIGSTOP || !blocked_everywhere => {
            // Its threads stop on their way back to user mode.
            stop(at, lx, n);
            return;
        }
        _ => {}
    }
    match slot {
        Some(t) => threads()[t].pending.add(info),
        None => lx.pending.add(info),
    }
    // Those who wait for it on a `signalfd`.
    super::io::changed();
    sched::each_thread(at, |t| {
        if threads()[t].watched & sig::bit(n) != 0 {
            sched::wake_slot(t);
        }
    });
    // SIGKILL reaches a thread whatever it blocks.
    if let Some(t) = taker.or(slot.filter(|_| n == sig::SIGKILL)) {
        sched::wake_slot(t);
    } else if n == sig::SIGKILL {
        sched::each_thread(at, sched::wake_slot);
    }
}

/// `kill(pid, sig)`, `tkill(tid, sig)` and `tgkill(tgid, tid, sig)` from
/// the running program (`lx`): only to tasks jsh started under the same
/// task as it (its own processes, and what they started). A program kept
/// apart reaches no arcane program: `flat`, which answers for the desktop, and
/// the window where the user chooses are in its group.
pub fn kill(lx: &mut Lx, n: u64, a: [u64; 6]) -> i64 {
    let (pid, signal, tgid) = match n {
        abi::nr::TGKILL => (a[1] as i32 as i64, a[2], Some(a[0] as i32 as i64)),
        _ => (a[0] as i32 as i64, a[1], None),
    };
    if signal > sig::NSIG as u64 {
        return -EINVAL;
    }
    let signal = signal as u32;
    let thread = n != abi::nr::KILL;
    let info = Info { sig: signal, code: if thread { pend::SI_TKILL } else { pend::SI_USER }, pid: lx.leader, uid: abi::UID, ..Info::default() };
    if thread || pid > 0 {
        if pid <= 0 || tgid.is_some_and(|g| g <= 0) {
            return -EINVAL;
        }
        return super::result(kill_one(lx, pid as u32, thread.then_some(tgid.map(|g| g as u32)), signal as u64, Some(info)));
    }
    // A group: 0 is the caller's; -1 everything it may reach but itself.
    let group = sched::current_group();
    let of = if pid == 0 { super::jobs::of(lx).pgid } else { (-pid) as u32 };
    let mine = sched::linux_of(sched::current_slot());
    let mut found = false;
    let mut targets = [0u64; MAX_TASKS];
    let mut arcane = [0u32; MAX_TASKS];
    let (mut nt, mut nj) = (0, 0);
    sched::each_in_group(group, |slot, id, at| {
        if at == 0 {
            if lx.view.is_none() && (pid == -1 || of == group) {
                arcane[nj] = id;
                nj += 1;
            }
        } else if !sched::is_thread(slot) && (if pid == -1 { at != mine } else { super::jobs::at(slot).pgid == of }) && !targets[..nt].contains(&at) {
            targets[nt] = at;
            nt += 1;
        }
    });
    for &at in &targets[..nt] {
        found = true;
        if signal != 0 {
            send(at, None, info, true);
        }
    }
    if signal != 0 && pend::default_of(signal) == pend::Default::Term {
        for &id in &arcane[..nj] {
            let _ = sched::stop(id);
        }
    }
    if found || nj > 0 { 0 } else { -ESRCH }
}

/// Sends signal `n` to process `id`, or (`thread`: maybe of that process)
/// to that thread only. `info`: what comes with it.
pub fn kill_one(lx: &Lx, id: u32, thread: Option<Option<u32>>, n: u64, info: Option<Info>) -> Result<i64, i64> {
    if n > sig::NSIG as u64 {
        return Err(-EINVAL);
    }
    let n = n as u32;
    let info = info.unwrap_or(Info { sig: n, code: pend::SI_USER, pid: lx.leader, uid: abi::UID, status: 0, errno: 0 });
    let slot = super::jobs::process(lx, id as u64)?;
    let at = sched::linux_of(slot);
    if at == 0 {
        // Over, but its parent does not know yet.
        if sched::has_ended(id) {
            return if thread.is_some() { Err(-ESRCH) } else { Ok(0) };
        }
        // An arcane program: only signals that end it do something.
        if lx.view.is_some() {
            return Err(-EPERM);
        }
        if thread.is_none() && n != 0 && pend::default_of(n) == pend::Default::Term {
            let _ = sched::stop(id);
        }
        return if thread.is_some() { Err(-ESRCH) } else { Ok(0) };
    }
    if thread.flatten().is_some_and(|g| lx_at(at).leader != g) {
        return Err(-ESRCH);
    }
    if n != 0 {
        send(at, thread.map(|_| slot), info, true);
    }
    Ok(0)
}

/// A timer of the program at `at` rang, for its thread in `slot` if one is
/// named: how many rings its signal stands for, besides one.
pub fn ring(at: u64, slot: Option<usize>, info: Info) -> u32 {
    let waiting = slot.map_or(&mut lx_at(at).pending, |s| &mut threads()[s].pending);
    if let Some(over) = waiting.again(&info) {
        return over;
    }
    send(at, slot, info, false);
    info.uid
}

/// jinxed sends `info` to the program whose main thread is in `slot`.
pub fn send_to(slot: usize, info: Info) {
    send(sched::linux_of(slot), None, info, false);
}

/// The `siginfo_t` at `ptr`.
pub fn read_info(lx: &mut Lx, root: u64, ptr: u64) -> Result<Info, i64> {
    let b = user(lx, root, ptr, 128, false).ok_or(-EFAULT)?;
    let w = |k: usize| i32::from_le_bytes(b[k..k + 4].try_into().unwrap());
    Ok(Info { sig: w(0) as u32, errno: w(4), code: w(8), pid: w(16) as u32, uid: w(20) as u32, status: i64::from_le_bytes(b[24..32].try_into().unwrap()) })
}

/// The `siginfo_t` at `ptr` a program gives with signal `n` (`sigqueue`)
/// to process `id`: another one may not be told `kill` or jinxed sent it.
pub fn given(lx: &mut Lx, root: u64, ptr: u64, n: u64, id: u32) -> Result<Info, i64> {
    let info = Info { sig: n as u32, ..read_info(lx, root, ptr)? };
    if id != lx.leader && (info.code >= 0 || info.code == pend::SI_TKILL) { Err(-EPERM) } else { Ok(info) }
}

/// `rt_sigqueueinfo(tgid, sig, info)` and `rt_tgsigqueueinfo(tgid, tid,
/// sig, info)`.
pub fn queue(lx: &mut Lx, root: u64, n: u64, a: [u64; 6]) -> Result<i64, i64> {
    let (id, thread, signal, ptr) = if n == abi::nr::RT_SIGQUEUEINFO { (a[0], None, a[1], a[2]) } else { (a[1], Some(Some(a[0] as u32)), a[2], a[3]) };
    if id as i32 <= 0 || (a[0] as i32) <= 0 {
        return Err(-EINVAL);
    }
    let info = given(lx, root, ptr, signal, id as u32)?;
    kill_one(lx, id as u32, thread, signal, Some(info))
}

/// The running thread raises `sig` against itself (SIGPIPE on a broken
/// pipe).
pub fn raise(n: u32) {
    let me = sched::current_slot();
    let at = sched::linux_of(me);
    if at != 0 {
        send(at, Some(me), Info::kernel(n), false);
    }
}

/// The Linux program of task `child` (in `slot`) ended with `outcome`:
/// its parent, if a Linux program, gets SIGCHLD.
pub fn child_ended(slot: usize, child: u32, outcome: Outcome) {
    let lx = lx_at(sched::linux_of(slot));
    super::pty::left(lx);
    // Killed while it was stopped: it is not a stopped one it leaves.
    lx.stopped = false;
    // A group with stopped programs that only this one could let go on,
    // from another group, or as the child of a program there.
    let mut left = [0u32; MAX_TASKS];
    let mut n = 0;
    // shortcut: with one stopped, the end of each of n programs takes n * n
    // steps under jinxed's lock; look at the stopped groups only if it shows.
    let any = super::all().any(|o| o.stopped);
    for l in super::all().filter(|l| any && guardian(l).is_some_and(|g| g == slot || l.leader == lx.leader)) {
        let same = |o: &&Lx| o.pgid() == l.pgid() && o.sid() == l.sid();
        let kept = super::all().filter(same).any(|o| o.leader != lx.leader && guardian(o).is_some_and(|g| g != slot));
        if !kept && !left[..n].contains(&l.pgid()) && super::all().filter(same).any(|o| o.stopped) {
            left[n] = l.pgid();
            n += 1;
        }
    }
    for &pgid in &left[..n] {
        to_group(pgid, pend::SIGHUP, false);
        to_group(pgid, pend::SIGCONT, false);
    }
    let at = sched::linux_of(sched::parent_slot(slot));
    if at == 0 {
        return;
    }
    let (code, status) = match outcome {
        Outcome::Exited(c) => (pend::CLD_EXITED, c & 0xff),
        Outcome::Killed(s) => (pend::CLD_KILLED, s as i64),
        Outcome::Crashed { name: "invalid opcode", .. } => (pend::CLD_KILLED, 4),
        Outcome::Crashed { name: "divide error", .. } => (pend::CLD_KILLED, 8),
        Outcome::Crashed { .. } => (pend::CLD_KILLED, 11),
        Outcome::OutOfMemory | Outcome::Stopped => (pend::CLD_KILLED, 9),
    };
    send(at, None, Info { sig: pend::SIGCHLD, code, pid: child, uid: abi::UID, status, errno: 0 }, false);
}

/// A child of the program in `parent` stopped, or goes on (`info`): told
/// unless it asked not to be.
pub fn child_stopped(parent: usize, info: Info) {
    let at = sched::linux_of(parent);
    if at != 0 && lx_at(at).actions[(pend::SIGCHLD - 1) as usize].flags & sig::SA_NOCLDSTOP == 0 {
        send(at, None, info, false);
    }
}

/// Is the task in `slot` a Linux program that lets its children go
/// without waiting for them (SIGCHLD ignored, or SA_NOCLDWAIT)?
pub fn reaps_children(slot: usize) -> bool {
    let at = sched::linux_of(slot);
    at != 0 && lx_at(at).actions[(pend::SIGCHLD - 1) as usize].reaps()
}

/// Ctrl+C for the foreground task `id`. A Linux program gets SIGINT with
/// its whole group, whatever each does with it. When it is an arcane
/// program (`flat`), the Linux programs it runs get it, if one has something
/// to do with it. False: nobody got it, jsh stops the task.
pub fn interrupt(id: u32) -> bool {
    let Some(slot) = sched::slot_of(id) else { return false };
    let at = sched::linux_of(slot);
    if at != 0 {
        // 0: it has not called jinxed yet, and may never do.
        let pgid = lx_at(at).pgid();
        to_group(pgid, pend::SIGINT, true);
        return pgid != 0;
    }
    let mut any = false;
    sched::each_in_group(id, |slot, _, at| any |= at != 0 && !sched::is_thread(slot) && wants_interrupt(at));
    if any {
        sched::each_in_group(id, |slot, _, at| {
            if at != 0 && !sched::is_thread(slot) {
                send(at, None, Info::kernel(pend::SIGINT), true);
            }
        });
    }
    any
}

/// It catches SIGINT, or blocks it everywhere: it reads it (`signalfd`).
fn wants_interrupt(at: u64) -> bool {
    let mut blocked = true;
    sched::each_thread(at, |t| blocked &= threads()[t].mask & sig::bit(pend::SIGINT) != 0);
    blocked || lx_at(at).actions[(pend::SIGINT - 1) as usize].catches()
}

/// What waits for the running thread and it does not block.
fn deliverable(lx: &Lx) -> u64 {
    let t = &threads()[sched::current_slot()];
    (t.pending.set() | lx.pending.set()) & !t.mask
}

/// Does a signal of `mask` wait for the running thread or its program?
pub fn ready(lx: &Lx, mask: u64) -> bool {
    (threads()[sched::current_slot()].pending.set() | lx.pending.set()) & mask != 0
}

/// Takes one (a `signalfd` read).
pub fn take(lx: &mut Lx, mask: u64) -> Option<Info> {
    threads()[sched::current_slot()].pending.take(mask).or_else(|| lx.pending.take(mask))
}

/// The running thread wants to hear of the signals of `mask`, until it no
/// longer waits (`unwatch`).
pub fn watch(mask: u64) {
    threads()[sched::current_slot()].watched |= mask;
}

pub fn unwatch(slot: usize) {
    threads()[slot].watched = 0;
}

/// Should the call the running thread waits in end (EINTR)? A signal it
/// can take is waiting.
pub fn interrupted() -> bool {
    let Some((_, lx)) = super::current() else { return false };
    let slot = sched::current_slot();
    let t = &threads()[slot];
    super::ptrace::wanted(slot) || deliverable(lx) != 0 || (t.pending.set() | lx.pending.set()) & t.waiting != 0
}

/// Blocks the running thread until it is woken or the time `until`, then
/// says if a signal interrupts its call.
pub fn block(until: Option<u64>) -> Result<(), i64> {
    if interrupted() {
        return Err(-EINTR);
    }
    sched::block(until);
    Ok(())
}

/// The running Linux thread goes back to user mode with `r` (after the
/// call `nr`, or the timer): it stops while its program is stopped, and
/// the signals waiting for it arrive (a handler starts, or the program
/// ends).
#[inline(never)]
pub fn deliver(r: &mut Regs, nr: Option<(u64, u64)>) {
    let Some((s, lx)) = super::current() else { return };
    let slot = sched::current_slot();
    // Its tracer stopped it, or took a signal away: the call that ended for
    // that alone starts again.
    let mut again_after_stop = false;
    loop {
        if super::ptrace::pause(r, lx) {
            again_after_stop = true;
            continue;
        }
        // (One that traces it from now on hears that it is stopped.)
        park(lx, || !super::ptrace::traced(slot));
        if lx.stopped && super::ptrace::unheard(slot) {
            continue;
        }
        let t = &mut threads()[slot];
        let Some(info) = t.pending.take(!t.mask).or_else(|| lx.pending.take(!t.mask)) else { break };
        let Some(info) = super::ptrace::signal(r, info) else {
            again_after_stop = true;
            continue;
        };
        let n = info.sig;
        let action = lx.actions[(n - 1) as usize];
        match pend::effect(&action, n) {
            Effect::Ignore | Effect::Cont => continue,
            Effect::Stop => {
                stop(sched::linux_of(slot), lx, n);
                continue;
            }
            Effect::Term => {
                super::ptrace::exiting(r, n);
                sched::end_process(Outcome::Killed(n))
            }
            Effect::Handle => {}
        }
        if let Some((again, call)) = nr {
            if r.rax as i64 == -EINTR && pend::restarts(call, &action) {
                // `syscall` and `int 0x80` are two bytes: the thread makes
                // the call again.
                r.rax = again;
                r.rip -= 2;
            }
        }
        let t = &mut threads()[slot];
        let mask = t.saved.take().unwrap_or(t.mask);
        match enter_handler(lx, s.root, &from_regs(r), &info.to_fault(), &action, mask) {
            Some(start) => to_regs(&start, r),
            // As Linux: a frame it cannot take ends it with SIGSEGV.
            None => sched::end_process(Outcome::Killed(sig::SIGSEGV)),
        }
        super::ptrace::arm(r);
        return;
    }
    if let Some((again, _)) = nr.filter(|_| again_after_stop && r.rax as i64 == -EINTR) {
        // shortcut: a sleep starts over whole; keep what was left of it, as
        // Linux does, if a program under a tracer must keep time.
        r.rax = again;
        r.rip -= 2;
    }
    super::ptrace::arm(r);
    if let Some(m) = threads()[slot].saved.take() {
        threads()[slot].mask = m;
    }
}

/// `rt_sigsuspend(mask, size)`: waits with `mask` until a signal it lets
/// through arrives; the old mask comes back after its handler.
pub fn suspend(lx: &mut Lx, root: u64, a: [u64; 6]) -> i64 {
    if a[1] != SET_SIZE {
        return -EINVAL;
    }
    let Some(b) = user(lx, root, a[0], 8, false) else { return -EFAULT };
    let set = u64::from_le_bytes(b[..8].try_into().unwrap());
    let t = &mut threads()[sched::current_slot()];
    t.saved = Some(t.mask);
    t.mask = set & !sig::UNBLOCKABLE;
    while block(None).is_ok() {}
    -EINTR
}

/// Makes the call `f` of the running thread with the signal mask at `at`
/// (0: its own), as `ppoll`, `pselect` and `epoll_pwait` do. The old mask is
/// back at once, or after the handler of the signal that ended the call.
pub fn masked(lx: &mut Lx, root: u64, at: u64, size: u64, f: impl FnOnce(&mut Lx) -> Result<i64, i64>) -> Result<i64, i64> {
    if at == 0 {
        return f(lx);
    }
    if size != SET_SIZE {
        return Err(-EINVAL);
    }
    let set = u64::from_le_bytes(user(lx, root, at, 8, false).ok_or(-EFAULT)?.try_into().unwrap());
    let slot = sched::current_slot();
    let old = threads()[slot].mask;
    threads()[slot].mask = set & !sig::UNBLOCKABLE;
    let r = f(lx);
    let t = &mut threads()[slot];
    if r == Err(-EINTR) {
        t.saved = Some(old);
    } else {
        t.mask = old;
    }
    r
}

/// `rt_sigpending(set, size)`: the signals waiting (blocked) for the thread.
pub fn pending(lx: &mut Lx, root: u64, a: [u64; 6]) -> i64 {
    if a[1] > SET_SIZE {
        return -EINVAL;
    }
    let t = &threads()[sched::current_slot()];
    let set = (t.pending.set() | lx.pending.set()).to_le_bytes();
    match user(lx, root, a[0], a[1], true) {
        Some(b) => {
            b.copy_from_slice(&set[..a[1] as usize]);
            0
        }
        None => -EFAULT,
    }
}

/// `rt_sigtimedwait(set, info, timeout, size)`: takes a signal of `set`
/// that waits (or arrives before `timeout`), without its handler.
pub fn timed_wait(lx: &mut Lx, root: u64, a: [u64; 6]) -> i64 {
    if a[3] != SET_SIZE {
        return -EINVAL;
    }
    let Some(b) = user(lx, root, a[0], 8, false) else { return -EFAULT };
    let set = u64::from_le_bytes(b[..8].try_into().unwrap()) & !sig::UNBLOCKABLE;
    let until = if a[2] == 0 {
        None
    } else {
        let Some(t) = user(lx, root, a[2], 16, false) else { return -EFAULT };
        let Some(ns) = abi::read_timespec(&t[..16].try_into().unwrap()) else { return -EINVAL };
        Some(sched::now_ms().saturating_add(ns.div_ceil(1_000_000)))
    };
    let slot = sched::current_slot();
    loop {
        let t = &mut threads()[slot];
        if let Some(i) = t.pending.take(set).or_else(|| lx.pending.take(set)) {
            if a[1] != 0 {
                match user(lx, root, a[1], 128, true) {
                    Some(b) => b.copy_from_slice(&i.to_bytes()),
                    None => return -EFAULT,
                }
            }
            return i.sig as i64;
        }
        if until.is_some_and(|u| u <= sched::now_ms()) {
            return -EAGAIN;
        }
        if deliverable(lx) != 0 {
            return -EINTR;
        }
        threads()[slot].waiting = set;
        sched::block(until);
        threads()[slot].waiting = 0;
    }
}

/// What each of the three timers sends: ITIMER_REAL, ITIMER_VIRTUAL (the
/// program's own time) and ITIMER_PROF (and jinxed's for it).
/// shortcut: the last two count the same, both times together, until jinxed
/// tells them apart.
const RINGS: [u32; 3] = [pend::SIGALRM, pend::SIGVTALRM, pend::SIGPROF];

/// The clock of timer `which` of `lx`, in ms.
fn itimer_now(lx: &Lx, which: usize, now: u64) -> u64 {
    if which == 0 { now } else { super::jobs::cpu_ns(lx, false) / 1_000_000 }
}

/// `setitimer(which, new, old)` and `getitimer` (`new` 0).
pub fn itimer(lx: &mut Lx, root: u64, which: u64, new: u64, old: u64) -> i64 {
    if which > 2 {
        return -EINVAL;
    }
    let which = which as usize;
    let now = itimer_now(lx, which, sched::now_ms());
    let set = if new != 0 {
        let Some(b) = user(lx, root, new, 32, false) else { return -EFAULT };
        let w = |k: usize| u64::from_le_bytes(b[k..k + 8].try_into().unwrap());
        let (isec, iusec, vsec, vusec) = (w(0), w(8), w(16), w(24));
        if iusec >= 1_000_000 || vusec >= 1_000_000 || isec > 1 << 40 || vsec > 1 << 40 {
            return -EINVAL;
        }
        Some((isec * 1000 + iusec.div_ceil(1000), vsec * 1000 + vusec.div_ceil(1000)))
    } else {
        None
    };
    if old != 0 {
        let (at, every) = lx.itimers[which];
        let (every, left) = if at != 0 { (every, at.saturating_sub(now).max(1)) } else { (0, 0) };
        let mut b = [0u8; 32];
        for (k, ms) in [every, left].into_iter().enumerate() {
            b[k * 16..k * 16 + 8].copy_from_slice(&(ms / 1000).to_le_bytes());
            b[k * 16 + 8..k * 16 + 16].copy_from_slice(&(ms % 1000 * 1000).to_le_bytes());
        }
        match user(lx, root, old, 32, true) {
            Some(o) => o.copy_from_slice(&b),
            None => return -EFAULT,
        }
    }
    if let Some((every, value)) = set {
        lx.itimers[which] = (if value == 0 { 0 } else { now + value }, every);
    }
    0
}

/// `alarm(seconds)`: SIGALRM then (0: none); the seconds the last one had
/// left.
pub fn alarm(lx: &mut Lx, secs: u64) -> i64 {
    let now = sched::now_ms();
    let at = lx.itimers[0].0;
    let left = if at == 0 { 0 } else { at.saturating_sub(now).div_ceil(1000).max(1) };
    lx.itimers[0] = (if secs == 0 { 0 } else { now + secs.min(1 << 32) * 1000 }, 0);
    left as i64
}

/// The clock is at `now` (ms): programs whose timer rings get its signal.
pub fn tick(now: u64) {
    let ring = |at: u64, lx: &mut Lx, which: usize| {
        let (rings, every) = lx.itimers[which];
        if rings == 0 || lx.leader == 0 {
            return;
        }
        let now = itimer_now(lx, which, now);
        if rings <= now {
            lx.itimers[which].0 = if every == 0 { 0 } else { now + every };
            send(at, None, Info::kernel(RINGS[which]), false);
        }
    };
    for (at, lx) in super::all_mut() {
        ring(at, lx, 0);
    }
    // What counts the CPU time: only of the programs that spend some now. To
    // look at every task for each program there is would take longer than a
    // tick when there are many.
    for slot in sched::on_cpus() {
        let at = sched::linux_of(slot);
        if at == 0 {
            continue;
        }
        let lx = lx_at(at);
        ring(at, lx, 1);
        ring(at, lx, 2);
        // (Its `Job` is the main thread's.)
        if lx.leader != 0 {
            if let Some(slot) = sched::slot_of(lx.leader).filter(|&s| super::jobs::at(s).limits[RLIMIT_CPU][0] != u64::MAX) {
                if let Some(sig) = super::jobs::at(slot).over_cpu(super::jobs::cpu(slot).iter().sum()) {
                    send(at, None, Info::kernel(sig), false);
                }
            }
        }
    }
    super::timers::tick(now);
}

/// `rt_sigreturn`: the thread goes on as the frame below `r.rsp` says (its
/// handler returned). A frame it could not go on with ends the program.
#[inline(never)]
pub fn sigreturn(s: &mut Space, lx: &mut Lx, r: &mut Regs) {
    let restored = bytes::<{ sig::UC_READ as usize }>(lx, s.root, r.rsp).and_then(|uc| sig::restore(&uc, &from_regs(r)));
    let Some((c, mask, fp)) = restored else {
        sched::crashed(lang::key!("bad signal frame"), r.rip, 0);
    };
    if fp != 0 && !put_registers(lx, s.root, fp) {
        sched::crashed(lang::key!("bad signal frame"), r.rip, 0);
    }
    to_regs(&c, r);
    threads()[sched::current_slot()].mask = mask;
}

/// `sigreturn` (`rt`: `rt_sigreturn`) of an i386 thread: its handler
/// returned to the restorer, which popped the frame's first word (and,
/// without SA_SIGINFO, the signal number).
#[inline(never)]
pub fn sigreturn32(s: &mut Space, lx: &mut Lx, r: &mut Regs, rt: bool) {
    let frame = (r.rsp & 0xffff_ffff).checked_sub(if rt { 4 } else { 8 });
    let restored = frame.and_then(|f| user(lx, s.root, f, i386::frame_size(rt), false)).map(|b| i386::restore(b, &from_regs(r), rt));
    let Some((c, mask, fp)) = restored else {
        sched::crashed(lang::key!("bad signal frame"), r.rip, 0);
    };
    if fp != 0 && !put_registers(lx, s.root, fp.wrapping_add(i386::FP32_FXSAVE)) {
        sched::crashed(lang::key!("bad signal frame"), r.rip, 0);
    }
    to_regs(&c, r);
    // Back in compatibility mode, whatever the frame says.
    (r.cs, r.ss) = (crate::arch::gdt::USER_CODE32 as u64, crate::arch::gdt::USER_DATA as u64);
    threads()[sched::current_slot()].mask = mask;
}
