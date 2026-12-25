//! Signals a Linux program catches when it faults: the frame jinxed writes
//! on its stack before running its handler, and what `rt_sigreturn` takes
//! back from it. The layout is Linux's on x86_64 (`struct rt_sigframe`):
//! programs and their C libraries read and change it.
//!
//! ```text
//! frame + 0     return address (the action's restorer)
//! frame + 8     ucontext: flags, link, stack, sigcontext, signal mask
//! frame + 312   siginfo (128 bytes)
//! fp            the x87, SSE and AVX registers, with Linux's marks (`xstate`;
//!               64-aligned)
//! ```

use crate::xstate;

pub const SIGTRAP: u32 = 5;
pub const SIGILL: u32 = 4;
pub const SIGBUS: u32 = 7;
pub const SIGFPE: u32 = 8;
pub const SIGKILL: u32 = 9;
pub const SIGSEGV: u32 = 11;
pub const SIGSTOP: u32 = 19;
pub const NSIG: u32 = 64;

pub const SIG_DFL: u64 = 0;
pub const SIG_IGN: u64 = 1;

pub const SA_NOCLDSTOP: u64 = 1;
pub const SA_NOCLDWAIT: u64 = 2;
pub const SA_SIGINFO: u64 = 4;
pub const SA_ONSTACK: u64 = 0x0800_0000;
pub const SA_RESTORER: u64 = 0x0400_0000;
pub const SA_RESTART: u64 = 0x1000_0000;
pub const SA_NODEFER: u64 = 0x4000_0000;
pub const SA_RESETHAND: u64 = 0x8000_0000;

pub const SS_ONSTACK: u32 = 1;
pub const SS_DISABLE: u32 = 2;
pub const SS_AUTODISARM: u32 = 1 << 31;
pub const MINSIGSTKSZ: u64 = 2048;

/// `rt_sigprocmask`'s `how`.
pub const SIG_BLOCK: u64 = 0;
pub const SIG_UNBLOCK: u64 = 1;
pub const SIG_SETMASK: u64 = 2;

/// The bytes of a signal set (`sigsetsize` must be this).
pub const SET_SIZE: u64 = 8;

/// SIGKILL and SIGSTOP: no mask holds them.
pub const UNBLOCKABLE: u64 = bit(SIGKILL) | bit(SIGSTOP);

/// The bit of `sig` in a signal set.
pub const fn bit(sig: u32) -> u64 {
    1 << (sig - 1)
}

/// What a program asked for one signal (`struct sigaction` as the kernel
/// takes it: handler, flags, restorer, mask).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Action {
    pub handler: u64,
    pub flags: u64,
    pub restorer: u64,
    pub mask: u64,
}

impl Action {
    pub const SIZE: usize = 32;

    pub fn from_bytes(b: &[u8]) -> Action {
        let w = |k: usize| u64::from_le_bytes(b[k..k + 8].try_into().unwrap());
        Action { handler: w(0), flags: w(8), restorer: w(16), mask: w(24) & !UNBLOCKABLE }
    }

    pub fn to_bytes(&self) -> [u8; 32] {
        let mut b = [0; 32];
        for (k, v) in [self.handler, self.flags, self.restorer, self.mask].into_iter().enumerate() {
            b[k * 8..k * 8 + 8].copy_from_slice(&v.to_le_bytes());
        }
        b
    }

    /// A function of the program runs for it (not the default, not ignored).
    pub fn catches(&self) -> bool {
        self.handler != SIG_DFL && self.handler != SIG_IGN
    }

    /// As the action of SIGCHLD: the program never waits for its children.
    /// SIG_DFL ignores the signal too, but its children stay to be waited for.
    pub fn reaps(&self) -> bool {
        self.handler == SIG_IGN || self.flags & SA_NOCLDWAIT != 0
    }
}

/// A thread's alternate signal stack (`sigaltstack`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AltStack {
    pub sp: u64,
    pub size: u64,
    pub flags: u32,
}

