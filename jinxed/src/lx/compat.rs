//! i386 programs calling jinxed (`int 0x80`). Most calls are x86_64's under
//! another number (`i386::call`), with the same arguments zero-extended.
//! The others pass structures whose layout differs (times, `stat64`,
//! `iovec`s, `sigaction`...) or split 64-bit values in two registers: jinxed
//! widens them into the thread's scratch page (below 4 GiB, in the
//! program's own memory, one page per task slot), makes the x86_64 call
//! on it, and narrows what it wrote back into the program's structure.

use jinxed::linux::abi::{nr, EFAULT, EINVAL, ENOSYS, EOPNOTSUPP, EOVERFLOW};
use jinxed::linux::fds::Fd;
use jinxed::linux::i386::{self, Call, UserDesc};
use jinxed::linux::{alsa, PAGE, SCRATCH32};

use super::mem::user;
use super::{misc, result, signal, Lx};
use crate::arch::syscall64::Regs;
use crate::process::Space;
use crate::sched;

#[no_mangle]
extern "C" fn jinxed_linux_syscall32(r: &mut Regs) {
    let _kernel = crate::cpus::enter();
    let Some((s, lx)) = super::current() else {
        sched::crashed(lang::key!("i386 system call from an arcane program"), r.rip, 0);
    };
    if !lx.compat {
        sched::crashed(lang::key!("int 0x80 from a 64-bit program"), r.rip, 0);
    }
    let _jinxed = crate::cputime::enter();
    super::first_call(lx);
    // The stack segment goes back to the usual one: a program could have
    // loaded its thread data segment there, and a call that empties or
    // changes that segment (`set_thread_area`, `execve`, `clone`) would
    // make the iretq that returns to it fault in jinxed.
    r.ss = crate::arch::gdt::USER_DATA as u64;
    let (n, a) = match super::before(lx, r, r.rax as u32 as u64) {
        Ok((n, a)) => (n as u32, a),
        Err((n, a, v)) => {
            r.rax = v as u32 as u64;
            return super::finish(r, n, u64::MAX, a);
        }
    };
    let (x86, v) = match i386::call(n) {
        Some(Call::Same(x)) => (x, super::syscall(s, lx, r, x, a)),
        Some(Call::Own) => {
            if n == i386::SIGRETURN || n == i386::RT_SIGRETURN {
                signal::sigreturn32(s, lx, r, n == i386::RT_SIGRETURN);
                signal::deliver(r, None);
                return;
            }
            (like(n), own(s, lx, r, n, a))
        }
        None => {
            super::warn(lx, n as u64, "i386 ");
            (u64::MAX, -ENOSYS)
        }
    };
    // Only eax counts in compatibility mode.
    r.rax = v as u32 as u64;
    super::finish(r, n as u64, x86, a);
}

/// The x86_64 call an `Own` call is (for SIGPIPE and SA_RESTART).
fn like(n: u32) -> u64 {
    match n {
        i386::WAITPID | i386::WAIT4 => nr::WAIT4,
        i386::READV => nr::READV,
        i386::WRITEV => nr::WRITEV,
        i386::PREAD64 => nr::PREAD64,
        i386::PWRITE64 => nr::PWRITE64,
        i386::NANOSLEEP => nr::NANOSLEEP,
        i386::CLOCK_NANOSLEEP => nr::CLOCK_NANOSLEEP,
        i386::RT_SIGTIMEDWAIT => nr::RT_SIGTIMEDWAIT,
        i386::PPOLL => nr::PPOLL,
        i386::FUTEX => nr::FUTEX,
        i386::SENDMSG => nr::SENDMSG,
        i386::RECVMSG => nr::RECVMSG,
        i386::IOCTL => nr::IOCTL,
        _ => u64::MAX,
    }
}

/// The running thread's scratch page.
fn scratch() -> u64 {
    SCRATCH32 + sched::current_slot() as u64 * PAGE
}

fn get(lx: &mut Lx, root: u64, at: u64, len: u64) -> Result<&'static mut [u8], i64> {
    user(lx, root, at, len, false).ok_or(-EFAULT)
}

fn put(lx: &mut Lx, root: u64, at: u64, bytes: &[u8]) -> Result<(), i64> {
    user(lx, root, at, bytes.len() as u64, true).ok_or(-EFAULT)?.copy_from_slice(bytes);
    Ok(())
}

