//! What a debugger (strace, gdb) and jinxed say to each other: requests,
//! the registers of the program it traces, and the `wait4` status of a stop.

use super::bpf::{ARCH_I386, ARCH_X86_64};
use super::signal::{user_addr, Context, EFLAGS, RIP, RSP, USER_FLAGS};

pub const TRACEME: u64 = 0;
pub const PEEKTEXT: u64 = 1;
pub const PEEKDATA: u64 = 2;
pub const PEEKUSER: u64 = 3;
pub const POKETEXT: u64 = 4;
pub const POKEDATA: u64 = 5;
pub const POKEUSER: u64 = 6;
pub const CONT: u64 = 7;
pub const KILL: u64 = 8;
pub const SINGLESTEP: u64 = 9;
pub const GETREGS: u64 = 12;
pub const SETREGS: u64 = 13;
pub const GETFPREGS: u64 = 14;
pub const SETFPREGS: u64 = 15;
pub const ATTACH: u64 = 16;
pub const DETACH: u64 = 17;
pub const SYSCALL: u64 = 24;
pub const SETOPTIONS: u64 = 0x4200;
pub const GETEVENTMSG: u64 = 0x4201;
pub const GETSIGINFO: u64 = 0x4202;
pub const SETSIGINFO: u64 = 0x4203;
pub const GETREGSET: u64 = 0x4204;
pub const SETREGSET: u64 = 0x4205;
pub const SEIZE: u64 = 0x4206;
pub const INTERRUPT: u64 = 0x4207;
pub const LISTEN: u64 = 0x4208;
pub const GETSIGMASK: u64 = 0x420a;
pub const SETSIGMASK: u64 = 0x420b;
pub const GET_SYSCALL_INFO: u64 = 0x420e;

/// Options: a stop at a call is told from a SIGTRAP; children, threads and
/// `execve` are told, seccomp filters ask; the traced die with the tracer.
/// (VFORKDONE is taken, and never comes: `vfork` is a `fork` here.)
pub const O_SYSGOOD: u32 = 1;
pub const O_FORK: u32 = 2;
pub const O_VFORK: u32 = 4;
pub const O_CLONE: u32 = 8;
pub const O_EXEC: u32 = 0x10;
pub const O_EXIT: u32 = 0x40;
pub const O_SECCOMP: u32 = 0x80;
pub const O_EXITKILL: u32 = 0x10_0000;
pub const OPTIONS: u32 = O_SYSGOOD | O_FORK | O_VFORK | O_CLONE | O_EXEC | 0x20 | O_EXIT | O_SECCOMP | O_EXITKILL;

pub const EVENT_FORK: u32 = 1;
pub const EVENT_CLONE: u32 = 3;
pub const EVENT_EXEC: u32 = 4;
pub const EVENT_EXIT: u32 = 6;
pub const EVENT_SECCOMP: u32 = 7;
pub const EVENT_STOP: u32 = 128;

pub const SIGTRAP: u32 = 5;

/// The `wait4` status of a thread that stopped by `sig`, for `event` (0: none).
pub fn stopped(sig: u32, event: u32) -> u32 {
    event << 16 | sig << 8 | 0x7f
}

/// `struct user_regs_struct`.
pub const REGS: usize = 27 * 8;
/// Where each of `Context::gregs` is in it.
const PLACES: [usize; 18] = [9, 8, 7, 6, 3, 2, 1, 0, 14, 13, 4, 5, 12, 10, 11, 19, 16, 18];
const ORIG_RAX: usize = 15;
const CS: usize = 17;
const SS: usize = 20;
const FS_BASE: usize = 21;
const GS_BASE: usize = 22;

/// The registers a debugger sees: those of `c`, the call it is in (`orig`),
/// where its thread data is. The segments are Linux's: debuggers tell a
/// 32-bit program (`compat`) by them.
pub fn regs(c: &Context, orig: u64, bases: (u64, u64), compat: bool) -> [u8; REGS] {
    let mut w = [0u64; 27];
    for (p, v) in PLACES.iter().zip(c.gregs) {
        w[*p] = v;
    }
    (w[ORIG_RAX], w[CS], w[SS]) = (orig, if compat { 0x23 } else { 0x33 }, 0x2b);
    (w[FS_BASE], w[GS_BASE]) = bases;
    let mut b = [0; REGS];
    for (b, v) in b.chunks_exact_mut(8).zip(w) {
        b.copy_from_slice(&v.to_le_bytes());
    }
    b
}