impl AltStack {
    pub const OFF: AltStack = AltStack { sp: 0, size: 0, flags: SS_DISABLE };
    pub const SIZE: usize = 24;

    pub fn enabled(&self) -> bool {
        self.flags & SS_DISABLE == 0
    }

    /// Is `rsp` on it?
    pub fn holds(&self, rsp: u64) -> bool {
        self.enabled() && rsp > self.sp && rsp - self.sp <= self.size
    }

    /// `stack_t` as `sigaltstack` gives it back, for a thread at `rsp`.
    pub fn to_bytes(&self, rsp: u64) -> [u8; 24] {
        let flags = if self.holds(rsp) { SS_ONSTACK } else { self.flags & SS_DISABLE };
        let mut b = [0; 24];
        b[0..8].copy_from_slice(&self.sp.to_le_bytes());
        b[8..12].copy_from_slice(&flags.to_le_bytes());
        b[16..24].copy_from_slice(&self.size.to_le_bytes());
        b
    }

    /// A new one from `stack_t`, or the error `sigaltstack` returns.
    pub fn from_bytes(b: &[u8]) -> Result<AltStack, i64> {
        let sp = u64::from_le_bytes(b[0..8].try_into().unwrap());
        let flags = u32::from_le_bytes(b[8..12].try_into().unwrap());
        let size = u64::from_le_bytes(b[16..24].try_into().unwrap());
        if flags & !(SS_DISABLE | SS_AUTODISARM) != 0 {
            return Err(-super::abi::EINVAL);
        }
        if flags & SS_DISABLE != 0 {
            return Ok(AltStack::OFF);
        }
        if size < MINSIGSTKSZ {
            return Err(-super::abi::ENOMEM);
        }
        if sp.checked_add(size).is_none() {
            return Err(-super::abi::EINVAL);
        }
        Ok(AltStack { sp, size, flags: 0 })
    }
}

/// The registers, in `sigcontext` order.
pub const R8: usize = 0;
pub const R9: usize = 1;
pub const R10: usize = 2;
pub const R11: usize = 3;
pub const R12: usize = 4;
pub const R13: usize = 5;
pub const R14: usize = 6;
pub const R15: usize = 7;
pub const RDI: usize = 8;
pub const RSI: usize = 9;
pub const RBP: usize = 10;
pub const RBX: usize = 11;
pub const RDX: usize = 12;
pub const RAX: usize = 13;
pub const RCX: usize = 14;
pub const RSP: usize = 15;
pub const RIP: usize = 16;
pub const EFLAGS: usize = 17;

/// A thread's registers as a handler sees them (and may change them).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Context {
    pub gregs: [u64; 18],
    /// Code and stack segments: kept, whatever the frame says.
    pub cs: u64,
    pub ss: u64,
}

/// Why a fault became a signal (`siginfo` and the trap fields).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fault {
    pub sig: u32,
    pub code: i32,
    /// `si_addr`.
    pub addr: u64,
    pub trapno: u64,
    pub error: u64,
    pub cr2: u64,
    /// `si_status` (a child's exit code or signal, for SIGCHLD).
    /// Or `si_value` (a `sigqueue`).
    pub status: i64,
    /// `si_errno`: the number a seccomp filter gives.
    pub errno: i32,
}

const SI_KERNEL: i32 = 0x80;
const ILL_ILLOPN: i32 = 2;
const FPE_INTDIV: i32 = 1;
const FPE_FLTINV: i32 = 7;
const SEGV_MAPERR: i32 = 1;
const SEGV_ACCERR: i32 = 2;
const BUS_ADRALN: i32 = 1;
const TRAP_TRACE: i32 = 2;