/// Copies `len` bytes of the program at `from` (0: none) into scratch at
/// `off`, through `f`; gives where they went (0 for none).
fn widen(lx: &mut Lx, root: u64, from: u64, len: u64, off: u64, f: impl Fn(&[u8]) -> [u8; 16]) -> Result<u64, i64> {
    if from == 0 {
        return Ok(0);
    }
    let w = f(get(lx, root, from, len)?);
    put(lx, root, scratch() + off, &w)?;
    Ok(scratch() + off)
}

/// The x86_64 `timespec` at scratch `off` as 32 bits at `to`.
fn narrow_time(lx: &mut Lx, root: u64, off: u64, to: u64) -> Result<(), i64> {
    let w: [u8; 16] = get(lx, root, scratch() + off, 16)?.try_into().unwrap();
    put(lx, root, to, &i386::narrow_pair(&w))
}

fn own(s: &mut Space, lx: &mut Lx, r: &mut Regs, n: u32, a: [u64; 6]) -> i64 {
    result(own_call(s, lx, r, n, a))
}

#[inline(never)]
fn own_call(s: &mut Space, lx: &mut Lx, r: &mut Regs, n: u32, a: [u64; 6]) -> Result<i64, i64> {
    let root = s.root;
    let x = |s: &mut Space, lx: &mut Lx, r: &mut Regs, call: u64, args: [u64; 6]| -> Result<i64, i64> {
        let v = super::syscall(s, lx, r, call, args);
        if v < 0 { Err(v) } else { Ok(v) }
    };
    let sext = |v: u64| v as u32 as i32 as i64 as u64;
    let pair = |lo: u64, hi: u64| lo | hi << 32;
    let sc = scratch();
    match n {
        i386::EXIT => x(s, lx, r, nr::EXIT, a),
        i386::EXECVE => x(s, lx, r, nr::EXECVE, a),
        i386::WAITPID | i386::WAIT4 => {
            let v = x(s, lx, r, nr::WAIT4, [a[0], a[1], a[2], 0, 0, 0])?;
            // jinxed keeps no resource use: zeros.
            if n == i386::WAIT4 && a[3] != 0 {
                put(lx, root, a[3], &[0; 72])?;
            }
            Ok(v)
        }
        i386::TIME => {
            x(s, lx, r, nr::CLOCK_GETTIME, [0, sc, 0, 0, 0, 0])?;
            let secs = u64::from_le_bytes(get(lx, root, sc, 8)?.try_into().unwrap()) as u32;
            if a[0] != 0 {
                put(lx, root, a[0], &secs.to_le_bytes())?;
            }
            Ok(secs as i32 as i64)
        }
        i386::GETTIMEOFDAY => {
            if a[0] != 0 {
                x(s, lx, r, nr::GETTIMEOFDAY, [sc, 0, 0, 0, 0, 0])?;
                narrow_time(lx, root, 0, a[0])?;
            }
            if a[1] != 0 {
                put(lx, root, a[1], &[0; 8])?;
            }
            Ok(0)
        }
        i386::LSEEK => {
            let v = x(s, lx, r, nr::LSEEK, [a[0], sext(a[1]), a[2], 0, 0, 0])?;
            if v > i32::MAX as i64 { Err(-EOVERFLOW) } else { Ok(v) }
        }
        i386::LLSEEK => {
            let v = x(s, lx, r, nr::LSEEK, [a[0], pair(a[2], a[1]), a[4], 0, 0, 0])?;
            put(lx, root, a[3], &(v as u64).to_le_bytes())?;
            Ok(0)
        }
        i386::MMAP2 => mmap(s, lx, r, [a[0], a[1], a[2], a[3], sext(a[4]), a[5] * PAGE]),
        i386::OLD_MMAP => {
            let b = get(lx, root, a[0], 24)?;
            let w = |k: usize| u32::from_le_bytes(b[k * 4..k * 4 + 4].try_into().unwrap()) as u64;
            let args = [w(0), w(1), w(2), w(3), sext(w(4)), w(5)];
            mmap(s, lx, r, args)
        }
        i386::PREAD64 => x(s, lx, r, nr::PREAD64, [a[0], a[1], a[2], pair(a[3], a[4]), 0, 0]),
        i386::PWRITE64 => x(s, lx, r, nr::PWRITE64, [a[0], a[1], a[2], pair(a[3], a[4]), 0, 0]),
        i386::TRUNCATE64 => x(s, lx, r, nr::TRUNCATE, [a[0], pair(a[1], a[2]), 0, 0, 0, 0]),
        i386::FTRUNCATE64 => x(s, lx, r, nr::FTRUNCATE, [a[0], pair(a[1], a[2]), 0, 0, 0, 0]),
        i386::FADVISE64 => x(s, lx, r, nr::FADVISE64, [a[0], 0, 0, 0, 0, 0]),
        i386::READV | i386::WRITEV => {
            if a[2] as i32 > 1024 || (a[2] as i32) < 0 {
                return Err(-EINVAL);
            }
            // What the scratch page holds: a shorter read or write is one
            // a program must take anyway.
            let count = a[2].min(PAGE / 16);
            let b = get(lx, root, a[1], count * 8)?;
            // Straight into the scratch page: kernel stacks are small.
            let out = user(lx, root, sc, count * 16, true).ok_or(-EFAULT)?;
            i386::iovecs(b, out);
            x(s, lx, r, if n == i386::READV { nr::READV } else { nr::WRITEV }, [a[0], sc, count, 0, 0, 0])
        }
        i386::STAT64 | i386::LSTAT64 | i386::FSTAT64 | i386::FSTATAT64 => {
            let (call, args) = match n {
                i386::STAT64 => (nr::STAT, [a[0], sc, 0, 0, 0, 0]),
                i386::LSTAT64 => (nr::LSTAT, [a[0], sc, 0, 0, 0, 0]),
                i386::FSTAT64 => (nr::FSTAT, [a[0], sc, 0, 0, 0, 0]),
                _ => (nr::NEWFSTATAT, [a[0], a[1], sc, a[3], 0, 0]),
            };
            x(s, lx, r, call, args)?;
            let st = i386::stat64(get(lx, root, sc, 144)?);
            put(lx, root, if n == i386::FSTATAT64 { a[2] } else { a[1] }, &st)?;
            Ok(0)
        }
        i386::UGETRLIMIT => {
            x(s, lx, r, nr::GETRLIMIT, [a[0], sc, 0, 0, 0, 0])?;
            let l = i386::rlimit32(get(lx, root, sc, 16)?);
            put(lx, root, a[1], &l)?;
            Ok(0)
        }
        i386::CLOCK_GETTIME | i386::CLOCK_GETRES => {
            let call = if n == i386::CLOCK_GETTIME { nr::CLOCK_GETTIME } else { nr::CLOCK_GETRES };
            x(s, lx, r, call, [a[0], if a[1] == 0 { 0 } else { sc }, 0, 0, 0, 0])?;
            if a[1] != 0 {
                narrow_time(lx, root, 0, a[1])?;
            }
            Ok(0)
        }
        i386::NANOSLEEP | i386::CLOCK_NANOSLEEP => {
            let (req, rem) = if n == i386::NANOSLEEP { (a[0], a[1]) } else { (a[2], a[3]) };
            let wreq = widen(lx, root, req, 8, 0, i386::widen_pair)?;
            let wrem = if rem == 0 { 0 } else { sc + 16 };
            let v = if n == i386::NANOSLEEP {
                super::syscall(s, lx, r, nr::NANOSLEEP, [wreq, wrem, 0, 0, 0, 0])
            } else {
                super::syscall(s, lx, r, nr::CLOCK_NANOSLEEP, [a[0], a[1], wreq, wrem, 0, 0])
            };
            if v == -jinxed::linux::abi::EINTR && rem != 0 {
                narrow_time(lx, root, 16, rem)?;
            }
            if v < 0 { Err(v) } else { Ok(v) }
        }
        i386::FUTEX => {
            // The operations whose fourth argument is a timeout (not a count).
            const WAIT: u64 = 0;
            const LOCK_PI: u64 = 6;
            const WAIT_BITSET: u64 = 9;
            const WAIT_REQUEUE_PI: u64 = 11;
            const LOCK_PI2: u64 = 13;
            let timeout = matches!(a[1] & 0x7f, WAIT | LOCK_PI | WAIT_BITSET | WAIT_REQUEUE_PI | LOCK_PI2);
            let t = if timeout { widen(lx, root, a[3], 8, 0, i386::widen_pair)? } else { a[3] };
            x(s, lx, r, nr::FUTEX, [a[0], a[1], a[2], t, a[4], a[5]])
        }
        i386::PPOLL => {
            let t = widen(lx, root, a[2], 8, 0, i386::widen_pair)?;
            x(s, lx, r, nr::PPOLL, [a[0], a[1], t, a[3], a[4], 0])
        }
        i386::RT_SIGTIMEDWAIT => {
            let t = widen(lx, root, a[2], 8, 0, i386::widen_pair)?;
            let info = if a[1] == 0 { 0 } else { sc + 16 };
            let v = x(s, lx, r, nr::RT_SIGTIMEDWAIT, [a[0], info, t, a[3], 0, 0])?;
            if a[1] != 0 {
                // The union starts at 12 on i386, at 16 on x86_64.
                let w: [u8; 128] = get(lx, root, info, 128)?.try_into().unwrap();
                let mut o = [0u8; 128];
                o[..12].copy_from_slice(&w[..12]);
                o[12..124].copy_from_slice(&w[16..128]);
                put(lx, root, a[1], &o)?;
            }
            Ok(v)
        }
        i386::RT_SIGACTION => {
            let new = if a[1] == 0 {
                0
            } else {
                let act = i386::action_from(get(lx, root, a[1], i386::ACTION_SIZE as u64)?);
                put(lx, root, sc, &act.to_bytes())?;
                sc
            };
            let old = if a[2] == 0 { 0 } else { sc + 64 };
            x(s, lx, r, nr::RT_SIGACTION, [a[0], new, old, a[3], 0, 0])?;
            if a[2] != 0 {
                let o = jinxed::linux::signal::Action::from_bytes(get(lx, root, old, 32)?);
                put(lx, root, a[2], &i386::action_bytes(&o))?;
            }
            Ok(0)
        }
        i386::SIGALTSTACK => {
            let new = if a[0] == 0 {
                0
            } else {
                let w = i386::stack_widen(get(lx, root, a[0], 12)?);
                let st = jinxed::linux::signal::AltStack::from_bytes(&w)?;
                if !i386::alt_fits(&st) {
                    return Err(-EINVAL);
                }
                put(lx, root, sc, &w)?;
                sc
            };
            let old = if a[1] == 0 { 0 } else { sc + 32 };
            x(s, lx, r, nr::SIGALTSTACK, [new, old, 0, 0, 0, 0])?;
            if a[1] != 0 {
                let o = i386::stack_narrow(get(lx, root, old, 24)?);
                put(lx, root, a[1], &o)?;
            }
            Ok(0)
        }
        i386::SETITIMER | i386::GETITIMER => {
            // Four 32-bit values (interval, value) against four 64-bit ones.
            let widen_val = |b: &[u8]| -> [u8; 32] {
                let mut o = [0u8; 32];
                o[..16].copy_from_slice(&i386::widen_pair(&b[..8]));
                o[16..].copy_from_slice(&i386::widen_pair(&b[8..16]));
                o
            };
            let (new, old) = if n == i386::SETITIMER { (a[1], a[2]) } else { (0, a[1]) };
            let wnew = if new == 0 {
                0
            } else {
                let w = widen_val(get(lx, root, new, 16)?);
                put(lx, root, sc, &w)?;
                sc
            };
            let wold = if old == 0 { 0 } else { sc + 32 };
            let v = if n == i386::SETITIMER {
                x(s, lx, r, nr::SETITIMER, [a[0], wnew, wold, 0, 0, 0])?
            } else {
                x(s, lx, r, nr::GETITIMER, [a[0], wold, 0, 0, 0, 0])?
            };
            if old != 0 {
                let w: [u8; 32] = get(lx, root, wold, 32)?.try_into().unwrap();
                let mut o = [0u8; 16];
                o[..8].copy_from_slice(&i386::narrow_pair(&w[..16]));
                o[8..].copy_from_slice(&i386::narrow_pair(&w[16..]));
                put(lx, root, old, &o)?;
            }
            Ok(v)
        }
        i386::SET_THREAD_AREA => {
            let mut d = UserDesc::from_bytes(get(lx, root, a[0], UserDesc::SIZE as u64)?);
            if d.entry == u32::MAX {
                d.entry = i386::TLS_ENTRY;
                put(lx, root, a[0], &d.entry.to_le_bytes())?;
            } else if d.entry != i386::TLS_ENTRY {
                return Err(-EINVAL);
            }
            sched::set_tls(d.descriptor().ok_or(-EINVAL)?);
            Ok(0)
        }
        i386::GET_THREAD_AREA => {
            let entry = u32::from_le_bytes(get(lx, root, a[0], 4)?.try_into().unwrap());
            if entry != i386::TLS_ENTRY {
                return Err(-EINVAL);
            }
            put(lx, root, a[0], &UserDesc::of_descriptor(entry, sched::tls()).to_bytes())?;
            Ok(0)
        }
        i386::CLONE => {
            // i386 order: flags, stack, parent tid, tls (a `user_desc`),
            // child tid.
            const CLONE_SETTLS: u64 = 0x8_0000;
            let tls = if a[0] & CLONE_SETTLS != 0 {
                let d = UserDesc::from_bytes(get(lx, root, a[3], UserDesc::SIZE as u64)?);
                if d.entry != i386::TLS_ENTRY {
                    return Err(-EINVAL);
                }
                Some(d.descriptor().ok_or(-EINVAL)?)
            } else {
                None
            };
            let id = x(s, lx, r, nr::CLONE, [a[0] & !CLONE_SETTLS, a[1], a[2], a[4], 0, 0])?;
            if let (Some(d), Some(slot)) = (tls, sched::slot_of(id as u32)) {
                sched::set_tls_of(slot, d);
            }
            Ok(id)
        }
        i386::IOCTL => ioctl(s, lx, r, a),
        i386::SOCKETCALL => socketcall(s, lx, r, a[0], a[1]),
        i386::SENDMSG | i386::RECVMSG => msg(s, lx, r, n == i386::SENDMSG, [a[0], a[1], a[2]]),
        // glibc goes on with `clone`; `select` waits for the program to need it.
        i386::CLONE3 | i386::NEWSELECT => Err(-ENOSYS),
        i386::ARCH_PRCTL if (0x1021..=0x1023).contains(&a[0]) => match misc::xcomp(lx, s.root, a[0], a[1]) {
            0 => Ok(0),
            e => Err(e),
        },
        i386::ARCH_PRCTL => Err(-EINVAL),
        _ => Err(-ENOSYS),
    }
}

