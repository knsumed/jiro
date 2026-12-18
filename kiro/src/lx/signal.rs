//! Signals Linux programs catch when they fault (an invalid instruction, a
//! page they may not touch...): kiro runs the program's handler on a frame
//! as Linux builds it, and `rt_sigreturn` goes back to where the handler
//! says. Firefox's JavaScript engine needs this: WebAssembly traps with
//! `ud2` and goes on in its SIGILL handler.
//!
//! What another program sends with `kill` still ends the target, handler or
//! not: kiro delivers only the signals of a thread's own faults.

use core::ptr::addr_of_mut;

use kiro::linux::abi::{EFAULT, EINVAL, EPERM};
use kiro::linux::signal::{self as sig, Action, AltStack, Context, SET_SIZE};
use kiro::tasks::MAX_TASKS;

use super::mem::user;
use super::Lx;
use crate::arch::idt::ExceptionFrame;
use crate::arch::syscall64::Regs;
use crate::process::Space;
use crate::{arch, sched};

/// What each thread (task slot) has of its own: its signal mask and its
/// alternate stack.
#[derive(Clone, Copy)]
struct Thread {
    mask: u64,
    alt: AltStack,
}

const FRESH: Thread = Thread { mask: 0, alt: AltStack::OFF };

static mut THREADS: [Thread; MAX_TASKS] = [FRESH; MAX_TASKS];

fn threads() -> &'static mut [Thread; MAX_TASKS] {
    // SAFETY: kiro runs one task at a time, interrupts off in the kernel.
    unsafe { &mut *addr_of_mut!(THREADS) }
}

/// The task in `slot` started as a copy of the one in `parent`: a thread
/// (its mask, no alternate stack) or a process (both).
pub fn started(slot: usize, parent: usize, thread: bool) {
    let p = threads()[parent];
    threads()[slot] = Thread { mask: p.mask, alt: if thread { AltStack::OFF } else { p.alt } };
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
}

fn from_regs(r: &Regs) -> Context {
    Context {
        gregs: [r.r8, r.r9, r.r10, r.r11, r.r12, r.r13, r.r14, r.r15, r.rdi, r.rsi, r.rbp, r.rbx, r.rdx, r.rax, r.rcx, r.rsp, r.rip, r.rflags],
        cs: r.cs,
        ss: r.ss,
    }
}

fn to_regs(c: &Context, r: &mut Regs) {
    let g = &c.gregs;
    (r.r8, r.r9, r.r10, r.r11, r.r12, r.r13, r.r14, r.r15) = (g[0], g[1], g[2], g[3], g[4], g[5], g[6], g[7]);
    (r.rdi, r.rsi, r.rbp, r.rbx, r.rdx, r.rax, r.rcx, r.rsp) = (g[8], g[9], g[10], g[11], g[12], g[13], g[14], g[15]);
    (r.rip, r.rflags) = (g[sig::RIP], g[sig::EFLAGS]);
}

#[repr(C, align(64))]
struct Fx([u8; 512]);

/// The program's FPU and SSE state, as it is now (kiro itself does not use
/// them, so they are the program's).
fn fxsave() -> Fx {
    let mut fx = Fx([0; 512]);
    // SAFETY: a 512-byte, 64-aligned buffer.
    unsafe { core::arch::asm!("fxsave64 [{}]", in(reg) fx.0.as_mut_ptr(), options(nostack)) };
    fx
}

/// Loads `fx` (its MXCSR made valid) as the program's FPU state.
fn fxrstor(mut fx: Fx) {
    let mask = u32::from_le_bytes(fxsave().0[28..32].try_into().unwrap());
    sig::clean_fx(&mut fx.0, if mask == 0 { 0xffbf } else { mask });
    // SAFETY: as above; MXCSR holds only bits the CPU allows.
    unsafe { core::arch::asm!("fxrstor64 [{}]", in(reg) fx.0.as_ptr(), options(nostack)) };
}

/// A Linux program's thread faulted (`f`, from user mode): if it catches
/// the signal, `f` now starts its handler. False: the program must end.
pub fn fault(f: &mut ExceptionFrame) -> bool {
    let Some((s, lx)) = super::current() else { return false };
    let cr2 = arch::cr2();
    let area = f.vector == 14 && lx.vmas.find(cr2).is_some();
    let Some(fault) = sig::fault(f.vector, f.error, f.rip, cr2, area) else { return false };
    let slot = sched::current_slot();
    let me = threads()[slot];
    let action = lx.actions[(fault.sig - 1) as usize];
    // Blocked or not caught: Linux ends the program too.
    if !action.catches() || me.mask & sig::bit(fault.sig) != 0 || action.flags & sig::SA_RESTORER == 0 {
        return false;
    }
    let ctx = from_frame(f);
    if !sig::user_addr(action.handler) {
        return false;
    }
    let Some(p) = sig::place(ctx.gregs[sig::RSP], sig::use_alt(&action, &me.alt, ctx.gregs[sig::RSP])) else { return false };
    let fx = fxsave();
    // A stack it cannot write: nowhere to run the handler.
    let Some(out) = user(lx, s.root, p.frame, p.len, true) else { return false };
    sig::write_frame(out, &p, &ctx, &fault, &action, me.mask, &me.alt, &fx.0);
    let Some(start) = sig::enter(&ctx, &p, fault.sig, &action) else { return false };
    to_frame(&start, f);
    threads()[slot].mask = sig::handler_mask(me.mask, &action, fault.sig);
    if action.flags & sig::SA_RESETHAND != 0 {
        lx.actions[(fault.sig - 1) as usize] = Action::default();
    }
    true
}

/// `rt_sigreturn`: the thread goes on as the frame below `r.rsp` says (its
/// handler returned). A frame it could not go on with ends the program.
pub fn sigreturn(s: &mut Space, lx: &mut Lx, r: &mut Regs) {
    let restored = user(lx, s.root, r.rsp, sig::UC_READ, false).and_then(|uc| sig::restore(uc, &from_regs(r)));
    let Some((c, mask, fp)) = restored else {
        sched::crashed("bad signal frame", r.rip, 0);
    };
    if fp != 0 {
        let Some(b) = user(lx, s.root, fp, sig::FP_SIZE, false) else {
            sched::crashed("bad signal frame", r.rip, 0);
        };
        let mut fx = Fx([0; 512]);
        fx.0.copy_from_slice(b);
        fxrstor(fx);
    }
    to_regs(&c, r);
    threads()[sched::current_slot()].mask = mask;
}