/// The signal a CPU exception (`vector`, `error` code) sends the program,
/// as Linux sends it; `None`: it only ends it. `area`: a page fault's
/// address is in one of the program's areas (it broke the area's rights).
pub fn fault(vector: u64, error: u64, rip: u64, cr2: u64, area: bool) -> Option<Fault> {
    let (sig, code, addr) = match vector {
        0 => (SIGFPE, FPE_INTDIV, rip),
        1 | 3 => (SIGTRAP, if vector == 3 { SI_KERNEL } else { TRAP_TRACE }, 0),
        4 | 5 | 12 | 13 => (SIGSEGV, SI_KERNEL, 0),
        6 => (SIGILL, ILL_ILLOPN, rip),
        14 => (SIGSEGV, if area { SEGV_ACCERR } else { SEGV_MAPERR }, cr2),
        16 | 19 => (SIGFPE, FPE_FLTINV, rip),
        17 => (SIGBUS, BUS_ADRALN, cr2),
        _ => return None,
    };
    Some(Fault { sig, code, addr, trapno: vector, error, cr2: if vector == 14 { cr2 } else { 0 }, status: 0, errno: 0 })
}

/// Where the frame goes: `frame` (its first byte, the return address),
/// `fp` (the FPU state) and the bytes from `frame` to the end of it all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub frame: u64,
    pub fp: u64,
    pub len: u64,
}

/// The return address, the ucontext and the siginfo.
pub const FRAME_SIZE: u64 = 8 + UC_SIZE + INFO_SIZE;
const UC_SIZE: u64 = 304;
const INFO_SIZE: u64 = 128;
/// Bytes below the stack pointer a function may use without moving it.
const RED_ZONE: u64 = 128;

const UC: usize = 8;
/// `uc_flags`: more than `fxsave`'s bytes at `fp`; the stack segment is there,
/// and is what it goes back to.
const UC_FP_XSTATE: u64 = 1;
const UC_SIGCONTEXT_SS: u64 = 2;
const UC_STRICT_RESTORE_SS: u64 = 4;
const UC_STACK: usize = UC + 16;
const MCONTEXT: usize = UC + 40;
const CSGSFS: usize = MCONTEXT + 18 * 8;
const ERR: usize = MCONTEXT + 19 * 8;
const TRAPNO: usize = MCONTEXT + 20 * 8;
const OLDMASK: usize = MCONTEXT + 21 * 8;
const CR2: usize = MCONTEXT + 22 * 8;
const FPSTATE: usize = MCONTEXT + 23 * 8;
const SIGMASK: usize = UC + 296;
const INFO: usize = UC + UC_SIZE as usize;

/// Where a frame goes for a thread at `rsp`: on its stack below the red
/// zone, or at the top of `alt` (its alternate stack, when it is switching
/// to it), with `fp_size` bytes of FPU state (`xstate::frame_size`). `None` if
/// that wraps, or is more than `alt` has.
pub fn place(rsp: u64, alt: Option<&AltStack>, fp_size: u64) -> Option<Place> {
    let top = match alt {
        Some(a) => a.sp.checked_add(a.size)?,
        None => rsp.checked_sub(RED_ZONE)?,
    };
    let fp = top.checked_sub(fp_size)? & !63;
    // As after a call: rsp + 8 is a multiple of 16 when the handler starts.
    let frame = (fp.checked_sub(FRAME_SIZE)? & !15).checked_sub(8)?;
    let fits = alt.is_none_or(|a| frame >= a.sp);
    fits.then_some(Place { frame, fp, len: fp + fp_size - frame })
}

/// The most a frame of `fp_size` bytes of FPU state takes of an alternate stack
/// (`AT_MINSIGSTKSZ`), an i386 one too.
pub fn frame_max(fp_size: u64) -> u64 {
    FRAME_SIZE.max(super::i386::FRAME_MAX) + fp_size + 64 + 16
}

/// Should a fault in a thread at `rsp`, caught by `action`, move to the
/// alternate stack `alt`?
pub fn use_alt<'a>(action: &Action, alt: &'a AltStack, rsp: u64) -> Option<&'a AltStack> {
    (action.flags & SA_ONSTACK != 0 && alt.enabled() && !alt.holds(rsp)).then_some(alt)
}