/// `ioctl`: only what `/dev/snd` is asked has another shape on i386.
fn ioctl(s: &mut Space, lx: &mut Lx, r: &mut Regs, a: [u64; 6]) -> Result<i64, i64> {
    let sound = matches!(lx.fds.get(a[0] as i64), Some(Fd::Pcm { .. } | Fd::Ctl { .. }));
    let Some(shape) = alsa::i386::shape(a[1]).filter(|_| sound) else {
        let v = super::syscall(s, lx, r, nr::IOCTL, a);
        return if v < 0 { Err(v) } else { Ok(v) };
    };
    let (small, big) = shape.sizes();
    let (mut p, mut wide) = ([0; alsa::i386::BIGGEST], [0; alsa::i386::BIGGEST]);
    p[..small].copy_from_slice(get(lx, s.root, a[2], small as u64)?);
    shape.widen(&p, &mut wide);
    put(lx, s.root, scratch(), &wide[..big])?;
    let v = super::syscall(s, lx, r, nr::IOCTL, [a[0], shape.call, scratch(), 0, 0, 0]);
    // One that failed gives something too: how far a write went.
    wide[..big].copy_from_slice(get(lx, s.root, scratch(), big as u64)?);
    shape.narrow(&wide, &mut p);
    put(lx, s.root, a[2], &p[..small])?;
    if v < 0 { Err(v) } else { Ok(v) }
}

