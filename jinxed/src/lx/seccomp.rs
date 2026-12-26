//! Seccomp: a Linux program gives up the system calls it will not need, for
//! itself and all it starts, by filters jinxed asks before each call
//! (`jinxed::linux::bpf`). Browsers' helpers, bubblewrap and flatpaks live
//! behind them. A filter is never taken off nor changed; the threads and
//! children of who has it share it.

use core::ptr::addr_of_mut;

use jinxed::linux::abi::{nr, EACCES, EFAULT, EINVAL, ENOMEM, ESRCH};
use jinxed::linux::bpf;
use jinxed::linux::pending::Info;
use jinxed::linux::PAGE;
use jinxed::tasks::{Outcome, MAX_TASKS};

use super::mem::{read_into, user};
use super::{jobs, ptrace, signal, Lx};
use crate::arch::syscall64::Regs;
use crate::{process, sched};

const SIGSYS: u32 = 31;
/// `si_code` of the SIGSYS a filter sends.
const SYS_SECCOMP: i32 = 1;

/// `Job::seccomp` of a thread in strict mode, that only reads, writes and
/// ends.
const STRICT: u16 = u16::MAX;

/// Filters at once, of all programs, and most instructions one call goes
/// through (Linux counts 4 more for each filter, too).
const FILTERS: usize = 256;
const PATH_MAX: usize = 1 << 15;

#[derive(Clone, Copy)]
struct Filter {
    /// Where its instructions are (0: free), and how many.
    at: u64,
    len: u16,
    /// The one its thread had before (as in `Job::seccomp`), asked too.
    before: u16,
}

static mut ALL: [Filter; FILTERS] = [Filter { at: 0, len: 0, before: 0 }; FILTERS];

fn filters() -> &'static mut [Filter; FILTERS] {
    // SAFETY: jinxed runs one task at a time, interrupts off in the kernel.
    unsafe { &mut *addr_of_mut!(ALL) }
}

/// The filters a thread with `Job::seccomp` `n` has, the newest first, each
/// with its number.
fn chain(n: u16) -> impl Iterator<Item = (u16, Filter)> {
    let get = |n: u16| (n != 0 && n != STRICT).then(|| (n, filters()[n as usize - 1]));
    core::iter::successors(get(n), move |(_, f)| get(f.before))
}

fn insns(f: &Filter) -> &'static [u8] {
    // SAFETY: frames taken by `add` for this filter, kept while a thread has it.
    unsafe { core::slice::from_raw_parts(process::frame_ptr(f.at), f.len as usize * bpf::INSN) }
}

fn pages(len: u16) -> u64 {
    (len as u64 * bpf::INSN as u64).div_ceil(PAGE)
}

/// Frees the filters no thread has any more.
fn sweep() {
    let mut held = [false; FILTERS];
    for slot in (1..MAX_TASKS).filter(|&s| sched::linux_of(s) != 0) {
        for (n, _) in chain(jobs::at(slot).seccomp) {
            // What it builds on is marked with it.
            if core::mem::replace(&mut held[n as usize - 1], true) {
                break;
            }
        }
    }
    for (f, _) in filters().iter_mut().zip(held).filter(|(f, held)| f.at != 0 && !held) {
        process::frames().free_contiguous(f.at, pages(f.len));
        f.at = 0;
    }
}

/// What the filters of the running thread say of call `n` (`Err`: the call is not
/// made, and what it answers).
pub fn ask(lx: &mut Lx, r: &mut Regs, n: u64, a: &[u64; 6]) -> Result<(), i64> {
    let slot = sched::current_slot();
    let mode = jobs::at(slot).seccomp;
    if mode == 0 {
        return Ok(());
    }
    if mode == STRICT {
        // read, write, exit, rt_sigreturn: the only ones, and of x86_64 only.
        if !lx.compat && matches!(n, nr::READ | nr::WRITE | nr::EXIT | nr::RT_SIGRETURN) {
            return Ok(());
        }
        sched::end_process(Outcome::Killed(9));
    }
    let arch = if lx.compat { bpf::ARCH_I386 } else { bpf::ARCH_X86_64 };
    let data = bpf::data(n as u32, arch, r.rip, a);
    let answer = chain(mode).fold(bpf::ALLOW, |all, (_, f)| bpf::stricter(all, bpf::run(insns(&f), &data)));
    let value = (answer & bpf::VALUE) as i32;
    match answer & bpf::ACTION {
        bpf::ALLOW | bpf::LOG => Ok(()),
        bpf::ERRNO => Err(-(value.min(4095) as i64)),
        bpf::TRAP => {
            // Its handler finds the call as it was made.
            let info = Info { sig: SIGSYS, code: SYS_SECCOMP, errno: value, pid: r.rip as u32, uid: (r.rip >> 32) as u32, status: (n as u32 as u64 | (arch as u64) << 32) as i64 };
            signal::force(lx, info);
            Err(n as i64)
        }
        bpf::TRACE => ptrace::seccomp_stop(r, value as u64),
        bpf::KILL_THREAD if sched::current_id() != lx.leader => sched::end_current(Outcome::Killed(SIGSYS)),
        _ => sched::end_process(Outcome::Killed(SIGSYS)),
    }
}