/// Writes the frame (the `p.len` bytes from `p.frame`) into `out`: the
/// thread's `ctx`, its signal mask before the handler (`mask`), its
/// alternate stack and FPU state (`fx`, as `arch::fpu` saved it, with
/// `features` in XCR0).
#[allow(clippy::too_many_arguments)]
pub fn write_frame(out: &mut [u8], p: &Place, ctx: &Context, f: &Fault, action: &Action, mask: u64, alt: &AltStack, fx: &[u8], features: u64) {
    out.fill(0);
    let put = |out: &mut [u8], at: usize, v: u64| out[at..at + 8].copy_from_slice(&v.to_le_bytes());
    put(out, 0, action.restorer);
    put(out, UC, UC_SIGCONTEXT_SS | UC_STRICT_RESTORE_SS | if fx.len() > xstate::LEGACY { UC_FP_XSTATE } else { 0 });
    out[UC_STACK..UC_STACK + 24].copy_from_slice(&alt.to_bytes(ctx.gregs[RSP]));
    for (i, v) in ctx.gregs.iter().enumerate() {
        put(out, MCONTEXT + i * 8, *v);
    }
    put(out, CSGSFS, (ctx.cs & 0xffff) | (ctx.ss & 0xffff) << 48);
    put(out, ERR, f.error);
    put(out, TRAPNO, f.trapno);
    put(out, OLDMASK, mask);
    put(out, CR2, f.cr2);
    put(out, FPSTATE, p.fp);
    put(out, SIGMASK, mask);
    out[INFO..INFO + 4].copy_from_slice(&(f.sig as i32).to_le_bytes());
    out[INFO + 4..INFO + 8].copy_from_slice(&f.errno.to_le_bytes());
    out[INFO + 8..INFO + 12].copy_from_slice(&f.code.to_le_bytes());
    put(out, INFO + 16, f.addr);
    out[INFO + 24..INFO + 32].copy_from_slice(&f.status.to_le_bytes());
    let at = (p.fp - p.frame) as usize;
    xstate::write(&mut out[at..], fx, features, 0);
}

/// An address the program may run or keep its stack at (below 2^47:
/// canonical, not the kernel's). `iretq` to any other faults in the kernel.
pub fn user_addr(a: u64) -> bool {
    a < 0x0000_8000_0000_0000
}

/// The registers the handler starts with, the frame at `p` written;
/// `None` if the handler is not at a user address.
pub fn enter(ctx: &Context, p: &Place, sig: u32, action: &Action) -> Option<Context> {
    if !user_addr(action.handler) {
        return None;
    }
    let mut c = *ctx;
    c.gregs[RIP] = action.handler;
    c.gregs[RSP] = p.frame;
    c.gregs[RDI] = sig as u64;
    c.gregs[RSI] = p.frame + INFO as u64;
    c.gregs[RDX] = p.frame + UC as u64;
    c.gregs[RAX] = 0;
    // Off: trap (TF), direction (DF) and resume (RF), as Linux.
    c.gregs[EFLAGS] &= !(0x100 | 0x400 | 0x1_0000);
    Some(c)
}

/// The mask while the handler runs: the one before, the action's, and the
/// signal itself unless SA_NODEFER.
pub fn handler_mask(mask: u64, action: &Action, sig: u32) -> u64 {
    let own = if action.flags & SA_NODEFER != 0 { 0 } else { bit(sig) };
    (mask | action.mask | own) & !UNBLOCKABLE
}

/// The flags a program may set through `rt_sigreturn` (Linux's
/// FIX_EFLAGS: AC, OF, DF, TF, SF, ZF, AF, PF, CF, RF).
pub const USER_FLAGS: u64 = 0x5_0DD5;
/// Interrupts on.
const IF: u64 = 0x200;