/// `mmap` with the offset in bytes: memory below 4 GiB only.
fn mmap(s: &mut Space, lx: &mut Lx, r: &mut Regs, mut a: [u64; 6]) -> Result<i64, i64> {
    const MAP_FIXED: u64 = 0x10;
    const MAP_FIXED_NOREPLACE: u64 = 0x10_0000;
    let high = a[0].checked_add(a[1]).is_none_or(|e| e > 1 << 32);
    if high {
        if a[3] & (MAP_FIXED | MAP_FIXED_NOREPLACE) != 0 {
            return Err(-jinxed::linux::abi::ENOMEM);
        }
        a[0] = 0;
    }
    let v = super::syscall(s, lx, r, nr::MMAP, a);
    if v < 0 {
        return Err(v);
    }
    if v as u64 + a[1] > 1 << 32 {
        // Somewhere it cannot reach (a hint jinxed followed): given back.
        super::syscall(s, lx, r, nr::MUNMAP, [v as u64, a[1], 0, 0, 0, 0]);
        return Err(-jinxed::linux::abi::ENOMEM);
    }
    Ok(v)
}

/// `socketcall(call, args)`: the socket calls before i386 had their own
/// numbers; `args` points to their 32-bit arguments.
fn socketcall(s: &mut Space, lx: &mut Lx, r: &mut Regs, call: u64, args: u64) -> Result<i64, i64> {
    // Per call (1-20): its x86_64 number and how many arguments it takes.
    const CALLS: [(u64, u64); 20] = [
        (nr::SOCKET, 3), (nr::BIND, 3), (nr::CONNECT, 3), (nr::LISTEN, 2), (nr::ACCEPT, 3),
        (nr::GETSOCKNAME, 3), (nr::GETPEERNAME, 3), (nr::SOCKETPAIR, 4), (nr::SENDTO, 4), (nr::RECVFROM, 4),
        (nr::SENDTO, 6), (nr::RECVFROM, 6), (nr::SHUTDOWN, 2), (nr::SETSOCKOPT, 5), (nr::GETSOCKOPT, 5),
        (nr::SENDMSG, 3), (nr::RECVMSG, 3), (nr::ACCEPT4, 4), (0, 0), (0, 0),
    ];
    let Some(&(x86, count)) = call.checked_sub(1).and_then(|k| CALLS.get(k as usize)).filter(|c| c.0 != 0) else {
        return Err(-EINVAL);
    };
    let b = get(lx, s.root, args, count * 4)?;
    let mut a = [0u64; 6];
    for (k, v) in b.chunks_exact(4).enumerate() {
        a[k] = u32::from_le_bytes(v.try_into().unwrap()) as u64;
    }
    if x86 == nr::SENDMSG || x86 == nr::RECVMSG {
        return msg(s, lx, r, x86 == nr::SENDMSG, [a[0], a[1], a[2]]);
    }
    let v = super::syscall(s, lx, r, x86, a);
    if v < 0 { Err(v) } else { Ok(v) }
}