const TSYNC: u64 = 1;
const LOG: u64 = 2;
const SPEC_ALLOW: u64 = 4;
const TSYNC_ESRCH: u64 = 16;

/// `seccomp(SECCOMP_SET_MODE_FILTER, flags, struct sock_fprog *)`.
fn add(lx: &mut Lx, root: u64, flags: u64, at: u64) -> Result<i64, i64> {
    // (No SECCOMP_FILTER_FLAG_NEW_LISTENER: another program that answers for
    // calls would have to read this one's memory while it runs.)
    if flags & !(TSYNC | LOG | SPEC_ALLOW | TSYNC_ESRCH) != 0 {
        return Err(-EINVAL);
    }
    let word = if lx.compat { 4 } else { 8 };
    let b = user(lx, root, at, 2 * word, false).ok_or(-EFAULT)?;
    let len = u16::from_le_bytes([b[0], b[1]]);
    let mut p = [0; 8];
    p[..word as usize].copy_from_slice(&b[word as usize..]);
    if len == 0 || len as usize > bpf::MAX {
        return Err(-EINVAL);
    }
    let me = sched::current_slot();
    let was = jobs::at(me).seccomp;
    if was == STRICT {
        return Err(-EINVAL);
    }
    // Else a program that runs with more rights could be led astray.
    if !jobs::at(me).no_new_privs {
        return Err(-EACCES);
    }
    if chain(was).map(|(_, f)| f.len as usize + 4).sum::<usize>() + len as usize > PATH_MAX {
        return Err(-ENOMEM);
    }
    if flags & TSYNC != 0 {
        // Each thread must have what this one has, or something before it.
        let mut odd = None;
        sched::each_thread(sched::linux_of(me), |t| {
            let its = jobs::at(t).seccomp;
            if its != 0 && !chain(was).any(|(n, _)| n == its) {
                odd = Some(sched::id_of(t));
            }
        });
        if let Some(id) = odd {
            return if flags & TSYNC_ESRCH != 0 { Err(-ESRCH) } else { Ok(id as i64) };
        }
    }
    sweep();
    let free = filters().iter().position(|f| f.at == 0).ok_or(-ENOMEM)?;
    let frames = process::frames().alloc_big(pages(len)).ok_or(-ENOMEM)?;
    // SAFETY: just taken, for as many bytes.
    let prog = unsafe { core::slice::from_raw_parts_mut(process::frame_ptr(frames), len as usize * bpf::INSN) };
    // The copy is checked: other threads may write theirs meanwhile.
    let checked = if read_into(lx, root, u64::from_le_bytes(p), prog) { bpf::check(prog) } else { Err(-EFAULT) };
    if let Err(e) = checked {
        process::frames().free_contiguous(frames, pages(len));
        return Err(e);
    }
    filters()[free] = Filter { at: frames, len, before: was };
    let new = free as u16 + 1;
    let give = |t: usize| (jobs::at(t).seccomp, jobs::at(t).no_new_privs) = (new, true);
    if flags & TSYNC != 0 { sched::each_thread(sched::linux_of(me), give) } else { give(me) }
    Ok(0)
}

fn strict() -> Result<i64, i64> {
    let j = jobs::at(sched::current_slot());
    if j.seccomp != 0 && j.seccomp != STRICT {
        return Err(-EINVAL);
    }
    j.seccomp = STRICT;
    Ok(0)
}

/// `seccomp(op, flags, args)`.
pub fn call(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    match a[0] {
        0 if a[1] == 0 && a[2] == 0 => strict(),
        1 => add(lx, root, a[1], a[2]),
        // GET_ACTION_AVAIL
        2 if a[1] == 0 => {
            let b = user(lx, root, a[2], 4, false).ok_or(-EFAULT)?;
            if bpf::known(u32::from_le_bytes([b[0], b[1], b[2], b[3]])) { Ok(0) } else { Err(-jinxed::linux::abi::EOPNOTSUPP) }
        }
        _ => Err(-EINVAL),
    }
}

/// `prctl(PR_SET_SECCOMP, mode, prog)`.
pub fn set(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    match a[1] {
        1 => strict(),
        2 => add(lx, root, 0, a[2]),
        _ => Err(-EINVAL),
    }
}

/// The mode of the thread in `slot`, and how many filters it has
/// (`/proc/PID/status`, `prctl`).
pub fn mode(slot: usize) -> (u32, usize) {
    match jobs::at(slot).seccomp {
        0 => (0, 0),
        STRICT => (1, 0),
        n => (2, chain(n).count()),
    }
}