/// What `rt_sigreturn` restores from the ucontext (`uc`, at least 304
/// bytes): the registers (segments and system flags kept from `now`), the
/// signal mask and where the FPU state is (0: none). `None` if the program
/// could not go on with those registers (an address outside user space).
pub fn restore(uc: &[u8], now: &Context) -> Option<(Context, u64, u64)> {
    let get = |at: usize| u64::from_le_bytes(uc[at - UC..at - UC + 8].try_into().unwrap());
    let mut c = *now;
    for i in 0..18 {
        c.gregs[i] = get(MCONTEXT + i * 8);
    }
    c.gregs[EFLAGS] = (c.gregs[EFLAGS] & USER_FLAGS) | (now.gregs[EFLAGS] & !USER_FLAGS) | IF;
    if !user_addr(c.gregs[RIP]) || !user_addr(c.gregs[RSP]) {
        return None;
    }
    Some((c, get(SIGMASK) & !UNBLOCKABLE, get(FPSTATE)))
}

/// Bytes of the ucontext `restore` reads.
pub const UC_READ: u64 = UC_SIZE;

#[cfg(test)]
mod tests {
    use super::*;

    const FP_SIZE: u64 = 512;

    fn ctx() -> Context {
        let mut c = Context { gregs: [0; 18], cs: 0x23, ss: 0x1b };
        for (i, g) in c.gregs.iter_mut().enumerate() {
            *g = 0x1000 + i as u64;
        }
        c.gregs[RSP] = 0x7f_ffff_e123;
        c.gregs[RIP] = 0x10_0000_1234;
        c.gregs[EFLAGS] = 0x202 | 0x400 | 0x100;
        c
    }

    const ACTION: Action = Action { handler: 0x4000_1000, flags: SA_SIGINFO | SA_RESTORER, restorer: 0x4000_2000, mask: bit(10) };

    #[test]
    fn faults_become_linux_signals() {
        let ill = fault(6, 0, 0x5000, 0, false).unwrap();
        assert_eq!((ill.sig, ill.code, ill.addr), (SIGILL, 2, 0x5000));
        let segv = fault(14, 4, 0x5000, 0x9000, false).unwrap();
        assert_eq!((segv.sig, segv.code, segv.addr, segv.cr2), (SIGSEGV, 1, 0x9000, 0x9000));
        assert_eq!(fault(14, 4, 0x5000, 0x9000, true).unwrap().code, 2);
        assert_eq!(fault(0, 0, 0x5000, 0, false).unwrap().sig, SIGFPE);
        assert_eq!(fault(13, 0, 0x5000, 0, false).unwrap().sig, SIGSEGV);
        assert_eq!(fault(3, 0, 0x5000, 0, false).unwrap().sig, SIGTRAP);
        assert_eq!(fault(17, 0, 0x5000, 0x77, false).unwrap().sig, SIGBUS);
        assert_eq!(fault(8, 0, 0, 0, false), None);
        assert_eq!(fault(2, 0, 0, 0, false), None);
    }

    #[test]
    fn the_frame_sits_below_the_red_zone_and_aligned() {
        let p = place(0x7f_ffff_e123, None, FP_SIZE).unwrap();
        assert_eq!(p.fp % 64, 0);
        assert!(p.fp + FP_SIZE <= 0x7f_ffff_e123 - 128);
        assert_eq!((p.frame + 8) % 16, 0);
        assert!(p.frame + FRAME_SIZE <= p.fp);
        assert_eq!(p.frame + p.len, p.fp + FP_SIZE);
        assert_eq!(place(100, None, FP_SIZE), None);
        let alt = AltStack { sp: 0x20_0000, size: 0x4000, flags: 0 };
        let p = place(0x7f_ffff_e123, Some(&alt), FP_SIZE).unwrap();
        assert!(p.frame >= alt.sp && p.fp + FP_SIZE <= alt.sp + alt.size);
        let wraps = AltStack { sp: u64::MAX - 10, size: 0x4000, flags: 0 };
        assert_eq!(place(0x7f_ffff_e123, Some(&wraps), FP_SIZE), None);
        // AVX-512's registers do not fit in the smallest one.
        let least = AltStack { sp: 0x20_0000, size: MINSIGSTKSZ, flags: 0 };
        assert!(place(0x7f_ffff_e123, Some(&least), FP_SIZE).is_some());
        assert_eq!(place(0x7f_ffff_e123, Some(&least), 2692), None);
        for size in [512, 836, 2692] {
            for sp in [0x20_0000, 0x20_0008, 0x20_0039] {
                assert!(place(0x7f_ffff_e123, Some(&AltStack { sp, size: frame_max(size), flags: 0 }), size).is_some());
            }
        }
    }