/// `sendmsg`/`recvmsg(fd, msghdr, flags)` with an i386 `msghdr` (28
/// bytes). Control messages (passing files) are not translated yet: none
/// go out, none come in.
fn msg(s: &mut Space, lx: &mut Lx, r: &mut Regs, send: bool, a: [u64; 3]) -> Result<i64, i64> {
    let root = s.root;
    let h: [u8; 28] = get(lx, root, a[1], 28)?.try_into().unwrap();
    let w = |k: usize| u32::from_le_bytes(h[k * 4..k * 4 + 4].try_into().unwrap()) as u64;
    let (name, namelen, iov, iovlen, control, controllen) = (w(0), w(1), w(2), w(3), w(4), w(5));
    if send && control != 0 && controllen != 0 {
        return Err(-EOPNOTSUPP);
    }
    if iovlen > 1024 {
        return Err(-jinxed::linux::abi::EMSGSIZE);
    }
    let sc = scratch();
    let count = iovlen.min((PAGE - 64) / 16);
    let b = get(lx, root, iov, count * 8)?;
    // Built in the scratch page itself: kernel stacks are small.
    let wide = user(lx, root, sc, 64 + count * 16, true).ok_or(-EFAULT)?;
    wide.fill(0);
    i386::iovecs(b, &mut wide[64..]);
    let hdr = &mut wide[..56];
    hdr[0..8].copy_from_slice(&name.to_le_bytes());
    hdr[8..12].copy_from_slice(&(namelen as u32).to_le_bytes());
    hdr[16..24].copy_from_slice(&(sc + 64).to_le_bytes());
    hdr[24..32].copy_from_slice(&count.to_le_bytes());
    let v = super::syscall(s, lx, r, if send { nr::SENDMSG } else { nr::RECVMSG }, [a[0], sc, a[2], 0, 0, 0]);
    if v < 0 {
        return Err(v);
    }
    if !send {
        // What recvmsg wrote back: the name's length, no control, flags.
        let out = get(lx, root, sc, 56)?;
        let namelen = u32::from_le_bytes(out[8..12].try_into().unwrap());
        let flags = u32::from_le_bytes(out[48..52].try_into().unwrap());
        put(lx, root, a[1] + 4, &namelen.to_le_bytes())?;
        put(lx, root, a[1] + 20, &0u32.to_le_bytes())?;
        put(lx, root, a[1] + 24, &flags.to_le_bytes())?;
    }
    Ok(v)
}