/// The registers a debugger gives (`b`) to the program that has those of
/// `now`: with them the call's number, and the bases of FS and GS. The
/// segments and the system's flags stay. None: the program could not go on
/// there.
pub fn set_regs(b: &[u8; REGS], now: &Context, compat: bool) -> Option<(Context, u64, (u64, u64))> {
    let w = |i: usize| u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap());
    let mut c = *now;
    for (v, p) in c.gregs.iter_mut().zip(PLACES) {
        *v = w(p);
    }
    c.gregs[EFLAGS] = (c.gregs[EFLAGS] & USER_FLAGS) | (now.gregs[EFLAGS] & !USER_FLAGS);
    if compat {
        for i in [RIP, RSP] {
            c.gregs[i] &= 0xffff_ffff;
        }
    }
    let bases = (w(FS_BASE), w(GS_BASE));
    let fine = [c.gregs[RIP], c.gregs[RSP], bases.0, bases.1].iter().all(|a| user_addr(*a) || *a == 0);
    fine.then_some((c, w(ORIG_RAX), bases))
}

/// `struct ptrace_syscall_info`: what a thread stopped at a call says of it.
/// `op`: 0 (at none), 1 (it makes it), 2 (it is made), 3 (a filter asks, with
/// `value`). Also how many bytes of it count.
pub fn syscall_info(op: u8, c: &Context, n: u64, args: &[u64; 6], value: u32, compat: bool) -> ([u8; 88], usize) {
    let mut b = [0; 88];
    b[0] = op;
    b[4..8].copy_from_slice(&if compat { ARCH_I386 } else { ARCH_X86_64 }.to_le_bytes());
    b[8..16].copy_from_slice(&c.gregs[RIP].to_le_bytes());
    b[16..24].copy_from_slice(&c.gregs[RSP].to_le_bytes());
    match op {
        1 | 3 => {
            b[24..32].copy_from_slice(&n.to_le_bytes());
            for (b, a) in b[32..80].chunks_exact_mut(8).zip(args) {
                b.copy_from_slice(&a.to_le_bytes());
            }
            b[80..84].copy_from_slice(&value.to_le_bytes());
            (b, if op == 1 { 80 } else { 84 })
        }
        2 => {
            let raw = c.gregs[super::signal::RAX];
            let v = if compat { raw as i32 as i64 } else { raw as i64 };
            b[24..32].copy_from_slice(&v.to_le_bytes());
            b[32] = (-4095..0).contains(&v) as u8;
            (b, 33)
        }
        _ => (b, 24),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::signal::RAX;

    fn ctx() -> Context {
        let mut c = Context { gregs: [0; 18], cs: 0x23, ss: 0x1b };
        for (i, g) in c.gregs.iter_mut().enumerate() {
            *g = 0x1000 + i as u64;
        }
        c.gregs[EFLAGS] = 0x202;
        c
    }

    #[test]
    fn registers_are_where_linux_has_them() {
        let c = ctx();
        let b = regs(&c, 59, (0x7000, 0), false);
        let w = |i: usize| u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap());
        // r15 first; rax, rcx, rdx, rsi, rdi after r8; rip, cs, eflags, rsp, ss.
        assert_eq!((w(0), w(9), w(10), w(14)), (0x1007, 0x1000, c.gregs[RAX], 0x1008));
        assert_eq!((w(15), w(16), w(17), w(18), w(19), w(20)), (59, c.gregs[RIP], 0x33, 0x202, c.gregs[RSP], 0x2b));
        assert_eq!(set_regs(&b, &c, false), Some((c, 59, (0x7000, 0))));
    }

    #[test]
    fn hostile_registers_do_not_reach_the_cpu() {
        let c = ctx();
        let with = |i: usize, v: u64| {
            let mut b = regs(&c, 0, (0, 0), false);
            b[i * 8..i * 8 + 8].copy_from_slice(&v.to_le_bytes());
            set_regs(&b, &c, false)
        };
        for i in [16, 19, FS_BASE, GS_BASE] {
            assert_eq!(with(i, 0x8000_0000_0000), None, "{i}");
            assert_eq!(with(i, u64::MAX), None, "{i}");
        }
        // Interrupts stay on, no I/O rights, jinxed's own segments stay.
        let (n, ..) = with(18, 0x3000).unwrap();
        assert_eq!(n.gregs[EFLAGS] & 0x3200, 0x200);
        let (n, ..) = with(CS, 0x08).unwrap();
        assert_eq!((n.cs, n.ss), (c.cs, c.ss));
    }

    #[test]
    fn calls_are_told() {
        let mut c = ctx();
        let (b, n) = syscall_info(1, &c, 0, &[3, 4, 5, 0, 0, 0], 0, false);
        assert_eq!((n, b[0], b[32], b[40]), (80, 1, 3, 4));
        c.gregs[RAX] = -2i64 as u64;
        let (b, n) = syscall_info(2, &c, 0, &[0; 6], 0, false);
        assert_eq!((n, b[24], b[32]), (33, 0xfe, 1));
        c.gregs[RAX] = 0xffff_fffe;
        assert_eq!(syscall_info(2, &c, 0, &[0; 6], 0, true).0[32], 1);
        assert_eq!(syscall_info(2, &c, 0, &[0; 6], 0, false).0[32], 0);
        assert_eq!(stopped(SIGTRAP, EVENT_EXEC), 0x4_057f);
    }
}