    #[test]
    fn the_alternate_stack_is_used_once() {
        let alt = AltStack { sp: 0x20_0000, size: 0x4000, flags: 0 };
        let onstack = Action { flags: SA_ONSTACK, ..ACTION };
        assert_eq!(use_alt(&onstack, &alt, 0x7f_0000), Some(&alt));
        // Already on it (a fault in the handler): stays where it is.
        assert_eq!(use_alt(&onstack, &alt, 0x20_1000), None);
        assert_eq!(use_alt(&ACTION, &alt, 0x7f_0000), None);
        assert_eq!(use_alt(&onstack, &AltStack::OFF, 0x7f_0000), None);
    }

    #[test]
    fn a_frame_gives_back_what_it_saved() {
        let c = ctx();
        let f = fault(6, 0, c.gregs[RIP], 0, false).unwrap();
        let p = place(c.gregs[RSP], None, FP_SIZE).unwrap();
        let mut fx = [0u8; 512];
        fx[24] = 0x80;
        fx[300] = 7;
        let mut out = vec![0u8; p.len as usize];
        write_frame(&mut out, &p, &c, &f, &ACTION, bit(3), &AltStack::OFF, &fx, 0);
        assert_eq!(&out[0..8], &ACTION.restorer.to_le_bytes());
        // siginfo: signal, code, address.
        assert_eq!(&out[312..316], &4i32.to_le_bytes());
        assert_eq!(&out[320..324], &2i32.to_le_bytes());
        assert_eq!(&out[328..336], &c.gregs[RIP].to_le_bytes());
        // sigcontext: rip at gregs[16], the FPU state's address.
        assert_eq!(&out[48 + 16 * 8..48 + 17 * 8], &c.gregs[RIP].to_le_bytes());
        assert_eq!(&out[48 + 23 * 8..48 + 24 * 8], &p.fp.to_le_bytes());
        let at = (p.fp - p.frame) as usize;
        assert_eq!(out[at + 300], 7);
        // The alternate stack is off.
        assert_eq!(&out[32..36], &SS_DISABLE.to_le_bytes());

        let e = enter(&c, &p, 4, &ACTION).unwrap();
        assert_eq!((e.gregs[RIP], e.gregs[RSP], e.gregs[RDI]), (ACTION.handler, p.frame, 4));
        assert_eq!((e.gregs[RSI], e.gregs[RDX]), (p.frame + 312, p.frame + 8));
        assert_eq!(e.gregs[EFLAGS] & (0x100 | 0x400), 0);

        // The handler moves rip on; rt_sigreturn finds rsp = frame + 8.
        let mut uc = out[8..8 + 304].to_vec();
        uc[40 + 16 * 8..40 + 17 * 8].copy_from_slice(&(c.gregs[RIP] + 2).to_le_bytes());
        let (r, mask, fp) = restore(&uc, &e).unwrap();
        let mut want = c;
        want.gregs[RIP] += 2;
        assert_eq!(r, want);
        assert_eq!((mask, fp), (bit(3), p.fp));
    }

    #[test]
    fn sigreturn_keeps_the_kernel_safe() {
        let c = ctx();
        let p = place(c.gregs[RSP], None, FP_SIZE).unwrap();
        let mut out = vec![0u8; p.len as usize];
        write_frame(&mut out, &p, &c, &fault(6, 0, 1, 0, false).unwrap(), &ACTION, 0, &AltStack::OFF, &[0; 512], 0);
        let uc = |out: &[u8]| out[8..8 + 304].to_vec();
        let set = |out: &mut Vec<u8>, reg: usize, v: u64| out[48 + reg * 8..56 + reg * 8].copy_from_slice(&v.to_le_bytes());
        // Interrupts stay on, IOPL stays 0, the segments stay the program's.
        set(&mut out, EFLAGS, 0x3000 | 0x4_0000 | 0x1);
        let mut csgsfs = out.clone();
        csgsfs[48 + 18 * 8] = 0x08; // a kernel code segment
        let (r, _, _) = restore(&uc(&csgsfs), &c).unwrap();
        assert_eq!(r.gregs[EFLAGS] & 0x3000, 0);
        assert_eq!(r.gregs[EFLAGS] & 0x4_0201, 0x4_0201);
        assert_eq!((r.cs, r.ss), (0x23, 0x1b));
        // No kernel or non-canonical addresses.
        let mut bad = out.clone();
        set(&mut bad, RIP, 0xffff_8000_0000_0000);
        assert_eq!(restore(&uc(&bad), &c), None);
        let mut bad = out.clone();
        set(&mut bad, RIP, 0x0000_8000_0000_0000);
        assert_eq!(restore(&uc(&bad), &c), None);
        let mut bad = out;
        set(&mut bad, RSP, 0xdead_0000_0000_0000);
        assert_eq!(restore(&uc(&bad), &c), None);
        // SIGKILL and SIGSTOP cannot be masked through the frame.
        let mut m = vec![0u8; 304];
        m[296..304].copy_from_slice(&u64::MAX.to_le_bytes());
        m[40 + RSP * 8..48 + RSP * 8].copy_from_slice(&0x1000u64.to_le_bytes());
        assert_eq!(restore(&m, &c).unwrap().1, !UNBLOCKABLE);
    }

    #[test]
    fn a_handler_outside_user_space_is_refused() {
        let c = ctx();
        let p = place(c.gregs[RSP], None, FP_SIZE).unwrap();
        for h in [0x0000_8000_0000_0000, 0xffff_8000_0000_1000, u64::MAX] {
            assert_eq!(enter(&c, &p, 4, &Action { handler: h, ..ACTION }), None);
        }
        assert!(enter(&c, &p, 4, &Action { handler: 0x7fff_ffff_f000, ..ACTION }).is_some());
    }

    #[test]
    fn handlers_mask_their_signal_unless_told() {
        assert_eq!(handler_mask(bit(3), &ACTION, 4), bit(3) | bit(10) | bit(4));
        let nodefer = Action { flags: SA_NODEFER, ..ACTION };
        assert_eq!(handler_mask(0, &nodefer, 4), bit(10));
        let all = Action { mask: u64::MAX, ..ACTION };
        assert_eq!(handler_mask(0, &all, 4) & UNBLOCKABLE, 0);
    }

    #[test]
    fn actions_and_stacks_read_as_linux_writes_them() {
        let a = Action::from_bytes(&ACTION.to_bytes());
        assert_eq!(a, ACTION);
        assert!(a.catches());
        assert!(!Action::default().catches());
        assert!(!Action { handler: SIG_IGN, ..ACTION }.catches());
        assert!(Action { handler: SIG_IGN, ..ACTION }.reaps());
        assert!(Action { flags: SA_NOCLDWAIT, ..ACTION }.reaps());
        assert!(!ACTION.reaps() && !Action::default().reaps());
        assert_eq!(Action::from_bytes(&Action { mask: u64::MAX, ..ACTION }.to_bytes()).mask, !UNBLOCKABLE);

        let alt = AltStack { sp: 0x20_0000, size: 0x4000, flags: 0 };
        assert_eq!(AltStack::from_bytes(&alt.to_bytes(0)), Ok(alt));
        assert_eq!(&alt.to_bytes(0x20_1000)[8..12], &SS_ONSTACK.to_le_bytes());
        assert_eq!(AltStack::from_bytes(&AltStack::OFF.to_bytes(0)), Ok(AltStack::OFF));
        let small = AltStack { size: 100, ..alt };
        assert_eq!(AltStack::from_bytes(&small.to_bytes(0)), Err(-super::super::abi::ENOMEM));
        let mut odd = alt.to_bytes(0);
        odd[8] = 4;
        assert_eq!(AltStack::from_bytes(&odd), Err(-super::super::abi::EINVAL));
    }
}
